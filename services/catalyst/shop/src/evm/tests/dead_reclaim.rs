//! The reconciler sends again an escrow reclaim released as dead
//! (`checkout::reconcile::retry_dead_reclaims`), fenced like any re-armed
//! claim, while it has fewer than `MAX_RELEASED_RECLAIM_TXS` released
//! transactions, its retry has not failed before its record, it is at most
//! seven days old and, for an admin grant reclaim, its grant is revoked.

use std::sync::atomic::Ordering::SeqCst;

use super::*;
use crate::checkout::reconcile::{DeadReclaim, MAX_RELEASED_RECLAIM_TXS, rearm_dead_reclaim};
use crate::credits::escrow::Broker;

/// Records an escrow reclaim whose send never reached the node and has the
/// reconciler release it as dead. Returns the released hash.
async fn released_reclaim(
    state: &SharedState,
    chain: &ScriptedChain,
    pool: &PgPool,
    key: &str,
) -> String {
    chain.drop_sends.store(1, SeqCst);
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

/// A usage grant held in escrow under `escrow_ref`, in `status`.
async fn escrow_grant(pool: &PgPool, escrow_ref: &str, status: &str) {
    sqlx::query(
        "INSERT INTO shop.usage_grants (grantee_address, urn, token_id, collection, category, \
         escrow_ref, unlock_at, status) VALUES ($1, 'urn:test:dead-reclaim', '7', $2, \
         'wearable', $3, timezone('UTC', now()) + interval '1 day', $4)",
    )
    .bind(BUYER)
    .bind(CLAIM_COLLECTION)
    .bind(escrow_ref)
    .bind(status)
    .execute(pool)
    .await
    .unwrap();
}

async fn action_status(pool: &PgPool, id: i64) -> String {
    sqlx::query_scalar("SELECT status FROM shop.escrow_actions WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn dead_reclaim_row(pool: &PgPool, id: i64) -> DeadReclaim {
    sqlx::query_as(
        "SELECT id, collection, token_id, escrow_address, updated_at \
         FROM shop.escrow_actions WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Makes the scripted relayer's first `n` nonces taken by finalized
/// transactions of another sender.
fn take_nonces(chain: &ScriptedChain, n: u32) {
    chain.taken_nonces.store(n, SeqCst);
    chain.finalized_taken_nonces.store(n, SeqCst);
}

fn some_hash(byte: u8) -> String {
    format!("{:#x}", B256::repeat_byte(byte))
}

/// A reclaim released as dead is re-armed and sent again by the next pass,
/// and its new transaction confirms.
#[tokio::test]
async fn a_reclaim_released_as_dead_is_sent_again_by_the_reconciler() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_retry").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let key = format!("reclaim:{}", Uuid::new_v4());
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
    let key = format!("reclaim:{}", Uuid::new_v4());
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

/// The retry leaves alone a reclaim at the cap, one whose retry already
/// failed before its record, one claimed more than seven days ago, a reclaim
/// that failed before its record (no released hash), a row naming another
/// escrow, an admin grant reclaim whose grant is still active, and every row
/// while broadcasting is paused. An admin grant reclaim whose grant is
/// revoked is sent again.
#[tokio::test]
async fn only_retryable_reclaims_are_sent_again() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_left").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let capped: Vec<String> = (1..=MAX_RELEASED_RECLAIM_TXS)
        .map(|n| some_hash(n as u8))
        .collect();
    let foreign = "0x00000000000000000000000000000000000000e5";
    let one = |byte| Some(vec![some_hash(byte)]);
    let stopped = seeded_reclaim(&db.pool, "reclaim:stopped", ESCROW, one(11)).await;
    sqlx::query("UPDATE shop.escrow_actions SET retry_released_count = 1 WHERE id = $1")
        .bind(stopped)
        .execute(&db.pool)
        .await
        .unwrap();
    let old = seeded_reclaim(&db.pool, "reclaim:old", ESCROW, one(12)).await;
    sqlx::query(
        "UPDATE shop.escrow_actions SET created_at = timezone('UTC', now()) - interval '8 days' \
         WHERE id = $1",
    )
    .bind(old)
    .execute(&db.pool)
    .await
    .unwrap();
    escrow_grant(&db.pool, "active-ref", "active").await;
    escrow_grant(&db.pool, "revoked-ref", "revoked").await;
    let left = [
        seeded_reclaim(&db.pool, "reclaim:capped", ESCROW, Some(capped)).await,
        seeded_reclaim(&db.pool, "reclaim:unrecorded", ESCROW, None).await,
        seeded_reclaim(&db.pool, "reclaim:empty", ESCROW, Some(vec![])).await,
        seeded_reclaim(&db.pool, "reclaim:foreign", foreign, one(9)).await,
        seeded_reclaim(&db.pool, "admin:reclaim:active-ref", ESCROW, one(13)).await,
        stopped,
        old,
    ];
    let retryable = seeded_reclaim(&db.pool, "admin:reclaim:revoked-ref", ESCROW, one(10)).await;
    state
        .relayer_control
        .set_enabled(false, "operator")
        .await
        .unwrap();

    assert_eq!(escrow_pass(&state).await, 0);
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    for id in left.iter().copied().chain([retryable]) {
        assert_eq!(action_status(&db.pool, id).await, "error", "row {id}");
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
    assert_ne!(action_status(&db.pool, retryable).await, "error");
    for id in left {
        assert_eq!(action_status(&db.pool, id).await, "error", "row {id}");
    }
    db.drop().await;
}

/// Two overlapping passes send a released reclaim once, and a pass that read
/// the row before another re-armed it re-arms nothing.
#[tokio::test]
async fn overlapping_passes_send_a_released_reclaim_once() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_overlap").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let key = "reclaim:overlap";
    let id = seeded_reclaim(&db.pool, key, ESCROW, Some(vec![some_hash(7)])).await;
    let stale = dead_reclaim_row(&db.pool, id).await;

    tokio::join!(escrow_pass(&state), escrow_pass(&state));
    assert_eq!(chain.accepted_hashes().len(), 1, "one reclaim was sent");
    let row = recorded_action(&db.pool, "escrow_actions", key).await;
    assert_eq!(
        row.tx_hash.as_deref(),
        Some(chain.accepted_hashes()[0].as_str())
    );

    // Put the row back to `error` as a later release would: the stale read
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
    assert_eq!(action_status(&db.pool, id).await, "error");
    db.drop().await;
}

/// The admin reclaim cannot re-arm a row the reconciler re-armed: it answers
/// a conflict and sends nothing.
#[tokio::test]
async fn the_admin_reclaim_does_not_resend_a_row_the_reconciler_rearmed() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_admin_race").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    escrow_grant(&db.pool, "race-ref", "revoked").await;
    let key = "admin:reclaim:race-ref";
    let id = seeded_reclaim(&db.pool, key, ESCROW, Some(vec![some_hash(5)])).await;
    let read = dead_reclaim_row(&db.pool, id).await;
    assert!(rearm_dead_reclaim(&db.pool, &read).await.unwrap().is_some());

    let broker = crate::credits::escrow::EconomyBroker::new(state.clone());
    let refused = broker.reclaim(CLAIM_COLLECTION, "7", key).await;
    let refused = refused.expect_err("the reconciler holds the claim");
    assert!(refused.to_string().contains("409"), "{refused}");
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    assert_eq!(action_status(&db.pool, id).await, "pending");
    db.drop().await;
}

/// A retry that fails before its record leaves the row `error` with the
/// released transactions it was re-armed with, and the reconciler does not
/// try it again.
#[tokio::test]
async fn a_retry_that_fails_before_its_record_is_not_tried_again() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_stop").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let key = "reclaim:stop";
    let id = seeded_reclaim(&db.pool, key, ESCROW, Some(vec![some_hash(3)])).await;

    chain.fail_nonce_reads.store(1_000, SeqCst);
    assert_eq!(escrow_pass(&state).await, 0);
    chain.fail_nonce_reads.store(0, SeqCst);
    let (status, tx_hash, retried): (String, Option<String>, Option<i32>) = sqlx::query_as(
        "SELECT status, tx_hash, retry_released_count FROM shop.escrow_actions WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), tx_hash, retried),
        ("error", None, Some(1)),
        "the retry failed before its record"
    );

    escrow_pass(&state).await;
    assert!(chain.accepted_hashes().is_empty(), "not tried again");
    assert_eq!(action_status(&db.pool, id).await, "error");
    db.drop().await;
}

/// Through real releases: a reclaim whose every transaction is dropped is
/// released, sent again, released again, and once it holds
/// `MAX_RELEASED_RECLAIM_TXS` released transactions it is not sent again.
#[tokio::test]
async fn a_reclaim_released_up_to_the_cap_is_not_sent_again() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_cap").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let key = format!("reclaim:{}", Uuid::new_v4());
    // Every send fails, so every recorded transaction is dropped.
    chain.drop_sends.store(1_000, SeqCst);
    let app = router(state.clone());
    let body = json!({ "collection": CLAIM_COLLECTION, "tokenId": "7" });
    let (status, reply) = keyed_post(&app, "/v1/escrow/reclaim", &key, &body).await;
    assert_eq!(status, 504, "{reply}");

    let cap = MAX_RELEASED_RECLAIM_TXS as usize;
    let mut recorded = Vec::new();
    for round in 1..=cap {
        let row = recorded_action(&db.pool, "escrow_actions", &key).await;
        assert_eq!(row.status, "sent", "round {round}: {row:?}");
        recorded.push(row.tx_hash.unwrap());
        // A finalized transaction of another sender takes this nonce.
        take_nonces(&chain, round as u32);
        escrow_pass(&state).await;
        age_action_dead_look(&db.pool, "escrow_actions", &key).await;
        escrow_pass(&state).await;
        let row = recorded_action(&db.pool, "escrow_actions", &key).await;
        assert_eq!(
            row.released_tx_hashes,
            Some(recorded.clone()),
            "round {round}"
        );
        // The next pass sends it again, below the cap.
        escrow_pass(&state).await;
    }
    let row = recorded_action(&db.pool, "escrow_actions", &key).await;
    assert_eq!(
        (row.status.as_str(), row.tx_hash),
        ("error", None),
        "at the cap the reclaim is not sent again"
    );
    assert_eq!(row.released_tx_hashes.map(|r| r.len()), Some(cap));
    escrow_pass(&state).await;
    assert_eq!(
        recorded_action(&db.pool, "escrow_actions", &key)
            .await
            .status,
        "error"
    );
    db.drop().await;
}

/// An admin grant reclaim whose send timed out after its record leaves the
/// grant active (the admin call failed before its revoke and refund). Once
/// it is released as dead, the reconciler does not send it; the operator's
/// retry of the admin call does, under the same key.
#[tokio::test]
async fn an_admin_reclaim_released_as_dead_waits_for_the_operator_while_its_grant_is_active() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_admin_grant").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let escrow_ref = format!("ref-{}", Uuid::new_v4());
    escrow_grant(&db.pool, &escrow_ref, "active").await;
    let key = format!("admin:reclaim:{escrow_ref}");
    let dead = released_reclaim(&state, &chain, &db.pool, &key).await;

    escrow_pass(&state).await;
    escrow_pass(&state).await;
    assert!(
        chain.accepted_hashes().is_empty(),
        "the reconciler leaves an admin reclaim whose grant is active"
    );
    assert_eq!(
        recorded_action(&db.pool, "escrow_actions", &key)
            .await
            .status,
        "error"
    );

    let broker = crate::credits::escrow::EconomyBroker::new(state.clone());
    let fresh = broker.reclaim(CLAIM_COLLECTION, "7", &key).await.unwrap();
    assert_ne!(fresh, dead);
    assert_eq!(chain.accepted_hashes(), vec![fresh.clone()]);
    db.drop().await;
}

/// An admin grant reclaim whose send timed out after its record, and which
/// the reconciler then re-sent and settled, replays its hash to the
/// operator's retry, so the admin call can finish its revoke and refund.
#[tokio::test]
async fn a_confirmed_admin_reclaim_replays_its_hash() {
    let Some(db) = crate::test_db::OwnDatabase::create("dead_reclaim_confirmed_replay").await
    else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let escrow_ref = format!("ref-{}", Uuid::new_v4());
    escrow_grant(&db.pool, &escrow_ref, "active").await;
    let key = format!("admin:reclaim:{escrow_ref}");
    let broker = crate::credits::escrow::EconomyBroker::new(state.clone());

    chain.drop_sends.store(1, SeqCst);
    assert!(broker.reclaim(CLAIM_COLLECTION, "7", &key).await.is_err());
    let recorded = recorded_action(&db.pool, "escrow_actions", &key)
        .await
        .tx_hash
        .unwrap();
    escrow_pass(&state).await;
    assert_eq!(
        recorded_action(&db.pool, "escrow_actions", &key)
            .await
            .status,
        "confirmed"
    );

    let replayed = broker.reclaim(CLAIM_COLLECTION, "7", &key).await.unwrap();
    assert_eq!(replayed, recorded);
    assert_eq!(
        chain.accepted_hashes(),
        vec![recorded],
        "nothing new was sent"
    );
    db.drop().await;
}
