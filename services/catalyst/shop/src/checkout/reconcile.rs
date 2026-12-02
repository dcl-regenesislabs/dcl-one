//! The broker reconciler: a `jobs::spawn_periodic` pass over the unsettled
//! rows of the three ledgers (bounded, durable sweeps in `id` order,
//! `LIMIT 100`, older than two minutes as of the pass clock) that reads
//! their receipts and moves them to the status the receipt implies. Escrow
//! actions and NAME transfers recorded with their signed bytes are re-sent
//! from them first, and released once they provably can never mine
//! (`super::recorded`). An escrow reclaim released that way is sent again
//! by the same job, while it has fewer than
//! [`MAX_RELEASED_RECLAIM_TXS`] released transactions.

use std::sync::Arc;

use chrono::NaiveDateTime;
use sqlx::Row;

use super::calls::PurchaseMode;
use super::recorded::{self, Ledger, Recheck};
use crate::evm::signer::{DirectSigner, ReceiptOutcome};
use crate::evm::{State, now};
use crate::jobs::JobContext;

const DUE_BATCH: i64 = 100;
const SETTLE_GRACE_SECS: i64 = 120;

pub fn next_broker_status(
    current: &str,
    mode: PurchaseMode,
    outcome: ReceiptOutcome,
) -> Option<&'static str> {
    match (current, outcome) {
        ("sent", ReceiptOutcome::Confirmed) if mode.has_forward_leg() => Some("bought"),
        ("sent", ReceiptOutcome::Confirmed) => Some("confirmed"),
        ("sent", ReceiptOutcome::Reverted) => Some("reverted"),
        ("forwarding", ReceiptOutcome::Confirmed) => Some("confirmed"),
        ("forwarding", ReceiptOutcome::Reverted) => Some("reverted"),
        _ => None,
    }
}

fn pollable_hash(
    status: &str,
    tx_hash: Option<&str>,
    forward_tx_hash: Option<&str>,
) -> Option<String> {
    match status {
        "sent" => tx_hash.map(str::to_string),
        "forwarding" => forward_tx_hash.map(str::to_string),
        _ => None,
    }
}

fn due_before(pass_clock: NaiveDateTime) -> NaiveDateTime {
    pass_clock - chrono::Duration::seconds(SETTLE_GRACE_SECS)
}

// Only these local ledgers can reach the SQL identifiers below.
async fn receipt_batch(
    pool: &sqlx::PgPool,
    ledger: &'static str,
    chain: i64,
    pass_clock: NaiveDateTime,
) -> sqlx::Result<Vec<sqlx::postgres::PgRow>> {
    let (columns, predicate) = match ledger {
        "broker_purchases" => (
            "id, idempotency_key, status, mode, tx_hash, forward_tx_hash",
            "status IN ('sent', 'forwarding')",
        ),
        "name_transfers" => ("id, tx_hash, signed_tx", "status = 'sent'"),
        "escrow_actions" => (
            "id, tx_hash, signed_tx",
            "status = 'sent' AND tx_hash IS NOT NULL",
        ),
        _ => unreachable!("receipt ledger is a local constant"),
    };
    let mut sweep = crate::worker_progress::Sweep::begin(pool, ledger, chain).await?;
    let mut rows = Vec::new();
    for _ in 0..2 {
        if sweep.position >= sweep.ceiling {
            sweep.position = 0;
            sweep.ceiling = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COALESCE(max(id), 0) FROM shop.{ledger} WHERE {predicate} AND chain_id = $1 AND updated_at < $2"
            ))).bind(chain).bind(due_before(pass_clock)).fetch_one(&mut *sweep.tx).await?;
        }
        rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {columns} FROM shop.{ledger} WHERE {predicate} AND chain_id = $1 AND updated_at < $2 AND id > $3 AND id <= $4 ORDER BY id LIMIT $5"
        ))).bind(chain).bind(due_before(pass_clock)).bind(sweep.position).bind(sweep.ceiling).bind(DUE_BATCH)
            .fetch_all(&mut *sweep.tx).await?;
        if let Some(last) = rows.last() {
            sweep.position = last.get("id");
            break;
        }
        // Completed/deleted rows can exhaust a cohort before its ceiling.
        sweep.position = sweep.ceiling;
    }
    sweep.commit().await?;
    Ok(rows)
}

pub async fn reconcile_once(
    state: &State,
    signer: &DirectSigner,
    pass_clock: NaiveDateTime,
) -> Result<u64, sqlx::Error> {
    let rows = receipt_batch(
        &state.pool,
        "broker_purchases",
        crate::types::chain_id_column(signer.chain_id())?,
        pass_clock,
    )
    .await?;

    let mut advanced = 0u64;
    for r in rows {
        let key: Option<String> = r.get("idempotency_key");
        let status: String = r.get("status");
        let mode_raw: String = r.get("mode");
        let tx_hash: Option<String> = r.get("tx_hash");
        let forward_tx_hash: Option<String> = r.get("forward_tx_hash");
        let Some(key) = key else { continue };
        let Some(mode) = PurchaseMode::from_db_str(&mode_raw) else {
            tracing::warn!(idempotency_key = %key, mode = %mode_raw, "reconcile: unknown purchase mode; skipping row");
            continue;
        };
        let Some(hash) = pollable_hash(&status, tx_hash.as_deref(), forward_tx_hash.as_deref())
        else {
            continue;
        };
        let outcome = match signer.await_receipt(&hash).await {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(idempotency_key = %key, error = %e, "reconcile: receipt poll failed; will retry next tick");
                continue;
            }
        };
        if let Some(new_status) = next_broker_status(&status, mode, outcome) {
            sqlx::query(
                "UPDATE shop.broker_purchases SET status = $2, updated_at = timezone('UTC', now()) \
                 WHERE idempotency_key = $1 AND status = $3",
            )
            .bind(&key)
            .bind(new_status)
            .bind(&status)
            .execute(&state.pool)
            .await?;
            advanced += 1;
            tracing::info!(idempotency_key = %key, from = %status, to = %new_status, tx_hash = %hash, "reconcile: broker buy advanced from receipt");
        }
    }
    Ok(advanced)
}

pub async fn reconcile_name_transfers_once(
    state: &State,
    signer: &DirectSigner,
    pass_clock: NaiveDateTime,
) -> Result<u64, sqlx::Error> {
    reconcile_recorded_once(state, signer, Ledger::NameTransfers, pass_clock).await
}

/// Sends again the escrow reclaims released as dead, then settles the due
/// `sent` escrow actions. The retry runs first, so a reclaim released by
/// this pass's sweep is retried by the next one. A failure of the retry is
/// logged and never stops the sweep.
pub async fn reconcile_escrow_actions_once(
    state: &State,
    signer: &DirectSigner,
    pass_clock: NaiveDateTime,
) -> Result<u64, sqlx::Error> {
    let retried = retry_dead_reclaims(state, signer, pass_clock).await;
    Ok(retried + reconcile_recorded_once(state, signer, Ledger::EscrowActions, pass_clock).await?)
}

/// The most transactions one escrow reclaim may have released as dead (its
/// `released_tx_hashes`, counted over the row's whole life: the first send,
/// every reconciler retry and every admin re-arm) for the reconciler to
/// still send it again. With 3, the reconciler sends a reclaim at most twice
/// after its first send was released; from then on it is an operator's
/// (`DATABASE.md`, "Recorded escrow actions and NAME transfers").
pub(crate) const MAX_RELEASED_RECLAIM_TXS: i32 = 3;

/// The predicate of `shop.escrow_actions_dead_reclaim_idx`: reclaims whose
/// last transaction was released as dead. A reclaim that failed before its
/// record is also `error`, but has no released hash; its caller retries it.
const DEAD_RECLAIM: &str =
    "action = 'reclaim' AND status = 'error' AND cardinality(released_tx_hashes) > 0";

/// The reclaims released as dead that the reconciler sends again, besides
/// [`DEAD_RECLAIM`] (`$1` the cap, `$2` the age bound in days):
/// - fewer than [`MAX_RELEASED_RECLAIM_TXS`] released transactions;
/// - not back in `error` with the same released transactions as when the
///   reconciler last re-armed it (`retry_released_count`): that retry failed
///   before its record (for instance, its estimate reverted because the item
///   left escrow by another path), and is not tried again;
/// - claimed at most [`recorded::DEAD_RELEASE_MAX_AGE_DAYS`] ago by the
///   database clock (`created_at`; a released row has no `recorded_at`), so
///   an old reclaim is never sent long after it was asked for;
/// - an admin grant reclaim (key `admin:reclaim:{escrow_ref}`) only once its
///   grant (the newest `shop.usage_grants` row with that `escrow_ref`) is
///   `revoked`. The admin reclaim revokes the grant and refunds the line
///   only after its send returns; a send that timed out after its record
///   left the grant `active`, and the operator's retry of that call, which
///   also revokes and refunds, sends it.
const RETRYABLE_RECLAIM: &str = "cardinality(released_tx_hashes) < $1 \
     AND retry_released_count IS DISTINCT FROM cardinality(released_tx_hashes) \
     AND created_at >= timezone('UTC', now()) - make_interval(days => $2) \
     AND (idempotency_key IS NULL OR NOT starts_with(idempotency_key, 'admin:reclaim:') \
          OR (SELECT g.status FROM shop.usage_grants g \
              WHERE g.escrow_ref = substring(idempotency_key FROM 15) \
              ORDER BY g.id DESC LIMIT 1) = 'revoked')";

/// A reclaim released as dead, as one pass read it.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct DeadReclaim {
    pub(crate) id: i64,
    collection: Option<String>,
    token_id: Option<String>,
    escrow_address: Option<String>,
    pub(crate) updated_at: NaiveDateTime,
}

/// Sends again each escrow reclaim the reconciler released as dead
/// (`recorded::recheck`) that [`RETRYABLE_RECLAIM`] admits. A released
/// reclaim's item is still in escrow, and nothing else sends it again: the
/// admin reclaim does only when an operator calls it, and a reclaim sent
/// without a key has no caller to retry it.
///
/// The row is re-armed as its own claim ([`rearm_dead_reclaim`]) and sent by
/// [`recorded::send_recorded`], which first restores a released transaction
/// that mined after all. Nothing is re-armed while the operator has paused
/// broadcasting (read before each row), and a row that names another escrow
/// than the configured one or whose columns do not parse is logged and left
/// alone. Errors are logged; the count of reclaims sent is returned.
async fn retry_dead_reclaims(
    state: &State,
    signer: &DirectSigner,
    pass_clock: NaiveDateTime,
) -> u64 {
    let Some(escrow) = state.settings.landiler_escrow_address.as_deref() else {
        return 0;
    };
    let Ok(escrow) = super::calls::parse_address("LANDILER_ESCROW_ADDRESS", escrow) else {
        tracing::error!(
            "reconcile: LANDILER_ESCROW_ADDRESS is not a valid address; reclaims released as dead are not sent again"
        );
        return 0;
    };
    let rows = match dead_reclaims(state, signer, pass_clock).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "reconcile: reading the reclaims released as dead failed; will retry next tick");
            return 0;
        }
    };

    let mut retried = 0u64;
    for row in rows {
        let call = match reclaim_call(&row, escrow) {
            Ok(call) => call,
            Err(why) => {
                tracing::error!(row_id = row.id, reason = %why, "reconcile: reclaim released as dead is not sent again; reconcile it manually");
                continue;
            }
        };
        match state.relayer_control.read().await {
            Ok(control) if control.enabled => {}
            Ok(_) => {
                tracing::warn!("reconcile: broadcasting is paused; reclaims released as dead wait");
                break;
            }
            Err(e) => {
                tracing::warn!(error = %e, "reconcile: relayer toggle unreadable; reclaims released as dead wait");
                break;
            }
        }
        // Every check that can refuse is above: once re-armed, the row is
        // left only through `send_recorded`, which records the transaction
        // or marks the row `error` again.
        let claimed_at = match rearm_dead_reclaim(&state.pool, &row).await {
            Ok(Some(claimed_at)) => claimed_at,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(row_id = row.id, error = %e, "reconcile: re-arming a reclaim released as dead failed; will retry next tick");
                continue;
            }
        };
        match recorded::send_recorded(
            &state.pool,
            signer,
            Ledger::EscrowActions,
            row.id,
            claimed_at,
            call,
        )
        .await
        {
            Ok(tx_hash) => {
                retried += 1;
                tracing::warn!(row_id = row.id, tx_hash = %tx_hash, "reconcile: reclaim released as dead sent again");
            }
            Err(e) => report_failed_retry(&state.pool, row.id, &e).await,
        }
    }
    retried
}

/// The due reclaims released as dead on the signer's chain, oldest first.
async fn dead_reclaims(
    state: &State,
    signer: &DirectSigner,
    pass_clock: NaiveDateTime,
) -> Result<Vec<DeadReclaim>, sqlx::Error> {
    let chain: i64 = crate::types::chain_id_column(signer.chain_id())?;
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, collection, token_id, escrow_address, updated_at \
         FROM shop.escrow_actions \
         WHERE {DEAD_RECLAIM} AND {RETRYABLE_RECLAIM} \
           AND chain_id = $3 AND updated_at < $4 \
         ORDER BY id LIMIT $5"
    )))
    .bind(MAX_RELEASED_RECLAIM_TXS)
    .bind(recorded::DEAD_RELEASE_MAX_AGE_DAYS)
    .bind(chain)
    .bind(due_before(pass_clock))
    .bind(DUE_BATCH)
    .fetch_all(&state.pool)
    .await
}

/// Logs a retry that did not send. A retry that failed before its record
/// left the row `error` with the released transactions it was re-armed
/// with, so [`RETRYABLE_RECLAIM`] no longer admits it: logged once, as an
/// error, for an operator.
async fn report_failed_retry(pool: &sqlx::PgPool, id: i64, error: &crate::evm::errors::ApiError) {
    let stopped: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
        "SELECT status = 'error' AND retry_released_count = cardinality(released_tx_hashes) \
         FROM shop.escrow_actions WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await;
    if let Ok(Some(true)) = stopped {
        tracing::error!(row_id = id, error = %error, "reconcile: reclaim released as dead failed again before its record; it is not sent again automatically (DATABASE.md, reclaims left in escrow)");
    } else {
        tracing::warn!(row_id = id, error = %error, "reconcile: reclaim released as dead not sent by this pass; a recorded transaction is re-sent by the sweep");
    }
}

/// The reclaim call the row describes, if it still names the configured
/// escrow.
fn reclaim_call(
    row: &DeadReclaim,
    escrow: alloy_primitives::Address,
) -> Result<super::calls::BrokerCall, String> {
    use super::calls::{build_reclaim, parse_address, parse_token_id};
    let (Some(collection), Some(token_id), Some(row_escrow)) = (
        row.collection.as_deref(),
        row.token_id.as_deref(),
        row.escrow_address.as_deref(),
    ) else {
        return Err("the row lacks its collection, token or escrow".into());
    };
    let row_escrow = parse_address("escrow", row_escrow).map_err(|e| e.to_string())?;
    if row_escrow != escrow {
        return Err(format!(
            "the row names escrow {row_escrow:#x}, not the configured {escrow:#x}"
        ));
    }
    let collection = parse_address("collection", collection).map_err(|e| e.to_string())?;
    let token_id = parse_token_id(token_id).map_err(|e| e.to_string())?;
    Ok(build_reclaim(escrow, collection, token_id))
}

/// Re-arms a reclaim released as dead for this pass to send, as a claim of
/// its key does: `error` to `pending`, with a new claim time that fences the
/// record and the failure mark of [`recorded::send_recorded`], and
/// `retry_released_count` set to its released transactions. Fenced on the
/// row still being `error` with nothing recorded and the `updated_at` this
/// pass read. Every write to the columns [`RETRYABLE_RECLAIM`] reads changes
/// `updated_at` too (a release appends a hash, a re-arm sets the count, a
/// restore removes a hash; the grant's `revoked` is final and `created_at`
/// never changes), so the row is still the one this pass admitted. Of two
/// overlapping passes, or a pass and the admin reclaim re-arming the same
/// key (fenced on `error` too), exactly one re-arms it; the others change
/// nothing. The claim time is the database's, returned by the statement.
pub(crate) async fn rearm_dead_reclaim(
    pool: &sqlx::PgPool,
    row: &DeadReclaim,
) -> Result<Option<NaiveDateTime>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE shop.escrow_actions SET status = 'pending', \
           retry_released_count = cardinality(released_tx_hashes), \
           updated_at = timezone('UTC', now()) \
         WHERE id = $1 AND status = 'error' AND tx_hash IS NULL AND updated_at = $2 \
         RETURNING updated_at",
    )
    .bind(row.id)
    .bind(row.updated_at)
    .fetch_optional(pool)
    .await
}

/// Settles the due `sent` rows of a one-leg ledger. A row recorded with its
/// signed bytes is first re-sent from them ([`recorded::recheck`]): one that
/// can never mine is released after two dead looks (for an escrow release,
/// with its usage grant put back to `active` so it is released again). Every
/// transition is fenced on the row still holding the transaction this pass
/// read, so an overlapping pass or a re-armed claim is never overwritten.
async fn reconcile_recorded_once(
    state: &State,
    signer: &DirectSigner,
    ledger: Ledger,
    pass_clock: NaiveDateTime,
) -> Result<u64, sqlx::Error> {
    let name = match ledger {
        Ledger::NameTransfers => "name_transfers",
        Ledger::EscrowActions => "escrow_actions",
    };
    let rows = receipt_batch(
        &state.pool,
        name,
        crate::types::chain_id_column(signer.chain_id())?,
        pass_clock,
    )
    .await?;

    let mut advanced = 0u64;
    for r in rows {
        let id: i64 = r.get("id");
        let hash: Option<String> = r.get("tx_hash");
        let raw: Option<String> = r.get("signed_tx");
        let Some(hash) = hash else { continue };
        if let Some(raw) = raw.as_deref() {
            match recorded::recheck(&state.pool, signer, ledger, id, &hash, raw).await {
                Ok(Recheck::Alive) => {}
                Ok(Recheck::Released) => {
                    advanced += 1;
                    continue;
                }
                Ok(look) => {
                    tracing::warn!(ledger = name, row_id = id, tx_hash = %hash, ?look, "reconcile: recorded transaction not settled this pass");
                    continue;
                }
                Err(e) => {
                    tracing::warn!(ledger = name, row_id = id, tx_hash = %hash, error = %e, "reconcile: re-send of the recorded transaction failed; will retry next tick");
                    continue;
                }
            }
        }
        let outcome = match signer.await_receipt(&hash).await {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(ledger = name, row_id = id, error = %e, "reconcile: receipt poll failed; will retry next tick");
                continue;
            }
        };
        let new_status = match outcome {
            ReceiptOutcome::Confirmed => "confirmed",
            ReceiptOutcome::Reverted => "reverted",
            ReceiptOutcome::Pending => continue,
        };
        if recorded::settle(&state.pool, ledger, id, &hash, new_status).await? {
            advanced += 1;
            tracing::info!(ledger = name, row_id = id, to = %new_status, tx_hash = %hash, "reconcile: settled from receipt");
        }
    }
    Ok(advanced)
}

/// One pass of the `broker-reconcile` job: the Polygon signer settles buys
/// and escrow actions, the Ethereum signer settles NAME buys and transfers.
pub async fn run_pass(state: &Arc<State>, ctx: &JobContext) -> anyhow::Result<()> {
    let pass_clock = now();
    let mut advanced = 0u64;
    if let Some(signer) = state.transaction.direct_signer() {
        advanced += reconcile_once(state, signer, pass_clock).await?;
        advanced += reconcile_escrow_actions_once(state, signer, pass_clock).await?;
    }
    if let Some(signer) = state.eth_signer.as_ref() {
        advanced += reconcile_once(state, signer, pass_clock).await?;
        advanced += reconcile_name_transfers_once(state, signer, pass_clock).await?;
    }
    if advanced > 0 {
        tracing::info!(advanced, "broker reconcile pass");
    }
    ctx.progress(format!("advanced {advanced} rows"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn receipt_sweeps_resume_and_retry_a_blocked_prefix() {
        let Some(db) = crate::test_db::OwnDatabase::create("receipt_sweeps").await else {
            return;
        };
        let clock = chrono::Utc::now().naive_utc();
        for (ledger, insert) in [
            (
                "broker_purchases",
                "INSERT INTO shop.broker_purchases (collection, escrow_address, price_wei, chain_id, mode, updated_at) SELECT '0x00', '0x00', 0, 137, 'primary', timezone('UTC', now()) - interval '1 hour' FROM generate_series(1, 101)",
            ),
            (
                "name_transfers",
                "INSERT INTO shop.name_transfers (idempotency_key, registrar, token_id, from_address, to_address, chain_id, status, updated_at) SELECT 'transfer-' || n, '0x00', n::text, '0x00', '0x00', 137, 'sent', timezone('UTC', now()) - interval '1 hour' FROM generate_series(1, 101) n",
            ),
            (
                "escrow_actions",
                "INSERT INTO shop.escrow_actions (action, chain_id, tx_hash, updated_at) SELECT 'release', 137, 'pending-' || n, timezone('UTC', now()) - interval '1 hour' FROM generate_series(1, 101) n",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(insert))
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE shop.{ledger} SET tx_hash = 'ready' WHERE id = 101"
            )))
            .execute(&db.pool)
            .await
            .unwrap();
            let first = receipt_batch(&db.pool, ledger, 137, clock).await.unwrap();
            assert_eq!(first.len(), 100);
            // Simulate a crash after selection: no outcome is written. A fresh
            // call reads persisted progress and reaches the ready tail.
            let tail = receipt_batch(&db.pool, ledger, 137, clock).await.unwrap();
            assert_eq!(tail.len(), 1);
            assert_eq!(tail[0].get::<String, _>("tx_hash"), "ready");
            assert!(
                receipt_batch(&db.pool, ledger, 1, clock)
                    .await
                    .unwrap()
                    .is_empty()
            );
            let retry = receipt_batch(&db.pool, ledger, 137, clock).await.unwrap();
            assert_eq!(retry[0].get::<i64, _>("id"), 1);
            // Temporarily make a prefix row ineligible; it is rediscovered
            // after becoming due again, without changing its durable identity.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE shop.{ledger} SET updated_at = $1 WHERE id = 1"
            )))
            .bind(clock)
            .execute(&db.pool)
            .await
            .unwrap();
            assert_eq!(
                receipt_batch(&db.pool, ledger, 137, clock).await.unwrap()[0].get::<i64, _>("id"),
                101
            );
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE shop.{ledger} SET updated_at = $1 WHERE id = 1"
            )))
            .bind(clock - chrono::Duration::hours(1))
            .execute(&db.pool)
            .await
            .unwrap();
            assert_eq!(
                receipt_batch(&db.pool, ledger, 137, clock).await.unwrap()[0].get::<i64, _>("id"),
                1
            );
        }
        db.drop().await;
    }

    #[test]
    fn status_transitions_are_correct() {
        use PurchaseMode::{Primary, Secondary};
        assert_eq!(
            next_broker_status("sent", Secondary, ReceiptOutcome::Confirmed),
            Some("bought")
        );
        assert_eq!(
            next_broker_status("sent", Primary, ReceiptOutcome::Reverted),
            Some("reverted")
        );
        assert_eq!(
            next_broker_status("forwarding", Primary, ReceiptOutcome::Confirmed),
            Some("confirmed")
        );
        assert_eq!(
            next_broker_status("forwarding", Secondary, ReceiptOutcome::Reverted),
            Some("reverted")
        );
        assert_eq!(
            next_broker_status("sent", Primary, ReceiptOutcome::Pending),
            None
        );
        assert_eq!(
            next_broker_status("forwarding", Secondary, ReceiptOutcome::Pending),
            None
        );
        assert_eq!(
            next_broker_status("confirmed", Secondary, ReceiptOutcome::Confirmed),
            None
        );
        assert_eq!(
            next_broker_status("bought", Primary, ReceiptOutcome::Confirmed),
            None
        );
    }

    #[test]
    fn name_modes_confirm_straight_from_sent() {
        use PurchaseMode::{NameMint, NameSecondary};
        assert_eq!(
            next_broker_status("sent", NameMint, ReceiptOutcome::Confirmed),
            Some("confirmed")
        );
        assert_eq!(
            next_broker_status("sent", NameSecondary, ReceiptOutcome::Confirmed),
            Some("confirmed")
        );
        assert_eq!(
            next_broker_status("sent", NameMint, ReceiptOutcome::Reverted),
            Some("reverted")
        );
        assert_eq!(
            next_broker_status("sent", NameSecondary, ReceiptOutcome::Pending),
            None
        );
    }

    #[test]
    fn pollable_hash_picks_the_right_tx() {
        assert_eq!(
            pollable_hash("sent", Some("0xbuy"), Some("0xfwd")),
            Some("0xbuy".to_string())
        );
        assert_eq!(
            pollable_hash("forwarding", Some("0xbuy"), Some("0xfwd")),
            Some("0xfwd".to_string())
        );
        assert_eq!(pollable_hash("sent", None, Some("0xfwd")), None);
        assert_eq!(pollable_hash("bought", Some("0xbuy"), None), None);
    }

    #[test]
    fn the_due_set_is_two_minutes_behind_the_pass_clock() {
        let clock = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        assert_eq!((clock - due_before(clock)).num_seconds(), 120);
    }
}
