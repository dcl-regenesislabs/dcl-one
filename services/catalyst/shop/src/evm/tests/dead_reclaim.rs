//! The reconciler sends again an escrow reclaim released as dead
//! (`checkout::reconcile::retry_dead_reclaims`), fenced like any re-armed
//! claim, up to `MAX_DEAD_RECLAIM_RETRIES` released transactions.

use super::*;
use crate::checkout::reconcile::{DeadReclaim, MAX_DEAD_RECLAIM_RETRIES, rearm_dead_reclaim};

/// Records an escrow reclaim whose send never reached the node and has the
/// reconciler release it as dead. Returns the released hash.
async fn released_reclaim(
    state: &SharedState,
    chain: &ScriptedChain,
    pool: &PgPool,
    key: &str,
) -> String {
    chain
        .drop_sends
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let app = router(state.clone());
    let body = json!({ "collection": CLAIM_COLLECTION, "tokenId": "7" });
    let (status, reply) = keyed_post(&app, "/v1/escrow/reclaim", key, &body).await;
    assert_eq!(status, 504, "recorded, but its send failed: {reply}");
    let dead = recorded_action(pool, "escrow_actions", key)
        .await
        .tx_hash
        .unwrap();
    take_the_recorded_nonce(chain);
    assert_eq!(escrow_pass(state).await, 0, "the first dead look");
    age_action_dead_look(pool, "escrow_actions", key).await;
    assert_eq!(escrow_pass(state).await, 1, "released as dead");
    let row = recorded_action(pool, "escrow_actions", key).await;
    assert_eq!((row.status.as_str(), row.tx_hash), ("error", None));
    assert_eq!(row.released_tx_hashes, Some(vec![dead.clone()]));
    dead
}

/// Inserts a reclaim row as a dead release would leave it, idle for an hour.
async fn seeded_reclaim(
    pool: &PgPool,
    key: &str,
    escrow: &str,
    released: Option<Vec<String>>,
) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO shop.escrow_actions (idempotency_key, action, collection, token_id, \
         escrow_address, chain_id, status, released_tx_hashes, updated_at) \
         VALUES ($1, 'reclaim', $2, '7', $3, 137, 'error', $4, \
                 timezone('UTC', now()) - interval '1 hour') RETURNING id",
    )
    .bind(key)
    .bind(CLAIM_COLLECTION)
    .bind(escrow)
    .bind(released)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn some_hash(byte: u8) -> String {
    format!("{:#x}", B256::repeat_byte(byte))
}

/// A reclaim released as dead is re-armed and sent again by the next pass,
/// and its new transaction confirms; the grant is not touched.
#[tokio::test]
async fn a_reclaim_released_as_dead_is_sent_again_by_the_reconciler() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_retry").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let key = format!("admin:reclaim:{}", Uuid::new_v4());
    let dead = released_reclaim(&state, &chain, &db.pool, &key).await;
    assert!(chain.accepted_hashes().is_empty());

    assert!(escrow_pass(&state).await >= 1, "the reclaim is sent again");
    let fresh = chain.accepted_hashes();
    assert_eq!(fresh.len(), 1, "one new reclaim: {fresh:?}");
    assert_ne!(fresh[0], dead);
    escrow_pass(&state).await;
    let row = recorded_action(&db.pool, "escrow_actions", &key).await;
    assert_eq!(
        (row.status.as_str(), row.tx_hash.as_deref()),
        ("confirmed", Some(fresh[0].as_str()))
    );
    assert_eq!(row.released_tx_hashes, Some(vec![dead]));
    assert_eq!(chain.accepted_hashes().len(), 1, "nothing else was sent");
    db.drop().await;
}

/// A released reclaim that mined after all is recorded again by the retry,
/// and nothing new is signed.
#[tokio::test]
async fn a_released_reclaim_that_mined_after_all_is_restored_not_resent() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_late").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let key = format!("admin:reclaim:{}", Uuid::new_v4());
    let dead = released_reclaim(&state, &chain, &db.pool, &key).await;

    chain.mined_elsewhere.lock().unwrap().push(dead.clone());
    escrow_pass(&state).await;
    escrow_pass(&state).await;
    let row = recorded_action(&db.pool, "escrow_actions", &key).await;
    assert_eq!(
        (row.status.as_str(), row.tx_hash.as_deref()),
        ("confirmed", Some(dead.as_str()))
    );
    assert_eq!(row.released_tx_hashes, Some(vec![]));
    assert!(
        chain.accepted_hashes().is_empty(),
        "nothing new was signed or sent"
    );
    db.drop().await;
}

/// The retry leaves alone a reclaim at the cap, a reclaim that failed before
/// its record (no released hash), a row naming another escrow, and every
/// row while broadcasting is paused.
#[tokio::test]
async fn capped_unreleased_and_foreign_reclaims_are_not_sent_again() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_left").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let capped: Vec<String> = (1..=MAX_DEAD_RECLAIM_RETRIES)
        .map(|n| some_hash(n as u8))
        .collect();
    let foreign = "0x00000000000000000000000000000000000000e5";
    let rows = [
        seeded_reclaim(&db.pool, "admin:reclaim:capped", ESCROW, Some(capped)).await,
        seeded_reclaim(&db.pool, "admin:reclaim:unrecorded", ESCROW, None).await,
        seeded_reclaim(&db.pool, "admin:reclaim:empty", ESCROW, Some(vec![])).await,
        seeded_reclaim(
            &db.pool,
            "admin:reclaim:foreign",
            foreign,
            Some(vec![some_hash(9)]),
        )
        .await,
    ];
    let paused = seeded_reclaim(
        &db.pool,
        "admin:reclaim:paused",
        ESCROW,
        Some(vec![some_hash(10)]),
    )
    .await;
    state
        .relayer_control
        .set_enabled(false, "operator")
        .await
        .unwrap();

    assert_eq!(escrow_pass(&state).await, 0);
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    for id in rows.into_iter().chain([paused]) {
        let status: String =
            sqlx::query_scalar("SELECT status FROM shop.escrow_actions WHERE id = $1")
                .bind(id)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(status, "error", "row {id} is left as it was");
    }

    state
        .relayer_control
        .set_enabled(true, "operator")
        .await
        .unwrap();
    escrow_pass(&state).await;
    assert_eq!(
        chain.accepted_hashes().len(),
        1,
        "only the retryable row is sent once broadcasting resumes"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM shop.escrow_actions WHERE id = $1")
        .bind(paused)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_ne!(status, "error");
    db.drop().await;
}

/// Two overlapping passes send a released reclaim at most once, and a pass
/// that read the row before another re-armed it re-arms nothing.
#[tokio::test]
async fn overlapping_passes_send_a_released_reclaim_once() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_overlap").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let id = seeded_reclaim(
        &db.pool,
        "admin:reclaim:overlap",
        ESCROW,
        Some(vec![some_hash(7)]),
    )
    .await;
    let stale: DeadReclaim = sqlx::query_as(
        "SELECT id, collection, token_id, escrow_address, \
         cardinality(released_tx_hashes) AS released, updated_at \
         FROM shop.escrow_actions WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    tokio::join!(escrow_pass(&state), escrow_pass(&state));
    assert_eq!(chain.accepted_hashes().len(), 1, "one reclaim was sent");
    let row = recorded_action(&db.pool, "escrow_actions", "admin:reclaim:overlap").await;
    assert_eq!(
        row.tx_hash.as_deref(),
        Some(chain.accepted_hashes()[0].as_str())
    );

    // The row is `sent` now; put it back to `error` with the same released
    // hashes, as a failure before its record would: the stale read still
    // differs in `updated_at`, so it re-arms nothing.
    sqlx::query(
        "UPDATE shop.escrow_actions SET status = 'error', tx_hash = NULL, signed_tx = NULL, \
         updated_at = timezone('UTC', now()) WHERE id = $1",
    )
    .bind(id)
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(rearm_dead_reclaim(&db.pool, &stale).await.unwrap(), None);
    assert_eq!(
        recorded_action(&db.pool, "escrow_actions", "admin:reclaim:overlap")
            .await
            .status,
        "error"
    );
    db.drop().await;
}
