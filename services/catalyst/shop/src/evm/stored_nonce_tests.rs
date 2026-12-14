//! The stored relayer nonce (`shop.relayer_nonces`, `shop.relayer_sent_nonces`): a node
//! answering a stale `pending` count does not hand out a nonce already sent, a gap a lost send
//! left is filled once the window passes (only at a nonce whose stored transaction the node
//! answers it does not know), what is not sent takes no nonce, a send outlives its dropped
//! caller, stored sends below the finalized count are pruned, and a signer without a pool reads
//! the `pending` count alone.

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
use super::signer::{DirectSigner, NONCE_GAP_SECS, Rebroadcast, SignedTx, nonce_lock_key};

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
    /// An error for `eth_getTransactionByHash` only; receipts are an explicit null.
    HashError,
    /// A reply with neither `result` nor `error` for `eth_getTransactionByHash` only; receipts
    /// are an explicit null.
    HashBlank,
}

/// A fake node for one relayer wallet. `pending` is the lowest nonce it has not accepted (a
/// transaction past a gap waits in its queue), unless `stale` holds the count a lagging backend
/// answers. Every transaction sent is kept in `signed`. While `lose` is set a send is answered
/// with its hash but reaches no node; while `refuse` is set the node refuses it for funds; while
/// `fail` is set the send answers an error that says nothing, and the node takes nothing. While
/// `hold_sends` (or `hold_fees`) is set, a send (or the fee lookup inside signing) waits, and
/// `held_sends` (or `held_fees`) counts it. Nothing mines, but `finalized` is the count the node
/// answers for the `finalized` block.
#[derive(Default)]
struct Node {
    signed: Mutex<Vec<u64>>,
    accepted: Mutex<BTreeSet<u64>>,
    hashes: Mutex<HashSet<String>>,
    stale: Mutex<Option<u64>>,
    finalized: Mutex<u64>,
    lookups: Mutex<Lookups>,
    lose: AtomicBool,
    refuse: AtomicBool,
    underprice: AtomicBool,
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
            Lookups::Truthful | Lookups::Null | Lookups::HashError | Lookups::HashBlank => {
                Value::Null
            }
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
                let lookups = *node.lookups.lock().unwrap();
                match lookups {
                    Lookups::HashError => return error("header not found"),
                    Lookups::HashBlank => return Json(json!({ "jsonrpc": "2.0", "id": id })),
                    _ => {}
                }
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
            "eth_getTransactionCount" => match req["params"][1].as_str() {
                Some("pending") => ok(json!(format!("{:#x}", node.pending()))),
                Some("finalized") => ok(json!(format!("{:#x}", *node.finalized.lock().unwrap()))),
                _ => ok(json!("0x0")),
            },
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
                if node.underprice.load(SeqCst) {
                    return error("replacement transaction underpriced");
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

/// Runs `sql` on `signer`'s wallet's stored sends (`$1` the chain, `$2` the address).
async fn on_the_sends(pool: &PgPool, signer: &DirectSigner, sql: &'static str) {
    sqlx::query(sql)
        .bind(i64::try_from(signer.chain_id()).unwrap())
        .bind(format!("{:#x}", signer.relayer_address()))
        .execute(pool)
        .await
        .unwrap();
}

/// The transaction hash stored at `nonce` for `signer`'s wallet.
async fn stored_hash(pool: &PgPool, signer: &DirectSigner, nonce: i64) -> String {
    sqlx::query_scalar(
        "SELECT tx_hash FROM shop.relayer_sent_nonces \
          WHERE chain_id = $1 AND address = $2 AND nonce = $3",
    )
    .bind(i64::try_from(signer.chain_id()).unwrap())
    .bind(format!("{:#x}", signer.relayer_address()))
    .bind(nonce)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Moves every stored send of `signer`'s wallet's `sent_at` past the window.
async fn age_the_sends(pool: &PgPool, signer: &DirectSigner) {
    sqlx::query(
        "UPDATE shop.relayer_sent_nonces \
            SET sent_at = sent_at - make_interval(secs => $3) \
          WHERE chain_id = $1 AND address = $2",
    )
    .bind(i64::try_from(signer.chain_id()).unwrap())
    .bind(format!("{:#x}", signer.relayer_address()))
    .bind(f64::from(NONCE_GAP_SECS + 1))
    .execute(pool)
    .await
    .unwrap();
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

/// A send of other call data than [`send`], so a fill at a nonce `send` used signs another
/// transaction there.
async fn another_call(signer: &DirectSigner) -> Result<String, ApiError> {
    signer.send_direct_call(TO, Bytes::from_static(&[1])).await
}

/// A recorded send of `signer` (call data `[2]`): its hash and its signed bytes.
async fn recorded_send(signer: &DirectSigner) -> SignedTx {
    let recorded = Mutex::new(None);
    let slot = &recorded;
    signer
        .send_direct_call_recorded(TO, Bytes::from_static(&[2]), |tx| async move {
            *slot.lock().unwrap() = Some(tx);
            Ok(())
        })
        .await
        .unwrap();
    recorded.into_inner().unwrap().expect("recorded")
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
    age_the_sends(&pool, &a).await;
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

/// Several sends lost in a row leave several gaps. Once the window and their sends are old, they
/// are filled on consecutive sends, lowest first: a fill leaves the window running, and the rise
/// of the count its own transaction brings does not restart it.
#[tokio::test]
async fn several_gaps_are_filled_on_consecutive_sends() {
    let Some((pool, node, a, _)) = twins().await else {
        return;
    };
    node.lose.store(true, SeqCst);
    for _ in 0..3 {
        send(&a).await.unwrap();
    }
    node.lose.store(false, SeqCst);
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;
    for _ in 0..4 {
        send(&a).await.unwrap();
    }
    assert_eq!(node.signed(), vec![0, 1, 2, 0, 1, 2, 3]);
    assert_eq!(node.pending(), 4, "no gap is left");
}

/// The same with a backend stuck at the old count: each fill is passed over by the next send,
/// since its own send is new, and the next gap is filled.
#[tokio::test]
async fn several_gaps_are_filled_on_consecutive_sends_behind_a_stuck_count() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    node.lose.store(true, SeqCst);
    for _ in 0..3 {
        send(&a).await.unwrap();
    }
    node.lose.store(false, SeqCst);
    node.stale(Some(0));
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;
    for signer in [&b, &a, &b, &a] {
        send(signer).await.unwrap();
    }
    assert_eq!(node.signed(), vec![0, 1, 2, 0, 1, 2, 3]);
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

/// Past the window, a nonce whose stored transaction the node finds is never filled, however
/// many sends in a row a backend lagging past the window answers the old `pending` count to: the
/// transaction is only slow to mine, or the count came from a backend that has not seen it.
/// Signing at that nonce would replace a transaction its caller was told went out. Sends held
/// past the alert are still passed over.
#[tokio::test]
async fn a_stored_transaction_the_node_holds_is_never_filled() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    send(&a).await.unwrap();
    node.stale(Some(0));
    for signer in [&b, &a, &b] {
        age_past_the_window(&pool, &a).await;
        send(signer).await.unwrap();
        on_the_sends(
            &pool,
            &a,
            "UPDATE shop.relayer_sent_nonces SET sent_at = sent_at - interval '1 hour' \
              WHERE chain_id = $1 AND address = $2",
        )
        .await;
    }
    assert_eq!(node.signed(), vec![0, 1, 2, 3], "no nonce signed twice");
    assert_eq!(last_nonce(&pool, &a).await, Some(3));
}

/// A send lost behind one the node holds is still filled once the window passes: the held nonce
/// is passed over, and the fill goes to the first nonce whose transaction the node does not know.
#[tokio::test]
async fn a_gap_behind_a_held_transaction_is_still_filled() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    send(&a).await.unwrap();
    node.lose.store(true, SeqCst);
    send(&a).await.unwrap();
    node.lose.store(false, SeqCst);
    send(&b).await.unwrap();
    node.stale(Some(0));
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;
    send(&b).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 1, 2, 1],
        "nonce 1 filled, nonce 0 kept"
    );
    assert_eq!(last_nonce(&pool, &a).await, Some(2));
}

/// Past the window, a stored transaction sent a window ago that the node answers an explicit
/// null for is filled.
#[tokio::test]
async fn an_absent_stored_transaction_is_filled_after_the_window() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    *node.lookups.lock().unwrap() = Lookups::Null;
    node.lose.store(true, SeqCst);
    send(&a).await.unwrap();
    node.lose.store(false, SeqCst);
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 0]);
}

/// Past the wallet's window, a null for a send stored seconds ago fills nothing: a send at
/// `last_nonce + 1` leaves that window expired, and the backend asked may not have seen it yet.
/// Once the send itself is a window old, its nonce is filled.
#[tokio::test]
async fn a_recent_send_the_node_answers_null_for_is_not_filled() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    send(&a).await.unwrap();
    node.stale(Some(0));
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;
    node.lose.store(true, SeqCst);
    send(&b).await.unwrap();
    node.lose.store(false, SeqCst);
    assert_eq!(node.signed(), vec![0, 1], "0 held, 1 lost right after");
    send(&a).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 1, 2],
        "1 sent moments ago: not filled"
    );
    age_the_sends(&pool, &a).await;
    send(&b).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 1, 2, 1],
        "1 filled once a window old"
    );
}

/// A recorded send waiting behind a free nonce keeps its nonce from a gap fill. Its re-send waits
/// while a lower nonce is free, since the node could not show another transaction at its nonce,
/// and each wait restarts the age of the send stored there. The next sends fill the free nonce
/// below it and then pass over it, and it goes out at its own nonce once the nonces below are held.
#[tokio::test]
async fn a_recorded_send_waiting_behind_a_free_nonce_keeps_its_nonce_from_a_fill() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    // A plain send at 0 and a recorded send at 1 both reach no node.
    node.lose.store(true, SeqCst);
    send(&a).await.unwrap();
    let recorded = recorded_send(&a).await;
    node.lose.store(false, SeqCst);
    assert_eq!(node.signed(), vec![0, 1]);
    assert_eq!(stored_hash(&pool, &a, 1).await, recorded.hash);
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;

    let waiting = b.rebroadcast(&recorded.hash, &recorded.raw).await;
    assert!(
        matches!(waiting, Err(ApiError::RelayerTimeout(_))),
        "{waiting:?}"
    );
    assert_eq!(
        node.signed(),
        vec![0, 1],
        "nothing sent above the free nonce"
    );

    another_call(&b).await.unwrap();
    another_call(&b).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 1, 0, 2],
        "0 filled, 1 passed over while its recorded send waits"
    );
    assert_eq!(stored_hash(&pool, &a, 1).await, recorded.hash);

    assert_eq!(
        a.rebroadcast(&recorded.hash, &recorded.raw).await.unwrap(),
        Rebroadcast::Sent
    );
    assert_eq!(node.signed(), vec![0, 1, 0, 2, 1]);
}

/// Past the `pending` count a transaction holds the recorded nonce, so a re-send sends nothing
/// there. An explicit null for the recorded transaction (another one holds the nonce), an error
/// or a reply without a result (nothing proven) wait for finality; a node that finds the recorded
/// transaction answers that it is known.
#[tokio::test]
async fn a_re_send_past_the_pending_count_sends_nothing() {
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let signer = signer(&url, &key, None);
    node.lose.store(true, SeqCst);
    let recorded = recorded_send(&signer).await;
    node.lose.store(false, SeqCst);
    assert_eq!(node.signed(), vec![0]);
    // Another transaction holds nonce 0: `pending` is 1.
    node.accepted.lock().unwrap().insert(0);

    for lookups in [Lookups::Null, Lookups::HashError, Lookups::HashBlank] {
        *node.lookups.lock().unwrap() = lookups;
        let held = signer.rebroadcast(&recorded.hash, &recorded.raw).await;
        assert!(matches!(held, Err(ApiError::RelayerTimeout(_))), "{held:?}");
        assert_eq!(node.signed(), vec![0], "nothing sent beside the holder");
    }

    *node.lookups.lock().unwrap() = Lookups::Truthful;
    node.hashes.lock().unwrap().insert(recorded.hash.clone());
    assert_eq!(
        signer
            .rebroadcast(&recorded.hash, &recorded.raw)
            .await
            .unwrap(),
        Rebroadcast::Known
    );
    assert_eq!(node.signed(), vec![0], "the node holds it: nothing sent");
}

/// A process whose backend lags answers a `pending` count below a recorded send's nonce, so its
/// re-sends wait. Once another process has read the count at that nonce, those waits no longer
/// restart the stored send's age: the process whose node shows the nonce free and the stored
/// send unknown fills it after the window, instead of passing over its own lowest gap for as
/// long as the other backend lags.
#[tokio::test]
async fn waits_behind_a_lagging_count_do_not_keep_a_nonce_another_process_reads_free() {
    let Some((pool_a, pool_b)) = two_pools().await else {
        return;
    };
    let (url_a, lagging) = spawn_node().await;
    let (url_b, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let a = signer(&url_a, &key, Some(pool_a.clone()));
    let b = signer(&url_b, &key, Some(pool_b));
    // b's node takes the send at 0 and loses the recorded send at 1.
    send(&b).await.unwrap();
    node.lose.store(true, SeqCst);
    let recorded = recorded_send(&b).await;
    node.lose.store(false, SeqCst);
    assert_eq!(node.signed(), vec![0, 1]);
    assert_eq!(stored_hash(&pool_a, &a, 1).await, recorded.hash);
    // a's node has seen neither.
    lagging.stale(Some(0));
    age_past_the_window(&pool_a, &a).await;

    for _ in 0..3 {
        age_the_sends(&pool_a, &a).await;
        let waiting = a.rebroadcast(&recorded.hash, &recorded.raw).await;
        assert!(
            matches!(waiting, Err(ApiError::RelayerTimeout(_))),
            "{waiting:?}"
        );
    }
    assert!(lagging.signed().is_empty(), "nothing sent above its count");

    another_call(&b).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 1, 1],
        "b fills its lowest gap after the window"
    );
    assert_ne!(stored_hash(&pool_a, &a, 1).await, recorded.hash);
}

/// An unrecorded send whose broadcast gets no answer (an error that says nothing) may have gone
/// out, so its nonce is stored, and so is a gap fill that gets no answer: its transaction is
/// stored at the nonce in place of the old one, and the next send does not fill the nonce again.
#[tokio::test]
async fn a_send_or_fill_with_no_answer_is_stored() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    node.fail.store(true, SeqCst);
    let err = send(&a).await.unwrap_err();
    assert!(matches!(err, ApiError::RelayerTimeout(_)), "{err:?}");
    assert_eq!(last_nonce(&pool, &a).await, Some(0), "may have gone out");
    node.fail.store(false, SeqCst);
    let stored = stored_hash(&pool, &a, 0).await;

    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;
    node.fail.store(true, SeqCst);
    let err = another_call(&b).await.unwrap_err();
    assert!(matches!(err, ApiError::RelayerTimeout(_)), "{err:?}");
    node.fail.store(false, SeqCst);
    assert_eq!(node.signed(), vec![0, 0], "the fill was tried");
    assert_ne!(
        stored_hash(&pool, &a, 0).await,
        stored,
        "the fill may have gone out: its hash is stored"
    );
    assert_eq!(last_nonce(&pool, &a).await, Some(0));

    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 0, 1], "nonce 0 not filled again");
}

/// A gap fill the node refuses ("replacement transaction underpriced": it may hold the
/// transaction already stored at that nonce) keeps that transaction stored, restarts its age, and
/// the next send does not try the nonce again at once.
#[tokio::test]
async fn a_fill_the_node_refuses_keeps_the_stored_transaction() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    node.lose.store(true, SeqCst);
    send(&a).await.unwrap();
    node.lose.store(false, SeqCst);
    let stored = stored_hash(&pool, &a, 0).await;
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;

    node.underprice.store(true, SeqCst);
    let err = another_call(&b).await.unwrap_err();
    assert!(matches!(err, ApiError::RelayerTimeout(_)), "{err:?}");
    node.underprice.store(false, SeqCst);
    assert_eq!(node.signed(), vec![0, 0], "the fill was tried");
    assert_eq!(
        stored_hash(&pool, &a, 0).await,
        stored,
        "the stored hash is kept"
    );

    send(&b).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 0, 1],
        "nonce 0 not tried again at once"
    );
}

/// Past the window, a lookup of the stored transaction that fails fills nothing: the send signs
/// past the stored nonce, as it does while the window runs.
#[tokio::test]
async fn an_unclear_stored_transaction_is_not_filled() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    *node.lookups.lock().unwrap() = Lookups::Error;
    node.lose.store(true, SeqCst);
    send(&a).await.unwrap();
    node.lose.store(false, SeqCst);
    age_past_the_window(&pool, &a).await;
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1]);
    *node.lookups.lock().unwrap() = Lookups::Truthful;
    age_past_the_window(&pool, &a).await;
    age_the_sends(&pool, &a).await;
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 0], "filled once the node answers");
}

/// Past the window, a nonce with no stored send (pruned, or taken by a send this signer did not
/// make) is not filled: nothing says the node does not hold it.
#[tokio::test]
async fn a_nonce_with_no_stored_send_is_not_filled() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    node.lose.store(true, SeqCst);
    send(&a).await.unwrap();
    node.lose.store(false, SeqCst);
    on_the_sends(
        &pool,
        &a,
        "DELETE FROM shop.relayer_sent_nonces WHERE chain_id = $1 AND address = $2",
    )
    .await;
    age_past_the_window(&pool, &a).await;
    send(&b).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1]);
}

/// Every 64 nonces a send reads the finalized count and prunes the wallet's stored sends below
/// it; the others are kept.
#[tokio::test]
async fn stored_sends_below_the_finalized_count_are_pruned() {
    let Some((pool, node, a, _)) = twins().await else {
        return;
    };
    *node.finalized.lock().unwrap() = 50;
    for _ in 0..65 {
        send(&a).await.unwrap();
    }
    let kept: Vec<i64> = sqlx::query_scalar(
        "SELECT nonce FROM shop.relayer_sent_nonces WHERE chain_id = $1 AND address = $2 \
         ORDER BY nonce",
    )
    .bind(i64::try_from(a.chain_id()).unwrap())
    .bind(format!("{:#x}", a.relayer_address()))
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(kept, (50..=64).collect::<Vec<i64>>());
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

/// A recorded send whose caller is dropped mid-send still finishes: the recorded transaction goes
/// out, its nonce is stored and the lock is released.
#[tokio::test]
async fn a_recorded_send_dropped_mid_send_still_stores_its_nonce() {
    let Some((pool, node, a, b)) = twins().await else {
        return;
    };
    let a = Arc::new(a);
    node.hold_sends.store(true, SeqCst);
    let dropped = tokio::spawn({
        let a = a.clone();
        async move {
            a.send_direct_call_recorded(TO, Bytes::new(), |_| async { Ok(()) })
                .await
        }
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
