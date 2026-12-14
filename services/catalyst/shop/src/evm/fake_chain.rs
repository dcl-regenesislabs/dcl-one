//! A JSON-RPC chain for tests that send real signed transactions: it decodes
//! every raw transaction to its sender, nonce and hash, keeps each sender's
//! nonces, mines an accepted transaction once every lower nonce of its sender
//! is mined, and answers receipts, lookups and transaction counts from what
//! it holds. `pending` counts accepted transactions, `latest` mined ones and
//! `finalized` those mined at least the finality lag below the head.
//!
//! It also checks the one rule a relayer must never break: two different
//! transactions sent for one (sender, nonce). A send that reaches the node
//! while another accepted transaction holds its nonce is refused as a node
//! would ("nonce too low" once that one is mined, "replacement transaction
//! underpriced" before) and noted in [`FakeChain::violations`].
//!
//! Knobs:
//! - [`FakeChain::drop_next_sends`] loses sends before the node takes them;
//!   the caller sees a timeout.
//! - [`FakeChain::lose_next_answers`] takes sends and then answers a timeout.
//! - [`FakeChain::stall_next_sends`] never answers sends and never takes
//!   them, so a test can stop the caller mid-send.
//! - [`FakeChain::hold_mining`] keeps accepted transactions pending (`pending`
//!   ahead of `latest`) until it is turned off.
//! - [`FakeChain::lag_finality`] keeps the last blocks from being final
//!   (`latest` ahead of `finalized`).
//! - [`FakeChain::lag_pending`] answers an older `pending` count for a number
//!   of reads, as a load-balanced endpoint whose backends lag one another can.
//!
//! Methods it does not model (`eth_call`, `eth_getCode`, ...) go to the
//! handler given to [`FakeChain::with_calls`]. The chain answers on `/` and
//! on `/{caller}`, and counts accepted sends per caller path
//! ([`FakeChain::accepted_from`]), so tests can tell their clients apart.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use alloy_consensus::{SignableTransaction, Transaction as _, TxEnvelope};
use alloy_eips::eip2718::Decodable2718;
use alloy_primitives::{Address, B256, Signature};
use axum::Json;
use axum::extract::{Path, State};
use axum::routing::post;
use serde_json::{Value, json};
use tokio::sync::Notify;

/// A transaction the node accepted.
#[derive(Debug, Clone)]
pub(crate) struct ChainTx {
    pub hash: B256,
    pub from: Address,
    pub nonce: u64,
    /// The block it was mined in; `None` while it is pending.
    pub block: Option<u64>,
}

/// What a method outside the modelled set answers: a result, or an error
/// message the node reports as a revert.
pub(crate) type CallAnswer = Option<Result<Value, String>>;
type CallHandler = Box<dyn Fn(&str, &Value) -> CallAnswer + Send + Sync>;

#[derive(Default)]
struct Ledger {
    txs: HashMap<B256, ChainTx>,
    /// The accepted transaction holding each (sender, nonce).
    held: HashMap<(Address, u64), B256>,
    /// Each sender's mined transaction count.
    mined_count: HashMap<Address, u64>,
    /// Hashes in mining order: block `n` holds `mined[n - 1]`.
    mined: Vec<B256>,
    violations: Vec<String>,
    /// Accepted sends per caller path.
    accepted_from: HashMap<String, u32>,
    hold_mining: bool,
    /// The hashes looked up and not found while mining was held.
    unknown_while_held: Vec<B256>,
    finality_lag: u64,
    /// The `pending` counts [`FakeChain::lag_pending`] answers, and how many
    /// reads still get them.
    lag: Option<(HashMap<Address, u64>, u32)>,
}

impl Ledger {
    fn mined_count(&self, from: Address) -> u64 {
        self.mined_count.get(&from).copied().unwrap_or(0)
    }

    /// Mined plus the accepted transactions right above them.
    fn pending_count(&self, from: Address) -> u64 {
        let mut count = self.mined_count(from);
        while self.held.contains_key(&(from, count)) {
            count += 1;
        }
        count
    }

    /// The sender's transactions mined at least `finality_lag` blocks below
    /// the head.
    fn finalized_count(&self, from: Address) -> u64 {
        let head = self.mined.len() as u64;
        let last_final = head.saturating_sub(self.finality_lag);
        let mut count = 0;
        while let Some(tx) = self
            .held
            .get(&(from, count))
            .and_then(|hash| self.txs.get(hash))
        {
            if tx.block.is_none_or(|block| block > last_final) {
                break;
            }
            count += 1;
        }
        count
    }

    /// Mines `from`'s accepted transactions from its next nonce up, unless
    /// mining is held.
    fn mine(&mut self, from: Address) {
        if self.hold_mining {
            return;
        }
        loop {
            let next = self.mined_count(from);
            let Some(hash) = self.held.get(&(from, next)).copied() else {
                return;
            };
            self.mined.push(hash);
            let block = self.mined.len() as u64;
            if let Some(tx) = self.txs.get_mut(&hash) {
                tx.block = Some(block);
            }
            self.mined_count.insert(from, next + 1);
        }
    }
}

pub(crate) struct FakeChain {
    chain_id: u64,
    ledger: Mutex<Ledger>,
    drop_sends: AtomicU32,
    lose_answers: AtomicU32,
    lost: AtomicU32,
    stall_sends: AtomicU32,
    stalled: AtomicU32,
    /// Set by [`Self::lose_stalled`]: hanging sends end, never taken.
    stall_over: AtomicBool,
    stall_ended: Notify,
    calls: CallHandler,
}

impl FakeChain {
    pub(crate) fn new(chain_id: u64) -> Self {
        Self {
            chain_id,
            ledger: Mutex::default(),
            drop_sends: AtomicU32::new(0),
            lose_answers: AtomicU32::new(0),
            lost: AtomicU32::new(0),
            stall_sends: AtomicU32::new(0),
            stalled: AtomicU32::new(0),
            stall_over: AtomicBool::new(false),
            stall_ended: Notify::new(),
            calls: Box::new(|_, _| None),
        }
    }

    /// Answers the methods the chain does not model (`eth_call`,
    /// `eth_getCode`, `eth_getStorageAt`, ...); `None` is "method not found".
    pub(crate) fn with_calls(
        mut self,
        calls: impl Fn(&str, &Value) -> CallAnswer + Send + Sync + 'static,
    ) -> Self {
        self.calls = Box::new(calls);
        self
    }

    /// Serves the chain on a local port; the URL is its JSON-RPC endpoint.
    pub(crate) async fn spawn(self) -> (Arc<Self>, String) {
        let chain = Arc::new(self);
        let app = axum::Router::new()
            .route("/", post(handle))
            .route("/{caller}", post(handle_caller))
            .with_state(chain.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the fake chain");
        let addr = listener.local_addr().expect("fake chain address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (chain, format!("http://{addr}"))
    }

    /// The next `n` sends are lost before the node takes them; each caller
    /// sees a timeout.
    pub(crate) fn drop_next_sends(&self, n: u32) {
        self.drop_sends.store(n, Ordering::SeqCst);
    }

    /// The next `n` sends the node takes are answered with a timeout, as when
    /// the answer is lost on its way back.
    pub(crate) fn lose_next_answers(&self, n: u32) {
        self.lose_answers.store(n, Ordering::SeqCst);
    }

    /// How many answers were lost ([`Self::lose_next_answers`]).
    pub(crate) fn lost(&self) -> u32 {
        self.lost.load(Ordering::SeqCst)
    }

    /// The next `n` sends are never taken, and hang unanswered until their
    /// callers stop or [`Self::lose_stalled`] ends them.
    pub(crate) fn stall_next_sends(&self, n: u32) {
        self.stall_sends.store(n, Ordering::SeqCst);
    }

    /// How many sends are hanging ([`Self::stall_next_sends`]).
    pub(crate) fn stalled(&self) -> u32 {
        self.stalled.load(Ordering::SeqCst)
    }

    /// Ends the hanging sends with a timeout, so a caller still waiting
    /// learns its send was lost; none of them is taken.
    pub(crate) fn lose_stalled(&self) {
        self.stall_over.store(true, Ordering::SeqCst);
        self.stall_ended.notify_waiters();
    }

    /// The transaction the node holds at `from`'s `nonce`, mined or pending.
    pub(crate) fn holder(&self, from: Address, nonce: u64) -> Option<B256> {
        self.ledger
            .lock()
            .unwrap()
            .held
            .get(&(from, nonce))
            .copied()
    }

    /// While on, accepted transactions stay pending: known to lookups and
    /// counted by `pending`, with no receipt. Turning it off mines them.
    pub(crate) fn hold_mining(&self, hold: bool) {
        let mut ledger = self.ledger.lock().unwrap();
        ledger.hold_mining = hold;
        if !hold {
            let senders: Vec<Address> = ledger.held.keys().map(|(from, _)| *from).collect();
            for from in senders {
                ledger.mine(from);
            }
        }
    }

    /// How many accepted transactions are not mined yet.
    pub(crate) fn unmined(&self) -> usize {
        let ledger = self.ledger.lock().unwrap();
        ledger.txs.values().filter(|tx| tx.block.is_none()).count()
    }

    /// Whether `eth_getTransactionByHash` looked up `hash` and found nothing
    /// while mining was held.
    pub(crate) fn unknown_while_held(&self, hash: &str) -> bool {
        let Ok(hash) = hash.parse::<B256>() else {
            return false;
        };
        self.ledger
            .lock()
            .unwrap()
            .unknown_while_held
            .contains(&hash)
    }

    /// Takes an outside transaction from `from` at `nonce`, as one sent by
    /// another holder of the same key would be, and returns its hash. It
    /// mines like any other.
    pub(crate) fn take_outside(&self, from: Address, nonce: u64) -> B256 {
        let mut ledger = self.ledger.lock().unwrap();
        assert!(
            !ledger.held.contains_key(&(from, nonce)),
            "nonce {nonce} of {from:#x} is already held"
        );
        let mut seed = b"outside".to_vec();
        seed.extend_from_slice(from.as_slice());
        seed.extend_from_slice(&nonce.to_be_bytes());
        let hash = alloy_primitives::keccak256(&seed);
        ledger.txs.insert(
            hash,
            ChainTx {
                hash,
                from,
                nonce,
                block: None,
            },
        );
        ledger.held.insert((from, nonce), hash);
        ledger.mine(from);
        hash
    }

    /// The last `blocks` blocks are not final: `finalized` counts only the
    /// transactions mined below them.
    pub(crate) fn lag_finality(&self, blocks: u64) {
        self.ledger.lock().unwrap().finality_lag = blocks;
    }

    /// The next `reads` `pending` transaction counts (of any sender) answer
    /// each sender's count as it is now, however many transactions are
    /// accepted meanwhile.
    pub(crate) fn lag_pending(&self, reads: u32) {
        let mut ledger = self.ledger.lock().unwrap();
        if reads == 0 {
            ledger.lag = None;
            return;
        }
        let counts = ledger
            .held
            .keys()
            .map(|(from, _)| (*from, ledger.pending_count(*from)))
            .collect();
        ledger.lag = Some((counts, reads));
    }

    /// Every accepted transaction mined so far, in mining order.
    pub(crate) fn mined(&self) -> Vec<ChainTx> {
        let ledger = self.ledger.lock().unwrap();
        ledger
            .mined
            .iter()
            .filter_map(|hash| ledger.txs.get(hash).cloned())
            .collect()
    }

    /// How many sends the node accepted through `/{caller}`.
    pub(crate) fn accepted_from(&self, caller: &str) -> u32 {
        let ledger = self.ledger.lock().unwrap();
        ledger.accepted_from.get(caller).copied().unwrap_or(0)
    }

    /// Two different transactions sent for one (sender, nonce), as the node
    /// saw them.
    pub(crate) fn violations(&self) -> Vec<String> {
        self.ledger.lock().unwrap().violations.clone()
    }

    async fn send(&self, raw_hex: &str, caller: &str) -> Result<Value, String> {
        let bytes = hex::decode(raw_hex.trim().trim_start_matches("0x"))
            .map_err(|_| "invalid raw transaction hex".to_string())?;
        let hash = alloy_primitives::keccak256(&bytes);
        let envelope = TxEnvelope::decode_2718(&mut &bytes[..]).map_err(|e| format!("rlp: {e}"))?;
        let from = sender(&envelope).ok_or("invalid sender")?;
        if envelope.chain_id() != Some(self.chain_id) {
            return Err("invalid chain id for signer".into());
        }
        if take(&self.stall_sends) {
            self.stalled.fetch_add(1, Ordering::SeqCst);
            loop {
                let ended = self.stall_ended.notified();
                if self.stall_over.load(Ordering::SeqCst) {
                    return Err("upstream request timeout".into());
                }
                ended.await;
            }
        }
        if take(&self.drop_sends) {
            return Err("upstream request timeout".into());
        }
        let nonce = envelope.nonce();
        let mut ledger = self.ledger.lock().unwrap();
        if let Some(known) = ledger.txs.get(&hash) {
            // A node drops mined transactions from its pool, so it answers
            // their bytes by the nonce they used.
            return Err(if known.block.is_some() {
                "nonce too low".into()
            } else {
                "already known".into()
            });
        }
        if let Some(holder) = ledger.held.get(&(from, nonce)).copied() {
            let mined = ledger.txs.get(&holder).is_some_and(|tx| tx.block.is_some());
            ledger.violations.push(format!(
                "chain {}: {hash:#x} sent for {from:#x} nonce {nonce}, held by {holder:#x}",
                self.chain_id
            ));
            return Err(if mined {
                "nonce too low".into()
            } else {
                "replacement transaction underpriced".into()
            });
        }
        // Every mined nonce is held, so the check above refused any lower one.
        debug_assert!(nonce >= ledger.mined_count(from));
        ledger.txs.insert(
            hash,
            ChainTx {
                hash,
                from,
                nonce,
                block: None,
            },
        );
        ledger.held.insert((from, nonce), hash);
        *ledger.accepted_from.entry(caller.to_string()).or_default() += 1;
        ledger.mine(from);
        drop(ledger);
        if take(&self.lose_answers) {
            self.lost.fetch_add(1, Ordering::SeqCst);
            return Err("upstream request timeout".into());
        }
        Ok(json!(format!("{hash:#x}")))
    }

    fn transaction_count(&self, params: &Value) -> Result<Value, String> {
        let from: Address = params[0]
            .as_str()
            .and_then(|a| a.parse().ok())
            .ok_or("invalid address")?;
        let mut ledger = self.ledger.lock().unwrap();
        let count = match params[1].as_str() {
            Some("pending") => match ledger.lag.as_mut() {
                Some((counts, reads)) => {
                    let count = counts.get(&from).copied().unwrap_or(0);
                    *reads -= 1;
                    if *reads == 0 {
                        ledger.lag = None;
                    }
                    count
                }
                None => ledger.pending_count(from),
            },
            Some("finalized" | "safe") => ledger.finalized_count(from),
            _ => ledger.mined_count(from),
        };
        Ok(json!(format!("{count:#x}")))
    }

    fn lookup(&self, params: &Value) -> Option<ChainTx> {
        let hash: B256 = params[0].as_str()?.parse().ok()?;
        self.ledger.lock().unwrap().txs.get(&hash).cloned()
    }

    /// [`Self::lookup`] for `eth_getTransactionByHash`, noting the misses
    /// while mining is held.
    fn lookup_by_hash(&self, params: &Value) -> Option<ChainTx> {
        let hash: B256 = params[0].as_str()?.parse().ok()?;
        let mut ledger = self.ledger.lock().unwrap();
        let found = ledger.txs.get(&hash).cloned();
        if found.is_none() && ledger.hold_mining {
            ledger.unknown_while_held.push(hash);
        }
        found
    }

    fn receipt(&self, params: &Value) -> Value {
        match self.lookup(params) {
            Some(tx) if tx.block.is_some() => json!({
                "transactionHash": format!("{:#x}", tx.hash),
                "status": "0x1",
                "blockNumber": format!("{:#x}", tx.block.unwrap_or_default()),
                "logs": [],
            }),
            _ => Value::Null,
        }
    }

    fn head(&self) -> u64 {
        self.ledger.lock().unwrap().mined.len() as u64
    }

    /// The block a tag or number names: `finalized` and `safe` are
    /// [`Self::lag_finality`] blocks below the head; a number past the head
    /// is the head (this chain has no missing blocks to answer `null` for).
    fn block_number(&self, tag: &Value) -> u64 {
        let ledger = self.ledger.lock().unwrap();
        let head = ledger.mined.len() as u64;
        match tag.as_str() {
            Some("finalized" | "safe") => head.saturating_sub(ledger.finality_lag),
            Some("earliest") => 0,
            Some(number) if number.starts_with("0x") => {
                u64::from_str_radix(&number[2..], 16).map_or(head, |n| n.min(head))
            }
            _ => head,
        }
    }
}

/// A signed transaction's hash, sender and nonce.
pub(crate) fn signed(raw_hex: &str) -> Option<(B256, Address, u64)> {
    let bytes = hex::decode(raw_hex.trim().trim_start_matches("0x")).ok()?;
    let envelope = TxEnvelope::decode_2718(&mut &bytes[..]).ok()?;
    Some((
        alloy_primitives::keccak256(&bytes),
        sender(&envelope)?,
        envelope.nonce(),
    ))
}

/// The recovered signer of a decoded transaction.
fn sender(envelope: &TxEnvelope) -> Option<Address> {
    let (signature, prehash): (&Signature, B256) = match envelope {
        TxEnvelope::Legacy(tx) => (tx.signature(), tx.tx().signature_hash()),
        TxEnvelope::Eip2930(tx) => (tx.signature(), tx.tx().signature_hash()),
        TxEnvelope::Eip1559(tx) => (tx.signature(), tx.tx().signature_hash()),
        TxEnvelope::Eip4844(tx) => (tx.signature(), tx.tx().signature_hash()),
        TxEnvelope::Eip7702(tx) => (tx.signature(), tx.tx().signature_hash()),
    };
    signature.recover_address_from_prehash(&prehash).ok()
}

fn take(counter: &AtomicU32) -> bool {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

async fn handle(State(chain): State<Arc<FakeChain>>, Json(req): Json<Value>) -> Json<Value> {
    answer(&chain, "", req).await
}

async fn handle_caller(
    State(chain): State<Arc<FakeChain>>,
    Path(caller): Path<String>,
    Json(req): Json<Value>,
) -> Json<Value> {
    answer(&chain, &caller, req).await
}

async fn answer(chain: &FakeChain, caller: &str, req: Value) -> Json<Value> {
    let id = req.get("id").cloned().unwrap_or(json!(1));
    let params = req.get("params").cloned().unwrap_or(json!([]));
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let answer: Result<Value, (i64, String)> = match method {
        "eth_chainId" => Ok(json!(format!("{:#x}", chain.chain_id))),
        "eth_blockNumber" => Ok(json!(format!("{:#x}", chain.head()))),
        "eth_getBlockByNumber" => Ok(json!({
            "number": format!("{:#x}", chain.block_number(&params[0])),
            "baseFeePerGas": "0x3b9aca00",
            "timestamp": "0x6553f100",
        })),
        "eth_estimateGas" => Ok(json!("0x5208")),
        "eth_gasPrice" => Ok(json!("0x3b9aca00")),
        "eth_maxPriorityFeePerGas" => Ok(json!("0x59682f00")),
        "eth_getTransactionCount" => chain.transaction_count(&params).map_err(|e| (-32602, e)),
        "eth_sendRawTransaction" => match params[0].as_str() {
            Some(raw) => chain.send(raw, caller).await.map_err(|e| (-32000, e)),
            None => Err((-32602, "missing raw transaction".into())),
        },
        "eth_getTransactionByHash" => Ok(match chain.lookup_by_hash(&params) {
            Some(tx) => json!({
                "hash": format!("{:#x}", tx.hash),
                "from": format!("{:#x}", tx.from),
                "nonce": format!("{:#x}", tx.nonce),
                "blockNumber": tx.block.map(|b| format!("{b:#x}")),
            }),
            None => Value::Null,
        }),
        "eth_getTransactionReceipt" => Ok(chain.receipt(&params)),
        other => match (chain.calls)(other, &params) {
            Some(Ok(result)) => Ok(result),
            Some(Err(message)) => Err((3, message)),
            None => Err((-32601, "method not found".into())),
        },
    };
    Json(match answer {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

mod tests {
    use std::time::Duration;

    use alloy_primitives::Bytes;
    use alloy_signer_local::PrivateKeySigner;

    use super::*;
    use crate::evm::chain::ChainComponent;
    use crate::evm::errors::ApiError;
    use crate::evm::signer::DirectSigner;

    fn signer_over(url: &str) -> DirectSigner {
        signer_of(url, &PrivateKeySigner::random())
    }

    fn signer_of(url: &str, key: &PrivateKeySigner) -> DirectSigner {
        let rpc = Arc::new(ChainComponent::new(
            crate::http::Outbound::for_tests(),
            url,
            Duration::from_secs(5),
        ));
        DirectSigner::new(
            rpc,
            &hex::encode(key.to_bytes()),
            137,
            1_000_000,
            Duration::from_millis(10),
            Duration::from_millis(200),
        )
        .unwrap()
    }

    /// A legacy transaction of `key` at `nonce` on chain 137, as `0x` hex,
    /// and its hash.
    fn signed_at(key: &PrivateKeySigner, nonce: u64, input: &'static [u8]) -> (String, String) {
        use alloy_consensus::TxLegacy;
        use alloy_eips::eip2718::Encodable2718;
        use alloy_primitives::{TxKind, U256};
        use alloy_signer::SignerSync;

        let tx = TxLegacy {
            chain_id: Some(137),
            nonce,
            gas_price: 1,
            gas_limit: 21_000,
            to: TxKind::Call(Address::repeat_byte(0x11)),
            value: U256::ZERO,
            input: Bytes::from_static(input),
        };
        let signature = key.sign_hash_sync(&tx.signature_hash()).unwrap();
        let raw = TxEnvelope::from(tx.into_signed(signature)).encoded_2718();
        (
            format!("{:#x}", alloy_primitives::keccak256(&raw)),
            format!("0x{}", hex::encode(raw)),
        )
    }

    /// The check can fail: a `pending` count that lags by one transaction
    /// makes a signer sign its next send at a nonce already mined, and the
    /// chain refuses it and reports the reuse.
    #[tokio::test]
    async fn a_lagging_pending_count_is_reported_as_a_reused_nonce() {
        let (chain, url) = FakeChain::new(137).spawn().await;
        let signer = signer_over(&url);
        let to = Address::repeat_byte(0x11);

        chain.lag_pending(2);
        let first = signer.send_direct_call(to, Bytes::from_static(&[1])).await;
        assert!(first.is_ok(), "{first:?}");
        assert!(chain.violations().is_empty());
        let second = signer.send_direct_call(to, Bytes::from_static(&[2])).await;
        assert!(second.is_err(), "the reused nonce is refused: {second:?}");
        let violations = chain.violations();
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(chain.mined().len(), 1);

        let third = signer.send_direct_call(to, Bytes::from_static(&[3])).await;
        assert!(third.is_ok(), "the lag is over: {third:?}");
        let mined = chain.mined();
        assert_eq!(
            mined.iter().map(|tx| tx.nonce).collect::<Vec<_>>(),
            [0, 1],
            "one transaction per nonce"
        );
        assert_eq!(chain.violations().len(), 1);
    }

    /// A recorded transaction is not re-sent while a nonce below it is free.
    /// The node's `pending` count stops at the first free nonce, so it cannot
    /// show that another holder of the key already sent a transaction at the
    /// recorded nonce, and re-sending there would put a second transaction at
    /// it. Once the lower nonces are held, the count shows the holder and the
    /// recorded bytes still stay out; at a nonce nothing holds, they go out
    /// as soon as the nonces below it are held.
    #[tokio::test]
    async fn a_rebroadcast_waits_while_a_lower_nonce_is_free() {
        let (chain, url) = FakeChain::new(137).spawn().await;
        let key = PrivateKeySigner::random();
        let signer = signer_of(&url, &key);
        let relayer = key.address();
        let to = Address::repeat_byte(0x11);
        chain.hold_mining(true);

        // Nonces 0 and 1 are free, and another holder of the key took 2.
        let outside = chain.take_outside(relayer, 2);
        let (taken_hash, taken_raw) = signed_at(&key, 2, &[2]);
        let waiting = signer.rebroadcast(&taken_hash, &taken_raw).await;
        assert!(
            matches!(waiting, Err(ApiError::RelayerTimeout(_))),
            "{waiting:?}"
        );
        assert!(chain.violations().is_empty(), "{:?}", chain.violations());

        // Its own sends take nonces 0 and 1: `pending` passes 2 and shows the
        // outside transaction there.
        for data in [[0u8], [1u8]] {
            signer
                .send_direct_call(to, Bytes::copy_from_slice(&data))
                .await
                .unwrap();
        }
        let held = signer.rebroadcast(&taken_hash, &taken_raw).await;
        assert!(matches!(held, Err(ApiError::RelayerTimeout(_))), "{held:?}");
        assert_eq!(chain.holder(relayer, 2), Some(outside));
        assert!(chain.violations().is_empty(), "{:?}", chain.violations());

        // A recorded transaction at 4 waits for 3, which nothing holds yet,
        // and goes out once a send takes 3.
        let (free_hash, free_raw) = signed_at(&key, 4, &[4]);
        let gap = signer.rebroadcast(&free_hash, &free_raw).await;
        assert!(matches!(gap, Err(ApiError::RelayerTimeout(_))), "{gap:?}");
        assert_eq!(chain.holder(relayer, 4), None, "nothing sent above the gap");
        signer
            .send_direct_call(to, Bytes::from_static(&[3]))
            .await
            .unwrap();
        assert_eq!(
            signer.rebroadcast(&free_hash, &free_raw).await.unwrap(),
            crate::evm::signer::Rebroadcast::Sent
        );
        assert_eq!(
            chain.holder(relayer, 4).map(|hash| format!("{hash:#x}")),
            Some(free_hash)
        );

        chain.hold_mining(false);
        assert_eq!(
            chain.mined().iter().map(|tx| tx.nonce).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4],
            "one transaction per nonce"
        );
        assert!(chain.violations().is_empty(), "{:?}", chain.violations());
    }

    /// Held mining puts `pending` ahead of `latest`, and a finality lag puts
    /// `latest` ahead of `finalized`.
    #[tokio::test]
    async fn pending_latest_and_finalized_counts_can_differ() {
        let (chain, url) = FakeChain::new(137).spawn().await;
        let signer = signer_over(&url);
        let relayer = signer.relayer_address();
        let to = Address::repeat_byte(0x11);
        let count = |tag: &str| {
            let chain = chain.clone();
            let params = json!([format!("{relayer:#x}"), tag]);
            move || {
                let hex = chain.transaction_count(&params).unwrap();
                u64::from_str_radix(hex.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
            }
        };
        let (pending, latest, finalized) = (count("pending"), count("latest"), count("finalized"));

        chain.lag_finality(1);
        signer
            .send_direct_call(to, Bytes::from_static(&[1]))
            .await
            .unwrap();
        chain.hold_mining(true);
        let held = signer
            .send_direct_call(to, Bytes::from_static(&[2]))
            .await
            .unwrap();
        assert_eq!((pending(), latest(), finalized()), (2, 1, 0));
        assert_eq!(
            signer.fetch_receipt_once(&held).await.unwrap().0,
            crate::evm::signer::ReceiptOutcome::Pending
        );

        chain.hold_mining(false);
        assert_eq!((pending(), latest(), finalized()), (2, 2, 1));
        assert_eq!(
            [json!("latest"), json!("finalized"), json!("0x1")].map(|tag| chain.block_number(&tag)),
            [2, 1, 1],
            "blocks by tag"
        );
        chain.lag_finality(0);
        assert_eq!(finalized(), 2);
    }

    /// Bytes sent again are "already known" while pending and "nonce too
    /// low" once mined, as a node that dropped them from its pool answers;
    /// neither is a second transaction at the nonce.
    #[tokio::test]
    async fn the_same_bytes_sent_again_are_not_a_violation() {
        use alloy_consensus::TxLegacy;
        use alloy_eips::eip2718::Encodable2718;
        use alloy_primitives::{TxKind, U256};
        use alloy_signer::SignerSync;

        let chain = FakeChain::new(137);
        let key = PrivateKeySigner::random();
        let tx = TxLegacy {
            chain_id: Some(137),
            nonce: 0,
            gas_price: 1,
            gas_limit: 21_000,
            to: TxKind::Call(Address::repeat_byte(0x11)),
            value: U256::ZERO,
            input: Bytes::new(),
        };
        let signature = key.sign_hash_sync(&tx.signature_hash()).unwrap();
        let raw = hex::encode(TxEnvelope::from(tx.into_signed(signature)).encoded_2718());

        chain.hold_mining(true);
        assert!(chain.send(&raw, "").await.is_ok());
        assert_eq!(chain.send(&raw, "").await, Err("already known".into()));
        chain.hold_mining(false);
        assert_eq!(chain.send(&raw, "").await, Err("nonce too low".into()));
        assert!(chain.violations().is_empty());
        assert_eq!(chain.mined().len(), 1);
    }
}
