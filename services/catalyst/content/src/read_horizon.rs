//! The instant a read of `content.deployments` ordered by `local_timestamp` is
//! complete as of.
//!
//! A deployment's `local_timestamp` is its transaction's `now()`, the start of
//! that transaction, fixed before the writer waits on the store lock and the
//! pointer locks. Writers on several processes therefore commit out of
//! timestamp order: a row can become visible after rows stamped later than it.
//! A reader that serves every visible row and is then paged past by timestamp
//! can lose such a row for good. The horizon is the start of the oldest
//! transaction that may still commit a row: every row the read cannot see is
//! stamped at or after it, so rows stamped before it form a complete prefix.
//!
//! Read it in its own statement, before the read it bounds. As part of the
//! same statement the read's snapshot would come first, and a transaction
//! committing between the snapshot and the `pg_stat_activity` read would be
//! missed by both.
//!
//! `pg_stat_activity` shows `xact_start` only for sessions of the reading role
//! (or to a role with `pg_read_all_stats`); every writer of
//! `content.deployments` runs as the shared pool's role.

use std::time::Duration;

use sqlx::PgPool;

use crate::shared::casts::ApproxF64;
use crate::storage::gc::STORE_LOCK_KEY;

/// Which open transactions hold the horizon back.
#[derive(Debug, Clone, Copy)]
pub enum Scope {
    /// Every transaction open on the database, with no bound on the lag.
    AnyTransaction,
    /// Transactions that may still commit a `content.deployments` row (any
    /// younger than `grace`, see [`WRITER_GRACE`]), the lag bounded by
    /// `max_lag` ([`MAX_WRITER_LAG`]): see [`writer_horizon`].
    DeploymentWriters { grace: Duration, max_lag: Duration },
}

/// A transaction younger than this counts as a possible writer whatever locks
/// it holds. A writer requests the store lock's shared side within two
/// statements of `BEGIN` (`SET LOCAL lock_timeout`, then the lock), and the
/// pool's `idle_in_transaction_session_timeout` (30 s) ends a session that
/// sits between statements longer than that, so a writer is younger than 60 s
/// until its lock request shows in `pg_locks`. Before that request nothing
/// tells a writer apart (one pool and role for every area, no
/// `application_name`, a last statement of `BEGIN` or `SET LOCAL`), so every
/// young transaction counts, and the feed trails by up to this much while one
/// is open.
pub const WRITER_GRACE: Duration = Duration::from_secs(120);

/// The furthest the writer horizon trails the database clock. A writer open
/// longer than this is passed: its rows can then be skipped by a reader that
/// pages by timestamp. Every writer statement runs under the pool's 60 s
/// `statement_timeout`, so a transaction this old is stuck, not slow.
pub const MAX_WRITER_LAG: Duration = Duration::from_secs(600);

/// The horizon in epoch milliseconds, a millisecond before the oldest counted
/// transaction's start (the column carries microseconds, the wire
/// milliseconds), or before now with none open. `lag_ms` is how far it trails
/// the database clock; `clamped` is set when [`MAX_WRITER_LAG`] cut it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Horizon {
    pub ms: i64,
    pub lag_ms: i64,
    pub clamped: bool,
}

/// The transactions [`Scope::DeploymentWriters`] counts: younger than the
/// grace, or holding or awaiting the store lock's shared side (taken by every
/// writer of a row that names a blob, before it checks the blob is stored), or
/// holding `RowExclusiveLock` on `content.deployments` (any writer of the
/// table, once it has written).
const WRITER_FILTER: &str = "a.backend_type = 'client backend' AND (
           a.xact_start > now() - make_interval(secs => $1)
           OR a.pid IN (
               SELECT l.pid FROM pg_locks l
               WHERE ((l.locktype = 'advisory' AND l.mode = 'ShareLock' AND l.objsubid = 1
                       AND (l.classid::bigint << 32 | l.objid::bigint) = $2)
                   OR (l.locktype = 'relation' AND l.mode = 'RowExclusiveLock'
                       AND l.relation = 'content.deployments'::regclass))))";

fn horizon_sql(scope: Scope) -> String {
    let (filter, floor) = match scope {
        Scope::AnyTransaction => ("TRUE", "NULL"),
        Scope::DeploymentWriters { .. } => (WRITER_FILTER, "now() - make_interval(secs => $3)"),
    };
    format!(
        "WITH oldest AS (
             SELECT LEAST(now(), min(a.xact_start)) AS start
             FROM pg_stat_activity a
             WHERE a.datname = current_database()
               AND a.pid <> pg_backend_pid()
               AND a.xact_start IS NOT NULL
               AND {filter}),
         bounded AS (SELECT GREATEST(start, {floor}) AS horizon, start FROM oldest)
         SELECT floor(EXTRACT(EPOCH FROM horizon) * 1000)::bigint,
                floor(EXTRACT(EPOCH FROM now() - horizon) * 1000)::bigint,
                horizon > start
         FROM bounded"
    )
}

/// The horizon for `scope`. [`Scope::AnyTransaction`] counts every open
/// transaction, so any long one (a job, a migration, a session left idle in a
/// transaction) holds it back for as long as it runs.
pub async fn read_horizon(pool: &PgPool, scope: Scope) -> Result<Horizon, sqlx::Error> {
    let sql = horizon_sql(scope);
    let mut query = sqlx::query_as::<_, (i64, i64, bool)>(sqlx::AssertSqlSafe(sql));
    if let Scope::DeploymentWriters { grace, max_lag } = scope {
        query = query
            .bind(grace.as_secs_f64())
            .bind(STORE_LOCK_KEY)
            .bind(max_lag.as_secs_f64());
    }
    let (ms, lag_ms, clamped) = query.fetch_one(pool).await?;
    Ok(Horizon {
        ms: ms - 1,
        lag_ms: lag_ms + 1,
        clamped,
    })
}

/// [`Scope::DeploymentWriters`]: the horizon a `/pointer-changes` page is cut
/// at. The pool is shared with every other area's jobs, some of which keep a
/// transaction open for many minutes; counting only transactions that may
/// still write a deployment keeps those from holding the feed back.
///
/// Sets `content_pointer_changes_horizon_lag_seconds`, and warns (at most once
/// a minute) when a writer holds the horizon past [`WRITER_GRACE`] or the
/// horizon was cut at [`MAX_WRITER_LAG`].
pub async fn writer_horizon(pool: &PgPool) -> Result<Horizon, sqlx::Error> {
    let horizon = read_horizon(
        pool,
        Scope::DeploymentWriters {
            grace: WRITER_GRACE,
            max_lag: MAX_WRITER_LAG,
        },
    )
    .await?;
    crate::metrics::POINTER_CHANGES_HORIZON_LAG
        .handle([])
        .set(horizon.lag_ms.approx_f64() / 1000.0);
    let grace_ms = i64::try_from(WRITER_GRACE.as_millis()).unwrap_or(i64::MAX);
    if (horizon.clamped || horizon.lag_ms > grace_ms) && warn_due() {
        tracing::warn!(
            lag_ms = horizon.lag_ms,
            clamped = horizon.clamped,
            "a transaction that may write content.deployments holds the /pointer-changes horizon back"
        );
    }
    Ok(horizon)
}

/// Whether a minute passed since the last lag warning (and records this one).
fn warn_due() -> bool {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let Ok(mut last) = LAST.lock() else {
        return true;
    };
    let now = std::time::Instant::now();
    if last.is_some_and(|at| now.duration_since(at) < Duration::from_secs(60)) {
        return false;
    }
    *last = Some(now);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_transaction_scope_has_no_filter_or_floor() {
        let sql = horizon_sql(Scope::AnyTransaction);
        assert!(sql.contains("AND TRUE)"), "{sql}");
        assert!(sql.contains("GREATEST(start, NULL)"), "{sql}");
        assert!(!sql.contains('$'), "{sql}");
    }

    const WRITERS: Scope = Scope::DeploymentWriters {
        grace: WRITER_GRACE,
        max_lag: MAX_WRITER_LAG,
    };

    #[test]
    fn writer_scope_counts_young_transactions_and_lock_holders() {
        let sql = horizon_sql(WRITERS);
        for part in [
            "make_interval(secs => $1)",
            "= $2",
            "'content.deployments'::regclass",
            "GREATEST(start, now() - make_interval(secs => $3))",
        ] {
            assert!(sql.contains(part), "{part} missing from {sql}");
        }
        const { assert!(WRITER_GRACE.as_secs() < MAX_WRITER_LAG.as_secs()) };
    }

    /// A transaction opened on `pool` (its `BEGIN` sent, so `xact_start` is set),
    /// and its start in epoch milliseconds: its own `now()`, the `xact_start`
    /// the horizon reads. The horizon of a scope this transaction holds is
    /// therefore exactly a millisecond before it, however long the pool took
    /// to hand out a connection.
    async fn open(pool: &PgPool) -> (sqlx::Transaction<'static, sqlx::Postgres>, i64) {
        let mut tx = pool.begin().await.unwrap();
        let start = sqlx::query_scalar("SELECT floor(EXTRACT(EPOCH FROM now()) * 1000)::bigint")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        (tx, start)
    }

    /// Needs Postgres (an isolated database, so no other test's transaction
    /// moves the horizon). Past the grace, a transaction holding no writer lock
    /// stops counting for the writer scope but still counts for the
    /// any-transaction one; a transaction holding the store lock's shared side
    /// counts until `max_lag`, where the horizon is cut.
    #[tokio::test]
    async fn the_writer_scope_passes_old_unrelated_transactions_and_waits_for_writers() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return;
        };
        let scope = |max_lag_secs| Scope::DeploymentWriters {
            grace: Duration::from_millis(500),
            max_lag: Duration::from_secs(max_lag_secs),
        };

        let (unrelated, before) = open(&pool).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let any = read_horizon(&pool, Scope::AnyTransaction).await.unwrap();
        // any transaction counts, an autovacuum worker's too, so an older one may hold it further back
        assert!(any.ms < before, "{any:?} from {before}");
        assert!(any.lag_ms >= 750, "{any:?}");
        assert!(!any.clamped);
        let writers = read_horizon(&pool, scope(60)).await.unwrap();
        assert!(
            writers.lag_ms < 500,
            "past the grace it is passed: {writers:?}"
        );
        assert!(!writers.clamped);

        let (mut writer, started) = open(&pool).await;
        crate::storage::gc::lock_store_shared(&mut writer)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        let held = read_horizon(&pool, scope(60)).await.unwrap();
        assert!(
            held.ms == started - 1 && held.lag_ms >= 750,
            "the store lock holder holds it: {held:?} from {started}"
        );
        assert!(!held.clamped);

        tokio::time::sleep(Duration::from_millis(500)).await;
        let cut = read_horizon(&pool, scope(1)).await.unwrap();
        assert!(cut.clamped, "{cut:?}");
        assert!((1000..1100).contains(&cut.lag_ms), "{cut:?}");

        writer.rollback().await.unwrap();
        unrelated.rollback().await.unwrap();
        let free = read_horizon(&pool, scope(60)).await.unwrap();
        assert!(free.lag_ms < 500, "{free:?}");
    }

    /// Needs Postgres. A transaction that has written `content.deployments`
    /// counts past the grace without the store lock.
    #[tokio::test]
    async fn a_deployments_writer_without_the_store_lock_counts() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return;
        };
        let (mut writer, _) = open(&pool).await;
        sqlx::query(
            "INSERT INTO content.deployments
                (deployer_address, version, entity_type, entity_id, entity_timestamp,
                 entity_pointers, local_timestamp, auth_chain)
             VALUES ('0x0', 'v3', 'scene', 'test-horizon-writer', now(), ARRAY['0,0'], now(), '[]')",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        let held = read_horizon(
            &pool,
            Scope::DeploymentWriters {
                grace: Duration::from_millis(500),
                max_lag: Duration::from_secs(60),
            },
        )
        .await
        .unwrap();
        assert!(held.lag_ms >= 750, "{held:?}");
        writer.rollback().await.unwrap();
    }

    /// Needs Postgres. Within the grace a transaction counts with no lock at
    /// all: a writer between `BEGIN` and its store lock request looks like
    /// that.
    #[tokio::test]
    async fn a_young_transaction_without_locks_holds_the_horizon() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return;
        };
        let (young, before) = open(&pool).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let held = read_horizon(&pool, WRITERS).await.unwrap();
        assert!(
            held.ms == before - 1 && held.lag_ms >= 350,
            "{held:?} from {before}"
        );
        assert!(!held.clamped);
        young.rollback().await.unwrap();
    }

    /// Needs Postgres. A writer queued behind an unlink batch (its store lock
    /// request not yet granted) counts past the grace; the batch itself,
    /// holding the exclusive side, does not.
    #[tokio::test]
    async fn a_writer_waiting_for_the_store_lock_counts() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return;
        };
        let batch = crate::storage::gc::lock_store_exclusive(&pool)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (mut writer, started) = open(&pool).await;
        let waiting = tokio::spawn(async move {
            crate::storage::gc::lock_store_shared(&mut writer)
                .await
                .unwrap();
            writer
        });
        for _ in 0..50 {
            if !crate::tests::support::store_lock_waiters(&pool, "ShareLock")
                .await
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            crate::tests::support::store_lock_waiters(&pool, "ShareLock")
                .await
                .len(),
            1,
            "the writer queues behind the batch"
        );
        tokio::time::sleep(Duration::from_millis(800)).await;
        let held = read_horizon(
            &pool,
            Scope::DeploymentWriters {
                grace: Duration::from_millis(500),
                max_lag: Duration::from_secs(60),
            },
        )
        .await
        .unwrap();
        assert!(
            held.ms == started - 1 && held.lag_ms >= 750,
            "the waiting writer holds it, the batch does not: {held:?} from {started}"
        );

        batch.rollback().await.unwrap();
        waiting.await.unwrap().rollback().await.unwrap();
    }
}
