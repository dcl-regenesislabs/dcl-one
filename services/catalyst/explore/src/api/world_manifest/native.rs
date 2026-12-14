//! The world manifest computed from this node's own rows, as decentraland's
//! places server computes it (`decentraland/places` at `2269acb`,
//! `src/entities/CheckScenes/utils.ts`, `calculateGenesisCityManifestPositions`):
//! `roads` is the road list (`explore.road_positions`), `occupied` every
//! parcel of an active Genesis scene (`content.active_pointers`, the scene
//! pointers; a world's scenes are `worlds.world_scenes` rows and never
//! reach it) and `empty` the rest of the city ([`universe`]). As there, a
//! road scene's parcels are in both `roads` and `occupied`, an occupied
//! parcel outside the city is still listed, and no denylist is read. Each
//! list is sorted, which the places server does not do, so equal sets give
//! equal bytes and one blob id.
//!
//! The leased `explorer-world-manifest` job ([`watch`]) passes every
//! [`WATCH_INTERVAL`] over one snapshot of the database: nothing notifies
//! it, so an unpublish or a pointer repair is seen like a deployment. A pass
//! first reads an [`InputDigest`]: a digest, taken in the database, of exactly the
//! rows it would read (the scene pointers and the road list), with the held
//! row's and the served document's blob ids. After a pass that left nothing
//! to do (`current`, `empty`, `compared`), the next ones whose digest is the
//! same repeat its report without reading or composing anything, up to
//! [`RECOMPUTE_INTERVAL`] after that computation. Any other outcome, a
//! waiting pass or a failure computes again on the next pass, so no pass is
//! skipped while the shrink guard holds and its count is not affected. What
//! a pass does with the result depends on who owns the one row of
//! `explore.world_manifest`:
//!
//! - **No `WORLD_MANIFEST_UPSTREAM_URL`**: this job owns the row. A document
//!   whose blob id differs from the row's replaces it, once the row is
//!   [`MIN_PUBLISH_INTERVAL`] old, and every process serves it at its next
//!   reload.
//! - **With one**: the copy owns the row (`super::run_pass`) and this job
//!   writes nothing. It compares its sets with the held copy's, key by key,
//!   and reports how many parcels only one side lists.
//!
//! Explorers read `occupied` as the whole city, so three guards keep a
//! partial one from being published:
//!
//! - A node that syncs content (`SYNC_ENABLED`) computes nothing until its
//!   sync reports scenes ready. A node that does not sync publishes what it
//!   holds, since nothing more is coming; unless it reads content through
//!   on demand (`READ_THROUGH_ENABLED`), which never holds the whole city
//!   and computes nothing.
//! - A document with under half the held one's occupied parcels is not
//!   published until it has been computed for [`SHRINK_HOLD`] without a
//!   break, counted by this process (a restart or a lease change starts the
//!   count again).
//! - No occupied parcel is no manifest: nothing is written, and a held one
//!   is removed after the same hold, so the route answers unavailable.
//!
//! Every process reads the last pass from the `world-manifest-native` marker
//! of `explore_api.mirror_passes`, whose `cursor` is the [`Report`] as JSON
//! (`GET /mirrors`, `worldManifestNative`).
//!
//! The decision, and which clients read the manifest from somewhere other
//! than a node, is `docs/adr/2026-12-04-world-manifest-computed-natively.md`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use bytes::Bytes;
use chrono::NaiveDateTime;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

use super::Counts;
use super::universe::{self, Parcel};
use crate::api::Shared;
use crate::jobs::JobContext;

/// The pass marker in `explore_api.mirror_passes` (`GET /mirrors`).
pub const MIRROR: &str = "world-manifest-native";
/// The leased job that computes the manifest.
pub const JOB: &str = "explorer-world-manifest";
/// How often the job passes (a pass over unchanged inputs repeats the last
/// one; see [`RECOMPUTE_INTERVAL`]).
pub const WATCH_INTERVAL: Duration = Duration::from_secs(15);
/// The least age of the held manifest before a different one replaces it
/// (`Settings::world_manifest_min_publish_interval`): each one is a ~1.2 MB
/// blob every process reads again.
pub const MIN_PUBLISH_INTERVAL: Duration = Duration::from_secs(60);
/// How long a manifest with under half the held one's occupied parcels must
/// keep being computed before it replaces the held one
/// (`Settings::world_manifest_shrink_hold`).
pub const SHRINK_HOLD: Duration = Duration::from_secs(3600);
/// The least time between two records of an unchanged report.
pub const RECORD_INTERVAL: Duration = Duration::from_secs(60);
/// The longest a pass repeats the last computation over an unchanged
/// [`InputDigest`] before it computes again.
pub const RECOMPUTE_INTERVAL: Duration = Duration::from_secs(300);
/// The longest wait after failed passes, doubling from [`WATCH_INTERVAL`].
pub const RETRY_MAX: Duration = Duration::from_secs(300);
/// The shrink guard's ratio: a manifest holds back when its occupied count
/// times this is under the held one's.
const SHRINK_FACTOR: i64 = 2;

/// The three lists of a manifest, as sets.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Sets {
    pub occupied: BTreeSet<Parcel>,
    pub roads: BTreeSet<Parcel>,
    pub empty: BTreeSet<Parcel>,
}

/// How many parcels one side of a comparison lists and the other does not.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Side {
    pub occupied: usize,
    pub roads: usize,
    pub empty: usize,
}

impl Sets {
    /// The places server's arithmetic: `empty` is the city less the roads
    /// and the occupied parcels; `occupied` is left as given, roads and
    /// parcels outside the city included.
    pub fn compose(occupied: BTreeSet<Parcel>, roads: BTreeSet<Parcel>) -> Self {
        let empty = universe::parcels()
            .filter(|parcel| !roads.contains(parcel) && !occupied.contains(parcel))
            .collect();
        Self {
            occupied,
            roads,
            empty,
        }
    }

    pub fn counts(&self) -> Counts {
        let len = |set: &BTreeSet<Parcel>| i32::try_from(set.len()).unwrap_or(i32::MAX);
        Counts {
            occupied: len(&self.occupied),
            roads: len(&self.roads),
            empty: len(&self.empty),
        }
    }

    /// The document: the places server's keys in its order, each list
    /// ascending.
    pub fn body(&self) -> Vec<u8> {
        let parcels = self.occupied.len() + self.roads.len() + self.empty.len();
        let mut out = String::with_capacity(parcels * 11 + 64);
        for (at, (key, set)) in [
            ("roads", &self.roads),
            ("occupied", &self.occupied),
            ("empty", &self.empty),
        ]
        .into_iter()
        .enumerate()
        {
            out.push(if at == 0 { '{' } else { ',' });
            let _ = write!(out, "\"{key}\":[");
            for (i, (x, y)) in set.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "\"{x},{y}\"");
            }
            out.push(']');
        }
        out.push('}');
        out.into_bytes()
    }

    /// A manifest's lists as sets, with how many entries were not a parcel.
    /// An entry is `"x,y"`, as the places server writes it, or `[x, y]`; an
    /// absent or null list is empty, as [`super::validate`] reads it.
    pub fn parse(body: &[u8]) -> anyhow::Result<(Self, usize)> {
        let doc: Value = serde_json::from_slice(body).context("manifest is not JSON")?;
        let mut unparsed = 0;
        let mut list = |key: &str| -> BTreeSet<Parcel> {
            let entries = doc.get(key).and_then(Value::as_array);
            entries
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    let parcel = match entry {
                        Value::String(text) => parse_parcel(text),
                        Value::Array(pair) if pair.len() == 2 => {
                            pair[0].as_i64().zip(pair[1].as_i64()).and_then(|(x, y)| {
                                Some((i32::try_from(x).ok()?, i32::try_from(y).ok()?))
                            })
                        }
                        _ => None,
                    };
                    if parcel.is_none() {
                        unparsed += 1;
                    }
                    parcel
                })
                .collect()
        };
        let sets = Self {
            occupied: list("occupied"),
            roads: list("roads"),
            empty: list("empty"),
        };
        Ok((sets, unparsed))
    }

    /// What `self` lists and `other` does not, per key.
    pub fn only_in_self(&self, other: &Self) -> Side {
        Side {
            occupied: self.occupied.difference(&other.occupied).count(),
            roads: self.roads.difference(&other.roads).count(),
            empty: self.empty.difference(&other.empty).count(),
        }
    }
}

/// `"x,y"` with both halves integers; anything else is not a parcel.
pub fn parse_parcel(text: &str) -> Option<Parcel> {
    let (x, y) = text.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Who owns the one row of `explore.world_manifest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// This job: the computed manifest is written and served.
    Serve,
    /// The copy of `WORLD_MANIFEST_UPSTREAM_URL`: the computed manifest is
    /// only compared with it.
    Compare,
}

/// What a pass ended as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// This node's scenes are not all here: nothing was computed.
    Waiting,
    /// No occupied parcel and nothing held: there is no manifest.
    Empty,
    /// The held manifest is the computed one.
    Current,
    /// The computed manifest replaced the held one.
    Published,
    /// The held manifest is younger than the publish interval.
    HeldBack,
    /// The shrink guard keeps the held manifest.
    ShrinkHeld,
    /// No occupied parcel is left: the held manifest was removed.
    Withdrawn,
    /// Another process replaced the row during the pass; its manifest stays.
    Overtaken,
    /// The computed manifest was compared with the copy.
    Compared,
}

/// The computed manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Computed {
    pub blob: String,
    pub occupied: i32,
    pub roads: i32,
    pub empty: i32,
}

/// The computed manifest against the held copy, as sets per key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Compared {
    /// The copy's blob id.
    pub blob: String,
    pub only_native: Side,
    pub only_copy: Side,
    /// Entries of the copy that are not a parcel, left out of the sets.
    pub unparsed: usize,
}

/// One pass, as the marker's `cursor` and `GET /mirrors` carry it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub mode: Mode,
    pub state: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<Computed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy: Option<Compared>,
}

/// The row a pass's inputs follow.
struct HeldRow {
    cid: String,
    occupied: i32,
    fetched_at: NaiveDateTime,
}

struct Inputs {
    occupied: BTreeSet<Parcel>,
    roads: BTreeSet<Parcel>,
    row: Option<HeldRow>,
    /// The snapshot's clock, UTC.
    now: NaiveDateTime,
}

/// The rows a pass reads as scene pointers: the type index, as the active
/// scenes list reads them. The input digest covers the same rows.
macro_rules! scene_pointers {
    () => {
        "FROM content.active_pointers WHERE entity_type = 'scene' AND pointer ~ '^-?[0-9]+,-?[0-9]+$'"
    };
}

/// A list's count and the md5 of its sorted entries.
macro_rules! digest {
    ($column:literal) => {
        concat!(
            "count(*) || ':' || coalesce(md5(string_agg(",
            $column,
            ", ';' ORDER BY ",
            $column,
            " COLLATE \"C\")), '')"
        )
    };
}

/// Everything a computation depends on: the count and an md5 of the sorted
/// scene pointers and road positions (each entry holds one comma, so `;`
/// joins them unambiguously), the held row's blob id and the blob id this
/// process serves. Equal digests compute the same manifest and meet the same
/// row, whoever wrote the pointers (a deployment, an unpublish, a repair).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDigest {
    scenes: String,
    roads: String,
    row: Option<String>,
    served: Option<String>,
}

/// Every input in one REPEATABLE READ, READ ONLY snapshot, the held row
/// included: a deployment that commits meanwhile is in all of them or none.
/// When the snapshot's digest is `unchanged`, the inputs themselves are not
/// read.
async fn read_inputs(
    pool: &PgPool,
    served: Option<String>,
    unchanged: Option<&InputDigest>,
) -> anyhow::Result<(InputDigest, Option<Inputs>)> {
    let mut tx = pool
        .begin()
        .await
        .context("opening the manifest snapshot")?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .context("opening the manifest snapshot")?;
    let now: NaiveDateTime = sqlx::query_scalar("SELECT timezone('UTC', now())")
        .fetch_one(&mut *tx)
        .await
        .context("reading the snapshot's clock")?;
    let row: Option<(String, i32, NaiveDateTime)> = sqlx::query_as(
        "SELECT blob_cid, occupied_count, fetched_at FROM explore.world_manifest WHERE id = 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .context("reading explore.world_manifest")?;
    let (scenes, roads): (String, String) = sqlx::query_as(concat!(
        "SELECT (SELECT ",
        digest!("pointer"),
        " ",
        scene_pointers!(),
        "), (SELECT ",
        digest!("position"),
        " FROM explore.road_positions)"
    ))
    .fetch_one(&mut *tx)
    .await
    .context("reading the world manifest's input digest")?;
    let digest = InputDigest {
        scenes,
        roads,
        row: row.as_ref().map(|(cid, ..)| cid.clone()),
        served,
    };
    if unchanged == Some(&digest) {
        return Ok((digest, None));
    }
    let pointers: Vec<String> = sqlx::query_scalar(concat!("SELECT pointer ", scene_pointers!()))
        .fetch_all(&mut *tx)
        .await
        .context("reading the active scene pointers")?;
    let roads: Vec<String> = sqlx::query_scalar("SELECT position FROM explore.road_positions")
        .fetch_all(&mut *tx)
        .await
        .context("reading explore.road_positions")?;
    // A read-only snapshot: nothing to commit.
    drop(tx);
    let parcels = |list: &[String]| list.iter().filter_map(|p| parse_parcel(p)).collect();
    let inputs = Inputs {
        occupied: parcels(&pointers),
        roads: parcels(&roads),
        row: row.map(|(cid, occupied, fetched_at)| HeldRow {
            cid,
            occupied,
            fetched_at,
        }),
        now,
    };
    Ok((digest, Some(inputs)))
}

/// Why a pass computes nothing yet. A node that syncs content waits for its
/// sync to report scenes ready (the leader's state, which every process
/// mirrors). A node with no sync worker is never waited for, whatever that
/// state says, since nothing would ever move it; unless it reads content
/// through from its peers on demand, which leaves it a part of their city
/// for good.
fn waiting_for_content(state: &Shared) -> Option<String> {
    let sync = &state.content.sync;
    if state.settings.content_sync_enabled {
        return (!sync.is_type_ready("scene")).then(|| {
            format!(
                "content sync has not caught up on scenes (it reports {})",
                sync.state().to_property()
            )
        });
    }
    state.settings.content_read_through.then(|| {
        "content is read through from peers on demand with no sync (READ_THROUGH_ENABLED without \
         SYNC_ENABLED): this node never holds every scene"
            .to_string()
    })
}

/// The job's memory between passes.
#[derive(Default)]
pub struct Watcher {
    /// When the shrink guard first held the manifest it still holds. Any
    /// pass that does not compute the smaller manifest again clears it.
    shrink_since: Option<Instant>,
    /// The copy last compared, parsed: its blob id, sets and unparsed count.
    copy: Option<(String, Arc<Sets>, usize)>,
    /// The comparison last logged.
    logged: Option<Compared>,
    /// The report last recorded on the marker, and when.
    recorded: Option<(Instant, String)>,
    /// The last pass that left nothing to do: its input digest, its report
    /// and when it computed. Passes over the same digest repeat it.
    steady: Option<(InputDigest, Report, Instant)>,
    /// How many passes composed a manifest.
    computations: u64,
}

impl Watcher {
    /// One pass and its record. `now` is the job's clock, a parameter so
    /// tests can move it.
    pub async fn tick(
        &mut self,
        state: &Shared,
        ctx: &JobContext,
        now: Instant,
    ) -> anyhow::Result<Report> {
        match self.pass(state, ctx, now).await {
            Ok(report) => {
                self.record(state, ctx, &report, now).await;
                Ok(report)
            }
            Err(error) => {
                self.recorded = None;
                // The hold counts unbroken computation: a failed pass ends it.
                self.shrink_since = None;
                self.steady = None;
                if let Err(e) = record_failure(&state.pool, &format!("{error:#}")).await {
                    tracing::warn!(error = %e, "recording the world manifest pass failure failed");
                }
                Err(error)
            }
        }
    }

    async fn pass(
        &mut self,
        state: &Shared,
        ctx: &JobContext,
        now: Instant,
    ) -> anyhow::Result<Report> {
        let mode = if state.settings.world_manifest_copied() {
            Mode::Compare
        } else {
            Mode::Serve
        };
        if let Some(why) = waiting_for_content(state) {
            // Nothing was computed: the shrink hold starts again.
            self.shrink_since = None;
            self.steady = None;
            return Ok(Report {
                mode,
                state: Outcome::Waiting,
                detail: Some(why),
                native: None,
                copy: None,
            });
        }
        let served = state.world_manifest.snapshot().map(|held| held.cid.clone());
        let unchanged = self
            .steady
            .as_ref()
            .filter(|(_, _, at)| now.saturating_duration_since(*at) < RECOMPUTE_INTERVAL)
            .map(|(digest, ..)| digest);
        let (digest, inputs) = read_inputs(&state.pool, served, unchanged).await?;
        let Some(Inputs {
            occupied,
            roads,
            row,
            now: clock,
        }) = inputs
        else {
            // The inputs, the row and the served document are the ones the
            // steady pass met: it would end the same way.
            return self
                .steady
                .as_ref()
                .map(|(_, report, _)| report.clone())
                .context("an unchanged world manifest digest with no pass to repeat");
        };
        self.steady = None;
        self.computations += 1;
        let (sets, body, cid) = tokio::task::spawn_blocking(move || {
            let sets = Sets::compose(occupied, roads);
            let body = Bytes::from(sets.body());
            let cid = crate::auth::hash::hash_bytes_v1(&body);
            (sets, body, cid)
        })
        .await
        .context("manifest compute task")?;
        anyhow::ensure!(
            !ctx.is_cancelled(),
            "cancelled after computing the manifest"
        );
        let counts = sets.counts();
        let native = Computed {
            blob: cid,
            occupied: counts.occupied,
            roads: counts.roads,
            empty: counts.empty,
        };
        let report = match mode {
            Mode::Compare => self.compare(state, sets, native).await?,
            Mode::Serve => {
                self.publish(state, ctx, row, clock, body, native, now)
                    .await?
            }
        };
        // Only an outcome that neither the clock nor a write of this pass
        // moves is repeated: a published manifest is checked once more as
        // current, and a held one keeps being computed for its hold.
        if matches!(
            report.state,
            Outcome::Current | Outcome::Empty | Outcome::Compared
        ) {
            self.steady = Some((digest, report.clone(), now));
        }
        Ok(report)
    }

    /// How many passes composed a manifest rather than repeating one.
    pub fn computations(&self) -> u64 {
        self.computations
    }

    /// The copy owns the row: nothing is written. The held copy is parsed
    /// once per blob id and the difference logged when it changes.
    async fn compare(
        &mut self,
        state: &Shared,
        sets: Sets,
        native: Computed,
    ) -> anyhow::Result<Report> {
        let report = |detail: Option<&str>, copy| Report {
            mode: Mode::Compare,
            state: Outcome::Compared,
            detail: detail.map(str::to_string),
            native: Some(native.clone()),
            copy,
        };
        let Some(held) = state.world_manifest.snapshot() else {
            return Ok(report(Some("no copy is held to compare with"), None));
        };
        if self.copy.as_ref().is_none_or(|(cid, ..)| *cid != held.cid) {
            let body = held.body.clone();
            let (copy, unparsed) = tokio::task::spawn_blocking(move || Sets::parse(&body))
                .await
                .context("manifest parse task")?
                .context("reading the held copy")?;
            self.copy = Some((held.cid.clone(), Arc::new(copy), unparsed));
        }
        let Some((blob, copy, unparsed)) = self.copy.clone() else {
            return Ok(report(Some("no copy is held to compare with"), None));
        };
        let compared = tokio::task::spawn_blocking(move || Compared {
            blob,
            only_native: sets.only_in_self(&copy),
            only_copy: copy.only_in_self(&sets),
            unparsed,
        })
        .await
        .context("manifest compare task")?;
        if self.logged.as_ref() != Some(&compared) {
            tracing::info!(
                copy = %compared.blob,
                native = %native.blob,
                occupied_only_native = compared.only_native.occupied,
                occupied_only_copy = compared.only_copy.occupied,
                roads_only_native = compared.only_native.roads,
                roads_only_copy = compared.only_copy.roads,
                empty_only_native = compared.only_native.empty,
                empty_only_copy = compared.only_copy.empty,
                unparsed = compared.unparsed,
                "computed world manifest compared with the copy"
            );
            self.logged = Some(compared.clone());
        }
        Ok(report(None, Some(compared)))
    }

    /// This job owns the row: the computed manifest against the row the
    /// snapshot saw. The bytes go to the blob store in the transaction that
    /// names them, the write is guarded on that row and commits only while
    /// this job's lease is the latest claim.
    #[allow(
        clippy::too_many_arguments,
        reason = "one pass's inputs, read once and used once"
    )]
    async fn publish(
        &mut self,
        state: &Shared,
        ctx: &JobContext,
        row: Option<HeldRow>,
        clock: NaiveDateTime,
        body: Bytes,
        native: Computed,
        now: Instant,
    ) -> anyhow::Result<Report> {
        let storage = &state.content.storage;
        let report = |outcome, detail: Option<String>| Report {
            mode: Mode::Serve,
            state: outcome,
            detail,
            native: Some(native.clone()),
            copy: None,
        };
        if let Some(row) = &row
            && row.cid == native.blob
        {
            self.shrink_since = None;
            if state
                .world_manifest
                .snapshot()
                .is_none_or(|held| held.cid != row.cid)
            {
                // The row names these bytes and this process does not serve
                // them: the store may have lost them, and no other pass
                // would bring them back.
                let mut tx = state
                    .pool
                    .begin()
                    .await
                    .context("restoring the manifest blob")?;
                crate::storage::gc::store_for_row(&mut tx, storage, &row.cid, body)
                    .await
                    .context("restoring the manifest blob")?;
                tx.commit().await.context("restoring the manifest blob")?;
                state.world_manifest.load(&state.pool, storage).await?;
            }
            return Ok(report(Outcome::Current, None));
        }
        let shrunk = row.as_ref().is_some_and(|row| {
            i64::from(native.occupied) * SHRINK_FACTOR < i64::from(row.occupied)
        });
        if let Some(row) = row.as_ref().filter(|_| shrunk) {
            let hold = state.settings.world_manifest_shrink_hold;
            let since = *self.shrink_since.get_or_insert_with(|| {
                tracing::error!(
                    computed = native.occupied,
                    held = row.occupied,
                    hold_secs = hold.as_secs(),
                    "the computed world manifest has under half the held one's occupied parcels; \
                     keeping the held one"
                );
                now
            });
            if now.duration_since(since) < hold {
                return Ok(report(
                    Outcome::ShrinkHeld,
                    Some(format!(
                        "{} occupied parcels computed against {} held: kept back until computed for {} s",
                        native.occupied,
                        row.occupied,
                        hold.as_secs()
                    )),
                ));
            }
            tracing::warn!(
                computed = native.occupied,
                held = row.occupied,
                "the smaller world manifest outlasted the shrink guard; accepting it"
            );
        } else {
            self.shrink_since = None;
        }
        if native.occupied == 0 {
            let Some(row) = row else {
                return Ok(report(
                    Outcome::Empty,
                    Some("no Genesis scene is active on this node".into()),
                ));
            };
            // The table admits no manifest without an occupied parcel, and
            // explorers would read one as an empty city.
            let mut tx = state
                .pool
                .begin()
                .await
                .context("removing explore.world_manifest")?;
            let removed =
                sqlx::query("DELETE FROM explore.world_manifest WHERE id = 1 AND blob_cid = $1")
                    .bind(&row.cid)
                    .execute(&mut *tx)
                    .await
                    .context("removing explore.world_manifest")?
                    .rows_affected();
            ctx.check_fence(&mut tx).await?;
            tx.commit()
                .await
                .context("removing explore.world_manifest")?;
            self.shrink_since = None;
            state.world_manifest.load(&state.pool, storage).await?;
            if removed == 0 {
                return Ok(report(Outcome::Overtaken, None));
            }
            tracing::warn!("no Genesis scene is active: the held world manifest was removed");
            return Ok(report(Outcome::Withdrawn, None));
        }
        let floor = state.settings.world_manifest_min_publish_interval;
        if let Some(row) = &row
            && clock
                < row
                    .fetched_at
                    .checked_add_signed(
                        chrono::Duration::from_std(floor).unwrap_or(chrono::Duration::MAX),
                    )
                    .unwrap_or(NaiveDateTime::MAX)
        {
            return Ok(report(
                Outcome::HeldBack,
                Some(format!(
                    "the held manifest is under {} s old",
                    floor.as_secs()
                )),
            ));
        }
        // A transaction of the pool, not the lease's session; the fence
        // check keeps what that session gave.
        let mut tx = state
            .pool
            .begin()
            .await
            .context("storing explore.world_manifest")?;
        crate::storage::gc::store_for_row(&mut tx, storage, &native.blob, body.clone())
            .await
            .context("storing the manifest blob")?;
        // No validators: a copy pass that takes the row over fetches
        // unconditionally.
        let stored = sqlx::query(
            "INSERT INTO explore.world_manifest AS m
                 (id, blob_cid, byte_size, occupied_count, roads_count, empty_count, etag, last_modified, fetched_at, checked_at)
             VALUES (1, $1, $2, $3, $4, $5, NULL, NULL, timezone('UTC', now()), timezone('UTC', now()))
             ON CONFLICT (id) DO UPDATE
             SET blob_cid = EXCLUDED.blob_cid, byte_size = EXCLUDED.byte_size,
                 occupied_count = EXCLUDED.occupied_count, roads_count = EXCLUDED.roads_count,
                 empty_count = EXCLUDED.empty_count, etag = NULL, last_modified = NULL,
                 fetched_at = EXCLUDED.fetched_at, checked_at = EXCLUDED.checked_at
             WHERE m.blob_cid = $6",
        )
        .bind(&native.blob)
        .bind(crate::casts::len_i64(body.len()))
        .bind(native.occupied)
        .bind(native.roads)
        .bind(native.empty)
        .bind(row.as_ref().map(|row| row.cid.as_str()))
        .execute(&mut *tx)
        .await
        .context("storing explore.world_manifest")?
        .rows_affected();
        ctx.check_fence(&mut tx).await?;
        tx.commit()
            .await
            .context("storing explore.world_manifest")?;
        self.shrink_since = None;
        state.world_manifest.load(&state.pool, storage).await?;
        if stored == 0 {
            return Ok(report(Outcome::Overtaken, None));
        }
        tracing::info!(
            occupied = native.occupied,
            roads = native.roads,
            empty = native.empty,
            bytes = body.len(),
            "world-manifest.json computed"
        );
        Ok(report(Outcome::Published, None))
    }

    /// Records the pass on the marker when its report changed or
    /// [`RECORD_INTERVAL`] passed since the last record, so an idle job
    /// writes one small row a minute. A current manifest is restamped
    /// checked with it. A failed record is bookkeeping, not a failed pass.
    async fn record(&mut self, state: &Shared, ctx: &JobContext, report: &Report, now: Instant) {
        let Ok(json) = serde_json::to_string(report) else {
            return;
        };
        let changed = self.recorded.as_ref().is_none_or(|(_, last)| *last != json);
        if !changed
            && self
                .recorded
                .as_ref()
                .is_some_and(|(at, _)| now.duration_since(*at) < RECORD_INTERVAL)
        {
            return;
        }
        if changed {
            ctx.progress(format!("{MIRROR}: {json}"));
        }
        let stored = async {
            sqlx::query(
                "INSERT INTO explore_api.mirror_passes AS p
                     (mirror, passes, items, cursor, started_at, completed_at, last_error)
                 VALUES ($1, 1, $2, $3, timezone('UTC', now()), timezone('UTC', now()), NULL)
                 ON CONFLICT (mirror) DO UPDATE
                 SET passes = p.passes + 1, items = EXCLUDED.items, cursor = EXCLUDED.cursor,
                     started_at = EXCLUDED.started_at, completed_at = EXCLUDED.completed_at,
                     last_error = NULL",
            )
            .bind(MIRROR)
            .bind(report.native.as_ref().map_or(0, |n| i64::from(n.occupied)))
            .bind(&json)
            .execute(&state.pool)
            .await?;
            if report.state == Outcome::Current
                && let Some(native) = &report.native
            {
                sqlx::query(
                    "UPDATE explore.world_manifest SET checked_at = timezone('UTC', now())
                     WHERE id = 1 AND blob_cid = $1",
                )
                .bind(&native.blob)
                .execute(&state.pool)
                .await?;
            }
            Ok::<_, sqlx::Error>(())
        }
        .await;
        match stored {
            Ok(()) => self.recorded = Some((now, json)),
            Err(e) => tracing::warn!(error = %e, "recording the world manifest pass failed"),
        }
    }
}

/// A failed pass on the marker: started and not complete, with its error.
async fn record_failure(pool: &PgPool, error: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO explore_api.mirror_passes (mirror, started_at, last_error)
         VALUES ($1, timezone('UTC', now()), $2)
         ON CONFLICT (mirror) DO UPDATE
         SET started_at = EXCLUDED.started_at, last_error = EXCLUDED.last_error",
    )
    .bind(MIRROR)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// The last pass any process recorded, for `GET /mirrors`.
pub fn recorded_report(cursor: Option<&str>) -> Value {
    cursor
        .and_then(|cursor| serde_json::from_str(cursor).ok())
        .unwrap_or(Value::Null)
}

/// The leased job's body: a [`Watcher`] ticking every [`WATCH_INTERVAL`]
/// until cancelled, a failed pass doubling the wait up to [`RETRY_MAX`].
pub async fn watch(state: &Shared, ctx: &JobContext) -> anyhow::Result<()> {
    let mut watcher = Watcher::default();
    let mut failures = 0u32;
    loop {
        let wait = match watcher.tick(state, ctx, Instant::now()).await {
            Ok(_) => {
                failures = 0;
                WATCH_INTERVAL
            }
            Err(e) => {
                failures = failures.saturating_add(1);
                tracing::warn!(error = %format!("{e:#}"), "world manifest pass failed");
                ctx.error(format!("{MIRROR}: {e:#}"));
                WATCH_INTERVAL
                    .saturating_mul(1 << failures.min(8))
                    .min(RETRY_MAX)
            }
        };
        tokio::select! {
            _ = ctx.cancel.cancelled() => return Ok(()),
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(parcels: &[Parcel]) -> BTreeSet<Parcel> {
        parcels.iter().copied().collect()
    }

    fn schema_roads() -> BTreeSet<Parcel> {
        const SCHEMA: &str = include_str!(concat!(env!("DCL_ONE_ROOT"), "/schemas/10_explore.sql"));
        let mut roads = BTreeSet::new();
        for insert in SCHEMA
            .split("INSERT INTO explore.road_positions (position) VALUES")
            .skip(1)
        {
            let values = insert.split(';').next().unwrap();
            for entry in values.split("('").skip(1) {
                let parcel = parse_parcel(entry.split('\'').next().unwrap()).unwrap();
                assert!(roads.insert(parcel), "{parcel:?} is seeded twice");
            }
        }
        roads
    }

    /// `RoadCoordinates.json` at `decentraland/places` `2269acb`, its 9,434
    /// entries sorted by `x` then `y` and hashed as `universe::digest` does.
    const PLACES_ROADS_DIGEST: &str =
        "96353b484809a1528da8105f8b17f65bb4867245fa95f674cec569fe4158eca5";

    #[test]
    fn the_seeded_roads_are_the_places_servers_list_and_lie_inside_the_city() {
        let roads = schema_roads();
        assert_eq!(roads.len(), 9_434);
        assert_eq!(universe::digest(roads.iter().copied()), PLACES_ROADS_DIGEST);
        assert!(roads.iter().all(|&road| universe::contains(road)));
    }

    #[test]
    fn empty_is_the_city_less_the_roads_and_the_occupied_parcels() {
        let roads = schema_roads();
        let road = *roads.first().unwrap();
        let plain = universe::parcels().find(|p| !roads.contains(p)).unwrap();
        let outside = (500, 500);
        assert!(!universe::contains(outside));
        let sets = Sets::compose(set(&[road, plain, outside]), roads.clone());

        assert_eq!(
            sets.occupied,
            set(&[road, plain, outside]),
            "a road scene stays occupied and a parcel outside the city is not dropped"
        );
        assert_eq!(
            sets.roads, roads,
            "roads are not made disjoint from occupied"
        );
        assert!(!sets.empty.contains(&road) && !sets.empty.contains(&plain));
        assert_eq!(
            sets.empty.len(),
            universe::PARCELS - roads.len() - 1,
            "the road scene's parcel is removed once and the outside parcel never was there"
        );
        assert!(sets.empty.iter().all(|&p| universe::contains(p)));
        assert_eq!(
            sets.counts(),
            Counts {
                occupied: 3,
                roads: 9_434,
                empty: 83_163
            }
        );
    }

    #[test]
    fn equal_sets_give_equal_bytes_in_the_places_servers_shape() {
        let roads = set(&[(2, 0), (-1, 5)]);
        let a = Sets::compose(set(&[(10, -3), (-2, 7), (2, 0)]), roads.clone());
        let b = Sets::compose([(2, 0), (-2, 7), (10, -3)].into_iter().collect(), roads);
        assert_eq!(a.body(), b.body());

        let body = a.body();
        let text = std::str::from_utf8(&body).unwrap();
        assert!(
            text.starts_with(
                r#"{"roads":["-1,5","2,0"],"occupied":["-2,7","2,0","10,-3"],"empty":["-150,-150","#
            ),
            "{}",
            &text[..120]
        );
        assert_eq!(super::super::validate(&body).unwrap(), a.counts());
        let (parsed, unparsed) = Sets::parse(&body).unwrap();
        assert_eq!(
            (parsed, unparsed),
            (a, 0),
            "the document reads back as its sets"
        );
    }

    #[test]
    fn a_manifest_is_read_leniently_and_compared_as_sets() {
        let (copy, unparsed) = Sets::parse(
            br#"{"occupied":["1,1","0,0",[2,2],"x",[1],7],"roads":[[5,5]],"empty":null}"#,
        )
        .unwrap();
        assert_eq!(unparsed, 3);
        assert_eq!(copy.occupied, set(&[(0, 0), (1, 1), (2, 2)]));
        assert_eq!((copy.roads, copy.empty), (set(&[(5, 5)]), set(&[])));

        let native = Sets {
            occupied: set(&[(1, 1), (0, 0), (3, 3)]),
            roads: set(&[(5, 5), (6, 6)]),
            empty: set(&[(9, 9)]),
        };
        let (copy, _) = Sets::parse(
            br#"{"occupied":["0,0","1,1","2,2"],"roads":["5,5"],"empty":["8,8","9,9"]}"#,
        )
        .unwrap();
        assert_eq!(
            native.only_in_self(&copy),
            Side {
                occupied: 1,
                roads: 1,
                empty: 0
            }
        );
        assert_eq!(
            copy.only_in_self(&native),
            Side {
                occupied: 1,
                roads: 0,
                empty: 1
            }
        );
        assert!(Sets::parse(b"not json").is_err());
    }

    #[test]
    fn a_report_is_the_marker_cursor_and_reads_back() {
        let report = Report {
            mode: Mode::Compare,
            state: Outcome::Compared,
            detail: None,
            native: Some(Computed {
                blob: "bafy-native".into(),
                occupied: 3,
                roads: 2,
                empty: 1,
            }),
            copy: Some(Compared {
                blob: "bafy-copy".into(),
                only_native: Side {
                    occupied: 1,
                    roads: 0,
                    empty: 0,
                },
                only_copy: Side::default(),
                unparsed: 0,
            }),
        };
        let cursor = serde_json::to_string(&report).unwrap();
        assert_eq!(
            recorded_report(Some(&cursor)),
            serde_json::json!({
                "mode": "compare", "state": "compared",
                "native": {"blob": "bafy-native", "occupied": 3, "roads": 2, "empty": 1},
                "copy": {
                    "blob": "bafy-copy",
                    "onlyNative": {"occupied": 1, "roads": 0, "empty": 0},
                    "onlyCopy": {"occupied": 0, "roads": 0, "empty": 0},
                    "unparsed": 0
                }
            })
        );
        assert_eq!(recorded_report(None), Value::Null);
        assert_eq!(recorded_report(Some("not a report")), Value::Null);
    }
}
