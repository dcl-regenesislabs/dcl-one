//! The snapshot generator: what makes this node a `SYNC_SOURCE`. Every
//! `SNAPSHOT_GENERATION_INTERVAL_HOURS` (default 6) the active deployments
//! are written, one file per generation window
//! ([`time_range::divide_time_in_years_months_weeks_and_days`]), into the ONE
//! blob store, and each window becomes a `content.snapshots` row that
//! `GET /snapshots` lists and `GET /contents/{hash}` serves.
//!
//! File format (the old generator's, byte for byte): the line
//! `### Decentraland json snapshot`, then one JSON object per active
//! deployment whose `entity_timestamp` lies in the window, inclusive at both
//! ends (an entity on a shared boundary is in both windows), in
//! `(entity_timestamp, entity_id)` order:
//! `{"entityId","entityType","pointers","authChain","entityTimestamp"}`,
//! `authChain` as the stored document re-serialized by `serde_json` (object
//! keys sorted, as neither tree enables `preserve_order`). The hash is the
//! file's CIDv1 (`hash_bytes_v1`). `tests/fixtures/snapshots/` pins both
//! against the old generator's output.
//!
//! One pass, per window: an existing row for exactly that window is reused
//! when no active deployment in the window landed after its generation time,
//! the row is younger than a month or still counts as many active
//! deployments as it lists (upstream's inactive-entities check), and the
//! stored bytes still hash to its name (re-read once per process; a mismatch
//! re-keys the file and the row, the 2026-05 bulk-import repair); otherwise
//! the window is generated and, in ONE transaction, every row it contains is
//! deleted and the new row inserted with their hashes as
//! `replacedSnapshotHashes`. Rows that match no window are pruned. The
//! derived rows come from `content.deployments` (source), are fresh to
//! within one interval (freshness), and are rebuilt whole, no window reused,
//! by `POST /admin/api/content/snapshots/regenerate` (rebuild). An entity
//! overwritten after its window was written stays listed until the window's
//! row is a month old (`time_range::MS_PER_MONTH`, four weeks), as upstream;
//! the rebuild drops it at once.
//!
//! Deviations from the old generator, each a fix:
//! * The replaced rows and the new one change in one transaction, after the
//!   new file is stored: the old deleted the stale rows first and generated
//!   after, so a peer reading `/snapshots` in between (minutes, for a year
//!   window) saw a gap, bootstrapped past it and never fetched those
//!   entities.
//! * The generation time is the start of the oldest transaction open on the
//!   database when the window is read, not the wall clock: a flush that began
//!   before the read and committed after it stamps `local_timestamp` earlier
//!   than the read, so against the wall clock its entity was invisible to the
//!   file AND to the outdated probe, and the window never regenerated.
//! * Rows are streamed into the file instead of loaded as a vector first,
//!   and ties on `entity_timestamp` are broken by `entity_id` (the old order
//!   was the plan's), so equal data always yields the same CID.
//! * Blobs are never unlinked: the store is shared with every other domain,
//!   a replaced snapshot's bytes may be any other consumer's content, and
//!   deletion is the store-wide collector's decision.
//! * Generation waits for [`SyncState::Syncing`], not the old string match
//!   that also passed `PartiallySynced`: a file written while profiles are
//!   still bootstrapping would be marked processed by a peer and replaced
//!   later, and the replacement is skipped as already covered.
//!
//! `Syncing` means a bootstrap pass over every peer ended, not that every
//! peer finished it: a peer that was unreachable or did not fully deploy is
//! retried in the background (`sync::orchestrator`), and generation does not
//! wait for it, because a peer can stay away for any length of time. A
//! window can therefore be written without that peer's entities. An entity
//! that lands after its window was written (that peer catching up, a failed
//! deployment retried) is stamped with a new `local_timestamp`, and reaches
//! the peers of this node as follows, for a peer running this tree's sync
//! client (`sync::snapshots`, `sync::orchestrator`):
//! * A peer streaming this node's pointer changes receives it there: they
//!   are served in `local_timestamp` order.
//! * The first pass after it landed regenerates its window while the entity
//!   is active, up to one interval later, with the earlier file in
//!   `replacedSnapshotHashes`. A peer that never processed the earlier file
//!   deploys the new one.
//! * A peer that reads `/snapshots` before that pass starts its pointer
//!   changes 20 minutes before the newest listed window's end, which is
//!   earlier than the entity landed, and receives it there.
//! * A peer that marked the earlier file processed and bootstraps again once
//!   the new file is listed skips the new file as already covered. Its
//!   pointer changes start 20 minutes before the later of its own cursor and
//!   the newest listed window's end; when the entity landed before that,
//!   this node does not deliver it to that peer, which then has it only from
//!   another peer it syncs from. The rebuild does not change this: its rows
//!   list the files they replace too.
//!
//! A window the deleter repair superseded rows in carries `outdated = true`
//! (its generation time is left as it was, so `/snapshots` keeps publishing
//! the real one) and is regenerated at the job's next tick.
//!
//! A node without a sync worker holds only what its database holds and has
//! nothing to wait for; it generates as the old node did.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::NaiveDateTime;
use futures::TryStreamExt;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use super::time_range::{self, SNAPSHOTS_INIT_TIMESTAMP_MS};
use super::wire_types::{SnapshotMetadata, TimeRange, Timestamp};
use super::{ContentState, SyncState};
use crate::jobs::{JobContext, Jobs, PeriodicCfg};

pub const SNAPSHOT_HEADER: &str = "### Decentraland json snapshot";

/// `SNAPSHOT_GENERATION_INTERVAL_HOURS`' default, the old binary's.
pub const DEFAULT_INTERVAL_HOURS: u64 = 6;

pub const JOB_NAME: &str = "content-snapshots";

/// The job wakes this often to see whether a pass is due or was requested;
/// each wake reads durable requested and completed generations.
const TICK: Duration = Duration::from_secs(15);

/// A failed pass is tried again after this long (or the interval, when shorter).
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(15 * 60);

/// Rows between cancellation checks while a window streams.
const CANCEL_CHECK_ROWS: u64 = 10_000;

#[derive(Debug, thiserror::Error)]
pub enum GenerationError {
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("storage: {0}")]
    Storage(#[from] crate::storage::StorageError),
    #[error("store lock: {0}")]
    StoreLock(#[from] crate::storage::gc::GcError),
    #[error("{0}")]
    Invalid(String),
    #[error("cancelled")]
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub interval: Duration,
    pub tick: Duration,
}

impl Settings {
    /// `None` for 0: this process does not execute snapshot generation.
    pub fn from_hours(hours: u64) -> Option<Self> {
        (hours > 0).then(|| Self {
            interval: Duration::from_secs(hours.saturating_mul(3600)),
            tick: TICK,
        })
    }
}

/// What one pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PassSummary {
    pub windows: usize,
    pub reused: usize,
    pub generated: usize,
    pub rekeyed: usize,
    pub pruned: usize,
    pub entities_written: u64,
    pub bytes_written: u64,
}

/// The generator's state as the console reports it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratorReport {
    pub interval_hours: u64,
    /// The gate: `Syncing` on a node with a sync worker, always on one without.
    pub ready: bool,
    pub sync_state: &'static str,
    pub requested: bool,
    pub running: bool,
    pub last_started_ms: Option<i64>,
    pub last_finished_ms: Option<i64>,
    pub last_summary: Option<PassSummary>,
    pub last_error: Option<String>,
}

#[derive(Default)]
struct LastPass {
    attempt: Option<Instant>,
    succeeded: bool,
    started_ms: Option<i64>,
    finished_ms: Option<i64>,
    summary: Option<PassSummary>,
    error: Option<String>,
}

pub struct SnapshotGenerator {
    content: Arc<ContentState>,
    sync_attached: bool,
    settings: Settings,
    requested: AtomicBool,
    running: tokio::sync::Mutex<()>,
    /// Hashes whose stored bytes this process wrote, or re-read and matched.
    /// The store is content-addressed, so a match is permanent; re-deriving
    /// it every pass would re-read every reused snapshot, gigabytes an hour,
    /// to learn the same fact.
    verified: Mutex<HashSet<String>>,
    last: Mutex<LastPass>,
}

impl SnapshotGenerator {
    /// `sync_attached`: whether this process runs the sync worker, whose
    /// `Syncing` state then gates generation.
    pub fn new(content: Arc<ContentState>, sync_attached: bool, settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            content,
            sync_attached,
            settings,
            requested: AtomicBool::new(false),
            running: tokio::sync::Mutex::new(()),
            verified: Mutex::new(HashSet::new()),
            last: Mutex::new(LastPass::default()),
        })
    }

    /// Registers the periodic job (`content-snapshots`).
    pub fn spawn_job(self: &Arc<Self>, jobs: &Jobs) {
        let generator = self.clone();
        jobs.spawn_periodic_leased(
            JOB_NAME,
            PeriodicCfg::every(self.settings.tick),
            move |ctx| {
                let generator = generator.clone();
                async move { generator.tick(ctx).await }
            },
        );
    }

    pub fn ready(&self) -> bool {
        !self.sync_attached || self.content.sync.state() == SyncState::Syncing
    }

    /// This process's last observation; durable queued intent is read separately.
    pub fn report(&self) -> GeneratorReport {
        let last = self.last.lock();
        GeneratorReport {
            interval_hours: self.settings.interval.as_secs() / 3600,
            ready: self.ready(),
            sync_state: self.content.sync.state_name(),
            requested: self.requested.load(Ordering::SeqCst),
            running: self.running.try_lock().is_err(),
            last_started_ms: last.started_ms,
            last_finished_ms: last.finished_ms,
            last_summary: last.summary.clone(),
            last_error: last.error.clone(),
        }
    }

    fn due(&self) -> bool {
        let last = self.last.lock();
        match last.attempt {
            None => true,
            Some(at) => {
                let wait = if last.succeeded {
                    self.settings.interval
                } else {
                    self.settings.interval.min(RETRY_AFTER_FAILURE)
                };
                at.elapsed() >= wait
            }
        }
    }

    async fn tick(&self, ctx: JobContext) -> anyhow::Result<()> {
        let intent = crate::operator_control::read_snapshot(&self.content.pool).await?;
        let forced = intent.requested_generation > intent.completed_generation;
        self.requested.store(forced, Ordering::SeqCst);
        if ctx.is_cancelled() || !self.ready() {
            return Ok(());
        }
        // A window the deleter repair marked is regenerated at the next tick, not the next
        // interval; a failed pass keeps its backoff.
        if !self.due() {
            let succeeded = self.last.lock().succeeded;
            if !succeeded || (!forced && !any_marked_window(&self.content.pool).await?) {
                return Ok(());
            }
        }
        let end_ms = chrono::Utc::now().timestamp_millis();
        match self.run_pass(end_ms, forced, Some(&ctx.cancel)).await {
            Ok(summary) => {
                let completion = async {
                    if forced && !ctx.is_cancelled() {
                        let generation = intent.requested_generation;
                        if let Some(lease) = ctx.lease() {
                            let cancel = ctx.cancel.clone();
                            lease
                                .with_connection(move |conn| {
                                    Box::pin(async move {
                                        if cancel.is_cancelled() {
                                            return Ok(());
                                        }
                                        crate::operator_control::complete_snapshot(conn, generation)
                                            .await
                                    })
                                })
                                .await?;
                        } else {
                            tokio::time::timeout(crate::operator_control::TIMEOUT, async {
                                let mut conn = self.content.pool.acquire().await?;
                                if ctx.is_cancelled() {
                                    return Ok(());
                                }
                                crate::operator_control::complete_snapshot(&mut conn, generation)
                                    .await
                            })
                            .await
                            .map_err(|_| sqlx::Error::PoolTimedOut)??;
                        }
                        let current =
                            crate::operator_control::read_snapshot(&self.content.pool).await?;
                        self.requested.store(
                            current.requested_generation > current.completed_generation,
                            Ordering::SeqCst,
                        );
                    }
                    Ok::<_, sqlx::Error>(())
                }
                .await;
                if let Err(error) = completion {
                    let mut last = self.last.lock();
                    last.attempt = Some(Instant::now());
                    last.succeeded = false;
                    last.error = Some(format!("snapshot acknowledgment: {error}"));
                    return Err(error.into());
                }
                ctx.progress(format!(
                    "{} windows: {} reused, {} generated, {} pruned",
                    summary.windows, summary.reused, summary.generated, summary.pruned
                ));
                Ok(())
            }
            Err(GenerationError::Cancelled) => Ok(()),
            Err(e) => Err(anyhow::anyhow!("snapshot generation: {e}")),
        }
    }

    /// One pass over the windows from [`SNAPSHOTS_INIT_TIMESTAMP_MS`] to
    /// `end_ms`, as the job runs it (tests pass a fixed `end_ms`). Returns the
    /// windows' metadata in time order.
    pub async fn generate(
        &self,
        end_ms: Timestamp,
    ) -> Result<(Vec<SnapshotMetadata>, PassSummary), GenerationError> {
        let summary = self.run_pass(end_ms, false, None).await?;
        Ok((all_snapshots(&self.content.pool).await?, summary))
    }

    /// The pass a regenerate request runs: every window rebuilt, none reused.
    pub async fn regenerate(
        &self,
        end_ms: Timestamp,
    ) -> Result<(Vec<SnapshotMetadata>, PassSummary), GenerationError> {
        let summary = self.run_pass(end_ms, true, None).await?;
        Ok((all_snapshots(&self.content.pool).await?, summary))
    }

    async fn run_pass(
        &self,
        end_ms: Timestamp,
        rebuild: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<PassSummary, GenerationError> {
        let _running = self.running.lock().await;
        {
            let mut last = self.last.lock();
            last.attempt = Some(Instant::now());
            last.started_ms = Some(chrono::Utc::now().timestamp_millis());
        }
        let started = Instant::now();
        let outcome = self.pass(end_ms, rebuild, cancel).await;
        let mut last = self.last.lock();
        last.finished_ms = Some(chrono::Utc::now().timestamp_millis());
        match &outcome {
            Ok(summary) => {
                info!(
                    rebuild,
                    windows = summary.windows,
                    reused = summary.reused,
                    generated = summary.generated,
                    rekeyed = summary.rekeyed,
                    pruned = summary.pruned,
                    entities = summary.entities_written,
                    bytes = summary.bytes_written,
                    elapsed_ms = crate::shared::casts::millis(started.elapsed()),
                    "Snapshot generation complete"
                );
                last.succeeded = true;
                last.summary = Some(summary.clone());
                last.error = None;
                // A pass over an empty `content.deployments` wrote nothing and
                // is not the interval's generation: it leaves the job due, so
                // the first deployment (a local deploy on a node without a
                // sync worker) gets its windows at the next tick, not
                // SNAPSHOT_GENERATION_INTERVAL_HOURS later. The probe that
                // decides it is one indexed row read per tick.
                if summary.windows == 0 {
                    last.attempt = None;
                }
            }
            Err(e) => {
                last.succeeded = false;
                last.error = Some(e.to_string());
            }
        }
        outcome
    }

    async fn pass(
        &self,
        end_ms: Timestamp,
        rebuild: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<PassSummary, GenerationError> {
        let pool = &self.content.pool;
        // Nothing deployed, nothing to snapshot: an empty database writes no
        // file and no row (the old generator wrote fifteen empty windows), so
        // a stamped host that has synced nothing yet stays empty for
        // `catalyst-restore --replace-empty`. One row probe, not a count.
        let any: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM content.deployments)")
            .fetch_one(pool)
            .await?;
        if !any {
            return Ok(PassSummary::default());
        }
        let division = time_range::divide_time_in_years_months_weeks_and_days(&TimeRange {
            init_timestamp: SNAPSHOTS_INIT_TIMESTAMP_MS,
            end_timestamp: end_ms,
        });
        let saved = saved_rows(pool).await?;
        let mut summary = PassSummary {
            windows: division.intervals.len(),
            ..Default::default()
        };

        for interval in &division.intervals {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(GenerationError::Cancelled);
            }
            // Why the window is written, as `dcl_content_server_snapshot_generation_time` labels
            // it: upstream reads the saved rows inside the window, so a window that grows over
            // smaller ones it now replaces is `replace_multiple_snapshots`.
            let inside: Vec<&TimeRange> = saved
                .iter()
                .map(|s| &s.time_range)
                .filter(|r| {
                    r.init_timestamp >= interval.init_timestamp
                        && r.end_timestamp <= interval.end_timestamp
                })
                .collect();
            let mut why = Why {
                covered: covered_by(interval, &inside),
                multiple: inside.len() > 1,
                ..Why::default()
            };
            if let Some(candidate) = saved.iter().find(|s| !rebuild && s.time_range == *interval) {
                why.outdated = candidate.outdated
                    || snapshot_is_outdated(pool, interval, candidate.generation_timestamp)
                        .await
                        .unwrap_or_else(|e| {
                            warn!(error = %e, "outdated probe failed; regenerating the window");
                            true
                        });
                // A failed count keeps a window that is not outdated: rebuilding
                // every month-old window while the database struggles is the
                // heaviest work at the worst time, and the next pass counts
                // again. An outdated window is rebuilt anyway; it is counted for
                // its label, which names inactive entities first as upstream's does.
                let outdated = why.outdated;
                why.inactive = has_inactive_entities(pool, candidate, end_ms)
                    .await
                    .unwrap_or_else(|e| {
                        if outdated {
                            warn!(error = %e, "inactive-entities count failed; regenerating the outdated window");
                        } else {
                            warn!(error = %e, "inactive-entities count failed; keeping the window until the next pass");
                        }
                        false
                    });
                if !why.outdated && !why.inactive {
                    match self.reusable(candidate).await {
                        Reuse::Verified => {
                            summary.reused += 1;
                            continue;
                        }
                        Reuse::Rekeyed => {
                            summary.reused += 1;
                            summary.rekeyed += 1;
                            continue;
                        }
                        Reuse::No => {}
                    }
                } else if let Some(hash) = candidate.hash.as_deref() {
                    why.stored = self.content.storage.exist(hash).await.unwrap_or(true);
                }
            }
            let reason = if rebuild { "unknown" } else { why.reason() };
            let started = Instant::now();
            let written = generate_window(pool, &self.content.storage, *interval, cancel).await;
            if !matches!(written, Err(GenerationError::Cancelled)) {
                crate::series::snapshot_generated(started, written.is_ok(), interval, reason);
            }
            let written = written?;
            self.verified.lock().insert(written.hash);
            summary.generated += 1;
            summary.entities_written += written.entities;
            summary.bytes_written += written.bytes;
        }

        summary.pruned = prune_outside(pool, &division.intervals).await?;
        if summary.generated + summary.rekeyed + summary.pruned > 0 {
            self.content.deployments_cache.clear();
        }
        Ok(summary)
    }

    /// Reuse is the one path that republishes a hash without recomputing it,
    /// so it is the one path that has to check: `exist()` answers "is there a
    /// file at this key", not whether the bytes hash to it (a 2026-05 bulk
    /// import wrote five snapshots under CIDs from a broken multi-level DAG,
    /// and the frozen windows re-advertised them for months). When bytes and
    /// key disagree the bytes are the truth: the file is re-keyed, the row
    /// follows, and the valid content is kept.
    async fn reusable(&self, candidate: &SavedRow) -> Reuse {
        let Some(advertised) = candidate.hash.as_deref() else {
            return Reuse::No;
        };
        if self.verified.lock().contains(advertised) {
            return Reuse::Verified;
        }
        let storage = &self.content.storage;
        let actual = match storage.stored_content_hash(advertised).await {
            Ok(Some(actual)) => actual,
            Ok(None) => return Reuse::No,
            Err(e) => {
                error!(hash = advertised, error = %e, "Failed to read snapshot content to verify its hash");
                return Reuse::No;
            }
        };
        if actual == advertised {
            self.verified.lock().insert(actual);
            return Reuse::Verified;
        }
        warn!(
            advertised,
            actual, "Stored snapshot does not hash to its advertised CID; re-keying"
        );
        match storage.rekey(advertised, &actual).await {
            Ok(true) => {}
            Ok(false) => return Reuse::No,
            Err(e) => {
                error!(advertised, actual, error = %e, "Failed to re-key snapshot content");
                return Reuse::No;
            }
        }
        match update_snapshot_hash(
            &self.content.pool,
            &candidate.time_range,
            advertised,
            &actual,
        )
        .await
        {
            Ok(true) => {
                self.verified.lock().insert(actual);
                Reuse::Rekeyed
            }
            Ok(false) => {
                warn!(
                    advertised,
                    "Snapshot row already moved by another writer; regenerating"
                );
                Reuse::No
            }
            Err(e) => {
                error!(advertised, actual, error = %e, "Failed to re-key snapshot row");
                Reuse::No
            }
        }
    }
}

/// What upstream's `getReasonForMetric` reads of a window it regenerates. `stored` stays false
/// for a single saved window that is neither outdated nor inactive: it is regenerated only when
/// its file cannot be reused.
#[derive(Default)]
struct Why {
    covered: bool,
    multiple: bool,
    stored: bool,
    inactive: bool,
    outdated: bool,
}

impl Why {
    fn reason(&self) -> &'static str {
        if !self.covered {
            "cover_time_range"
        } else if self.multiple {
            "replace_multiple_snapshots"
        } else if !self.stored {
            "snapshots_not_stored"
        } else if self.inactive {
            "inactive_entities"
        } else if self.outdated {
            "is_outdated"
        } else {
            "unknown"
        }
    }
}

/// Upstream's `isTimeRangeCoveredBy`: the saved windows inside `window`, together, leave none
/// of it uncovered.
fn covered_by(window: &TimeRange, inside: &[&TimeRange]) -> bool {
    let mut ranges = inside.to_vec();
    ranges.sort_by_key(|r| r.init_timestamp);
    let Some(first) = ranges.first() else {
        return false;
    };
    let mut reached = first.end_timestamp;
    for r in &ranges {
        if r.init_timestamp > reached {
            return false;
        }
        reached = reached.max(r.end_timestamp);
    }
    first.init_timestamp <= window.init_timestamp && reached >= window.end_timestamp
}

enum Reuse {
    Verified,
    Rekeyed,
    No,
}

/// One `content.snapshots` row as the generator reads it.
#[derive(Debug, Clone)]
struct SavedRow {
    hash: Option<String>,
    time_range: TimeRange,
    generation_timestamp: Timestamp,
    number_of_entities: i64,
    /// The deleter repair's mark: regenerate whatever the probe says.
    outdated: bool,
}

struct Written {
    hash: String,
    entities: u64,
    bytes: u64,
}

/// A line of the file. Field order and names are the wire (and the CID).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotLine<'a> {
    pub entity_id: &'a str,
    pub entity_type: &'a str,
    pub pointers: &'a [String],
    pub auth_chain: &'a Value,
    pub entity_timestamp: i64,
}

#[derive(sqlx::FromRow)]
struct WindowRow {
    entity_id: String,
    entity_type: String,
    pointers: Vec<String>,
    auth_chain: Value,
    entity_timestamp: i64,
}

/// The population of a snapshot window `[$1, $2]` over `content.deployments
/// d`: its active deployments, tombstoned local scenes left out. Shared by
/// [`WINDOW_SQL`] and [`has_inactive_entities`]'s count, which must agree
/// or a month-old window regenerates at every pass (or never).
macro_rules! window_population {
    () => {
        "d.deleter_deployment IS NULL
      AND d.entity_timestamp BETWEEN $1 AND $2
      AND NOT EXISTS (
          SELECT 1 FROM content.local_entities le
          WHERE le.entity_id = d.entity_id AND le.tombstoned_at IS NOT NULL)"
    };
}

/// The window's active deployments, inclusive at both ends, in file order.
/// The ORDER BY names the table's columns (`d.`): the bare name would bind
/// to the millisecond output column of the same name, a sort no index can
/// serve. Planned per call (`persistent(false)`): a day window is a backward
/// range scan of `deployments_entity_timestamp_entity_id_idx`
/// (`entity_timestamp DESC, entity_id DESC`, this order without a sort),
/// a year window whatever its row count makes cheapest
/// (`METRICS.md`, "Snapshot generator").
const WINDOW_SQL: &str = concat!(
    r#"
    SELECT d.entity_id,
           d.entity_type,
           d.entity_pointers AS pointers,
           d.auth_chain,
           (date_part('epoch', d.entity_timestamp) * 1000)::bigint AS entity_timestamp
    FROM content.deployments d
    WHERE "#,
    window_population!(),
    r#"
    ORDER BY d.entity_timestamp, d.entity_id
"#
);

/// Whether an active deployment in the window landed after `generation_ms`
/// (the old `snapshot_is_outdated`, inclusive window, strict `>`), or a
/// local unpublish since then touched it: a scene tombstoned after the
/// generation shares a pointer with a deployment of the window (the scene
/// itself, which the windows leave out once tombstoned), or the row is
/// stamped at the epoch (the deleter repair's mark before the `outdated`
/// column; a pass checks that column before calling this). The
/// second leg reads the tombstones since the generation
/// (`local_entities_tombstoned_idx`, a handful) and the GIN pointer index. Planned
/// per call (`persistent(false)`): with the values, the planner walks
/// `deployments_local_timestamp_lower_entity_id_idx` from the generation
/// time (the rows landed since, a handful) and filters the window; the
/// generic plan a cached statement falls back to after five calls scans the
/// whole window's range of the `entity_timestamp` index instead (161,758
/// rows and 19,715 buffers against 3 in `METRICS.md`, "Snapshot generator").
pub async fn snapshot_is_outdated(
    pool: &PgPool,
    window: &TimeRange,
    generation_ms: Timestamp,
) -> Result<bool, GenerationError> {
    // Rows the deleter repair marked before `content.snapshots.outdated` existed.
    if generation_ms == 0 {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM content.deployments
             WHERE deleter_deployment IS NULL
               AND entity_timestamp BETWEEN $1 AND $2
               AND local_timestamp > $3)
          OR EXISTS (
             SELECT 1 FROM content.local_entities le
             JOIN content.deployments t ON t.entity_id = le.entity_id
             JOIN content.deployments d ON d.entity_pointers && t.entity_pointers
             WHERE le.tombstoned_at > $3
               AND d.entity_timestamp BETWEEN $1 AND $2)",
    )
    .persistent(false)
    .bind(naive(window.init_timestamp)?)
    .bind(naive(window.end_timestamp)?)
    .bind(naive(generation_ms)?)
    .fetch_one(pool)
    .await?)
}

/// Upstream's inactive-entities check (`snapshotHasInactiveEntities`): a row
/// generated more than a month (`MS_PER_MONTH`, four weeks) before `now_ms`
/// whose window now holds fewer active deployments than it lists, so an
/// entity it lists was overwritten since. The count is the file's own
/// population (`WINDOW_SQL`'s filter, tombstoned local scenes left out), so
/// a window that left those out is not rebuilt at every pass. Served by the
/// partial `deployments_active_entity_timestamp_idx`, an index-only range
/// scan of the window's active rows; without it a year window is a scan of
/// the whole table (`METRICS.md`, "Snapshot inactive-entities count").
/// Planned per call (`persistent(false)`), like the window read.
async fn has_inactive_entities(
    pool: &PgPool,
    row: &SavedRow,
    now_ms: Timestamp,
) -> Result<bool, GenerationError> {
    if row.generation_timestamp >= now_ms - time_range::MS_PER_MONTH {
        return Ok(false);
    }
    let active: i64 = sqlx::query_scalar(concat!(
        "SELECT count(*) FROM content.deployments d WHERE ",
        window_population!()
    ))
    .persistent(false)
    .bind(naive(row.time_range.init_timestamp)?)
    .bind(naive(row.time_range.end_timestamp)?)
    .fetch_one(pool)
    .await?;
    Ok(active < row.number_of_entities)
}

/// The instant a window read is complete as of: the start of the oldest
/// transaction open on this database, or now. Any row the read cannot see
/// belongs to a transaction open at this call or begun after it, and its
/// `local_timestamp` (that transaction's `now()`) is at or after this
/// value, so the outdated probe's strict `>` flags its window on the next
/// pass. Called before the read; a millisecond is taken off because the
/// column carries microseconds and the row stores milliseconds. The
/// sessions are visible because every writer of `content.deployments` runs
/// as this pool's role.
async fn read_horizon_ms(pool: &PgPool) -> Result<Timestamp, GenerationError> {
    let horizon =
        crate::read_horizon::read_horizon(pool, crate::read_horizon::Scope::AnyTransaction).await?;
    Ok(horizon.ms)
}

/// Whether the deleter repair marked a window (`outdated`, or the epoch an
/// older binary still writes during a rolling deploy) that no pass has
/// regenerated yet. A scan of a few dozen rows.
async fn any_marked_window(pool: &PgPool) -> Result<bool, GenerationError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM content.snapshots
                        WHERE outdated OR generation_time = 'epoch'::timestamp)",
    )
    .fetch_one(pool)
    .await?)
}

/// Advisory lock key the generator takes shared while it writes a window's row
/// and the deleter repair takes exclusive while it marks windows outdated.
pub const SNAPSHOT_ROWS_LOCK: i64 = 0x636f_6e74_656e_7473;

/// The `content.system_properties` key counting deleter repairs that superseded rows.
pub const DELETER_REPAIR_RUNS_KEY: &str = "deleter_repair_runs";

/// The deleter repair count, read before a window read and again under the row lock.
async fn deleter_repair_runs<'e>(
    conn: impl sqlx::PgExecutor<'e>,
) -> Result<Option<String>, GenerationError> {
    Ok(
        sqlx::query_scalar("SELECT value FROM content.system_properties WHERE key = $1")
            .bind(DELETER_REPAIR_RUNS_KEY)
            .fetch_optional(conn)
            .await?,
    )
}

async fn generate_window(
    pool: &PgPool,
    storage: &crate::storage::Storage,
    window: TimeRange,
    cancel: Option<&CancellationToken>,
) -> Result<Written, GenerationError> {
    let started = Instant::now();
    let repairs_before = deleter_repair_runs(pool).await?;
    let generation_ms = read_horizon_ms(pool).await?;
    let (bytes, entities) = read_window(pool, &window, cancel).await?;
    let number_of_entities = i32::try_from(entities).map_err(|_| {
        GenerationError::Invalid(format!(
            "snapshot deployment count {entities} overflows the i32 column"
        ))
    })?;
    let (hash, bytes) =
        tokio::task::spawn_blocking(move || (crate::auth::hash_bytes_v1(&bytes), bytes))
            .await
            .map_err(|e| GenerationError::Invalid(format!("hashing task: {e}")))?;
    let size = bytes.len() as u64;
    let bytes = Bytes::from(bytes);
    storage.store(&hash, bytes.clone()).await?;

    let mut tx = pool.begin().await?;
    // The rows lock first: the deleter repair holds it exclusive for a long scan, and the store
    // lock's shared side held across that wait would keep unlink batches and evictions out.
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1)")
        .bind(SNAPSHOT_ROWS_LOCK)
        .execute(&mut *tx)
        .await?;
    // As a deploy does: under the shared store lock until the row commits, the file is stored
    // again if an unlink batch removed an old orphan with this hash since the store above; a
    // later batch sees the row.
    crate::storage::gc::store_for_row(&mut tx, storage, &hash, bytes).await?;
    // A repair that committed since the read may have superseded rows the file lists: keep its mark.
    let outdated = deleter_repair_runs(&mut *tx).await? != repairs_before;
    let gone: Vec<Option<String>> = sqlx::query_scalar(
        "WITH gone AS (
             DELETE FROM content.snapshots
             WHERE init_timestamp >= $1 AND end_timestamp <= $2
             RETURNING hash, init_timestamp, end_timestamp)
         SELECT hash FROM gone ORDER BY init_timestamp, end_timestamp",
    )
    .bind(naive(window.init_timestamp)?)
    .bind(naive(window.end_timestamp)?)
    .fetch_all(&mut *tx)
    .await?;
    let replaced: Vec<String> = gone.into_iter().flatten().filter(|h| *h != hash).collect();
    sqlx::query(
        "INSERT INTO content.snapshots
             (hash, init_timestamp, end_timestamp, replaced_hashes, number_of_entities, generation_time, outdated)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&hash)
    .bind(naive(window.init_timestamp)?)
    .bind(naive(window.end_timestamp)?)
    .bind(&replaced)
    .bind(number_of_entities)
    .bind(naive(generation_ms)?)
    .bind(outdated)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    info!(
        hash,
        window = time_range::interval_size_label(&window),
        init = window.init_timestamp,
        end = window.end_timestamp,
        entities,
        bytes = size,
        replaced = replaced.len(),
        elapsed_ms = crate::shared::casts::millis(started.elapsed()),
        "Snapshot generated"
    );
    Ok(Written {
        hash,
        entities,
        bytes: size,
    })
}

/// The file bytes and the line count. Rows stream from one connection into
/// the buffer; the buffer is the whole file (the store takes it whole).
async fn read_window(
    pool: &PgPool,
    window: &TimeRange,
    cancel: Option<&CancellationToken>,
) -> Result<(Vec<u8>, u64), GenerationError> {
    let mut buf = Vec::with_capacity(64 * 1024);
    buf.extend_from_slice(SNAPSHOT_HEADER.as_bytes());
    buf.push(b'\n');
    let mut rows = sqlx::query_as::<_, WindowRow>(WINDOW_SQL)
        .persistent(false)
        .bind(naive(window.init_timestamp)?)
        .bind(naive(window.end_timestamp)?)
        .fetch(pool);
    let mut count = 0u64;
    while let Some(row) = rows.try_next().await? {
        write_line(
            &mut buf,
            &SnapshotLine {
                entity_id: &row.entity_id,
                entity_type: &row.entity_type,
                pointers: &row.pointers,
                auth_chain: &row.auth_chain,
                entity_timestamp: row.entity_timestamp,
            },
        )?;
        count += 1;
        if count.is_multiple_of(CANCEL_CHECK_ROWS)
            && cancel.is_some_and(CancellationToken::is_cancelled)
        {
            return Err(GenerationError::Cancelled);
        }
    }
    Ok((buf, count))
}

pub fn write_line(buf: &mut Vec<u8>, line: &SnapshotLine<'_>) -> Result<(), GenerationError> {
    serde_json::to_writer(&mut *buf, line).map_err(|e| GenerationError::Invalid(e.to_string()))?;
    buf.push(b'\n');
    Ok(())
}

async fn saved_rows(pool: &PgPool) -> Result<Vec<SavedRow>, GenerationError> {
    let rows: Vec<(
        Option<String>,
        NaiveDateTime,
        NaiveDateTime,
        NaiveDateTime,
        i32,
        bool,
    )> = sqlx::query_as(
        "SELECT hash, init_timestamp, end_timestamp, generation_time, number_of_entities, outdated
         FROM content.snapshots",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(hash, init, end, generated, entities, outdated)| SavedRow {
                hash,
                time_range: TimeRange {
                    init_timestamp: init.and_utc().timestamp_millis(),
                    end_timestamp: end.and_utc().timestamp_millis(),
                },
                generation_timestamp: generated.and_utc().timestamp_millis(),
                number_of_entities: i64::from(entities),
                outdated,
            },
        )
        .collect())
}

/// Every stored snapshot, oldest window first, as `/snapshots` serves them
/// ([`crate::queries::all_snapshots`]: a row without a hash is left out).
pub async fn all_snapshots(pool: &PgPool) -> Result<Vec<SnapshotMetadata>, GenerationError> {
    Ok(crate::queries::all_snapshots(pool).await?)
}

/// Pinned to the old hash as well as the window, so two repairs racing for
/// one row cannot both claim it: the second matches nothing and regenerates.
async fn update_snapshot_hash(
    pool: &PgPool,
    window: &TimeRange,
    old_hash: &str,
    new_hash: &str,
) -> Result<bool, GenerationError> {
    let done = sqlx::query(
        "UPDATE content.snapshots SET hash = $1
         WHERE hash = $2 AND init_timestamp = $3 AND end_timestamp = $4",
    )
    .bind(new_hash)
    .bind(old_hash)
    .bind(naive(window.init_timestamp)?)
    .bind(naive(window.end_timestamp)?)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Deletes every row whose window is not one of `windows` (a division from
/// another genesis, a remainder-era row); their contents were folded into a
/// current window, whose row replaced them, or were never whole days.
async fn prune_outside(pool: &PgPool, windows: &[TimeRange]) -> Result<usize, GenerationError> {
    let inits = windows
        .iter()
        .map(|w| naive(w.init_timestamp))
        .collect::<Result<Vec<_>, _>>()?;
    let ends = windows
        .iter()
        .map(|w| naive(w.end_timestamp))
        .collect::<Result<Vec<_>, _>>()?;
    let pruned = sqlx::query(
        "DELETE FROM content.snapshots s
         WHERE NOT EXISTS (
             SELECT 1 FROM unnest($1::timestamp[], $2::timestamp[]) AS w(init_timestamp, end_timestamp)
             WHERE w.init_timestamp = s.init_timestamp AND w.end_timestamp = s.end_timestamp)",
    )
    .bind(&inits)
    .bind(&ends)
    .execute(pool)
    .await?
    .rows_affected();
    if pruned > 0 {
        info!(pruned, "Pruned snapshot rows outside the division windows");
    }
    Ok(crate::shared::casts::to_usize(pruned))
}

/// Milliseconds since the epoch as the UTC `timestamp without time zone`
/// the columns hold.
fn naive(ms: Timestamp) -> Result<NaiveDateTime, GenerationError> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.naive_utc())
        .ok_or_else(|| GenerationError::Invalid(format!("timestamp {ms} ms is out of range")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn one_tick(generator: Arc<SnapshotGenerator>) -> anyhow::Result<()> {
        let jobs = Jobs::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        jobs.spawn("test-tick", move |ctx| async move {
            let result = generator.tick(ctx).await;
            tx.send(result).unwrap();
            Ok(())
        });
        let result = rx.await.unwrap();
        jobs.shutdown(Duration::from_secs(2)).await;
        result
    }

    #[tokio::test]
    async fn a_failed_forced_pass_keeps_its_generation_and_failure_backoff() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let node = crate::tests::support::TestNode::with_pool_settings(
            "snapshot-failure-backoff",
            pool.clone(),
            crate::Settings::for_tests(),
        )
        .await;
        let generator =
            SnapshotGenerator::new(node.state.clone(), false, Settings::from_hours(6).unwrap());
        crate::operator_control::request_snapshot(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        sqlx::query("ALTER TABLE content.deployments RENAME TO deployments_held")
            .execute(&pool)
            .await
            .unwrap();
        assert!(one_tick(generator.clone()).await.is_err());
        let failed_at = generator.last.lock().attempt.unwrap();
        sqlx::query("ALTER TABLE content.deployments_held RENAME TO deployments")
            .execute(&pool)
            .await
            .unwrap();
        for _ in 0..3 {
            assert!(one_tick(generator.clone()).await.is_ok());
            assert_eq!(generator.last.lock().attempt, Some(failed_at));
            assert_eq!(
                crate::operator_control::read_snapshot(&pool)
                    .await
                    .unwrap()
                    .completed_generation,
                0
            );
        }
        // New requests coalesce without bypassing a failed pass's cooldown.
        crate::operator_control::request_snapshot(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        assert!(one_tick(generator.clone()).await.is_ok());
        assert_eq!(generator.last.lock().attempt, Some(failed_at));
        generator.last.lock().attempt = Some(Instant::now() - RETRY_AFTER_FAILURE);
        assert!(one_tick(generator).await.is_ok());
        let intent = crate::operator_control::read_snapshot(&pool).await.unwrap();
        assert_eq!(intent.requested_generation, intent.completed_generation);
    }

    #[tokio::test]
    async fn failed_generation_acknowledgment_keeps_the_failure_cooldown() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let node = crate::tests::support::TestNode::with_pool_settings(
            "snapshot-ack-backoff",
            pool.clone(),
            crate::Settings::for_tests(),
        )
        .await;
        let generator =
            SnapshotGenerator::new(node.state.clone(), false, Settings::from_hours(6).unwrap());
        crate::operator_control::request_snapshot(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        sqlx::raw_sql("CREATE FUNCTION content.reject_snapshot_ack() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.completed_generation > OLD.completed_generation THEN RAISE EXCEPTION 'ack unavailable'; END IF; RETURN NEW; END; $$; \
            CREATE TRIGGER reject_snapshot_ack BEFORE UPDATE ON content.snapshot_control FOR EACH ROW EXECUTE FUNCTION content.reject_snapshot_ack();")
            .execute(&pool).await.unwrap();
        assert!(one_tick(generator.clone()).await.is_err());
        let failed_at = generator.last.lock().attempt.unwrap();
        for _ in 0..3 {
            assert!(one_tick(generator.clone()).await.is_ok());
            assert_eq!(generator.last.lock().attempt, Some(failed_at));
            assert_eq!(
                crate::operator_control::read_snapshot(&pool)
                    .await
                    .unwrap()
                    .completed_generation,
                0
            );
        }
        sqlx::query("DROP TRIGGER reject_snapshot_ack ON content.snapshot_control")
            .execute(&pool)
            .await
            .unwrap();
        generator.last.lock().attempt = Some(Instant::now() - RETRY_AFTER_FAILURE);
        assert!(one_tick(generator).await.is_ok());
        assert_eq!(
            crate::operator_control::read_snapshot(&pool)
                .await
                .unwrap()
                .completed_generation,
            1
        );
    }

    #[tokio::test]
    async fn a_request_during_a_pass_remains_pending_and_a_successor_finishes_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(5).await else {
            return;
        };
        let replica = sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let node = crate::tests::support::TestNode::with_pool_settings(
            "snapshot-generation-race",
            pool.clone(),
            crate::Settings::for_tests(),
        )
        .await;
        let generator =
            SnapshotGenerator::new(node.state.clone(), false, Settings::from_hours(6).unwrap());
        let mut command = replica.acquire().await.unwrap();
        let first = crate::operator_control::request_snapshot(&mut command)
            .await
            .unwrap();
        let mut blocked = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE content.deployments IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocked)
            .await
            .unwrap();
        let jobs = Jobs::new();
        jobs.spawn("snapshot-race", {
            let generator = generator.clone();
            move |ctx| async move { generator.tick(ctx).await }
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE relation = 'content.deployments'::regclass AND NOT granted AND mode = 'AccessShareLock')",
                ).fetch_one(&pool).await.unwrap();
                if waiting { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let second = crate::operator_control::request_snapshot(&mut command)
            .await
            .unwrap();
        blocked.rollback().await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !jobs
                .report()
                .iter()
                .any(|j| j.name == "snapshot-race" && j.state == crate::jobs::JobState::Finished)
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let after = crate::operator_control::read_snapshot(&pool).await.unwrap();
        assert_eq!(after.completed_generation, first.requested_generation);
        assert_eq!(after.requested_generation, second.requested_generation);
        assert!(generator.report().requested);
        assert!(jobs.shutdown(Duration::from_secs(2)).await.is_empty());

        // A fresh generator has no in-memory request, but still observes the
        // outstanding command. Its successful pass completes only that generation.
        let successor =
            SnapshotGenerator::new(node.state.clone(), false, Settings::from_hours(6).unwrap());
        let jobs = Jobs::new();
        jobs.spawn("snapshot-successor", move |ctx| async move {
            successor.tick(ctx).await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let state = crate::operator_control::read_snapshot(&replica)
                    .await
                    .unwrap();
                if state.completed_generation == second.requested_generation {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(jobs.shutdown(Duration::from_secs(2)).await.is_empty());
    }

    #[tokio::test]
    async fn cancellation_while_waiting_for_the_lease_session_keeps_the_request_pending() {
        let Some(pool) = crate::db::scratch::isolated_pool(5).await else {
            return;
        };
        let node = crate::tests::support::TestNode::with_pool_settings(
            "snapshot-ack-cancel",
            pool.clone(),
            crate::Settings::for_tests(),
        )
        .await;
        let generator =
            SnapshotGenerator::new(node.state.clone(), false, Settings::from_hours(6).unwrap());
        let mut conn = pool.acquire().await.unwrap();
        let requested = crate::operator_control::request_snapshot(&mut conn)
            .await
            .unwrap();
        drop(conn);
        let jobs = Jobs::with_leases(
            pool.clone(),
            crate::jobs::LeaseSettings {
                keepalive: Duration::from_secs(30),
                ..Default::default()
            },
        );
        let (context_tx, context_rx) = tokio::sync::oneshot::channel();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel();
        let mut start = Some((context_tx, go_rx));
        jobs.spawn_leased("snapshot-ack-cancel", {
            let generator = generator.clone();
            move |ctx| {
                let (context_tx, go_rx) = start.take().unwrap();
                let generator = generator.clone();
                async move {
                    context_tx.send(ctx.clone()).ok().unwrap();
                    go_rx.await.unwrap();
                    generator.tick(ctx).await
                }
            }
        });
        let ctx = context_rx.await.unwrap();
        let lease = ctx.lease().unwrap().clone();
        let (holding_tx, holding_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let held = tokio::spawn(async move {
            lease
                .with_connection(move |_| {
                    Box::pin(async move {
                        holding_tx.send(()).unwrap();
                        release_rx.await.unwrap();
                        Ok(())
                    })
                })
                .await
                .unwrap();
        });
        holding_rx.await.unwrap();
        go_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while generator.report().last_finished_ms.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        ctx.cancel.cancel();
        release_tx.send(()).unwrap();
        held.await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !jobs.report().iter().any(|j| {
                j.name == "snapshot-ack-cancel" && j.state == crate::jobs::JobState::Finished
            }) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            crate::operator_control::read_snapshot(&pool).await.unwrap(),
            requested
        );
        assert!(jobs.shutdown(Duration::from_secs(2)).await.is_empty());
    }

    /// The old generator serialized its `SnapshotSyncDeployment` (these five
    /// fields in this order, camelCase) with `serde_json::to_string` and a
    /// newline; the auth chain came back from the `json` column as a
    /// `serde_json::Value`, whose maps are sorted without `preserve_order`.
    #[test]
    fn a_line_is_the_old_serialization() {
        let chain = json!([
            {"type": "SIGNER", "payload": "0xabc", "signature": ""},
            {"type": "ECDSA_SIGNED_ENTITY", "payload": "bafyid", "signature": "0x01"}
        ]);
        let pointers = vec!["0,0".to_string(), "urn:decentraland:ethereum:x".to_string()];
        let mut buf = Vec::new();
        write_line(
            &mut buf,
            &SnapshotLine {
                entity_id: "bafyid",
                entity_type: "scene",
                pointers: &pointers,
                auth_chain: &chain,
                entity_timestamp: 1_600_000_000_123,
            },
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "{\"entityId\":\"bafyid\",\"entityType\":\"scene\",\"pointers\":[\"0,0\",\"urn:decentraland:ethereum:x\"],\
             \"authChain\":[{\"payload\":\"0xabc\",\"signature\":\"\",\"type\":\"SIGNER\"},\
             {\"payload\":\"bafyid\",\"signature\":\"0x01\",\"type\":\"ECDSA_SIGNED_ENTITY\"}],\
             \"entityTimestamp\":1600000000123}\n"
        );
    }

    /// The sync reader's line type parses what the generator writes, and the
    /// header is the line it skips (`###`).
    #[test]
    fn the_sync_reader_parses_a_generated_file() {
        let chain = json!([{"type": "SIGNER", "payload": "0xabc"}]);
        let pointers = vec!["0xabc".to_string()];
        let mut buf = format!("{SNAPSHOT_HEADER}\n").into_bytes();
        for (id, ts) in [("bafya", 1_000), ("bafyb", 2_000)] {
            write_line(
                &mut buf,
                &SnapshotLine {
                    entity_id: id,
                    entity_type: "profile",
                    pointers: &pointers,
                    auth_chain: &chain,
                    entity_timestamp: ts,
                },
            )
            .unwrap();
        }
        let text = String::from_utf8(buf).unwrap();
        let mut lines = text.lines();
        assert!(lines.next().unwrap().starts_with("###"));
        let parsed: Vec<crate::sync_types::SyncDeployment> =
            lines.map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].entity_id, "bafya");
        assert_eq!(parsed[1].entity_timestamp, 2_000);
        assert_eq!(parsed[1].local_timestamp, None);
    }

    /// The `reason` label follows upstream's `getReasonForMetric`, first match wins.
    #[test]
    fn the_generation_reason_follows_upstreams_order() {
        let range = |init, end| TimeRange {
            init_timestamp: init,
            end_timestamp: end,
        };
        let month = range(0, 28);
        let weeks: Vec<TimeRange> = (0..4).map(|w| range(w * 7, (w + 1) * 7)).collect();
        assert!(covered_by(&month, &weeks.iter().collect::<Vec<_>>()));
        assert!(!covered_by(&month, &weeks[..3].iter().collect::<Vec<_>>()));
        assert!(!covered_by(&month, &[&weeks[0], &weeks[2], &weeks[3]]));
        assert!(!covered_by(&month, &[]));

        let single = Why {
            covered: true,
            stored: true,
            ..Why::default()
        };
        for (why, reason) in [
            (Why::default(), "cover_time_range"),
            (
                Why {
                    covered: true,
                    multiple: true,
                    ..Why::default()
                },
                "replace_multiple_snapshots",
            ),
            (
                Why {
                    stored: false,
                    inactive: true,
                    outdated: true,
                    ..single
                },
                "snapshots_not_stored",
            ),
            (
                Why {
                    inactive: true,
                    outdated: true,
                    ..single
                },
                "inactive_entities",
            ),
            (
                Why {
                    outdated: true,
                    ..single
                },
                "is_outdated",
            ),
        ] {
            assert_eq!(why.reason(), reason);
        }
    }

    #[test]
    fn zero_hours_turns_generation_off() {
        assert_eq!(Settings::from_hours(0), None);
        let s = Settings::from_hours(DEFAULT_INTERVAL_HOURS).unwrap();
        assert_eq!(s.interval, Duration::from_secs(6 * 3600));
        assert_eq!(s.tick, TICK);
    }

    #[test]
    fn naive_round_trips_milliseconds_as_utc() {
        let t = naive(1_577_836_800_123).unwrap();
        assert_eq!(t.to_string(), "2020-01-01 00:00:00.123");
        assert_eq!(t.and_utc().timestamp_millis(), 1_577_836_800_123);
    }

    /// A window waiting behind the deleter repair's rows lock holds no store lock: an unlink batch
    /// takes the exclusive side meanwhile, and the window is written once the repair ends.
    #[tokio::test]
    async fn a_window_waiting_for_the_rows_lock_leaves_the_store_lock_free() {
        use crate::db::scratch::{OwnedDatabase, Schema};
        crate::tests::support::require_test_db!(
            Some(db) = OwnedDatabase::new("snapshot-rows", Schema::Full, 4).await
        );
        let (storage, root) = crate::sync_test_support::temp_storage("snapshot-rows").await;
        let _root = crate::sync_test_support::RemoveOnDrop(root);
        let window = TimeRange {
            init_timestamp: 0,
            end_timestamp: 86_400_000,
        };

        let mut repair = db.pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SNAPSHOT_ROWS_LOCK)
            .execute(&mut *repair)
            .await
            .unwrap();
        let generating = tokio::spawn({
            let (pool, storage) = (db.pool.clone(), storage.clone());
            async move { generate_window(&pool, &storage, window, None).await }
        });
        let waiting = || async {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_locks
                 WHERE locktype = 'advisory' AND mode = 'ShareLock' AND NOT granted
                   AND (classid::bigint << 32 | objid::bigint) = $1)",
            )
            .bind(SNAPSHOT_ROWS_LOCK)
            .fetch_one(&db.pool)
            .await
            .unwrap()
        };
        while !waiting().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let unlinking =
            crate::storage::gc::lock_store_exclusive_within(&db.pool, Duration::from_secs(1))
                .await
                .expect("the waiting window holds no store lock");
        unlinking.rollback().await.unwrap();

        repair.rollback().await.unwrap();
        let written = generating.await.unwrap().unwrap();
        assert!(storage.exist(&written.hash).await.unwrap());
    }

    /// A window's file is checked again under the shared store lock with its row: an unlink batch
    /// holding the exclusive side when the file was stored (removing an old orphan with the same
    /// hash) holds the row back, and the file is stored again once the batch ends.
    #[tokio::test]
    async fn a_window_file_an_unlink_batch_removed_is_stored_again_with_its_row() {
        use crate::db::scratch::{OwnedDatabase, Schema};
        // Its own database: the store lock is per database, and no other test may hold it.
        crate::tests::support::require_test_db!(
            Some(db) = OwnedDatabase::new("snapshot-lock", Schema::Full, 4).await
        );
        let (storage, root) = crate::sync_test_support::temp_storage("snapshot-lock").await;
        let _root = crate::sync_test_support::RemoveOnDrop(root);
        let window = TimeRange {
            init_timestamp: 0,
            end_timestamp: 86_400_000,
        };

        let unlinking = crate::storage::gc::lock_store_exclusive(&db.pool)
            .await
            .unwrap();
        let generating = tokio::spawn({
            let (pool, storage) = (db.pool.clone(), storage.clone());
            async move { generate_window(&pool, &storage, window, None).await }
        });
        while crate::tests::support::store_lock_waiters(&db.pool, "ShareLock")
            .await
            .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM content.snapshots")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(rows, 0, "no row while the batch holds the lock");
        let mut stored = Vec::new();
        let mut ids = storage.all_file_ids(None);
        while let Some(id) = ids.next().await.unwrap() {
            stored.push(id);
        }
        let [hash] = stored.as_slice() else {
            panic!("one window file: {stored:?}");
        };
        storage.delete_strict(hash).await.unwrap();
        unlinking.rollback().await.unwrap();

        let written = generating.await.unwrap().unwrap();
        assert_eq!(&written.hash, hash);
        assert!(storage.exist(hash).await.unwrap(), "stored again");
        let named: i64 =
            sqlx::query_scalar("SELECT count(*) FROM content.snapshots WHERE hash = $1")
                .bind(hash)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(named, 1);
    }
}
