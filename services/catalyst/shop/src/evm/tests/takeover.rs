//! Takeover of NAME transfer claims left `pending` with no recorded
//! transaction: refused while the claim is fresh, taken over (and sent once)
//! after the grace period, never for a row kept from before write-ahead
//! claims or for another transfer under the same key.

use super::*;
use crate::checkout::claims::{RECORDED_PENDING_TAKEOVER_SECS, StampedClaim};
use crate::checkout::recorded::{self, Ledger};

const TRANSFER: &str = "/v1/broker/names/transfer";
/// A recipient other than [`BUYER`].
const OTHER: &str = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";

/// The claim the transfer handler makes for token 7 to [`BUYER`].
async fn claim_transfer(pool: &PgPool, registrar: &str, key: &str) -> StampedClaim {
    claim_name_transfer(
        pool,
        &NameTransferClaim {
            key,
            registrar,
            token_id: "7",
            from_address: BUYER,
            to_address: BUYER,
            chain_id: 1,
        },
    )
    .await
    .expect("claim")
}

/// Moves a row's `updated_at` past the takeover delay, as a caller that
/// stopped after its claim leaves it, and returns the moved stamp (the
/// abandoned caller's claim time).
async fn age_claim(pool: &PgPool, table: &str, key: &str) -> chrono::NaiveDateTime {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.{table} SET updated_at = updated_at - make_interval(secs => $2) \
         WHERE idempotency_key = $1 RETURNING updated_at"
    )))
    .bind(key)
    .bind(f64::from(RECORDED_PENDING_TAKEOVER_SECS + 60))
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The NAME registrar of the state's names chain, as a claim stores it.
fn registrar_of(state: &SharedState) -> String {
    let contracts =
        super::super::contracts_addrs::NameContracts::for_chain(state.settings.names_chain_id)
            .unwrap();
    format!("{:#x}", contracts.registrar)
}

/// Whether the row under `key` is `pending`, with no `tx_hash` and
/// `updated_at` equal to `at`.
async fn pending_at(pool: &PgPool, table: &str, key: &str, at: chrono::NaiveDateTime) -> bool {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT status = 'pending' AND tx_hash IS NULL AND updated_at = $2 \
         FROM shop.{table} WHERE idempotency_key = $1"
    )))
    .bind(key)
    .bind(at)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn noop_call() -> crate::checkout::calls::BrokerCall {
    crate::checkout::calls::BrokerCall {
        to: OTHER.parse().unwrap(),
        data: Bytes::new(),
    }
}

/// A NAME transfer whose caller stopped after its claim is refused while
/// fresh and taken over after the grace, for the same recipient only.
#[tokio::test]
async fn an_abandoned_name_transfer_claim_is_taken_over_after_the_grace_and_sent_once() {
    let Some(db) = crate::test_db::OwnDatabase::create("name_transfer_takeover").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let (state, relayer) = scripted_state(&db.pool, chain.clone()).await;
    let app = router(state.clone());
    let registrar =
        super::super::contracts_addrs::NameContracts::for_chain(state.settings.names_chain_id)
            .unwrap()
            .registrar;
    let key = format!("transfer-{}", Uuid::new_v4());
    let claim = claim_name_transfer(
        &db.pool,
        &NameTransferClaim {
            key: &key,
            registrar: &format!("{registrar:#x}"),
            token_id: "7",
            from_address: &format!("{relayer:#x}"),
            to_address: BUYER,
            chain_id: i64::try_from(state.settings.names_chain_id).unwrap(),
        },
    )
    .await
    .unwrap();
    assert!(claim.claim.claimed);
    let body = json!({ "tokenId": "7", "toAddress": BUYER });

    let (status, reply) = keyed_post(&app, TRANSFER, &key, &body).await;
    assert_eq!(status, 409, "a fresh claim is in flight: {reply}");
    assert!(chain.accepted_hashes().is_empty());

    age_claim(&db.pool, "name_transfers", &key).await;
    let elsewhere = json!({ "tokenId": "7", "toAddress": OTHER });
    let (status, reply) = keyed_post(&app, TRANSFER, &key, &elsewhere).await;
    assert_eq!(status, 409, "{reply}");
    assert!(reply.to_string().contains("another"), "{reply}");
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    assert_eq!(
        recorded_action(&db.pool, "name_transfers", &key)
            .await
            .status,
        "pending"
    );

    let (status, reply) = keyed_post(&app, TRANSFER, &key, &body).await;
    assert_eq!(status, 200, "a stale claim is taken over: {reply}");
    let sent = chain.accepted_hashes();
    assert_eq!(sent.len(), 1);
    assert_eq!(reply["txHash"], sent[0].as_str());
    assert_eq!(
        recorded_action(&db.pool, "name_transfers", &key)
            .await
            .status,
        "confirmed"
    );
    db.drop().await;
}

/// Of two claims taking over one stale row at once, only one re-arms it, and
/// of two requests doing so only one transaction is sent.
#[tokio::test]
async fn concurrent_takeovers_of_a_stale_claim_send_once() {
    let Some(db) = crate::test_db::OwnDatabase::create("transfer_takeover_race").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_admin_state(&db.pool, chain.clone()).await;
    let app = router(state.clone());
    let registrar = registrar_of(&state);

    let key = format!("transfer-{}", Uuid::new_v4());
    assert!(
        claim_transfer(&db.pool, &registrar, &key)
            .await
            .claim
            .claimed
    );
    age_claim(&db.pool, "name_transfers", &key).await;
    let (a, b) = tokio::join!(
        claim_transfer(&db.pool, &registrar, &key),
        claim_transfer(&db.pool, &registrar, &key),
    );
    assert_eq!(
        [a.claim.rearmed, b.claim.rearmed]
            .iter()
            .filter(|r| **r)
            .count(),
        1,
        "{a:?} {b:?}"
    );
    assert!(!a.claim.claimed && !b.claim.claimed);

    let key = format!("transfer-{}", Uuid::new_v4());
    assert!(
        claim_transfer(&db.pool, &registrar, &key)
            .await
            .claim
            .claimed
    );
    age_claim(&db.pool, "name_transfers", &key).await;
    let body = json!({ "tokenId": "7", "toAddress": BUYER });
    let (first, second) = tokio::join!(
        keyed_post(&app, TRANSFER, &key, &body),
        keyed_post(&app, TRANSFER, &key, &body),
    );
    assert_eq!(chain.accepted_hashes().len(), 1, "{first:?} {second:?}");
    let sent = chain.accepted_hashes()[0].clone();
    for (status, reply) in [first, second] {
        assert!(
            status == 409 || (status == 200 && reply["txHash"] == sent.as_str()),
            "{status} {reply}"
        );
    }
    db.drop().await;
}

/// A `pending` row kept from before write-ahead claims may have been sent
/// before its record, so it is never taken over, however old, and the 409
/// says it needs manual reconciliation.
#[tokio::test]
async fn a_pending_row_without_write_ahead_is_never_taken_over() {
    let Some(db) = crate::test_db::OwnDatabase::create("transfer_takeover_legacy").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_admin_state(&db.pool, chain.clone()).await;
    let app = router(state.clone());
    let registrar = registrar_of(&state);
    let transfer = format!("transfer-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO shop.name_transfers (idempotency_key, registrar, token_id, from_address, \
         to_address, chain_id, status, updated_at) SELECT $1, $2, '7', $3, $3, 1, 'pending', \
         timezone('UTC', now()) - interval '1 day'",
    )
    .bind(&transfer)
    .bind(&registrar)
    .bind(BUYER)
    .execute(&db.pool)
    .await
    .unwrap();
    let body = json!({ "tokenId": "7", "toAddress": BUYER });
    let (status, reply) = keyed_post(&app, TRANSFER, &transfer, &body).await;
    assert_eq!(status, 409, "{reply}");
    assert!(
        reply.to_string().contains("manual reconciliation"),
        "{reply}"
    );
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    assert_eq!(
        recorded_action(&db.pool, "name_transfers", &transfer)
            .await
            .status,
        "pending"
    );
    db.drop().await;
}

/// A caller that stopped after its claim at T0 resumes after another took
/// the row over at T1: the takeover's re-arm leaves the row `pending` with
/// no `tx_hash`, so only `updated_at = claimed_at` stops the abandoned
/// caller. Its send records and sends nothing and leaves the row as T1's
/// claimant holds it; T1's own send then goes out once.
#[tokio::test]
async fn the_claim_time_alone_fences_the_abandoned_caller() {
    let Some(db) = crate::test_db::OwnDatabase::create("takeover_fence").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_admin_state(&db.pool, chain.clone()).await;
    let eth = state.eth_signer.as_ref().unwrap();
    let registrar = registrar_of(&state);
    let transfer = format!("transfer-{}", Uuid::new_v4());
    assert!(
        claim_transfer(&db.pool, &registrar, &transfer)
            .await
            .claim
            .claimed
    );
    let abandoned_at = age_claim(&db.pool, "name_transfers", &transfer).await;
    let takeover = claim_transfer(&db.pool, &registrar, &transfer).await;
    assert!(takeover.claim.rearmed);
    let t1 = takeover.claimed_at.unwrap();
    let id = recorded::id_of(&db.pool, Ledger::NameTransfers, &transfer)
        .await
        .unwrap();
    let late = recorded::send_recorded(
        &db.pool,
        eth,
        Ledger::NameTransfers,
        id,
        abandoned_at,
        noop_call(),
    )
    .await;
    assert!(matches!(late, Err(ApiError::Conflict(_))), "{late:?}");
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    assert!(
        pending_at(&db.pool, "name_transfers", &transfer, t1).await,
        "T1's claim is untouched"
    );
    let sent = recorded::send_recorded(&db.pool, eth, Ledger::NameTransfers, id, t1, noop_call())
        .await
        .unwrap();
    assert_eq!(
        chain.accepted_hashes(),
        vec![sent],
        "T1's transfer went out once"
    );
    db.drop().await;
}

/// A claim re-armed after a dead release first checks its released hashes,
/// and restores one that mined after all. That restore is fenced on the
/// claim time too: a caller whose claim was taken over while it was still
/// `pending` restores nothing and sends nothing, and the row stays the new
/// claimant's, which then restores the mined hash once.
#[tokio::test]
async fn a_taken_over_claim_restores_no_mined_released_hash() {
    let Some(db) = crate::test_db::OwnDatabase::create("takeover_restore_fence").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_admin_state(&db.pool, chain.clone()).await;
    let eth = state.eth_signer.as_ref().unwrap();
    let registrar = registrar_of(&state);
    let mined = format!("{:#x}", B256::repeat_byte(0x5c));
    chain.mined_elsewhere.lock().unwrap().push(mined.clone());

    let key = format!("transfer-{}", Uuid::new_v4());
    assert!(
        claim_transfer(&db.pool, &registrar, &key)
            .await
            .claim
            .claimed
    );
    sqlx::query(
        "UPDATE shop.name_transfers SET released_tx_hashes = ARRAY[$2] WHERE idempotency_key = $1",
    )
    .bind(&key)
    .bind(&mined)
    .execute(&db.pool)
    .await
    .unwrap();
    let abandoned_at = age_claim(&db.pool, "name_transfers", &key).await;
    let takeover = claim_transfer(&db.pool, &registrar, &key).await;
    assert!(takeover.claim.rearmed);
    let t1 = takeover.claimed_at.unwrap();
    let id = recorded::id_of(&db.pool, Ledger::NameTransfers, &key)
        .await
        .unwrap();

    let late = recorded::send_recorded(
        &db.pool,
        eth,
        Ledger::NameTransfers,
        id,
        abandoned_at,
        noop_call(),
    )
    .await;
    assert!(matches!(late, Err(ApiError::Conflict(_))), "{late:?}");
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    assert!(
        pending_at(&db.pool, "name_transfers", &key, t1).await,
        "the new claimant's row is untouched"
    );

    let restored =
        recorded::send_recorded(&db.pool, eth, Ledger::NameTransfers, id, t1, noop_call())
            .await
            .unwrap();
    assert_eq!(restored, mined, "the mined hash is restored, not resent");
    assert!(chain.accepted_hashes().is_empty(), "nothing new was signed");
    let row = recorded_action(&db.pool, "name_transfers", &key).await;
    assert_eq!(
        (row.status.as_str(), row.tx_hash.as_deref()),
        ("sent", Some(mined.as_str()))
    );
    db.drop().await;
}
