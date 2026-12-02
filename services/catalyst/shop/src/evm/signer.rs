//! The direct JSON-RPC signer: the relayer key signs a transaction locally
//! (EIP-1559 when the chain reports a base fee, EIP-155 legacy otherwise)
//! and the raw bytes go out through the shared guarded client as
//! `eth_sendRawTransaction`; receipts come back the same way. The old crate
//! let alloy's provider own a second HTTP client and its fee filler; v2 keeps
//! the same sizing rule (gas estimate under `MAX_GAS_LIMIT`, `2 * base + tip`)
//! over the ONE client. The key is parsed once and never formatted.

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

use alloy_consensus::{SignableTransaction, TxEip1559, TxLegacy};
use alloy_eips::eip2718::Encodable2718;
use alloy_primitives::{Address, B256, Bytes, TxHash, TxKind, U256};
use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use serde::Deserialize;
use serde_json::json;

use sqlx::{PgPool, Postgres, Transaction};

use super::chain::{ChainComponent, ChainError};
use super::errors::ApiError;
use super::rpc::{RpcError, decode_hex, parse_quantity_u64, parse_quantity_u128};
use super::transaction::TransactionData;

fn within_gas_cap(estimate: u64, cap: u64) -> bool {
    cap == 0 || estimate <= cap
}

/// A signing key as every direct signer reads it (hex, with or without `0x`): a 32-byte
/// secp256k1 scalar in range, so zero or the curve order are refused like malformed hex. The
/// error carries no part of the key.
pub(crate) fn parse_signing_key(key: &str) -> Result<PrivateKeySigner, ()> {
    PrivateKeySigner::from_str(key.trim().trim_start_matches("0x")).map_err(|_| ())
}

/// The fee per gas a transaction is signed with: what it may pay per unit of gas at most,
/// the EIP-1559 `max_fee_per_gas` (not its tip) or a legacy `gas_price`.
fn signed_fee_per_gas(fees: &Fees) -> u128 {
    match fees {
        Fees::Eip1559 {
            max_fee_per_gas, ..
        } => *max_fee_per_gas,
        Fees::Legacy { gas_price } => *gas_price,
    }
}

/// `Err(fee)` when `fees` would be signed above `cap` (`RELAYER_MAX_FEE_PER_GAS_WEI`); no cap, any fee.
fn within_fee_cap(fees: &Fees, cap: Option<u128>) -> Result<(), u128> {
    let fee = signed_fee_per_gas(fees);
    match cap {
        Some(cap) if fee > cap => Err(fee),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptOutcome {
    Confirmed,
    Reverted,
    Pending,
}

pub fn classify_receipt(status: Option<bool>) -> ReceiptOutcome {
    match status {
        Some(true) => ReceiptOutcome::Confirmed,
        Some(false) => ReceiptOutcome::Reverted,
        None => ReceiptOutcome::Pending,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptLog {
    pub address: Address,
    pub topics: Vec<B256>,
    pub data: Bytes,
}

#[derive(Deserialize)]
struct WireReceipt {
    status: Option<String>,
    #[serde(rename = "blockNumber", default)]
    block_number: Option<String>,
    #[serde(default)]
    logs: Vec<WireLog>,
}

#[derive(Deserialize)]
struct WireLog {
    address: Address,
    #[serde(default)]
    topics: Vec<B256>,
    #[serde(default)]
    data: Bytes,
}

#[derive(Deserialize)]
struct WireBlockFees {
    #[serde(rename = "baseFeePerGas")]
    base_fee_per_gas: Option<String>,
}

enum Fees {
    Eip1559 {
        max_fee_per_gas: u128,
        max_priority_fee_per_gas: u128,
    },
    Legacy {
        gas_price: u128,
    },
}

/// What [`DirectSigner::rebroadcast`] found for a recorded transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rebroadcast {
    /// It already has a receipt.
    Settled,
    /// It had none and was re-sent (or the node already holds it).
    Sent,
    /// No receipt, but the node knows the transaction: alive, not re-sent.
    Known,
    /// On this look it can never mine: a finalized transaction holds its
    /// nonce, and neither its receipt nor the transaction itself is found.
    /// One look can be wrong (a lagging backend, a bounded transaction
    /// index), so the caller acts only on two looks minutes apart.
    Dead,
}

/// A signed transaction ready to send: its hash and its raw bytes as `0x` hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedTx {
    pub hash: String,
    pub raw: String,
}

pub struct DirectSigner {
    chain: Arc<ChainComponent>,
    signer: PrivateKeySigner,
    chain_id: u64,
    relayer_address: Address,
    max_gas_limit: u64,
    max_fee_per_gas: Option<u128>,
    receipt_poll_interval: Duration,
    receipt_timeout: Duration,
    /// Serializes this signer's sends inside the process. Taken before the
    /// nonce lock, so a process parks at most one pool connection per signer.
    /// Shared so a send's own task ([`Wallet`]) keeps holding it.
    send_lock: Arc<tokio::sync::Mutex<()>>,
    /// The pool whose advisory lock serializes every process that signs with
    /// this key on this chain ([`Self::with_nonce_lock`]); `None` serializes
    /// this process alone.
    nonce_lock: Option<PgPool>,
}

impl std::fmt::Debug for DirectSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectSigner")
            .field("chain_id", &self.chain_id)
            .field("relayer_address", &self.relayer_address)
            .finish_non_exhaustive()
    }
}

impl DirectSigner {
    /// `key` is the hex private key (with or without `0x`); the error names
    /// the variable and never repeats the value.
    pub fn new(
        chain: Arc<ChainComponent>,
        key: &str,
        chain_id: u64,
        max_gas_limit: u64,
        receipt_poll_interval: Duration,
        receipt_timeout: Duration,
    ) -> Result<Self, String> {
        let signer = parse_signing_key(key)
            .map_err(|_| "invalid RELAYER_PRIVATE_KEY: not a 32-byte secp256k1 key".to_string())?;
        let relayer_address = signer.address();
        Ok(Self {
            chain,
            signer,
            chain_id,
            relayer_address,
            max_gas_limit,
            max_fee_per_gas: None,
            receipt_poll_interval: receipt_poll_interval.max(Duration::from_millis(1)),
            receipt_timeout,
            send_lock: Arc::new(tokio::sync::Mutex::new(())),
            nonce_lock: None,
        })
    }

    /// Serializes nonce allocation across processes: every send holds a
    /// PostgreSQL advisory lock on (`chain_id`, relayer address) from the
    /// `pending` nonce read through `eth_sendRawTransaction`, so two
    /// processes holding the same key never sign two transactions with one
    /// nonce. Under the lock the last nonce sent is kept in
    /// `shop.relayer_nonces`, so a node answering a stale `pending` count
    /// does not hand out that nonce again ([`Self::choose_nonce`]). Without
    /// it only this process's sends are serialized, and the nonce is the
    /// `pending` count alone.
    pub fn with_nonce_lock(mut self, pool: PgPool) -> Self {
        self.nonce_lock = Some(pool);
        self
    }

    /// Caps the fee per gas this signer signs (`RELAYER_MAX_FEE_PER_GAS_WEI`): a transaction
    /// whose `max_fee_per_gas` (or legacy `gas_price`) would exceed it is refused before it is
    /// signed or sent. `None` keeps it uncapped.
    pub fn with_max_fee_per_gas(mut self, cap: Option<u128>) -> Self {
        self.max_fee_per_gas = cap;
        self
    }

    /// The fee-per-gas cap this signer signs under, if any.
    #[cfg(test)]
    pub(crate) fn max_fee_per_gas(&self) -> Option<u128> {
        self.max_fee_per_gas
    }

    pub fn relayer_address(&self) -> Address {
        self.relayer_address
    }

    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }

    pub fn chain(&self) -> &ChainComponent {
        &self.chain
    }

    pub async fn eth_call(&self, to: Address, data: Bytes) -> Result<Bytes, ApiError> {
        self.chain
            .eth_call(to, &data)
            .await
            .map(Bytes::from)
            .map_err(|e| ApiError::RelayerFailed(format!("eth_call failed: {e}")))
    }

    pub async fn await_receipt(&self, tx_hash_hex: &str) -> Result<ReceiptOutcome, ApiError> {
        let (outcome, _logs) = self.await_receipt_detailed(tx_hash_hex).await?;
        Ok(outcome)
    }

    pub async fn await_receipt_detailed(
        &self,
        tx_hash_hex: &str,
    ) -> Result<(ReceiptOutcome, Vec<ReceiptLog>), ApiError> {
        let hash = parse_tx_hash(tx_hash_hex)?;
        let deadline = Instant::now() + self.receipt_timeout;
        let mut delay = self.receipt_poll_interval;
        loop {
            match tokio::time::timeout_at(deadline, self.receipt(hash)).await {
                Ok(Ok(Some((outcome, logs, _)))) => {
                    tracing::info!(tx_hash = %tx_hash_hex, ?outcome, "broker tx receipt observed");
                    return Ok((outcome, logs));
                }
                Ok(Ok(None)) | Err(_) => {}
                Ok(Err(e)) => {
                    tracing::warn!(tx_hash = %tx_hash_hex, error = %e, "receipt poll RPC error; retrying")
                }
            }
            if Instant::now() >= deadline {
                tracing::warn!(
                    tx_hash = %tx_hash_hex,
                    timeout_ms = u64::try_from(self.receipt_timeout.as_millis()).unwrap_or(u64::MAX),
                    "broker tx not mined within receipt timeout; leaving for reconciler"
                );
                return Ok((ReceiptOutcome::Pending, Vec::new()));
            }
            tokio::time::sleep(delay.min(deadline.saturating_duration_since(Instant::now()))).await;
            delay = delay
                .saturating_mul(2)
                .min(self.receipt_poll_interval.max(Duration::from_secs(15)));
        }
    }

    pub async fn fetch_receipt_once(
        &self,
        tx_hash_hex: &str,
    ) -> Result<(ReceiptOutcome, Vec<ReceiptLog>), ApiError> {
        let (outcome, logs, _) = self.fetch_receipt_with_block(tx_hash_hex).await?;
        Ok((outcome, logs))
    }

    /// [`Self::fetch_receipt_once`] plus the block the receipt was mined in.
    pub async fn fetch_receipt_with_block(
        &self,
        tx_hash_hex: &str,
    ) -> Result<(ReceiptOutcome, Vec<ReceiptLog>, Option<u64>), ApiError> {
        let hash = parse_tx_hash(tx_hash_hex)?;
        match self.receipt(hash).await {
            Ok(Some(found)) => Ok(found),
            Ok(None) => Ok((ReceiptOutcome::Pending, Vec::new(), None)),
            Err(e) => Err(ApiError::RelayerFailed(format!(
                "receipt lookup failed for {tx_hash_hex}: {e}"
            ))),
        }
    }

    /// The chain head and block `number`'s timestamp (unix seconds).
    pub async fn head_and_block_time(&self, number: u64) -> Result<(u64, i64), ApiError> {
        let rpc = self.chain.rpc();
        let fail = |e: RpcError| ApiError::RelayerFailed(format!("block lookup failed: {e}"));
        let head = rpc
            .call_hex("eth_blockNumber", json!([]))
            .await
            .map_err(fail)
            .and_then(|h| parse_quantity_u64(&h).map_err(fail))?;
        let block = rpc
            .call(
                "eth_getBlockByNumber",
                json!([format!("0x{number:x}"), false]),
            )
            .await
            .map_err(fail)?;
        let timestamp = block
            .get("timestamp")
            .and_then(|t| t.as_str())
            .ok_or_else(|| ApiError::RelayerFailed(format!("block {number} has no timestamp")))
            .and_then(|t| parse_quantity_u64(t).map_err(fail))?;
        Ok((head, i64::try_from(timestamp).unwrap_or(i64::MAX)))
    }

    async fn receipt(
        &self,
        hash: TxHash,
    ) -> Result<Option<(ReceiptOutcome, Vec<ReceiptLog>, Option<u64>)>, RpcError> {
        self.wallet().receipt(hash).await
    }

    /// What a send needs from here on, owned, for the task it finishes in.
    fn wallet(&self) -> Wallet {
        Wallet {
            chain: self.chain.clone(),
            chain_id: self.chain_id,
            relayer_address: self.relayer_address,
        }
    }

    pub async fn send_meta_transaction(&self, tx: &TransactionData) -> Result<String, ApiError> {
        let to = Address::from_str(tx.params[0].trim())
            .map_err(|e| ApiError::InvalidTransaction(format!("invalid `to` address: {e}")))?;
        let data = Bytes::from_str(tx.params[1].trim())
            .map_err(|e| ApiError::InvalidTransaction(format!("invalid call data: {e}")))?;
        self.broadcast(to, data, "broadcast meta-transaction via direct JSON-RPC")
            .await
    }

    pub async fn send_direct_call(&self, to: Address, data: Bytes) -> Result<String, ApiError> {
        self.broadcast(to, data, "broadcast direct contract call via JSON-RPC")
            .await
    }

    async fn broadcast(
        &self,
        to: Address,
        data: Bytes,
        log_msg: &'static str,
    ) -> Result<String, ApiError> {
        let guard = self.send_lock.clone().lock_owned().await;
        let mut lock = self.lock_nonce().await?;
        let wallet = self.wallet();
        let prepared = async {
            let (signed, allocation) = self.sign_call(to, data, &mut lock).await?;
            if !self.still_holds(&mut lock).await {
                return Err(ApiError::RelayerFailed(format!(
                    "{NONCE_LOCK_LOST}; transaction {} was not sent",
                    signed.hash
                )));
            }
            Ok((signed, allocation))
        }
        .await;
        let (signed, allocation) = match prepared {
            Ok(prepared) => prepared,
            Err(e) => {
                wallet.release_nonce(lock).await;
                return Err(e);
            }
        };
        let tx_hash = signed.hash.clone();
        let sent = finish_in_task(&tx_hash, async move {
            let _guard = guard;
            let mut lock = lock;
            let sent = wallet.send_signed(&signed).await;
            // `send_signed` answers `RelayerFailed` only when the node refused the transaction
            // and holds no copy of it: the one attempted send that took no nonce.
            if !matches!(sent, Err(ApiError::RelayerFailed(_))) {
                wallet
                    .advance_nonce(&mut lock, allocation, &signed.hash)
                    .await;
            }
            wallet.release_nonce(lock).await;
            sent
        })
        .await?;
        tracing::info!(tx_hash = %sent, relayer = %self.relayer_address, "{log_msg}");
        Ok(sent)
    }

    /// Signs a contract call and hands it to `record` before anything is
    /// sent: the caller persists the hash and the raw bytes, and only then
    /// does the transaction go out. An `Err` from signing or from `record`
    /// means nothing was broadcast. Once `record` succeeds, a failed send is
    /// indeterminate (the node may hold the transaction) and answers
    /// `RelayerTimeout`; the recorded bytes are re-sent with
    /// [`Self::rebroadcast`], and replaced by a newly signed transaction
    /// only once it provably can never mine ([`Rebroadcast::Dead`]).
    /// The send lock (and the nonce lock, [`Self::with_nonce_lock`]) is held
    /// from the nonce read through the send, so the record step stays inside
    /// the nonce's critical section. `record` must not wait on another send
    /// of this signer.
    pub async fn send_direct_call_recorded<F, Fut>(
        &self,
        to: Address,
        data: Bytes,
        record: F,
    ) -> Result<String, ApiError>
    where
        F: FnOnce(SignedTx) -> Fut,
        Fut: std::future::Future<Output = Result<(), ApiError>>,
    {
        let guard = self.send_lock.clone().lock_owned().await;
        let mut lock = self.lock_nonce().await?;
        let wallet = self.wallet();
        let prepared = async {
            let (signed, allocation) = self.sign_call(to, data, &mut lock).await?;
            let tx_hash = signed.hash.clone();
            let raw = signed.raw.clone();
            record(signed).await?;
            if !self.still_holds(&mut lock).await {
                // Recorded, so a resume re-sends these exact bytes; a new
                // transaction for this nonce is signed only once they are dead.
                return Err(ApiError::RelayerTimeout(format!(
                    "transaction {tx_hash} is recorded but was not sent ({NONCE_LOCK_LOST}); retry \
                     with the same key to send it"
                )));
            }
            Ok((tx_hash, raw, allocation))
        }
        .await;
        let (tx_hash, raw, allocation) = match prepared {
            Ok(prepared) => prepared,
            Err(e) => {
                wallet.release_nonce(lock).await;
                return Err(e);
            }
        };
        let task_hash = tx_hash.clone();
        finish_in_task(&tx_hash, async move {
            let _guard = guard;
            let mut lock = lock;
            let tx_hash = task_hash;
            let sent = wallet.send_raw(&raw).await;
            // Recorded bytes keep their nonce whatever the send answered: a resume re-sends them.
            wallet.advance_nonce(&mut lock, allocation, &tx_hash).await;
            wallet.release_nonce(lock).await;
            if let Err(e) = sent {
                log_an_unfunded_send(&tx_hash, &e);
                tracing::warn!(tx_hash = %tx_hash, error = %e, "recorded transaction's broadcast failed; a resume re-sends it");
                return Err(ApiError::RelayerTimeout(format!(
                    "transaction {tx_hash} is recorded but its broadcast failed ({e}); retry with the \
                     same key to re-send it"
                )));
            }
            Ok(())
        })
        .await?;
        tracing::info!(tx_hash = %tx_hash, relayer = %self.relayer_address, "broadcast recorded contract call via JSON-RPC");
        Ok(tx_hash)
    }

    /// Re-sends a recorded transaction's exact bytes unless a receipt for
    /// `tx_hash` already exists. A send error is logged, not returned: the
    /// node answering "already known" or "nonce too low" is expected, and the
    /// receipt alone decides the outcome.
    ///
    /// A transaction whose nonce another transaction took can never mine. It
    /// looks [`Rebroadcast::Dead`] only when that is final: the relayer's
    /// `finalized` transaction count has passed the recorded nonce and,
    /// read after it, neither the receipt nor the transaction is found, so no
    /// reorg can mine it. The caller releases the leg only when a second look
    /// minutes later agrees. When only the
    /// `latest` count has passed, the answer is a retryable `RelayerTimeout`
    /// until finality decides.
    ///
    /// The re-send itself holds the nonce lock like a new send
    /// ([`Self::with_nonce_lock`]); callers must not hold this signer's
    /// send lock.
    pub async fn rebroadcast(&self, tx_hash: &str, raw_hex: &str) -> Result<Rebroadcast, ApiError> {
        let (outcome, _) = self.fetch_receipt_once(tx_hash).await?;
        if outcome != ReceiptOutcome::Pending {
            return Ok(Rebroadcast::Settled);
        }
        let raw = decode_hex(raw_hex.trim()).ok_or_else(|| {
            ApiError::Internal(format!("recorded transaction {tx_hash} is not hex"))
        })?;
        let own = format!("{:#x}", alloy_primitives::keccak256(&raw));
        if !own.eq_ignore_ascii_case(tx_hash.trim()) {
            return Err(ApiError::Internal(format!(
                "recorded transaction bytes hash to {own}, not {tx_hash}; not re-sending"
            )));
        }
        if let Some(nonce) = signed_nonce(&raw)
            && self.mined_count("latest").await? > nonce
        {
            // The count is read before the receipt, so a missing receipt
            // means another transaction holds the nonce.
            let finalized = self.mined_count("finalized").await.ok();
            let (outcome, _) = self.fetch_receipt_once(tx_hash).await?;
            if outcome != ReceiptOutcome::Pending {
                return Ok(Rebroadcast::Settled);
            }
            if finalized.is_some_and(|count| count > nonce) {
                // A second, independent lookup: a node that knows the
                // transaction (mined or not) contradicts the missing receipt.
                if self.transaction_unknown(tx_hash).await {
                    tracing::warn!(
                        tx_hash = %tx_hash,
                        nonce,
                        relayer = %self.relayer_address,
                        "recorded transaction looks dead: a finalized transaction holds its nonce"
                    );
                    return Ok(Rebroadcast::Dead);
                }
                return Ok(Rebroadcast::Known);
            }
            tracing::warn!(tx_hash = %tx_hash, nonce, "another transaction holds the recorded nonce; waiting for finality");
            return Err(ApiError::RelayerTimeout(format!(
                "recorded transaction {tx_hash}'s nonce {nonce} is held by another transaction \
                 that is not yet final; retry to settle"
            )));
        }
        let _guard = self.send_lock.lock().await;
        let mut lock = self.lock_nonce().await?;
        let sent = self
            .resend_locked(tx_hash, raw_hex, signed_nonce(&raw), &mut lock)
            .await;
        self.wallet().release_nonce(lock).await;
        sent
    }

    /// The re-send itself, under `send_lock` and the nonce lock, so no send
    /// of this wallet (in any process) signs a new transaction at the
    /// recorded nonce while the recorded one goes out. Under the lock it
    /// looks again: a receipt settles it, and a `pending` count past the
    /// nonce with the recorded transaction unknown means another
    /// transaction already holds the nonce, so the recorded bytes are not
    /// sent beside it; finality then decides ([`Rebroadcast::Dead`]).
    async fn resend_locked(
        &self,
        tx_hash: &str,
        raw_hex: &str,
        nonce: Option<u64>,
        lock: &mut Option<Transaction<'static, Postgres>>,
    ) -> Result<Rebroadcast, ApiError> {
        let (outcome, _) = self.fetch_receipt_once(tx_hash).await?;
        if outcome != ReceiptOutcome::Pending {
            return Ok(Rebroadcast::Settled);
        }
        if let Some(nonce) = nonce
            && self.mined_count("pending").await? > nonce
            && self.transaction_unknown(tx_hash).await
        {
            tracing::warn!(tx_hash = %tx_hash, nonce, "another pending transaction holds the recorded nonce; not re-sending");
            return Err(ApiError::RelayerTimeout(format!(
                "recorded transaction {tx_hash}'s nonce {nonce} is held by another pending \
                 transaction; retry to settle"
            )));
        }
        if !self.still_holds(lock).await {
            return Err(ApiError::RelayerTimeout(format!(
                "recorded transaction {tx_hash} was not re-sent ({NONCE_LOCK_LOST}); retry to \
                 re-send it"
            )));
        }
        match self.send_raw(raw_hex.trim()).await {
            Ok(_) => tracing::info!(tx_hash = %tx_hash, "re-sent recorded transaction"),
            Err(e) => {
                log_an_unfunded_send(tx_hash, &e);
                tracing::warn!(tx_hash = %tx_hash, error = %e, "re-send of recorded transaction refused; its receipt decides")
            }
        }
        Ok(Rebroadcast::Sent)
    }

    /// Whether `eth_getTransactionByHash` answers an explicit `"result":
    /// null` for `tx_hash`; an error or a reply without a result proves
    /// nothing and reads as known.
    async fn transaction_unknown(&self, tx_hash: &str) -> bool {
        matches!(
            self.chain
                .rpc()
                .call_result("eth_getTransactionByHash", json!([tx_hash]))
                .await,
            Ok(Some(serde_json::Value::Null))
        )
    }

    /// The relayer's transaction count at `block` (`latest`, `finalized`):
    /// every nonce below it is used by a transaction mined at that block.
    async fn mined_count(&self, block: &str) -> Result<u64, ApiError> {
        self.chain
            .rpc()
            .call_hex(
                "eth_getTransactionCount",
                json!([format!("{:#x}", self.relayer_address), block]),
            )
            .await
            .and_then(|hex| parse_quantity_u64(&hex))
            .map_err(|e| ApiError::RelayerFailed(format!("eth_getTransactionCount failed: {e}")))
    }

    /// Takes this wallet's nonce lock on this chain: a transaction of its own
    /// on one pool connection that holds `pg_advisory_xact_lock` until
    /// [`Wallet::release_nonce`] (or, if the future is dropped, until the
    /// connection rolls it back). The wait is bounded by the pool's acquire
    /// and statement timeouts; failing to take the lock sends nothing.
    /// `None` when no pool was given. Callers hold `send_lock`.
    async fn lock_nonce(&self) -> Result<Option<Transaction<'static, Postgres>>, ApiError> {
        let Some(pool) = &self.nonce_lock else {
            return Ok(None);
        };
        let unavailable = |e: sqlx::Error| {
            ApiError::RelayerFailed(format!("relayer nonce lock unavailable: {e}"))
        };
        let mut tx = pool.begin().await.map_err(unavailable)?;
        // The pool closes a session idle in a transaction after 30 s, which
        // would drop the lock while a slow node still answers the RPCs of the
        // critical section (each bounded by the RPC timeout) and `record`.
        sqlx::query(NONCE_LOCK_IDLE_TIMEOUT)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(nonce_lock_key(self.chain_id, self.relayer_address))
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        Ok(Some(tx))
    }

    /// Whether the nonce lock's session is still alive right before a send.
    /// A session the server closed has released the lock, and another
    /// process may already have signed this nonce.
    async fn still_holds(&self, lock: &mut Option<Transaction<'static, Postgres>>) -> bool {
        let Some(tx) = lock.as_mut() else {
            return true;
        };
        match sqlx::query("SELECT 1").execute(&mut **tx).await {
            Ok(_) => true,
            Err(e) => {
                tracing::error!(relayer = %self.relayer_address, chain_id = self.chain_id, error = %e, "{NONCE_LOCK_LOST}");
                false
            }
        }
    }

    /// Estimates, picks the nonce ([`Self::choose_nonce`]), reads the fees and
    /// signs. Callers hold `send_lock` and the nonce lock `lock`, when
    /// configured, and pass the returned [`Allocation`] to
    /// [`Wallet::advance_nonce`] once the transaction was handed to the node.
    async fn sign_call(
        &self,
        to: Address,
        data: Bytes,
        lock: &mut Option<Transaction<'static, Postgres>>,
    ) -> Result<(SignedTx, Allocation), ApiError> {
        let estimate = self
            .chain
            .estimate_gas(Some(self.relayer_address), to, &data)
            .await
            .map_err(|e| match e {
                ChainError::Revert(msg) => {
                    ApiError::RelayReverted(format!("gas estimation reverted: {msg}"))
                }
                other => ApiError::RelayerFailed(format!("eth_estimateGas failed: {other}")),
            })?;
        if !within_gas_cap(estimate, self.max_gas_limit) {
            return Err(ApiError::InvalidTransaction(format!(
                "estimated gas {estimate} exceeds the relayer cap {} (raise MAX_GAS_LIMIT if intentional)",
                self.max_gas_limit
            )));
        }

        let rpc = self.chain.rpc();
        let nonce_hex = rpc
            .call_hex(
                "eth_getTransactionCount",
                json!([format!("{:#x}", self.relayer_address), "pending"]),
            )
            .await
            .map_err(|e| ApiError::RelayerFailed(format!("eth_getTransactionCount failed: {e}")))?;
        let pending =
            parse_quantity_u64(&nonce_hex).map_err(|e| ApiError::RelayerFailed(e.to_string()))?;
        let allocation = self.choose_nonce(lock, pending).await?;
        let fees = self
            .fees()
            .await
            .map_err(|e| ApiError::RelayerFailed(format!("fee lookup failed: {e}")))?;
        if let Err(fee) = within_fee_cap(&fees, self.max_fee_per_gas) {
            // Retryable like the relay's gas-price ceiling (`check_gas_price`): 503 HIGH_CONGESTION.
            return Err(ApiError::HighCongestion(format!(
                "the fee per gas {fee} wei exceeds RELAYER_MAX_FEE_PER_GAS_WEI {}: not sent",
                self.max_fee_per_gas.unwrap_or_default()
            )));
        }

        let raw = self.sign(allocation.nonce, estimate, fees, to, data)?;
        let signed = SignedTx {
            hash: format!("{:#x}", alloy_primitives::keccak256(&raw)),
            raw: format!("0x{}", hex::encode(&raw)),
        };
        Ok((signed, allocation))
    }

    /// The nonce to sign, given the node's `pending` count, from this wallet's
    /// `shop.relayer_nonces` row, read and updated in the nonce lock's
    /// transaction `lock`:
    ///
    /// - no lock (a signer without a pool) or no row yet: `pending`;
    /// - `pending` above the stored `last_nonce`: `pending`;
    /// - otherwise, while the `pending` count rose, or a send was signed at
    ///   it, within [`NONCE_GAP_SECS`] of the database clock, the node is taken as
    ///   lagging behind a send it has not seen yet: `last_nonce + 1`;
    /// - otherwise, when `pending` is `last_nonce` itself and the node finds
    ///   the stored transaction (`last_tx_hash`, [`Lookup::Found`]): it holds
    ///   that nonce (slow to mine, or the count read went to another backend),
    ///   so `last_nonce + 1`;
    /// - otherwise `pending`: no count rose for the whole window, so the
    ///   stored nonce is taken as a send that reached no node, and its gap is
    ///   filled instead of stalling the wallet behind it.
    ///
    /// The lookup can only veto a fill, never hasten one: a lagging backend
    /// answers an explicit null for a transaction it has not seen, just as for
    /// a lost one. A lookup that finds the stored transaction while `pending`
    /// is below `last_nonce` does not veto either: that transaction waits
    /// behind the gap, and refusing would stall the wallet.
    ///
    /// A failed statement (the lock's session ended) sends nothing.
    async fn choose_nonce(
        &self,
        lock: &mut Option<Transaction<'static, Postgres>>,
        pending: u64,
    ) -> Result<Allocation, ApiError> {
        let at_pending = Allocation {
            nonce: pending,
            pending,
        };
        let Some(tx) = lock.as_mut() else {
            return Ok(at_pending);
        };
        let (chain_id, address, seen) =
            nonce_row_key(self.chain_id, self.relayer_address, pending)?;
        let row: Option<(i64, String, bool)> = sqlx::query_as(
            "WITH rose AS ( \
               UPDATE shop.relayer_nonces \
                  SET max_pending = $3, pending_rose_at = timezone('UTC', clock_timestamp()), \
                      updated_at = timezone('UTC', clock_timestamp()) \
                WHERE chain_id = $1 AND address = $2 AND max_pending < $3 \
               RETURNING last_nonce, last_tx_hash) \
             SELECT last_nonce, last_tx_hash, true FROM rose \
             UNION ALL \
             SELECT last_nonce, last_tx_hash, \
                    pending_rose_at > timezone('UTC', clock_timestamp()) - make_interval(secs => $4) \
               FROM shop.relayer_nonces \
              WHERE chain_id = $1 AND address = $2 AND NOT EXISTS (SELECT 1 FROM rose)",
        )
        .bind(chain_id)
        .bind(&address)
        .bind(seen)
        .bind(f64::from(NONCE_GAP_SECS))
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| {
            ApiError::RelayerFailed(format!(
                "the stored relayer nonce could not be read ({e}); nothing was sent"
            ))
        })?;
        let Some((last, last_hash, rose_recently)) = row else {
            return Ok(at_pending);
        };
        let last = u64::try_from(last).unwrap_or_default();
        if pending > last {
            return Ok(at_pending);
        }
        let past_last = Allocation {
            nonce: last.saturating_add(1),
            pending,
        };
        if rose_recently {
            return Ok(past_last);
        }
        if pending == last && self.look_up(&last_hash).await == Lookup::Found {
            tracing::info!(
                relayer = %self.relayer_address,
                chain_id = self.chain_id,
                last_nonce = last,
                tx_hash = %last_hash,
                "the node holds the stored relayer nonce's transaction; signing past it"
            );
            return Ok(past_last);
        }
        tracing::warn!(
            relayer = %self.relayer_address,
            chain_id = self.chain_id,
            pending,
            last_nonce = last,
            window_secs = NONCE_GAP_SECS,
            "the pending count has not reached the stored relayer nonce within the window; \
             signing at the pending count to fill the gap a lost send left"
        );
        Ok(at_pending)
    }

    /// `eth_sendRawTransaction`; the answer is our own hash or an error.
    async fn send_raw(&self, raw_hex: &str) -> Result<String, RpcError> {
        self.wallet().send_raw(raw_hex).await
    }

    /// Whether the node knows `tx_hash` ([`Wallet::look_up`]).
    async fn look_up(&self, tx_hash: &str) -> Lookup {
        self.wallet().look_up(tx_hash).await
    }

    fn sign(
        &self,
        nonce: u64,
        gas_limit: u64,
        fees: Fees,
        to: Address,
        data: Bytes,
    ) -> Result<Vec<u8>, ApiError> {
        let sign_err =
            |e: alloy_signer::Error| ApiError::RelayerFailed(format!("signing failed: {e}"));
        Ok(match fees {
            Fees::Eip1559 {
                max_fee_per_gas,
                max_priority_fee_per_gas,
            } => {
                let tx = TxEip1559 {
                    chain_id: self.chain_id,
                    nonce,
                    gas_limit,
                    max_fee_per_gas,
                    max_priority_fee_per_gas,
                    to: TxKind::Call(to),
                    value: U256::ZERO,
                    access_list: Default::default(),
                    input: data,
                };
                let sig = self
                    .signer
                    .sign_hash_sync(&tx.signature_hash())
                    .map_err(sign_err)?;
                tx.into_signed(sig).encoded_2718()
            }
            Fees::Legacy { gas_price } => {
                let tx = TxLegacy {
                    chain_id: Some(self.chain_id),
                    nonce,
                    gas_price,
                    gas_limit,
                    to: TxKind::Call(to),
                    value: U256::ZERO,
                    input: data,
                };
                let sig = self
                    .signer
                    .sign_hash_sync(&tx.signature_hash())
                    .map_err(sign_err)?;
                tx.into_signed(sig).encoded_2718()
            }
        })
    }

    /// alloy's default filler: `max_fee = 2 * base + tip`; a chain without a
    /// base fee gets a legacy transaction at `eth_gasPrice`.
    async fn fees(&self) -> Result<Fees, RpcError> {
        let rpc = self.chain.rpc();
        let block = rpc
            .call("eth_getBlockByNumber", json!(["latest", false]))
            .await?;
        let base = match serde_json::from_value::<Option<WireBlockFees>>(block) {
            Ok(Some(WireBlockFees {
                base_fee_per_gas: Some(hex_fee),
            })) => Some(parse_quantity_u128(&hex_fee)?),
            Ok(_) => None,
            Err(e) => return Err(RpcError::Transport(format!("malformed latest block: {e}"))),
        };
        let Some(base) = base else {
            let gas_price = parse_quantity_u128(&rpc.call_hex("eth_gasPrice", json!([])).await?)?;
            return Ok(Fees::Legacy { gas_price });
        };
        let tip = match rpc.call_hex("eth_maxPriorityFeePerGas", json!([])).await {
            Ok(hex_tip) => parse_quantity_u128(&hex_tip)?,
            Err(_) => parse_quantity_u128(&rpc.call_hex("eth_gasPrice", json!([])).await?)?
                .saturating_sub(base),
        };
        Ok(Fees::Eip1559 {
            max_fee_per_gas: base.saturating_mul(2).saturating_add(tip),
            max_priority_fee_per_gas: tip,
        })
    }
}

/// A signer's chain and wallet, owned, so the part of a send that starts at
/// `eth_sendRawTransaction` runs in a task of its own ([`finish_in_task`]).
#[derive(Clone)]
struct Wallet {
    chain: Arc<ChainComponent>,
    chain_id: u64,
    relayer_address: Address,
}

impl Wallet {
    async fn receipt(
        &self,
        hash: TxHash,
    ) -> Result<Option<(ReceiptOutcome, Vec<ReceiptLog>, Option<u64>)>, RpcError> {
        // Only an explicit `"result": null` means "no receipt": a reply
        // without a result is an error, never evidence that nothing mined.
        let value = self
            .chain
            .rpc()
            .call_result("eth_getTransactionReceipt", json!([format!("{hash:#x}")]))
            .await?
            .ok_or_else(|| {
                RpcError::Transport("eth_getTransactionReceipt returned no result".into())
            })?;
        if value.is_null() {
            return Ok(None);
        }
        let receipt: WireReceipt = serde_json::from_value(value)
            .map_err(|e| RpcError::Transport(format!("malformed receipt: {e}")))?;
        let status = match receipt.status.as_deref() {
            Some(s) => Some(parse_quantity_u64(s)? == 1),
            None => None,
        };
        let logs = receipt
            .logs
            .into_iter()
            .map(|l| ReceiptLog {
                address: l.address,
                topics: l.topics,
                data: l.data,
            })
            .collect();
        let block_number = match receipt.block_number.as_deref() {
            Some(n) => Some(parse_quantity_u64(n)?),
            None => None,
        };
        Ok(Some((classify_receipt(status), logs, block_number)))
    }

    /// `eth_sendRawTransaction`; the answer is our own hash or an error.
    async fn send_raw(&self, raw_hex: &str) -> Result<String, RpcError> {
        let hash = self
            .chain
            .rpc()
            .call_hex("eth_sendRawTransaction", json!([raw_hex]))
            .await?;
        let tx_hash = parse_tx_hash(&hash)
            .map_err(|_| RpcError::Transport(format!("node answered a non-hash {hash:?}")))?;
        Ok(format!("{tx_hash:#x}"))
    }

    /// Sends a just-signed, unrecorded transaction; a failure is read by [`send_failure`]. When
    /// the node refused it in a way that could still be about a copy of it the node took first,
    /// the hash is looked up before the refusal is believed.
    async fn send_signed(&self, signed: &SignedTx) -> Result<String, ApiError> {
        let e = match self.send_raw(&signed.raw).await {
            Ok(hash) => return Ok(hash),
            Err(e) => e,
        };
        let lookup = match read_send_error(&e) {
            SendAnswer::Refused => Some(self.look_up(&signed.hash).await),
            SendAnswer::Held | SendAnswer::Unclear => None,
        };
        send_failure(&signed.hash, e, lookup)
    }

    /// Whether the node knows `tx_hash`, pending or mined. [`Lookup::Absent`] needs an explicit
    /// `"result": null` from both `eth_getTransactionByHash` and `eth_getTransactionReceipt`; an
    /// error or a reply without a result is [`Lookup::Unclear`].
    async fn look_up(&self, tx_hash: &str) -> Lookup {
        match self
            .chain
            .rpc()
            .call_result("eth_getTransactionByHash", json!([tx_hash]))
            .await
        {
            Ok(Some(serde_json::Value::Null)) => {}
            Ok(Some(_)) => return Lookup::Found,
            Ok(None) | Err(_) => return Lookup::Unclear,
        }
        let Ok(hash) = parse_tx_hash(tx_hash) else {
            return Lookup::Unclear;
        };
        match self.receipt(hash).await {
            Ok(None) => Lookup::Absent,
            Ok(Some(_)) => Lookup::Found,
            Err(_) => Lookup::Unclear,
        }
    }

    /// Stores `allocation`, signed as `tx_hash`, as sent, in the nonce lock's
    /// transaction: called once `eth_sendRawTransaction` was attempted, unless
    /// the node definitely did not take the transaction. `last_nonce` never
    /// goes back, and `last_tx_hash` is the transaction at `last_nonce` (a gap
    /// fill below it keeps the hash). A send signed at the `pending` count (a
    /// gap fill included) restarts the window, so the window always runs from
    /// the last such send: a lagging count read right after it cannot be taken
    /// as a gap, and a wallet fills at most one gap per window. A send at
    /// `last_nonce + 1` leaves the window running, so a gap behind a busy
    /// wallet is still filled. A failure changes no answer: the transaction is
    /// already out, and the row stays as it was.
    async fn advance_nonce(
        &self,
        lock: &mut Option<Transaction<'static, Postgres>>,
        allocation: Allocation,
        tx_hash: &str,
    ) {
        let Some(tx) = lock.as_mut() else {
            return;
        };
        let (Ok((chain_id, address, pending)), Ok(nonce)) = (
            nonce_row_key(self.chain_id, self.relayer_address, allocation.pending),
            i64::try_from(allocation.nonce),
        ) else {
            return;
        };
        let stored = sqlx::query(
            "INSERT INTO shop.relayer_nonces AS n \
               (chain_id, address, last_nonce, last_tx_hash, max_pending, pending_rose_at, \
                updated_at) \
             VALUES ($1, $2, $3, $6, $4, timezone('UTC', clock_timestamp()), \
                     timezone('UTC', clock_timestamp())) \
             ON CONFLICT (chain_id, address) DO UPDATE SET \
               last_nonce = GREATEST(n.last_nonce, EXCLUDED.last_nonce), \
               last_tx_hash = CASE WHEN EXCLUDED.last_nonce >= n.last_nonce \
                                   THEN EXCLUDED.last_tx_hash ELSE n.last_tx_hash END, \
               max_pending = GREATEST(n.max_pending, EXCLUDED.max_pending), \
               pending_rose_at = CASE WHEN $5 THEN EXCLUDED.pending_rose_at \
                                      ELSE n.pending_rose_at END, \
               updated_at = EXCLUDED.updated_at",
        )
        .bind(chain_id)
        .bind(&address)
        .bind(nonce)
        .bind(pending)
        .bind(allocation.nonce == allocation.pending)
        .bind(tx_hash.to_ascii_lowercase())
        .execute(&mut **tx)
        .await;
        if let Err(e) = stored {
            tracing::warn!(relayer = %self.relayer_address, chain_id = self.chain_id, nonce = allocation.nonce, error = %e, "the relayer nonce sent could not be stored; the next send reads the pending count alone");
        }
    }

    /// Ends the nonce lock's transaction. A failure here comes after the send
    /// and changes no answer: the server releases the lock with the session.
    async fn release_nonce(&self, lock: Option<Transaction<'static, Postgres>>) {
        if let Some(tx) = lock
            && let Err(e) = tx.commit().await
        {
            tracing::warn!(relayer = %self.relayer_address, chain_id = self.chain_id, error = %e, "relayer nonce lock release failed; the server drops it with the session");
        }
    }
}

/// Runs the part of a send that starts at `eth_sendRawTransaction` (the send,
/// storing its nonce and committing the nonce lock) in a task of its own and
/// waits for it. A caller dropped mid-send (a client that went away) then
/// cannot roll back the stored nonce of a transaction that is already out.
/// The task owns the send lock's guard, the nonce lock's transaction and the
/// signed bytes. Signing and a recorded send's `record` step stay in the
/// caller: they borrow the caller's state, and dropping them sends nothing. A
/// task that did not finish (a panic) may have sent: `RelayerTimeout`.
async fn finish_in_task<T, F>(tx_hash: &str, send: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, ApiError>> + Send + 'static,
{
    tokio::spawn(send).await.unwrap_or_else(|e| {
        Err(ApiError::RelayerTimeout(format!(
            "transaction {tx_hash} may have been broadcast: its send did not finish ({e})"
        )))
    })
}

/// A wallet's `shop.relayer_nonces` key (the address lowercased) and
/// `pending`, as the database stores them.
fn nonce_row_key(
    chain_id: u64,
    relayer: Address,
    pending: u64,
) -> Result<(i64, String, i64), ApiError> {
    let out_of_range = || ApiError::RelayerFailed("relayer nonce out of range".into());
    Ok((
        i64::try_from(chain_id).map_err(|_| out_of_range())?,
        format!("{relayer:#x}"),
        i64::try_from(pending).map_err(|_| out_of_range())?,
    ))
}

/// The nonce lock's own idle-in-transaction bound, above the worst critical
/// section (about eight RPCs, two of them the stored transaction's lookup, at
/// the 10 s RPC timeout, plus `record` under the 60 s statement timeout); a
/// hung process still frees the wallet within it.
const NONCE_LOCK_IDLE_TIMEOUT: &str = "SET LOCAL idle_in_transaction_session_timeout = '5min'";

const NONCE_LOCK_LOST: &str = "the relayer nonce lock's session ended before the send";

/// How long after the `pending` count last rose a count at or below the
/// stored last nonce is taken as a lagging node ([`DirectSigner::choose_nonce`]).
/// Past it the count is believed and the gap a lost send left is filled.
pub(super) const NONCE_GAP_SECS: u32 = 120;

/// The nonce a send signed and the `pending` count it was chosen from.
#[derive(Debug, Clone, Copy)]
struct Allocation {
    nonce: u64,
    pending: u64,
}

/// The advisory lock key text of a wallet's nonces on a chain, hashed by
/// `hashtextextended(_, 0)`; the prefix keeps it apart from other locks.
pub(super) fn nonce_lock_key(chain_id: u64, relayer: Address) -> String {
    format!("relayer-nonce:{chain_id}:{relayer:#x}")
}

/// What the node's error to `eth_sendRawTransaction` says about the transaction it was asked to
/// take ([`read_send_error`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendAnswer {
    /// The node holds this exact transaction already ("already known", [`holds_it`]).
    Held,
    /// The node refused it. That holds only for the copy the node judged: a gateway that retried
    /// the send may have delivered a first copy that was taken, so the hash is looked up before
    /// the refusal is believed.
    Refused,
    /// Nothing is known: no answer from the node, or an answer that does not say.
    Unclear,
}

/// What a lookup of a transaction's hash found (`DirectSigner::look_up`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lookup {
    /// The node knows the transaction, pending or mined.
    Found,
    /// The node answered that it knows neither the transaction nor a receipt for it.
    Absent,
    /// The lookup failed or its answer was not explicit.
    Unclear,
}

/// The refusals that, for the copy the node judged, mean the node did not take it. Each is a check
/// the node makes only after finding that it does not already hold the transaction (it answers
/// "already known" first), and each is about the transaction's own bytes or the relayer wallet,
/// never about another transaction, so an earlier copy of this same transaction cannot cause it:
///
/// - "insufficient funds": the relayer wallet cannot pay for the gas;
/// - "intrinsic gas too low", "exceeds block gas limit": the gas limit is outside what a block
///   can carry;
/// - "invalid sender": the signature does not recover to a sender.
///
/// "nonce too low", "transaction underpriced" and "replacement transaction underpriced" are not
/// here: our own first copy can cause each of them (a gateway retry reaching a node after the first
/// copy mined, or a node with a higher price floor while another node holds the first copy), and a
/// lookup through a load-balanced endpoint can miss that copy. They stay [`SendAnswer::Unclear`].
///
/// Only the wording of the geth family (geth, Bor) is matched, lowercased. Other clients' wording
/// for a refusal stays [`SendAnswer::Unclear`], which keeps the slot. Any other message, a revert
/// (a node that simulates the send), and a rate limit or an internal error stay
/// [`SendAnswer::Unclear`] too.
const REFUSALS: [&str; 4] = [
    "insufficient funds",
    "intrinsic gas too low",
    "exceeds block gas limit",
    "invalid sender",
];

/// The answers that mean the node already holds this exact transaction, lowercased: geth and Bor
/// ("already known", and "known transaction: <hash>" from older versions), Nethermind
/// ("AlreadyKnown") and Erigon ("existing tx with same hash").
fn holds_it(message: &str) -> bool {
    message.contains("already known")
        || message.starts_with("known transaction")
        || message.contains("alreadyknown")
        || message.contains("existing tx with same hash")
}

/// Reads the node's error to a send. Only an error object the node answered can say anything: a
/// transport failure (a timeout, a cut connection, a gateway status, an unreadable body) can
/// follow the node taking the transaction.
fn read_send_error(e: &RpcError) -> SendAnswer {
    let RpcError::Response { message, .. } = e else {
        return SendAnswer::Unclear;
    };
    if e.is_execution_revert() {
        return SendAnswer::Unclear;
    }
    let message = message.to_ascii_lowercase();
    if holds_it(&message) {
        SendAnswer::Held
    } else if REFUSALS.iter().any(|refusal| message.contains(refusal)) {
        SendAnswer::Refused
    } else {
        SendAnswer::Unclear
    }
}

/// What a failed `eth_sendRawTransaction` of a just-signed transaction (`hash`) answers the
/// caller, given the hash `lookup` made after a [`SendAnswer::Refused`]:
///
/// - the node holds the transaction ("already known"), or refused it but the lookup finds it:
///   `Ok(hash)`, as a send it took;
/// - the node refused it and the lookup finds neither it nor a receipt: `RelayerFailed`, which
///   the relay answers with `"not_sent": true` and which releases the buyer's quota slot;
/// - anything else: `RelayerTimeout` (504), which keeps the slot, so a client follows the
///   transaction instead of signing again.
///
/// A not-sent answer is final for the buyer: the client signs a new meta-transaction (at the next
/// meta-transaction nonce) or pays from its own wallet, so a wrong one can buy twice. That is why
/// only the [`REFUSALS`] an earlier copy of this transaction cannot cause are believed, and only
/// after the lookup answers an explicit `null` for both the transaction and its receipt.
fn send_failure(hash: &str, e: RpcError, lookup: Option<Lookup>) -> Result<String, ApiError> {
    log_an_unfunded_send(hash, &e);
    match (read_send_error(&e), lookup) {
        (SendAnswer::Held, _) | (SendAnswer::Refused, Some(Lookup::Found)) => {
            tracing::info!(tx_hash = %hash, error = %e, "the node already holds the transaction");
            Ok(hash.to_string())
        }
        (SendAnswer::Refused, Some(Lookup::Absent)) => {
            tracing::warn!(tx_hash = %hash, error = %e, "the node refused the transaction; it was not sent");
            Err(ApiError::RelayerFailed(format!(
                "the node refused transaction {hash} and does not hold it ({e}); it was not sent"
            )))
        }
        _ => Err(ApiError::RelayerTimeout(format!(
            "transaction {hash} may have been broadcast: eth_sendRawTransaction failed ({e})"
        ))),
    }
}

/// Logs a send the relayer wallet could not fund (`cannot_pay_for_gas`) on its own, apart from a
/// slow or unreachable node. Every path that sends a signed transaction calls it: a relayed call
/// (`send_failure`), a recorded contract call, and the re-send of a recorded one. It changes no
/// answer.
fn log_an_unfunded_send(hash: &str, e: &RpcError) {
    if cannot_pay_for_gas(e) {
        tracing::error!(
            tx_hash = %hash,
            error = %e,
            "economy: the relayer wallet could not fund this transaction's gas; check its balance"
        );
    }
}

/// Whether the node refused the send because the relayer's wallet held too little to pay for this
/// transaction's gas. It lets the send be logged on its own (`log_an_unfunded_send`), so a wallet
/// running dry is seen; what a relayed call answers is `send_failure`'s. Matched on the error message nodes answer for it ("insufficient funds for gas * price
/// + value").
fn cannot_pay_for_gas(e: &RpcError) -> bool {
    matches!(e, RpcError::Response { message, .. } if message.to_ascii_lowercase().contains("insufficient funds"))
}

/// The nonce a signed EIP-2718 transaction carries.
fn signed_nonce(raw: &[u8]) -> Option<u64> {
    use alloy_consensus::Transaction;
    use alloy_eips::eip2718::Decodable2718;
    alloy_consensus::TxEnvelope::decode_2718(&mut &raw[..])
        .ok()
        .map(|tx| tx.nonce())
}

fn parse_tx_hash(tx_hash_hex: &str) -> Result<TxHash, ApiError> {
    let bytes = decode_hex(tx_hash_hex.trim())
        .filter(|b| b.len() == 32)
        .ok_or_else(|| {
            ApiError::Internal(format!("invalid tx hash {tx_hash_hex:?} for receipt poll"))
        })?;
    Ok(TxHash::from_slice(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failed send is indeterminate unless the node itself says otherwise. No answer, a revert,
    /// a refusal our own earlier copy can cause ("nonce too low", "underpriced"), or an error that
    /// names no refusal keeps the slot and answers 504, whatever the lookup; so does a refusal
    /// whose hash lookup was not explicit. "Already known" (in each client's wording), or a
    /// refusal whose lookup finds the transaction, is a send the node took. Only a refusal about
    /// the transaction's own bytes or the wallet, whose lookup finds nothing, releases the slot.
    #[test]
    fn a_failed_send_is_indeterminate_unless_the_node_refused_it_and_holds_nothing() {
        use crate::evm::transaction::{ReservationDisposition, reservation_disposition};
        let answered = |code: i64, message: &str| RpcError::Response {
            code,
            message: message.into(),
        };
        let hash = "0x01";
        let kept = |failure: RpcError, lookup: Option<Lookup>| {
            let what = format!("{failure} / {lookup:?}");
            let error = send_failure(hash, failure, lookup).unwrap_err();
            assert!(
                matches!(error, ApiError::RelayerTimeout(_)),
                "{what}: {error}"
            );
            assert_eq!(
                error.status(),
                axum::http::StatusCode::GATEWAY_TIMEOUT,
                "{what}"
            );
            assert_eq!(
                reservation_disposition(&error),
                ReservationDisposition::Keep,
                "{what}"
            );
        };
        let refusals = [
            answered(-32000, "insufficient funds for gas * price + value"),
            answered(-32000, "intrinsic gas too low"),
            answered(-32000, "exceeds block gas limit"),
            answered(-32000, "invalid sender"),
        ];

        for unclear in [
            RpcError::Transport("operation timed out".into()),
            RpcError::Transport("rpc responded with status 502".into()),
            answered(3, "execution reverted"),
            answered(-32000, "execution reverted: nonce too low"),
            answered(-32000, "upstream request timeout"),
            answered(-32005, "rate limit exceeded"),
            answered(-32603, "internal error"),
            answered(-32000, "unknown transaction"),
            answered(-32000, "nonce too low: next nonce 6, tx nonce 5"),
            answered(-32000, "replacement transaction underpriced"),
            answered(-32000, "transaction underpriced"),
            answered(-32010, "OldNonce"),
        ] {
            assert_eq!(read_send_error(&unclear), SendAnswer::Unclear, "{unclear}");
            for lookup in [None, Some(Lookup::Absent), Some(Lookup::Unclear)] {
                kept(
                    RpcError::Response {
                        code: 0,
                        message: unclear.message().into(),
                    },
                    lookup,
                );
            }
            kept(unclear, None);
        }

        for held in [
            answered(-32000, "already known"),
            answered(-32000, "ALREADY KNOWN"),
            answered(-32000, "known transaction: 0xabc"),
            answered(-32010, "AlreadyKnown"),
            answered(-32000, "existing tx with same hash"),
        ] {
            assert_eq!(read_send_error(&held), SendAnswer::Held, "{held}");
            assert_eq!(send_failure(hash, held, None).unwrap(), hash);
        }

        for refused in refusals {
            let what = refused.to_string();
            assert_eq!(read_send_error(&refused), SendAnswer::Refused, "{what}");
            let copy = || RpcError::Response {
                code: -32000,
                message: refused.message().into(),
            };
            assert_eq!(
                send_failure(hash, copy(), Some(Lookup::Found)).unwrap(),
                hash,
                "{what}: a first copy the node took"
            );
            kept(copy(), Some(Lookup::Unclear));
            kept(copy(), None);
            let error = send_failure(hash, copy(), Some(Lookup::Absent)).unwrap_err();
            assert!(
                matches!(error, ApiError::RelayerFailed(_)),
                "{what}: {error}"
            );
            assert_eq!(
                reservation_disposition(&error),
                ReservationDisposition::Release,
                "{what}"
            );
        }
    }

    /// How the fake node answers one lookup method.
    #[derive(Clone, Copy)]
    enum Reply {
        Null,
        Present,
        Error,
    }

    /// A signer whose node answers `eth_getTransactionByHash` with `tx` and
    /// `eth_getTransactionReceipt` with `receipt`.
    async fn signer_over(tx: Reply, receipt: Reply) -> DirectSigner {
        async fn handle(
            axum::extract::State((tx, receipt)): axum::extract::State<(Reply, Reply)>,
            axum::Json(req): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            let reply = match req["method"].as_str().unwrap_or("") {
                "eth_getTransactionByHash" => tx,
                "eth_getTransactionReceipt" => receipt,
                _ => Reply::Error,
            };
            let id = req["id"].clone();
            axum::Json(match reply {
                Reply::Null => json!({ "jsonrpc": "2.0", "id": id, "result": null }),
                Reply::Present => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "hash": req["params"][0], "status": "0x1", "blockNumber": "0x10", "logs": [] }
                }),
                Reply::Error => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32000, "message": "header not found" }
                }),
            })
        }
        let app = axum::Router::new()
            .route("/", axum::routing::post(handle))
            .with_state((tx, receipt));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let chain = Arc::new(ChainComponent::new(
            crate::http::Outbound::for_tests(),
            &url,
            Duration::from_secs(5),
        ));
        let key = PrivateKeySigner::random();
        DirectSigner::new(
            chain,
            &hex::encode(key.to_bytes()),
            137,
            1,
            Duration::from_millis(1),
            Duration::from_millis(1),
        )
        .unwrap()
    }

    /// The lookup behind a refusal: the transaction or its receipt found is `Found` (a receipt
    /// alone is a first copy that already mined), an explicit `null` for both is `Absent`, and an
    /// error from either call is `Unclear`.
    #[tokio::test]
    async fn the_lookup_after_a_refusal_needs_an_explicit_null_from_both_calls() {
        let hash = format!("0x{}", "ab".repeat(32));
        for (tx, receipt, expected) in [
            (Reply::Present, Reply::Error, Lookup::Found),
            (Reply::Null, Reply::Present, Lookup::Found),
            (Reply::Null, Reply::Null, Lookup::Absent),
            (Reply::Null, Reply::Error, Lookup::Unclear),
            (Reply::Error, Reply::Null, Lookup::Unclear),
        ] {
            let signer = signer_over(tx, receipt).await;
            assert_eq!(signer.look_up(&hash).await, expected);
        }
    }

    /// An empty relayer wallet is the node's answer about the wallet, not about the network: it
    /// is logged on its own. A timeout, a gateway error or another refusal is not.
    #[test]
    fn an_empty_relayer_wallet_is_told_apart_from_a_slow_node() {
        let answered = |message: &str| RpcError::Response {
            code: -32000,
            message: message.into(),
        };
        assert!(cannot_pay_for_gas(&answered(
            "insufficient funds for gas * price + value"
        )));
        assert!(cannot_pay_for_gas(&answered(
            "Insufficient funds for gas * price + value: balance 0, tx cost 21000"
        )));
        for other in [
            RpcError::Transport("operation timed out".into()),
            RpcError::Transport("rpc responded with status 502".into()),
            answered("nonce too low: next nonce 6, tx nonce 5"),
            answered("already known"),
            answered("execution reverted"),
        ] {
            assert!(!cannot_pay_for_gas(&other), "{other}");
        }
    }

    /// The cap bounds the fee per gas a transaction may pay: an EIP-1559 `max_fee_per_gas`
    /// (a tip under the cap is not enough) or a legacy `gas_price`, the cap itself included.
    #[test]
    fn the_fee_cap_bounds_the_fee_signed() {
        let eip1559 = Fees::Eip1559 {
            max_fee_per_gas: 3_500,
            max_priority_fee_per_gas: 1_500,
        };
        assert_eq!(within_fee_cap(&eip1559, Some(3_500)), Ok(()));
        assert_eq!(within_fee_cap(&eip1559, Some(3_499)), Err(3_500));
        assert_eq!(within_fee_cap(&eip1559, Some(1_500)), Err(3_500));
        let legacy = Fees::Legacy { gas_price: 2_000 };
        assert_eq!(within_fee_cap(&legacy, Some(2_000)), Ok(()));
        assert_eq!(within_fee_cap(&legacy, Some(1_999)), Err(2_000));
        assert_eq!(within_fee_cap(&eip1559, None), Ok(()));
        assert_eq!(within_fee_cap(&legacy, None), Ok(()));
    }

    #[test]
    fn receipt_status_maps_to_outcome() {
        assert_eq!(classify_receipt(Some(true)), ReceiptOutcome::Confirmed);
        assert_eq!(classify_receipt(Some(false)), ReceiptOutcome::Reverted);
        assert_eq!(classify_receipt(None), ReceiptOutcome::Pending);
    }

    #[test]
    fn gas_cap_enforced() {
        assert!(within_gas_cap(250_000, 1_500_000));
        assert!(within_gas_cap(1_500_000, 1_500_000));
        assert!(!within_gas_cap(1_500_001, 1_500_000));
        assert!(!within_gas_cap(30_000_000, 1_500_000));
        assert!(within_gas_cap(30_000_000, 0));
    }

    #[test]
    fn tx_hashes_are_32_bytes() {
        assert!(parse_tx_hash(&format!("0x{}", "ab".repeat(32))).is_ok());
        assert!(parse_tx_hash("0x1234").is_err());
        assert!(parse_tx_hash("nope").is_err());
    }

    #[test]
    fn a_bad_key_is_refused_without_echo() {
        let chain = Arc::new(ChainComponent::new(
            crate::http::Outbound::for_tests(),
            "http://127.0.0.1:1/",
            Duration::from_secs(1),
        ));
        let err = DirectSigner::new(
            chain,
            "0xnot-a-key-SECRET",
            137,
            1,
            Duration::from_millis(1),
            Duration::from_millis(1),
        )
        .unwrap_err();
        assert!(!err.contains("SECRET"));
        assert!(err.contains("RELAYER_PRIVATE_KEY"));
    }

    #[test]
    fn debug_shows_the_address_not_the_key() {
        let key = alloy::signers::local::PrivateKeySigner::random();
        let key_hex = hex::encode(key.to_bytes());
        let chain = Arc::new(ChainComponent::new(
            crate::http::Outbound::for_tests(),
            "http://127.0.0.1:1/",
            Duration::from_secs(1),
        ));
        let signer = DirectSigner::new(
            chain,
            &key_hex,
            137,
            1,
            Duration::from_millis(1),
            Duration::from_millis(1),
        )
        .unwrap();
        let shown = format!("{signer:?}");
        assert!(shown.contains(&format!("{:#x}", key.address())));
        assert!(!shown.contains(&key_hex));
        assert_eq!(signer.relayer_address(), key.address());
    }
}
