//! The bake queue of the imposter publications (`IMPOSTERS_DIR`), kept as
//! rows of `ops.imposter_bakes` ([`PgBakeRows`]) so every replica's misses
//! reach the one baker: a row per tile of the bake realm
//! (`BVIMPOSTERS_BAKE_REALM`), `queued`, `baking` or `resting`.
//!
//! Any replica queues a missed tile ([`RowBakes::enqueue`]): detached from
//! the request, which never waits on the enqueue. A row is of one of two
//! classes, decided by the asking replica from the publications and stored
//! in `rebake`: a tile with no published archive, or a rebake of a tile that
//! has one under another crc. Tiles never baked come first: a rebake is
//! queued only while fewer than `BVIMPOSTERS_BAKE_QUEUE_DEPTH` rows of the
//! realm are `queued` or `baking`, a never-baked tile while fewer than that
//! many never-baked rows are, so queued rebakes never keep one out (at most
//! twice the depth is open across the fleet), and each class has its own
//! pause, asked tiles and enqueue slots on a replica. The process holding
//! the `imposters-bake` lease claims the never-baked rows of its realm
//! before its rebakes, oldest first within each ([`BakeRows::claim`], `FOR
//! UPDATE SKIP LOCKED`), which draws the row's `claims` from a sequence and moves
//! `not_before` to the claim's expiry (the bake timeout plus a grace); every
//! later write of that bake names the `claims` it drew, so a late one writes
//! nothing, even on a row deleted and made again. A `baking` row is not
//! claimable; an expired one is its baker's death, counted as a failed bake
//! ([`BakeRows::reclaim`]), and one no baker reclaimed for
//! [`BAKING_RETENTION`] is queued again by any replica's sweep.
//!
//! A finished bake leaves the row `resting` until `not_before`: the bake
//! cooldown, or the refusal time once `failures` reaches
//! `BVIMPOSTERS_BAKE_MAX_FAILURES`. A miss queues a resting row again only
//! past that time, with its failures kept; a kept bake resets them. A bake
//! that kept nothing because its archives could not be published, or
//! conflict with healthy ones, rests without counting. A realm that is not
//! ready gives the tile back uncounted, and so does a lost lease or a
//! shutdown while the renderer runs; once the harvest has started it is
//! awaited and its own outcome written.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

use crate::imposters::bake::{self, BakeConfig, BakeConflict, BakeTarget, PublishUnavailable};
use crate::imposters::key::TileKey;
use crate::jobs::{Jobs, PeriodicCfg};

/// One replica asks for the same tile at most this often.
const SAME_TILE_PAUSE: Duration = Duration::from_secs(30);
/// A replica asks for nothing this long after an enqueue that found the
/// queue full or failed.
const IDLE_PAUSE: Duration = Duration::from_secs(5);
/// Enqueue statements one replica runs at once for each class of row.
const ENQUEUES_IN_FLIGHT: usize = 2;
const ENQUEUE_TIMEOUT: Duration = Duration::from_secs(10);
/// Class reads (one ledger probe per realm directory) one replica runs at
/// once; a miss past them asks nothing, and its next miss asks again.
const CLASS_READS_IN_FLIGHT: usize = 8;
/// How long a class read may take before the miss asks nothing.
const CLASS_READ_TIMEOUT: Duration = Duration::from_secs(2);
/// Tiles one replica remembers as published, so their misses read nothing:
/// nothing removes an archive, so the answer holds.
const MAX_KNOWN_PUBLISHED: usize = 100_000;
const MAX_ASKED: usize = 10_000;
/// How long a tile waits for a realm whose `/about` is not a 200.
const REALM_RETRY: Duration = Duration::from_secs(60);
const SWEEP_INTERVAL: Duration = Duration::from_secs(3600);
/// A failed tile's row is kept this long past its `not_before`.
const FAILURE_RETENTION: Duration = Duration::from_secs(7 * 24 * 3600);
/// A queued row with no failures that no baker took is dropped at this
/// age; one with failures is kept [`FAILURE_RETENTION`], so its count holds.
const QUEUED_RETENTION: Duration = Duration::from_secs(3600);
/// A `baking` row no baker reclaimed is queued again this long past its
/// expiry: a live baker reclaims at the expiry itself.
const BAKING_RETENTION: Duration = Duration::from_secs(3600);
const STATUS_TTL: Duration = Duration::from_secs(10);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ERROR_CHARS: usize = 500;
/// Outcome writes refused for a reason of their own ([`transient`] false)
/// before the baker writes the outcome once more without its error text.
const SETTLE_ATTEMPTS: u32 = 5;
/// Rows a status read lists at most.
const SNAPSHOT_ROWS: i64 = 200;

/// What an enqueue did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enqueued {
    Queued,
    /// The realm's depth is taken.
    Full,
    /// The tile is already queued or baking.
    Present,
    /// The tile rests for this long yet.
    Resting(Duration),
    /// Another replica held the realm's enqueue lock.
    Busy,
}

impl Enqueued {
    pub fn queued(self) -> bool {
        self == Self::Queued
    }
}

/// What a sweep did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    pub deleted: u64,
    /// `baking` rows without a baker, queued again.
    pub requeued: u64,
}

/// A claimed tile: `claims` fences every later write of this bake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claim {
    pub tile: TileKey,
    pub claims: i64,
    /// The failures the row held when claimed.
    pub failures: u32,
}

/// A tile refused until `until` (Unix seconds) after `failures` failed bakes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub tile: TileKey,
    pub until: u64,
    pub failures: u32,
}

/// The queue as `/status` shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// In claim order: never-baked tiles, then rebakes, oldest first.
    pub queued: Vec<TileKey>,
    /// The ones of `queued` that are rebakes.
    pub rebakes: Vec<TileKey>,
    pub baking: Vec<TileKey>,
    pub refused: Vec<Refused>,
}

/// The waits and bounds of the queue; tests shorten them.
#[derive(Clone, Debug)]
pub struct Policy {
    /// How long a baked tile rests, whatever crc a later miss asks for.
    pub cooldown: Duration,
    /// Failed bakes in a row before a tile is refused for `refusal`.
    pub max_failures: u32,
    pub refusal: Duration,
    /// How long a claim lasts: the bake timeout plus a grace.
    pub lease: Duration,
    pub realm_retry: Duration,
    /// How often the baker looks for a queued row and retries a failed write.
    pub poll: Duration,
}

impl Policy {
    pub fn new(max_failures: u32, refusal: Duration, bake_timeout: Duration) -> Self {
        Self {
            cooldown: bake::BAKE_COOLDOWN,
            max_failures,
            refusal,
            lease: bake_timeout + bake::HOLD_GRACE,
            realm_retry: REALM_RETRY,
            poll: bake::POLL,
        }
    }

    /// The failures and rest of a row whose bake failed as its tile's own.
    fn failed(&self, claim: &Claim) -> (u32, Duration) {
        let failures = claim.failures.saturating_add(1);
        let rest = if failures >= self.max_failures {
            self.refusal
        } else {
            self.cooldown
        };
        (failures, rest)
    }
}

/// The stored queue. Every time is the database's own clock.
#[async_trait::async_trait]
pub trait BakeRows: Send + Sync + std::fmt::Debug {
    /// Queues `tile` of `realm` unless its row is queued, baking or resting
    /// before its time, or its class is full: for a `rebake`, `depth` rows
    /// of `realm` already queued or baking; for a tile never baked, `depth`
    /// such rows that are no rebakes. The tile's own row is looked at first.
    async fn enqueue(
        &self,
        realm: &str,
        tile: TileKey,
        rebake: bool,
        depth: usize,
    ) -> Result<Enqueued>;
    /// Rests every expired `baking` row of any realm, counting a failed
    /// bake; answers how many.
    async fn reclaim(&self, policy: &Policy) -> Result<u64>;
    /// Claims a due `queued` row of `realm` for `lease`, under a `claims`
    /// no claim had before: the oldest never-baked tile, and the oldest
    /// rebake only when none is due.
    async fn claim(&self, realm: &str, lease: Duration) -> Result<Option<Claim>>;
    /// Rests the claimed row for `rest` with `failures`; `false` when the
    /// claim is no longer the row's.
    async fn rest(
        &self,
        realm: &str,
        claim: &Claim,
        failures: u32,
        rest: Duration,
        error: Option<&str>,
    ) -> Result<bool>;
    /// Gives the claimed row back to the queue, claimable after `after`,
    /// its failures and its place kept; `false` when the claim is no longer
    /// the row's.
    async fn release(&self, realm: &str, claim: &Claim, after: Duration) -> Result<bool>;
    /// Deletes rested rows without failures, failed rows
    /// [`FAILURE_RETENTION`] past their time, queued rows without failures
    /// older than [`QUEUED_RETENTION`] and queued rows with failures older
    /// than [`FAILURE_RETENTION`], then queues again, as new, the `baking` rows
    /// [`BAKING_RETENTION`] past their expiry.
    async fn sweep(&self) -> Result<Swept>;
    /// The open rows of `realm` and its tiles refused at `max_failures`.
    async fn snapshot(&self, realm: &str, max_failures: u32) -> Result<Snapshot>;
}

/// The production queue: `ops.imposter_bakes`.
#[derive(Clone, Debug)]
pub struct PgBakeRows {
    pool: sqlx::PgPool,
}

impl PgBakeRows {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

fn level_of(tile: &TileKey) -> i16 {
    i16::from(tile.level)
}

fn failures_of(failures: u32) -> i32 {
    i32::try_from(failures).unwrap_or(i32::MAX)
}

fn stored_tile(level: i16, x: i32, y: i32) -> Result<TileKey> {
    u8::try_from(level)
        .ok()
        .and_then(|level| TileKey::new(level, x, y))
        .with_context(|| format!("ops.imposter_bakes holds no tile at {level}/{x},{y}"))
}

/// `error` as a row stores it: at most [`MAX_ERROR_CHARS`], each control
/// character (a NUL, which a `text` value refuses, included) a space.
fn capped(error: &str) -> String {
    error
        .chars()
        .take(MAX_ERROR_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Whether a failed outcome write may succeed when repeated unchanged: the
/// connection, the pool, a cancelled or timed-out statement, a server that
/// is shutting down or out of resources, a deadlock. Any other error, one
/// this does not know included, is the write's own.
fn transient(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<sqlx::Error>())
        .any(|e| match e {
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed
            | sqlx::Error::WorkerCrashed => true,
            sqlx::Error::Database(db) => db.code().is_some_and(|code| {
                ["08", "40", "53", "57"]
                    .iter()
                    .any(|class| code.starts_with(class))
                    || code == "55P03"
            }),
            _ => false,
        })
}

impl PgBakeRows {
    /// The enqueue under the realm's lock, which `tx` holds.
    async fn enqueue_locked(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        realm: &str,
        tile: TileKey,
        rebake: bool,
        depth: usize,
    ) -> Result<Enqueued> {
        let held: Option<(String, f64)> = sqlx::query_as(
            "SELECT status, \
                    extract(epoch FROM not_before - timezone('UTC', now()))::float8 \
               FROM ops.imposter_bakes \
              WHERE realm = $1 AND level = $2 AND x = $3 AND y = $4",
        )
        .bind(realm)
        .bind(level_of(&tile))
        .bind(tile.x)
        .bind(tile.y)
        .fetch_optional(&mut **tx)
        .await
        .with_context(|| format!("reading the bake row of {}", tile.label()))?;
        match held {
            Some((status, _)) if status != "resting" => return Ok(Enqueued::Present),
            Some((_, rest)) if rest > 0.0 => {
                let rest = Duration::try_from_secs_f64(rest).unwrap_or(Duration::MAX);
                return Ok(Enqueued::Resting(rest));
            }
            _ => {}
        }
        // A rebake counts every open row; a tile never baked, no rebake.
        let open: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ops.imposter_bakes \
              WHERE status IN ('queued', 'baking') AND realm = $1 \
                AND ($2 OR NOT rebake)",
        )
        .bind(realm)
        .bind(rebake)
        .fetch_one(&mut **tx)
        .await
        .context("counting the open bakes")?;
        if open >= i64::try_from(depth).unwrap_or(i64::MAX) {
            return Ok(Enqueued::Full);
        }
        // A claim or an outcome takes no lock: the row is written only as read.
        let queued = sqlx::query(
            "INSERT INTO ops.imposter_bakes (realm, level, x, y, rebake) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (realm, level, x, y) DO UPDATE \
               SET status = 'queued', rebake = EXCLUDED.rebake, \
                   queued_at = timezone('UTC', now()), \
                   not_before = timezone('UTC', now()), updated_at = timezone('UTC', now()) \
               WHERE imposter_bakes.status = 'resting' \
                 AND imposter_bakes.not_before <= timezone('UTC', now())",
        )
        .bind(realm)
        .bind(level_of(&tile))
        .bind(tile.x)
        .bind(tile.y)
        .bind(rebake)
        .execute(&mut **tx)
        .await
        .with_context(|| format!("queueing the bake of {}", tile.label()))?
        .rows_affected();
        Ok(if queued > 0 {
            Enqueued::Queued
        } else {
            Enqueued::Present
        })
    }
}

#[async_trait::async_trait]
impl BakeRows for PgBakeRows {
    async fn enqueue(
        &self,
        realm: &str,
        tile: TileKey,
        rebake: bool,
        depth: usize,
    ) -> Result<Enqueued> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("opening the bake enqueue")?;
        // The count and the insert of two replicas must not interleave, or
        // both pass the realm's depth.
        let alone: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(\
               hashtextextended('ops.imposter_bakes:enqueue:' || $1, 0))",
        )
        .bind(realm)
        .fetch_one(&mut *tx)
        .await
        .context("locking the bake enqueue")?;
        if !alone {
            return Ok(Enqueued::Busy);
        }
        let asked = Self::enqueue_locked(&mut tx, realm, tile, rebake, depth).await;
        // The lock ends here, not at a rollback run after the answer, or the
        // next ask is told `Busy` by an enqueue already answered.
        if matches!(asked, Ok(Enqueued::Queued)) {
            tx.commit().await.context("committing the bake enqueue")?;
        } else if let Err(error) = tx.rollback().await {
            tracing::debug!(%error, "ending a bake enqueue that queued nothing");
        }
        asked
    }

    async fn reclaim(&self, policy: &Policy) -> Result<u64> {
        let reclaimed = sqlx::query(
            "UPDATE ops.imposter_bakes \
                SET status = 'resting', failures = failures + 1, \
                    not_before = timezone('UTC', now()) + make_interval(secs => \
                      CASE WHEN failures + 1 >= $1 THEN $2 ELSE $3 END), \
                    last_error = 'its baker died during the bake', \
                    updated_at = timezone('UTC', now()) \
              WHERE status = 'baking' AND not_before <= timezone('UTC', now())",
        )
        .bind(failures_of(policy.max_failures))
        .bind(policy.refusal.as_secs_f64())
        .bind(policy.cooldown.as_secs_f64())
        .execute(&self.pool)
        .await
        .context("reclaiming expired bakes")?
        .rows_affected();
        Ok(reclaimed)
    }

    async fn claim(&self, realm: &str, lease: Duration) -> Result<Option<Claim>> {
        let claimed: Option<(i16, i32, i32, i64, i32)> = sqlx::query_as(
            "UPDATE ops.imposter_bakes b \
                SET status = 'baking', \
                    claims = nextval('ops.imposter_bake_claims'), \
                    not_before = timezone('UTC', now()) + make_interval(secs => $2), \
                    updated_at = timezone('UTC', now()) \
               FROM (SELECT realm, level, x, y FROM ops.imposter_bakes \
                      WHERE status = 'queued' AND realm = $1 \
                        AND not_before <= timezone('UTC', now()) \
                      ORDER BY rebake, queued_at, level, x, y \
                      LIMIT 1 FOR UPDATE SKIP LOCKED) next \
              WHERE b.realm = next.realm AND b.level = next.level \
                AND b.x = next.x AND b.y = next.y \
             RETURNING b.level, b.x, b.y, b.claims, b.failures",
        )
        .bind(realm)
        .bind(lease.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
        .context("claiming a bake")?;
        claimed
            .map(|(level, x, y, claims, failures)| {
                Ok(Claim {
                    tile: stored_tile(level, x, y)?,
                    claims,
                    failures: u32::try_from(failures).unwrap_or(0),
                })
            })
            .transpose()
    }

    async fn rest(
        &self,
        realm: &str,
        claim: &Claim,
        failures: u32,
        rest: Duration,
        error: Option<&str>,
    ) -> Result<bool> {
        let rested = sqlx::query(
            "UPDATE ops.imposter_bakes \
                SET status = 'resting', failures = $6, \
                    not_before = timezone('UTC', now()) + make_interval(secs => $7), \
                    last_error = $8, updated_at = timezone('UTC', now()) \
              WHERE realm = $1 AND level = $2 AND x = $3 AND y = $4 \
                AND status = 'baking' AND claims = $5",
        )
        .bind(realm)
        .bind(level_of(&claim.tile))
        .bind(claim.tile.x)
        .bind(claim.tile.y)
        .bind(claim.claims)
        .bind(failures_of(failures))
        .bind(rest.as_secs_f64())
        .bind(error.map(capped))
        .execute(&self.pool)
        .await
        .with_context(|| format!("recording the bake of {}", claim.tile.label()))?
        .rows_affected();
        Ok(rested > 0)
    }

    async fn release(&self, realm: &str, claim: &Claim, after: Duration) -> Result<bool> {
        let released = sqlx::query(
            "UPDATE ops.imposter_bakes \
                SET status = 'queued', \
                    not_before = timezone('UTC', now()) + make_interval(secs => $6), \
                    updated_at = timezone('UTC', now()) \
              WHERE realm = $1 AND level = $2 AND x = $3 AND y = $4 \
                AND status = 'baking' AND claims = $5",
        )
        .bind(realm)
        .bind(level_of(&claim.tile))
        .bind(claim.tile.x)
        .bind(claim.tile.y)
        .bind(claim.claims)
        .bind(after.as_secs_f64())
        .execute(&self.pool)
        .await
        .with_context(|| format!("giving back the bake of {}", claim.tile.label()))?
        .rows_affected();
        Ok(released > 0)
    }

    async fn sweep(&self) -> Result<Swept> {
        let deleted = sqlx::query(
            "DELETE FROM ops.imposter_bakes \
              WHERE (status = 'resting' AND failures = 0 \
                     AND not_before <= timezone('UTC', now())) \
                 OR (status = 'resting' AND failures > 0 \
                     AND not_before <= timezone('UTC', now()) - make_interval(secs => $1)) \
                 OR (status = 'queued' AND failures = 0 \
                     AND queued_at <= timezone('UTC', now()) - make_interval(secs => $2)) \
                 OR (status = 'queued' AND failures > 0 \
                     AND queued_at <= timezone('UTC', now()) - make_interval(secs => $1))",
        )
        .bind(FAILURE_RETENTION.as_secs_f64())
        .bind(QUEUED_RETENTION.as_secs_f64())
        .execute(&self.pool)
        .await
        .context("sweeping the bake rows")?
        .rows_affected();
        let requeued = sqlx::query(
            "UPDATE ops.imposter_bakes \
                SET status = 'queued', queued_at = timezone('UTC', now()), \
                    not_before = timezone('UTC', now()), updated_at = timezone('UTC', now()) \
              WHERE status = 'baking' \
                AND not_before <= timezone('UTC', now()) - make_interval(secs => $1)",
        )
        .bind(BAKING_RETENTION.as_secs_f64())
        .execute(&self.pool)
        .await
        .context("queueing the bakes without a baker again")?
        .rows_affected();
        Ok(Swept { deleted, requeued })
    }

    async fn snapshot(&self, realm: &str, max_failures: u32) -> Result<Snapshot> {
        let rows: Vec<(String, i16, i32, i32, i32, i64, bool)> = sqlx::query_as(
            "SELECT status, level, x, y, failures, \
                    floor(extract(epoch FROM not_before))::bigint, rebake \
               FROM ops.imposter_bakes \
              WHERE realm = $1 \
                AND (status IN ('queued', 'baking') \
                     OR (failures >= $2 AND not_before > timezone('UTC', now()))) \
              ORDER BY rebake, queued_at, level, x, y \
              LIMIT $3",
        )
        .bind(realm)
        .bind(failures_of(max_failures))
        .bind(SNAPSHOT_ROWS)
        .fetch_all(&self.pool)
        .await
        .context("reading the bake rows")?;
        let mut snapshot = Snapshot::default();
        for (status, level, x, y, failures, until, rebake) in rows {
            let Ok(tile) = stored_tile(level, x, y) else {
                continue;
            };
            match status.as_str() {
                "queued" => {
                    snapshot.queued.push(tile);
                    if rebake {
                        snapshot.rebakes.push(tile);
                    }
                }
                "baking" => snapshot.baking.push(tile),
                _ => snapshot.refused.push(Refused {
                    tile,
                    until: u64::try_from(until).unwrap_or(0),
                    failures: u32::try_from(failures).unwrap_or(0),
                }),
            }
        }
        Ok(snapshot)
    }
}

/// One class's guards on a replica: a flood of rebake asks spends none of
/// what a never-baked tile needs.
#[derive(Default)]
struct Guards {
    /// When this replica asks for each tile again: [`SAME_TILE_PAUSE`] after
    /// an ask, or the end of the rest the ask found.
    ask_after: HashMap<TileKey, Instant>,
    paused_until: Option<Instant>,
}

/// The last status read, failed or not.
#[derive(Default)]
struct Status {
    read_at: Option<Instant>,
    snapshot: Snapshot,
    /// A caller is reading the rows; the others answer `snapshot`.
    reading: bool,
}

/// Clears [`Status::reading`] however its read ends.
struct Reading<'a>(&'a parking_lot::Mutex<Status>);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        self.0.lock().reading = false;
    }
}

/// How long an enqueue that found the lock taken waits before its one
/// retry: 50 to 250 ms, spread by the clock.
fn busy_wait() -> Duration {
    let spread = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos() % 200);
    Duration::from_millis(50 + u64::from(spread))
}

/// How a claimed bake ends.
enum End {
    Rest {
        failures: u32,
        rest: Duration,
        error: Option<String>,
    },
    Release(Duration),
}

/// One replica's side of the queue: it asks for missed tiles and, with a
/// renderer, bakes the claimed ones while it holds the lease.
pub struct RowBakes {
    rows: Arc<dyn BakeRows>,
    /// `BVIMPOSTERS_BAKE_REALM`.
    realm: String,
    depth: usize,
    policy: Policy,
    /// The renderer and where its archives go; `None` on a replica that
    /// only asks.
    baker: Option<(BakeConfig, BakeTarget)>,
    http: reqwest::Client,
    /// By class: tiles never baked, then rebakes.
    guards: [parking_lot::Mutex<Guards>; 2],
    slots: [Arc<tokio::sync::Semaphore>; 2],
    /// [`CLASS_READS_IN_FLIGHT`] permits.
    class_reads: Arc<tokio::sync::Semaphore>,
    /// Tiles whose class read is running.
    reading: parking_lot::Mutex<HashSet<TileKey>>,
    /// Tiles read as published, at most [`MAX_KNOWN_PUBLISHED`].
    published: parking_lot::Mutex<HashSet<TileKey>>,
    status: parking_lot::Mutex<Status>,
}

impl RowBakes {
    pub fn new(
        rows: Arc<dyn BakeRows>,
        realm: String,
        depth: usize,
        policy: Policy,
        baker: Option<(BakeConfig, BakeTarget)>,
    ) -> Arc<Self> {
        Arc::new(Self {
            rows,
            realm,
            depth,
            policy,
            baker,
            http: bake::realm_client(),
            guards: Default::default(),
            slots: std::array::from_fn(|_| {
                Arc::new(tokio::sync::Semaphore::new(ENQUEUES_IN_FLIGHT))
            }),
            class_reads: Arc::new(tokio::sync::Semaphore::new(CLASS_READS_IN_FLIGHT)),
            reading: Default::default(),
            published: Default::default(),
            status: parking_lot::Mutex::new(Status::default()),
        })
    }

    pub fn bakes(&self) -> bool {
        self.baker.is_some()
    }

    /// Asks for a bake of `tile` whose class `published` reads (whether an
    /// archive of the tile is published under any crc), without waiting:
    /// the read and the enqueue run detached. A tile this replica read as
    /// published is a rebake without a read. Nothing is asked when this
    /// replica would not ask for the tile in either class
    /// ([`Self::wants`]), the tile's read is running,
    /// [`CLASS_READS_IN_FLIGHT`] reads are, or the read fails or outlasts
    /// [`CLASS_READ_TIMEOUT`].
    pub fn enqueue_classified<F>(self: &Arc<Self>, tile: TileKey, published: F)
    where
        F: std::future::Future<Output = Result<bool>> + Send + 'static,
    {
        if !self.wants(tile) {
            return;
        }
        if self.published.lock().contains(&tile) {
            self.enqueue(tile, true);
            return;
        }
        let Ok(permit) = self.class_reads.clone().try_acquire_owned() else {
            return;
        };
        if !self.reading.lock().insert(tile) {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let read = tokio::time::timeout(CLASS_READ_TIMEOUT, published).await;
            this.reading.lock().remove(&tile);
            match read {
                Ok(Ok(rebake)) => {
                    if rebake {
                        let mut known = this.published.lock();
                        if known.len() < MAX_KNOWN_PUBLISHED {
                            known.insert(tile);
                        }
                    }
                    this.enqueue(tile, rebake);
                }
                Ok(Err(e)) => {
                    tracing::debug!(tile = %tile.label(), error = %format!("{e:#}"), "bake not enqueued, its tile's publications unread");
                }
                Err(_) => {
                    tracing::debug!(tile = %tile.label(), "bake not enqueued, its tile's publications not read in time");
                }
            }
        });
    }

    /// Whether this replica would ask for `tile` now in either class: not
    /// when it asked for it within [`SAME_TILE_PAUSE`] or found it resting
    /// and its rest is not over. Asked before the tile's class is read.
    fn wants(&self, tile: TileKey) -> bool {
        let now = Instant::now();
        self.guards.iter().all(|guards| {
            guards
                .lock()
                .ask_after
                .get(&tile)
                .is_none_or(|at| *at <= now)
        })
    }

    /// Asks for a bake of `tile` without waiting: the transaction runs
    /// detached. `rebake` is the tile's class, read from the publications by
    /// the caller: whether an archive of it is published. Dropped when this
    /// replica asked for the tile within [`SAME_TILE_PAUSE`] or found it
    /// resting and its rest is not over, an enqueue of its class found the
    /// queue full or failed within [`IDLE_PAUSE`], or [`ENQUEUES_IN_FLIGHT`]
    /// transactions of its class are running. A tile already queued, baking
    /// or resting pauses no other tile, and a rebake none never baked.
    pub fn enqueue(self: &Arc<Self>, tile: TileKey, rebake: bool) {
        let now = Instant::now();
        let class = usize::from(rebake);
        let permit = {
            let mut guards = self.guards[class].lock();
            if guards.paused_until.is_some_and(|until| until > now) {
                return;
            }
            if guards.ask_after.get(&tile).is_some_and(|at| *at > now) {
                return;
            }
            if guards.ask_after.len() >= MAX_ASKED {
                guards.ask_after.retain(|_, at| *at > now);
                if guards.ask_after.len() >= MAX_ASKED {
                    return;
                }
            }
            let Ok(permit) = self.slots[class].clone().try_acquire_owned() else {
                return;
            };
            guards.ask_after.insert(tile, now + SAME_TILE_PAUSE);
            permit
        };
        let this = self.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let mut asked = this.ask(tile, rebake).await;
            if matches!(asked, Ok(Enqueued::Busy)) {
                tokio::time::sleep(busy_wait()).await;
                asked = this.ask(tile, rebake).await;
            }
            let mut guards = this.guards[class].lock();
            match asked {
                Ok(Enqueued::Queued) => {
                    tracing::info!(tile = %tile.label(), rebake, "bake enqueued");
                }
                Ok(Enqueued::Present) => {}
                Ok(Enqueued::Resting(rest)) => {
                    // Replaces this ask's own entry, so the map stays bounded.
                    if let Some(at) = guards.ask_after.get_mut(&tile) {
                        let now = Instant::now();
                        let rest = rest.clamp(SAME_TILE_PAUSE, FAILURE_RETENTION);
                        *at = now + rest;
                    }
                }
                // Nothing is known of the tile: the next miss asks again.
                Ok(Enqueued::Busy) => {
                    guards.ask_after.remove(&tile);
                }
                Ok(Enqueued::Full) => {
                    guards.ask_after.remove(&tile);
                    guards.paused_until = Some(Instant::now() + IDLE_PAUSE);
                }
                Err(e) => {
                    tracing::warn!(tile = %tile.label(), error = %format!("{e:#}"), "bake not enqueued");
                    guards.paused_until = Some(Instant::now() + IDLE_PAUSE);
                }
            }
        });
    }

    async fn ask(&self, tile: TileKey, rebake: bool) -> Result<Enqueued> {
        tokio::time::timeout(
            ENQUEUE_TIMEOUT,
            self.rows.enqueue(&self.realm, tile, rebake, self.depth),
        )
        .await
        .context("the bake enqueue timed out")?
    }

    /// The queue for `/status`, read at most every [`STATUS_TTL`], failed
    /// reads included, by one caller at a time: the others, and a read that
    /// fails, answer the last one read.
    pub async fn snapshot(&self) -> Snapshot {
        {
            let mut status = self.status.lock();
            let fresh = status.read_at.is_some_and(|at| at.elapsed() < STATUS_TTL);
            if fresh || status.reading {
                return status.snapshot.clone();
            }
            status.reading = true;
        }
        let reading = Reading(&self.status);
        let read = tokio::time::timeout(
            STATUS_TIMEOUT,
            self.rows.snapshot(&self.realm, self.policy.max_failures),
        )
        .await;
        drop(reading);
        let mut status = self.status.lock();
        status.read_at = Some(Instant::now());
        match read {
            Ok(Ok(snapshot)) => status.snapshot = snapshot,
            Ok(Err(e)) => tracing::warn!(error = %format!("{e:#}"), "bake rows unreadable"),
            Err(_) => tracing::warn!("bake rows not read in time"),
        }
        status.snapshot.clone()
    }

    /// The baker, while this process holds the `imposters-bake` lease, and
    /// the hourly sweep of the rows on every replica.
    pub fn spawn_jobs(self: &Arc<Self>, jobs: &Jobs) {
        if self.baker.is_some() {
            let this = self.clone();
            jobs.spawn_leased("imposters-bake", move |ctx| {
                let this = this.clone();
                async move {
                    this.worker(ctx.cancel).await;
                    Ok(())
                }
            });
        }
        let rows = self.rows.clone();
        jobs.spawn_periodic(
            "imposters-bake-sweep",
            PeriodicCfg::every(SWEEP_INTERVAL).after_first_interval(),
            move |ctx| {
                let rows = rows.clone();
                async move {
                    let swept = rows.sweep().await?;
                    if swept.requeued > 0 {
                        tracing::warn!(
                            rows = swept.requeued,
                            "bakes no baker reclaimed were queued again"
                        );
                    }
                    ctx.progress(format!(
                        "removed {} bake rows, queued {} again",
                        swept.deleted, swept.requeued
                    ));
                    Ok(())
                }
            },
        );
    }

    /// The stored queue, read once this replica's detached enqueues ended.
    #[cfg(test)]
    pub(crate) async fn settled(&self) -> Snapshot {
        let reads = u32::try_from(CLASS_READS_IN_FLIGHT).unwrap();
        drop(self.class_reads.acquire_many(reads).await.unwrap());
        let permits = u32::try_from(ENQUEUES_IN_FLIGHT).unwrap();
        for slots in &self.slots {
            drop(slots.acquire_many(permits).await.unwrap());
        }
        self.rows
            .snapshot(&self.realm, self.policy.max_failures)
            .await
            .unwrap()
    }

    #[cfg(test)]
    pub(crate) fn target(&self) -> Option<&BakeTarget> {
        self.baker.as_ref().map(|(_, target)| target)
    }

    pub(crate) async fn worker(self: Arc<Self>, cancel: CancellationToken) {
        let Some((cfg, target)) = &self.baker else {
            return;
        };
        loop {
            if let Err(e) = self.rows.reclaim(&self.policy).await {
                tracing::warn!(error = %format!("{e:#}"), "expired bakes not reclaimed");
            }
            let claim = match self.rows.claim(&self.realm, self.policy.lease).await {
                Ok(Some(claim)) => claim,
                Ok(None) => {
                    tokio::select! {
                        _ = tokio::time::sleep(self.policy.poll) => {}
                        _ = cancel.cancelled() => return,
                    }
                    continue;
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "bake claim failed");
                    tokio::select! {
                        _ = tokio::time::sleep(self.policy.poll) => {}
                        _ = cancel.cancelled() => return,
                    }
                    continue;
                }
            };
            let tile = claim.tile;
            let end = if let Err(reason) = bake::realm_ready(&self.http, &cfg.server).await {
                tracing::info!(tile = %tile.label(), %reason, "bake deferred, realm not ready");
                End::Release(self.policy.realm_retry)
            } else {
                match bake::run_bake(cfg, target, tile, &cancel).await {
                    Ok(count) => {
                        tracing::info!(tile = %tile.label(), count, "bake harvested");
                        End::Rest {
                            failures: 0,
                            rest: self.policy.cooldown,
                            error: None,
                        }
                    }
                    Err(e) if e.is::<bake::Cancelled>() => End::Release(Duration::ZERO),
                    // Not the tile's failure, but baking again before the
                    // cooldown would only repeat the GPU work.
                    Err(e) if e.is::<PublishUnavailable>() || e.is::<BakeConflict>() => {
                        let error = format!("{e:#}");
                        if e.is::<BakeConflict>() {
                            tracing::warn!(tile = %tile.label(), %error, "bake not kept, its archives conflict with their publications");
                        } else {
                            tracing::warn!(tile = %tile.label(), %error, "bake not kept, publications unavailable");
                        }
                        End::Rest {
                            failures: claim.failures,
                            rest: self.policy.cooldown,
                            error: Some(error),
                        }
                    }
                    Err(e) => {
                        let error = format!("{e:#}");
                        tracing::warn!(tile = %tile.label(), %error, "bake failed");
                        let (failures, rest) = self.policy.failed(&claim);
                        End::Rest {
                            failures,
                            rest,
                            error: Some(error),
                        }
                    }
                }
            };
            self.settle(&claim, &end, &cancel).await;
            if cancel.is_cancelled() {
                return;
            }
        }
    }

    /// Writes how the claimed bake ended, again every poll while the write
    /// fails, until it is written or the baker stops (one more try then):
    /// the write is fenced by the claim, so it is as good past the claim's
    /// expiry, and only this baker reclaims while it holds the lease. No
    /// other tile is claimed meanwhile. A write that fails for a reason of
    /// its own ([`transient`] false) is not repeated for ever: after
    /// [`SETTLE_ATTEMPTS`] of them the outcome is written once more without
    /// its error text, and when that is refused too the row is left as it
    /// is, for [`BakeRows::reclaim`] to rest at the claim's expiry.
    async fn settle(&self, claim: &Claim, end: &End, cancel: &CancellationToken) {
        let mut refused = 0;
        // Set once the error text is dropped from the write.
        let mut bare = false;
        loop {
            let written = match end {
                End::Rest {
                    failures,
                    rest,
                    error,
                } => {
                    let error = error.as_deref().filter(|_| !bare);
                    self.rows
                        .rest(&self.realm, claim, *failures, *rest, error)
                        .await
                }
                End::Release(after) => self.rows.release(&self.realm, claim, *after).await,
            };
            match written {
                Ok(true) => return,
                Ok(false) => {
                    tracing::warn!(tile = %claim.tile.label(), "bake claim was taken over, its outcome not recorded");
                    return;
                }
                Err(e) => {
                    let error = format!("{e:#}");
                    if !transient(&e) {
                        if bare {
                            tracing::error!(tile = %claim.tile.label(), %error, "bake outcome cannot be recorded; its row is left to the reclaim at its claim's expiry");
                            return;
                        }
                        refused += 1;
                        bare = refused >= SETTLE_ATTEMPTS;
                    }
                    tracing::warn!(tile = %claim.tile.label(), %error, "bake outcome not recorded");
                    if cancel.is_cancelled() {
                        return;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(self.policy.poll) => {}
                        _ = cancel.cancelled() => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) use memory::MemoryBakeRows;

#[cfg(test)]
mod memory {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::SystemTime;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Status {
        Queued,
        Baking,
        Resting,
    }

    #[derive(Clone, Debug)]
    struct Row {
        status: Status,
        failures: u32,
        claims: i64,
        rebake: bool,
        not_before: Instant,
        queued_at: Instant,
        /// Breaks ties of `queued_at`.
        order: u64,
    }

    /// The rows by realm and tile, and the last `order` and `claims` given.
    type Stored = (HashMap<(String, TileKey), Row>, u64, i64);

    /// The queue in memory, with the statements' rules; `down` fails every
    /// call as an unreachable database does.
    #[derive(Debug, Default)]
    pub(crate) struct MemoryBakeRows {
        rows: parking_lot::Mutex<Stored>,
        pub(crate) down: AtomicBool,
        /// Fails only the writes of a claimed bake's outcome.
        pub(crate) unwritable: AtomicBool,
        /// How many enqueues yet find the lock taken.
        pub(crate) busy: AtomicUsize,
        /// Holds each status read for a moment.
        pub(crate) slow_reads: AtomicBool,
        /// Status reads asked for.
        pub(crate) reads: AtomicUsize,
        /// How far this table's clock runs ahead of the process's.
        ahead: parking_lot::Mutex<Duration>,
    }

    impl MemoryBakeRows {
        pub(crate) fn shared() -> Arc<Self> {
            Arc::new(Self::default())
        }

        /// The table's clock: the process's, moved on by [`Self::advance`].
        fn now(&self) -> Instant {
            Instant::now() + *self.ahead.lock()
        }

        /// Moves the table's clock `by` into the future, as waiting would,
        /// however long the process has run.
        pub(crate) fn advance(&self, by: Duration) {
            *self.ahead.lock() += by;
        }

        /// An outage, as the pool reports one.
        fn up(&self) -> Result<()> {
            if self.down.load(Ordering::Relaxed) {
                return Err(
                    anyhow::Error::new(sqlx::Error::PoolTimedOut).context("the database is down")
                );
            }
            Ok(())
        }

        fn writable(&self) -> Result<()> {
            self.up()?;
            if self.unwritable.load(Ordering::Relaxed) {
                return Err(anyhow::Error::new(sqlx::Error::PoolTimedOut)
                    .context("the outcome cannot be written"));
            }
            Ok(())
        }

        /// Moves every row's times `by` into the past, as waiting would.
        pub(crate) fn age(&self, by: Duration) {
            for row in self.rows.lock().0.values_mut() {
                row.not_before = row.not_before.checked_sub(by).unwrap();
                row.queued_at = row.queued_at.checked_sub(by).unwrap();
            }
        }

        /// (failures, claims) of a row, whatever its status.
        pub(crate) fn row(&self, realm: &str, tile: TileKey) -> Option<(u32, i64)> {
            self.rows
                .lock()
                .0
                .get(&(realm.to_string(), tile))
                .map(|row| (row.failures, row.claims))
        }
    }

    #[async_trait::async_trait]
    impl BakeRows for MemoryBakeRows {
        async fn enqueue(
            &self,
            realm: &str,
            tile: TileKey,
            rebake: bool,
            depth: usize,
        ) -> Result<Enqueued> {
            self.up()?;
            let taken = |busy: usize| busy.checked_sub(1);
            if self
                .busy
                .try_update(Ordering::Relaxed, Ordering::Relaxed, taken)
                .is_ok()
            {
                return Ok(Enqueued::Busy);
            }
            let now = self.now();
            let mut guard = self.rows.lock();
            let (rows, order, _) = &mut *guard;
            let key = (realm.to_string(), tile);
            match rows.get(&key) {
                Some(row) if row.status != Status::Resting => return Ok(Enqueued::Present),
                Some(row) if row.not_before > now => {
                    return Ok(Enqueued::Resting(row.not_before - now));
                }
                _ => {}
            }
            let open = rows
                .iter()
                .filter(|((r, _), row)| {
                    r == realm && row.status != Status::Resting && (rebake || !row.rebake)
                })
                .count();
            if open >= depth {
                return Ok(Enqueued::Full);
            }
            *order += 1;
            let row = rows.entry(key).or_insert(Row {
                status: Status::Queued,
                failures: 0,
                claims: 0,
                rebake,
                not_before: now,
                queued_at: now,
                order: *order,
            });
            row.status = Status::Queued;
            row.rebake = rebake;
            row.queued_at = now;
            row.not_before = now;
            row.order = *order;
            Ok(Enqueued::Queued)
        }

        async fn reclaim(&self, policy: &Policy) -> Result<u64> {
            self.up()?;
            let now = self.now();
            let mut reclaimed = 0;
            for row in self.rows.lock().0.values_mut() {
                if row.status == Status::Baking && row.not_before <= now {
                    row.status = Status::Resting;
                    row.failures += 1;
                    row.not_before = now
                        + if row.failures >= policy.max_failures {
                            policy.refusal
                        } else {
                            policy.cooldown
                        };
                    reclaimed += 1;
                }
            }
            Ok(reclaimed)
        }

        async fn claim(&self, realm: &str, lease: Duration) -> Result<Option<Claim>> {
            self.up()?;
            let now = self.now();
            let mut guard = self.rows.lock();
            let (rows, _, fence) = &mut *guard;
            let next = rows
                .iter_mut()
                .filter(|((r, _), row)| {
                    r == realm && row.status == Status::Queued && row.not_before <= now
                })
                .min_by_key(|(_, row)| (row.rebake, row.queued_at, row.order));
            Ok(next.map(|((_, tile), row)| {
                row.status = Status::Baking;
                *fence += 1;
                row.claims = *fence;
                row.not_before = now + lease;
                Claim {
                    tile: *tile,
                    claims: row.claims,
                    failures: row.failures,
                }
            }))
        }

        async fn rest(
            &self,
            realm: &str,
            claim: &Claim,
            failures: u32,
            rest: Duration,
            _error: Option<&str>,
        ) -> Result<bool> {
            self.writable()?;
            let mut guard = self.rows.lock();
            match guard.0.get_mut(&(realm.to_string(), claim.tile)) {
                Some(row) if row.status == Status::Baking && row.claims == claim.claims => {
                    row.status = Status::Resting;
                    row.failures = failures;
                    row.not_before = self.now() + rest;
                    Ok(true)
                }
                _ => Ok(false),
            }
        }

        async fn release(&self, realm: &str, claim: &Claim, after: Duration) -> Result<bool> {
            self.writable()?;
            let mut guard = self.rows.lock();
            match guard.0.get_mut(&(realm.to_string(), claim.tile)) {
                Some(row) if row.status == Status::Baking && row.claims == claim.claims => {
                    row.status = Status::Queued;
                    row.not_before = self.now() + after;
                    Ok(true)
                }
                _ => Ok(false),
            }
        }

        async fn sweep(&self) -> Result<Swept> {
            self.up()?;
            let now = self.now();
            let mut guard = self.rows.lock();
            let (rows, order, _) = &mut *guard;
            let before = rows.len();
            rows.retain(|_, row| match row.status {
                Status::Resting if row.failures == 0 => row.not_before > now,
                Status::Resting => row.not_before + FAILURE_RETENTION > now,
                Status::Queued if row.failures == 0 => row.queued_at + QUEUED_RETENTION > now,
                Status::Queued => row.queued_at + FAILURE_RETENTION > now,
                Status::Baking => true,
            });
            let deleted = u64::try_from(before - rows.len()).unwrap_or(u64::MAX);
            let mut requeued = 0;
            for row in rows.values_mut() {
                if row.status == Status::Baking && row.not_before + BAKING_RETENTION <= now {
                    *order += 1;
                    row.status = Status::Queued;
                    row.queued_at = now;
                    row.not_before = now;
                    row.order = *order;
                    requeued += 1;
                }
            }
            Ok(Swept { deleted, requeued })
        }

        async fn snapshot(&self, realm: &str, max_failures: u32) -> Result<Snapshot> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.up()?;
            if self.slow_reads.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let now = self.now();
            let guard = self.rows.lock();
            let mut rows: Vec<_> = guard.0.iter().filter(|((r, _), _)| r == realm).collect();
            rows.sort_by_key(|(_, row)| (row.rebake, row.queued_at, row.order));
            let mut snapshot = Snapshot::default();
            for ((_, tile), row) in rows {
                match row.status {
                    Status::Queued => {
                        snapshot.queued.push(*tile);
                        if row.rebake {
                            snapshot.rebakes.push(*tile);
                        }
                    }
                    Status::Baking => snapshot.baking.push(*tile),
                    Status::Resting if row.failures >= max_failures && row.not_before > now => {
                        let until = SystemTime::now() + (row.not_before - now);
                        snapshot.refused.push(Refused {
                            tile: *tile,
                            until: until
                                .duration_since(SystemTime::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs(),
                            failures: row.failures,
                        });
                    }
                    Status::Resting => {}
                }
            }
            Ok(snapshot)
        }
    }
}

#[cfg(test)]
mod tests;
