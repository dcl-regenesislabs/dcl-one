//! Takeover of escrow action and NAME transfer claims left `pending` with no
//! recorded transaction: refused while the claim is fresh, taken over (and
//! sent once) after the grace period, never for a row kept from before
//! write-ahead claims or for another action under the same key, and a
//! keyless escrow action left `pending` is marked `error` by the reconciler.

use super::*;
use crate::checkout::recorded::{self, Ledger};

const RELEASE: &str = "/v1/escrow/release";
const TRANSFER: &str = "/v1/broker/names/transfer";

fn release_body() -> Value {
    json!({ "collection": CLAIM_COLLECTION, "tokenId": "7", "buyer": BUYER })
}

/// The claim the release handler makes for [`release_body`].
async fn claim_release(pool: &PgPool, key: &str, at: chrono::NaiveDateTime) -> Claim {
    claim_escrow_action(
        pool,
        &EscrowActionClaim {
            key,
            action: "release",
            collection: CLAIM_COLLECTION,
            token_id: "7",
            buyer: Some(BUYER),
            escrow_address: ESCROW,
            chain_id: 137,
        },
        at,
    )
    .await
    .expect("claim")
}

/// Moves a row's `updated_at` past the takeover delay, as a caller that
/// stopped after its claim leaves it.
async fn age_claim(pool: &PgPool, table: &str, key: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.{table} SET updated_at = updated_at - interval '3 minutes' \
         WHERE idempotency_key = $1"
    )))
    .bind(key)
    .execute(pool)
    .await
    .unwrap();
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
        to: ESCROW.parse().unwrap(),
        data: Bytes::new(),
    }
}

/// A release whose caller stopped after its claim answers 409 and sends
/// nothing until the grace passes; then the same key takes it over and sends
/// once, and the stopped caller, resuming with its claim time, records and
/// sends nothing.
#[tokio::test]
async fn an_abandoned_escrow_claim_is_taken_over_after_the_grace_and_sent_once() {
    let Some(db) = crate::test_db::OwnDatabase::create("escrow_takeover").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let app = router(state.clone());
    let key = format!("release:{}", Uuid::new_v4());
    let abandoned_at = now();
    assert!(claim_release(&db.pool, &key, abandoned_at).await.claimed);

    let (status, reply) = keyed_post(&app, RELEASE, &key, &release_body()).await;
    assert_eq!(status, 409, "a fresh claim is in flight: {reply}");
    assert!(chain.accepted_hashes().is_empty());
    assert_eq!(
        recorded_action(&db.pool, "escrow_actions", &key)
            .await
            .status,
        "pending"
    );

    age_claim(&db.pool, "escrow_actions", &key).await;
    let abandoned_at = abandoned_at - chrono::Duration::minutes(3);
    let (status, reply) = keyed_post(&app, RELEASE, &key, &release_body()).await;
    assert_eq!(status, 200, "a stale claim is taken over: {reply}");
    let sent = chain.accepted_hashes();
    assert_eq!(sent.len(), 1);
    assert_eq!(reply["txHash"], sent[0].as_str());
    let row = recorded_action(&db.pool, "escrow_actions", &key).await;
    assert_eq!(
        (row.status.as_str(), row.tx_hash.as_deref()),
        ("sent", Some(sent[0].as_str()))
    );

    let id = recorded::id_of(&db.pool, Ledger::EscrowActions, &key)
        .await
        .unwrap();
    let signer = state.transaction.direct_signer().unwrap();
    let late = recorded::send_recorded(
        &db.pool,
        signer,
        Ledger::EscrowActions,
        id,
        abandoned_at,
        noop_call(),
    )
    .await;
    assert!(matches!(late, Err(ApiError::Conflict(_))), "{late:?}");
    assert_eq!(
        chain.accepted_hashes().len(),
        1,
        "the stopped caller sent nothing"
    );

    let (status, reply) = keyed_post(&app, RELEASE, &key, &release_body()).await;
    assert_eq!(
        (status, reply["txHash"].as_str()),
        (200, Some(sent[0].as_str()))
    );
    assert_eq!(chain.accepted_hashes().len(), 1, "a replay sends nothing");
    db.drop().await;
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
        now(),
    )
    .await
    .unwrap();
    assert!(claim.claimed);
    let body = json!({ "tokenId": "7", "toAddress": BUYER });

    let (status, reply) = keyed_post(&app, TRANSFER, &key, &body).await;
    assert_eq!(status, 409, "a fresh claim is in flight: {reply}");
    assert!(chain.accepted_hashes().is_empty());

    age_claim(&db.pool, "name_transfers", &key).await;
    let elsewhere = json!({ "tokenId": "7", "toAddress": ESCROW });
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
    let Some(db) = crate::test_db::OwnDatabase::create("escrow_takeover_race").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let app = router(state.clone());

    let key = format!("release:{}", Uuid::new_v4());
    assert!(claim_release(&db.pool, &key, now()).await.claimed);
    age_claim(&db.pool, "escrow_actions", &key).await;
    let at = now();
    let (a, b) = tokio::join!(
        claim_release(&db.pool, &key, at),
        claim_release(&db.pool, &key, at + chrono::Duration::milliseconds(1)),
    );
    assert_eq!(
        [a.rearmed, b.rearmed].iter().filter(|r| **r).count(),
        1,
        "{a:?} {b:?}"
    );
    assert!(!a.claimed && !b.claimed);

    let key = format!("release:{}", Uuid::new_v4());
    assert!(claim_release(&db.pool, &key, now()).await.claimed);
    age_claim(&db.pool, "escrow_actions", &key).await;
    let body = release_body();
    let (first, second) = tokio::join!(
        keyed_post(&app, RELEASE, &key, &body),
        keyed_post(&app, RELEASE, &key, &body),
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
    let Some(db) = crate::test_db::OwnDatabase::create("escrow_takeover_legacy").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let key = format!("release:{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO shop.escrow_actions (idempotency_key, action, collection, token_id, buyer, \
         escrow_address, chain_id, status, updated_at) VALUES ($1, 'release', $2, '7', $3, $4, 137, \
         'pending', timezone('UTC', now()) - interval '1 day')",
    )
    .bind(&key)
    .bind(CLAIM_COLLECTION)
    .bind(BUYER)
    .bind(ESCROW)
    .execute(&db.pool)
    .await
    .unwrap();
    let app = router(state.clone());
    let (status, reply) = keyed_post(&app, RELEASE, &key, &release_body()).await;
    assert_eq!(status, 409, "{reply}");
    assert!(
        reply.to_string().contains("manual reconciliation"),
        "{reply}"
    );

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
    for (table, key) in [("escrow_actions", &key), ("name_transfers", &transfer)] {
        assert_eq!(
            recorded_action(&db.pool, table, key).await.status,
            "pending"
        );
    }
    db.drop().await;
}

/// A key reused for another escrow action or item never re-arms the row,
/// whether it is `error` or a stale `pending`; a reclaim (no buyer) with the
/// same fields still re-arms.
#[tokio::test]
async fn an_escrow_rearm_for_another_action_is_refused() {
    let Some(db) = crate::test_db::OwnDatabase::create("escrow_rearm_fields").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let app = router(state.clone());

    let key = format!("release:{}", Uuid::new_v4());
    assert!(claim_release(&db.pool, &key, now()).await.claimed);
    age_claim(&db.pool, "escrow_actions", &key).await;
    let other_token = json!({ "collection": CLAIM_COLLECTION, "tokenId": "8", "buyer": BUYER });
    let (status, reply) = keyed_post(&app, RELEASE, &key, &other_token).await;
    assert_eq!(status, 409, "{reply}");
    assert!(reply.to_string().contains("another"), "{reply}");
    let reclaim = json!({ "collection": CLAIM_COLLECTION, "tokenId": "7" });
    let (status, reply) = keyed_post(&app, "/v1/escrow/reclaim", &key, &reclaim).await;
    assert_eq!(status, 409, "{reply}");
    assert!(reply.to_string().contains("another"), "{reply}");

    sqlx::query("UPDATE shop.escrow_actions SET status = 'error' WHERE idempotency_key = $1")
        .bind(&key)
        .execute(&db.pool)
        .await
        .unwrap();
    let other_buyer = json!({ "collection": CLAIM_COLLECTION, "tokenId": "7", "buyer": ESCROW });
    let (status, reply) = keyed_post(&app, RELEASE, &key, &other_buyer).await;
    assert_eq!(status, 409, "{reply}");
    assert!(reply.to_string().contains("another"), "{reply}");
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    assert_eq!(
        recorded_action(&db.pool, "escrow_actions", &key)
            .await
            .status,
        "error"
    );

    let reclaim_key = format!("reclaim:{}", Uuid::new_v4());
    let (status, _) = keyed_post(&app, "/v1/escrow/reclaim", &reclaim_key, &reclaim).await;
    assert_eq!(status, 200);
    sqlx::query(
        "UPDATE shop.escrow_actions SET status = 'error', tx_hash = NULL, signed_tx = NULL \
         WHERE idempotency_key = $1",
    )
    .bind(&reclaim_key)
    .execute(&db.pool)
    .await
    .unwrap();
    let (status, reply) = keyed_post(&app, "/v1/escrow/reclaim", &reclaim_key, &reclaim).await;
    assert_eq!(status, 200, "the same reclaim re-arms: {reply}");
    assert_eq!(chain.accepted_hashes().len(), 2);
    db.drop().await;
}

/// The reconciler marks a keyless escrow action left `pending` with nothing
/// recorded `error` once the grace passes, and leaves a fresh one, a keyed
/// one and one kept from before write-ahead claims alone.
#[tokio::test]
async fn a_stale_keyless_escrow_action_is_marked_error_by_the_reconciler() {
    let Some(db) = crate::test_db::OwnDatabase::create("escrow_keyless_stale").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let insert = |key: Option<String>, write_ahead: bool, age_minutes: i64| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "INSERT INTO shop.escrow_actions (idempotency_key, action, chain_id, status, \
                 write_ahead, updated_at) VALUES ($1, 'reclaim', 137, 'pending', $2, $3) RETURNING id",
            )
            .bind(key)
            .bind(write_ahead)
            .bind(now() - chrono::Duration::minutes(age_minutes))
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let stale = insert(None, true, 10).await;
    let fresh = insert(None, true, -10).await;
    let legacy = insert(None, false, 10).await;
    let keyed = insert(Some(format!("reclaim:{}", Uuid::new_v4())), true, 10).await;

    let signer = state.transaction.direct_signer().unwrap();
    let clock = now();
    let pass = || crate::checkout::reconcile::reconcile_escrow_actions_once(&state, signer, clock);
    assert_eq!(pass().await.unwrap(), 1);
    assert_eq!(pass().await.unwrap(), 0, "a second pass changes nothing");
    for (id, want) in [
        (stale, "error"),
        (fresh, "pending"),
        (legacy, "pending"),
        (keyed, "pending"),
    ] {
        let status: String =
            sqlx::query_scalar("SELECT status FROM shop.escrow_actions WHERE id = $1")
                .bind(id)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(status, want, "row {id}");
    }
    assert!(chain.accepted_hashes().is_empty());
    db.drop().await;
}

/// The fence the takeover relies on is the claim time alone: a claim re-armed
/// at T1 and not yet recorded is still `pending` with no `tx_hash`, so only
/// `updated_at = claimed_at` stops the abandoned caller. Its send records and
/// sends nothing and leaves the row as T1's claimant holds it; T1's own send
/// then goes out once. The same holds for a NAME transfer, and for a keyless
/// escrow action the reconciler marked `error`.
#[tokio::test]
async fn the_claim_time_alone_fences_the_abandoned_caller() {
    let Some(db) = crate::test_db::OwnDatabase::create("takeover_fence").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let polygon = state.transaction.direct_signer().unwrap();

    let key = format!("release:{}", Uuid::new_v4());
    let abandoned_at = now() - chrono::Duration::minutes(5);
    assert!(claim_release(&db.pool, &key, abandoned_at).await.claimed);
    let t1 = now();
    assert!(claim_release(&db.pool, &key, t1).await.rearmed);
    let id = recorded::id_of(&db.pool, Ledger::EscrowActions, &key)
        .await
        .unwrap();
    let late = recorded::send_recorded(
        &db.pool,
        polygon,
        Ledger::EscrowActions,
        id,
        abandoned_at,
        noop_call(),
    )
    .await;
    assert!(matches!(late, Err(ApiError::Conflict(_))), "{late:?}");
    assert!(chain.accepted_hashes().is_empty(), "nothing was sent");
    assert!(
        pending_at(&db.pool, "escrow_actions", &key, t1).await,
        "T1's claim is untouched"
    );
    let sent = recorded::send_recorded(
        &db.pool,
        polygon,
        Ledger::EscrowActions,
        id,
        t1,
        noop_call(),
    )
    .await
    .unwrap();
    assert_eq!(chain.accepted_hashes(), vec![sent]);

    let eth = state.eth_signer.as_ref().unwrap();
    let transfer = format!("transfer-{}", Uuid::new_v4());
    let registrar = registrar_of(&state);
    let claim = |at| {
        let pool = db.pool.clone();
        let transfer = transfer.clone();
        let registrar = registrar.clone();
        async move {
            claim_name_transfer(
                &pool,
                &NameTransferClaim {
                    key: &transfer,
                    registrar: &registrar,
                    token_id: "7",
                    from_address: BUYER,
                    to_address: BUYER,
                    chain_id: 1,
                },
                at,
            )
            .await
            .unwrap()
        }
    };
    assert!(claim(abandoned_at).await.claimed);
    let t1 = now();
    assert!(claim(t1).await.rearmed);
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
    assert_eq!(chain.accepted_hashes().len(), 1, "nothing more was sent");
    assert!(pending_at(&db.pool, "name_transfers", &transfer, t1).await);
    recorded::send_recorded(&db.pool, eth, Ledger::NameTransfers, id, t1, noop_call())
        .await
        .unwrap();
    assert_eq!(
        chain.accepted_hashes().len(),
        2,
        "T1's transfer went out once"
    );

    let keyless: i64 = sqlx::query_scalar(
        "INSERT INTO shop.escrow_actions (action, chain_id, status, write_ahead, created_at, \
         updated_at) VALUES ('reclaim', 137, 'pending', true, $1, $1) RETURNING id",
    )
    .bind(abandoned_at)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        crate::checkout::reconcile::reconcile_escrow_actions_once(&state, polygon, now())
            .await
            .unwrap(),
        1
    );
    let late = recorded::send_recorded(
        &db.pool,
        polygon,
        Ledger::EscrowActions,
        keyless,
        abandoned_at,
        noop_call(),
    )
    .await;
    assert!(matches!(late, Err(ApiError::Conflict(_))), "{late:?}");
    assert_eq!(chain.accepted_hashes().len(), 2, "nothing more was sent");
    let (status, hash): (String, Option<String>) =
        sqlx::query_as("SELECT status, tx_hash FROM shop.escrow_actions WHERE id = $1")
            .bind(keyless)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((status.as_str(), hash), ("error", None));
    db.drop().await;
}

/// The escrow claim stores the token id in canonical decimal, so a retry
/// spelling it with leading zeros names the same row; a row claimed under
/// another escrow address is refused with a message naming the change, and
/// nothing is sent.
#[tokio::test]
async fn escrow_claims_compare_the_normalized_token_and_name_an_escrow_change() {
    let Some(db) = crate::test_db::OwnDatabase::create("escrow_rearm_token").await else {
        return;
    };
    let chain = Arc::new(ScriptedChain::default());
    let state = scripted_escrow_state(&db.pool, chain.clone()).await;
    let app = router(state.clone());

    let key = format!("release:{}", Uuid::new_v4());
    assert!(claim_release(&db.pool, &key, now()).await.claimed);
    age_claim(&db.pool, "escrow_actions", &key).await;
    let padded = json!({ "collection": CLAIM_COLLECTION, "tokenId": "007", "buyer": BUYER });
    let (status, reply) = keyed_post(&app, RELEASE, &key, &padded).await;
    assert_eq!(status, 200, "007 names token 7: {reply}");
    assert_eq!(chain.accepted_hashes().len(), 1);

    let moved = format!("release:{}", Uuid::new_v4());
    assert!(claim_release(&db.pool, &moved, now()).await.claimed);
    sqlx::query(
        "UPDATE shop.escrow_actions SET status = 'error', escrow_address = $2 \
         WHERE idempotency_key = $1",
    )
    .bind(&moved)
    .bind(BUYER)
    .execute(&db.pool)
    .await
    .unwrap();
    let (status, reply) = keyed_post(&app, RELEASE, &moved, &release_body()).await;
    assert_eq!(status, 409, "{reply}");
    assert!(
        reply.to_string().contains("escrow address changed"),
        "{reply}"
    );
    assert_eq!(chain.accepted_hashes().len(), 1, "nothing more was sent");
    db.drop().await;
}
