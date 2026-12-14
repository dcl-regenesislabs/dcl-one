//! The recorded sends of `shop.broker_purchases`, the ledger of the NAME
//! buys the relayer makes with its own MANA (`super::names`): a claimed
//! buy's transaction is signed, recorded (`sent`, its hash and raw bytes)
//! and only then broadcast; a recorded buy is re-sent from its bytes, never
//! signed again, until two dead looks at least [`DEAD_CONFIRM_SECS`] apart
//! release it to `error` (its hash kept in `released_tx_hashes`), and the
//! next claim with its key re-arms it, first checking the released hashes
//! for a receipt that arrived after all.

use chrono::NaiveDateTime;

use crate::checkout::calls::BrokerCall;
use crate::checkout::recorded::{DEAD_CONFIRM_SECS, DEAD_RELEASE_MAX_AGE_DAYS};
use crate::evm::SharedState;
use crate::evm::errors::ApiError;
use crate::evm::signer::{DirectSigner, Rebroadcast, ReceiptOutcome, SignedTx};

/// Signs the claim's buy, records it (`sent`, its hash and signed bytes)
/// and only then broadcasts it. The record is fenced on the claim made at
/// `claimed_at` still being `pending`, so a caller whose claim was taken over
/// sends nothing. A failure before the record leaves nothing sent and marks
/// the claim `error`, which the next claim re-arms; after the record, the
/// claim stays `sent` and a resume re-sends the recorded bytes.
///
/// A claim re-armed after a dead buy was released first checks the
/// released hashes: if one mined successfully after all, that buy is
/// recorded again (`sent`) and returned for the caller to settle, and
/// nothing new is signed. One that reverted spent nothing, so it is bought
/// again.
pub(crate) async fn send_recorded_buy(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
    claimed_at: NaiveDateTime,
    call: BrokerCall,
) -> Result<String, ApiError> {
    let sent = match mined_released_tx(state, signer, key).await {
        Ok(Some((mined, ReceiptOutcome::Confirmed))) => {
            restore_mined_buy(state, key, claimed_at, &mined)
                .await
                .map(|()| mined)
        }
        // a released buy that reverted spent nothing: buy again
        Ok(_) => {
            signer
                .send_direct_call_recorded(call.to, call.data, |signed| {
                    record_buy(state, key, claimed_at, signed)
                })
                .await
        }
        Err(e) => Err(e),
    };
    if sent.is_err() {
        // Fenced on `pending` and the claim's clock: a no-op once recorded.
        mark_error(state, key, claimed_at).await;
    }
    sent
}

/// A buy released as dead under `key` that has a receipt after all (a later
/// look than the two that released it), with its outcome: a confirmed one if
/// any, else the first that reverted. An RPC error is returned, never read
/// as "none mined".
pub(crate) async fn mined_released_tx(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
) -> Result<Option<(String, ReceiptOutcome)>, ApiError> {
    let released: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT released_tx_hashes FROM shop.broker_purchases WHERE idempotency_key = $1",
    )
    .bind(key)
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    // a confirmed receipt anywhere in the list wins over an earlier revert
    super::recorded::first_mined(
        signer,
        released.unwrap_or_default(),
        &format!("broker buy {key}"),
    )
    .await
}

/// Records a released buy that mined after all back on its re-armed claim,
/// fenced like [`record_buy`]. It has a receipt and no bytes, so no dead
/// look reads it; `recorded_at` is cleared, as the release left it.
async fn restore_mined_buy(
    state: &SharedState,
    key: &str,
    claimed_at: NaiveDateTime,
    mined: &str,
) -> Result<(), ApiError> {
    let restored = sqlx::query(
        "UPDATE shop.broker_purchases SET status = 'sent', tx_hash = $2, signed_tx = NULL, \
         recorded_at = NULL, released_tx_hashes = array_remove(released_tx_hashes, $2), \
         updated_at = timezone('UTC', now()) \
         WHERE idempotency_key = $1 AND status = 'pending' AND tx_hash IS NULL AND updated_at = $3",
    )
    .bind(key)
    .bind(mined)
    .bind(claimed_at)
    .execute(&state.pool)
    .await?;
    if restored.rows_affected() == 0 {
        return Err(ApiError::Conflict(format!(
            "broker buy {key:?} changed state concurrently; retry"
        )));
    }
    Ok(())
}

async fn record_buy(
    state: &SharedState,
    key: &str,
    claimed_at: NaiveDateTime,
    signed: SignedTx,
) -> Result<(), ApiError> {
    let recorded = sqlx::query(
        "UPDATE shop.broker_purchases SET status = 'sent', tx_hash = $2, signed_tx = $3, \
         recorded_at = timezone('UTC', now()), updated_at = timezone('UTC', now()) \
         WHERE idempotency_key = $1 AND status = 'pending' AND tx_hash IS NULL AND updated_at = $4",
    )
    .bind(key)
    .bind(&signed.hash)
    .bind(&signed.raw)
    .bind(claimed_at)
    .execute(&state.pool)
    .await?;
    if recorded.rows_affected() == 0 {
        return Err(ApiError::Conflict(format!(
            "broker buy {key:?} was taken over before its transaction was recorded; nothing was \
             sent by this request"
        )));
    }
    Ok(())
}

/// Re-sends the buy leg recorded under `key`, unless it already has a
/// receipt; a claim recorded without its bytes is left to its receipt. A
/// recorded buy that can never mine (a finalized transaction holds its
/// nonce, confirmed by two looks; see [`dead_look`]) spent nothing: the
/// claim is released to `error` with the hash kept in `released_tx_hashes`,
/// the next buy request re-arms it, and this call answers 409.
pub(crate) async fn rebroadcast_recorded_buy(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
    tx_hash: &str,
) -> Result<(), ApiError> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT signed_tx FROM shop.broker_purchases WHERE idempotency_key = $1",
    )
    .bind(key)
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    let Some(raw) = raw else { return Ok(()) };
    if signer.rebroadcast(tx_hash, &raw).await? != Rebroadcast::Dead {
        return clear_dead_look(state, key).await;
    }
    dead_look(state, key, tx_hash).await?;
    if !release_dead_buy(state, key, tx_hash).await? {
        return Err(ApiError::Conflict(format!(
            "broker buy {key:?} changed state concurrently; retry"
        )));
    }
    Err(ApiError::Conflict(format!(
        "broker buy {key:?}'s recorded transaction {tx_hash} can never mine (a finalized \
         transaction holds its nonce); nothing was spent, and the next buy request buys again"
    )))
}

/// Releases a dead recorded buy to `error`, keeping its hash in
/// `released_tx_hashes`. Fenced on the dead look still being at least
/// [`DEAD_CONFIRM_SECS`] old by the database clock, so a look that found the transaction alive
/// (and a fresh dead look after it) in between releases nothing.
pub(crate) async fn release_dead_buy(
    state: &SharedState,
    key: &str,
    tx_hash: &str,
) -> Result<bool, ApiError> {
    let released = sqlx::query(
        "UPDATE shop.broker_purchases SET status = 'error', tx_hash = NULL, signed_tx = NULL, \
         released_tx_hashes = array_append(released_tx_hashes, tx_hash), dead_seen_at = NULL, \
         recorded_at = NULL, updated_at = timezone('UTC', now()) \
         WHERE idempotency_key = $1 AND status = 'sent' AND tx_hash = $2 AND write_ahead \
           AND dead_seen_at <= timezone('UTC', now()) - make_interval(secs => $3)",
    )
    .bind(key)
    .bind(tx_hash)
    .bind(f64::from(DEAD_CONFIRM_SECS))
    .execute(&state.pool)
    .await?;
    if released.rows_affected() > 0 {
        tracing::error!(idempotency_key = %key, tx_hash = %tx_hash, "broker buy's recorded transaction can never mine; claim released for a new buy");
    }
    Ok(released.rows_affected() > 0)
}

/// Records a dead look at the recorded leg `tx_hash` and decides: `Ok` when
/// an earlier look at least [`DEAD_CONFIRM_SECS`] ago by the database clock
/// agrees (release it); a retryable `RelayerTimeout` after a first look;
/// `Conflict` for a leg recorded (`recorded_at`, or the claim's `created_at`
/// for a leg recorded before that column) more than
/// [`DEAD_RELEASE_MAX_AGE_DAYS`] ago, which needs reconciliation.
async fn dead_look(state: &SharedState, key: &str, tx_hash: &str) -> Result<(), ApiError> {
    // The database clock times both looks, so replicas' clock skew cannot
    // shorten the gap between them. The age is that of the leg's record, not
    // of the claim: a key re-armed long after its first claim still releases
    // its newest transaction.
    let looked: Option<(bool, bool)> = sqlx::query_as(
        "UPDATE shop.broker_purchases SET dead_seen_at = COALESCE(dead_seen_at, timezone('UTC', now())) \
         WHERE idempotency_key = $1 \
           AND status = 'sent' AND tx_hash = $2 AND signed_tx IS NOT NULL \
         RETURNING dead_seen_at <= timezone('UTC', now()) - make_interval(secs => $3) AS confirmed, \
                   COALESCE(recorded_at, created_at) \
                     >= timezone('UTC', now()) - make_interval(days => $4) AS recent",
    )
    .bind(key)
    .bind(tx_hash)
    .bind(f64::from(DEAD_CONFIRM_SECS))
    .bind(DEAD_RELEASE_MAX_AGE_DAYS)
    .fetch_optional(&state.pool)
    .await?;
    match looked {
        None => Err(ApiError::Conflict(format!(
            "broker buy {key:?} changed state concurrently; retry"
        ))),
        Some((_, false)) => {
            tracing::error!(idempotency_key = %key, tx_hash = %tx_hash, "recorded broker transaction looks dead but was recorded too long ago to trust a missing receipt; reconcile manually");
            Err(ApiError::Conflict(format!(
                "broker buy {key:?}'s recorded transaction {tx_hash} looks dead, but it was \
                 recorded more than {DEAD_RELEASE_MAX_AGE_DAYS} days ago \u{2014} reconcile manually"
            )))
        }
        Some((false, true)) => Err(ApiError::RelayerTimeout(format!(
            "broker buy {key:?}'s recorded transaction {tx_hash} looks dead; a retry at least \
             {DEAD_CONFIRM_SECS} s later confirms it before anything is released"
        ))),
        Some((true, true)) => Ok(()),
    }
}

/// Forgets an earlier dead look once a look finds the recorded leg alive.
async fn clear_dead_look(state: &SharedState, key: &str) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE shop.broker_purchases SET dead_seen_at = NULL \
         WHERE idempotency_key = $1 AND dead_seen_at IS NOT NULL",
    )
    .bind(key)
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn mark_error(state: &SharedState, key: &str, claimed_at: NaiveDateTime) {
    if let Err(e) = sqlx::query(
        "UPDATE shop.broker_purchases SET status = 'error', updated_at = timezone('UTC', now()) \
         WHERE idempotency_key = $1 AND status = 'pending' AND tx_hash IS NULL AND updated_at = $2",
    )
    .bind(key)
    .bind(claimed_at)
    .execute(&state.pool)
    .await
    {
        tracing::error!(idempotency_key = %key, error = %e, "failed to mark broker buy 'error' after broadcast failure");
    }
}
