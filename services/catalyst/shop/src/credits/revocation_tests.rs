//! The revoker's sends (`settlement.rs`, [`Revoker`]): every transaction is
//! recorded before it is sent, fenced on `pending`, and every later write on
//! the status and hash a pass read, so overlapping passes send once and a
//! stale pass never rewrites an outcome.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alloy_signer_local::PrivateKeySigner;
use axum::Json;
use axum::routing::post;
use serde_json::{Value, json};

use super::settlement::{RevocationRow, RevocationStep, Revoker, release_dead_revocation};
use super::store::Credits;
use super::tests::OwnDatabase;
use crate::evm::chain::ChainComponent;

const CHAIN: i64 = 137;
const MANAGER: &str = "0x0000000000000000000000000000000000000001";

/// What the fake chain saw and answers: every raw transaction sent, the
/// receipt status (`0x1`, `0x0`) of the hashes that have one, the relayer's
/// transaction count at every block tag, and whether a transaction lookup
/// finds nothing.
struct Chain {
    sent: Vec<String>,
    receipts: HashMap<String, &'static str>,
    count: u64,
    /// The `finalized` count when it lags `count`.
    finalized: Option<u64>,
    unknown: bool,
    /// `eth_sendRawTransaction` answers an error and keeps nothing.
    refuse_sends: bool,
}

impl Default for Chain {
    fn default() -> Self {
        Self {
            sent: Vec::new(),
            receipts: HashMap::new(),
            count: 5,
            finalized: None,
            unknown: false,
            refuse_sends: false,
        }
    }
}

type Shared = Arc<Mutex<Chain>>;

/// A JSON-RPC endpoint with a 1559 fee market, the test's transaction count
/// at every block tag, and receipts only for the hashes the test settles.
async fn fake_chain() -> (String, Shared) {
    let shared: Shared = Arc::default();
    async fn handle(
        axum::extract::State(chain): axum::extract::State<Shared>,
        Json(req): Json<Value>,
    ) -> Json<Value> {
        let id = req.get("id").cloned().unwrap_or(json!(1));
        let ok = |v: Value| Json(json!({ "jsonrpc": "2.0", "id": id, "result": v }));
        match req["method"].as_str().unwrap_or("") {
            "eth_chainId" => ok(json!("0x89")),
            "eth_estimateGas" => ok(json!("0x5208")),
            "eth_gasPrice" => ok(json!("0x3b9aca00")),
            "eth_maxPriorityFeePerGas" => ok(json!("0x59682f00")),
            "eth_getTransactionCount" => {
                let chain = chain.lock().unwrap();
                let count = match (req["params"][1].as_str(), chain.finalized) {
                    (Some("finalized"), Some(finalized)) => finalized,
                    _ => chain.count,
                };
                ok(json!(format!("{count:#x}")))
            }
            "eth_blockNumber" => ok(json!("0x50")),
            "eth_getBlockByNumber" => ok(
                json!({ "number": "0x50", "baseFeePerGas": "0x3b9aca00", "timestamp": "0x6553f100" }),
            ),
            "eth_sendRawTransaction" => {
                if chain.lock().unwrap().refuse_sends {
                    return Json(
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "insufficient funds for gas * price + value" } }),
                    );
                }
                let raw = req["params"][0].as_str().unwrap_or("").to_string();
                let bytes = hex::decode(raw.trim_start_matches("0x")).unwrap_or_default();
                chain.lock().unwrap().sent.push(raw);
                ok(json!(format!("{:#x}", alloy_primitives::keccak256(&bytes))))
            }
            "eth_getTransactionReceipt" => {
                let hash = req["params"][0].as_str().unwrap_or("").to_lowercase();
                match chain.lock().unwrap().receipts.get(&hash) {
                    Some(status) => {
                        ok(json!({ "status": status, "blockNumber": "0x10", "logs": [] }))
                    }
                    None => ok(Value::Null),
                }
            }
            "eth_getTransactionByHash" => {
                if chain.lock().unwrap().unknown {
                    ok(Value::Null)
                } else {
                    ok(json!({ "hash": req["params"][0] }))
                }
            }
            _ => Json(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } }),
            ),
        }
    }
    let app = axum::Router::new()
        .route("/", post(handle))
        .with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake chain");
    let addr = listener.local_addr().expect("chain addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), shared)
}

/// A revoker over the fake chain with `key`: one per simulated process, so
/// no in-process lock orders two of them.
fn revoker(pool: &sqlx::PgPool, url: &str, key: &str) -> Revoker {
    let chain = Arc::new(ChainComponent::new(
        crate::http::Outbound::for_tests(),
        url,
        Duration::from_secs(5),
    ));
    Revoker::new(Credits::new(pool.clone()), chain, key, CHAIN).unwrap()
}

fn random_key() -> String {
    format!("0x{}", hex::encode(PrivateKeySigner::random().to_bytes()))
}

fn credit_hash(n: u64) -> String {
    format!("0x{n:064x}")
}

async fn enqueue(pool: &sqlx::PgPool, hash: &str) {
    sqlx::query(
        "INSERT INTO credits.revocations (credit_hash, authorization_id, chain_id, contract, reason) \
         VALUES ($1, 'auth', $2, $3, 'consumed')",
    )
    .bind(hash)
    .bind(CHAIN)
    .bind(MANAGER)
    .execute(pool)
    .await
    .unwrap();
}

/// `(status, tx_hash, signed_tx, attempts)` of a row.
async fn state(pool: &sqlx::PgPool, hash: &str) -> (String, Option<String>, Option<String>, i32) {
    sqlx::query_as(
        "SELECT status, tx_hash, signed_tx, attempts FROM credits.revocations WHERE credit_hash = $1",
    )
    .bind(hash)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn row(hash: &str, status: &str, tx_hash: Option<&str>, signed_tx: Option<&str>) -> RevocationRow {
    RevocationRow {
        credit_hash: hash.to_string(),
        contract: MANAGER.to_string(),
        status: status.to_string(),
        tx_hash: tx_hash.map(str::to_string),
        signed_tx: signed_tx.map(str::to_string),
    }
}

/// Two passes that read the same `pending` row (an overlapping lease, a
/// slow pass) broadcast one transaction: the record is fenced on `pending`,
/// and the pass that loses it sends nothing. A third pass from the same
/// stale read sends nothing either, and the row keeps the winner's bytes.
#[tokio::test]
async fn overlapping_passes_over_one_pending_row_send_once() {
    let Some(db) = OwnDatabase::create("revoke_overlap").await else {
        return;
    };
    let (url, chain) = fake_chain().await;
    let key = random_key();
    let (a, b) = (revoker(&db.pool, &url, &key), revoker(&db.pool, &url, &key));
    let hash = credit_hash(0xa1);
    enqueue(&db.pool, &hash).await;
    let stale = row(&hash, "pending", None, None);

    let (first, second) = tokio::join!(a.step(&stale), b.step(&stale));
    let mut steps = [first.unwrap(), second.unwrap()];
    steps.sort_by_key(|s| *s == RevocationStep::Sent);
    assert_eq!(steps, [RevocationStep::Nothing, RevocationStep::Sent]);
    assert_eq!(a.step(&stale).await.unwrap(), RevocationStep::Nothing);

    let sent = chain.lock().unwrap().sent.clone();
    assert_eq!(sent.len(), 1, "one broadcast for one row: {sent:?}");
    let (status, tx_hash, signed_tx, attempts) = state(&db.pool, &hash).await;
    assert_eq!(status, "sent");
    assert_eq!(
        signed_tx.as_deref(),
        Some(sent[0].as_str()),
        "the sent bytes are the recorded ones"
    );
    let own = format!(
        "{:#x}",
        alloy_primitives::keccak256(hex::decode(sent[0].trim_start_matches("0x")).unwrap())
    );
    assert_eq!(tx_hash.as_deref(), Some(own.as_str()));
    assert_eq!(attempts, 0, "losing the record is not a failure");
    db.drop().await;
}

/// A `sent` row with no receipt re-sends its recorded bytes; a stale pass
/// cannot move a confirmed row: not back to `sent` by a stale `pending`
/// read, not to `failed` by the reverted receipt of another hash.
#[tokio::test]
async fn a_stale_pass_never_rewrites_a_confirmed_revocation() {
    let Some(db) = OwnDatabase::create("revoke_stale").await else {
        return;
    };
    let (url, chain) = fake_chain().await;
    let revoker = revoker(&db.pool, &url, &random_key());
    let hash = credit_hash(0xb2);
    enqueue(&db.pool, &hash).await;
    let pending = row(&hash, "pending", None, None);
    assert_eq!(revoker.step(&pending).await.unwrap(), RevocationStep::Sent);
    let (_, tx_hash, signed_tx, _) = state(&db.pool, &hash).await;
    let (tx_hash, signed_tx) = (tx_hash.unwrap(), signed_tx.unwrap());
    let sent = row(&hash, "sent", Some(&tx_hash), Some(&signed_tx));

    assert_eq!(revoker.step(&sent).await.unwrap(), RevocationStep::Nothing);
    assert_eq!(
        chain.lock().unwrap().sent,
        [signed_tx.clone(), signed_tx.clone()],
        "no receipt yet: the same bytes go out again"
    );

    chain
        .lock()
        .unwrap()
        .receipts
        .insert(tx_hash.clone(), "0x1");
    assert_eq!(
        revoker.step(&sent).await.unwrap(),
        RevocationStep::Confirmed
    );

    let other = format!("0x{}", "cd".repeat(32));
    chain.lock().unwrap().receipts.insert(other.clone(), "0x0");
    let stale_other = row(&hash, "sent", Some(&other), None);
    assert_eq!(
        revoker.step(&stale_other).await.unwrap(),
        RevocationStep::Nothing
    );
    assert_eq!(
        revoker.step(&sent).await.unwrap(),
        RevocationStep::Nothing,
        "already confirmed"
    );
    assert_eq!(
        revoker.step(&pending).await.unwrap(),
        RevocationStep::Nothing
    );

    assert_eq!(chain.lock().unwrap().sent.len(), 2, "no pass signed again");
    let (status, kept_hash, _, attempts) = state(&db.pool, &hash).await;
    assert_eq!(status, "confirmed");
    assert_eq!(kept_hash.as_deref(), Some(tx_hash.as_str()));
    assert_eq!(attempts, 0);
    db.drop().await;
}

/// A dead recorded send returns to `pending` only for the hash the row
/// still holds and only once its first dead look is ten minutes old.
#[tokio::test]
async fn a_dead_send_is_released_only_after_a_confirmed_look() {
    let Some(db) = OwnDatabase::create("revoke_dead").await else {
        return;
    };
    let hash = credit_hash(0xc3);
    enqueue(&db.pool, &hash).await;
    let tx = format!("0x{}", "ab".repeat(32));
    sqlx::query(
        "UPDATE credits.revocations SET status = 'sent', tx_hash = $2, signed_tx = '0x00', \
             sent_at = timezone('UTC', now()), dead_seen_at = timezone('UTC', now()) \
         WHERE credit_hash = $1",
    )
    .bind(&hash)
    .bind(&tx)
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(
        !release_dead_revocation(&db.pool, &hash, &tx).await.unwrap(),
        "a fresh look releases nothing"
    );
    sqlx::query("UPDATE credits.revocations SET dead_seen_at = dead_seen_at - interval '11 minutes' WHERE credit_hash = $1")
        .bind(&hash)
        .execute(&db.pool)
        .await
        .unwrap();
    let other = format!("0x{}", "ef".repeat(32));
    assert!(
        !release_dead_revocation(&db.pool, &hash, &other)
            .await
            .unwrap(),
        "another hash releases nothing"
    );
    assert!(release_dead_revocation(&db.pool, &hash, &tx).await.unwrap());
    let (status, tx_hash, signed_tx, _) = state(&db.pool, &hash).await;
    assert_eq!(
        (status.as_str(), tx_hash, signed_tx),
        ("pending", None, None)
    );
    assert!(
        !release_dead_revocation(&db.pool, &hash, &tx).await.unwrap(),
        "once"
    );
    db.drop().await;
}

/// `dead_seen_at` of a row.
async fn dead_seen(pool: &sqlx::PgPool, hash: &str) -> Option<chrono::NaiveDateTime> {
    sqlx::query_scalar("SELECT dead_seen_at FROM credits.revocations WHERE credit_hash = $1")
        .bind(hash)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A recorded send that a finalized transaction outran (its nonce is taken,
/// neither receipt nor transaction is found) is first noted; a look that
/// finds it alive forgets the note; a second dead look ten minutes after the
/// first returns the row to `pending`, and the next step signs a new
/// transaction at the next nonce. A send recorded too long ago is never
/// released and spends an attempt at each look.
#[tokio::test]
async fn a_send_that_can_never_mine_is_signed_again_after_two_looks() {
    let Some(db) = OwnDatabase::create("revoke_dead_path").await else {
        return;
    };
    let (url, chain) = fake_chain().await;
    let revoker = revoker(&db.pool, &url, &random_key());
    let hash = credit_hash(0xd4);
    enqueue(&db.pool, &hash).await;
    let pending = row(&hash, "pending", None, None);
    assert_eq!(revoker.step(&pending).await.unwrap(), RevocationStep::Sent);
    let (_, first, first_raw, _) = state(&db.pool, &hash).await;
    let (first, first_raw) = (first.unwrap(), first_raw.unwrap());
    let sent = row(&hash, "sent", Some(&first), Some(&first_raw));

    {
        let mut chain = chain.lock().unwrap();
        chain.count = 6;
        chain.unknown = true;
    }
    assert_eq!(revoker.step(&sent).await.unwrap(), RevocationStep::Nothing);
    assert!(
        dead_seen(&db.pool, &hash).await.is_some(),
        "the first dead look is noted"
    );

    chain.lock().unwrap().unknown = false;
    assert_eq!(revoker.step(&sent).await.unwrap(), RevocationStep::Nothing);
    assert!(
        dead_seen(&db.pool, &hash).await.is_none(),
        "an alive look forgets it"
    );

    chain.lock().unwrap().unknown = true;
    assert_eq!(revoker.step(&sent).await.unwrap(), RevocationStep::Nothing);
    sqlx::query("UPDATE credits.revocations SET dead_seen_at = dead_seen_at - interval '11 minutes' WHERE credit_hash = $1")
        .bind(&hash)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(revoker.step(&sent).await.unwrap(), RevocationStep::Released);
    let (status, tx_hash, signed_tx, attempts) = state(&db.pool, &hash).await;
    assert_eq!(
        (status.as_str(), tx_hash, signed_tx, attempts),
        ("pending", None, None, 0)
    );
    assert_eq!(
        revoker.step(&sent).await.unwrap(),
        RevocationStep::Nothing,
        "a stale read of the released send changes nothing"
    );

    assert_eq!(revoker.step(&pending).await.unwrap(), RevocationStep::Sent);
    let (status, second, second_raw, _) = state(&db.pool, &hash).await;
    let (second, second_raw) = (second.unwrap(), second_raw.unwrap());
    assert_eq!(status, "sent");
    assert_ne!(second, first, "a new transaction at the next nonce");

    {
        let mut chain = chain.lock().unwrap();
        chain.count = 7;
        chain.unknown = true;
    }
    sqlx::query("UPDATE credits.revocations SET sent_at = sent_at - interval '8 days' WHERE credit_hash = $1")
        .bind(&hash)
        .execute(&db.pool)
        .await
        .unwrap();
    let old = row(&hash, "sent", Some(&second), Some(&second_raw));
    assert_eq!(revoker.step(&old).await.unwrap(), RevocationStep::Error);
    let (status, kept, _, attempts) = state(&db.pool, &hash).await;
    assert_eq!(
        (status.as_str(), kept.as_deref(), attempts),
        ("sent", Some(second.as_str()), 1),
        "too old to trust a missing receipt: kept for reconciliation"
    );
    db.drop().await;
}

/// A pass reads its page from the sweep, sends the pending row, and a later
/// pass confirms it from its receipt.
#[tokio::test]
async fn passes_send_a_queued_revocation_then_confirm_it() {
    let Some(db) = OwnDatabase::create("revoke_passes").await else {
        return;
    };
    let (url, chain) = fake_chain().await;
    let revoker = revoker(&db.pool, &url, &random_key());
    let hash = credit_hash(0xe5);
    enqueue(&db.pool, &hash).await;

    let first = revoker.run_pass(None).await.unwrap();
    assert_eq!((first.sent, first.errors), (1, 0));
    let (_, tx_hash, signed_tx, _) = state(&db.pool, &hash).await;
    let tx_hash = tx_hash.unwrap();
    assert_eq!(chain.lock().unwrap().sent, [signed_tx.unwrap()]);

    chain
        .lock()
        .unwrap()
        .receipts
        .insert(tx_hash.clone(), "0x1");
    let second = revoker.run_pass(None).await.unwrap();
    assert_eq!((second.sent, second.confirmed, second.errors), (0, 1, 0));
    assert_eq!(state(&db.pool, &hash).await.0, "confirmed");
    assert_eq!(chain.lock().unwrap().sent.len(), 1);
    db.drop().await;
}

/// `(last_error, dead_seen_at)` of a row.
async fn notes(pool: &sqlx::PgPool, hash: &str) -> (Option<String>, Option<chrono::NaiveDateTime>) {
    sqlx::query_as(
        "SELECT last_error, dead_seen_at FROM credits.revocations WHERE credit_hash = $1",
    )
    .bind(hash)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A send refused after its record (an unfunded relayer) leaves the row
/// `sent` with its bytes and the cause in `last_error`, spending no attempt;
/// the next step re-sends exactly those bytes.
#[tokio::test]
async fn a_recorded_send_that_fails_is_noted_and_resent_next_pass() {
    let Some(db) = OwnDatabase::create("revoke_send_fail").await else {
        return;
    };
    let (url, chain) = fake_chain().await;
    let revoker = revoker(&db.pool, &url, &random_key());
    let hash = credit_hash(0xf6);
    enqueue(&db.pool, &hash).await;
    chain.lock().unwrap().refuse_sends = true;
    let pending = row(&hash, "pending", None, None);
    assert_eq!(revoker.step(&pending).await.unwrap(), RevocationStep::Error);
    assert!(chain.lock().unwrap().sent.is_empty());
    let (status, tx_hash, signed_tx, attempts) = state(&db.pool, &hash).await;
    assert_eq!((status.as_str(), attempts), ("sent", 0));
    let (tx_hash, signed_tx) = (tx_hash.unwrap(), signed_tx.unwrap());
    let (last_error, _) = notes(&db.pool, &hash).await;
    assert!(
        last_error
            .as_deref()
            .is_some_and(|e| e.contains("insufficient funds")),
        "the cause is on the row: {last_error:?}"
    );

    chain.lock().unwrap().refuse_sends = false;
    let sent = row(&hash, "sent", Some(&tx_hash), Some(&signed_tx));
    assert_eq!(revoker.step(&sent).await.unwrap(), RevocationStep::Nothing);
    assert_eq!(
        chain.lock().unwrap().sent,
        [signed_tx],
        "the recorded bytes go out"
    );
    assert_eq!(state(&db.pool, &hash).await.3, 0);
    db.drop().await;
}

/// Another transaction holds the recorded nonce at `latest` but not yet at
/// `finalized`: the step waits, noting why, with no dead look and no attempt.
#[tokio::test]
async fn a_send_waiting_for_finality_spends_no_attempt() {
    let Some(db) = OwnDatabase::create("revoke_finality").await else {
        return;
    };
    let (url, chain) = fake_chain().await;
    let revoker = revoker(&db.pool, &url, &random_key());
    let hash = credit_hash(0xf7);
    enqueue(&db.pool, &hash).await;
    let pending = row(&hash, "pending", None, None);
    assert_eq!(revoker.step(&pending).await.unwrap(), RevocationStep::Sent);
    let (_, tx_hash, signed_tx, _) = state(&db.pool, &hash).await;
    let sent = row(&hash, "sent", tx_hash.as_deref(), signed_tx.as_deref());
    {
        let mut chain = chain.lock().unwrap();
        chain.count = 6;
        chain.finalized = Some(5);
        chain.unknown = true;
    }
    for _ in 0..3 {
        assert_eq!(revoker.step(&sent).await.unwrap(), RevocationStep::Error);
    }
    let (status, _, _, attempts) = state(&db.pool, &hash).await;
    assert_eq!((status.as_str(), attempts), ("sent", 0));
    let (last_error, dead_seen_at) = notes(&db.pool, &hash).await;
    assert!(last_error.is_some_and(|e| e.contains("not yet final")));
    assert!(dead_seen_at.is_none(), "not final, not dead");
    assert_eq!(
        chain.lock().unwrap().sent.len(),
        1,
        "nothing re-sent while waiting"
    );
    db.drop().await;
}

/// Recorded bytes that hash to another hash than the row's are never sent;
/// each look spends an attempt, so the row leaves the sweep at the limit.
#[tokio::test]
async fn recorded_bytes_of_another_hash_spend_attempts() {
    let Some(db) = OwnDatabase::create("revoke_mismatch").await else {
        return;
    };
    let (url, chain) = fake_chain().await;
    let revoker = revoker(&db.pool, &url, &random_key());
    let hash = credit_hash(0xf8);
    enqueue(&db.pool, &hash).await;
    let pending = row(&hash, "pending", None, None);
    assert_eq!(revoker.step(&pending).await.unwrap(), RevocationStep::Sent);
    let (_, _, signed_tx, _) = state(&db.pool, &hash).await;
    let other = format!("0x{}", "12".repeat(32));
    sqlx::query("UPDATE credits.revocations SET tx_hash = $2 WHERE credit_hash = $1")
        .bind(&hash)
        .bind(&other)
        .execute(&db.pool)
        .await
        .unwrap();
    let mismatched = row(&hash, "sent", Some(&other), signed_tx.as_deref());
    assert_eq!(
        revoker.step(&mismatched).await.unwrap(),
        RevocationStep::Error
    );
    assert_eq!(
        revoker.step(&mismatched).await.unwrap(),
        RevocationStep::Error
    );
    let (status, _, _, attempts) = state(&db.pool, &hash).await;
    assert_eq!((status.as_str(), attempts), ("sent", 2));
    let (last_error, _) = notes(&db.pool, &hash).await;
    assert!(last_error.is_some_and(|e| e.contains("not re-sending")));
    assert_eq!(
        chain.lock().unwrap().sent.len(),
        1,
        "the mismatched bytes are not re-sent"
    );
    db.drop().await;
}
