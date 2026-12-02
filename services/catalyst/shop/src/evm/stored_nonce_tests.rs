//! The stored relayer nonce (`shop.relayer_nonces`): a node answering a stale `pending` count
//! does not hand out a nonce already sent, a gap a lost send left is filled once the window
//! passes, a definite refusal takes no nonce, and a signer without a pool reads the `pending`
//! count alone.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alloy::signers::local::PrivateKeySigner;
use alloy_primitives::{Address, Bytes};
use axum::Json;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::errors::ApiError;
use super::signer::{DirectSigner, NONCE_GAP_SECS};

/// A fake node for one relayer wallet. `pending` is the lowest nonce it has not accepted (a
/// transaction past a gap waits in its queue), unless `stale` holds the count a lagging backend
/// answers. Every transaction sent is kept in `signed`; while `lose` is set a send is answered
/// with its hash but reaches no node, and while `refuse` is set the node refuses it for funds and
/// knows nothing of it. Nothing mines.
#[derive(Default)]
struct Node {
    signed: Mutex<Vec<u64>>,
    accepted: Mutex<BTreeSet<u64>>,
    stale: Mutex<Option<u64>>,
    lose: AtomicBool,
    refuse: AtomicBool,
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
}

async fn spawn_node() -> (String, Arc<Node>) {
    let node = Arc::new(Node::default());
    async fn handle(
        axum::extract::State(node): axum::extract::State<Arc<Node>>,
        Json(req): Json<Value>,
    ) -> Json<Value> {
        let id = req.get("id").cloned().unwrap_or(json!(1));
        let ok = |v: Value| Json(json!({ "jsonrpc": "2.0", "id": id, "result": v }));
        match req["method"].as_str().unwrap_or("") {
            "eth_estimateGas" => ok(json!("0x5208")),
            "eth_maxPriorityFeePerGas" => ok(json!("0x59682f00")),
            "eth_getBlockByNumber" => ok(json!({ "number": "0x1", "baseFeePerGas": "0x3b9aca00" })),
            "eth_getTransactionReceipt" | "eth_getTransactionByHash" => ok(Value::Null),
            "eth_getTransactionCount" => {
                if req["params"][1].as_str() == Some("pending") {
                    ok(json!(format!("{:#x}", node.pending())))
                } else {
                    ok(json!("0x0"))
                }
            }
            "eth_sendRawTransaction" => {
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
                    return Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": "insufficient funds for gas * price + value" }
                    }));
                }
                if !node.lose.load(SeqCst) {
                    node.accepted.lock().unwrap().insert(nonce);
                }
                ok(json!(format!("{:#x}", alloy_primitives::keccak256(&bytes))))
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

/// Moves the wallet's last `pending` rise past the window, as if that much time had passed.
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

const TO: Address = Address::repeat_byte(0x11);

/// After one process sent, a backend that has not seen it answers the old `pending` count to the
/// next send of another process holding the key. The stored nonce wins: no nonce is signed twice,
/// through both the plain and the recorded send.
#[tokio::test]
async fn a_stale_pending_count_does_not_hand_out_a_sent_nonce_again() {
    let Some((pool_a, pool_b)) = two_pools().await else {
        return;
    };
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let a = signer(&url, &key, Some(pool_a.clone()));
    let b = signer(&url, &key, Some(pool_b));

    a.send_direct_call(TO, Bytes::new()).await.unwrap();
    *node.stale.lock().unwrap() = Some(0);
    b.send_direct_call_recorded(TO, Bytes::new(), |_| async { Ok(()) })
        .await
        .unwrap();
    a.send_direct_call(TO, Bytes::new()).await.unwrap();

    assert_eq!(node.signed(), vec![0, 1, 2], "each nonce signed once");
    assert_eq!(last_nonce(&pool_a, &a).await, Some(2));
}

/// A send that reached no node leaves a gap the `pending` count never passes. While the count
/// rose recently the next send goes past it; once no count rose for the window, the gap nonce is
/// signed again, and the wallet goes on. A gap fill restarts the window, so a lagging backend
/// right after it does not get the same nonce filled twice.
#[tokio::test]
async fn a_lost_send_leaves_a_gap_that_is_filled_after_the_window() {
    let Some((pool_a, pool_b)) = two_pools().await else {
        return;
    };
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let a = signer(&url, &key, Some(pool_a.clone()));
    let b = signer(&url, &key, Some(pool_b));

    node.lose.store(true, SeqCst);
    a.send_direct_call(TO, Bytes::new()).await.unwrap();
    node.lose.store(false, SeqCst);
    b.send_direct_call(TO, Bytes::new()).await.unwrap();
    assert_eq!(
        node.signed(),
        vec![0, 1],
        "within the window, past the stored nonce"
    );
    assert_eq!(node.pending(), 0, "nonce 1 waits behind the gap");

    age_past_the_window(&pool_a, &a).await;
    a.send_direct_call(TO, Bytes::new()).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 0], "the gap is filled");
    assert_eq!(node.pending(), 2);
    assert_eq!(last_nonce(&pool_a, &a).await, Some(1), "never goes back");

    *node.stale.lock().unwrap() = Some(0);
    b.send_direct_call(TO, Bytes::new()).await.unwrap();
    *node.stale.lock().unwrap() = None;
    b.send_direct_call(TO, Bytes::new()).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 0, 2, 3], "one fill per window");
}

/// A transaction the node refused and does not hold answers not-sent and takes no nonce: the next
/// send signs that nonce, rather than leaving a gap after it.
#[tokio::test]
async fn a_definite_refusal_does_not_advance_the_stored_nonce() {
    let Some((pool_a, pool_b)) = two_pools().await else {
        return;
    };
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let a = signer(&url, &key, Some(pool_a.clone()));
    let b = signer(&url, &key, Some(pool_b));

    a.send_direct_call(TO, Bytes::new()).await.unwrap();
    node.refuse.store(true, SeqCst);
    let err = a.send_direct_call(TO, Bytes::new()).await.unwrap_err();
    assert!(
        matches!(&err, ApiError::RelayerFailed(why) if why.contains("not sent")),
        "{err:?}"
    );
    assert_eq!(last_nonce(&pool_a, &a).await, Some(0), "not advanced");
    node.refuse.store(false, SeqCst);
    b.send_direct_call(TO, Bytes::new()).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 1]);
    assert_eq!(last_nonce(&pool_a, &a).await, Some(1));
}

/// The window runs from the last send signed at the `pending` count, not from the last rise
/// alone: a refused send already raised the count it read, so a send at that count long after
/// sees no rise. A lagging backend read right after that send still takes the next nonce.
#[tokio::test]
async fn a_send_at_the_pending_count_restarts_the_window() {
    let Some((pool_a, pool_b)) = two_pools().await else {
        return;
    };
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let a = signer(&url, &key, Some(pool_a.clone()));
    let b = signer(&url, &key, Some(pool_b));

    a.send_direct_call(TO, Bytes::new()).await.unwrap();
    node.refuse.store(true, SeqCst);
    a.send_direct_call(TO, Bytes::new()).await.unwrap_err();
    node.refuse.store(false, SeqCst);
    age_past_the_window(&pool_a, &a).await;
    b.send_direct_call(TO, Bytes::new()).await.unwrap();
    *node.stale.lock().unwrap() = Some(1);
    a.send_direct_call(TO, Bytes::new()).await.unwrap();
    assert_eq!(node.signed(), vec![0, 1, 1, 2], "nonce 1 sent once");
}

/// A signer without a pool stores nothing and signs at the `pending` count, stale or not.
#[tokio::test]
async fn a_signer_without_a_pool_reads_the_pending_count_alone() {
    let (url, node) = spawn_node().await;
    let key = hex::encode(PrivateKeySigner::random().to_bytes());
    let alone = signer(&url, &key, None);
    alone.send_direct_call(TO, Bytes::new()).await.unwrap();
    *node.stale.lock().unwrap() = Some(0);
    alone.send_direct_call(TO, Bytes::new()).await.unwrap();
    assert_eq!(node.signed(), vec![0, 0]);
}
