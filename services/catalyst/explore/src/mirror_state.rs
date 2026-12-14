//! Cursor and pass markers for the upstream mirrors (`explore.mirror_state`).
//!
//! A mirror pass pages through an upstream catalogue. Each page persists the
//! next offset, so a process killed mid-pass resumes at that page with the
//! same `pass_started_at` (the sweep cutoff and the unlisted check derive from
//! it). Finishing a pass clears the cursor and, only when every page fetched
//! and every row upserted, advances `last_complete_pass_at`: that timestamp
//! and its lag are what `/api/status` reports as the catalogue's freshness.
//!
//! The cursor does not record whether the interrupted run skipped a page or a
//! row, so the fail-open legs (events, worlds) finish a resumed pass
//! incomplete: it neither advances `last_complete_pass_at` nor sweeps, and the
//! next fresh pass restores the marker. A mirror whose first pass is
//! interrupted therefore stays without a complete pass, and the copies gate
//! keeps its catalogue unavailable, for one more interval. The strict places
//! leg never skips a page or row before advancing the cursor, so its resumed
//! pass can complete.
//!
//! A restart does not repeat a pass ([`scheduled`]): while a mirror's last
//! pass completed from the same source less than an interval ago and no pass
//! is in flight, its job runs none and waits out the rest of the interval
//! ([`deferral`]). The catalogue is then as fresh as for a process that never
//! restarted, and a deploy no longer pages through the whole upstream
//! listing and rewrites every row. A pass in flight still resumes at once,
//! and after an incomplete pass (a fail-open leg's failed or resumed pass) a
//! new process still passes at once, as every start did before.

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgPool};

use crate::jobs::Fence;

/// Where a pass starts: fresh at offset 0, or resumed from a persisted cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassStart {
    pub started_at: DateTime<Utc>,
    pub offset: i64,
    pub rows: i64,
    pub resumed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PassEnd {
    pub complete: bool,
    pub rows: i64,
    pub swept: i64,
    pub error: Option<String>,
}

/// One mirror's state as `/api/status` reports it.
#[derive(Debug, Clone, Serialize)]
pub struct MirrorStatus {
    pub mirror: String,
    pub source_url: String,
    /// A pass is running (or was interrupted) and will resume from this offset.
    pub in_flight_offset: Option<i64>,
    pub pass_started_at: Option<DateTime<Utc>>,
    pub last_pass_at: Option<DateTime<Utc>>,
    pub last_pass_complete: Option<bool>,
    pub last_pass_rows: Option<i64>,
    pub last_pass_swept: Option<i64>,
    pub last_complete_pass_at: Option<DateTime<Utc>>,
    pub last_complete_pass_rows: Option<i64>,
    /// Seconds since the last complete pass; `None` when there was none yet.
    pub lag_secs: Option<i64>,
    pub last_error: Option<String>,
}

fn utc(naive: Option<NaiveDateTime>) -> Option<DateTime<Utc>> {
    naive.map(|n| n.and_utc())
}

/// Reads the persisted cursor; resumes when one is in flight for the same
/// source, otherwise records a fresh pass at offset 0.
pub async fn begin_pass(pool: &PgPool, mirror: &str, source_url: &str) -> sqlx::Result<PassStart> {
    let row: Option<(Option<NaiveDateTime>, Option<i64>, i64, String)> = sqlx::query_as(
        "SELECT pass_started_at, next_offset, pass_rows, source_url \
         FROM explore.mirror_state WHERE mirror = $1",
    )
    .bind(mirror)
    .fetch_optional(pool)
    .await?;
    if let Some((Some(started_at), Some(offset), rows, source)) = row
        && source == source_url
    {
        return Ok(PassStart {
            started_at: started_at.and_utc(),
            offset,
            rows,
            resumed: true,
        });
    }
    let started_at = Utc::now();
    sqlx::query(
        "INSERT INTO explore.mirror_state (mirror, source_url, pass_started_at, next_offset, pass_rows, updated_at) \
         VALUES ($1, $2, $3, 0, 0, timezone('UTC', now())) \
         ON CONFLICT (mirror) DO UPDATE SET \
           source_url = EXCLUDED.source_url, pass_started_at = EXCLUDED.pass_started_at, \
           next_offset = 0, pass_rows = 0, updated_at = timezone('UTC', now())",
    )
    .bind(mirror)
    .bind(source_url)
    .bind(started_at.naive_utc())
    .execute(pool)
    .await?;
    Ok(PassStart {
        started_at,
        offset: 0,
        rows: 0,
        resumed: false,
    })
}

/// Persists the cursor after a page landed.
pub async fn advance<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    mirror: &str,
    next_offset: i64,
    rows: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE explore.mirror_state SET next_offset = $2, pass_rows = $3, updated_at = timezone('UTC', now()) \
         WHERE mirror = $1",
    )
    .bind(mirror)
    .bind(next_offset)
    .bind(rows)
    .execute(pool)
    .await?;
    Ok(())
}

/// Clears the cursor and records the outcome; a complete pass moves
/// `last_complete_pass_at`.
pub async fn finish_pass<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    mirror: &str,
    end: &PassEnd,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE explore.mirror_state SET \
           next_offset = NULL, pass_rows = 0, \
           last_pass_at = timezone('UTC', now()), last_pass_complete = $2, \
           last_pass_rows = $3, last_pass_swept = $4, last_error = $5, \
           last_complete_pass_at = CASE WHEN $2 THEN timezone('UTC', now()) ELSE last_complete_pass_at END, \
           last_complete_pass_rows = CASE WHEN $2 THEN $3 ELSE last_complete_pass_rows END, \
           updated_at = timezone('UTC', now()) \
         WHERE mirror = $1",
    )
    .bind(mirror)
    .bind(end.complete)
    .bind(end.rows)
    .bind(end.swept)
    .bind(&end.error)
    .execute(pool)
    .await?;
    Ok(())
}

/// The age in milliseconds of `mirror`'s last pass, on the database clock
/// that wrote `last_pass_at` (a UTC `timestamp`, so `now()` is read in UTC
/// too), when that pass completed from `$2` and no pass is in flight; no row
/// otherwise.
const DEFERRABLE_PASS_AGE_SQL: &str = "\
SELECT (extract(epoch FROM timezone('UTC', now()) - last_pass_at) * 1000)::bigint
FROM explore.mirror_state
WHERE mirror = $1 AND source_url = $2 AND next_offset IS NULL
  AND last_pass_complete IS TRUE AND last_pass_at IS NOT NULL";

/// How long `mirror`'s next pass may wait: the rest of `interval` since its
/// last pass, when that pass completed from `source_url` and none is in
/// flight. `None`, pass now: no pass yet, a cursor in flight (the interrupted
/// pass resumes), another source, an incomplete last pass, or one an
/// interval old.
pub async fn deferral(
    pool: &PgPool,
    mirror: &str,
    source_url: &str,
    interval: Duration,
) -> sqlx::Result<Option<Duration>> {
    let age_ms: Option<i64> = sqlx::query_scalar(DEFERRABLE_PASS_AGE_SQL)
        .bind(mirror)
        .bind(source_url)
        .fetch_optional(pool)
        .await?;
    Ok(age_ms.and_then(|age| rest_of_interval(age, interval)))
}

/// The rest of `interval` after a pass `age_ms` old; `None` once it is due.
/// A negative age (the database clock stepped back, a failover) is due too,
/// so deferrals never chain until the clock catches up: a rare extra pass
/// costs less than that stall.
fn rest_of_interval(age_ms: i64, interval: Duration) -> Option<Duration> {
    let age = Duration::from_millis(u64::try_from(age_ms).ok()?);
    interval.checked_sub(age).filter(|rest| !rest.is_zero())
}

/// What a mirror job's run did ([`scheduled`]).
#[derive(Debug)]
pub enum Scheduled<T> {
    /// The last pass is younger than the interval: nothing was read or
    /// written, and the next run is due after this wait.
    Deferred(Duration),
    /// The pass ran, with its outcome.
    Ran(T),
}

/// Runs `pass` unless [`deferral`] finds `mirror`'s last complete pass from
/// `source_url` younger than `interval`. Then it runs nothing (no read of
/// the upstream, no write) and answers the rest of the interval.
pub async fn scheduled<T, F, Fut>(
    pool: &PgPool,
    mirror: &str,
    source_url: &str,
    interval: Duration,
    pass: F,
) -> anyhow::Result<Scheduled<T>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = anyhow::Result<T>>,
{
    if let Some(wait) = deferral(pool, mirror, source_url, interval).await? {
        tracing::info!(
            mirror,
            wait_s = wait.as_secs(),
            "mirror pass deferred: a complete pass ran within the interval"
        );
        return Ok(Scheduled::Deferred(wait));
    }
    pass().await.map(Scheduled::Ran)
}

/// The job progress line of a deferred run.
pub fn deferred_progress(wait: Duration) -> String {
    format!(
        "deferred: a complete pass ran within the interval; next run in {} s",
        wait.as_secs()
    )
}

/// When `mirror` last completed a pass; `None` before the first.
pub async fn last_complete_pass(
    pool: &PgPool,
    mirror: &str,
) -> sqlx::Result<Option<NaiveDateTime>> {
    Ok(sqlx::query_scalar(
        "SELECT last_complete_pass_at FROM explore.mirror_state WHERE mirror = $1",
    )
    .bind(mirror)
    .fetch_optional(pool)
    .await?
    .flatten())
}

/// Whether `mirror`'s rows were adopted as this node's ([`claim_adoption`]).
pub async fn adopted(pool: &PgPool, mirror: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT adopted_at IS NOT NULL FROM explore.mirror_state WHERE mirror = $1",
    )
    .bind(mirror)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false))
}

/// Records a failure without clearing the cursor, so the next run resumes.
pub async fn record_error(pool: &PgPool, mirror: &str, error: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE explore.mirror_state SET last_error = $2, updated_at = timezone('UTC', now()) WHERE mirror = $1",
    )
    .bind(mirror)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether `mirror`'s rows were adopted, read inside `tx` with the mirror's
/// row locked against [`claim_adoption`] until `tx` ends: a write that follows
/// in `tx` commits before an adoption that has not claimed yet, whose
/// statement then sees it.
pub(crate) async fn adopted_locked(tx: &mut PgConnection, mirror: &str) -> sqlx::Result<bool> {
    let adopted: Option<bool> = sqlx::query_scalar(
        "SELECT adopted_at IS NOT NULL FROM explore.mirror_state WHERE mirror = $1 FOR SHARE",
    )
    .bind(mirror)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(adopted.unwrap_or(false))
}

/// Claims the one-time adoption of `mirror`'s rows inside `tx`, recorded
/// on the mirror's row (one of its own when the mirror never ran): `true`
/// the first time, with the row locked until `tx` ends, `false` once recorded.
pub async fn claim_adoption(tx: &mut PgConnection, mirror: &str) -> sqlx::Result<bool> {
    let claimed: Option<String> = sqlx::query_scalar(
        "INSERT INTO explore.mirror_state AS m (mirror, source_url, adopted_at, updated_at) \
         VALUES ($1, '', timezone('UTC', now()), timezone('UTC', now())) \
         ON CONFLICT (mirror) DO UPDATE SET \
           adopted_at = EXCLUDED.adopted_at, updated_at = EXCLUDED.updated_at \
         WHERE m.adopted_at IS NULL \
         RETURNING mirror",
    )
    .bind(mirror)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(claimed.is_some())
}

type StatusRow = (
    String,
    String,
    Option<NaiveDateTime>,
    Option<i64>,
    Option<NaiveDateTime>,
    Option<bool>,
    Option<i64>,
    Option<i64>,
    Option<NaiveDateTime>,
    Option<i64>,
    Option<String>,
);

/// Every mirror that has a source; the row an adoption alone created on a
/// node whose mirror never ran is not one.
pub async fn status(pool: &PgPool) -> sqlx::Result<Vec<MirrorStatus>> {
    let rows: Vec<StatusRow> = sqlx::query_as(
        "SELECT mirror, source_url, pass_started_at, next_offset, last_pass_at, last_pass_complete, \
                last_pass_rows, last_pass_swept, last_complete_pass_at, last_complete_pass_rows, last_error \
         FROM explore.mirror_state WHERE source_url <> '' ORDER BY mirror",
    )
    .fetch_all(pool)
    .await?;
    let now = Utc::now();
    Ok(rows
        .into_iter()
        .map(
            |(
                mirror,
                source_url,
                pass_started_at,
                next_offset,
                last_pass_at,
                last_pass_complete,
                last_pass_rows,
                last_pass_swept,
                last_complete_pass_at,
                last_complete_pass_rows,
                last_error,
            )| {
                let last_complete_pass_at = utc(last_complete_pass_at);
                MirrorStatus {
                    mirror,
                    source_url,
                    in_flight_offset: next_offset,
                    pass_started_at: utc(pass_started_at),
                    last_pass_at: utc(last_pass_at),
                    last_pass_complete,
                    last_pass_rows,
                    last_pass_swept,
                    last_complete_pass_at,
                    last_complete_pass_rows,
                    lag_secs: last_complete_pass_at.map(|t| (now - t).num_seconds()),
                    last_error,
                }
            },
        )
        .collect())
}

/// [`Fence::check`] as the last statement of a mirror's transaction; nothing
/// to check for a pass that runs without a lease.
pub(crate) async fn check_fence(
    fence: Option<&Fence>,
    tx: &mut PgConnection,
) -> anyhow::Result<()> {
    if let Some(fence) = fence {
        fence.check(tx).await?;
    }
    Ok(())
}

/// Whether `err` is a write another acquisition of the lease fenced: the pass
/// is stale and ends, where any other failure costs it one page or one row.
pub(crate) fn fenced(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<crate::jobs::FenceError>()
            .is_some_and(crate::jobs::FenceError::is_fenced)
    })
}

/// [`advance`], committed only while `fence` is the lease's latest claim: a
/// pass another process replaced leaves the cursor that process resumes from.
pub async fn advance_fenced(
    pool: &PgPool,
    fence: Option<&Fence>,
    mirror: &str,
    next_offset: i64,
    rows: i64,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    advance(&mut *tx, mirror, next_offset, rows).await?;
    check_fence(fence, &mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// [`finish_pass`], committed only while `fence` is the lease's latest claim.
pub async fn finish_pass_fenced(
    pool: &PgPool,
    fence: Option<&Fence>,
    mirror: &str,
    end: &PassEnd,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    finish_pass(&mut *tx, mirror, end).await?;
    check_fence(fence, &mut tx).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn a_pass_waits_out_only_the_rest_of_the_interval() {
        assert_eq!(
            rest_of_interval(20 * 60 * 1000, HOUR),
            Some(Duration::from_secs(40 * 60))
        );
        assert_eq!(
            rest_of_interval(1, HOUR),
            Some(HOUR - Duration::from_millis(1))
        );
        assert_eq!(
            rest_of_interval(3_600_000, HOUR),
            None,
            "due at the interval"
        );
        assert_eq!(rest_of_interval(7_200_000, HOUR), None, "and past it");
    }

    #[test]
    fn a_clock_stepped_back_passes_at_once() {
        assert_eq!(rest_of_interval(0, HOUR), Some(HOUR));
        assert_eq!(rest_of_interval(-1, HOUR), None);
        assert_eq!(rest_of_interval(-5_000, HOUR), None);
        assert_eq!(rest_of_interval(i64::MIN, HOUR), None);
    }
}
