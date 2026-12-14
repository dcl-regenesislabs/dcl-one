//! The deleter queue's drain (DATABASE.md "The deleter queue").
//!
//! The sync flush and the local deploy function resolve their own rows'
//! overwrites under per-pointer advisory locks, so this is a guard: it catches
//! a writer that skipped those locks, now that no whole-table pass runs at
//! every start. Every inserted row, superseded or not, is queued in
//! `content.deleter_pending` by a trigger, in the row's own transaction. The
//! drain reads up to [`CHUNK_IDS`] entries, resolves each entry's chains
//! against every row committed before the statement (a row's deleter is its
//! nearest newer row, whatever that row's status), then deletes exactly the
//! entry versions it read. An entry committed, or queued again, after the
//! read is left for a later chunk, so no pair is lost: the entry of whichever
//! row of a pair commits last is read from a snapshot that sees both.
//!
//! The rows a database held before the triggers existed were never queued.
//! The one-time repair walks them by id instead ([`DeleterDrain::step`] with
//! the older rows allowed): from 0 up to `W0`, the largest id when the repair
//! first runs, which every row committed before the triggers is at or below.
//! It saves its cursor after every chunk and records
//! [`DELETER_REPAIR_VERSION`] when it reaches `W0`. A new database is seeded
//! as repaired (schemas/00_content.sql).
//!
//! One chunk is one statement reading the chain, and, only when it finds a
//! row to supersede, a transaction under [`SNAPSHOT_ROWS_LOCK`] that applies
//! it, so the snapshot generator never waits on a chunk that changes nothing.

use std::time::Duration;

use sqlx::PgPool;
use tokio::time::Instant;

use crate::jobs::JobContext;
use crate::snapshot_gen::{DELETER_REPAIR_RUNS_KEY, SNAPSHOT_ROWS_LOCK};
use crate::system_properties::RAISE_PROPERTY_SQL;

/// At most this many queued (or older) rows per chunk.
pub const CHUNK_IDS: i64 = 500;
/// A chunk stops before the row that would take its rows' pointers past
/// this many: the chain read's cost is about 0.55 ms per pointer on dev
/// (0.8 for profiles, whose pointers carry every superseded version), so a
/// chunk stays near half a second. A row with more pointers than this is a
/// chunk of its own.
pub const CHUNK_KEYS: i64 = 1_000;
/// How long the drain waits after the queue empties.
pub const TICK: Duration = Duration::from_secs(60);
/// How long after the drain starts the one-time repair of older rows may
/// start: never in a process's first minutes, when its caches are cold.
pub const OLDER_ROWS_DELAY: Duration = Duration::from_secs(15 * 60);

/// The `content.system_properties` key recording the deleter repair's version.
pub(crate) const DELETER_REPAIR_KEY: &str = "deleter_repair_version";
/// Bumped whenever the deleter rules change, so every database runs the
/// one-time repair of its older rows again. 3: the repair of the rows a
/// database held before the deleter queue. schemas/00_content.sql seeds a new
/// database with it (a test pins the two).
pub(crate) const DELETER_REPAIR_VERSION: i64 = 3;
/// Where this version's repair of older rows keeps `W0` and its cursor.
const OLDER_ROWS_W0_KEY: &str = "deleter_repair_v3_w0";
const OLDER_ROWS_CURSOR_KEY: &str = "deleter_repair_v3_cursor";

/// The chain read, for the rows `$1` (int[]): `successors` pairs each active
/// row on a chain of theirs with its nearest newer row of the same type, by
/// (entity_timestamp, lower(entity_id)), over every pointer it holds.
///
/// The newer row may itself be superseded: the rule of the sync flush and of
/// the local deploy, under which a pointer never moves back to an older
/// entity. A chain of active rows alone would depend on the order the rows
/// are resolved in: once the newer of two rows on a pointer is superseded on
/// another pointer, the older one would find no successor and stay active,
/// holding a pointer a newer entity took.
///
/// - `dirty`: the (type, pointer) pairs of the chunk's rows, whether those rows
///   are still active or not (a superseded row's entry still names a chain
///   that may hold two active rows).
/// - `near`: every row on any of those pointers, any type: one GIN scan.
/// - `hop_a`: the active near rows of the chunk's types. These are the rows
///   that may be superseded. A superset of "shares a (type, pointer) with the
///   chunk" is safe: every one of them is resolved over its full chains below.
/// - `extra`: hop A's pointers the first scan did not cover (`EXCEPT`, which
///   is hashed or sorted whatever the estimates), and `hop_b`: near plus the
///   rows on those, a second GIN scan over the extra pointers only (none,
///   usually: a void scan).
/// - `links`: every pointer of every hop-B row no older than the oldest hop-A
///   row: an older row succeeds none of them. This keeps the superseded
///   versions a pointer has piled up out of the window. No join to the
///   chains: a partition of a pointer outside them holds no hop-A row. (A join
///   on the type alone was planned as a cross product: 16M rows for 500
///   scenes.)
///
/// The deployments table is reached through its primary key and its GIN
/// index only.
macro_rules! chain_read {
    () => {
        r#"
WITH dirty AS MATERIALIZED (
    SELECT DISTINCT d.entity_type, p AS pointer
    FROM content.deployments d CROSS JOIN LATERAL unnest(d.entity_pointers) AS p
    WHERE d.id = ANY($1) AND p IS NOT NULL
), near AS MATERIALIZED (
    SELECT c.id, c.entity_type, c.entity_timestamp, c.entity_id, c.entity_pointers,
           c.deleter_deployment
    FROM content.deployments c
    WHERE c.entity_pointers && (SELECT array_agg(DISTINCT pointer) FROM dirty)
), hop_a AS MATERIALIZED (
    SELECT n.id, n.entity_timestamp, n.entity_pointers FROM near n
    WHERE n.deleter_deployment IS NULL
      AND n.entity_type = ANY (ARRAY(SELECT DISTINCT entity_type FROM dirty))
), extra AS MATERIALIZED (
    SELECT p AS pointer FROM hop_a a CROSS JOIN LATERAL unnest(a.entity_pointers) AS p
    WHERE p IS NOT NULL
    EXCEPT
    SELECT pointer FROM dirty
), hop_b AS MATERIALIZED (
    SELECT n.id, n.entity_type, n.entity_timestamp, n.entity_id, n.entity_pointers FROM near n
    UNION
    SELECT c.id, c.entity_type, c.entity_timestamp, c.entity_id, c.entity_pointers
    FROM content.deployments c
    WHERE c.entity_pointers && (SELECT array_agg(pointer) FROM extra)
), links AS MATERIALIZED (
    SELECT DISTINCT b.id, b.entity_type, b.entity_timestamp, lower(b.entity_id) AS eid, p AS pointer
    FROM hop_b b CROSS JOIN LATERAL unnest(b.entity_pointers) AS p
    WHERE p IS NOT NULL
      AND b.entity_timestamp >= (SELECT min(entity_timestamp) FROM hop_a)
), pointer_successors AS (
    SELECT id AS older_id, lead(id) OVER w AS newer_id,
           lead(entity_timestamp) OVER w AS newer_ts, lead(eid) OVER w AS newer_eid
    FROM links
    WINDOW w AS (PARTITION BY entity_type, pointer ORDER BY entity_timestamp, eid)
), successors AS (
    SELECT DISTINCT ON (s.older_id) s.older_id, s.newer_id
    FROM pointer_successors s
    WHERE s.newer_id IS NOT NULL AND s.older_id IN (SELECT id FROM hop_a)
    ORDER BY s.older_id, s.newer_ts, s.newer_eid
)"#
    };
}

/// The read without a lock: how many rows the chunk `$1` would supersede,
/// and the (type, pointer) pairs of its rows and the other pointers of the
/// active rows on them (the extra keys: the one input the key cap does not
/// bound, non-zero only where two rows are active on one pointer).
pub(crate) const CHAIN_READ_SQL: &str = concat!(
    chain_read!(),
    "\nSELECT (SELECT count(*) FROM successors), (SELECT count(*) FROM dirty),
       (SELECT count(*) FROM extra)"
);

/// The chain read again, applied: the rows it supersedes take their deleter
/// (unless one was set since: a flush's own, nearer when it differs), give up
/// their pointers, and mark the snapshot windows that may list them. Run under
/// [`SNAPSHOT_ROWS_LOCK`], as the whole-table repair is.
const CHAIN_APPLY_SQL: &str = concat!(
    chain_read!(),
    r#", superseded AS (
    UPDATE content.deployments older
    SET deleter_deployment = s.newer_id
    FROM successors s
    WHERE older.id = s.older_id
      AND older.deleter_deployment IS NULL
    RETURNING older.entity_id, older.entity_timestamp
), cleared AS (
    DELETE FROM content.active_pointers ap
    USING superseded s
    WHERE ap.entity_id = s.entity_id
    RETURNING ap.pointer
), outdated AS (
    -- a marked window is regenerated at the generator's next tick
    UPDATE content.snapshots sn
    SET outdated = true
    WHERE EXISTS (
        SELECT 1 FROM superseded s
        WHERE s.entity_timestamp BETWEEN sn.init_timestamp AND sn.end_timestamp)
    RETURNING 1
)
SELECT (SELECT count(*) FROM superseded), (SELECT count(*) FROM cleared),
       (SELECT count(*) FROM outdated)"#
);

/// The oldest queue entries with their rows' pointer counts (0 for a row
/// that is gone: the history prune deleted it) and the version of each
/// entry read (its `xmin`, which [`DEQUEUE_SQL`] matches).
const PICK_QUEUED_SQL: &str =
    "SELECT q.deployment, coalesce(cardinality(d.entity_pointers), 0)::int8, q.xmin::text
     FROM content.deleter_pending q
     LEFT JOIN content.deployments d ON d.id = q.deployment
     ORDER BY q.deployment
     LIMIT $1";

/// The next active rows of the repair of older rows, from its cursor up to `W0`.
const PICK_OLDER_SQL: &str = "SELECT id, cardinality(entity_pointers)::int8
     FROM content.deployments
     WHERE id > $1 AND id <= $2 AND deleter_deployment IS NULL
     ORDER BY id
     LIMIT $3";

/// Removes exactly the entry versions a chunk read: never "every entry
/// visible now", which would drop one committed after the chunk's chain read
/// without its row being checked. A queue write that finds its entry there
/// writes a new version of it (`ON CONFLICT DO UPDATE` in the queue's
/// functions), so an entry queued again after the chunk read it has another
/// `xmin` and stays. One queued again while this statement runs makes it wait
/// for that write, then check the new version, and leave it.
const DEQUEUE_SQL: &str = "DELETE FROM content.deleter_pending q
     USING unnest($1::int4[], $2::text[]) AS r(deployment, xmin)
     WHERE q.deployment = r.deployment AND q.xmin = r.xmin::xid";

/// What a chunk did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Chunk {
    /// The rows it checked.
    pub rows: usize,
    /// Their pointers.
    pub keys: i64,
    /// The distinct (type, pointer) pairs of its rows, and the other pointers
    /// of the active rows on them ([`CHAIN_READ_SQL`]).
    pub dirty_keys: i64,
    pub extra_keys: i64,
    /// The rows it gave a deleter, the pointers they gave up and the
    /// snapshot windows marked for regeneration.
    pub superseded: i64,
    pub cleared: i64,
    pub outdated: i64,
}

/// What one [`DeleterDrain::step`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// A chunk of the queue.
    Queued(Chunk),
    /// A chunk of the repair of older rows, up to this id.
    Older { chunk: Chunk, through: i32 },
    /// The repair of older rows is recorded as done: by this step, which
    /// found no row left up to `W0` (`recorded`), or earlier.
    OlderDone { recorded: bool },
    /// Nothing to do: the queue is empty and the repair of older rows is not
    /// allowed.
    Idle,
}

/// Which of a chunk's own rows a chunk records as checked.
enum Finish {
    /// Its queue entries are deleted, each only in the version read (its
    /// `xmin`, in the order of the chunk's ids).
    Dequeue(Vec<String>),
    /// The repair's cursor moves to this id.
    Cursor(i32),
}

/// The drain over one database.
#[derive(Clone)]
pub struct DeleterDrain {
    pool: PgPool,
    ids: i64,
    keys: i64,
}

impl DeleterDrain {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            ids: CHUNK_IDS,
            keys: CHUNK_KEYS,
        }
    }

    /// The same drain with smaller chunks (the tests drain one row at a time).
    #[cfg(test)]
    pub(crate) fn with_caps(mut self, ids: i64, keys: i64) -> Self {
        self.ids = ids;
        self.keys = keys;
        self
    }

    /// One chunk: of the queue while it has entries, else, when
    /// `older_rows` allows it and it is not done, of the repair of older rows.
    pub async fn step(&self, older_rows: bool) -> Result<Step, sqlx::Error> {
        let queued: Vec<(i32, i64, String)> = sqlx::query_as(PICK_QUEUED_SQL)
            .bind(self.ids)
            .fetch_all(&self.pool)
            .await?;
        if !queued.is_empty() {
            let (ids, versions, keys) = queued_chunk(&queued, self.keys);
            let chunk = self.resolve(&ids, keys, Finish::Dequeue(versions)).await?;
            return Ok(Step::Queued(chunk));
        }
        if !older_rows {
            return Ok(Step::Idle);
        }
        let Some((cursor, w0)) = self.older_rows().await? else {
            return Ok(Step::OlderDone { recorded: false });
        };
        let rows: Vec<(i32, i64)> = sqlx::query_as(PICK_OLDER_SQL)
            .bind(cursor)
            .bind(w0)
            .bind(self.ids)
            .fetch_all(&self.pool)
            .await?;
        if rows.is_empty() {
            sqlx::query(RAISE_PROPERTY_SQL)
                .bind(DELETER_REPAIR_KEY)
                .bind(DELETER_REPAIR_VERSION.to_string())
                .execute(&self.pool)
                .await?;
            return Ok(Step::OlderDone { recorded: true });
        }
        let (ids, keys) = take_chunk(&rows, self.keys);
        let through = *ids.last().expect("a chunk holds a row");
        let chunk = self.resolve(&ids, keys, Finish::Cursor(through)).await?;
        Ok(Step::Older { chunk, through })
    }

    /// The repair of older rows' cursor and `W0`, `None` once this version
    /// is recorded as done. `W0` is the largest id when the repair first
    /// asks, stored then: the triggers existed by then, so every row
    /// committed without its queue entry is at or below it.
    async fn older_rows(&self) -> Result<Option<(i32, i32)>, sqlx::Error> {
        if repair_done(&self.pool).await? {
            return Ok(None);
        }
        sqlx::query(
            "INSERT INTO content.system_properties (key, value)
             SELECT $1, coalesce(max(id), 0)::text FROM content.deployments
             ON CONFLICT (key) DO NOTHING",
        )
        .bind(OLDER_ROWS_W0_KEY)
        .execute(&self.pool)
        .await?;
        let values: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM content.system_properties WHERE key = ANY($1)")
                .bind([OLDER_ROWS_W0_KEY, OLDER_ROWS_CURSOR_KEY])
                .fetch_all(&self.pool)
                .await?;
        let value = |key: &str| {
            values
                .iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| v.parse::<i32>().ok())
        };
        let w0 = value(OLDER_ROWS_W0_KEY).unwrap_or(0);
        Ok(Some((value(OLDER_ROWS_CURSOR_KEY).unwrap_or(0), w0)))
    }

    /// Resolves the chains of `ids` and records them as checked.
    async fn resolve(&self, ids: &[i32], keys: i64, finish: Finish) -> Result<Chunk, sqlx::Error> {
        let mut chunk = Chunk {
            rows: ids.len(),
            keys,
            ..Chunk::default()
        };
        let (successors, dirty_keys, extra_keys) = self.chain_read(ids).await?;
        chunk.dirty_keys = dirty_keys;
        chunk.extra_keys = extra_keys;
        if successors == 0 {
            self.finish(&self.pool, ids, &finish).await?;
            return Ok(chunk);
        }
        let mut tx = self.pool.begin().await?;
        // Waits out a window write in progress, so its row takes the mark below.
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SNAPSHOT_ROWS_LOCK)
            .execute(&mut *tx)
            .await?;
        let (superseded, cleared, outdated): (i64, i64, i64) = sqlx::query_as(CHAIN_APPLY_SQL)
            .bind(ids)
            .fetch_one(&mut *tx)
            .await?;
        if superseded > 0 {
            // A window pass that read before this commit marks the row it writes.
            sqlx::query(
                "INSERT INTO content.system_properties (key, value) VALUES ($1, '1')
                 ON CONFLICT (key) DO UPDATE
                 SET value = (content.system_properties.value::bigint + 1)::text",
            )
            .bind(DELETER_REPAIR_RUNS_KEY)
            .execute(&mut *tx)
            .await?;
        }
        self.finish(&mut *tx, ids, &finish).await?;
        tx.commit().await?;
        chunk.superseded = superseded;
        chunk.cleared = cleared;
        chunk.outdated = outdated;
        Ok(chunk)
    }

    /// The oldest queue entries, as a chunk would read them: each row's id
    /// and the version of its entry read.
    #[cfg(test)]
    pub(crate) async fn pick_queued(&self) -> Result<Vec<(i32, String)>, sqlx::Error> {
        let rows: Vec<(i32, i64, String)> = sqlx::query_as(PICK_QUEUED_SQL)
            .bind(self.ids)
            .fetch_all(&self.pool)
            .await?;
        let (ids, versions, _) = queued_chunk(&rows, self.keys);
        Ok(ids.into_iter().zip(versions).collect())
    }

    /// A queue chunk of exactly `entries`, in the order the test chose.
    #[cfg(test)]
    pub(crate) async fn resolve_queued(
        &self,
        entries: &[(i32, String)],
    ) -> Result<Chunk, sqlx::Error> {
        let (ids, versions): (Vec<i32>, Vec<String>) = entries.iter().cloned().unzip();
        self.resolve(&ids, 0, Finish::Dequeue(versions)).await
    }

    /// A chunk's last statement alone, when its chain read found nothing.
    #[cfg(test)]
    pub(crate) async fn dequeue(&self, entries: &[(i32, String)]) -> Result<(), sqlx::Error> {
        let (ids, versions): (Vec<i32>, Vec<String>) = entries.iter().cloned().unzip();
        self.finish(&self.pool, &ids, &Finish::Dequeue(versions))
            .await
    }

    /// The chain read alone: how many rows the chunk `ids` would supersede,
    /// its dirty keys and its extra keys.
    pub(crate) async fn chain_read(&self, ids: &[i32]) -> Result<(i64, i64, i64), sqlx::Error> {
        sqlx::query_as(CHAIN_READ_SQL)
            .bind(ids)
            .fetch_one(&self.pool)
            .await
    }

    async fn finish<'e>(
        &self,
        conn: impl sqlx::PgExecutor<'e>,
        ids: &[i32],
        finish: &Finish,
    ) -> Result<(), sqlx::Error> {
        match finish {
            Finish::Dequeue(versions) => {
                sqlx::query(DEQUEUE_SQL)
                    .bind(ids)
                    .bind(versions)
                    .execute(conn)
                    .await?;
            }
            Finish::Cursor(through) => {
                sqlx::query(RAISE_PROPERTY_SQL)
                    .bind(OLDER_ROWS_CURSOR_KEY)
                    .bind(through.to_string())
                    .execute(conn)
                    .await?;
            }
        }
        Ok(())
    }

    /// The queue's depth and its oldest entry's age in seconds (0 when empty).
    pub async fn queue_state(&self) -> Result<(f64, f64), sqlx::Error> {
        sqlx::query_as(
            "SELECT count(*)::float8, coalesce(extract(epoch FROM
                        timezone('UTC', now()) - min(queued_at)), 0)::float8
             FROM content.deleter_pending",
        )
        .fetch_one(&self.pool)
        .await
    }
}

/// Whether this version's repair of older rows is recorded as done (by this
/// version or a newer one: the marker only rises).
pub(crate) async fn repair_done(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT value FROM content.system_properties WHERE key = $1")
            .bind(DELETER_REPAIR_KEY)
            .fetch_optional(pool)
            .await?;
    Ok(value
        .and_then(|v| v.parse::<i64>().ok())
        .is_some_and(|v| v >= DELETER_REPAIR_VERSION))
}

/// [`take_chunk`] over queue entries (id, pointer count, version read): the
/// chunk's ids, their entries' versions in the same order, and their pointers.
fn queued_chunk(rows: &[(i32, i64, String)], max_keys: i64) -> (Vec<i32>, Vec<String>, i64) {
    let counts: Vec<(i32, i64)> = rows.iter().map(|(id, count, _)| (*id, *count)).collect();
    let (ids, keys) = take_chunk(&counts, max_keys);
    let versions = rows
        .iter()
        .take(ids.len())
        .map(|(_, _, xmin)| xmin.clone())
        .collect();
    (ids, versions, keys)
}

/// The leading rows of `rows` (id, pointer count) whose pointers stay within
/// `max_keys`, and their pointer total; at least the first row, whatever its
/// count.
fn take_chunk(rows: &[(i32, i64)], max_keys: i64) -> (Vec<i32>, i64) {
    let mut keys = 0;
    let mut ids = Vec::with_capacity(rows.len());
    for &(id, count) in rows {
        if !ids.is_empty() && keys + count > max_keys {
            break;
        }
        keys += count;
        ids.push(id);
    }
    (ids, keys)
}

/// How the drain loop runs: its wait once idle, and how long after it starts
/// the repair of older rows may start.
#[derive(Debug, Clone, Copy)]
pub struct LoopSettings {
    pub tick: Duration,
    pub older_rows_after: Duration,
}

impl Default for LoopSettings {
    fn default() -> Self {
        Self {
            tick: TICK,
            older_rows_after: OLDER_ROWS_DELAY,
        }
    }
}

/// When the repair of older rows may start, whether it is done, and how often
/// a pass exports the queue's gauges while it runs.
pub struct Schedule {
    older_rows_at: Instant,
    older_rows_done: bool,
    report_every: Duration,
}

impl Schedule {
    pub fn new(settings: &LoopSettings) -> Self {
        Self {
            older_rows_at: Instant::now() + settings.older_rows_after,
            older_rows_done: false,
            report_every: settings.tick,
        }
    }
}

/// Chunks until the queue is empty and the repair of older rows is done or
/// not allowed yet, or until `budget` of work is spent. After each chunk it
/// waits as long as the chunk took, so it uses at most half of a connection's
/// time. Returns false once cancelled. A database error ends the pass: the
/// caller tries again at its next tick.
///
/// The caller exports the queue's gauges before and after a pass. A pass
/// that runs longer than a tick (the repair of older rows runs for many
/// minutes) exports them again before its next chunk once a tick has passed
/// since the last export. Each chunk is followed by a pause as long as it
/// took, so two exports are at most a tick, one chunk, its pause and the
/// queue read apart.
pub async fn drain_pass(
    ctx: &JobContext,
    drain: &DeleterDrain,
    schedule: &mut Schedule,
    budget: Option<Duration>,
) -> Result<bool, sqlx::Error> {
    let mut worked = Duration::ZERO;
    let mut reported = Instant::now();
    loop {
        if ctx.is_cancelled() {
            return Ok(false);
        }
        if budget.is_some_and(|budget| worked >= budget) {
            return Ok(true);
        }
        if reported.elapsed() >= schedule.report_every {
            report_queue(drain).await;
            reported = Instant::now();
        }
        let older_rows = !schedule.older_rows_done && Instant::now() >= schedule.older_rows_at;
        let started = Instant::now();
        let step = drain.step(older_rows).await?;
        let took = started.elapsed();
        match step {
            Step::Idle => return Ok(true),
            Step::OlderDone { recorded } => {
                schedule.older_rows_done = true;
                if recorded {
                    tracing::info!("deleter drain: the repair of older rows is done");
                }
                continue;
            }
            Step::Queued(chunk) => {
                record(&chunk, "queue");
                ctx.progress(format!("queue: last chunk {}", describe(&chunk, took)));
                tracing::debug!(
                    ?chunk,
                    took_ms = crate::shared::casts::millis(took),
                    "deleter drain: queue chunk"
                );
                if chunk.superseded > 0 {
                    tracing::info!(
                        rows = chunk.rows,
                        extra_keys = chunk.extra_keys,
                        superseded = chunk.superseded,
                        pointers_cleared = chunk.cleared,
                        snapshots_outdated = chunk.outdated,
                        "deleter drain: superseded queued rows"
                    );
                }
            }
            Step::Older { chunk, through } => {
                record(&chunk, "older_rows");
                ctx.progress(format!(
                    "repairing older rows: through id {through}, last chunk {}",
                    describe(&chunk, took)
                ));
                if chunk.superseded > 0 {
                    tracing::info!(
                        rows = chunk.rows,
                        extra_keys = chunk.extra_keys,
                        through,
                        superseded = chunk.superseded,
                        pointers_cleared = chunk.cleared,
                        snapshots_outdated = chunk.outdated,
                        "deleter drain: superseded older rows"
                    );
                }
            }
        }
        worked += took;
        tokio::select! {
            () = tokio::time::sleep(took) => {}
            () = ctx.cancel.cancelled() => return Ok(false),
        }
    }
}

/// A chunk for the job's progress line.
fn describe(chunk: &Chunk, took: Duration) -> String {
    format!(
        "{} rows, {} dirty keys, {} extra keys, {} superseded, {} ms",
        chunk.rows,
        chunk.dirty_keys,
        chunk.extra_keys,
        chunk.superseded,
        crate::shared::casts::millis(took)
    )
}

fn record(chunk: &Chunk, source: &'static str) {
    crate::metrics::DELETER_CHECKED
        .handle([source])
        .increment(crate::shared::casts::len_u64(chunk.rows));
    crate::metrics::DELETER_SUPERSEDED
        .handle([source])
        .increment(crate::shared::casts::count_u64(chunk.superseded));
}

/// Exports the queue's depth and oldest entry's age.
pub async fn report_queue(drain: &DeleterDrain) {
    match drain.queue_state().await {
        Ok((depth, age)) => {
            crate::metrics::DELETER_PENDING.handle([]).set(depth);
            crate::metrics::DELETER_PENDING_AGE.handle([]).set(age);
        }
        Err(e) => tracing::warn!(error = %e, "deleter drain: could not read the queue's depth"),
    }
}

/// Drops the queue gauges: this process no longer drains, and the next one
/// that does exports its own.
pub fn forget_queue() {
    crate::metrics::DELETER_PENDING.handle([]).set(f64::NAN);
    crate::metrics::DELETER_PENDING_AGE.handle([]).set(f64::NAN);
}

/// The sync leader's drain: a pass, then a wait of `settings.tick`, until
/// cancelled (the lease is lost or the process stops). A failed pass is
/// reported on the job and tried again at the next tick.
pub async fn run(ctx: &JobContext, drain: DeleterDrain, settings: LoopSettings) {
    let mut schedule = Schedule::new(&settings);
    loop {
        report_queue(&drain).await;
        match drain_pass(ctx, &drain, &mut schedule, None).await {
            Ok(false) => break,
            Ok(true) => ctx.pass_done(),
            Err(e) => {
                tracing::warn!(error = %e, "deleter drain: pass failed; retrying at the next tick");
                ctx.error(format!("deleter drain: {e}"));
            }
        }
        report_queue(&drain).await;
        tokio::select! {
            () = tokio::time::sleep(settings.tick) => {}
            () = ctx.cancel.cancelled() => break,
        }
    }
    forget_queue();
}

#[cfg(test)]
mod tests;
