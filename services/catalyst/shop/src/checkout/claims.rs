//! One round trip that claims an idempotency key before a broadcast:
//! `claimed` when this call inserted the row, `rearmed` when a prior 'error'
//! row or a stale write-ahead 'pending' one (see [`BROKER_PENDING_TAKEOVER_SECS`]
//! and [`RECORDED_PENDING_TAKEOVER_SECS`]) was reset to 'pending', and the
//! pre-existing row's `status`/`tx_hash` as they were before this call, so a
//! re-armed claim reports its prior status. Both `None` with nothing claimed
//! means another claim landed concurrently, read as in flight. A NAME buy
//! claim is stamped with `$now`, the request clock; a NAME transfer claim
//! with the database clock, returned in [`StampedClaim`].

use chrono::NaiveDateTime;
use sqlx::PgPool;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Claim {
    pub claimed: bool,
    pub rearmed: bool,
    pub status: Option<String>,
    pub tx_hash: Option<String>,
}

impl Claim {
    pub fn status(&self) -> &str {
        self.status.as_deref().unwrap_or("pending")
    }
}

/// A NAME transfer claim with the database-clock stamp
/// (`updated_at`) this call wrote, present when it claimed or re-armed the
/// row. The claimant passes it as `claimed_at` to its record and failure
/// mark, which are fenced on `updated_at` still holding it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct StampedClaim {
    #[sqlx(flatten)]
    pub claim: Claim,
    pub claimed_at: Option<NaiveDateTime>,
}

/// How long a NAME transfer claim may stay `pending` with
/// no recorded transaction before a new caller may take it over, on the
/// database clock: the nonce lock's idle-in-transaction bound (5 min, in
/// `crate::evm::signer`), which covers one holder's critical section (the
/// signing RPCs and the record). It does not bound the whole wait between a
/// claim and its record: the in-process send lock has no timeout, so a
/// caller queued behind several slow senders can pass it.
///
/// Taking over is safe at any age, so the delay only spares an in-flight
/// caller. A transaction is broadcast only after its record, and the record
/// is fenced on the claim's `status = 'pending'`, no `tx_hash` and
/// `updated_at` still holding its stamp; a takeover rewrites that stamp in the
/// same fenced `UPDATE`. A caller taken over while it waited signs, fails
/// that record, sends nothing and answers 409 ("nothing was sent by this
/// request"); only the new claimant's transaction goes out. A caller past the
/// delay that nobody took over records and sends as usual, which is why it
/// checks no age of its own before signing.
pub const RECORDED_PENDING_TAKEOVER_SECS: u32 = 300;

/// A `shop.broker_purchases` claim: a NAME buy, which keeps the registrar in
/// `collection` and the label in `item_id`.
pub struct BrokerPurchaseClaim<'a> {
    pub key: &'a str,
    pub collection: &'a str,
    pub item_id: Option<&'a str>,
    pub token_id: Option<&'a str>,
    pub buyer_address: &'a str,
    pub escrow_address: &'a str,
    pub price_wei: &'a str,
    pub chain_id: i64,
    pub mode: &'a str,
    pub trade_hashed_signature: Option<&'a str>,
    pub usd_amount_wei: Option<&'a str>,
    pub mana_usd_rate_wei: Option<&'a str>,
}

/// How long a broker claim may stay `pending` before a new caller may take
/// it over: longer than one signing (estimate, nonce, fees) under the send
/// lock. Taking over is safe at any age, because a transaction is sent only
/// after its record, which is fenced on the claim's `status = 'pending'` and
/// `updated_at`; the delay only spares an in-flight caller.
pub const BROKER_PENDING_TAKEOVER_SECS: u32 = 120;

/// Claims a broker purchase. Every claim this binary makes is `write_ahead`:
/// its transaction is recorded before it is broadcast, so a `write_ahead`
/// claim with no recorded `tx_hash` provably sent nothing. Only such a claim
/// is re-armed: one marked `error` (its signing failed), or one left
/// `pending` for [`BROKER_PENDING_TAKEOVER_SECS`] (its caller stopped before
/// recording). A re-armed row takes this request's columns, so the row
/// describes the transaction it will record. The claimant fences its writes
/// on `updated_at = $now`.
pub async fn claim_broker_purchase(
    pool: &PgPool,
    claim: &BrokerPurchaseClaim<'_>,
    now: NaiveDateTime,
) -> Result<Claim, sqlx::Error> {
    sqlx::query_as(
        "WITH claim AS (\
           INSERT INTO shop.broker_purchases \
           (idempotency_key, collection, item_id, token_id, buyer_address, escrow_address, price_wei, chain_id, mode, \
            trade_hashed_signature, usd_amount_wei, mana_usd_rate_wei, status, write_ahead, created_at, updated_at) \
           VALUES ($1, $2, $3, $4, $5, $6, $7::numeric, $8, $9, $10, $11::numeric, $12::numeric, 'pending', true, $13, $13) \
           ON CONFLICT (idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING \
           RETURNING id\
         ), rearm AS (\
           UPDATE shop.broker_purchases SET status = 'pending', updated_at = $13, \
             collection = $2, item_id = $3, token_id = $4, buyer_address = $5, escrow_address = $6, \
             price_wei = $7::numeric, chain_id = $8, mode = $9, trade_hashed_signature = $10, \
             usd_amount_wei = $11::numeric, mana_usd_rate_wei = $12::numeric \
           WHERE idempotency_key = $1 AND write_ahead AND tx_hash IS NULL \
             AND (status = 'error' OR (status = 'pending' AND updated_at < $13 - make_interval(secs => $14))) \
             AND NOT EXISTS (SELECT 1 FROM claim) \
           RETURNING id\
         ) \
         SELECT EXISTS (SELECT 1 FROM claim) AS claimed, EXISTS (SELECT 1 FROM rearm) AS rearmed, \
                prior.status, prior.tx_hash \
         FROM (SELECT 1) AS one \
         LEFT JOIN shop.broker_purchases AS prior ON prior.idempotency_key = $1",
    )
    .bind(claim.key)
    .bind(claim.collection)
    .bind(claim.item_id)
    .bind(claim.token_id)
    .bind(claim.buyer_address)
    .bind(claim.escrow_address)
    .bind(claim.price_wei)
    .bind(claim.chain_id)
    .bind(claim.mode)
    .bind(claim.trade_hashed_signature)
    .bind(claim.usd_amount_wei)
    .bind(claim.mana_usd_rate_wei)
    .bind(now)
    .bind(f64::from(BROKER_PENDING_TAKEOVER_SECS))
    .fetch_one(pool)
    .await
}

pub struct NameTransferClaim<'a> {
    pub key: &'a str,
    pub registrar: &'a str,
    pub token_id: &'a str,
    pub from_address: &'a str,
    pub to_address: &'a str,
    pub chain_id: i64,
}

/// Claims a NAME transfer. Every claim this binary makes is `write_ahead`
/// (its transaction is recorded before it is broadcast). A prior
/// row is re-armed only for the same registrar, token and recipient: the
/// transfer is built from the request, so a key reused for another transfer
/// must not send it under the old row. It is re-armed when `error`, or when
/// `write_ahead` and left `pending` with no recorded `tx_hash` for
/// [`RECORDED_PENDING_TAKEOVER_SECS`], on the database clock as there.
pub async fn claim_name_transfer(
    pool: &PgPool,
    claim: &NameTransferClaim<'_>,
) -> Result<StampedClaim, sqlx::Error> {
    sqlx::query_as(
        "WITH claim AS (\
           INSERT INTO shop.name_transfers \
           (idempotency_key, registrar, token_id, from_address, to_address, chain_id, status, write_ahead, created_at, updated_at) \
           VALUES ($1, $2, $3, $4, $5, $6, 'pending', true, timezone('UTC', now()), timezone('UTC', now())) \
           ON CONFLICT (idempotency_key) DO NOTHING \
           RETURNING updated_at\
         ), rearm AS (\
           UPDATE shop.name_transfers SET status = 'pending', write_ahead = true, updated_at = timezone('UTC', now()) \
           WHERE idempotency_key = $1 AND NOT EXISTS (SELECT 1 FROM claim) \
             AND (status = 'error' \
                  OR (status = 'pending' AND write_ahead AND tx_hash IS NULL \
                      AND updated_at < timezone('UTC', now()) - make_interval(secs => $7))) \
             AND registrar = $2 AND token_id = $3 AND to_address = $5 \
           RETURNING updated_at\
         ) \
         SELECT EXISTS (SELECT 1 FROM claim) AS claimed, EXISTS (SELECT 1 FROM rearm) AS rearmed, \
                prior.status, prior.tx_hash, \
                COALESCE((SELECT updated_at FROM claim), (SELECT updated_at FROM rearm)) AS claimed_at \
         FROM (SELECT 1) AS one \
         LEFT JOIN shop.name_transfers AS prior ON prior.idempotency_key = $1",
    )
    .bind(claim.key)
    .bind(claim.registrar)
    .bind(claim.token_id)
    .bind(claim.from_address)
    .bind(claim.to_address)
    .bind(claim.chain_id)
    .bind(f64::from(RECORDED_PENDING_TAKEOVER_SECS))
    .fetch_one(pool)
    .await
}
