//! Recorded sends for the two one-leg ledgers, `shop.escrow_actions` and
//! `shop.name_transfers`, keyed by row `id` (an escrow action may have no
//! idempotency key). They follow the broker buy's rule
//! (`super::broker::send_recorded_buy`): the signed transaction is recorded
//! (`sent`, its hash and raw bytes) before it is broadcast, fenced on the
//! claim still being the caller's (`pending`, nothing recorded, and its claim
//! time), so a caller whose claim changed sends nothing. A recorded
//! transaction is re-sent from its bytes, never signed again, until it
//! provably can never mine: two dead looks at least [`DEAD_CONFIRM_SECS`]
//! apart release the row to `error`, keeping its hash in
//! `released_tx_hashes`, and the next claim with the same key re-arms it.
//! Before signing anew, a re-armed claim checks the released hashes for a
//! receipt that arrived after all. A row recorded before these columns
//! existed has no `signed_tx` and is settled from its receipt alone.

use chrono::NaiveDateTime;
use sqlx::PgPool;

use super::calls::BrokerCall;
use super::reconcile::MAX_RELEASED_RECLAIM_TXS;
use crate::evm::errors::ApiError;
use crate::evm::signer::{DirectSigner, Rebroadcast, ReceiptOutcome, SignedTx};

/// How long apart two dead looks at a recorded transaction must be before it
/// is released: one lookup can be wrong (a lagging load-balanced backend),
/// two looks minutes apart agreeing are taken as final.
pub(crate) const DEAD_CONFIRM_SECS: u32 = 600;

/// The oldest claim a dead look may release. Nodes may prune the lookup
/// index of old transactions, so for an older claim a missing receipt is
/// not evidence: it is logged and left for manual reconciliation.
pub(crate) const DEAD_RELEASE_MAX_AGE_DAYS: i32 = 7;

/// A one-leg ledger with recorded sends. Only these constants reach the SQL
/// identifiers below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ledger {
    EscrowActions,
    NameTransfers,
}

impl Ledger {
    fn table(self) -> &'static str {
        match self {
            Ledger::EscrowActions => "shop.escrow_actions",
            Ledger::NameTransfers => "shop.name_transfers",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Ledger::EscrowActions => "escrow action",
            Ledger::NameTransfers => "name transfer",
        }
    }
}

/// The row an idempotency key claimed.
pub(crate) async fn id_of(pool: &PgPool, ledger: Ledger, key: &str) -> Result<i64, ApiError> {
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
        "SELECT id FROM {} WHERE idempotency_key = $1",
        ledger.table()
    )))
    .bind(key)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::Internal(format!("{} {key:?} has no claimed row", ledger.noun())))
}

/// Signs `call`, records it on the row claimed at `claimed_at` and only then
/// broadcasts it. A claim re-armed after a dead release first checks the
/// released hashes: one that mined successfully after all is recorded again
/// (`sent`) and returned, and nothing new is signed; one that reverted did
/// nothing, so a new transaction is sent. A failure before the record marks
/// the row `error` (re-armable: nothing was sent); after it the row stays
/// `sent` and its bytes are re-sent by [`recheck`].
pub(crate) async fn send_recorded(
    pool: &PgPool,
    signer: &DirectSigner,
    ledger: Ledger,
    id: i64,
    claimed_at: NaiveDateTime,
    call: BrokerCall,
) -> Result<String, ApiError> {
    let sent = match mined_released(pool, signer, ledger, id).await {
        Ok(Some((mined, ReceiptOutcome::Confirmed))) => {
            restore_mined(pool, ledger, id, claimed_at, &mined)
                .await
                .map(|()| mined)
        }
        Ok(_) => {
            signer
                .send_direct_call_recorded(call.to, call.data, |signed| {
                    record(pool, ledger, id, claimed_at, signed)
                })
                .await
        }
        Err(e) => Err(e),
    };
    if sent.is_err() {
        // Fenced like the record: a no-op once the transaction is recorded.
        mark_error(pool, ledger, id, claimed_at).await;
    }
    sent
}

async fn record(
    pool: &PgPool,
    ledger: Ledger,
    id: i64,
    claimed_at: NaiveDateTime,
    signed: SignedTx,
) -> Result<(), ApiError> {
    let recorded = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET status = 'sent', tx_hash = $2, signed_tx = $3, \
         recorded_at = timezone('UTC', now()), updated_at = timezone('UTC', now()) \
         WHERE id = $1 AND status = 'pending' AND tx_hash IS NULL AND updated_at = $4",
        ledger.table()
    )))
    .bind(id)
    .bind(&signed.hash)
    .bind(&signed.raw)
    .bind(claimed_at)
    .execute(pool)
    .await?;
    if recorded.rows_affected() == 0 {
        return Err(ApiError::Conflict(format!(
            "{} {id} changed state before its transaction was recorded; nothing was sent by \
             this request",
            ledger.noun()
        )));
    }
    Ok(())
}

async fn mark_error(pool: &PgPool, ledger: Ledger, id: i64, claimed_at: NaiveDateTime) {
    if let Err(e) = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET status = 'error', updated_at = timezone('UTC', now()) \
         WHERE id = $1 AND status = 'pending' AND tx_hash IS NULL AND updated_at = $2",
        ledger.table()
    )))
    .bind(id)
    .bind(claimed_at)
    .execute(pool)
    .await
    {
        tracing::error!(row_id = id, ledger = ledger.noun(), error = %e, "failed to mark the row 'error' after a failure before its record");
    }
}

/// The first released hash with a receipt (a later look than the two that
/// released it): a confirmed one if any, else the first that reverted. An
/// RPC error is returned, never read as "none mined". `context` names the
/// row in the log.
pub(crate) async fn first_mined(
    signer: &DirectSigner,
    released: Vec<String>,
    context: &str,
) -> Result<Option<(String, ReceiptOutcome)>, ApiError> {
    let mut reverted = None;
    for hash in released {
        let (outcome, _) = signer.fetch_receipt_once(&hash).await?;
        if outcome != ReceiptOutcome::Pending {
            tracing::error!(row = %context, tx_hash = %hash, ?outcome, "a transaction released as dead has a receipt after all");
        }
        match outcome {
            ReceiptOutcome::Confirmed => return Ok(Some((hash, outcome))),
            ReceiptOutcome::Reverted if reverted.is_none() => reverted = Some((hash, outcome)),
            _ => {}
        }
    }
    Ok(reverted)
}

async fn mined_released(
    pool: &PgPool,
    signer: &DirectSigner,
    ledger: Ledger,
    id: i64,
) -> Result<Option<(String, ReceiptOutcome)>, ApiError> {
    let released: Option<Vec<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT released_tx_hashes FROM {} WHERE id = $1",
        ledger.table()
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .flatten();
    first_mined(
        signer,
        released.unwrap_or_default(),
        &format!("{} {id}", ledger.noun()),
    )
    .await
}

/// Records a released transaction that mined after all back on the re-armed
/// claim, fenced like [`record`]. Its bytes were dropped at the release; it
/// has a receipt, so nothing needs re-sending.
async fn restore_mined(
    pool: &PgPool,
    ledger: Ledger,
    id: i64,
    claimed_at: NaiveDateTime,
    mined: &str,
) -> Result<(), ApiError> {
    let restored = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET status = 'sent', tx_hash = $2, signed_tx = NULL, \
         recorded_at = timezone('UTC', now()), \
         released_tx_hashes = array_remove(released_tx_hashes, $2), \
         updated_at = timezone('UTC', now()) \
         WHERE id = $1 AND status = 'pending' AND tx_hash IS NULL AND updated_at = $3",
        ledger.table()
    )))
    .bind(id)
    .bind(mined)
    .bind(claimed_at)
    .execute(pool)
    .await?;
    if restored.rows_affected() == 0 {
        return Err(ApiError::Conflict(format!(
            "{} {id} changed state concurrently; retry",
            ledger.noun()
        )));
    }
    tracing::warn!(row_id = id, ledger = ledger.noun(), tx_hash = %mined, "a released transaction mined after all; recorded again instead of signing a new one");
    Ok(())
}

/// Settles the `sent` row from the receipt of `tx_hash` (`confirmed` or
/// `reverted`). Fenced on the row still holding that transaction, so a pass
/// that read it before the row was released and sent again changes nothing.
/// `true` when it settled the row.
pub(crate) async fn settle(
    pool: &PgPool,
    ledger: Ledger,
    id: i64,
    tx_hash: &str,
    status: &'static str,
) -> Result<bool, sqlx::Error> {
    let settled = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET status = $2, dead_seen_at = NULL, updated_at = timezone('UTC', now()) \
         WHERE id = $1 AND status = 'sent' AND tx_hash = $3",
        ledger.table()
    )))
    .bind(id)
    .bind(status)
    .bind(tx_hash)
    .execute(pool)
    .await?;
    Ok(settled.rows_affected() > 0)
}

/// What [`recheck`] did with a recorded transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recheck {
    /// It has a receipt, or it is alive (re-sent or known to the node):
    /// its receipt decides.
    Alive,
    /// It looks dead; a look at least [`DEAD_CONFIRM_SECS`] later decides.
    FirstDeadLook,
    /// Two looks agree it can never mine: the row is `error` again, and the
    /// next claim with its key sends anew.
    Released,
    /// It looks dead, but the claim is older than
    /// [`DEAD_RELEASE_MAX_AGE_DAYS`]: left for manual reconciliation.
    TooOld,
    /// The row no longer holds this transaction (another pass or caller
    /// moved it).
    Moved,
}

/// Re-sends the transaction `tx_hash` recorded on the row with its signed
/// bytes `raw`, unless it has a receipt, and releases it once two dead looks
/// agree. For an escrow `release`, the release also puts back the usage
/// grant the release worker or the admin release marked `released` at send,
/// so the item is released again; a released reclaim is sent again by the
/// reconciler. A `RelayerTimeout` (another transaction
/// holds the nonce but is not final) is returned for the caller to retry.
pub(crate) async fn recheck(
    pool: &PgPool,
    signer: &DirectSigner,
    ledger: Ledger,
    id: i64,
    tx_hash: &str,
    raw: &str,
) -> Result<Recheck, ApiError> {
    if signer.rebroadcast(tx_hash, raw).await? != Rebroadcast::Dead {
        clear_dead_look(pool, ledger, id, tx_hash).await?;
        return Ok(Recheck::Alive);
    }
    // The database clock times both looks, so replicas' clock skew cannot
    // shorten the gap between them. The age is that of the transaction's
    // record, not of the row: a key re-armed long after its first claim still
    // releases its newest transaction.
    let looked: Option<(bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET dead_seen_at = COALESCE(dead_seen_at, timezone('UTC', now())) \
         WHERE id = $1 AND status = 'sent' AND tx_hash = $2 AND signed_tx IS NOT NULL \
         RETURNING dead_seen_at <= timezone('UTC', now()) - make_interval(secs => $3) AS confirmed, \
                   COALESCE(recorded_at, created_at) \
                     >= timezone('UTC', now()) - make_interval(days => $4) AS recent",
        ledger.table()
    )))
    .bind(id)
    .bind(tx_hash)
    .bind(f64::from(DEAD_CONFIRM_SECS))
    .bind(DEAD_RELEASE_MAX_AGE_DAYS)
    .fetch_optional(pool)
    .await?;
    match looked {
        None => Ok(Recheck::Moved),
        Some((_, false)) => {
            tracing::error!(row_id = id, ledger = ledger.noun(), tx_hash = %tx_hash, "recorded transaction looks dead but its claim is too old to trust a missing receipt; reconcile manually");
            Ok(Recheck::TooOld)
        }
        Some((false, true)) => Ok(Recheck::FirstDeadLook),
        Some((true, true)) => {
            if release_dead(pool, ledger, id, tx_hash).await? {
                Ok(Recheck::Released)
            } else {
                Ok(Recheck::Moved)
            }
        }
    }
}

/// Forgets an earlier dead look once a look finds the transaction alive.
/// Leaves `updated_at` alone, so the row stays in the reconciler's due set.
async fn clear_dead_look(
    pool: &PgPool,
    ledger: Ledger,
    id: i64,
    tx_hash: &str,
) -> Result<(), ApiError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {} SET dead_seen_at = NULL \
         WHERE id = $1 AND tx_hash = $2 AND dead_seen_at IS NOT NULL",
        ledger.table()
    )))
    .bind(id)
    .bind(tx_hash)
    .execute(pool)
    .await?;
    Ok(())
}

/// Releases a dead recorded transaction to `error`, keeping its hash in
/// `released_tx_hashes`. Fenced on the row still holding it and its dead
/// look still being at least [`DEAD_CONFIRM_SECS`] old, so a look that found
/// it alive in between (and a fresh dead look after it) releases nothing.
///
/// An escrow `release` was taken as done when it was sent: the release
/// worker (key `release:grant:{id}`) and the admin release (key
/// `admin:release:{escrow_ref}`) mark the grant `released` then. The same
/// statement puts that grant back to `active`, so the worker releases the
/// item again under the same key. A reclaim's grant is left as it is: the
/// item is still in escrow, and the reconciler sends the reclaim again
/// (`super::reconcile`, which says when), as the admin reclaim does when
/// called again with the same key. A reclaim released with
/// [`MAX_RELEASED_RECLAIM_TXS`] transactions is not sent again
/// automatically; that release is logged once, for an operator.
async fn release_dead(
    pool: &PgPool,
    ledger: Ledger,
    id: i64,
    tx_hash: &str,
) -> Result<bool, ApiError> {
    let released: Option<(Option<String>, Option<String>, Option<i32>)> = match ledger {
        Ledger::EscrowActions => {
            sqlx::query_as(
                "WITH released AS (\
               UPDATE shop.escrow_actions SET status = 'error', tx_hash = NULL, signed_tx = NULL, \
                 released_tx_hashes = array_append(released_tx_hashes, tx_hash), \
                 dead_seen_at = NULL, recorded_at = NULL, updated_at = timezone('UTC', now()) \
               WHERE id = $1 AND status = 'sent' AND tx_hash = $2 AND signed_tx IS NOT NULL \
                 AND dead_seen_at <= timezone('UTC', now()) - make_interval(secs => $3) \
               RETURNING action, idempotency_key, collection, token_id, \
                 cardinality(released_tx_hashes) AS released\
             ), regranted AS (\
               UPDATE shop.usage_grants g SET status = 'active' \
               FROM released r \
               WHERE r.action = 'release' AND g.status = 'released' \
                 AND lower(g.collection) = r.collection AND g.token_id = r.token_id \
                 AND (r.idempotency_key = 'release:grant:' || g.id \
                      OR r.idempotency_key = 'admin:release:' || g.escrow_ref) \
               RETURNING g.id\
             ) \
             SELECT r.action, (SELECT string_agg(id::text, ',') FROM regranted), r.released \
             FROM released r",
            )
            .bind(id)
            .bind(tx_hash)
            .bind(f64::from(DEAD_CONFIRM_SECS))
            .fetch_optional(pool)
            .await?
        }
        Ledger::NameTransfers => sqlx::query_as(
            "UPDATE shop.name_transfers SET status = 'error', tx_hash = NULL, signed_tx = NULL, \
               released_tx_hashes = array_append(released_tx_hashes, tx_hash), \
               dead_seen_at = NULL, recorded_at = NULL, updated_at = timezone('UTC', now()) \
             WHERE id = $1 AND status = 'sent' AND tx_hash = $2 AND signed_tx IS NOT NULL \
               AND dead_seen_at <= timezone('UTC', now()) - make_interval(secs => $3) \
             RETURNING NULL::text, NULL::text, NULL::int",
        )
        .bind(id)
        .bind(tx_hash)
        .bind(f64::from(DEAD_CONFIRM_SECS))
        .fetch_optional(pool)
        .await?,
    };
    let Some((action, regranted, released)) = released else {
        return Ok(false);
    };
    tracing::error!(
        row_id = id,
        ledger = ledger.noun(),
        tx_hash = %tx_hash,
        action = action.as_deref().unwrap_or(""),
        regranted_usage_grants = regranted.as_deref().unwrap_or(""),
        "recorded transaction can never mine; row released to 'error' for its key to send again"
    );
    if action.as_deref() == Some("reclaim")
        && released.is_some_and(|released| released >= MAX_RELEASED_RECLAIM_TXS)
    {
        tracing::error!(
            row_id = id,
            released,
            "escrow reclaim released as dead too many times; it is not sent again automatically (DATABASE.md, reclaims left in escrow)"
        );
    }
    Ok(true)
}
