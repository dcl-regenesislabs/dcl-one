//! The stored relayer nonce (`shop.relayer_nonces`): a node answering a stale `pending` count
//! does not hand out a nonce already sent, a gap a lost send left is filled once the window
//! passes (unless the node still holds the stored transaction), what is not sent takes no nonce,
//! a send outlives its dropped caller, and a signer without a pool reads the `pending` count
//! alone.

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alloy::signers::local::PrivateKeySigner;
use alloy_primitives::{Address, Bytes};
use axum::Json;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::errors::ApiError;
use super::signer::{DirectSigner, NONCE_GAP_SECS, nonce_lock_key};

/// How the fake node answers `eth_getTransactionByHash` and `eth_getTransactionReceipt`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Lookups {
    /// An accepted transaction is found (pending, no receipt); anything else is an explicit null.
    #[default]
    Truthful,
    /// An explicit null for every hash: a backend that has not seen the transaction.
    Null,
    /// An error for every hash.
    Error,
}

/// A fake node for one relayer wallet. `pending` is the lowest nonce it has not accepted (a
/// transaction past a gap waits in its queue), unless `stale` holds the count a lagging backend
/// answers. Every transaction sent is kept in `signed`. While `lose` is set a send is answered
/// with its hash but reaches no node; while `refuse` is set the node refuses it for funds; while
/// `fail` is set the send answers an error that says nothing, and the node takes nothing. While
/// `hold_sends` (or `hold_fees`) is set, a send (or the fee lookup inside signing) waits, and
/// `held_sends` (or `held_fees`) counts it. Nothing mines.
#[derive(Default)]
struct Node {
    signed: Mutex<Vec<u64>>,
    accepted: Mutex<BTreeSet<u64>>,
    hashes: Mutex<HashSet<String>>,
    stale: Mutex<Option<u64>>,
    lookups: Mutex<Lookups>,
    lose: AtomicBool,
    refuse: AtomicBool,
    fail: AtomicBool,
    hold_sends: AtomicBool,
    held_sends: AtomicUsize,
    hold_fees: AtomicBool,
    held_fees: AtomicUsize,
}

impl Node {
    fn pending(&self) -> u64 {
        if let Some(stale) = *self.stale.lock().unwrap() {
            return stale;
        }
        let accepted = self.accepted.lock().unwrap();
        (0..).find(|n| !accepted.contains(n)).unwrap_or_default()
    }

    fn signed(&self) -> Vec<u64> {
        self.signed.lock().unwrap().clone()
    }

    fn stale(&self, count: Option<u64>) {
        *self.stale.lock().unwrap() = count;
    }

    fn lookup(&self, hash: &str) -> Value {
        let found = json!({ "hash": hash, "blockNumber": null });
        match *self.lookups.lock().unwrap() {
            Lookups::Truthful if self.hashes.lock().unwrap().contains(hash) => found,
            Lookups::Truthful | Lookups::Null => Value::Null,
            Lookups::Error => json!({ "error": true }),
        }
    }
}

async fn wait_while(flag: &AtomicBool) {
    while flag.load(SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn spawn_node() -> (String, Arc<Node>) {
    let node = Arc::new(Node::default());
    async fn handle(
        axum::extract::State(node): axum::extract::State<Arc<Node>>,
        Json(req): Json<Value>,
    ) -> Json<Value> {
        let id = req.get("id").cloned().unwrap_or(json!(1));
        let ok = |v: Value| Json(json!({ "jsonrpc": "2.0", "id": id, "result": v }));
        let error = |message: &str| {
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32000, "message": message }
            }))
        };
        match req["method"].as_str().unwrap_or("") {
            "eth_estimateGas" => ok(json!("0x5208")),
            "eth_maxPriorityFeePerGas" => {
                if node.hold_fees.load(SeqCst) {
                    node.held_fees.fetch_add(1, SeqCst);
                    wait_while(&node.hold_fees).await;
                }
                ok(json!("0x59682f00"))
            }
            "eth_getBlockByNumber" => ok(json!({ "number": "0x1", "baseFeePerGas": "0x3b9aca00" })),
            "eth_getTransactionByHash" => {
                let hash = req["params"][0].as_str().unwrap_or("").to_lowercase();
                match node.lookup(&hash) {
                    Value::Object(o) if o.contains_key("error") => error("header not found"),
                    found => ok(found),
                }
            }
            "eth_getTransactionReceipt" => {
                if *node.lookups.lock().unwrap() == Lookups::Error {
                    error("header not found")
                } else {
                    ok(Value::Null)
                }
            }
            "eth_getTransactionCount" => {
                if req["params"][1].as_str() == Some("pending") {
                    ok(json!(format!("{:#x}", node.pending())))
                } else {
                    ok(json!("0x0"))
                }
            }
            "eth_sendRawTransaction" => {
                if node.hold_sends.load(SeqCst) {
                    node.held_sends.fetch_add(1, SeqCst);
                    wait_while(&node.hold_sends).await;
                }
                let raw = req["params"][0].as_str().unwrap_or("");
                let bytes = hex::decode(raw.trim_start_matches("0x")).unwrap_or_default();
                let nonce = {
                    use alloy_consensus::Transaction;
                    use alloy_eips::eip2718::Decodable2718;
                    alloy_consensus::TxEnvelope::decode_2718(&mut bytes.as_slice())
                        .expect("a signed transaction")
                        .nonce()
                };
                node.signed.lock().unwrap().push(nonce);
                if node.refuse.load(SeqCst) {
                    return error("insufficient funds for gas * price + value");
                }
                if node.fail.load(SeqCst) {
                    return error("upstream request timeout");
                }
                let hash = format!("{:#x}", alloy_primitives::keccak256(&bytes));
                if !node.lose.load(SeqCst) {
                    node.accepted.lock().unwrap().insert(nonce);
                    node.hashes.lock().unwrap().insert(hash.clone());
                }
                ok(json!(hash))
            }
            _ => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "method not found" }
            })),
        }
    }
    let app = axum::Router::new()
        .route("/", axum::routing::post(handle))
        .with_state(node.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the fake node");
    let addr = listener.local_addr().expect("node addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), node)
}

/// A signer of `key` on the fake node, with the nonce lock over `pool` when given: one per
/// process holding the key.
fn signer(url: &str, key: &str, pool: Option<PgPool>) -> DirectSigner {
    let chain = Arc::new(super::chain::ChainComponent::new(
        crate::http::Outbound::for_tests(),
        url,
        Duration::from_secs(5),
    ));
    let signer = DirectSigner::new(
        chain,
        key,
        137,
        1_500_000,
        Duration::from_millis(1),
        Duration::from_millis(50),
    )
    .unwrap();
    match pool {
        Some(pool) => signer.with_nonce_lock(pool),
        None => signer,
    }
}

/// Two pools on the scratch database, as two processes have; `None` without one.
async fn two_pools() -> Option<(PgPool, PgPool)> {
    Some((
        crate::db::scratch::pool(2).await?,
        crate::db::scratch::pool(2).await?,
    ))
}

/// A fresh key, its two signers (one per pool) and the fake node; `None` without a database.
async fn twins() -> Option<(PgPool, Arc<Node>, DirectSigner, DirectSigner)> {
    let (pool_a, pool_b) = two_pools().await?;
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let a = signer(&url, &key, Some(pool_a.clone()));
    let b = signer(&url, &key, Some(pool_b));
    Some((pool_a, node, a, b))
}

/// The stored `last_nonce` of `signer`'s wallet, if it has a row.
async fn last_nonce(pool: &PgPool, signer: &DirectSigner) -> Option<i64> {
    sqlx::query_scalar(
        "SELECT last_nonce FROM shop.relayer_nonces WHERE chain_id = $1 AND address = $2",
    )
    .bind(i64::try_from(signer.chain_id()).unwrap())
    .bind(format!("{:#x}", signer.relayer_address()))
    .fetch_optional(pool)
    .await
    .unwrap()
}

/// Moves the wallet's window start past the window, as if that much time had passed.
async fn age_past_the_window(pool: &PgPool, signer: &DirectSigner) {
    let aged = sqlx::query(
        "UPDATE shop.relayer_nonces \
            SET pending_rose_at = pending_rose_at - make_interval(secs => $3) \
          WHERE chain_id = $1 AND address = $2",
    )
    .bind(i64::try_from(signer.chain_id()).unwrap())
    .bind(format!("{:#x}", signer.relayer_address()))
    .bind(f64::from(NONCE_GAP_SECS + 1))
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(aged.rows_affected(), 1);
}

/// Ends the session holding `signer`'s nonce lock, as the server does to a session idle in a
/// transaction past its bound; answers how many sessions it ended.
async fn end_the_nonce_lock_session(pool: &PgPool, signer: &DirectSigner) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FILTER (WHERE pg_terminate_backend(l.pid)) FROM pg_locks l, \
         (SELECT hashtextextended($1, 0) AS k) h \
         WHERE l.locktype = 'advisory' AND l.granted AND l.objsubid = 1 \
           AND l.classid = ((h.k >> 32) & 4294967295)::oid AND l.objid = (h.k & 4294967295)::oid",
    )
    .bind(nonce_lock_key(signer.chain_id(), signer.relayer_address()))
    .fetch_one(pool)
    .await
    .expect("end the lock session")
}

const TO: Address = Address::repeat_byte(0x11);

async fn send(signer: &DirectSigner) -> Result<String, ApiError> {
    signer.send_direct_call(TO, Bytes::new()).await
}

/// After one process sent, a backend that has not seen it answers the old `pending` count to the
/// next send of another process holding the key. The stored nonce wins: no nonce is signed twice,
/// through both the plain and the recorded send.
#[tokio::test]
async fn a_stale_pending_count_does_not_hand_out_a_sent_nonce_again() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    send(&a).await.unwrap();
    node.stale(Some(0));
    b.send_direct_call_recorded(TO, Bytes::new(), |_| async { Ok(()) })
        .await
        .unwrap();
    send(&a).await.unwrap();

    assert_eq!(node.signed(), vec![0, 1, 2], "each nonce signed once");
    assert_eq!(last_nonce(&pool, &a).await, Some(2));
}

/// A send that reached no node leaves a gap the `pending` count never passes. While the count
/// rose recently the next send goes past it; once no count rose for the window, the gap nonce is
/// signed again, though the node holds the transaction queued above it, and the wallet goes on. A
/// gap fill restarts the window, so a lagging backend right after it does not get the same nonce
/// filled twice.
#[tokio::test]
async fn a_lost_send_leaves_a_gap_that_is_filled_after_the_window() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    node.lose.store(true, SeqCst);
    send(&a).await.unwrap();
    node.lose.store(false, SeqCst);
    send(&b).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 1],
        "within the window, past the stored nonce"
    );
    assert_eq!(node.pending(), 0, "nonce 1 waits behind the gap");

    age_past_the_window(&pool, &a).await;
    send(&a).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 0], "the gap is filled");
    assert_eq!(node.pending(), 2);
    assert_eq!(last_nonce(&pool, &a).await, Some(1), "never goes back");

    node.stale(Some(0));
    send(&b).await.unwrap();
    node.stale(None);
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 0, 2, 3], "one fill per window");
}

/// Several sends lost in a row leave several gaps. Each is filled in its own window, lowest
/// first, a rise of the count in between restarting the window, until the wallet is contiguous.
#[tokio::test]
async fn several_gaps_in_a_row_are_filled_one_window_each() {
    let Some((pool, node, a, _)) = twins().await else {
        return;
    };
    node.lose.store(true, SeqCst);
    for _ in 0..3 {
        send(&a).await.unwrap();
    }
    node.lose.store(false, SeqCst);
    for _ in 0..6 {
        age_past_the_window(&pool, &a).await;
        send(&a).await.unwrap();
    }
    assert_eq!(node.signed(), vec![0, 1, 2, 0, 3, 1, 4, 2, 5]);
    assert_eq!(node.pending(), 6, "no gap is left");
}

/// A `pending` count that rises but stays at or below the stored nonce is a node catching up: it
/// restarts the window, so the next send goes past the stored nonce even after a long pause.
#[tokio::test]
async fn a_count_that_rises_but_stays_below_the_stored_nonce_is_lag() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    node.stale(Some(0));
    for _ in 0..3 {
        send(&a).await.unwrap();
    }
    age_past_the_window(&pool, &a).await;
    node.stale(Some(1));
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 2, 3]);
}

/// Past the window, a `pending` count equal to the stored nonce is not filled while the node finds
/// the stored transaction: it is only slow to mine, or the count came from a backend that has not
/// seen it. Signing at that nonce would replace a transaction its caller was told went out.
#[tokio::test]
async fn a_stored_transaction_the_node_holds_is_never_filled() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    send(&a).await.unwrap();
    age_past_the_window(&pool, &a).await;
    node.stale(Some(0));
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1]);
    assert_eq!(last_nonce(&pool, &a).await, Some(1));
}

/// Past the window, a stored transaction the node answers an explicit null for, or a lookup that
/// fails, does not stop the gap fill: the window is the fallback either way, since a lagging
/// backend answers null too.
#[tokio::test]
async fn an_absent_or_unclear_stored_transaction_is_filled_after_the_window() {
    for lookups in [Lookups::Null, Lookups::Error] {
        let Some((pool, node, a, b)) = twins().await else {
            return;
        };
        *node.lookups.lock().unwrap() = lookups;
        node.lose.store(true, SeqCst);
        send(&a).await.unwrap();
        node.lose.store(false, SeqCst);
        age_past_the_window(&pool, &a).await;
        send(&b).await.unwrap();
        assert_eq!(node.signed(), vec![0, 0]);
    }
}

/// A transaction the node refused and does not hold answers not-sent and takes no nonce: the next
/// send signs that nonce, rather than leaving a gap after it.
#[tokio::test]
async fn a_definite_refusal_does_not_advance_the_stored_nonce() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    send(&a).await.unwrap();
    node.refuse.store(true, SeqCst);
    let err = send(&a).await.unwrap_err();
    assert!(
        matches!(&err, ApiError::RelayerFailed(why) if why.contains("not sent")),
        "{err:?}"
    );
    assert_eq!(last_nonce(&pool, &a).await, Some(0), "not advanced");
    node.refuse.store(false, SeqCst);
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 1]);
    assert_eq!(last_nonce(&pool, &a).await, Some(1));
}

/// The window runs from the last send signed at the `pending` count, not from the last rise
/// alone: a refused send already raised the count it read, so a send at that count long after
/// sees no rise. A lagging backend read right after that send still takes the next nonce.
#[tokio::test]
async fn a_send_at_the_pending_count_restarts_the_window() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    send(&a).await.unwrap();
    node.refuse.store(true, SeqCst);
    send(&a).await.unwrap_err();
    node.refuse.store(false, SeqCst);
    age_past_the_window(&pool, &a).await;
    send(&b).await.unwrap();
    node.stale(Some(1));
    *node.lookups.lock().unwrap() = Lookups::Null;
    send(&a).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 1, 2], "nonce 1 sent once");
}

/// A recorded send keeps its nonce whatever the broadcast answers: a resume re-sends the recorded
/// bytes, so the next send signs past them.
#[tokio::test]
async fn a_recorded_send_whose_broadcast_fails_still_advances() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    node.fail.store(true, SeqCst);
    let err = a
        .send_direct_call_recorded(TO, Bytes::new(), |_| async { Ok(()) })
        .await
        .unwrap_err();
    assert!(matches!(err, ApiError::RelayerTimeout(_)), "{err:?}");
    assert_eq!(last_nonce(&pool, &a).await, Some(0));
    node.fail.store(false, SeqCst);
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1]);
}

/// A send whose lock session ended before the send sends nothing and stores nothing: the stored
/// nonce stays where the last send left it.
#[tokio::test]
async fn a_lost_lock_session_does_not_advance_the_stored_nonce() {
    let (Some((pool, node, a, _)), Some(admin)) =
        (twins().await, crate::db::scratch::pool(1).await)
    else {
        return;
    };
    send(&a).await.unwrap();
    node.hold_fees.store(true, SeqCst);
    let end = async {
        while node.held_fees.load(SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let ended = end_the_nonce_lock_session(&admin, &a).await;
        node.hold_fees.store(false, SeqCst);
        ended
    };
    let (sent, ended) = tokio::join!(send(&a), end);
    assert_eq!(ended, 1, "the signing send held the lock");
    let err = sent.unwrap_err();
    assert!(
        matches!(&err, ApiError::RelayerFailed(why) if why.contains("not sent")),
        "{err:?}"
    );
    assert_eq!(node.signed(), vec![0], "nothing more was sent");
    assert_eq!(last_nonce(&pool, &a).await, Some(0), "not advanced");
}

/// A send whose caller is dropped mid-send (a client that went away) still finishes: the
/// transaction goes out, its nonce is stored and the lock is released, so a stale count read
/// next does not hand that nonce out again.
#[tokio::test]
async fn a_send_dropped_mid_send_still_stores_its_nonce() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    let a = Arc::new(a);
    node.hold_sends.store(true, SeqCst);
    let dropped = tokio::spawn({
        let a = a.clone();
        async move { send(&a).await }
    });
    while node.held_sends.load(SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    dropped.abort();
    let _ = dropped.await;
    node.hold_sends.store(false, SeqCst);
    tokio::time::timeout(Duration::from_secs(5), async {
        while last_nonce(&pool, &a).await.is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the dropped send's nonce is stored");
    assert_eq!(node.pending(), 1, "the dropped send went out");
    node.stale(Some(0));
    tokio::time::timeout(Duration::from_secs(5), send(&b))
        .await
        .expect("the lock was released")
        .unwrap();
    assert_eq!(node.signed(), vec![0, 1]);
}

/// A signer without a pool stores nothing and signs at the `pending` count, stale or not.
#[tokio::test]
async fn a_signer_without_a_pool_reads_the_pending_count_alone() {
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let alone = signer(&url, &key, None);
    send(&alone).await.unwrap();
    node.stale(Some(0));
    send(&alone).await.unwrap();
    assert_eq!(node.signed(), vec![0, 0]);
}
