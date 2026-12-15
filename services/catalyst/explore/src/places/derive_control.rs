//! Rebuilds on demand: an operator asks for a full derive pass now, or for one
//! world's listing. Any process accepts the request while some process can
//! run it (the console refuses it otherwise); the process holding the
//! `places-derive` lease runs it.
//!
//! A full pass: a request raises `requested_generation` in the one row of
//! `explore.place_derive_control`. The job reads the row every
//! [`POLL_INTERVAL`] and brings its next full pass forward for a generation no
//! pass of this run has started for. Every full pass, the interval's included,
//! reads the generation before it starts and, when it succeeds, acknowledges
//! that generation and no later one: a request made during a pass waits for
//! the pass after it. The acknowledgement commits only under the job's
//! current lease. A row that cannot be read or written leaves the request
//! pending and never stops the interval's passes. A requested pass starts no
//! sooner than [`request_gap`] after the previous full pass ended, so a
//! script that asks in a loop does not keep passes running back to back.
//!
//! After a failure no request brings a pass forward
//! (`docs/adr/2026-12-01-fleet-operator-controls.md`, as for snapshot
//! requests): a failed pass, or a pass whose acknowledgement failed,
//! acknowledges nothing, and the requests pending then or made later wait for
//! the pass the job itself schedules next (its failure back-off, or its
//! interval after a failed acknowledgement). A failing pass is therefore never
//! rerun by asking again. The hold ends with a pass that succeeds and
//! acknowledges, or with the lease: it is this run's memory, not the row's.
//!
//! One world: [`request_world`] queues it in `explore.world_place_updates`,
//! the queue a committed Worlds edit feeds ([`super::derive::mark_world_dirty`]),
//! which covers the worlds this node publishes.

use std::time::Duration;

use chrono::NaiveDateTime;
use serde::Serialize;
use sqlx::{PgConnection, PgPool};

use crate::jobs::{Fence, JobContext};

/// How often the leaseholder looks for a request.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(3);
/// The longest [`request_gap`]. Shorter under test, so a test can wait it
/// out and still tell a requested pass from the interval's.
const MAX_REQUEST_GAP: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
};

/// The least time from the end of a full pass to a pass a request brings
/// forward: the interval, at most a minute.
pub fn request_gap(interval: Duration) -> Duration {
    interval.min(MAX_REQUEST_GAP)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct RebuildIntent {
    pub requested_generation: i64,
    pub completed_generation: i64,
    /// When the newest request was made; `None` before the first.
    pub requested_at: Option<NaiveDateTime>,
    /// When the newest acknowledged pass finished.
    pub completed_at: Option<NaiveDateTime>,
}

impl RebuildIntent {
    /// A request no successful pass has answered yet.
    pub fn pending(&self) -> bool {
        self.requested_generation > self.completed_generation
    }
}

/// SQL bounds also release the server if the client deadline drops the future.
async fn read_bounded<T: Send>(
    pool: &PgPool,
    read: impl for<'a> FnOnce(&'a mut PgConnection) -> futures::future::BoxFuture<'a, sqlx::Result<T>>,
) -> sqlx::Result<T> {
    tokio::time::timeout(TIMEOUT, async {
        let mut tx = pool.begin().await?;
        sqlx::raw_sql("SET LOCAL statement_timeout = '2000ms'; SET LOCAL lock_timeout = '1000ms'; SET LOCAL idle_in_transaction_session_timeout = '3000ms'")
            .execute(&mut *tx)
            .await?;
        let value = read(&mut tx).await?;
        tx.commit().await?;
        Ok(value)
    })
    .await
    .unwrap_or(Err(sqlx::Error::PoolTimedOut))
}

pub async fn read(pool: &PgPool) -> sqlx::Result<RebuildIntent> {
    read_bounded(pool, |conn| {
        Box::pin(
            sqlx::query_as(
                "SELECT requested_generation, completed_generation, requested_at, completed_at
                 FROM explore.place_derive_control WHERE singleton",
            )
            .fetch_one(conn),
        )
    })
    .await
}

/// The worlds whose listing waits for its refresh, single-world requests
/// included.
pub async fn queued_worlds(pool: &PgPool) -> sqlx::Result<i64> {
    read_bounded(pool, |conn| {
        Box::pin(
            sqlx::query_scalar("SELECT count(*) FROM explore.world_place_updates").fetch_one(conn),
        )
    })
    .await
}

/// Whether a session of this database holds the derive job's lease in
/// `namespace` now, that is whether some process runs the job: a point-in-time
/// observation of `pg_locks`, not a grant.
pub async fn lease_held(pool: &PgPool, namespace: &str) -> sqlx::Result<bool> {
    let namespace = namespace.to_string();
    read_bounded(pool, move |conn| {
        Box::pin(async move {
            sqlx::query_scalar(concat!(
                "SELECT EXISTS (SELECT 1 FROM pg_locks l WHERE ",
                catalyst_jobs::lease_lock_held!("$1", "$2"),
                ")"
            ))
            .bind(namespace)
            .bind(super::derive::JOB_NAME)
            .fetch_one(conn)
            .await
        })
    })
    .await
}

/// Asks for a full pass. Borrows the caller's transaction, so the console
/// commits its audit entry with the request.
pub async fn request(conn: &mut PgConnection) -> sqlx::Result<RebuildIntent> {
    sqlx::query_as(
        "UPDATE explore.place_derive_control SET requested_generation = requested_generation + 1,
         requested_at = timezone('UTC', clock_timestamp()) WHERE singleton
         RETURNING requested_generation, completed_generation, requested_at, completed_at",
    )
    .fetch_one(conn)
    .await
}

async fn complete(conn: &mut PgConnection, generation: i64) -> sqlx::Result<()> {
    sqlx::query_scalar::<_, i64>(
        "UPDATE explore.place_derive_control SET
             completed_at = CASE WHEN completed_generation < $1
                 THEN timezone('UTC', clock_timestamp()) ELSE completed_at END,
             completed_generation = GREATEST(completed_generation, $1)
         WHERE singleton RETURNING completed_generation",
    )
    .bind(generation)
    .fetch_one(conn)
    .await?;
    Ok(())
}

/// Records `generation` as answered, in a transaction that commits only while
/// `fence` is the lease's latest claim: a pass another process replaced
/// acknowledges nothing.
async fn acknowledge(pool: &PgPool, fence: Option<&Fence>, generation: i64) -> anyhow::Result<()> {
    tokio::time::timeout(TIMEOUT, async {
        let mut tx = pool.begin().await?;
        complete(&mut tx, generation).await?;
        crate::jobs::check_fence(fence, &mut tx).await?;
        tx.commit().await?;
        Ok(())
    })
    .await
    .map_err(|_| sqlx::Error::PoolTimedOut)?
}

/// What the leaseholder remembers of the requests between its passes; a new
/// one with every acquisition of the lease.
pub(super) struct Requests {
    /// [`request_gap`] of the job's interval.
    gap: Duration,
    /// When this run's last full pass ended, whatever its outcome.
    ended: Option<tokio::time::Instant>,
    /// The newest generation a pass of this run started for.
    attempted: i64,
    /// The last read failed: one warning per outage.
    unreadable: bool,
    /// The last pass or its acknowledgement failed: requests wait for the
    /// pass the job schedules itself.
    held: bool,
    /// The newest generation reported as waiting behind `held`.
    reported: i64,
}

impl Requests {
    /// For a job whose full passes run every `interval`.
    pub(super) fn new(interval: Duration) -> Self {
        Self {
            gap: request_gap(interval),
            ended: None,
            attempted: 0,
            unreadable: false,
            held: false,
            reported: 0,
        }
    }

    async fn observe(&mut self, pool: &PgPool) -> Option<RebuildIntent> {
        match read(pool).await {
            Ok(intent) => {
                self.unreadable = false;
                Some(intent)
            }
            Err(error) => {
                if !std::mem::replace(&mut self.unreadable, true) {
                    tracing::warn!(%error, "place rebuild requests are unreadable; passes keep their interval");
                }
                None
            }
        }
    }

    /// When a request that no pass of this run was started for may start
    /// one: the gap after the last full pass ended, or now. It answers
    /// once for each generation, so a row that then reads badly cannot rerun
    /// the pass every poll, and never after a failure: the job's trace then
    /// says once that the request waits.
    pub(super) async fn due(
        &mut self,
        pool: &PgPool,
        ctx: &JobContext,
    ) -> Option<tokio::time::Instant> {
        let intent = self.observe(pool).await?;
        if self.held {
            let generation = intent.requested_generation;
            if intent.pending() && generation > self.reported {
                self.reported = generation;
                tracing::info!(
                    generation,
                    "place rebuild request waits for the job's next pass after a failure"
                );
                ctx.progress(format!(
                    "rebuild request {generation} waits for the next scheduled pass after a failure"
                ));
            }
            return None;
        }
        if !intent.pending() || intent.requested_generation <= self.attempted {
            return None;
        }
        self.attempted = intent.requested_generation;
        let now = tokio::time::Instant::now();
        Some(self.ended.map_or(now, |ended| (ended + self.gap).max(now)))
    }

    /// Before a full pass: the generation the pass answers when it succeeds.
    pub(super) async fn begin(&mut self, pool: &PgPool) -> Option<i64> {
        let intent = self.observe(pool).await?;
        self.attempted = self.attempted.max(intent.requested_generation);
        intent.pending().then_some(intent.requested_generation)
    }

    /// After a failed pass: no request brings the next pass forward.
    pub(super) fn failed(&mut self) {
        self.ended = Some(tokio::time::Instant::now());
        self.held = true;
    }

    /// After a successful pass that began at `generation`. A failed
    /// acknowledgement leaves the request to the next pass and holds
    /// requests as a failed pass does.
    pub(super) async fn finish(
        &mut self,
        pool: &PgPool,
        ctx: &JobContext,
        generation: Option<i64>,
    ) {
        self.ended = Some(tokio::time::Instant::now());
        self.held = false;
        let Some(generation) = generation else {
            return;
        };
        if ctx.is_cancelled() {
            return;
        }
        match acknowledge(pool, ctx.fence(), generation).await {
            Ok(()) => tracing::info!(generation, "requested place catalogue rebuild completed"),
            Err(error) => {
                self.failed();
                tracing::warn!(generation, %error, "place rebuild request not acknowledged");
                ctx.error(format!("place rebuild acknowledgement: {error}"));
            }
        }
    }
}

/// What a single-world rebuild request found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldRebuild {
    /// Queued: the leaseholder rewrites the world's listing from its row and
    /// newest local scene, or removes it when the world is blocked or has no
    /// local scene left.
    Queued,
    /// This node mirrors the world from that source; its listing comes from
    /// the places mirror, which the queue does not rebuild.
    Mirrored(String),
    /// No world of that name here.
    Unknown,
}

/// Queues `world` (its lowercase key) for the refresh a committed Worlds edit
/// asks for, when this node holds the world itself; queues nothing otherwise,
/// since the refresh would find nothing to write. Borrows the caller's
/// transaction, as [`request`] does.
pub async fn request_world(conn: &mut PgConnection, world: &str) -> sqlx::Result<WorldRebuild> {
    let mirror_source: Option<Option<String>> =
        sqlx::query_scalar("SELECT mirror_source FROM worlds.worlds WHERE name = $1")
            .bind(world)
            .fetch_optional(&mut *conn)
            .await?;
    match mirror_source {
        None => Ok(WorldRebuild::Unknown),
        Some(Some(source)) => Ok(WorldRebuild::Mirrored(source)),
        Some(None) => {
            super::derive::mark_world_dirty(conn, world).await?;
            Ok(WorldRebuild::Queued)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::derive::{self, DeriveScope};
    use super::*;
    use crate::jobs::{Jobs, LeaseSettings};
    use serde_json::json;

    const WAIT: Duration = Duration::from_secs(20);
    /// The gap of every job here: their intervals are longer.
    const GAP: Duration = MAX_REQUEST_GAP;
    /// Long enough for a pass that should not run to have run: a poll after
    /// the gap, and another.
    const QUIET: Duration =
        Duration::from_secs(MAX_REQUEST_GAP.as_secs() + 2 * POLL_INTERVAL.as_secs() + 1);

    async fn owned(tag: &str) -> Option<crate::db::scratch::OwnedDatabase> {
        crate::db::scratch::OwnedDatabase::new(tag, crate::db::scratch::Schema::Full, 6).await
    }

    /// Another process's pool on the same database.
    async fn other_pool(pool: &PgPool) -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap()
    }

    async fn ask(pool: &PgPool) -> RebuildIntent {
        request(&mut pool.acquire().await.unwrap()).await.unwrap()
    }

    async fn scene(pool: &PgPool, entity_id: &str, base: &str) {
        let meta = json!({ "v": { "scene": { "base": base, "parcels": [base] } } });
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata,
                 entity_timestamp, entity_pointers, local_timestamp, auth_chain)
             VALUES ('0xAbC', 'v3', 'scene', $1, $2::json, timezone('UTC', now()), $3, timezone('UTC', now()), '[]')",
        )
        .bind(entity_id)
        .bind(meta.to_string())
        .bind(vec![base.to_string()])
        .execute(pool)
        .await
        .unwrap();
    }

    async fn stamp(pool: &PgPool, base: &str) -> NaiveDateTime {
        sqlx::query_scalar("SELECT fetched_at FROM explore.place WHERE base_position = $1")
            .bind(base)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// The derive job as `serve` runs it, with an interval no test outlives:
    /// after its first pass, only a request brings another.
    async fn job(pool: &PgPool) -> Jobs {
        job_every(pool, Duration::from_secs(3600)).await
    }

    async fn job_every(pool: &PgPool, interval: Duration) -> Jobs {
        let jobs = Jobs::new().with_first_pass_now(true);
        derive::spawn_job(
            &jobs,
            pool.clone(),
            DeriveScope::All,
            interval,
            "/content".into(),
            None,
            None,
        );
        passes(&jobs, 1).await;
        jobs
    }

    fn passes_now(jobs: &Jobs) -> u64 {
        jobs.report()
            .iter()
            .find(|job| job.name == derive::JOB_NAME)
            .map_or(0, |job| job.passes)
    }

    async fn passes(jobs: &Jobs, expected: u64) {
        passes_within(jobs, expected, WAIT).await;
    }

    async fn passes_within(jobs: &Jobs, expected: u64, wait: Duration) {
        tokio::time::timeout(wait, async {
            while passes_now(jobs) < expected {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} passes, expected {expected}", passes_now(jobs)));
        assert_eq!(passes_now(jobs), expected);
    }

    fn report(jobs: &Jobs) -> crate::jobs::JobReport {
        jobs.report()
            .into_iter()
            .find(|job| job.name == derive::JOB_NAME)
            .unwrap()
    }

    /// Waits until the job reports `line` as its progress.
    async fn reported(jobs: &Jobs, line: &str) {
        tokio::time::timeout(WAIT, async {
            while report(jobs).progress.as_deref() != Some(line) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("progress {:?}, expected {line:?}", report(jobs).progress));
    }

    #[tokio::test]
    async fn a_request_round_trips_and_an_acknowledgement_never_covers_a_later_request() {
        let Some(db) = owned("derive_control_row").await else {
            return;
        };
        let pool = db.pool.clone();
        let replica = other_pool(&pool).await;
        let fresh = read(&pool).await.unwrap();
        assert_eq!(
            (fresh.requested_generation, fresh.completed_generation),
            (0, 0)
        );
        assert!(!fresh.pending() && fresh.requested_at.is_none() && fresh.completed_at.is_none());

        let first = ask(&replica).await;
        assert_eq!(first.requested_generation, 1);
        assert!(first.pending() && first.requested_at.is_some());
        assert_eq!(read(&pool).await.unwrap(), first);
        let second = ask(&pool).await;
        acknowledge(&replica, None, first.requested_generation)
            .await
            .unwrap();
        let state = read(&pool).await.unwrap();
        assert_eq!(
            (state.requested_generation, state.completed_generation),
            (2, 1)
        );
        assert!(state.pending(), "the later request still waits");
        let completed_at = state.completed_at.unwrap();

        acknowledge(&pool, None, second.requested_generation)
            .await
            .unwrap();
        // An older pass that finishes late moves nothing back.
        acknowledge(&pool, None, first.requested_generation)
            .await
            .unwrap();
        let state = read(&replica).await.unwrap();
        assert_eq!(state.completed_generation, 2);
        assert!(!state.pending() && state.completed_at.unwrap() >= completed_at);

        // A request that rolls back with its audit entry asks for nothing.
        let mut tx = pool.begin().await.unwrap();
        request(&mut tx).await.unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(read(&pool).await.unwrap(), state);
        replica.close().await;
        db.drop().await;
    }

    #[tokio::test]
    async fn an_upgrade_installs_the_row_once_and_keeps_a_pending_request() {
        let Some(db) = owned("derive_control_upgrade").await else {
            return;
        };
        let pool = db.pool.clone();
        sqlx::query("DROP TABLE explore.place_derive_control")
            .execute(&pool)
            .await
            .unwrap();
        assert!(read(&pool).await.is_err());
        for _ in 0..2 {
            crate::db::schema_migrate::migrate(
                &pool,
                crate::db::SCHEMA_SQL,
                crate::db::MIGRATIONS_SQL,
            )
            .await
            .unwrap();
            if read(&pool).await.unwrap().requested_generation == 0 {
                ask(&pool).await;
            }
        }
        let state = read(&pool).await.unwrap();
        assert_eq!(
            (state.requested_generation, state.completed_generation),
            (1, 0)
        );
        db.drop().await;
    }

    #[tokio::test]
    async fn a_pass_whose_lease_was_taken_again_acknowledges_nothing() {
        let Some(db) = owned("derive_control_fence").await else {
            return;
        };
        let pool = db.pool.clone();
        let jobs = Jobs::with_leases(pool.clone(), LeaseSettings::default());
        let leases = jobs.leases().unwrap();
        let stale = leases.try_acquire(derive::JOB_NAME).await.unwrap().unwrap();
        let stale_fence = stale.fence().clone();
        stale.release().await;
        let current = leases.try_acquire(derive::JOB_NAME).await.unwrap().unwrap();

        let asked = ask(&pool).await;
        let refused = acknowledge(&pool, Some(&stale_fence), asked.requested_generation).await;
        assert!(refused.is_err());
        assert_eq!(read(&pool).await.unwrap(), asked);

        acknowledge(&pool, Some(current.fence()), asked.requested_generation)
            .await
            .unwrap();
        assert!(!read(&pool).await.unwrap().pending());
        current.release().await;
        assert!(jobs.shutdown(Duration::from_secs(3)).await.is_empty());
        db.drop().await;
    }

    #[tokio::test]
    async fn a_request_runs_a_full_pass_ahead_of_the_interval_and_is_acknowledged() {
        let Some(db) = owned("derive_control_now").await else {
            return;
        };
        let pool = db.pool.clone();
        let replica = other_pool(&pool).await;
        scene(&pool, "bafyrebuildnow", "61,61").await;
        let jobs = job(&pool).await;
        let first = stamp(&pool, "61,61").await;
        assert!(!read(&pool).await.unwrap().pending());
        // Past the gap after the first pass, only the interval's pass is due.
        tokio::time::sleep(GAP).await;

        // Asked of another process; the job of this one answers, long before
        // the interval's pass.
        let asked = ask(&replica).await;
        passes(&jobs, 2).await;
        let state = read(&replica).await.unwrap();
        assert_eq!(state.completed_generation, asked.requested_generation);
        assert!(state.completed_at.unwrap() >= asked.requested_at.unwrap());
        assert!(
            stamp(&pool, "61,61").await > first,
            "the pass rewrote the row"
        );

        // Nothing asked, nothing run: the next pass is the interval's.
        tokio::time::sleep(QUIET).await;
        assert_eq!(passes_now(&jobs), 2);
        jobs.shutdown(Duration::from_secs(3)).await;
        replica.close().await;
        db.drop().await;
    }

    #[tokio::test]
    async fn a_request_inside_the_gap_after_a_pass_waits_for_the_gap() {
        let Some(db) = owned("derive_control_gap").await else {
            return;
        };
        let pool = db.pool.clone();
        scene(&pool, "bafyrebuildgap", "67,67").await;
        let jobs = job(&pool).await;
        // Stamped during the first pass, so no later than its end.
        let first = stamp(&pool, "67,67").await;

        let asked = ask(&pool).await;
        passes(&jobs, 2).await;
        // Stamped during the requested pass, so no sooner than its start.
        let second = stamp(&pool, "67,67").await;
        assert!(
            second - first >= chrono::Duration::from_std(GAP).unwrap(),
            "the requested pass started {} after the first one's stamp",
            second - first
        );
        assert_eq!(
            read(&pool).await.unwrap().completed_generation,
            asked.requested_generation
        );
        jobs.shutdown(Duration::from_secs(3)).await;
        db.drop().await;
    }

    #[tokio::test]
    async fn a_request_made_during_a_pass_runs_another_pass() {
        let Some(db) = owned("derive_control_during").await else {
            return;
        };
        let pool = db.pool.clone();
        scene(&pool, "bafyrebuildduring", "62,62").await;
        let jobs = job(&pool).await;

        // Hold the pass at its last transaction, which takes this lock.
        let mut held = pool.begin().await.unwrap();
        derive::lock_world_projection(&mut held).await.unwrap();
        let first = ask(&pool).await;
        blocked(&pool, "advisory").await;
        let second = ask(&pool).await;
        assert_eq!(read(&pool).await.unwrap().completed_generation, 0);
        held.commit().await.unwrap();

        // The held pass answers the request it began with; the later one
        // takes a pass of its own.
        passes(&jobs, 3).await;
        let state = read(&pool).await.unwrap();
        assert_eq!(
            (first.requested_generation, second.requested_generation),
            (1, 2)
        );
        assert_eq!(state.completed_generation, 2);
        jobs.shutdown(Duration::from_secs(3)).await;
        db.drop().await;
    }

    /// Waits until a statement of this database waits for a lock.
    async fn blocked(pool: &PgPool, locktype: &str) {
        tokio::time::timeout(WAIT, async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_database d ON d.oid = l.database
                 WHERE l.locktype = $1 AND NOT l.granted AND d.datname = current_database())",
            )
            .bind(locktype)
            .fetch_one(pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a pass waits for the lock");
    }

    #[tokio::test]
    async fn after_a_failed_pass_requests_wait_for_the_pass_the_backoff_schedules() {
        let Some(db) = owned("derive_control_failed").await else {
            return;
        };
        let pool = db.pool.clone();
        scene(&pool, "bafyrebuildfailed", "63,63").await;
        // The first failure's back-off is one interval: long beside a poll,
        // so the job sees the request below well before it.
        let backoff = Duration::from_secs(20);
        let jobs = job_every(&pool, backoff).await;

        // The pass's last transaction reads this table.
        sqlx::query("ALTER TABLE worlds.worlds RENAME TO worlds_away")
            .execute(&pool)
            .await
            .unwrap();
        // Before the failed pass starts, so before it ends.
        let failing = tokio::time::Instant::now();
        ask(&pool).await;
        passes(&jobs, 2).await;
        sqlx::query("ALTER TABLE worlds.worlds_away RENAME TO worlds")
            .execute(&pool)
            .await
            .unwrap();
        assert!(report(&jobs).last_error.is_some());

        // Neither the pending request nor a new one runs a pass before the
        // back-off's; the job says that the request waits once it saw it.
        let again = ask(&pool).await;
        reported(
            &jobs,
            "rebuild request 2 waits for the next scheduled pass after a failure",
        )
        .await;
        assert_eq!(passes_now(&jobs), 2);
        assert_eq!(read(&pool).await.unwrap(), again);

        // The back-off's pass answers both, and requests bring passes forward
        // again.
        passes_within(&jobs, 3, backoff + WAIT).await;
        assert!(failing.elapsed() >= backoff, "the back-off's pass");
        let state = read(&pool).await.unwrap();
        assert_eq!(state.completed_generation, again.requested_generation);
        assert!(!state.pending());
        let answered = stamp(&pool, "63,63").await;
        let third = ask(&pool).await;
        passes(&jobs, 4).await;
        assert!(
            stamp(&pool, "63,63").await - answered < chrono::Duration::from_std(backoff).unwrap(),
            "ahead of the interval"
        );
        assert_eq!(
            read(&pool).await.unwrap().completed_generation,
            third.requested_generation
        );
        jobs.shutdown(Duration::from_secs(3)).await;
        db.drop().await;
    }

    #[tokio::test]
    async fn after_a_failed_acknowledgement_requests_wait_for_the_interval() {
        let Some(db) = owned("derive_control_unacked").await else {
            return;
        };
        let pool = db.pool.clone();
        scene(&pool, "bafyrebuildunacked", "65,65").await;
        let jobs = job(&pool).await;

        // Hold the requested pass at its last transaction and take the row
        // away, so the pass succeeds and its acknowledgement cannot be written.
        let mut held = pool.begin().await.unwrap();
        derive::lock_world_projection(&mut held).await.unwrap();
        let first = ask(&pool).await;
        blocked(&pool, "advisory").await;
        sqlx::query("ALTER TABLE explore.place_derive_control RENAME TO place_derive_control_away")
            .execute(&pool)
            .await
            .unwrap();
        held.commit().await.unwrap();
        passes(&jobs, 2).await;
        sqlx::query("ALTER TABLE explore.place_derive_control_away RENAME TO place_derive_control")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(read(&pool).await.unwrap(), first);

        // The job sees the new request and holds it.
        let again = ask(&pool).await;
        reported(
            &jobs,
            "rebuild request 2 waits for the next scheduled pass after a failure",
        )
        .await;
        assert_eq!(passes_now(&jobs), 2);
        assert_eq!(read(&pool).await.unwrap(), again);
        jobs.shutdown(Duration::from_secs(3)).await;
        db.drop().await;
    }

    #[tokio::test]
    async fn a_due_world_refresh_runs_between_two_requested_passes() {
        let Some(db) = owned("derive_control_refresh").await else {
            return;
        };
        let pool = db.pool.clone();
        scene(&pool, "bafyrebuildrefresh", "66,66").await;
        let jobs = job(&pool).await;

        // A requested pass held at its last transaction, with another request
        // and a world edit behind it.
        let mut held = pool.begin().await.unwrap();
        derive::lock_world_projection(&mut held).await.unwrap();
        ask(&pool).await;
        blocked(&pool, "advisory").await;
        let second = ask(&pool).await;
        derive::mark_world_dirty(&mut pool.acquire().await.unwrap(), "queued.dcl.eth")
            .await
            .unwrap();
        // Both the request poll and the refresh are due when the pass ends.
        tokio::time::sleep(POLL_INTERVAL + Duration::from_millis(500)).await;
        // The next full pass stops at its first read; the refresh reads no
        // deployments.
        let mut scenes = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE content.deployments IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *scenes)
            .await
            .unwrap();
        held.commit().await.unwrap();

        tokio::time::timeout(WAIT, async {
            while queued_worlds(&pool).await.unwrap() > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the refresh ran before the second requested pass");
        blocked(&pool, "relation").await;
        assert_eq!(passes_now(&jobs), 2);
        scenes.commit().await.unwrap();
        passes(&jobs, 3).await;
        assert_eq!(
            read(&pool).await.unwrap().completed_generation,
            second.requested_generation
        );
        jobs.shutdown(Duration::from_secs(3)).await;
        db.drop().await;
    }

    #[tokio::test]
    async fn a_missing_control_row_leaves_the_interval_passes_running() {
        let Some(db) = owned("derive_control_missing").await else {
            return;
        };
        let pool = db.pool.clone();
        sqlx::query("DROP TABLE explore.place_derive_control")
            .execute(&pool)
            .await
            .unwrap();
        scene(&pool, "bafyrebuildmissing", "64,64").await;
        let jobs = job(&pool).await;
        stamp(&pool, "64,64").await;
        // The polls fail and ask for nothing.
        tokio::time::sleep(QUIET).await;
        assert_eq!(passes_now(&jobs), 1);
        jobs.shutdown(Duration::from_secs(3)).await;
        db.drop().await;
    }

    #[tokio::test]
    async fn a_world_request_queues_a_world_this_node_holds_and_no_other() {
        let Some(db) = owned("derive_control_world").await else {
            return;
        };
        let pool = db.pool.clone();
        for (name, mirror) in [
            ("held.dcl.eth", None),
            ("other.dcl.eth", None),
            ("copied.dcl.eth", Some("https://worlds.example.com")),
        ] {
            sqlx::query(
                "INSERT INTO worlds.worlds (name, owner, access_type, mirror_source)
                 VALUES ($1, '0x00000000000000000000000000000000000000aa', 'unrestricted', $2)",
            )
            .bind(name)
            .bind(mirror)
            .execute(&pool)
            .await
            .unwrap();
        }
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            request_world(&mut conn, "copied.dcl.eth").await.unwrap(),
            WorldRebuild::Mirrored("https://worlds.example.com".into())
        );
        assert_eq!(
            request_world(&mut conn, "absent.dcl.eth").await.unwrap(),
            WorldRebuild::Unknown
        );
        assert_eq!(
            request_world(&mut conn, "held.dcl.eth").await.unwrap(),
            WorldRebuild::Queued
        );
        drop(conn);
        let queued: Vec<String> =
            sqlx::query_scalar("SELECT world_name FROM explore.world_place_updates")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(queued, ["held.dcl.eth"]);
        assert!(!read(&pool).await.unwrap().pending(), "no full pass asked");
        db.drop().await;
    }
}
