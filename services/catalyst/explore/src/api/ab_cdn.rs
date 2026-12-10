//! The asset-bundle CDN the explorer loads bundles from, served as a
//! bounded read-through cache of the upstream CDN (`ab-cdn.decentraland.org`,
//! `ABGEN_UPSTREAM_AB_CDN` in the old bundle): `GET`/`HEAD /ab-cdn/<path>`
//! for the shapes the boot corpus hits, `LOD/{n}/{cid}_{n}_{platform}`,
//! `manifest/{cid}_{platform}.json`, `v{n}/{cid}_{platform}`,
//! `v{n}/{cid}/{file}` (`scene.json`, `main.crdt`, `bin/index.js`, the
//! bundle itself) and `v{n}/assets/{file}`. The old gateway rewrote
//! `v{n}/assets/x` to `v{n}/x` for the abgen server's own layout; the
//! upstream CDN keeps the `assets/` segment (probed 2026-09-25: the boot
//! corpus' `v49/assets/{cid}_{hash}_mac` answers 200 there and `v49/{cid}_
//! {hash}_mac` 404), so the request path is the upstream path and the cache
//! key, no rewrite. The upstream answers found, gone (404 or 403) or, with no
//! upstream configured, nothing ([`Upstream`]); a failure answers 502
//! without caching, and a body shorter or longer than its `Content-Length`
//! is a failure. Every read asks for `Accept-Encoding: identity`, and a body
//! sent with another `Content-Encoding` is a failure too: stored bytes are
//! served under the node's own headers. With `ABGEN_RESULT_CDN` set, a key the upstream answers gone
//! for, or any key with no upstream, is asked there next (`first_source`):
//! an entity converted only on this node is on no upstream. Those reads take
//! [`RESULT_IN_FLIGHT`] slots of their own and wait a bounded time for an
//! answer, so a results CDN that does not answer holds none of the
//! upstream's; a key gone upstream whose results read fails is a 404 this
//! pod repeats for [`RESULTS_DOWN_MISS`] without asking again.
//!
//! Responses carry the producer's headers (abgen `lambda/README.md` at
//! `2ffe9780367b`, `space::object_headers`): bundles and other versioned
//! objects are content-addressed and `public, max-age=31536000, immutable`;
//! the keys the producer rewrites in place (`manifest/…`, `LOD/lod-reuse/…`)
//! answer `private, max-age=0, no-cache`, and a copy of one in the pod's
//! memory is served for [`REWRITTEN_KEY_LIFETIME`] after it was fetched or
//! read; past that the sources are asked again first, by one turn per key
//! that every request for it meanwhile waits for (a bounded number of them,
//! for a bounded time: [`FLIGHT_WAITERS`], [`FLIGHT_WAIT`]).
//!
//! Without `ASSET_BUNDLES_DIR`, an immutable body is kept in the pod's
//! bounded cache under [`crate::filecache`] (its own directory beside the ONE
//! blob store: the key is upstream's path, not a hash of the bytes) and an
//! upstream 404 is remembered for a minute; a rewritten key is kept in memory
//! only.
//!
//! With `ASSET_BUNDLES_DIR` set, the publications there are the only disk
//! tier: immutable bodies are kept under the same producer keys
//! ([`crate::publication`]), shared by every replica and never evicted, and
//! nothing is written to the pod's own disk (`AB_CDN_CACHE_DIR` is not
//! used). Only entities this node holds are published ([`entity_held`]): a
//! wearable or emote file `v{n}/{entityId}/…` and a scene's `LOD/…` key when
//! their entity is held, and a scene bundle `v{n}/assets/…` only through a
//! held manifest's file list. Anything else is served from the publications
//! when there, and otherwise fetched and served without being stored (kept
//! in memory only). An immutable body is published as it lands, in a task of
//! its own; a body that cannot be published is still served, and the next
//! request tries again. A fetched body for a key the ledger records other
//! bytes for gives way to the published file.
//!
//! A manifest is mutable, and only `manifest/<entityId>_<platform>.json`
//! with a content id and a known platform ([`PLATFORMS`]) is one; any other
//! `manifest/…` key is streamed, never stored. A held entity's manifest is a
//! row, never a file ([`crate::publication::manifests`]); a `manifest/…` file
//! on the mount is not read. A fetched manifest of a held entity that reports
//! explicit success (`exitCode` 0, or 12 when some assets failed and the
//! bundles stand; a missing code is no success) has its listed files fetched
//! and published under its version lane (`<version>/assets/<file>`, else
//! `<version>/<entityId>/<file>`), then its row written
//! ([`refresh_manifest`], which the conversion job also runs on its own
//! results), so a replica with the upstream disabled serves both. One pod
//! runs at most [`MANIFEST_REFRESHES`] such refreshes at once; past that a
//! manifest is served without one. A failure
//! or malformed manifest is served, never stored. A manifest's row is
//! written with the generation read before its fetch, so a refresh that
//! started before the row was retired or rewritten changes nothing. A
//! manifest is served from the pod's memory copy, then from the sources, and
//! from its row when no source has it (gone, failing or none configured).
//!
//! A published file that could not be read is not a miss: the sources are
//! asked, and when none has the key the answer is 503, never 404. When the
//! ledger records other bytes than a source answered, the published file is
//! served, and 503 when it could not be read: fetched bytes never stand in
//! for recorded ones.
//!
//! What a source answers never removes anything: a 404 or 403 is a miss for
//! that request, and a stored copy keeps being served. Removals come from
//! the node's own facts. Any key of an entity on the content denylist
//! (manifest, `LOD/…`, `v<n>/<entityId>/…`) answers 404, with or without
//! `ASSET_BUNDLES_DIR`, and its stored copy is retired (a file's at most once
//! per key and pod a minute). The leased hourly job [`HOLDING_SWEEP_JOB`]
//! ([`Cache::sweep_not_held`]) retires the stored manifests and entity keys
//! of entities the node definitely no longer holds; a holding it cannot read
//! retires nothing, and such a key is then streamed from the sources like
//! any key of an entity not held. Shared `v<n>/assets/…` bundles name no
//! entity: a manifest's row lists the ones it names, a denied entity's
//! tombstone keeps that list, and each one no live manifest lists is
//! retired, at the denial and again by every pass of the sweep while the
//! tombstone is kept ([`retire_unlisted`]). An entity merely not held keeps
//! them. Retiring stops storing a bundle, not serving it: a pod that holds a
//! copy in memory serves it until evicted, and a miss is streamed from the
//! sources like any key that names no entity.
//!
//! With [`Cache::with_request_storing`] off, a request writes nothing to the
//! mount or the manifest table: the route is a read-through over what is
//! stored, and only the conversion job publishes.
//!
//! The rest of the old bundle, the abgen registry write side, JIT
//! conversion, LOD manifest building and its denylist/queues admin, is a
//! prebuilt external binary with no source in this tree and stays out
//! (`explore::api::registry` keeps the cached upstream reader for the
//! registry reads).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::shared::cache::TtlMap;
use crate::shared::routing::get;
use anyhow::Context as _;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;

use super::Shared;
use crate::filecache::{FileCache, Served, Source, Supply, valid_rel};
use crate::publication::manifests::{
    Assets, MAX_MANIFEST_BYTES, Manifests, Put, TOMBSTONE_RETENTION,
};
use crate::publication::{ASSET_BUNDLES, Ledger, Outcome, PublishedStore, Record, overlapping};

pub const DEFAULT_UPSTREAM: &str = "https://ab-cdn.decentraland.org";
pub const DEFAULT_CACHE_DIR: &str = "/var/lib/catalyst/ab-cdn";
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 21_474_836_480;
/// Served bytes memoised in memory across requests.
const MEM_CACHE_BYTES: usize = 64 << 20;
/// Bodies of entities this node does not hold, memoised in memory only.
const STREAMED_MEM_BYTES: usize = 32 << 20;
/// Fetched copies of rewritten keys, memoised in memory with their age.
const REWRITTEN_MEM_BYTES: usize = 16 << 20;
/// A bundle is tens of MB at most; anything past this is not a bundle.
pub const BODY_CAP: usize = 256 << 20;
/// One upstream object read's budget, connection included.
pub const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(120);
/// Upstream reads in flight at once. Each buffers a whole object before it
/// lands in the file cache, and every uncached key is a read of its own, so
/// a burst of distinct misses is bounded here. The slot covers the read
/// only: a fetched body stays in memory, outside this bound, until its
/// client has read it, as a body served from the file cache does.
const UPSTREAM_IN_FLIGHT: usize = 16;
/// How long a miss waits for an upstream slot before it answers 503.
const UPSTREAM_SLOT_WAIT: Duration = Duration::from_secs(10);
/// Reads of the conversion results (`ABGEN_RESULT_CDN`) in flight at once:
/// slots of their own, so a results CDN that does not answer never holds
/// the upstream's.
pub(super) const RESULT_IN_FLIGHT: usize = 8;
/// How long a results read waits for its answer's headers, by default
/// ([`super::Settings::ab_cdn_results_wait`]); its body keeps
/// [`UPSTREAM_TIMEOUT`].
pub const RESULT_ANSWER_WAIT: Duration = Duration::from_secs(10);
/// How long a key the upstream answered gone for, and the results could not
/// be asked about, answers a miss without asking either again: shorter than
/// a remembered miss, since the results may hold it.
const RESULTS_DOWN_MISS: Duration = Duration::from_secs(10);
/// A results CDN that cannot be asked is logged at most this often.
const RESULTS_DOWN_LOG: Duration = Duration::from_secs(60);
/// How long a pod's memory copy of a rewritten key (`manifest/…`,
/// `LOD/lod-reuse/…`) is served before the sources are asked again.
pub const REWRITTEN_KEY_LIFETIME: Duration = Duration::from_secs(60);
/// How long one answer of [`entity_held`] is reused.
const HELD_TTL: Duration = Duration::from_secs(60);
/// Entities whose [`entity_held`] answer is kept at once.
const HELD_ENTRIES: usize = 65_536;
/// How long a request waits for one read of the node's holdings or of a
/// manifest row; past it the answer is unknown and nothing is stored.
const STORE_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Denied manifests whose retirement one pod remembers, so a denied key
/// requested again retires a row it just retired at most once per
/// [`REWRITTEN_KEY_LIFETIME`].
const RETIRED_ENTRIES: usize = 65_536;
/// Manifest keys one pod remembers as gone from the sources and the table.
const GONE_ENTRIES: usize = 65_536;
/// The longest key remembered as gone; a manifest key is shorter.
const GONE_KEY_BYTES: usize = 128;
/// How long a request waits for a rewritten key's turn another one started.
const FLIGHT_WAIT: Duration = Duration::from_secs(30);
/// The requests one turn keeps waiting beside the one that started it.
const FLIGHT_WAITERS: usize = 256;
/// The leased job that retires what the node no longer holds.
pub const HOLDING_SWEEP_JOB: &str = "ab-cdn-holding-sweep";
/// How often [`HOLDING_SWEEP_JOB`] runs.
pub const HOLDING_SWEEP_INTERVAL: Duration = Duration::from_secs(3600);
/// Stored keys one pass of [`HOLDING_SWEEP_JOB`] retires at most, manifests
/// and files together, so a catalogue that reads wrongly cannot empty the
/// store in one pass.
pub const HOLDING_SWEEP_CAP: usize = 1000;
/// Ledger rows one pass reads per statement.
const HOLDING_SWEEP_BATCH: usize = 1000;
/// Live manifest rows without a list one statement of the holding sweep reads at most.
const LIST_FILL_ROWS: usize = 100;
/// The bodies one such statement reads at most, past its first row.
const LIST_FILL_BYTES: usize = 8 << 20;
/// Background manifest refreshes one pod runs at once. Each holds one fetched
/// file body (up to [`BODY_CAP`]) while its publication waits for admission,
/// so a request for a held manifest past this bound is served without a
/// refresh, and the next one past its lifetime tries again.
const MANIFEST_REFRESHES: usize = 4;
/// How often a pod logs that it skipped manifest refreshes.
const REFRESH_SKIP_LOG: Duration = Duration::from_secs(60);
/// The only `Content-Encoding` a kept body may have: the node serves stored
/// bytes under its own headers, so a compressed body would reach clients as
/// a corrupt bundle.
const IDENTITY: &str = "identity";

/// A miss that found no upstream slot within [`UPSTREAM_SLOT_WAIT`].
#[derive(Debug)]
struct UpstreamBusy;

impl std::fmt::Display for UpstreamBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("asset-bundle CDN upstream busy")
    }
}

impl std::error::Error for UpstreamBusy {}

/// The upstream answered gone and the conversion results could not be
/// asked (a failure, no answer in time, no slot): the route's 404, kept for
/// [`RESULTS_DOWN_MISS`] only.
#[derive(Debug)]
struct ResultsUnavailable;

impl std::fmt::Display for ResultsUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("gone upstream, and the conversion results could not be asked")
    }
}

impl std::error::Error for ResultsUnavailable {}
pub const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(600);
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// The producer's policy for the keys it rewrites in place.
const REWRITTEN_CACHE_CONTROL: &str = "private, max-age=0, no-cache";
/// The producer's exit codes of a manifest whose bundles stand: a clean
/// conversion and one where some assets failed.
const SUCCESS_EXIT_CODES: [i64; 2] = [0, 12];

/// What an upstream CDN answered for a key; a failure or a timeout is an
/// error instead.
#[derive(Debug, PartialEq, Eq)]
pub enum Upstream {
    /// 2xx, with the whole body.
    Found(Vec<u8>),
    /// 404 or 403 (a bucket's answer for a missing key): the upstream has
    /// no such key. A miss for this request; nothing stored is removed.
    Gone,
    /// No upstream is configured: nobody to ask.
    Unconfigured,
}

impl Upstream {
    fn found(self) -> Option<Vec<u8>> {
        match self {
            Self::Found(bytes) => Some(bytes),
            Self::Gone | Self::Unconfigured => None,
        }
    }
}

/// Reads an upstream answer for one object: 404 and 403 are
/// [`Upstream::Gone`], another non-2xx status an error, a 2xx body with a
/// `Content-Encoding` other than `identity` an error, and any other 2xx body
/// is read up to [`BODY_CAP`] and checked against its `Content-Length`. The
/// conversion job reads its results through this too; both send
/// [`accept_identity`].
pub async fn read_answer(resp: reqwest::Response, shown: &str) -> anyhow::Result<Upstream> {
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::FORBIDDEN {
        return Ok(Upstream::Gone);
    }
    if !status.is_success() {
        anyhow::bail!("{shown} answered {status}");
    }
    if let Some(encoding) = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .filter(|e| !e.as_bytes().eq_ignore_ascii_case(IDENTITY.as_bytes()))
    {
        anyhow::bail!("{shown} answered with Content-Encoding {encoding:?}, not {IDENTITY}");
    }
    let advertised = resp.content_length();
    let body = crate::http::read_body_capped(resp, BODY_CAP)
        .await
        .with_context(|| format!("{shown}: reading the body"))?;
    check_length(advertised, body.len()).with_context(|| shown.to_string())?;
    Ok(Upstream::Found(body))
}

/// Asks the CDN at `request` for an uncompressed body, the only kind
/// [`read_answer`] keeps.
pub fn accept_identity(request: crate::http::GuardedRequest) -> crate::http::GuardedRequest {
    request.header(reqwest::header::ACCEPT_ENCODING, IDENTITY)
}

/// A body whose length differs from the `Content-Length` its upstream sent
/// is a failed read, neither stored nor remembered.
fn check_length(advertised: Option<u64>, received: usize) -> anyhow::Result<()> {
    match advertised {
        Some(len) if len != received as u64 => {
            anyhow::bail!("the body has {received} bytes, the upstream announced {len}")
        }
        _ => Ok(()),
    }
}

/// What the node knows of the entities behind the keys: whether it holds one
/// ([`entity_held`]), whether the content denylist names it, and what the
/// holding sweep removes from them.
#[async_trait::async_trait]
pub trait Holdings: Send + Sync {
    async fn held(&self, entity: &str) -> anyhow::Result<bool>;
    fn denied(&self, entity: &str) -> bool;
    /// Whether the catalogues can decide a removal: the content sync is
    /// complete (`Syncing`, and no unsynced copy of a peer) and the content
    /// catalogue holds a live deployment. A wiped, restoring or partial
    /// catalogue must retire nothing.
    async fn catalogue_ready(&self) -> anyhow::Result<bool>;
    /// Whether the worlds catalogue can decide a removal ([`worlds_state`]).
    /// While it cannot, an entity absent from both catalogues is unknown and
    /// only a denylisted one is retired.
    async fn worlds(&self) -> anyhow::Result<Worlds>;
    /// The ones of `entities` the node definitely does not hold; none while
    /// the content catalogue is empty, and only denylisted ones while the
    /// worlds catalogue cannot decide.
    async fn not_held(&self, entities: &[String]) -> anyhow::Result<Vec<String>>;
    /// Retires at most `limit` stored manifests whose entity the node
    /// definitely does not hold, in one statement under the same two guards,
    /// and answers their keys.
    async fn retire_manifests_not_held(&self, limit: usize) -> anyhow::Result<Vec<String>>;
    /// The ones of `entities` in neither catalogue that stay only because
    /// the worlds catalogue cannot decide; none while it can.
    async fn undecided(&self, entities: &[String]) -> anyhow::Result<Vec<String>>;
    /// How many stored manifests stay for that reason.
    async fn manifests_undecided(&self) -> anyhow::Result<usize>;
}

/// The node's [`Holdings`]: [`entity_held`] over its pool, the content
/// denylist its content routes consult (the operator's and the remote lists)
/// and its content sync status.
pub struct NodeHoldings {
    pool: sqlx::PgPool,
    denylist: Arc<crate::content::Denylist>,
    sync: Option<Arc<crate::content::SyncStatus>>,
}

impl NodeHoldings {
    pub fn new(pool: sqlx::PgPool, denylist: Arc<crate::content::Denylist>) -> Self {
        Self {
            pool,
            denylist,
            sync: None,
        }
    }

    /// Reads the content sync's state from `sync`; without it the catalogue
    /// is never ready and the holding sweep retires nothing.
    pub fn with_sync(mut self, sync: Arc<crate::content::SyncStatus>) -> Self {
        self.sync = Some(sync);
        self
    }
}

#[async_trait::async_trait]
impl Holdings for NodeHoldings {
    async fn held(&self, entity: &str) -> anyhow::Result<bool> {
        Ok(entity_held(&self.pool, entity).await?)
    }

    fn denied(&self, entity: &str) -> bool {
        self.denylist.contains(entity)
    }

    async fn catalogue_ready(&self) -> anyhow::Result<bool> {
        let synced = self.sync.as_ref().is_some_and(|sync| sync.takes_deploys());
        Ok(synced && catalogue_live(&self.pool).await?)
    }

    async fn worlds(&self) -> anyhow::Result<Worlds> {
        Ok(worlds_state(&self.pool).await?)
    }

    async fn not_held(&self, entities: &[String]) -> anyhow::Result<Vec<String>> {
        Ok(entities_not_held(&self.pool, entities).await?)
    }

    async fn retire_manifests_not_held(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        Ok(retire_manifests_not_held(&self.pool, limit).await?)
    }

    async fn undecided(&self, entities: &[String]) -> anyhow::Result<Vec<String>> {
        Ok(entities_undecided(&self.pool, entities).await?)
    }

    async fn manifests_undecided(&self) -> anyhow::Result<usize> {
        Ok(manifests_undecided(&self.pool).await?)
    }
}

/// The holding rule as SQL over the entity id expression `$id`: not on the
/// operator's denylist, and deployed in the content catalogue or in an
/// unblocked world. The one place the rule is written.
macro_rules! held_sql {
    ($id:literal) => {
        concat!(
            "NOT EXISTS (SELECT 1 FROM content.denylist WHERE id = ",
            $id,
            ") AND (EXISTS (SELECT 1 FROM content.deployments WHERE entity_id = ",
            $id,
            " AND deleter_deployment IS NULL) \
              OR EXISTS (SELECT 1 FROM worlds.world_scenes s \
                         JOIN worlds.worlds w ON w.name = s.world_name \
                         WHERE s.entity_id = ",
            $id,
            " AND w.blocked_since IS NULL))"
        )
    };
}

/// The content catalogue holds a live deployment: an empty one is a wiped or
/// restoring database, never a node that holds nothing.
macro_rules! catalogue_live_sql {
    () => {
        "EXISTS (SELECT 1 FROM content.deployments WHERE deleter_deployment IS NULL)"
    };
}

/// The worlds catalogue can decide that an entity is in no world: it holds a
/// scene, and a node that mirrors worlds (a `scenes` row in
/// `worlds.mirror_passes`) has completed a pass and runs none now. An empty,
/// restoring or half-mirrored catalogue decides nothing.
macro_rules! worlds_live_sql {
    () => {
        "(EXISTS (SELECT 1 FROM worlds.world_scenes) \
          AND NOT EXISTS (SELECT 1 FROM worlds.mirror_passes \
                          WHERE mirror = 'scenes' \
                            AND (pass_completed_at IS NULL OR cursor IS NOT NULL)))"
    };
}

/// An entity the node definitely does not hold, as SQL over the entity id
/// expression `$id`: not held by [`held_sql`], and either on the operator's
/// denylist or absent from a worlds catalogue that can decide
/// ([`worlds_live_sql`]). Anything else not held is unknown.
macro_rules! not_held_sql {
    ($id:literal) => {
        concat!(
            "(NOT (",
            held_sql!($id),
            ") AND (EXISTS (SELECT 1 FROM content.denylist WHERE id = ",
            $id,
            ") OR ",
            worlds_live_sql!(),
            "))"
        )
    };
}

/// An entity that stays only because the worlds catalogue cannot decide, as
/// SQL over the entity id expression `$id`: in neither catalogue, not on the
/// operator's denylist, and [`worlds_live_sql`] false.
macro_rules! undecided_sql {
    ($id:literal) => {
        concat!(
            "(NOT (",
            held_sql!($id),
            ") AND NOT EXISTS (SELECT 1 FROM content.denylist WHERE id = ",
            $id,
            ") AND NOT ",
            worlds_live_sql!(),
            ")"
        )
    };
}

/// Whether this node holds `entity`, the rule of what its asset-bundle
/// publications keep (ADR 2026-11-24 node volume layout): an entity deployed
/// in its content catalogue (a `content.deployments` row with no
/// `deleter_deployment`) or in its Worlds catalogue (a `worlds.world_scenes`
/// row of a world with no operator block, `worlds.worlds.blocked_since`), and
/// whose id is not on the operator's `content.denylist`. Narrowing what a
/// node publishes changes [`held_sql`].
pub async fn entity_held(pool: &sqlx::PgPool, entity: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(concat!("SELECT ", held_sql!("$1")))
        .bind(entity)
        .fetch_one(pool)
        .await
}

/// Whether the content catalogue holds a live deployment.
pub async fn catalogue_live(pool: &sqlx::PgPool) -> sqlx::Result<bool> {
    sqlx::query_scalar(concat!("SELECT ", catalogue_live_sql!()))
        .fetch_one(pool)
        .await
}

/// Whether the worlds catalogue can decide a removal ([`worlds_live_sql`]).
pub async fn worlds_live(pool: &sqlx::PgPool) -> sqlx::Result<bool> {
    sqlx::query_scalar(concat!("SELECT ", worlds_live_sql!()))
        .fetch_one(pool)
        .await
}

/// What the worlds catalogue can say of an entity in neither catalogue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Worlds {
    /// It holds a scene and no mirror pass is unfinished: the entity is in
    /// no world.
    Decides,
    /// `worlds.world_scenes` is empty: a node with no world scene, or a
    /// wiped or restoring catalogue.
    NoScene,
    /// The worlds scenes mirror has completed no pass or runs one.
    MirrorIncomplete,
}

impl Worlds {
    /// Why it cannot decide; none when it can.
    pub fn unknown(self) -> Option<&'static str> {
        match self {
            Self::Decides => None,
            Self::NoScene => Some("no world scene"),
            Self::MirrorIncomplete => Some("incomplete worlds mirror pass"),
        }
    }
}

/// The two legs of [`worlds_live_sql`], read apart to name the one that fails.
pub async fn worlds_state(pool: &sqlx::PgPool) -> sqlx::Result<Worlds> {
    let (scene, unfinished): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM worlds.world_scenes), \
                EXISTS (SELECT 1 FROM worlds.mirror_passes \
                        WHERE mirror = 'scenes' \
                          AND (pass_completed_at IS NULL OR cursor IS NOT NULL))",
    )
    .fetch_one(pool)
    .await?;
    Ok(match (scene, unfinished) {
        (false, _) => Worlds::NoScene,
        (true, true) => Worlds::MirrorIncomplete,
        (true, false) => Worlds::Decides,
    })
}

/// The ones of `entities` that stay only because the worlds catalogue cannot
/// decide ([`undecided_sql`]), in one statement.
pub async fn entities_undecided(
    pool: &sqlx::PgPool,
    entities: &[String],
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(concat!(
        "SELECT e.id FROM unnest($1::text[]) AS e(id) WHERE ",
        undecided_sql!("e.id")
    ))
    .bind(entities)
    .fetch_all(pool)
    .await
}

/// How many live rows of `ops.asset_bundle_manifests` stay only because the
/// worlds catalogue cannot decide ([`undecided_sql`]).
pub async fn manifests_undecided(pool: &sqlx::PgPool) -> sqlx::Result<usize> {
    let left: i64 = sqlx::query_scalar(concat!(
        "SELECT count(*) FROM ops.asset_bundle_manifests c \
          WHERE c.retired_at IS NULL AND ",
        undecided_sql!("c.entity_id")
    ))
    .fetch_one(pool)
    .await?;
    Ok(usize::try_from(left).unwrap_or(0))
}

/// The ones of `entities` this node definitely does not hold
/// ([`not_held_sql`]), in one statement; none while the content catalogue is
/// empty, and only denylisted ones while the worlds catalogue cannot decide.
pub async fn entities_not_held(
    pool: &sqlx::PgPool,
    entities: &[String],
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(concat!(
        "SELECT e.id FROM unnest($1::text[]) AS e(id) WHERE ",
        not_held_sql!("e.id"),
        " AND ",
        catalogue_live_sql!()
    ))
    .bind(entities)
    .fetch_all(pool)
    .await
}

/// Leaves at most `limit` live rows of `ops.asset_bundle_manifests` whose
/// entity this node definitely does not hold ([`not_held_sql`]) tombstones,
/// each under a new generation, and answers their keys; none while the
/// content catalogue is empty, and only denylisted ones while the worlds
/// catalogue cannot decide. One statement: a row another replica retires
/// first is skipped. A denied entity's tombstone keeps its list of shared
/// bundles, which [`Cache::sweep_not_held`] then retires where no live row
/// lists them; one merely not held drops it. The denylist it reads is the
/// operator's `content.denylist`: a manifest of an entity only a remote list
/// names is retired by a request for it ([`Cache::retire_denied`]), never
/// here.
pub async fn retire_manifests_not_held(
    pool: &sqlx::PgPool,
    limit: usize,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(concat!(
        "UPDATE ops.asset_bundle_manifests m \
         SET body = NULL, sha256 = NULL, retired_at = now(), \
             generation = nextval('ops.file_publication_generation'), \
             assets = CASE WHEN EXISTS (SELECT 1 FROM content.denylist \
                                        WHERE id = m.entity_id) THEN m.assets END \
         WHERE m.key IN (SELECT c.key FROM ops.asset_bundle_manifests c \
                         WHERE c.retired_at IS NULL AND ",
        not_held_sql!("c.entity_id"),
        " ORDER BY c.key LIMIT $1) \
           AND m.retired_at IS NULL AND ",
        catalogue_live_sql!(),
        " RETURNING m.key"
    ))
    .bind(i64::try_from(limit).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await
}

/// What the node knows of one entity's holding. A failed or timed-out read
/// is [`Holding::Unknown`], which stores nothing and retires nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holding {
    Held,
    NotHeld,
    Unknown,
}

/// What one pass of the holding sweep did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// Stored manifests retired.
    pub manifests: usize,
    /// Published files retired.
    pub files: usize,
    /// Shared bundles of denied entities' manifests retired.
    pub assets: usize,
    /// The catalogue was not ready and the pass stopped.
    pub refused: bool,
    /// Why the worlds catalogue could not decide when the pass started
    /// ([`Worlds::unknown`]): only denylisted entities were retired.
    pub worlds_unknown: Option<&'static str>,
    /// Stored manifests left for that reason.
    pub left_manifests: usize,
    /// Published files the pass walked and left for that reason.
    pub left_files: usize,
    /// The pass stopped at [`HOLDING_SWEEP_CAP`].
    pub capped: bool,
    /// Live manifest rows whose list of shared bundles the pass filled from their body.
    pub lists_filled: usize,
    /// Live manifest rows without a list whose body does not parse: each keeps every shared
    /// bundle from retirement until it is rewritten or retired.
    pub lists_unreadable: usize,
    /// A live manifest row still had no list, so no denied manifest's bundle was retired.
    pub lists_missing: bool,
}

/// What a key is, as the publication rules read it.
#[derive(Debug, PartialEq, Eq)]
enum Kind<'a> {
    /// `manifest/…`, rewritten in place; its entity when the key is
    /// `manifest/<entityId>_<platform>.json`.
    Manifest(Option<&'a str>),
    /// `LOD/lod-reuse/…`, the producer's reuse index, rewritten in place and
    /// keyed by a digest, so no entity is known for it.
    LodReuse,
    /// Another `LOD/…` key: immutable, its scene the file name's leading
    /// content id (`LOD/<n>/<sceneId>_<n>_<platform>`,
    /// `LOD/lods-unity/manifests/<sceneId>_…`, `LOD/lods-bevy/lods/<sceneId>_1.glb`).
    Lod(Option<&'a str>),
    /// `v<n>/assets/<bundle>`: a scene bundle, which other entities can share.
    SceneBundle,
    /// `v<n>/<entityId>/<file>`: a wearable or emote bundle, or a scene source.
    EntityFile(&'a str),
    /// Anything else the route admits (the flat `v<n>/<cid>_<platform>`).
    Other,
}

impl<'a> Kind<'a> {
    fn of(key: &'a str) -> Self {
        let cid = |id: &'a str| content_id(id).then_some(id);
        if key.starts_with("manifest/") {
            return Self::Manifest(manifest_entity(key));
        }
        if key.starts_with("LOD/lod-reuse/") {
            return Self::LodReuse;
        }
        if let Some(rest) = key.strip_prefix("LOD/") {
            let name = rest.rsplit('/').next().unwrap_or(rest);
            let scene = name.split_once('_').and_then(|(id, _)| cid(id));
            return Self::Lod(scene);
        }
        let mut segments = key.splitn(3, '/');
        let (_version, second, third) = (segments.next(), segments.next(), segments.next());
        match (second, third) {
            (Some("assets"), Some(_)) => Self::SceneBundle,
            (Some(entity), Some(_)) => cid(entity).map_or(Self::Other, Self::EntityFile),
            _ => Self::Other,
        }
    }

    fn rewritten(&self) -> bool {
        matches!(self, Self::Manifest(_) | Self::LodReuse)
    }

    /// The entity whose holding decides this key's publication: published
    /// when held, retired when denied or no longer held.
    fn entity(&self) -> Option<&'a str> {
        match self {
            Self::Manifest(Some(entity)) | Self::EntityFile(entity) | Self::Lod(Some(entity)) => {
                Some(entity)
            }
            Self::Manifest(None)
            | Self::Lod(None)
            | Self::LodReuse
            | Self::SceneBundle
            | Self::Other => None,
        }
    }
}

/// Keys with when something was last done for each, at most `max_entries`:
/// a full map drops its entries older than `max_age`, then all.
struct Recent {
    entries: parking_lot::Mutex<HashMap<String, tokio::time::Instant>>,
    max_entries: usize,
    max_age: Duration,
}

impl Recent {
    fn new(max_entries: usize, max_age: Duration) -> Self {
        Self {
            entries: Default::default(),
            max_entries,
            max_age,
        }
    }

    /// Notes `key` at `at` unless it was noted less than `within` ago;
    /// answers whether it did.
    fn claim(&self, key: &str, at: tokio::time::Instant, within: Duration) -> bool {
        let mut entries = self.entries.lock();
        if entries.get(key).is_some_and(|last| last.elapsed() < within) {
            return false;
        }
        if entries.len() >= self.max_entries && !entries.contains_key(key) {
            entries.retain(|_, last| last.elapsed() < self.max_age);
            if entries.len() >= self.max_entries {
                entries.clear();
            }
        }
        entries.insert(key.to_string(), at);
        true
    }

    /// Whether `key` was noted less than `within` ago.
    fn noted(&self, key: &str, within: Duration) -> bool {
        let entries = self.entries.lock();
        entries.get(key).is_some_and(|last| last.elapsed() < within)
    }

    fn forget(&self, key: &str) {
        self.entries.lock().remove(key);
    }
}

/// How a cold rewritten key's turn ended, as every request that waited for
/// it is answered: the body itself, whatever its size, or the same miss or
/// failure.
#[derive(Clone)]
enum Landed {
    Hit(Bytes, Source),
    Miss,
    /// [`UpstreamBusy`], the route's 503.
    Busy,
    Failed(Arc<str>),
}

impl Landed {
    fn of(read: anyhow::Result<Served>) -> Self {
        match read {
            Ok(Served::Hit(bytes, source)) => Self::Hit(bytes, source),
            Ok(Served::Miss) => Self::Miss,
            Err(e) if e.is::<UpstreamBusy>() => Self::Busy,
            Err(e) => Self::Failed(format!("{e:#}").into()),
        }
    }

    fn served(self) -> anyhow::Result<Served> {
        match self {
            Self::Hit(bytes, source) => Ok(Served::Hit(bytes, source)),
            Self::Miss => Ok(Served::Miss),
            Self::Busy => Err(UpstreamBusy.into()),
            Self::Failed(error) => Err(anyhow::anyhow!("{error}")),
        }
    }
}

/// The turns in flight, one per cold rewritten key: a turn runs in a task of
/// its own, so a request that goes away cancels nothing, and every request
/// for the key meanwhile waits for its answer.
#[derive(Default)]
struct Flights {
    keys: parking_lot::Mutex<HashMap<String, Flight>>,
}

/// A key's turn in flight, as the requests that wait for it see it.
struct Flight {
    landed: tokio::sync::watch::Receiver<Option<Landed>>,
    /// The requests waiting for it beside the one that started it.
    waiting: Arc<std::sync::atomic::AtomicUsize>,
}

/// A request's place among a turn's waiters, given back when it leaves.
struct Waiter(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Waiter {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The running end of a turn. Dropping it forgets the key and answers the
/// waiters in one step, with a failure when the turn ended without an answer.
struct Turn {
    cache: Arc<Cache>,
    key: String,
    landed: tokio::sync::watch::Sender<Option<Landed>>,
    outcome: Option<Landed>,
}

impl Turn {
    fn land(mut self, outcome: Landed) {
        self.outcome = Some(outcome);
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let outcome = self
            .outcome
            .take()
            .unwrap_or_else(|| Landed::Failed("the read ended without an answer".into()));
        let mut keys = self.cache.flights.keys.lock();
        keys.remove(&self.key);
        self.landed.send_replace(Some(outcome));
    }
}

/// Fetched copies of rewritten keys, each with when it was fetched, bounded
/// by bytes (the oldest go first).
#[derive(Default)]
struct Rewritten {
    entries: parking_lot::Mutex<HashMap<String, (Bytes, tokio::time::Instant)>>,
}

impl Rewritten {
    /// The copy, when fetched less than `max_age` ago.
    fn within(&self, key: &str, max_age: Duration) -> Option<Bytes> {
        let entries = self.entries.lock();
        let (bytes, at) = entries.get(key)?;
        (at.elapsed() < max_age).then(|| bytes.clone())
    }

    fn insert(&self, key: &str, bytes: Bytes) {
        if bytes.len() > REWRITTEN_MEM_BYTES {
            return;
        }
        let mut entries = self.entries.lock();
        entries.insert(key.to_string(), (bytes, tokio::time::Instant::now()));
        let mut used: usize = entries.values().map(|(b, _)| b.len()).sum();
        while used > REWRITTEN_MEM_BYTES {
            let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, (_, at))| *at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((old, _)) = entries.remove(&oldest) {
                used -= old.len();
            }
        }
    }

    fn remove(&self, key: &str) {
        self.entries.lock().remove(key);
    }

    #[cfg(test)]
    fn backdate(&self, key: &str, by: Duration) {
        if let Some((_, at)) = self.entries.lock().get_mut(key) {
            *at = at.checked_sub(by).expect("a backdate within the clock");
        }
    }
}

/// A fetched manifest waiting for the refresh in flight, with its row's
/// generation read before its fetch.
type Waiting = (Bytes, Option<i64>);

pub struct Cache {
    /// `AB_CDN_CACHE_DIR`, the pod-local cache; `None` with publications.
    pub store: Option<Arc<FileCache>>,
    /// `ASSET_BUNDLES_DIR`: the durable publications, the only disk tier
    /// when set; `None` = the local cache alone.
    pub published: Option<PublishedStore>,
    supply: Arc<Supply<String>>,
    /// With publications: the bodies of entities this node does not hold,
    /// fetched once per key at a time and kept in memory only.
    streamed: Arc<Supply<String>>,
    rewritten: Rewritten,
    /// The stored manifests of held entities; used with `published` only.
    manifests: Option<Arc<dyn Manifests>>,
    /// Whether a request may store what it fetched and retire what is
    /// denied; off, the route only reads.
    store_on_request: bool,
    /// Who decides holding and denial; `None` knows nothing.
    holdings: Option<Arc<dyn Holdings>>,
    held: TtlMap<String, bool>,
    upstream_reads: tokio::sync::Semaphore,
    /// [`RESULT_IN_FLIGHT`] slots of the results reads.
    result_reads: tokio::sync::Semaphore,
    /// Keys answered gone upstream whose results could not be asked:
    /// a miss for [`RESULTS_DOWN_MISS`].
    results_down: Recent,
    /// When this pod last logged a results CDN it could not ask.
    results_down_logged: Recent,
    /// Denied keys this pod recently tried to retire a published file of:
    /// one attempt per key per [`REWRITTEN_KEY_LIFETIME`].
    retired_files: Recent,
    /// Manifests whose dependency completion runs in the background, each
    /// with the newest fetched body, and the generation read before its
    /// fetch, waiting for the run in flight to end.
    refreshing: Arc<parking_lot::Mutex<HashMap<String, Option<Waiting>>>>,
    /// [`MANIFEST_REFRESHES`] permits, one per key refreshing.
    refreshes: Arc<tokio::sync::Semaphore>,
    /// When this pod last logged a skipped refresh.
    refresh_skipped: Recent,
    /// Denied manifests this pod recently retired.
    retired: Recent,
    /// The turns of the cold rewritten keys being read and fetched.
    flights: Flights,
    /// [`FLIGHT_WAIT`].
    flight_wait: Duration,
    /// Manifest keys the sources answered gone for while no stored row
    /// answered: a miss for [`REWRITTEN_KEY_LIFETIME`] without asking the
    /// sources again.
    gone: Recent,
}

impl Cache {
    pub fn new(
        dir: PathBuf,
        max_bytes: u64,
        published: Option<PathBuf>,
        ledger: Arc<dyn Ledger>,
    ) -> anyhow::Result<Self> {
        if let Some(root) = &published {
            anyhow::ensure!(
                !overlapping(root, &dir),
                "ASSET_BUNDLES_DIR ({}) and AB_CDN_CACHE_DIR ({}) must not contain each other: \
                 the cache's eviction must never reach a publication",
                root.display(),
                dir.display()
            );
        }
        let (supply, store, published) = match published {
            Some(root) => {
                crate::publication::warn_left_behind("AB_CDN_CACHE_DIR", &dir, "ASSET_BUNDLES_DIR");
                let published = PublishedStore::open(root.clone(), ASSET_BUNDLES, ledger.clone())
                    .with_context(|| {
                    format!(
                        "opening the asset-bundle publications at {}",
                        root.display()
                    )
                })?;
                (
                    Supply::shared(published.clone(), MEM_CACHE_BYTES),
                    None,
                    Some(published),
                )
            }
            None => {
                let store = Arc::new(FileCache::new(dir.clone(), max_bytes));
                store.init().with_context(|| {
                    format!("initializing the ab-cdn cache at {}", dir.display())
                })?;
                (
                    Supply::new(store.clone(), MEM_CACHE_BYTES),
                    Some(store),
                    None,
                )
            }
        };
        Ok(Self {
            supply: Arc::new(supply),
            streamed: Arc::new(Supply::memory(STREAMED_MEM_BYTES)),
            rewritten: Rewritten::default(),
            manifests: None,
            store_on_request: true,
            holdings: None,
            held: TtlMap::bounded(HELD_TTL, HELD_ENTRIES),
            upstream_reads: tokio::sync::Semaphore::new(UPSTREAM_IN_FLIGHT),
            result_reads: tokio::sync::Semaphore::new(RESULT_IN_FLIGHT),
            results_down: Recent::new(GONE_ENTRIES, RESULTS_DOWN_MISS),
            results_down_logged: Recent::new(1, RESULTS_DOWN_LOG),
            retired_files: Recent::new(RETIRED_ENTRIES, REWRITTEN_KEY_LIFETIME),
            refreshing: Default::default(),
            refreshes: Arc::new(tokio::sync::Semaphore::new(MANIFEST_REFRESHES)),
            refresh_skipped: Recent::new(1, REFRESH_SKIP_LOG),
            retired: Recent::new(RETIRED_ENTRIES, REWRITTEN_KEY_LIFETIME),
            flights: Flights::default(),
            flight_wait: FLIGHT_WAIT,
            gone: Recent::new(GONE_ENTRIES, REWRITTEN_KEY_LIFETIME),
            published,
            store,
        })
    }

    /// Decides holding and denial with `holdings`; without it, every holding
    /// is unknown and nothing is published but a conversion's results.
    pub fn with_holdings(mut self, holdings: Arc<dyn Holdings>) -> Self {
        self.holdings = Some(holdings);
        self
    }

    /// Keeps the manifests of held entities in `manifests`; without it, a
    /// manifest is served from memory and the sources only.
    pub fn with_manifests(mut self, manifests: Arc<dyn Manifests>) -> Self {
        self.manifests = Some(manifests);
        self
    }

    /// Whether a request stores what it fetched (the default). Off, the
    /// route writes neither the mount nor the manifest table: it serves what
    /// is stored and streams the rest.
    pub fn with_request_storing(mut self, store: bool) -> Self {
        self.store_on_request = store;
        self
    }

    /// Waits [`FLIGHT_WAIT`] as `wait`.
    #[cfg(test)]
    pub(crate) fn with_flight_wait(mut self, wait: Duration) -> Self {
        self.flight_wait = wait;
        self
    }

    /// Waits until no fetched body is still being published or landed.
    #[cfg(test)]
    pub(crate) async fn landed(&self) {
        self.supply.landed().await;
    }

    /// Waits until no manifest refresh runs.
    #[cfg(test)]
    pub(crate) async fn refreshed(&self) {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !self.refreshing.lock().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("manifest refreshes end");
    }

    /// Ages this pod's memory copy of the rewritten `key` past
    /// [`REWRITTEN_KEY_LIFETIME`].
    #[cfg(test)]
    pub(crate) fn expire_rewritten(&self, key: &str) {
        self.rewritten.backdate(key, REWRITTEN_KEY_LIFETIME * 2);
        self.gone.forget(key);
    }

    /// What the node knows of `entity`'s holding, a definite answer reused
    /// for [`HELD_TTL`]. The denylist's answer is definite. A failed read, or
    /// one past [`STORE_READ_TIMEOUT`], is [`Holding::Unknown`] and not
    /// reused: the next request asks again.
    async fn holding(&self, entity: &str) -> Holding {
        let Some(holdings) = &self.holdings else {
            return Holding::Unknown;
        };
        // The in-memory denylist also holds the remote lists `entity_held` does not read.
        if holdings.denied(entity) {
            return Holding::NotHeld;
        }
        let read = self
            .held
            .get_or_fetch(entity.to_string(), || async {
                tokio::time::timeout(STORE_READ_TIMEOUT, holdings.held(entity))
                    .await
                    .map_err(|_| anyhow::anyhow!("the holding read timed out"))?
            })
            .await;
        match read {
            Ok(true) => Holding::Held,
            Ok(false) => Holding::NotHeld,
            Err(e) => {
                tracing::warn!(entity, error = %format!("{e:#}"), "asset-bundle holding unknown; served without publishing");
                Holding::Unknown
            }
        }
    }

    fn denied(&self, entity: &str) -> bool {
        self.holdings.as_ref().is_some_and(|h| h.denied(entity))
    }

    /// Serves `key` (see the module docs); `fetch` reads any key upstream.
    async fn serve<F, Fut>(self: &Arc<Self>, key: &str, fetch: F) -> anyhow::Result<Served>
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = anyhow::Result<Upstream>> + Send + 'static,
    {
        let kind = Kind::of(key);
        if kind.rewritten() {
            return self.serve_rewritten(key, &kind, fetch).await;
        }
        // Either way a denied entity's key is refused, a copy in the pod-local cache included.
        if let Some(entity) = kind.entity()
            && self.denied(entity)
        {
            self.retire_denied(key).await;
            return Ok(Served::Miss);
        }
        let key_owned = key.to_string();
        let Some(published) = &self.published else {
            return self
                .supply
                .get(
                    &key_owned,
                    key,
                    || async { Ok(fetch(key.to_string()).await?.found()) },
                    |_| Ok(()),
                )
                .await;
        };
        // A stored hit asks nothing: the holding sweep retires what is no longer held.
        // A file that could not be read still asks the sources; a miss after it is its error.
        let unreadable = match self.supply.get_local(&key_owned, key).await {
            Ok(Some(bytes)) => return Ok(Served::Hit(bytes, Source::Published)),
            Ok(None) => None,
            Err(e) => Some(e),
        };
        let stored_unreadable = unreadable.is_some();
        let or_unreadable = |served: anyhow::Result<Served>| match (served, unreadable) {
            (Ok(Served::Miss), Some(e)) => Err(e),
            (served, _) => served,
        };
        let fetched = || async move {
            match checked(published, key, fetch(key.to_string())).await {
                // Not a miss to remember: the key may be published.
                Ok(None) if stored_unreadable => {
                    Err(crate::publication::Unreadable(key.to_string()).into())
                }
                Err(e) if stored_unreadable && e.is::<ResultsUnavailable>() => {
                    Err(crate::publication::Unreadable(key.to_string()).into())
                }
                found => found,
            }
        };
        let publish = match (&kind, kind.entity()) {
            (Kind::EntityFile(_) | Kind::Lod(_), Some(entity))
                if self.store_on_request && self.holding(entity).await == Holding::Held =>
            {
                Some(entity.to_string())
            }
            _ => None,
        };
        let Some(entity) = publish else {
            return or_unreadable(
                self.streamed
                    .get(&key_owned, key, fetched, |_| Ok(()))
                    .await,
            );
        };
        let served = self
            .supply
            .get_into(&key_owned, key, fetched, |_| Ok(()), {
                let (published, key) = (published.clone(), key.to_string());
                let holdings = self.holdings.clone();
                move |bytes| async move {
                    // The fetch may have outlasted a denial: asked again around the write.
                    let denied = || holdings.as_ref().is_some_and(|h| h.denied(&entity));
                    anyhow::ensure!(!denied(), DENIED_MEANWHILE);
                    let outcome = publish_bundle(&published, &key, bytes).await?;
                    if denied() {
                        retire_file(&published, &key).await;
                        anyhow::bail!(DENIED_MEANWHILE);
                    }
                    Ok(outcome)
                }
            })
            .await;
        or_unreadable(served)
    }

    /// A rewritten key: this pod's copy fetched or read less than
    /// [`REWRITTEN_KEY_LIFETIME`] ago, else the answer of the key's turn
    /// ([`Cache::read_through`]), which the first request starts in a task of
    /// its own and every request meanwhile waits for: the turn outlives its
    /// requests, and its body, miss or failure answers them all, a body
    /// larger than this pod keeps included. A request that joins a running
    /// turn waits at most [`FLIGHT_WAIT`], and past [`FLIGHT_WAITERS`] of
    /// them one more is not admitted: both answer 503. The denylist is asked
    /// before the wait and again after it.
    async fn serve_rewritten<F, Fut>(
        self: &Arc<Self>,
        key: &str,
        kind: &Kind<'_>,
        fetch: F,
    ) -> anyhow::Result<Served>
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = anyhow::Result<Upstream>> + Send + 'static,
    {
        use std::sync::atomic::Ordering;
        if let Some(entity) = kind.entity()
            && self.denied(entity)
        {
            self.retire_denied(key).await;
            return Ok(Served::Miss);
        }
        if let Some(served) = self.kept(key, kind).await {
            return Ok(served);
        }
        let (mut landed, waiting) = {
            let mut keys = self.flights.keys.lock();
            match keys.get(key) {
                Some(flight) => {
                    if flight.waiting.fetch_add(1, Ordering::SeqCst) >= FLIGHT_WAITERS {
                        flight.waiting.fetch_sub(1, Ordering::SeqCst);
                        return Err(UpstreamBusy.into());
                    }
                    (flight.landed.clone(), Some(Waiter(flight.waiting.clone())))
                }
                None => {
                    let (sender, landed) = tokio::sync::watch::channel(None);
                    keys.insert(
                        key.to_string(),
                        Flight {
                            landed: landed.clone(),
                            waiting: Arc::default(),
                        },
                    );
                    let turn = Turn {
                        cache: self.clone(),
                        key: key.to_string(),
                        landed: sender,
                        outcome: None,
                    };
                    tokio::spawn(async move {
                        let read = turn.cache.read_through(&turn.key, fetch).await;
                        turn.land(Landed::of(read));
                    });
                    (landed, None)
                }
            }
        };
        let answer = async {
            match landed.wait_for(Option::is_some).await {
                Ok(outcome) => outcome.clone(),
                Err(_) => None,
            }
        };
        let outcome = match &waiting {
            // The request that started the turn waits it out, as a lone request does.
            None => answer.await,
            Some(_) => match tokio::time::timeout(self.flight_wait, answer).await {
                Ok(outcome) => outcome,
                Err(_) => return Err(UpstreamBusy.into()),
            },
        };
        drop(waiting);
        // The wait may have outlasted a denial.
        if let Some(entity) = kind.entity()
            && self.denied(entity)
        {
            self.retire_denied(key).await;
            return Ok(Served::Miss);
        }
        outcome
            .unwrap_or_else(|| Landed::Failed("the read ended without an answer".into()))
            .served()
    }

    /// The table and mount a manifest key's stored row lives in, with its
    /// entity; none for another key or without publications.
    fn stored<'a>(
        &'a self,
        kind: &Kind<'a>,
    ) -> Option<(&'a PublishedStore, &'a Arc<dyn Manifests>, &'a str)> {
        match (&self.published, &self.manifests, kind) {
            (Some(published), Some(manifests), Kind::Manifest(Some(entity))) => {
                Some((published, manifests, *entity))
            }
            _ => None,
        }
    }

    /// What this pod keeps for the rewritten `key`: its copy younger than
    /// [`REWRITTEN_KEY_LIFETIME`], or the miss noted when the sources
    /// answered gone. A noted miss still reads a manifest's row by its key:
    /// a row written since (by the conversion job or another replica) is
    /// served and clears the note; the sources are not asked.
    async fn kept(&self, key: &str, kind: &Kind<'_>) -> Option<Served> {
        if let Some(bytes) = self.rewritten.within(key, REWRITTEN_KEY_LIFETIME) {
            return Some(Served::Hit(bytes, Source::Store));
        }
        if !self.gone.noted(key, REWRITTEN_KEY_LIFETIME) {
            return None;
        }
        if let Some((_, manifests, _)) = self.stored(kind)
            && let Ok(Some(bytes)) = stored_manifest(manifests.as_ref(), key).await
        {
            self.gone.forget(key);
            self.rewritten.insert(key, bytes.clone());
            return Some(Served::Hit(bytes, Source::Published));
        }
        Some(Served::Miss)
    }

    /// One turn of a cold rewritten key: the sources first. Found is served
    /// (and a held manifest's completion runs on in the background, with its
    /// row's generation read before the fetch). When no source has the key
    /// (gone, none configured, a failure), a manifest's stored row is
    /// served; a source's gone retires nothing. With no row, a failure or no
    /// source serves this pod's copy whatever its age, and gone is a miss
    /// that this pod repeats for [`REWRITTEN_KEY_LIFETIME`] without asking
    /// the sources again, for a manifest key (`manifest/<contentId>_<platform>.json`,
    /// at most [`GONE_KEY_BYTES`]) only: no other key is remembered.
    async fn read_through<F, Fut>(self: &Arc<Self>, key: &str, fetch: F) -> anyhow::Result<Served>
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = anyhow::Result<Upstream>> + Send + 'static,
    {
        let kind = &Kind::of(key);
        // A turn that ended after its request looked may have answered.
        if let Some(served) = self.kept(key, kind).await {
            return Ok(served);
        }
        let stored = self.stored(kind);
        // Read before the fetch: a retirement after it refuses the refresh.
        let read = match stored {
            Some((_, manifests, entity))
                if self.store_on_request && self.holding(entity).await == Holding::Held =>
            {
                match tokio::time::timeout(STORE_READ_TIMEOUT, manifests.generation(key)).await {
                    Ok(Ok(generation)) => Some(generation),
                    Ok(Err(e)) => {
                        tracing::debug!(key, error = %format!("{e:#}"), "manifest table unread; the manifest is served, not stored");
                        None
                    }
                    Err(_) => {
                        tracing::debug!(
                            key,
                            "manifest table read timed out; the manifest is served, not stored"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        let gone = match fetch(key.to_string()).await {
            Ok(Upstream::Found(bytes)) => {
                let bytes = Bytes::from(bytes);
                self.rewritten.insert(key, bytes.clone());
                if let (Some((published, manifests, _)), Some(read)) = (stored, read)
                    && manifest_success(key, &bytes).is_ok()
                {
                    self.spawn_refresh(
                        published.clone(),
                        manifests.clone(),
                        key,
                        bytes.clone(),
                        read,
                        found_only(fetch),
                    );
                }
                return Ok(Served::Hit(bytes, Source::Upstream));
            }
            Ok(Upstream::Gone) => {
                // The sources' copy is gone; only a stored row still answers.
                self.rewritten.remove(key);
                Ok(true)
            }
            Ok(Upstream::Unconfigured) => Ok(false),
            // A miss for this request; the short memory is the fetch's own.
            Err(e) if e.is::<ResultsUnavailable>() => Ok(false),
            Err(e) => Err(e),
        };
        // Whether the table, when there is one, said that no stored row answers.
        let mut absent = true;
        if let Some((_, manifests, _)) = stored {
            match stored_manifest(manifests.as_ref(), key).await {
                Ok(Some(bytes)) => {
                    self.rewritten.insert(key, bytes.clone());
                    return Ok(Served::Hit(bytes, Source::Published));
                }
                Ok(None) => {}
                Err(Unread) => absent = false,
            }
        }
        if let Some(bytes) = self.rewritten.within(key, Duration::MAX) {
            return Ok(Served::Hit(bytes, Source::Store));
        }
        match gone {
            Err(e) => Err(e),
            Ok(gone) => {
                // An unread table may hold the manifest: that miss is not remembered.
                if gone
                    && absent
                    && matches!(kind, Kind::Manifest(Some(_)))
                    && key.len() <= GONE_KEY_BYTES
                {
                    self.gone
                        .claim(key, tokio::time::Instant::now(), Duration::ZERO);
                }
                Ok(Served::Miss)
            }
        }
    }

    /// Forgets the denied `key` on this pod and, unless request storing is
    /// off, retires its stored copy: a manifest's row becomes a tombstone (at
    /// most once per [`REWRITTEN_KEY_LIFETIME`] per key on this pod), a
    /// published file goes through the ledger (one attempt per key per
    /// [`REWRITTEN_KEY_LIFETIME`] on this pod, whatever it found). The claim is kept only when a
    /// row was retired: with no live row, or after a failure, the next
    /// request retires again. A failed retirement is logged; the request
    /// still answers 404.
    async fn retire_denied(&self, key: &str) {
        let key_owned = key.to_string();
        self.rewritten.remove(key);
        self.supply.discard(&key_owned, key);
        self.streamed.discard(&key_owned, key);
        if !self.store_on_request {
            return;
        }
        let Some(published) = &self.published else {
            return;
        };
        if !matches!(Kind::of(key), Kind::Manifest(Some(_))) {
            if self
                .retired_files
                .claim(key, tokio::time::Instant::now(), REWRITTEN_KEY_LIFETIME)
            {
                retire_file(published, key).await;
            }
            return;
        }
        let Some(manifests) = &self.manifests else {
            return;
        };
        if !self
            .retired
            .claim(key, tokio::time::Instant::now(), REWRITTEN_KEY_LIFETIME)
        {
            return;
        }
        match tokio::time::timeout(STORE_READ_TIMEOUT, manifests.retire(key)).await {
            Ok(Ok(Some(assets))) => {
                tracing::info!(key, "denied asset-bundle manifest retired");
                self.spawn_unlisted_retirement(published.clone(), manifests.clone(), assets);
            }
            // No live row: a write in flight may still land, so the next request asks again.
            Ok(Ok(None)) => self.retired.forget(key),
            Ok(Err(e)) => {
                self.retired.forget(key);
                tracing::warn!(key, error = %format!("{e:#}"), "retiring a denied asset-bundle manifest failed");
            }
            Err(_) => {
                self.retired.forget(key);
                tracing::warn!(key, "retiring a denied asset-bundle manifest timed out");
            }
        }
    }

    /// Retires, detached, the shared bundles of a denied manifest that no
    /// live manifest lists ([`retire_unlisted`]), and forgets this pod's
    /// copies of them. One that fails stays for the holding sweep, which
    /// reads the tombstone's list again.
    fn spawn_unlisted_retirement(
        &self,
        published: PublishedStore,
        manifests: Arc<dyn Manifests>,
        assets: Vec<String>,
    ) {
        if assets.is_empty() {
            return;
        }
        let (supply, streamed) = (self.supply.clone(), self.streamed.clone());
        tokio::spawn(async move {
            match lists_missing(&*manifests).await {
                Ok(false) => {}
                Ok(true) => return,
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "retiring a denied manifest's shared bundles failed; left to the holding sweep");
                    return;
                }
            }
            match retire_unlisted(&published, &*manifests, &assets, usize::MAX).await {
                Ok(retired) => {
                    for key in &retired {
                        supply.discard(key, key);
                        streamed.discard(key, key);
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "retiring a denied manifest's shared bundles failed; left to the holding sweep");
                }
            }
        });
    }

    /// One pass of [`HOLDING_SWEEP_JOB`]: retires the stored manifests (one
    /// statement) and the published `v<n>/<entityId>/…` and `LOD/…` files
    /// (the ledger's rows walked in key order, [`HOLDING_SWEEP_BATCH`] at a
    /// time, their distinct entities asked in one statement per batch) of
    /// entities the node definitely does not hold or its denylist names (the
    /// manifest statement reads the operator's `content.denylist` only; the
    /// file walk also asks the in-memory denylist, remote lists included). It
    /// retires nothing unless the content catalogue is ready, asked before
    /// the pass and again before each batch's removals, and at most
    /// [`HOLDING_SWEEP_CAP`] keys in all. While the worlds catalogue cannot
    /// decide ([`worlds_state`], asked before the pass and inside both
    /// statements), an entity in neither catalogue is unknown and only
    /// denylisted ones are retired: a node with no world scene never retires
    /// an entity for not being held. What stays for that reason is counted
    /// ([`Swept::left_manifests`], [`Swept::left_files`]). A read that fails ends the pass
    /// with nothing more retired: an unknown holding never retires. Shared
    /// `v<n>/assets/…` bundles name no entity: one is retired only from the
    /// list a denied entity's tombstone keeps, when no live manifest lists
    /// it ([`retire_unlisted`]), every pass while the tombstone is kept.
    pub async fn sweep_not_held(&self) -> anyhow::Result<Swept> {
        self.sweep(HOLDING_SWEEP_CAP, HOLDING_SWEEP_BATCH).await
    }

    /// [`Cache::sweep_not_held`] retiring at most `cap` keys, reading the
    /// ledger `batch_size` rows at a time.
    async fn sweep(&self, cap: usize, batch_size: usize) -> anyhow::Result<Swept> {
        let mut swept = Swept::default();
        if let Some(manifests) = &self.manifests {
            (swept.lists_filled, swept.lists_unreadable) = fill_lists(&**manifests).await?;
        }
        let (Some(published), Some(holdings)) = (&self.published, &self.holdings) else {
            return Ok(swept);
        };
        if !holdings.catalogue_ready().await? {
            swept.refused = true;
            return Ok(swept);
        }
        swept.worlds_unknown = holdings.worlds().await?.unknown();
        let mut left = cap;
        if let Some(manifests) = &self.manifests {
            let keys = holdings.retire_manifests_not_held(left).await?;
            for key in &keys {
                self.rewritten.remove(key);
                tracing::info!(key, "asset-bundle manifest of an entity not held retired");
            }
            swept.manifests = keys.len();
            left = left.saturating_sub(keys.len());
            if swept.worlds_unknown.is_some() {
                swept.left_manifests = holdings.manifests_undecided().await?;
            }
            swept.lists_missing = lists_missing(&**manifests).await?;
            let mut after: Option<String> = None;
            while left > 0 && !swept.lists_missing {
                let lists = manifests.denied_lists(after.as_deref(), batch_size).await?;
                for (_, assets) in &lists {
                    let retired = retire_unlisted(published, &**manifests, assets, left).await?;
                    for key in &retired {
                        self.supply.discard(key, key);
                        self.streamed.discard(key, key);
                    }
                    swept.assets += retired.len();
                    left -= retired.len();
                }
                if lists.len() < batch_size {
                    break;
                }
                after = lists.last().map(|(key, _)| key.clone());
            }
        }
        let mut after: Option<String> = None;
        'walk: while left > 0 {
            let batch = published
                .recorded_keys(after.as_deref(), batch_size)
                .await?;
            let named: Vec<(&str, &str)> = batch
                .iter()
                .filter_map(|key| match Kind::of(key) {
                    Kind::EntityFile(entity) | Kind::Lod(Some(entity)) => {
                        Some((key.as_str(), entity))
                    }
                    _ => None,
                })
                .collect();
            let mut entities: Vec<String> = named.iter().map(|(_, e)| e.to_string()).collect();
            entities.sort_unstable();
            entities.dedup();
            if !entities.is_empty() {
                if !holdings.catalogue_ready().await? {
                    swept.refused = true;
                    break;
                }
                let gone: std::collections::HashSet<String> =
                    holdings.not_held(&entities).await?.into_iter().collect();
                let undecided: std::collections::HashSet<String> = match swept.worlds_unknown {
                    Some(_) => holdings.undecided(&entities).await?.into_iter().collect(),
                    None => Default::default(),
                };
                for (key, entity) in named {
                    if !gone.contains(entity) && !holdings.denied(entity) {
                        if undecided.contains(entity) {
                            swept.left_files += 1;
                        }
                        continue;
                    }
                    if left == 0 {
                        break 'walk;
                    }
                    let key_owned = key.to_string();
                    self.supply.discard(&key_owned, key);
                    self.streamed.discard(&key_owned, key);
                    if retire_file(published, key).await {
                        swept.files += 1;
                        left -= 1;
                    }
                }
            }
            if batch.len() < batch_size {
                break;
            }
            after = batch.last().cloned();
        }
        swept.capped = left == 0;
        Ok(swept)
    }

    /// Runs [`refresh_manifest`] for `key` unless one already runs (it takes
    /// `bytes` when it ends). Past [`MANIFEST_REFRESHES`] keys at once the
    /// refresh is skipped, logged at most once per [`REFRESH_SKIP_LOG`].
    fn spawn_refresh<F, Fut>(
        &self,
        published: PublishedStore,
        manifests: Arc<dyn Manifests>,
        key: &str,
        bytes: Bytes,
        read: Option<i64>,
        fetch: F,
    ) where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = anyhow::Result<Option<Vec<u8>>>> + Send,
    {
        let permit = {
            let mut refreshing = self.refreshing.lock();
            if let Some(waiting) = refreshing.get_mut(key) {
                // The run in flight takes the newest body when it ends.
                *waiting = Some((bytes, read));
                return;
            }
            let Ok(permit) = self.refreshes.clone().try_acquire_owned() else {
                drop(refreshing);
                if self
                    .refresh_skipped
                    .claim("", tokio::time::Instant::now(), REFRESH_SKIP_LOG)
                {
                    tracing::warn!(
                        key,
                        limit = MANIFEST_REFRESHES,
                        "manifest refreshes busy; served without publishing"
                    );
                }
                return;
            };
            refreshing.insert(key.to_string(), None);
            permit
        };
        let (refreshing, holdings) = (self.refreshing.clone(), self.holdings.clone());
        let key = key.to_string();
        tokio::spawn(async move {
            let _permit = permit;
            let (mut bytes, mut read) = (bytes, read);
            let denied = |entity: &str| holdings.as_ref().is_some_and(|h| h.denied(entity));
            // Asked anew, not from the request's kept answer, right before the write.
            let held = || async {
                let (Some(holdings), Some(entity)) = (&holdings, manifest_entity(&key)) else {
                    return Ok(false);
                };
                tokio::time::timeout(STORE_READ_TIMEOUT, holdings.held(entity))
                    .await
                    .map_err(|_| anyhow::anyhow!("the holding read timed out"))?
            };
            loop {
                let refreshed = refresh_manifest(
                    &published,
                    &*manifests,
                    &key,
                    &bytes,
                    read,
                    &fetch,
                    denied,
                    held,
                );
                match refreshed.await {
                    Ok(Ok(())) => {}
                    Ok(Err(reason)) => {
                        tracing::debug!(key, reason, "manifest served, not published")
                    }
                    Err(e) => {
                        tracing::warn!(key, error = %format!("{e:#}"), "manifest completion failed")
                    }
                }
                let mut runs = refreshing.lock();
                match runs.get_mut(&key).and_then(Option::take) {
                    Some(newer) => (bytes, read) = newer,
                    None => {
                        runs.remove(&key);
                        break;
                    }
                }
            }
        });
    }
}

/// The manifest table could not be read within [`STORE_READ_TIMEOUT`].
struct Unread;

/// The stored manifest at `key` when its row reads within
/// [`STORE_READ_TIMEOUT`] and still verifies; none for no live row and for
/// one that fails its check.
async fn stored_manifest(manifests: &dyn Manifests, key: &str) -> Result<Option<Bytes>, Unread> {
    match tokio::time::timeout(STORE_READ_TIMEOUT, manifests.body(key)).await {
        Ok(Ok(Some(body))) => match manifest_success(key, &body) {
            Ok(_) => Ok(Some(Bytes::from(body))),
            Err(reason) => {
                tracing::error!(key, reason, "a stored manifest fails its check; not served");
                Ok(None)
            }
        },
        Ok(Ok(None)) => Ok(None),
        Ok(Err(e)) => {
            tracing::debug!(key, error = %format!("{e:#}"), "manifest table unread; no stored copy served");
            Err(Unread)
        }
        Err(_) => {
            tracing::debug!(key, "manifest table read timed out; no stored copy served");
            Err(Unread)
        }
    }
}

/// Retires the published file at `key` through the ledger when its file is
/// here or its row records bytes (a file this pod's view of the mount misses
/// can still be there for others); answers whether it did.
async fn retire_file(published: &PublishedStore, key: &str) -> bool {
    if !published.present(key).await && !recorded_row(published, key).await {
        return false;
    }
    match published.retire(key).await {
        Ok(_) => {
            tracing::info!(key, "asset-bundle publication retired");
            true
        }
        Err(e) => {
            tracing::warn!(key, error = %format!("{e:#}"), "retiring an asset-bundle publication failed");
            false
        }
    }
}

/// Fills the list of shared bundles of every live manifest row that has none
/// (a row written by hand) from its body, by the rule its write
/// applies ([`manifest_success`], [`ManifestFiles::assets`]): in batches of
/// [`LIST_FILL_ROWS`] rows and [`LIST_FILL_BYTES`], each row only while it is
/// still at the generation read. Answers the rows filled and those whose body
/// does not parse, which are left without a list and logged.
async fn fill_lists(manifests: &dyn Manifests) -> anyhow::Result<(usize, usize)> {
    let (mut filled, mut unreadable) = (0, 0);
    let mut after: Option<String> = None;
    loop {
        let rows = manifests
            .without_list(after.as_deref(), LIST_FILL_ROWS, LIST_FILL_BYTES)
            .await?;
        let Some((last, _, _)) = rows.last() else {
            break;
        };
        after = Some(last.clone());
        for (key, generation, body) in &rows {
            match manifest_success(key, body) {
                Ok(manifest) => {
                    if manifests
                        .fill_list(key, *generation, &manifest.assets())
                        .await?
                    {
                        filled += 1;
                    }
                }
                Err(reason) => {
                    tracing::error!(
                        key,
                        reason,
                        "a stored manifest without a list of shared bundles does not parse; no denied manifest's bundle is retired while it stands"
                    );
                    unreadable += 1;
                }
            }
        }
    }
    if filled > 0 {
        tracing::info!(
            rows = filled,
            "filled the shared bundle lists of stored manifests"
        );
    }
    Ok((filled, unreadable))
}

/// Whether a live manifest row has no list of shared bundles, logged when so:
/// such a row reads as listing every bundle, so no denied manifest's bundle
/// is retired until the holding sweep fills it.
async fn lists_missing(manifests: &dyn Manifests) -> anyhow::Result<bool> {
    let missing = manifests.lists_missing().await?;
    if missing {
        tracing::warn!(
            "a stored manifest has no list of shared bundles; denied manifests' bundles are kept until the holding sweep fills it"
        );
    }
    Ok(missing)
}

/// Retires each of `assets`, a denied manifest's shared bundles, that no live
/// manifest lists: asked for all of them in one statement per
/// [`HOLDING_SWEEP_BATCH`], then again for each under its ledger hold, where
/// a manifest write that relied on it is ordered before or after
/// ([`PublishedStore::retire_unless`]). Answers the keys removed, at most
/// `limit`; only `v<n>/assets/…` keys are touched.
async fn retire_unlisted(
    published: &PublishedStore,
    manifests: &dyn Manifests,
    assets: &[String],
    limit: usize,
) -> anyhow::Result<Vec<String>> {
    let mut retired = Vec::new();
    for batch in assets.chunks(HOLDING_SWEEP_BATCH) {
        for asset in manifests.unlisted(batch).await? {
            if retired.len() >= limit {
                return Ok(retired);
            }
            if !matches!(Kind::of(&asset), Kind::SceneBundle)
                || (!published.present(&asset).await && !recorded_row(published, &asset).await)
            {
                continue;
            }
            match published
                .retire_unless(&asset, manifests.listed_check(&asset))
                .await
            {
                Ok(true) => {
                    tracing::info!(key = asset, "shared bundle of a denied manifest retired");
                    retired.push(asset);
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(key = asset, error = %format!("{e:#}"), "retiring a shared bundle of a denied manifest failed");
                }
            }
        }
    }
    Ok(retired)
}

/// Whether the ledger records bytes for `key`, a kind of key that can be
/// published; an unreadable ledger is no.
async fn recorded_row(published: &PublishedStore, key: &str) -> bool {
    let kind = Kind::of(key);
    if kind.entity().is_none() && !matches!(kind, Kind::SceneBundle) {
        return false;
    }
    match published.recorded(key).await {
        Ok(record) => record.is_some(),
        Err(e) => {
            tracing::debug!(key, error = %format!("{e:#}"), "publication ledger unread; nothing retired");
            false
        }
    }
}

/// A read of one found body; `None` when there is none.
type FoundRead =
    std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Option<Vec<u8>>>> + Send>>;

/// `fetch` reading only found bodies: gone and no upstream are both `None`.
fn found_only<F, Fut>(fetch: F) -> impl Fn(String) -> FoundRead + Send + Sync + 'static
where
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = anyhow::Result<Upstream>> + Send + 'static,
{
    move |key| {
        let read = fetch(key);
        Box::pin(async move { Ok(read.await?.found()) })
    }
}

/// A fetched body, unless the ledger records other bytes for `key`: then its
/// published file, since an immutable key's recorded bytes win over a
/// conflicting upstream, and an error ([`crate::publication::Unreadable`])
/// when that file could not be read; the fetched body only when the file is
/// not there. A ledger that cannot be read leaves the fetched body.
async fn checked(
    published: &PublishedStore,
    key: &str,
    fetched: impl std::future::Future<Output = anyhow::Result<Upstream>>,
) -> anyhow::Result<Option<Vec<u8>>> {
    let Some(bytes) = fetched.await?.found() else {
        return Ok(None);
    };
    let record = match published.recorded(key).await {
        Ok(Some(record)) => record,
        Ok(None) => return Ok(Some(bytes)),
        Err(e) => {
            tracing::debug!(key, error = %format!("{e:#}"), "publication ledger unread; serving the fetched body");
            return Ok(Some(bytes));
        }
    };
    let (bytes, fetched_record) = tokio::task::spawn_blocking(move || {
        let record = Record::of(&bytes);
        (bytes, record)
    })
    .await
    .context("hashing a fetched body")?;
    if fetched_record != record
        && let Some(file) = published
            .read(key)
            .await
            .context("the upstream body differs from the published one")?
    {
        tracing::error!(
            key,
            "the upstream body differs from the published one; serving the published copy"
        );
        return Ok(Some(file));
    }
    Ok(Some(bytes))
}

/// Why a write that found its entity denied stored nothing.
const DENIED_MEANWHILE: &str = "the entity was denied before its publication";

/// Publishes a fetched bundle immutably. A different body already
/// published under its name is kept and reported: content-addressed names
/// never change bytes, so it is a producer or storage fault, not a refresh.
async fn publish_bundle(
    published: &PublishedStore,
    key: &str,
    bytes: Bytes,
) -> anyhow::Result<Outcome> {
    let outcome = published.publish(key, bytes).await?;
    if let Outcome::Conflict(_) = outcome {
        tracing::error!(key, "asset bundle conflicts with its publication");
    }
    Ok(outcome)
}

/// What a successful manifest names.
#[derive(Debug, PartialEq, Eq)]
pub struct ManifestFiles {
    pub entity: String,
    pub version: String,
    pub files: Vec<String>,
}

impl ManifestFiles {
    /// The shared bundle key (`<version>/assets/<file>`) of every listed file: what its row lists.
    pub fn assets(&self) -> Vec<String> {
        self.files
            .iter()
            .map(|file| format!("{}/assets/{file}", self.version))
            .collect()
    }
}

/// The producer's platform suffixes, `<cid>_<platform>`.
const PLATFORMS: [&str; 6] = ["mac", "windows", "webgl", "linux", "android", "ios"];

/// An entity or scene id: a CIDv0 or a lowercase base32 CIDv1.
fn content_id(id: &str) -> bool {
    crate::auth::is_canonical_cid(id)
}

/// The entity of a manifest key, `manifest/<entityId>_<platform>.json` with
/// a content id and one of [`PLATFORMS`]; anything else is no manifest.
fn manifest_entity(key: &str) -> Option<&str> {
    let (entity, platform) = key
        .strip_prefix("manifest/")?
        .strip_suffix(".json")?
        .rsplit_once('_')?;
    (PLATFORMS.contains(&platform) && content_id(entity)).then_some(entity)
}

/// The manifest at `key` (`manifest/<entityId>_<platform>.json`) when it
/// reports explicit success (an `exitCode` in [`SUCCESS_EXIT_CODES`]) and
/// names a version lane and a non-empty list of plain file names; the
/// reason when not.
pub fn manifest_success(key: &str, bytes: &[u8]) -> Result<ManifestFiles, &'static str> {
    let entity = manifest_entity(key).ok_or("not a manifest key")?;
    let json: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "manifest is not JSON")?;
    let code = json
        .get("exitCode")
        .and_then(|code| code.as_i64())
        .ok_or("no exit code")?;
    if !SUCCESS_EXIT_CODES.contains(&code) {
        return Err("a failure manifest");
    }
    let version = json
        .get("version")
        .and_then(|v| v.as_str())
        .filter(|v| {
            v.strip_prefix('v')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .ok_or("no version lane")?;
    let files = json
        .get("files")
        .and_then(|f| f.as_array())
        .filter(|f| !f.is_empty())
        .ok_or("no file list")?
        .iter()
        .map(|file| {
            file.as_str()
                .filter(|f| !f.is_empty() && !f.contains(['/', '\\']) && !f.starts_with('.'))
                .map(String::from)
                .ok_or("a listed file is no plain name")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ManifestFiles {
        entity: entity.to_string(),
        version: version.to_string(),
        files,
    })
}

/// Completes a fetched manifest: every listed file not yet published is
/// fetched (its lane's `assets/` key, else the entity's) and published, then
/// the manifest is stored in `manifests` with `read`, its row's generation
/// read before the manifest was fetched. `Ok(Err(reason))` when the manifest
/// is no success or too large to store, a file cannot be had, `denied` names
/// its entity (asked before each file's fetch, around each file's
/// publication and right before the manifest's write), `held` answers that
/// the node no longer holds it (asked right before the write; a holding that
/// cannot be read is the error), the row was retired or rewritten since
/// `read`, or a shared `assets/` bundle the publication found or placed was
/// retired before the write ([`Put::Unpublished`]; the next refresh places
/// it again), and no manifest is stored. The row records the `assets/` key of
/// every listed file. A file of the entity's own lane published as the
/// denial arrived is retired again, and a shared `assets/` bundle too unless
/// a live manifest lists it. The caller decides that the manifest's entity is held when
/// the work starts: the route for a held entity's manifest, the conversion
/// job for its own results.
///
/// A refresh that stores no manifest and finds its entity denied when it
/// ends retires again each shared bundle it published that no live manifest
/// lists, since no row will ever list it for a denial to find; for any other
/// reason they stay, shared and cacheable, and the next refresh that stores
/// the manifest lists them. A row written as the denial arrived is retired
/// at once, its list kept on the tombstone.
#[expect(
    clippy::too_many_arguments,
    reason = "one publication path shared by the route and the conversion job"
)]
pub async fn refresh_manifest<F, Fut, H, HFut>(
    published: &PublishedStore,
    manifests: &dyn Manifests,
    key: &str,
    bytes: &[u8],
    read: Option<i64>,
    fetch: F,
    denied: impl Fn(&str) -> bool,
    held: H,
) -> anyhow::Result<Result<(), &'static str>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Option<Vec<u8>>>>,
    H: Fn() -> HFut,
    HFut: std::future::Future<Output = anyhow::Result<bool>>,
{
    let mut placed = Vec::new();
    let refreshed = complete_manifest(
        published,
        manifests,
        key,
        bytes,
        read,
        fetch,
        &denied,
        held,
        &mut placed,
    )
    .await;
    if !matches!(refreshed, Ok(Ok(())))
        && !placed.is_empty()
        && manifest_entity(key).is_some_and(&denied)
    {
        for rel in &placed {
            if let Err(e) = published
                .retire_unless(rel, manifests.listed_check(rel))
                .await
            {
                tracing::warn!(key = rel, error = %format!("{e:#}"), "retiring a shared bundle a denied refresh published failed");
            }
        }
    }
    refreshed
}

/// [`refresh_manifest`]'s work, noting in `placed` each shared bundle it
/// published.
#[expect(
    clippy::too_many_arguments,
    reason = "refresh_manifest's arguments and what it placed"
)]
async fn complete_manifest<F, Fut, H, HFut>(
    published: &PublishedStore,
    manifests: &dyn Manifests,
    key: &str,
    bytes: &[u8],
    read: Option<i64>,
    fetch: F,
    denied: &impl Fn(&str) -> bool,
    held: H,
    placed: &mut Vec<String>,
) -> anyhow::Result<Result<(), &'static str>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Option<Vec<u8>>>>,
    H: Fn() -> HFut,
    HFut: std::future::Future<Output = anyhow::Result<bool>>,
{
    const TOO_LARGE: &str = "the manifest is larger than a stored one may be";
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Ok(Err(TOO_LARGE));
    }
    let manifest = match manifest_success(key, bytes) {
        Ok(manifest) => manifest,
        Err(reason) => return Ok(Err(reason)),
    };
    let listed = manifest.assets();
    // The shared bundles this publication found or placed: still published at the write.
    let mut relied = Vec::new();
    for file in &manifest.files {
        // The shared lane first, then the entity's own.
        let candidates = [
            (true, format!("{}/assets/{file}", manifest.version)),
            (
                false,
                format!("{}/{}/{file}", manifest.version, manifest.entity),
            ),
        ];
        // By open, not by path: a lookup may still report a file another pod retired.
        if published.opens(&candidates[0].1).await {
            relied.push(candidates[0].1.clone());
            continue;
        }
        if published.opens(&candidates[1].1).await {
            continue;
        }
        let mut found = false;
        for (shared, rel) in &candidates {
            if denied(&manifest.entity) {
                return Ok(Err(DENIED_MEANWHILE));
            }
            if let Some(body) = fetch(rel.clone()).await? {
                if denied(&manifest.entity) {
                    return Ok(Err(DENIED_MEANWHILE));
                }
                publish_bundle(published, rel, body.into()).await?;
                if *shared {
                    placed.push(rel.clone());
                }
                if denied(&manifest.entity) {
                    // The entity's own file goes again; a shared bundle unless a live manifest lists it.
                    if *shared {
                        if let Err(e) = published
                            .retire_unless(rel, manifests.listed_check(rel))
                            .await
                        {
                            tracing::warn!(key = rel, error = %format!("{e:#}"), "retiring a shared bundle published as its entity was denied failed");
                        }
                    } else {
                        retire_file(published, rel).await;
                    }
                    return Ok(Err(DENIED_MEANWHILE));
                }
                found = published.opens(rel).await;
                if found && *shared {
                    relied.push(rel.clone());
                }
                break;
            }
        }
        if !found {
            return Ok(Err("a listed file is not available"));
        }
    }
    if !held()
        .await
        .context("reading the holding before the manifest's write")?
    {
        return Ok(Err("the entity is no longer held"));
    }
    if denied(&manifest.entity) {
        return Ok(Err(DENIED_MEANWHILE));
    }
    let assets = Assets {
        listed: &listed,
        relied: &relied,
    };
    let mut put = manifests
        .put(key, &manifest.entity, bytes, read, assets)
        .await?;
    // A bundle on the mount with no row (a placement whose commit failed) gets its row, once.
    if matches!(put, Put::Unpublished) && adopt_unrecorded(published, &relied).await? {
        if denied(&manifest.entity) {
            return Ok(Err(DENIED_MEANWHILE));
        }
        put = manifests
            .put(key, &manifest.entity, bytes, read, assets)
            .await?;
    }
    // A denial that landed during the write: its row goes at once, its list kept.
    if matches!(put, Put::Written) && denied(&manifest.entity) {
        manifests.retire(key).await?;
        return Ok(Err(DENIED_MEANWHILE));
    }
    Ok(match put {
        Put::Denied => Err(DENIED_MEANWHILE),
        Put::Written | Put::Kept => Ok(()),
        Put::Overtaken => Err("the manifest was retired or rewritten since it was fetched"),
        Put::Unfit => Err(TOO_LARGE),
        Put::Unpublished => Err("a shared bundle it lists was retired since its publication"),
    })
}

/// Publishes again each of `rels` the mount holds but the ledger records
/// not, which adopts its bytes; whether any was.
async fn adopt_unrecorded(published: &PublishedStore, rels: &[String]) -> anyhow::Result<bool> {
    let mut adopted = false;
    for rel in rels {
        if published.recorded(rel).await?.is_some() {
            continue;
        }
        if let Some(body) = published.read(rel).await? {
            publish_bundle(published, rel, body.into()).await?;
            adopted = true;
        }
    }
    Ok(adopted)
}

/// Registers the store's jobs: on each pod, `ab-cdn-staging-sweep` removes
/// stale staged files and the manifest tombstones older than
/// [`TOMBSTONE_RETENTION`] every hour; under its lease,
/// [`HOLDING_SWEEP_JOB`] runs [`Cache::sweep_not_held`] every
/// [`HOLDING_SWEEP_INTERVAL`]. Nothing without publications.
pub fn spawn_jobs(state: &Shared, jobs: &crate::jobs::Jobs) {
    use crate::jobs::PeriodicCfg;
    let Some(published) = state.ab_cdn.published.clone() else {
        return;
    };
    let manifests = state.ab_cdn.manifests.clone();
    jobs.spawn_periodic(
        "ab-cdn-staging-sweep",
        PeriodicCfg::every(crate::publication::STAGING_SWEEP_INTERVAL).after_first_interval(),
        move |ctx| {
            let (published, manifests) = (published.clone(), manifests.clone());
            async move {
                // Each sweep runs whatever the other did; the first error is the job's.
                let removed = tokio::task::spawn_blocking(move || published.sweep_staging())
                    .await
                    .context("publication staging sweep")
                    .and_then(|swept| swept);
                let swept = match &manifests {
                    Some(manifests) => manifests.sweep_tombstones(TOMBSTONE_RETENTION).await,
                    None => Ok(0),
                };
                let (removed, swept) = (removed?, swept?);
                ctx.progress(format!(
                    "removed {removed} stale staged files and {swept} old manifest tombstones"
                ));
                Ok(())
            }
        },
    );
    let state = state.clone();
    jobs.spawn_periodic_leased(
        HOLDING_SWEEP_JOB,
        PeriodicCfg::every(HOLDING_SWEEP_INTERVAL)
            .with_jitter(Duration::from_secs(300))
            .after_first_interval(),
        move |ctx| {
            let state = state.clone();
            async move {
                let swept = state.ab_cdn.sweep_not_held().await?;
                if swept.refused {
                    tracing::warn!(
                        "asset-bundle holding sweep refused: the content catalogue is empty or its sync is not complete"
                    );
                }
                if let Some(reason) = swept.worlds_unknown {
                    tracing::warn!(
                        reason,
                        manifests = swept.left_manifests,
                        files = swept.left_files,
                        "asset-bundle holding sweep retired only denylisted entities: the worlds catalogue cannot decide"
                    );
                }
                if swept.capped {
                    tracing::warn!(
                        cap = HOLDING_SWEEP_CAP,
                        "asset-bundle holding sweep stopped at its cap; the next pass goes on"
                    );
                }
                if swept.lists_missing {
                    tracing::warn!(
                        unreadable = swept.lists_unreadable,
                        "asset-bundle holding sweep retired no denied manifest's shared bundle: a stored manifest has no list"
                    );
                }
                let left = swept.worlds_unknown.map_or_else(String::new, |reason| {
                    format!(
                        "; left {} manifests and {} files, worlds catalogue undecided ({reason})",
                        swept.left_manifests, swept.left_files
                    )
                });
                ctx.progress(format!(
                    "retired {} manifests and {} files of entities not held{}{}{left}; filled {} manifest lists{}",
                    swept.manifests,
                    swept.files,
                    if swept.refused { "; refused, catalogue not ready" } else { "" },
                    if swept.capped { "; capped" } else { "" },
                    swept.lists_filled,
                    if swept.lists_missing { "; shared bundle retirement held back by a manifest without a list" } else { "" },
                ));
                Ok(())
            }
        },
    );
}

pub fn routes() -> Router<Shared> {
    Router::new().route("/{*path}", get(object))
}

/// The cache key of a request path: the request path itself (the upstream
/// CDN's layout, `assets/` included), admitted only for the three families
/// the CDN serves, each a plain relative path with an object name after the
/// family segment.
pub fn object_key(path: &str) -> Option<String> {
    let path = path.trim_start_matches('/');
    let mut segments = path.split('/');
    let first = segments.next()?;
    let rest: Vec<&str> = segments.collect();
    let versioned = first
        .strip_prefix('v')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if !(versioned || first == "LOD" || first == "manifest") {
        return None;
    }
    let object = match rest.split_first() {
        Some((&"assets", tail)) if versioned => tail,
        Some(_) => &rest[..],
        None => return None,
    };
    if object.is_empty() {
        return None;
    }
    // The key is appended to the upstream URL: no escapes, query, fragment or
    // control characters (a URL parser drops tabs and newlines).
    if path.contains(['%', '?', '#', '\\']) || path.chars().any(char::is_control) {
        return None;
    }
    valid_rel(path).then(|| path.to_string())
}

/// The type from the name; a bundle (`{cid}_{platform}`, no extension:
/// the LOD, versioned and `assets/` objects) is `application/wasm`, as the
/// upstream CDN answers for every platform suffix.
fn content_type_for(key: &str) -> &'static str {
    let name = key.rsplit('/').next().unwrap_or(key);
    if !name.contains('.')
        && name
            .rsplit_once('_')
            .is_some_and(|(_, platform)| PLATFORMS.contains(&platform))
    {
        return "application/wasm";
    }
    match name.rsplit('.').next() {
        Some("json") => "application/json",
        Some("js") => "application/javascript",
        Some("wasm") => "application/wasm",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// The producer's cache policy of a key (see the module docs).
fn cache_control_for(key: &str) -> &'static str {
    if Kind::of(key).rewritten() {
        REWRITTEN_CACHE_CONTROL
    } else {
        IMMUTABLE
    }
}

/// The upstream's answer for `key`, else, when it answers gone or none is
/// configured, the node's own conversion results' (`ABGEN_RESULT_CDN`, when
/// set): an entity converted only here is on no upstream. Gone from both is
/// gone; the results' gone with no upstream is no answer. An upstream
/// failure is returned without asking the results. Gone upstream with the
/// results failing is [`ResultsUnavailable`], a miss not remembered as one;
/// with no upstream, the results' failure is the answer.
async fn first_source<R, Fut>(
    upstream: impl std::future::Future<Output = anyhow::Result<Upstream>>,
    results: Option<R>,
) -> anyhow::Result<Upstream>
where
    R: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Upstream>>,
{
    let first = upstream.await?;
    let Some(results) = results.filter(|_| !matches!(first, Upstream::Found(_))) else {
        return Ok(first);
    };
    Ok(match results().await {
        Ok(Upstream::Gone) if first == Upstream::Unconfigured => Upstream::Unconfigured,
        Ok(Upstream::Unconfigured) => first,
        Ok(answer) => answer,
        Err(e) if first == Upstream::Gone => return Err(e.context(ResultsUnavailable)),
        Err(e) => return Err(e),
    })
}

async fn fetch_upstream(state: &Shared, key: &str) -> anyhow::Result<Upstream> {
    let results = &state.settings.ab_cdn_results;
    let cache = &state.ab_cdn;
    if !results.is_empty() && cache.results_down.noted(key, RESULTS_DOWN_MISS) {
        return Err(ResultsUnavailable.into());
    }
    let answer = first_source(
        fetch_from(state, &state.settings.sources.ab_cdn, key, Lane::Upstream),
        (!results.is_empty()).then_some(|| fetch_from(state, results, key, Lane::Results)),
    )
    .await;
    if let Err(e) = &answer
        && e.is::<ResultsUnavailable>()
    {
        if key.len() <= GONE_KEY_BYTES {
            cache
                .results_down
                .claim(key, tokio::time::Instant::now(), Duration::ZERO);
        }
        if cache
            .results_down_logged
            .claim("", tokio::time::Instant::now(), RESULTS_DOWN_LOG)
        {
            tracing::warn!(key, error = %format!("{e:#}"), "the conversion results could not be asked; a key gone upstream answers 404 (logged at most once a minute)");
        }
    }
    answer
}

/// Which CDN a read asks, and so which slots it takes.
#[derive(Clone, Copy)]
enum Lane {
    /// `ABGEN_UPSTREAM_AB_CDN`: [`UPSTREAM_IN_FLIGHT`] slots.
    Upstream,
    /// `ABGEN_RESULT_CDN`: [`RESULT_IN_FLIGHT`] slots of its own, and its
    /// answer's headers awaited [`super::Settings::ab_cdn_results_wait`].
    Results,
}

/// One read of `key` from the CDN at `base`; an empty base is none. A slot
/// of its lane is waited for [`UPSTREAM_SLOT_WAIT`] at most.
async fn fetch_from(state: &Shared, base: &str, key: &str, lane: Lane) -> anyhow::Result<Upstream> {
    if base.is_empty() {
        return Ok(Upstream::Unconfigured);
    }
    let url = format!("{base}/{key}");
    let target = state.settings.guarded_url(&url)?;
    let shown = super::mirror::shown(&url);
    let slots = match lane {
        Lane::Upstream => &state.ab_cdn.upstream_reads,
        Lane::Results => &state.ab_cdn.result_reads,
    };
    let Ok(slot) = tokio::time::timeout(UPSTREAM_SLOT_WAIT, slots.acquire()).await else {
        return Err(UpstreamBusy.into());
    };
    let _slot = slot.context("ab-cdn upstream limit closed")?;
    let sent = accept_identity(state.http.get(target))
        .timeout(UPSTREAM_TIMEOUT)
        .send();
    let resp = match lane {
        Lane::Upstream => sent.await,
        Lane::Results => tokio::time::timeout(state.settings.ab_cdn_results_wait, sent)
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "{shown}: no answer within {:?}",
                    state.settings.ab_cdn_results_wait
                )
            })?,
    }
    .with_context(|| format!("{shown}: request failed"))?;
    read_answer(resp, &shown).await
}

async fn object(State(state): State<Shared>, Path(path): Path<String>) -> Response {
    let Some(key) = object_key(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !state.settings.ab_cdn_enabled {
        return (
            StatusCode::NOT_FOUND,
            "asset-bundle CDN disabled on this node",
        )
            .into_response();
    }
    let served = {
        let st = state.clone();
        state
            .ab_cdn
            .serve(&key, move |k| {
                let st = st.clone();
                async move { fetch_upstream(&st, &k).await }
            })
            .await
    };
    answer(&key, served)
}

/// The response for `key`'s `served`: a body with its caching, 404 for a
/// miss, 503 while a source is busy or a published file could not be read,
/// 502 for a failed source.
fn answer(key: &str, served: anyhow::Result<Served>) -> Response {
    let cache_control = cache_control_for(key);
    match served {
        Ok(Served::Hit(bytes, source)) => {
            let mut resp = (
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_static(content_type_for(key)),
                    ),
                    (
                        header::CACHE_CONTROL,
                        HeaderValue::from_static(cache_control),
                    ),
                ],
                bytes,
            )
                .into_response();
            let source = match source {
                Source::Store => "store",
                Source::Upstream => "upstream",
                Source::Published => "published",
            };
            resp.headers_mut()
                .insert("x-ab-cdn-source", HeaderValue::from_static(source));
            resp
        }
        Ok(Served::Miss) => StatusCode::NOT_FOUND.into_response(),
        Err(err) if err.is::<ResultsUnavailable>() => StatusCode::NOT_FOUND.into_response(),
        Err(err) if err.is::<UpstreamBusy>() => super::map::busy("asset-bundle CDN busy"),
        Err(err) if err.is::<crate::publication::Unreadable>() => {
            tracing::warn!(error = %format!("{err:#}"), key, "ab-cdn published file unreadable");
            super::map::busy("asset-bundle publication unreadable")
        }
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), key, "ab-cdn read-through failed");
            (StatusCode::BAD_GATEWAY, "asset-bundle CDN upstream failed").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::publication::manifests::MemoryManifests;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn object_keys_are_the_upstream_paths_of_the_three_families_and_refuse_the_rest() {
        assert_eq!(
            object_key("LOD/0/bafkreib_0_mac").as_deref(),
            Some("LOD/0/bafkreib_0_mac")
        );
        assert_eq!(
            object_key("/manifest/bafk_mac.json").as_deref(),
            Some("manifest/bafk_mac.json")
        );
        assert_eq!(
            object_key("v16/bafybe_mac").as_deref(),
            Some("v16/bafybe_mac")
        );
        assert_eq!(
            object_key("v49/bafk/bin/index.js").as_deref(),
            Some("v49/bafk/bin/index.js")
        );
        assert_eq!(
            object_key("v49/assets/bafk_31d_mac").as_deref(),
            Some("v49/assets/bafk_31d_mac"),
            "the CDN keeps the assets/ segment"
        );
        assert_eq!(
            object_key("v49/assets/dir/x").as_deref(),
            Some("v49/assets/dir/x")
        );
        for bad in [
            "",
            "v49",
            "v/x",
            "vx/y",
            "assets/x",
            "content/x",
            "v49/../x",
            "LOD//x",
            "v49/assets",
            "v49/assets/",
            "LOD",
            "manifest",
            "v49/%2e%2e/x",
            "v49/bafk/%2e%2e/%2e%2e/secret",
            "v49/bafk/x?y=1",
            "v49/bafk/x#frag",
            "v49/bafk\\..\\x",
            "v49/bafk/.\t./.\t./x",
            "v49/bafk/.\n./x",
            "v49/bafk/x\r",
        ] {
            assert_eq!(object_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn keys_name_the_entity_whose_holding_decides_them() {
        for (key, kind) in [
            (
                "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json",
                Kind::Manifest(Some(
                    "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                )),
            ),
            ("manifest/odd.json", Kind::Manifest(None)),
            (
                "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_random.json",
                Kind::Manifest(None),
            ),
            (
                "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_a/b/mac.json",
                Kind::Manifest(None),
            ),
            ("manifest/bafkentity_mac.json", Kind::Manifest(None)),
            (
                "manifest/BAFKENTITYQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ_mac.json",
                Kind::Manifest(None),
            ),
            (
                "manifest/QmcoQSrVoi8CKSwiRyJ3MPYyN1AUiLjHiAtYCUGoBr8JM4_webgl.json",
                Kind::Manifest(Some("QmcoQSrVoi8CKSwiRyJ3MPYyN1AUiLjHiAtYCUGoBr8JM4")),
            ),
            ("LOD/1/bafkscene_1_mac", Kind::Lod(None)),
            ("v49/bafkwear/bafkwear_mac", Kind::Other),
            (
                "LOD/1/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1_mac",
                Kind::Lod(Some(
                    "bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                )),
            ),
            (
                "LOD/1/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_0123456789abcdef0123456789abcdef_1_windows",
                Kind::Lod(Some(
                    "bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                )),
            ),
            (
                "LOD/lods-unity/manifests/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_InitialSceneState.json",
                Kind::Lod(Some(
                    "bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                )),
            ),
            (
                "LOD/lods-bevy/lods/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1.glb",
                Kind::Lod(Some(
                    "bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                )),
            ),
            ("LOD/0/no-underscore", Kind::Lod(None)),
            ("LOD/lod-reuse/by-inputs/0abc.json", Kind::LodReuse),
            ("v49/assets/bafkbundle_mac", Kind::SceneBundle),
            (
                "v49/bafkwearqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bafkwearqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac",
                Kind::EntityFile("bafkwearqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"),
            ),
            (
                "v49/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bin/index.js",
                Kind::EntityFile("bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"),
            ),
            ("v16/bafybe_mac", Kind::Other),
        ] {
            assert_eq!(Kind::of(key), kind, "{key}");
        }
        assert!(Kind::of("LOD/lod-reuse/by-state/x.json").rewritten());
        assert!(Kind::of("manifest/odd.json").rewritten());
        assert!(
            !Kind::of("LOD/1/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1_mac")
                .rewritten()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_miss_with_every_upstream_slot_taken_answers_503_without_a_request() {
        let state = crate::api::tests_support::state_without_db().await;
        let _taken = state
            .ab_cdn
            .upstream_reads
            .acquire_many(u32::try_from(UPSTREAM_IN_FLIGHT).unwrap())
            .await
            .unwrap();
        let started = tokio::time::Instant::now();
        let resp = object(
            State(state.clone()),
            Path("v1/a-bundle-this-node-does-not-hold_mac".to_string()),
        )
        .await;
        assert_eq!(started.elapsed(), UPSTREAM_SLOT_WAIT);
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(resp.headers()[header::RETRY_AFTER], "5");
    }

    /// The node's holdings for a test: the entities it holds, the ones its
    /// content denylist names and the manifest table its sweep statement
    /// retires in. `down` fails every read, `slow` never answers a holding
    /// read, `ready` is the content catalogue's guard and `worlds_down` the
    /// worlds catalogue's.
    #[derive(Default)]
    struct FakeHoldings {
        held: parking_lot::Mutex<HashSet<String>>,
        denied: parking_lot::Mutex<HashSet<String>>,
        down: AtomicBool,
        slow: AtomicBool,
        ready: AtomicBool,
        /// The worlds catalogue cannot decide.
        worlds_down: AtomicBool,
        manifests: Arc<MemoryManifests>,
    }

    impl FakeHoldings {
        fn table(&self) -> Arc<MemoryManifests> {
            self.manifests.clone()
        }

        fn up(&self) -> anyhow::Result<()> {
            anyhow::ensure!(!self.down.load(Ordering::SeqCst), "database down");
            Ok(())
        }

        fn holds(&self, entity: &str) -> bool {
            self.held.lock().contains(entity) && !self.denied.lock().contains(entity)
        }

        /// The statements' rule: not held, and denied or absent from a
        /// worlds catalogue that can decide.
        fn definitely_not_held(&self, entity: &str) -> bool {
            !self.holds(entity)
                && (self.denied.lock().contains(entity) || !self.worlds_down.load(Ordering::SeqCst))
        }

        /// In neither catalogue while the worlds catalogue cannot decide.
        fn undecided_entity(&self, entity: &str) -> bool {
            self.worlds_down.load(Ordering::SeqCst)
                && !self.held.lock().contains(entity)
                && !self.denied.lock().contains(entity)
        }
    }

    #[async_trait::async_trait]
    impl Holdings for FakeHoldings {
        async fn held(&self, entity: &str) -> anyhow::Result<bool> {
            self.up()?;
            if self.slow.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            Ok(self.held.lock().contains(entity))
        }

        fn denied(&self, entity: &str) -> bool {
            self.denied.lock().contains(entity)
        }

        async fn catalogue_ready(&self) -> anyhow::Result<bool> {
            self.up()?;
            Ok(self.ready.load(Ordering::SeqCst))
        }

        async fn worlds(&self) -> anyhow::Result<Worlds> {
            self.up()?;
            Ok(if self.worlds_down.load(Ordering::SeqCst) {
                Worlds::NoScene
            } else {
                Worlds::Decides
            })
        }

        async fn undecided(&self, entities: &[String]) -> anyhow::Result<Vec<String>> {
            self.up()?;
            Ok(entities
                .iter()
                .filter(|entity| self.undecided_entity(entity))
                .cloned()
                .collect())
        }

        async fn manifests_undecided(&self) -> anyhow::Result<usize> {
            self.up()?;
            let rows = self.manifests.live_rows();
            Ok(rows
                .iter()
                .filter(|(_, entity)| self.undecided_entity(entity))
                .count())
        }

        async fn not_held(&self, entities: &[String]) -> anyhow::Result<Vec<String>> {
            self.up()?;
            if !self.ready.load(Ordering::SeqCst) {
                return Ok(Vec::new());
            }
            Ok(entities
                .iter()
                .filter(|entity| self.definitely_not_held(entity))
                .cloned()
                .collect())
        }

        async fn retire_manifests_not_held(&self, limit: usize) -> anyhow::Result<Vec<String>> {
            self.up()?;
            if !self.ready.load(Ordering::SeqCst) {
                return Ok(Vec::new());
            }
            // By the row's stored entity id, as the statement does.
            let mut keys: Vec<String> = self
                .manifests
                .live_rows()
                .into_iter()
                .filter(|(_, entity)| self.definitely_not_held(entity))
                .map(|(key, _)| key)
                .collect();
            keys.truncate(limit);
            for key in &keys {
                self.manifests.retire(key).await?;
                let entity = manifest_entity(key).unwrap_or_default();
                if !self.denied.lock().contains(entity) {
                    self.manifests.drop_list(key);
                }
            }
            Ok(keys)
        }
    }

    /// Holdings of `entities` over a ready catalogue.
    fn holding(entities: &[&str]) -> Arc<FakeHoldings> {
        let holdings = Arc::new(FakeHoldings::default());
        holdings.ready.store(true, Ordering::SeqCst);
        holdings
            .held
            .lock()
            .extend(entities.iter().map(|e| e.to_string()));
        holdings
    }

    fn bytes_of(served: Served) -> (Vec<u8>, Source) {
        match served {
            Served::Hit(bytes, source) => (bytes.to_vec(), source),
            Served::Miss => panic!("a miss"),
        }
    }

    type Origin = Arc<parking_lot::Mutex<HashMap<String, Vec<u8>>>>;

    /// An upstream CDN serving `origin`'s keys, gone for the rest, counting
    /// its reads in `reads`.
    fn counted_origin(
        origin: &Origin,
        reads: &Arc<AtomicUsize>,
    ) -> impl Fn(String) -> std::future::Ready<anyhow::Result<Upstream>> + Send + Sync + 'static + use<>
    {
        let (origin, reads) = (origin.clone(), reads.clone());
        move |key| {
            reads.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(match origin.lock().get(&key) {
                Some(body) => Upstream::Found(body.clone()),
                None => Upstream::Gone,
            }))
        }
    }

    fn origin_fetch(
        origin: &Origin,
    ) -> impl Fn(String) -> std::future::Ready<anyhow::Result<Upstream>> + Send + Sync + 'static + use<>
    {
        counted_origin(origin, &Arc::default())
    }

    fn answering(
        answer: fn() -> anyhow::Result<Upstream>,
    ) -> impl Fn(String) -> std::future::Ready<anyhow::Result<Upstream>> + Send + Sync + 'static
    {
        move |_| std::future::ready(answer())
    }

    fn failing() -> anyhow::Result<Upstream> {
        Err(anyhow::anyhow!("upstream disabled"))
    }

    fn unconfigured() -> anyhow::Result<Upstream> {
        Ok(Upstream::Unconfigured)
    }

    fn gone() -> anyhow::Result<Upstream> {
        Ok(Upstream::Gone)
    }

    fn manifest_json(files: &[&str], exit_code: Option<i64>) -> Vec<u8> {
        let mut json = serde_json::json!({
            "version": "v49",
            "files": files,
            "date": "2026-12-01T00:00:00Z"
        });
        if let Some(code) = exit_code {
            json["exitCode"] = code.into();
        }
        serde_json::to_vec(&json).unwrap()
    }

    /// Waits until the stored manifest at `key` is `body`.
    async fn wait_stored(manifests: &dyn Manifests, key: &str, body: &[u8]) {
        for _ in 0..500 {
            if manifests.body(key).await.unwrap().as_deref() == Some(body) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{key} never stored with the expected body");
    }

    fn shared_dir(dir: &crate::filecache::tests::TempDir) -> PathBuf {
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        shared
    }

    /// A pod over `shared` publications with `holdings` and its manifest
    /// table.
    fn pod(
        dir: &crate::filecache::tests::TempDir,
        name: &str,
        ledger: &Arc<dyn Ledger>,
        holdings: &Arc<FakeHoldings>,
    ) -> Arc<Cache> {
        holdings.manifests.use_ledger(ledger);
        Arc::new(
            Cache::new(dir.0.join(name), 0, Some(shared_dir(dir)), ledger.clone())
                .unwrap()
                .with_holdings(holdings.clone())
                .with_manifests(holdings.table()),
        )
    }

    /// Ages this pod's memory copy of `key` past [`REWRITTEN_KEY_LIFETIME`].
    fn expire(cache: &Cache, key: &str) {
        cache.expire_rewritten(key);
    }

    /// Pod A fetches only the manifest of a held entity: its files are
    /// fetched and published first, then the manifest, and nothing lands on
    /// its own disk. Pod B, a replacement with cold memory and the upstream
    /// disabled, serves the manifest from its row and every bundle from the
    /// publications.
    #[tokio::test]
    async fn a_held_manifest_completes_its_files_and_survives_an_origin_disabled_replacement() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-publications");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let manifest =
            "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let scene_bundle =
            "v49/assets/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac";
        let entity_bundle = "v49/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bafkwearqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac";
        let manifest_body = manifest_json(
            &[
                "bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac",
                "bafkwearqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac",
            ],
            Some(0),
        );
        let origin: Origin = Default::default();
        origin.lock().extend([
            (manifest.to_string(), manifest_body.clone()),
            (scene_bundle.to_string(), b"scene".to_vec()),
            (entity_bundle.to_string(), b"wear".to_vec()),
        ]);

        let pod_a = pod(&dir, "a", &ledger, &holdings);
        let published = pod_a.published.clone().unwrap();
        let (body, source) = bytes_of(pod_a.serve(manifest, origin_fetch(&origin)).await.unwrap());
        assert_eq!((body, source), (manifest_body.clone(), Source::Upstream));
        wait_stored(&*holdings.table(), manifest, &manifest_body).await;
        assert!(published.contains(scene_bundle));
        assert!(published.contains(entity_bundle));

        assert!(pod_a.store.is_none());
        assert!(!dir.0.join("a").exists(), "no local cache directory");
        drop(pod_a);

        let pod_b = pod(&dir, "b", &ledger, &holdings);
        expire(&pod_b, manifest);
        let (got, source) = bytes_of(pod_b.serve(manifest, answering(failing)).await.unwrap());
        assert_eq!((got, source), (manifest_body, Source::Published));
        for (key, body) in [(scene_bundle, &b"scene"[..]), (entity_bundle, b"wear")] {
            let (got, source) = bytes_of(pod_b.serve(key, answering(failing)).await.unwrap());
            assert_eq!((got.as_slice(), source), (body, Source::Published), "{key}");
        }
        assert!(matches!(
            pod_b
                .serve("v49/assets/never_mac", answering(gone))
                .await
                .unwrap(),
            Served::Miss
        ));
    }

    /// The manifest of an entity the node does not hold is served, never
    /// published, and neither are the files it lists.
    #[tokio::test]
    async fn a_manifest_of_an_entity_not_held_is_served_not_published() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-manifest-not-held");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&[]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        let key = "manifest/bafkstrangerqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(
            &["bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac"],
            Some(0),
        );
        let origin: Origin = Default::default();
        origin.lock().extend([
            (key.to_string(), body.clone()),
            (
                "v49/assets/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac"
                    .to_string(),
                b"scene".to_vec(),
            ),
        ]);
        let (got, source) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
        assert_eq!((got, source), (body, Source::Upstream));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(holdings.table().writes(), 0);
        assert!(!published.contains(
            "v49/assets/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac"
        ));
    }

    /// Requested on their own: a scene bundle is streamed and never
    /// published (only a held manifest's list publishes it), and so are the
    /// LOD and entity keys of an entity not held, each fetched once and then
    /// served from memory; the LOD and entity keys of a held entity are
    /// published, and a replacement pod serves them from there.
    #[tokio::test]
    async fn only_the_keys_of_held_entities_are_published_when_requested_alone() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-direct-miss");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let pod_a = pod(&dir, "a", &ledger, &holdings);
        let published = pod_a.published.clone().unwrap();
        let streamed = [
            "v49/assets/bafkbundle_mac",
            "LOD/1/bafkstrangerqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1_mac",
            "v49/bafkstrangerqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bafkstrangerqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac",
            "v16/bafkflat_mac",
        ];
        let kept = [
            "LOD/1/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1_mac",
            "v49/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac",
        ];
        let origin: Origin = Default::default();
        origin.lock().extend(
            streamed
                .iter()
                .chain(&kept)
                .map(|key| (key.to_string(), key.as_bytes().to_vec())),
        );
        let reads = Arc::new(AtomicUsize::new(0));
        for key in streamed.iter().chain(&kept) {
            let (body, source) = bytes_of(
                pod_a
                    .serve(key, counted_origin(&origin, &reads))
                    .await
                    .unwrap(),
            );
            assert_eq!(
                (body.as_slice(), source),
                (key.as_bytes(), Source::Upstream)
            );
        }
        pod_a.landed().await;
        for key in streamed {
            assert!(!published.contains(key), "{key} is not published");
            let (body, _) = bytes_of(pod_a.serve(key, answering(failing)).await.unwrap());
            assert_eq!(body, key.as_bytes(), "{key} served again from memory");
        }
        assert_eq!(reads.load(Ordering::SeqCst), streamed.len() + kept.len());
        assert!(!dir.0.join("a").exists(), "no local cache directory");
        let pod_b = pod(&dir, "b", &ledger, &holdings);
        for key in kept {
            assert_eq!(
                std::fs::read(published.root().join(key)).unwrap(),
                key.as_bytes()
            );
            let (body, source) = bytes_of(pod_b.serve(key, answering(failing)).await.unwrap());
            assert_eq!(
                (body.as_slice(), source),
                (key.as_bytes(), Source::Published)
            );
        }
    }

    /// A fetched bundle that cannot be published is still served, and not
    /// remembered: the next request fetches and tries to publish it again.
    #[tokio::test]
    async fn a_bundle_that_cannot_be_published_is_served_and_retried() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-publish-fails");
        let ledger = crate::publication::MemoryLedger::shared();
        // A file where the key's directory belongs refuses the publication.
        std::fs::write(shared_dir(&dir).join("v49"), b"not a directory").unwrap();
        let cache = pod(
            &dir,
            "a",
            &ledger,
            &holding(&["bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]),
        );
        let key = "v49/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac";
        let reads = Arc::new(AtomicUsize::new(0));
        let origin: Origin = Default::default();
        origin.lock().insert(key.to_string(), b"wear".to_vec());
        for _ in 0..2 {
            let (body, source) = bytes_of(
                cache
                    .serve(key, counted_origin(&origin, &reads))
                    .await
                    .unwrap(),
            );
            assert_eq!((body, source), (b"wear".to_vec(), Source::Upstream));
            cache.landed().await;
        }
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    /// With the ledger's database down, a held entity's bundle is served,
    /// nothing is kept on the mount or in memory, and the next request
    /// fetches it again.
    #[tokio::test]
    async fn a_ledger_outage_serves_the_fetched_body_and_keeps_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-ledger-down");
        let ledger: Arc<dyn Ledger> = Arc::new(crate::publication::DownLedger);
        let cache = pod(
            &dir,
            "a",
            &ledger,
            &holding(&["bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]),
        );
        let key = "LOD/1/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1_mac";
        let reads = Arc::new(AtomicUsize::new(0));
        let origin: Origin = Default::default();
        origin.lock().insert(key.to_string(), b"lod".to_vec());
        for _ in 0..2 {
            let (body, source) = bytes_of(
                cache
                    .serve(key, counted_origin(&origin, &reads))
                    .await
                    .unwrap(),
            );
            assert_eq!((body, source), (b"lod".to_vec(), Source::Upstream));
            cache.landed().await;
        }
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert!(!cache.published.as_ref().unwrap().contains(key));
    }

    /// A holding that cannot be read is no holding: the body is served and
    /// not published, and once the read answers the next request publishes.
    #[tokio::test]
    async fn an_unknown_holding_serves_without_publishing_and_asks_again() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-holding-down");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        holdings.down.store(true, Ordering::SeqCst);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        let key = "v49/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac";
        let origin: Origin = Default::default();
        origin.lock().insert(key.to_string(), b"wear".to_vec());
        bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
        cache.landed().await;
        assert!(!published.contains(key));
        holdings.down.store(false, Ordering::SeqCst);
        // The streamed copy in memory is not consulted for a held entity.
        bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
        cache.landed().await;
        assert!(published.contains(key));
    }

    /// A stored manifest is no frozen answer: past its lifetime the
    /// upstream's newer successful manifest replaces it once its files are
    /// published, a failure tombstone or a manifest without an exit code is
    /// served but never stored, and one whose file cannot be had replaces
    /// nothing.
    #[tokio::test]
    async fn a_stored_manifest_is_refreshed_only_by_a_verified_successor() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-refresh");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let key =
            "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_windows.json";
        let origin: Origin = Default::default();
        let first = manifest_json(&["a_windows"], Some(0));
        origin.lock().extend([
            (key.to_string(), first.clone()),
            ("v49/assets/a_windows".to_string(), b"a".to_vec()),
        ]);
        cache.serve(key, origin_fetch(&origin)).await.unwrap();
        wait_stored(&*table, key, &first).await;

        let second = manifest_json(&["a_windows", "b_windows"], Some(12));
        origin.lock().extend([
            (key.to_string(), second.clone()),
            (
                "v49/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/b_windows"
                    .to_string(),
                b"b".to_vec(),
            ),
        ]);
        expire(&cache, key);
        let (got, _) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
        assert_eq!(got, second);
        wait_stored(&*table, key, &second).await;
        assert!(
            published.contains(
                "v49/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/b_windows"
            )
        );

        for (downgrade, reason) in [
            (manifest_json(&["a_windows"], Some(5)), "a failure manifest"),
            (manifest_json(&["a_windows"], None), "no exit code"),
        ] {
            origin.lock().insert(key.to_string(), downgrade.clone());
            expire(&cache, key);
            let (got, source) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
            assert_eq!((got, source), (downgrade.clone(), Source::Upstream));
            assert_eq!(
                refresh_manifest(
                    &published,
                    &*table,
                    key,
                    &downgrade,
                    table.generation(key).await.unwrap(),
                    found_only(origin_fetch(&origin)),
                    |_| false,
                    || async { Ok(true) },
                )
                .await
                .unwrap(),
                Err(reason)
            );
            assert_eq!(table.body(key).await.unwrap().unwrap(), second);
        }

        let missing_file = manifest_json(&["a_windows", "gone_windows"], Some(0));
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                key,
                &missing_file,
                table.generation(key).await.unwrap(),
                found_only(origin_fetch(&origin)),
                |_| false,
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Err("a listed file is not available")
        );
        assert_eq!(table.body(key).await.unwrap().unwrap(), second);

        // The upstream disabled: the stored successor answers.
        expire(&cache, key);
        let (got, source) = bytes_of(cache.serve(key, answering(failing)).await.unwrap());
        assert_eq!((got, source), (second, Source::Published));
    }

    /// A rewritten key's memory copy is served without asking the sources
    /// while it is younger than its lifetime, and they are asked once it is
    /// older. With no stored row, a failing source or none serves the memory
    /// copy whatever its age; gone drops it and is a miss. None of it writes.
    #[tokio::test]
    async fn a_rewritten_key_asks_the_sources_again_past_its_lifetime() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-revalidate");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&[]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(&["a_mac"], Some(0));
        let origin: Origin = Default::default();
        origin.lock().insert(key.to_string(), body.clone());
        let reads = Arc::new(AtomicUsize::new(0));
        let fetch = || counted_origin(&origin, &reads);

        cache.serve(key, fetch()).await.unwrap();
        let (got, source) = bytes_of(cache.serve(key, fetch()).await.unwrap());
        assert_eq!(
            (got, source),
            (body.clone(), Source::Store),
            "memory, fresh"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        expire(&cache, key);
        cache.serve(key, fetch()).await.unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 2, "memory, expired");

        for answer in [failing as fn() -> anyhow::Result<Upstream>, unconfigured] {
            expire(&cache, key);
            let (got, source) = bytes_of(cache.serve(key, answering(answer)).await.unwrap());
            assert_eq!((got, source), (body.clone(), Source::Store));
        }
        expire(&cache, key);
        assert!(matches!(
            cache.serve(key, answering(gone)).await.unwrap(),
            Served::Miss
        ));
        expire(&cache, key);
        assert!(
            cache.serve(key, answering(failing)).await.is_err(),
            "gone dropped the memory copy"
        );
        assert_eq!(holdings.table().writes(), 0);
    }

    /// No source answer retires a stored manifest: with the sources gone,
    /// failing or unset, its row is served and stays as it was.
    #[tokio::test]
    async fn a_source_answering_gone_retires_nothing_and_the_stored_manifest_answers() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-removal");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let table = holdings.table();
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(&["a_mac"], Some(0));
        table
            .put(
                key,
                "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                &body,
                None,
                Assets::default(),
            )
            .await
            .unwrap();
        for answer in [
            failing as fn() -> anyhow::Result<Upstream>,
            unconfigured,
            gone,
        ] {
            expire(&cache, key);
            let (got, source) = bytes_of(cache.serve(key, answering(answer)).await.unwrap());
            assert_eq!((got, source), (body.clone(), Source::Published));
        }
        assert_eq!(table.writes(), 1, "nothing was retired or rewritten");
        assert_eq!(table.body(key).await.unwrap(), Some(body));
    }

    /// A denied entity's published LOD key and stored manifest answer 404
    /// and are retired: the LOD's file and row are removed with this pod's
    /// memory copy, and the manifest's row becomes a tombstone, written once.
    #[tokio::test]
    async fn a_denied_entity_retires_its_published_lod_and_manifest() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denied");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let lod = "LOD/1/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1_mac";
        let manifest =
            "manifest/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let origin: Origin = Default::default();
        origin.lock().insert(lod.to_string(), b"lod".to_vec());
        bytes_of(cache.serve(lod, origin_fetch(&origin)).await.unwrap());
        cache.landed().await;
        table
            .put(
                manifest,
                "bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                &manifest_json(&["a_mac"], Some(0)),
                None,
                Assets::default(),
            )
            .await
            .unwrap();
        assert!(published.recorded(lod).await.unwrap().is_some());
        assert!(cache.supply.remembers(&lod.to_string()));

        holdings
            .denied
            .lock()
            .insert("bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into());
        for _ in 0..2 {
            for key in [lod, manifest] {
                assert!(matches!(
                    cache.serve(key, answering(failing)).await.unwrap(),
                    Served::Miss
                ));
            }
        }
        assert!(!published.contains(lod), "retired");
        assert_eq!(ledger.read(ASSET_BUNDLES, lod).await.unwrap(), None);
        assert!(!cache.supply.remembers(&lod.to_string()));
        assert_eq!(table.body(manifest).await.unwrap(), None);
        assert!(table.has_row(manifest), "a tombstone");
        assert_eq!(table.writes(), 2, "stored once, retired once");

        // A denied manifest with no row writes none.
        let other =
            "manifest/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_windows.json";
        assert!(matches!(
            cache.serve(other, answering(gone)).await.unwrap(),
            Served::Miss
        ));
        assert!(!table.has_row(other));
    }

    /// The route's fetch over an upstream answering `upstream` and the
    /// node's conversion results serving `results`' keys.
    fn with_results(
        upstream: fn() -> anyhow::Result<Upstream>,
        results: &Origin,
    ) -> impl Fn(String) -> FoundOrGone + Send + Sync + 'static + use<> {
        let results = Arc::new(origin_fetch(results));
        move |key| {
            let results = results.clone();
            Box::pin(first_source(
                std::future::ready(upstream()),
                Some(move || results(key)),
            ))
        }
    }

    type FoundOrGone =
        std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Upstream>> + Send>>;

    /// A manifest the conversion job stored from the node's results, on no
    /// upstream, is served from the results (the upstream's 404 asks them)
    /// and, when they fail, from its row.
    #[tokio::test]
    async fn a_manifest_only_on_the_conversion_results_is_served_and_kept() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-converted-here");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(&["a_mac"], Some(0));
        let results: Origin = Default::default();
        results.lock().extend([
            ("v49/assets/a_mac".to_string(), b"a".to_vec()),
            (key.to_string(), body.clone()),
        ]);
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                key,
                &body,
                table.generation(key).await.unwrap(),
                found_only(origin_fetch(&results)),
                |_| false,
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Ok(())
        );
        let (got, source) = bytes_of(
            cache
                .serve(key, with_results(gone, &results))
                .await
                .unwrap(),
        );
        assert_eq!((got, source), (body.clone(), Source::Upstream));
        cache.refreshed().await;
        assert_eq!(table.body(key).await.unwrap().as_deref(), Some(&body[..]));
        assert!(published.contains("v49/assets/a_mac"));
        assert_eq!(table.writes(), 1, "the same body is kept, not rewritten");

        // A failing results CDN serves the stored row.
        expire(&cache, key);
        let failing_results = |_| {
            Box::pin(first_source(
                std::future::ready(gone()),
                Some(|| std::future::ready(failing())),
            )) as FoundOrGone
        };
        let (got, source) = bytes_of(cache.serve(key, failing_results).await.unwrap());
        assert_eq!((got, source), (body, Source::Published));
    }

    /// A stored manifest that neither the upstream nor the conversion
    /// results have is served from its row and stays stored, with its files.
    #[tokio::test]
    async fn a_manifest_gone_from_every_source_is_served_from_its_row() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-gone-everywhere");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(&["a_mac"], Some(0));
        let results: Origin = Default::default();
        results
            .lock()
            .insert("v49/assets/a_mac".to_string(), b"a".to_vec());
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                key,
                &body,
                None,
                found_only(origin_fetch(&results)),
                |_| false,
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Ok(())
        );
        let (got, source) = bytes_of(
            cache
                .serve(key, with_results(gone, &results))
                .await
                .unwrap(),
        );
        assert_eq!((got, source), (body.clone(), Source::Published));
        assert_eq!(table.body(key).await.unwrap(), Some(body));
        assert_eq!(table.writes(), 1);
        assert!(published.contains("v49/assets/a_mac"), "its files stay");
    }

    /// With no upstream, the results' 404 is no removal: a stored manifest
    /// stays served; a key only on the results is served.
    #[tokio::test]
    async fn without_an_upstream_the_results_serve_and_retire_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-results-only");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let table = holdings.table();
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(&["a_mac"], Some(0));
        table
            .put(
                key,
                "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                &body,
                None,
                Assets::default(),
            )
            .await
            .unwrap();
        let results: Origin = Default::default();
        results.lock().insert(
            "v49/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/scene.json"
                .to_string(),
            b"{}".to_vec(),
        );
        expire(&cache, key);
        let (got, source) = bytes_of(
            cache
                .serve(key, with_results(unconfigured, &results))
                .await
                .unwrap(),
        );
        assert_eq!((got, source), (body, Source::Published));
        assert_eq!(table.writes(), 1);
        let (got, _) = bytes_of(
            cache
                .serve(
                    "v49/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/scene.json",
                    with_results(unconfigured, &results),
                )
                .await
                .unwrap(),
        );
        assert_eq!(got, b"{}");
    }

    /// The keys of an entity on the node's denylist answer 404 and are never
    /// published, even when the holding read says held (it reads the
    /// operator's list only); an entity file published before the denial is
    /// retired. A shared scene bundle is left alone.
    #[tokio::test]
    async fn a_denied_entity_files_answer_404_and_are_retired() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denied-not-held");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&[
            "bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
            "bafklaterqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
        ]);
        holdings
            .denied
            .lock()
            .insert("bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into());
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        let key = "v49/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bafkheldqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac";
        let later = "v49/bafklaterqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq/bin/index.js";
        let bundle = "v49/assets/bafklaterqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac";
        let origin: Origin = Default::default();
        origin.lock().extend([
            (key.to_string(), b"wear".to_vec()),
            (later.to_string(), b"code".to_vec()),
            (bundle.to_string(), b"shared".to_vec()),
        ]);
        assert!(matches!(
            cache.serve(key, origin_fetch(&origin)).await.unwrap(),
            Served::Miss
        ));
        cache.landed().await;
        assert!(!published.contains(key));

        bytes_of(cache.serve(later, origin_fetch(&origin)).await.unwrap());
        cache.landed().await;
        assert!(published.contains(later));
        published
            .publish(bundle, Bytes::from_static(b"shared"))
            .await
            .unwrap();
        holdings
            .denied
            .lock()
            .insert("bafklaterqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into());
        assert!(matches!(
            cache.serve(later, answering(failing)).await.unwrap(),
            Served::Miss
        ));
        assert!(!published.contains(later), "retired");
        assert_eq!(published.recorded(later).await.unwrap(), None);
        let (_, source) = bytes_of(cache.serve(bundle, answering(failing)).await.unwrap());
        assert_eq!(source, Source::Published, "a shared bundle stays");
    }

    /// Without `ASSET_BUNDLES_DIR` a denied entity's keys are refused too: an
    /// entity file and a `LOD/…` key already in the pod-local cache answer
    /// 404, leave the cache and ask no source. (With publications:
    /// `a_denied_entity_files_answer_404_and_are_retired`.)
    #[tokio::test]
    async fn without_publications_a_denied_entitys_keys_answer_404() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-local-denied");
        let entity = cid_of("localdenied");
        let holdings = holding(&[entity.as_str()]);
        let cache = Arc::new(
            Cache::new(
                dir.0.join("cache"),
                u64::MAX,
                None,
                crate::publication::MemoryLedger::shared(),
            )
            .unwrap()
            .with_holdings(holdings.clone()),
        );
        let store = cache.store.clone().unwrap();
        let keys = [
            format!("v49/{entity}/{entity}_mac"),
            format!("LOD/1/{entity}_1_mac"),
        ];
        let (origin, reads): (Origin, Arc<AtomicUsize>) = Default::default();
        for key in &keys {
            origin.lock().insert(key.clone(), b"body".to_vec());
            bytes_of(
                cache
                    .serve(key, counted_origin(&origin, &reads))
                    .await
                    .unwrap(),
            );
        }
        cache.landed().await;
        for key in &keys {
            assert!(store.path(key).unwrap().exists(), "{key} cached");
        }
        holdings.denied.lock().insert(entity.clone());
        for key in &keys {
            assert!(matches!(
                cache
                    .serve(key, counted_origin(&origin, &reads))
                    .await
                    .unwrap(),
                Served::Miss
            ));
            assert!(!store.path(key).unwrap().exists(), "{key} left the cache");
        }
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "no source asked once denied"
        );
    }

    /// Requests for a denied entity's file cost one retirement attempt per
    /// key per [`REWRITTEN_KEY_LIFETIME`] on a pod, whatever it found: a
    /// file published again meanwhile stays until the next attempt.
    #[tokio::test]
    async fn a_denied_file_is_retired_once_per_interval_per_pod() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denied-file-bound");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("filebound");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        let file = format!("v49/{entity}/{entity}_mac");
        published
            .publish(&file, Bytes::from_static(b"wear"))
            .await
            .unwrap();
        holdings.denied.lock().insert(entity.clone());
        assert!(matches!(
            cache.serve(&file, answering(failing)).await.unwrap(),
            Served::Miss
        ));
        assert!(!published.contains(&file), "retired");
        published
            .publish(&file, Bytes::from_static(b"wear"))
            .await
            .unwrap();
        for _ in 0..5 {
            assert!(matches!(
                cache.serve(&file, answering(failing)).await.unwrap(),
                Served::Miss
            ));
        }
        assert!(
            published.contains(&file),
            "no second attempt within the interval"
        );
        cache.retired_files.forget(&file);
        assert!(matches!(
            cache.serve(&file, answering(failing)).await.unwrap(),
            Served::Miss
        ));
        assert!(!published.contains(&file), "retired at the next interval");
    }

    /// A key gone upstream whose conversion results fail is a miss that is
    /// not remembered as one: the route answers 404, and only for a short
    /// while without asking again. With no upstream the results' failure is
    /// the answer.
    #[tokio::test]
    async fn a_failed_results_read_after_gone_is_a_miss_and_without_upstream_a_failure() {
        let failed = || async { anyhow::Result::<Upstream>::Err(anyhow::anyhow!("results down")) };
        let after_gone = first_source(async { Ok(Upstream::Gone) }, Some(failed))
            .await
            .unwrap_err();
        assert!(after_gone.is::<ResultsUnavailable>(), "{after_gone:#}");
        assert_eq!(
            answer("v49/assets/a_mac", Err(after_gone)).status(),
            StatusCode::NOT_FOUND
        );
        let alone = first_source(async { Ok(Upstream::Unconfigured) }, Some(failed))
            .await
            .unwrap_err();
        assert!(!alone.is::<ResultsUnavailable>());
        assert_eq!(
            answer("v49/assets/a_mac", Err(alone)).status(),
            StatusCode::BAD_GATEWAY
        );
    }

    /// A published `LOD/…` key is served without asking any source, however
    /// old its file, so a source that lost it retires nothing. A key that is
    /// not stored and gone from the sources is a miss that writes nothing.
    #[tokio::test]
    async fn a_published_lod_key_asks_no_source_and_a_gone_answer_retires_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-lod-kept");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        let key = "LOD/1/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_1_mac";
        let origin: Origin = Default::default();
        origin.lock().insert(key.to_string(), b"lod".to_vec());
        bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
        cache.landed().await;
        origin.lock().clear();
        let file = std::fs::File::options()
            .write(true)
            .open(published.path(key).unwrap())
            .unwrap();
        let past = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 3600);
        file.set_times(std::fs::FileTimes::new().set_modified(past))
            .unwrap();

        let reads = Arc::new(AtomicUsize::new(0));
        // Another pod: nothing of the key in its memory.
        let other = pod(&dir, "b", &ledger, &holdings);
        for pod in [&cache, &other] {
            let (_, source) = bytes_of(
                pod.serve(key, counted_origin(&origin, &reads))
                    .await
                    .unwrap(),
            );
            assert_eq!(source, Source::Published);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(reads.load(Ordering::SeqCst), 0, "no source is asked");
        assert!(published.contains(key));
        assert!(published.recorded(key).await.unwrap().is_some());

        let missing = "LOD/1/bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_2_mac";
        assert!(matches!(
            cache
                .serve(missing, counted_origin(&origin, &reads))
                .await
                .unwrap(),
            Served::Miss
        ));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(ledger.read(ASSET_BUNDLES, missing).await.unwrap(), None);
    }

    /// A refresh stores a manifest only at the generation it read before
    /// its fetch: a first publication lands on no row, a retirement after
    /// the read refuses the refresh, and one that read the tombstone's
    /// generation stores the manifest again.
    #[tokio::test]
    async fn a_retirement_refuses_a_refresh_started_before_it() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-removal-race");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let pod_a = pod(&dir, "a", &ledger, &holdings);
        let pod_b = pod(&dir, "b", &ledger, &holdings);
        let (published, table) = (pod_a.published.clone().unwrap(), holdings.table());
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(&["a_mac"], Some(0));
        let newer = manifest_json(&["a_mac"], Some(12));
        let origin: Origin = Default::default();
        origin
            .lock()
            .insert("v49/assets/a_mac".to_string(), b"a".to_vec());
        let refresh = |bytes: Vec<u8>, read: Option<i64>| {
            let (published, table, origin) = (published.clone(), table.clone(), origin.clone());
            async move {
                refresh_manifest(
                    &published,
                    &*table,
                    key,
                    &bytes,
                    read,
                    found_only(origin_fetch(&origin)),
                    |_| false,
                    || async { Ok(true) },
                )
                .await
                .unwrap()
            }
        };

        let read = table.generation(key).await.unwrap();
        assert_eq!(read, None);
        assert_eq!(refresh(body.clone(), read).await, Ok(()));
        assert_eq!(table.body(key).await.unwrap(), Some(body.clone()));

        // Pod A reads the generation and fetches; pod B retires the row first.
        let read = table.generation(key).await.unwrap();
        holdings
            .denied
            .lock()
            .insert("bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into());
        assert!(matches!(
            pod_b.serve(key, answering(gone)).await.unwrap(),
            Served::Miss
        ));
        assert!(
            crate::shared::test_wait::until(async || !published.contains("v49/assets/a_mac")).await,
            "the shared bundle only it listed is retired"
        );
        holdings.denied.lock().clear();
        assert_ne!(table.generation(key).await.unwrap(), read);
        assert_eq!(
            refresh(newer.clone(), read).await,
            Err("the manifest was retired or rewritten since it was fetched")
        );
        assert_eq!(table.body(key).await.unwrap(), None, "the tombstone stands");
        assert!(
            pod_a.serve(key, answering(failing)).await.is_err(),
            "nothing to serve"
        );

        // The upstream serves it again: a refresh that read the tombstone stores it.
        origin.lock().insert(key.to_string(), newer.clone());
        bytes_of(pod_a.serve(key, origin_fetch(&origin)).await.unwrap());
        wait_stored(&*table, key, &newer).await;
    }

    /// The route reads the row's generation before it fetches: a retirement
    /// recorded while this pod's fetch of the manifest is in flight, which
    /// then answers found (a delayed 200), refuses the refresh, and nothing
    /// is stored.
    #[tokio::test]
    async fn a_delayed_found_after_a_retirement_stores_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-delayed-found");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let pod_a = pod(&dir, "a", &ledger, &holdings);
        let table = holdings.table();
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let body = manifest_json(&["a_mac"], Some(0));
        let origin: Origin = Default::default();
        origin.lock().extend([
            (key.to_string(), body.clone()),
            ("v49/assets/a_mac".to_string(), b"a".to_vec()),
        ]);
        table
            .put(
                key,
                "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                &manifest_json(&["a_mac"], Some(12)),
                None,
                Assets::default(),
            )
            .await
            .unwrap();
        let delayed = {
            let (origin, table) = (origin.clone(), table.clone());
            move |k: String| {
                let (origin, table) = (origin.clone(), table.clone());
                Box::pin(async move {
                    if k.starts_with("manifest/") {
                        // Another replica's retirement lands while this fetch runs.
                        table.retire(&k).await.unwrap();
                    }
                    Ok(match origin.lock().get(&k) {
                        Some(body) => Upstream::Found(body.clone()),
                        None => Upstream::Gone,
                    })
                }) as FoundOrGone
            }
        };
        let (got, source) = bytes_of(pod_a.serve(key, delayed).await.unwrap());
        assert_eq!((got, source), (body, Source::Upstream));
        pod_a.refreshed().await;
        assert_eq!(
            table.body(key).await.unwrap(),
            None,
            "the retirement stands"
        );
        assert_eq!(table.writes(), 2);
    }

    /// A manifest of an entity not held that the sources answer gone for is
    /// a miss that writes nothing.
    #[tokio::test]
    async fn a_gone_manifest_of_an_entity_not_held_writes_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-removal-not-held");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&[]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let key = "manifest/bafkstrangerqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        assert!(matches!(
            cache.serve(key, answering(gone)).await.unwrap(),
            Served::Miss
        ));
        assert_eq!(holdings.table().writes(), 0);
        assert_eq!(ledger.read(ASSET_BUNDLES, key).await.unwrap(), None);
    }

    /// A `manifest/…` key with an unknown platform or an entity that is no
    /// content id is no manifest, even for a held entity: a found body is
    /// served and never stored, and a 404 writes no row.
    #[tokio::test]
    async fn a_key_that_is_no_manifest_is_streamed_and_writes_no_row() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-no-manifest");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&[
            "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
            "bafkentity",
        ]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        let body = manifest_json(&["a_mac"], Some(0));
        let origin: Origin = Default::default();
        origin
            .lock()
            .insert("v49/assets/a_mac".to_string(), b"a".to_vec());
        for key in [
            "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_x7f3k.json",
            "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_a/b/c.json",
            "manifest/bafkentity_mac.json",
        ] {
            assert!(matches!(
                cache.serve(key, answering(gone)).await.unwrap(),
                Served::Miss
            ));
            assert_eq!(
                ledger.read(ASSET_BUNDLES, key).await.unwrap(),
                None,
                "{key}"
            );
            origin.lock().insert(key.to_string(), body.clone());
            expire(&cache, key);
            let (got, _) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
            assert_eq!(got, body);
            cache.landed().await;
            assert!(!published.contains(key), "{key}");
            assert_eq!(
                ledger.read(ASSET_BUNDLES, key).await.unwrap(),
                None,
                "{key}"
            );
        }
        assert!(!published.contains("v49/assets/a_mac"));
        assert_eq!(holdings.table().writes(), 0);
    }

    /// An entity denied while its manifest's files were fetched is not
    /// stored: the denial is asked again right before the write.
    #[tokio::test]
    async fn a_refresh_whose_entity_is_denied_meanwhile_stores_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denied-refresh");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let origin: Origin = Default::default();
        origin
            .lock()
            .insert("v49/assets/a_mac".to_string(), b"a".to_vec());
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                key,
                &manifest_json(&["a_mac"], Some(0)),
                None,
                found_only(origin_fetch(&origin)),
                |entity| entity == "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Err("the entity was denied before its publication")
        );
        assert_eq!(table.writes(), 0);

        // Denied after a shared bundle was placed and before the next file:
        // no row will list that bundle, so it is retired again.
        origin
            .lock()
            .insert("v49/assets/b_mac".to_string(), b"b".to_vec());
        let denied_at_b = AtomicBool::new(false);
        let fetch = found_only(origin_fetch(&origin));
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                key,
                &manifest_json(&["a_mac", "b_mac"], Some(0)),
                None,
                |rel: String| {
                    if rel.ends_with("b_mac") {
                        denied_at_b.store(true, Ordering::SeqCst);
                    }
                    fetch(rel)
                },
                |_| denied_at_b.load(Ordering::SeqCst),
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Err(DENIED_MEANWHILE)
        );
        assert_eq!(table.writes(), 0);
        for bundle in ["v49/assets/a_mac", "v49/assets/b_mac"] {
            assert!(!published.contains(bundle), "{bundle}");
            assert!(
                published.recorded(bundle).await.unwrap().is_none(),
                "{bundle}"
            );
        }
    }

    /// A denial the in-memory list learns while the row is written (a
    /// remote list, which the statement does not read) retires the row at
    /// once, its list kept on the tombstone for the denial's retirements.
    #[tokio::test]
    async fn a_row_written_as_its_entity_is_denied_is_retired_at_once() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denied-at-write");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("atwrite");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let key = format!("manifest/{entity}_mac.json");
        published
            .publish("v49/assets/a_mac", Bytes::from_static(b"a"))
            .await
            .unwrap();
        // Asked once before the write (the bundle is already there), denied from the next.
        let asked = AtomicUsize::new(0);
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                &key,
                &manifest_json(&["a_mac"], Some(0)),
                None,
                found_only(answering(gone)),
                |_| asked.fetch_add(1, Ordering::SeqCst) >= 1,
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Err(DENIED_MEANWHILE)
        );
        assert!(table.has_row(&key), "a tombstone");
        assert!(table.body(&key).await.unwrap().is_none(), "retired");
        assert_eq!(table.list(&key), Some(vec!["v49/assets/a_mac".to_string()]));
    }

    /// A manifest larger than [`MAX_MANIFEST_BYTES`] is served and never
    /// stored, and none of its files is fetched for it.
    #[tokio::test]
    async fn a_manifest_past_the_stored_bound_is_served_and_not_stored() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-large-manifest");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        let mut json: serde_json::Value =
            serde_json::from_slice(&manifest_json(&["a_mac"], Some(0))).unwrap();
        json["padding"] = "x".repeat(MAX_MANIFEST_BYTES).into();
        let body = serde_json::to_vec(&json).unwrap();
        assert!(body.len() > MAX_MANIFEST_BYTES);
        let origin: Origin = Default::default();
        origin.lock().extend([
            (key.to_string(), body.clone()),
            ("v49/assets/a_mac".to_string(), b"a".to_vec()),
        ]);
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                key,
                &body,
                None,
                found_only(origin_fetch(&origin)),
                |_| false,
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Err("the manifest is larger than a stored one may be")
        );
        let (got, source) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
        assert_eq!((got.len(), source), (body.len(), Source::Upstream));
        cache.refreshed().await;
        assert_eq!(table.writes(), 0);
        assert!(!published.contains("v49/assets/a_mac"));
    }

    /// `LOD/lod-reuse/…` is rewritten in place and names no entity: served
    /// `no-cache`, never published.
    #[tokio::test]
    async fn a_lod_reuse_record_is_served_and_never_published() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-lod-reuse");
        let ledger = crate::publication::MemoryLedger::shared();
        let cache = pod(
            &dir,
            "a",
            &ledger,
            &holding(&["bafksceneqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]),
        );
        let key = "LOD/lod-reuse/by-inputs/0abc.json";
        let origin: Origin = Default::default();
        origin.lock().insert(key.to_string(), b"{}".to_vec());
        let (body, source) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
        assert_eq!((body, source), (b"{}".to_vec(), Source::Upstream));
        cache.landed().await;
        assert!(!cache.published.as_ref().unwrap().contains(key));
        assert_eq!(cache_control_for(key), "private, max-age=0, no-cache");
    }

    /// A stored manifest that no longer verifies is never served, and the
    /// read leaves the row for the next refresh to replace.
    #[tokio::test]
    async fn a_stored_manifest_that_fails_its_check_is_never_served() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-corrupt");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&["bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let table = holdings.table();
        let key = "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_mac.json";
        table
            .put(
                key,
                "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
                b"{truncated",
                None,
                Assets::default(),
            )
            .await
            .unwrap();
        assert!(cache.serve(key, answering(failing)).await.is_err());
        assert!(matches!(
            cache.serve(key, answering(gone)).await.unwrap(),
            Served::Miss
        ));
        assert_eq!(
            table.body(key).await.unwrap().as_deref(),
            Some(&b"{truncated"[..])
        );
    }

    /// A fetched body for a key the ledger records other bytes for gives way
    /// to the published file; with no row, or the ledger unreadable, the
    /// fetched body is served.
    #[tokio::test]
    async fn a_fetched_body_conflicting_with_the_recorded_one_serves_the_published_copy() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-conflict");
        let ledger = crate::publication::MemoryLedger::shared();
        let shared = shared_dir(&dir);
        let published = PublishedStore::open(shared.clone(), ASSET_BUNDLES, ledger).unwrap();
        let key = "v49/assets/bafkbundle_mac";
        published
            .publish(key, Bytes::from_static(b"recorded"))
            .await
            .unwrap();
        let found = || std::future::ready(Ok(Upstream::Found(b"other".to_vec())));
        assert_eq!(
            checked(&published, key, found()).await.unwrap().unwrap(),
            b"recorded"
        );
        assert_eq!(
            checked(&published, "v49/assets/unrecorded_mac", found())
                .await
                .unwrap()
                .unwrap(),
            b"other"
        );
        let down = PublishedStore::open(
            shared,
            ASSET_BUNDLES,
            Arc::new(crate::publication::DownLedger),
        )
        .unwrap();
        assert_eq!(
            checked(&down, key, found()).await.unwrap().unwrap(),
            b"other"
        );
    }

    /// A published file that cannot be read is not a miss: with no source
    /// holding the key the answer is 503, nothing is remembered, and the
    /// next request serves the published file. Both for a held entity's key
    /// and for a streamed one.
    #[tokio::test]
    async fn an_unreadable_published_file_with_no_source_answers_503_not_a_miss() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-unreadable");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("unreadable");
        let holdings = holding(&[entity.as_str()]);
        let lod = format!("LOD/1/{entity}_1_mac");
        let shared = "v49/assets/bafkbundle_mac";
        let writer = pod(&dir, "a", &ledger, &holdings);
        for key in [lod.as_str(), shared] {
            let published = writer.published.as_ref().unwrap();
            published
                .publish(key, Bytes::from_static(b"kept"))
                .await
                .unwrap();
        }
        // Another pod: nothing of the keys in its memory.
        let cache = pod(&dir, "b", &ledger, &holdings);
        let faults = cache.published.as_ref().unwrap().faults();
        for key in [lod.as_str(), shared] {
            faults.read_fails.store(usize::MAX, Ordering::SeqCst);
            for _ in 0..2 {
                let err = cache.serve(key, answering(gone)).await.err().unwrap();
                assert!(err.is::<crate::publication::Unreadable>(), "{key}: {err:#}");
                let response = answer(key, Err(err));
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{key}");
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            }
            // One fault is retried within the read.
            faults.read_fails.store(1, Ordering::SeqCst);
            let (body, source) = bytes_of(cache.serve(key, answering(gone)).await.unwrap());
            assert_eq!((body.as_slice(), source), (&b"kept"[..], Source::Published));
            assert_eq!(faults.read_fails.load(Ordering::SeqCst), 0);
        }
    }

    /// When the ledger records other bytes than a source answers and the
    /// published file cannot be read, the answer is an error: the fetched
    /// body is neither served nor remembered.
    #[tokio::test]
    async fn a_conflicting_fetched_body_never_stands_in_for_an_unreadable_published_one() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-conflict-unreadable");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("conflict");
        let holdings = holding(&[entity.as_str()]);
        let lod = format!("LOD/1/{entity}_1_mac");
        let shared = "v49/assets/bafkbundle_mac";
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        let other = || std::future::ready(Ok(Upstream::Found(b"other".to_vec())));
        for key in [lod.as_str(), shared] {
            published
                .publish(key, Bytes::from_static(b"recorded"))
                .await
                .unwrap();
            published
                .faults()
                .read_fails
                .store(usize::MAX, Ordering::SeqCst);
            let err = checked(&published, key, other()).await.unwrap_err();
            assert!(err.is::<crate::publication::Unreadable>(), "{err:#}");
            let err = cache.serve(key, move |_| other()).await.err().unwrap();
            let response = answer(key, Err(err));
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            cache.landed().await;
            let owned = key.to_string();
            assert_eq!(cache.streamed.get_local(&owned, key).await.unwrap(), None);
            published.faults().read_fails.store(0, Ordering::SeqCst);
            let (body, source) = bytes_of(cache.serve(key, move |_| other()).await.unwrap());
            assert_eq!(
                (body.as_slice(), source),
                (&b"recorded"[..], Source::Published)
            );
        }
    }

    /// A listed file's presence is decided by opening it: a lookup that still
    /// reports a file another pod retired does not skip its fetch, so no
    /// manifest is stored naming a file that is not there.
    #[tokio::test]
    async fn a_refresh_fetches_a_listed_file_a_stale_lookup_reports() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-stale-present");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("stalepresent");
        let holdings = holding(&[entity.as_str()]);
        let manifest = format!("manifest/{entity}_mac.json");
        let file = format!("v49/{entity}/bafkwear_mac");
        let manifest_body = manifest_json(&["bafkwear_mac"], Some(0));
        let origin: Origin = Default::default();
        origin.lock().extend([
            (manifest.clone(), manifest_body.clone()),
            (file.clone(), b"wear".to_vec()),
        ]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let published = cache.published.clone().unwrap();
        published
            .faults()
            .stale_present
            .store(true, Ordering::SeqCst);
        bytes_of(cache.serve(&manifest, origin_fetch(&origin)).await.unwrap());
        wait_stored(&*holdings.table(), &manifest, &manifest_body).await;
        assert_eq!(
            std::fs::read(published.path(&file).unwrap()).unwrap(),
            b"wear"
        );
        assert!(published.recorded(&file).await.unwrap().is_some());
    }

    /// A canonical CIDv1 named by `tag` (letters only).
    fn cid_of(tag: &str) -> String {
        format!("bafk{tag}{}", "q".repeat(56 - tag.len()))
    }

    type Boxed = std::pin::Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<Upstream>> + Send + 'static>,
    >;

    /// Requests for more held manifests than [`MANIFEST_REFRESHES`] start at
    /// most that many refreshes on one pod: past it a manifest is served
    /// without one, so anonymous requests cannot pile up fetched bodies
    /// waiting for admission. A skipped manifest is refreshed by a request
    /// past its lifetime once a slot is free.
    #[tokio::test]
    async fn manifest_refreshes_are_bounded_per_pod_and_skipped_past_the_bound() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-refresh-bound");
        let ledger = crate::publication::MemoryLedger::shared();
        let tags = ["a", "b", "c", "d", "e", "f", "g", "h"];
        assert!(tags.len() > MANIFEST_REFRESHES);
        let entities: Vec<String> = tags.iter().map(|t| cid_of(t)).collect();
        let holdings = holding(&entities.iter().map(String::as_str).collect::<Vec<_>>());
        let cache = pod(&dir, "a", &ledger, &holdings);
        let table = holdings.table();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let started = Arc::new(AtomicUsize::new(0));
        let fetch = {
            let (gate, started) = (gate.clone(), started.clone());
            move |key: String| -> Boxed {
                let (gate, started) = (gate.clone(), started.clone());
                Box::pin(async move {
                    if let Some(entity) = manifest_entity(&key) {
                        let file = format!("{entity}_mac");
                        return Ok(Upstream::Found(manifest_json(&[file.as_str()], Some(0))));
                    }
                    started.fetch_add(1, Ordering::SeqCst);
                    let _released = gate.acquire().await;
                    Ok(Upstream::Found(format!("bundle {key}").into_bytes()))
                })
            }
        };
        let manifests: Vec<String> = entities
            .iter()
            .map(|e| format!("manifest/{e}_mac.json"))
            .collect();
        for key in &manifests {
            let (_, source) = bytes_of(cache.serve(key, fetch.clone()).await.unwrap());
            assert_eq!(source, Source::Upstream, "{key} served at once");
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while started.load(Ordering::SeqCst) < MANIFEST_REFRESHES {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the bounded refreshes start");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(started.load(Ordering::SeqCst), MANIFEST_REFRESHES);
        assert_eq!(cache.refreshing.lock().len(), MANIFEST_REFRESHES);

        gate.add_permits(1 << 20);
        cache.refreshed().await;
        let kept: Vec<&String> = manifests.iter().filter(|key| table.has_row(key)).collect();
        assert_eq!(
            kept.len(),
            MANIFEST_REFRESHES,
            "only the refreshes run store"
        );

        let skipped = manifests.iter().find(|key| !table.has_row(key)).unwrap();
        expire(&cache, skipped);
        bytes_of(cache.serve(skipped, fetch.clone()).await.unwrap());
        cache.refreshed().await;
        assert!(table.has_row(skipped), "a later request refreshes it");
    }

    /// A pod whose view of the mount misses a published file (a stale
    /// negative lookup) still retires a denied entity's keys: the rows of
    /// its files are deleted, its manifest's becomes a tombstone, and a key
    /// already retired writes nothing more.
    #[tokio::test]
    async fn a_retirement_reaches_the_ledger_when_this_pod_misses_the_file() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-stale-retire");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("stale");
        let holdings = holding(&[entity.as_str()]);
        let a = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (a.published.clone().unwrap(), holdings.table());
        let lod = format!("LOD/1/{entity}_1_mac");
        let file = format!("v49/{entity}/scene.json");
        let manifest = format!("manifest/{entity}_mac.json");
        let origin: Origin = Default::default();
        for (key, body) in [
            (&lod, b"lod".to_vec()),
            (&file, b"scene".to_vec()),
            (&manifest, manifest_json(&["s_mac"], Some(0))),
            (&"v49/assets/s_mac".to_string(), b"s".to_vec()),
        ] {
            origin.lock().insert(key.clone(), body);
        }
        for key in [&lod, &file, &manifest] {
            bytes_of(a.serve(key, origin_fetch(&origin)).await.unwrap());
        }
        a.landed().await;
        a.refreshed().await;
        for key in [&lod, &file] {
            assert!(published.recorded(key).await.unwrap().is_some(), "{key}");
        }
        assert!(table.body(&manifest).await.unwrap().is_some());

        // Pod B shares the ledger and the table; its view of the mount is empty.
        let view = dir.0.join("view-b");
        std::fs::create_dir_all(&view).unwrap();
        let b = Arc::new(
            Cache::new(dir.0.join("b"), 0, Some(view), ledger.clone())
                .unwrap()
                .with_holdings(holdings.clone())
                .with_manifests(table.clone()),
        );
        holdings.denied.lock().insert(entity.clone());
        for key in [&lod, &file, &manifest] {
            assert!(matches!(
                b.serve(key, answering(failing)).await.unwrap(),
                Served::Miss
            ));
        }
        assert_eq!(ledger.read(ASSET_BUNDLES, &lod).await.unwrap(), None);
        assert_eq!(ledger.read(ASSET_BUNDLES, &file).await.unwrap(), None);
        assert_eq!(table.body(&manifest).await.unwrap(), None);
        assert!(table.has_row(&manifest), "the manifest is a tombstone");

        let writes = table.writes();
        assert!(matches!(
            a.serve(&manifest, answering(failing)).await.unwrap(),
            Served::Miss
        ));
        assert_eq!(
            table.writes(),
            writes,
            "a retired key writes no second tombstone"
        );
    }

    /// Waits, at most 10 s, until `done` holds.
    async fn until(done: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the condition holds in time");
    }

    /// A fetch over `origin` whose file reads (`v<n>/…`) wait for `gate`,
    /// counting them in `started`.
    fn gated(
        origin: &Origin,
        gate: &Arc<tokio::sync::Semaphore>,
        started: &Arc<AtomicUsize>,
    ) -> impl Fn(String) -> Boxed + Clone + Send + Sync + 'static {
        let (origin, gate, started) = (origin.clone(), gate.clone(), started.clone());
        move |key: String| -> Boxed {
            let (origin, gate, started) = (origin.clone(), gate.clone(), started.clone());
            Box::pin(async move {
                if !key.starts_with("manifest/") {
                    started.fetch_add(1, Ordering::SeqCst);
                    let _released = gate.acquire().await;
                }
                Ok(match origin.lock().get(&key) {
                    Some(body) => Upstream::Found(body.clone()),
                    None => Upstream::Gone,
                })
            })
        }
    }

    /// A manifest fetched again while its refresh runs waits for that run
    /// and is refreshed after it with the newest body. Its generation was
    /// read before the first run's write, so that write overtakes it and the
    /// first manifest stays until a request past the lifetime fetches the
    /// newer one at the row's generation.
    #[tokio::test]
    async fn a_manifest_fetched_during_its_refresh_waits_for_it_and_is_published_by_a_later_request()
     {
        let dir = crate::filecache::tests::tempdir("ab-cdn-refresh-queue");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("queued");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let key = format!("manifest/{entity}_mac.json");
        let (v1, v2) = (
            manifest_json(&["one_mac"], Some(0)),
            manifest_json(&["two_mac"], Some(0)),
        );
        let origin: Origin = Default::default();
        origin.lock().insert(key.clone(), v1.clone());
        origin
            .lock()
            .insert("v49/assets/one_mac".into(), b"one".to_vec());
        origin
            .lock()
            .insert("v49/assets/two_mac".into(), b"two".to_vec());
        let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
        let fetch = gated(&origin, &gate, &started);
        bytes_of(cache.serve(&key, fetch.clone()).await.unwrap());
        until(|| !(started.load(Ordering::SeqCst) == 0)).await;
        origin.lock().insert(key.clone(), v2.clone());
        expire(&cache, &key);
        let (got, _) = bytes_of(cache.serve(&key, fetch.clone()).await.unwrap());
        assert_eq!(got, v2);
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "no second run beside the first"
        );
        gate.add_permits(1 << 20);
        cache.refreshed().await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            2,
            "the waiting body ran after"
        );
        assert_eq!(
            table.body(&key).await.unwrap(),
            Some(v1),
            "overtaken by the first run"
        );
        assert!(published.contains("v49/assets/two_mac"));
        expire(&cache, &key);
        bytes_of(cache.serve(&key, fetch.clone()).await.unwrap());
        cache.refreshed().await;
        assert_eq!(table.body(&key).await.unwrap(), Some(v2));
    }

    /// A refresh whose file read fails stores no manifest; the fetched
    /// manifest is still served.
    #[tokio::test]
    async fn a_refresh_whose_file_read_fails_stores_no_manifest() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-refresh-fails");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("failing");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let key = format!("manifest/{entity}_mac.json");
        let body = manifest_json(&["f_mac"], Some(0));
        let fetch = {
            let (key, body) = (key.clone(), body.clone());
            move |asked: String| -> Boxed {
                let found = (asked == key).then(|| body.clone());
                Box::pin(async move {
                    match found {
                        Some(body) => Ok(Upstream::Found(body)),
                        None => Err(anyhow::anyhow!("upstream failed")),
                    }
                })
            }
        };
        let (got, source) = bytes_of(cache.serve(&key, fetch).await.unwrap());
        assert_eq!((got, source), (body, Source::Upstream));
        cache.refreshed().await;
        assert_eq!(holdings.table().writes(), 0);
    }

    /// A holding has three answers: held, not held (the denylist's answer is
    /// one), and unknown for a read that fails, times out or has no holdings
    /// to ask. An unknown answer is not reused.
    #[tokio::test(start_paused = true)]
    async fn a_holding_is_held_not_held_or_unknown_and_unknown_is_asked_again() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-holding-three-way");
        let ledger = crate::publication::MemoryLedger::shared();
        let (held, failed, late) = (cid_of("held"), cid_of("failed"), cid_of("late"));
        let holdings = holding(&[held.as_str(), failed.as_str(), late.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        assert_eq!(cache.holding(&held).await, Holding::Held);
        assert_eq!(cache.holding(&cid_of("stranger")).await, Holding::NotHeld);
        holdings.denied.lock().insert(held.clone());
        assert_eq!(cache.holding(&held).await, Holding::NotHeld);

        holdings.down.store(true, Ordering::SeqCst);
        assert_eq!(cache.holding(&failed).await, Holding::Unknown);
        holdings.down.store(false, Ordering::SeqCst);
        assert_eq!(cache.holding(&failed).await, Holding::Held);

        holdings.slow.store(true, Ordering::SeqCst);
        let started = tokio::time::Instant::now();
        assert_eq!(cache.holding(&late).await, Holding::Unknown);
        assert_eq!(started.elapsed(), STORE_READ_TIMEOUT);
        holdings.slow.store(false, Ordering::SeqCst);
        assert_eq!(cache.holding(&late).await, Holding::Held);

        let bare = Cache::new(dir.0.join("bare"), 0, Some(shared_dir(&dir)), ledger).unwrap();
        assert_eq!(bare.holding(&held).await, Holding::Unknown);
    }

    /// The stored keys of `entity`: a LOD, an entity file and a manifest.
    fn keys_of(entity: &str) -> [String; 3] {
        [
            format!("LOD/1/{entity}_1_mac"),
            format!("v49/{entity}/scene.json"),
            format!("manifest/{entity}_mac.json"),
        ]
    }

    /// The holding sweep retires the stored manifest and the published
    /// entity files and LODs of an entity the node no longer holds, and
    /// leaves the held entity's keys and the shared `assets/` bundle. It
    /// retires nothing while the catalogue is not ready or a read fails. A
    /// retired key is no 404: another pod streams it from the sources and
    /// stores nothing.
    #[tokio::test]
    async fn the_holding_sweep_retires_what_is_not_held_and_leaves_shared_bundles() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-holding-sweep");
        let ledger = crate::publication::MemoryLedger::shared();
        let (kept, left) = (cid_of("kept"), cid_of("left"));
        let holdings = holding(&[kept.as_str(), left.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let shared = "v49/assets/s_mac";
        let origin: Origin = Default::default();
        origin.lock().insert(shared.to_string(), b"s".to_vec());
        for entity in [&kept, &left] {
            let [lod, file, manifest] = keys_of(entity);
            origin.lock().extend([
                (lod, b"lod".to_vec()),
                (file, b"scene".to_vec()),
                (manifest, manifest_json(&["s_mac"], Some(0))),
            ]);
            for key in keys_of(entity) {
                bytes_of(cache.serve(&key, origin_fetch(&origin)).await.unwrap());
            }
        }
        cache.landed().await;
        cache.refreshed().await;
        let stored = |entity: &str| {
            let (published, table) = (published.clone(), table.clone());
            let [lod, file, manifest] = keys_of(entity);
            async move {
                (
                    published.recorded(&lod).await.unwrap().is_some() && published.contains(&lod),
                    published.recorded(&file).await.unwrap().is_some() && published.contains(&file),
                    table.body(&manifest).await.unwrap().is_some(),
                )
            }
        };
        assert_eq!(stored(&left).await, (true, true, true));

        holdings.held.lock().remove(&left);
        holdings.ready.store(false, Ordering::SeqCst);
        assert_eq!(
            cache.sweep_not_held().await.unwrap(),
            Swept {
                refused: true,
                ..Default::default()
            }
        );
        holdings.ready.store(true, Ordering::SeqCst);
        holdings.down.store(true, Ordering::SeqCst);
        assert!(cache.sweep_not_held().await.is_err());
        holdings.down.store(false, Ordering::SeqCst);
        assert_eq!(
            stored(&left).await,
            (true, true, true),
            "an unready catalogue and a failed read retire nothing"
        );

        assert_eq!(
            cache.sweep_not_held().await.unwrap(),
            Swept {
                manifests: 1,
                files: 2,
                ..Default::default()
            }
        );
        assert_eq!(stored(&left).await, (false, false, false));
        assert_eq!(stored(&kept).await, (true, true, true));
        assert!(published.contains(shared), "a shared bundle stays");
        assert_eq!(cache.sweep_not_held().await.unwrap(), Swept::default());

        let other = pod(&dir, "b", &ledger, &holdings);
        for key in keys_of(&left) {
            let (_, source) = bytes_of(other.serve(&key, origin_fetch(&origin)).await.unwrap());
            assert_eq!(source, Source::Upstream, "{key}");
        }
        other.landed().await;
        other.refreshed().await;
        assert_eq!(stored(&left).await, (false, false, false));
    }

    /// A pass retires at most its cap, manifests and files together, and the
    /// next pass goes on from what is left.
    #[tokio::test]
    async fn the_holding_sweep_stops_at_its_cap_and_the_next_pass_goes_on() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-holding-sweep-cap");
        let ledger = crate::publication::MemoryLedger::shared();
        let left = cid_of("left");
        let holdings = holding(&[]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        for platform in ["mac", "windows"] {
            let key = format!("manifest/{left}_{platform}.json");
            let body = manifest_json(&["s_mac"], Some(0));
            table
                .put(&key, &left, &body, None, Assets::default())
                .await
                .unwrap();
        }
        for n in 1..=5 {
            published
                .publish(
                    &format!("LOD/{n}/{left}_{n}_mac"),
                    Bytes::from_static(b"lod"),
                )
                .await
                .unwrap();
        }
        let pass = |manifests, files, capped| Swept {
            manifests,
            files,
            capped,
            ..Default::default()
        };
        let batch = HOLDING_SWEEP_BATCH;
        assert_eq!(cache.sweep(3, batch).await.unwrap(), pass(2, 1, true));
        assert_eq!(cache.sweep(3, batch).await.unwrap(), pass(0, 3, true));
        assert_eq!(cache.sweep(3, batch).await.unwrap(), pass(0, 1, false));
        assert_eq!(published.recorded_keys(None, 10).await.unwrap().len(), 0);
    }

    /// While the worlds catalogue cannot decide, an entity in neither
    /// catalogue is unknown: the sweep keeps its keys and retires only a
    /// denied entity's.
    #[tokio::test]
    async fn the_holding_sweep_retires_only_denied_entities_while_worlds_cannot_decide() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-holding-sweep-worlds");
        let ledger = crate::publication::MemoryLedger::shared();
        let (absent, denied) = (cid_of("absent"), cid_of("denied"));
        let holdings = holding(&[]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let body = manifest_json(&["s_mac"], Some(0));
        for entity in [&absent, &denied] {
            let [lod, file, manifest] = keys_of(entity);
            for key in [&lod, &file] {
                published
                    .publish(key, Bytes::from_static(b"body"))
                    .await
                    .unwrap();
            }
            table
                .put(&manifest, entity, &body, None, Assets::default())
                .await
                .unwrap();
        }
        holdings.denied.lock().insert(denied.clone());
        holdings.worlds_down.store(true, Ordering::SeqCst);
        assert_eq!(
            cache.sweep_not_held().await.unwrap(),
            Swept {
                manifests: 1,
                files: 2,
                worlds_unknown: Some("no world scene"),
                left_manifests: 1,
                left_files: 2,
                ..Default::default()
            }
        );
        for key in keys_of(&absent) {
            if manifest_entity(&key).is_some() {
                assert!(table.body(&key).await.unwrap().is_some(), "{key}");
            } else {
                assert!(published.contains(&key), "{key}");
            }
        }
        holdings.worlds_down.store(false, Ordering::SeqCst);
        assert_eq!(
            cache.sweep_not_held().await.unwrap(),
            Swept {
                manifests: 1,
                files: 2,
                ..Default::default()
            }
        );
    }

    /// The file walk goes on past one batch: the keys after the first batch
    /// are reached, a batch naming no entity does not end it, the cap can
    /// fall inside a batch, and a manifest is judged by its row's entity.
    #[tokio::test]
    async fn the_holding_sweep_walks_the_ledger_past_one_batch() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-holding-sweep-walk");
        let ledger = crate::publication::MemoryLedger::shared();
        let (kept, left) = (cid_of("kept"), cid_of("left"));
        let holdings = holding(&[kept.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        // In key order, two to a batch: four LODs, two shared bundles, two scene files.
        let mut keys: Vec<String> = (1..=4).map(|n| format!("LOD/{n}/{left}_{n}_mac")).collect();
        keys.extend([
            "v49/assets/a_mac".to_string(),
            "v49/assets/b_mac".to_string(),
        ]);
        keys.extend([&kept, &left].map(|entity| format!("v49/{entity}/scene.json")));
        for key in &keys {
            published
                .publish(key, Bytes::from_static(b"body"))
                .await
                .unwrap();
        }
        assert_eq!(published.recorded_keys(None, 10).await.unwrap(), keys);
        // The key names one entity, the row another: the row decides.
        let body = manifest_json(&["a_mac"], Some(0));
        let [_, _, of_left] = keys_of(&left);
        let [_, _, of_kept] = keys_of(&kept);
        table
            .put(&of_left, &kept, &body, None, Assets::default())
            .await
            .unwrap();
        table
            .put(&of_kept, &left, &body, None, Assets::default())
            .await
            .unwrap();

        assert_eq!(
            cache.sweep(4, 2).await.unwrap(),
            Swept {
                manifests: 1,
                files: 3,
                capped: true,
                ..Default::default()
            },
            "the cap falls inside the second batch"
        );
        assert!(table.body(&of_left).await.unwrap().is_some());
        assert!(table.body(&of_kept).await.unwrap().is_none());
        assert_eq!(
            published.recorded_keys(None, 10).await.unwrap(),
            keys[3..],
            "the first three keys in order"
        );
        assert_eq!(
            cache.sweep(10, 2).await.unwrap(),
            Swept {
                files: 2,
                ..Default::default()
            },
            "the last LOD and the scene file two batches later"
        );
        assert_eq!(
            published.recorded_keys(None, 10).await.unwrap(),
            keys[4..7],
            "the shared bundles and the held entity's file stay"
        );
    }

    /// A first publication racing a denial stores nothing: the denial is
    /// asked before each listed file is fetched, so the entity's own file is
    /// never read, and no manifest row is written.
    #[tokio::test]
    async fn a_first_publication_racing_a_denial_stores_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denial-race");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("racing");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let [_, _, key] = keys_of(&entity);
        let own = format!("v49/{entity}/own_mac");
        let origin: Origin = Default::default();
        origin.lock().insert(own.clone(), b"own".to_vec());
        let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
        let refresh = {
            let (published, table, holdings) = (published.clone(), table.clone(), holdings.clone());
            let fetch = found_only(gated(&origin, &gate, &started));
            let key = key.clone();
            tokio::spawn(async move {
                refresh_manifest(
                    &published,
                    &*table,
                    &key,
                    &manifest_json(&["own_mac"], Some(0)),
                    None,
                    fetch,
                    |entity| holdings.denied(entity),
                    || async { Ok(true) },
                )
                .await
                .unwrap()
            })
        };
        until(|| started.load(Ordering::SeqCst) == 1).await;
        holdings.denied.lock().insert(entity.clone());
        gate.add_permits(8);
        assert_eq!(refresh.await.unwrap(), Err(DENIED_MEANWHILE));
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "the own file is not read"
        );
        assert_eq!(table.writes(), 0);
        assert!(!table.has_row(&key));
        assert!(!published.contains(&own));
        assert!(published.recorded(&own).await.unwrap().is_none());
    }

    /// A denial that arrives while the entity's own file is being placed
    /// retires that file again, and no manifest row is written.
    #[tokio::test]
    async fn a_file_placed_as_its_entity_is_denied_is_retired_again() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denial-placed");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("placed");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let [_, _, key] = keys_of(&entity);
        let own = format!("v49/{entity}/own_mac");
        let origin: Origin = Default::default();
        origin.lock().insert(own.clone(), b"own".to_vec());
        // Asked before each of the two fetches and after the second: denied from the fourth.
        let asked = AtomicUsize::new(0);
        assert_eq!(
            refresh_manifest(
                &published,
                &*table,
                &key,
                &manifest_json(&["own_mac"], Some(0)),
                None,
                found_only(origin_fetch(&origin)),
                |_| asked.fetch_add(1, Ordering::SeqCst) >= 3,
                || async { Ok(true) },
            )
            .await
            .unwrap(),
            Err(DENIED_MEANWHILE)
        );
        assert_eq!(asked.load(Ordering::SeqCst), 4);
        assert!(!published.contains(&own));
        assert!(published.recorded(&own).await.unwrap().is_none());
        assert_eq!(table.writes(), 0);
    }

    /// An entity file whose entity is denied while its body is fetched is
    /// served to the request that was already past the check and not
    /// published.
    #[tokio::test]
    async fn an_entity_file_fetched_across_a_denial_is_not_published() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denial-landing");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("landing");
        let holdings = holding(&[entity.as_str()]);
        let cache = Arc::new(pod(&dir, "a", &ledger, &holdings));
        let [_, file, _] = keys_of(&entity);
        let origin: Origin = Default::default();
        origin.lock().insert(file.clone(), b"scene".to_vec());
        let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
        let request = {
            let (cache, file) = (cache.clone(), file.clone());
            let fetch = gated(&origin, &gate, &started);
            tokio::spawn(async move { cache.serve(&file, fetch).await.unwrap() })
        };
        until(|| started.load(Ordering::SeqCst) == 1).await;
        holdings.denied.lock().insert(entity.clone());
        gate.add_permits(8);
        assert_eq!(bytes_of(request.await.unwrap()).0, b"scene");
        cache.landed().await;
        let published = cache.published.clone().unwrap();
        assert!(!published.contains(&file));
        assert!(published.recorded(&file).await.unwrap().is_none());
        assert!(matches!(
            cache.serve(&file, origin_fetch(&origin)).await.unwrap(),
            Served::Miss
        ));
    }

    /// A denied manifest with no row keeps no retirement claim: a write that
    /// was in flight and lands afterwards is retired by the next request,
    /// within the same minute.
    #[tokio::test]
    async fn a_denied_manifest_written_after_a_request_is_retired_by_the_next() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denial-claim");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("claimed");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let table = holdings.table();
        let [_, _, key] = keys_of(&entity);
        holdings.denied.lock().insert(entity.clone());
        let served = cache.serve(&key, answering(gone)).await.unwrap();
        assert!(matches!(served, Served::Miss));
        assert!(!table.has_row(&key));
        let body = manifest_json(&["a_mac"], Some(0));
        assert_eq!(
            table
                .put(&key, &entity, &body, None, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );
        let served = cache.serve(&key, answering(gone)).await.unwrap();
        assert!(matches!(served, Served::Miss));
        assert!(table.body(&key).await.unwrap().is_none(), "retired");
        assert!(table.has_row(&key), "a tombstone");
    }

    /// A fetch of the manifest `key` over `origin` that waits for `gate`,
    /// counting its reads in `started`.
    fn gated_manifest(
        origin: &Origin,
        gate: &Arc<tokio::sync::Semaphore>,
        started: &Arc<AtomicUsize>,
    ) -> impl Fn(String) -> Boxed + Clone + Send + Sync + 'static {
        let (origin, gate, started) = (origin.clone(), gate.clone(), started.clone());
        move |key: String| -> Boxed {
            let (origin, gate, started) = (origin.clone(), gate.clone(), started.clone());
            Box::pin(async move {
                started.fetch_add(1, Ordering::SeqCst);
                let _released = gate.acquire().await;
                Ok(match origin.lock().get(&key) {
                    Some(body) => Upstream::Found(body.clone()),
                    None => Upstream::Gone,
                })
            })
        }
    }

    /// Concurrent requests for a cold manifest share one fetch, which runs
    /// on when the request that started it goes away: those that waited are
    /// served its body.
    #[tokio::test]
    async fn a_cold_manifest_is_fetched_once_though_its_first_request_leaves() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-single-flight");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&[]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let [_, _, key] = keys_of(&cid_of("flight"));
        let body = manifest_json(&["a_mac"], Some(0));
        let origin: Origin = Default::default();
        origin.lock().insert(key.clone(), body.clone());
        let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
        let request = || {
            let (cache, key) = (cache.clone(), key.clone());
            let fetch = gated_manifest(&origin, &gate, &started);
            tokio::spawn(async move { cache.serve(&key, fetch).await })
        };
        let first = request();
        until(|| started.load(Ordering::SeqCst) == 1).await;
        let waiting: Vec<_> = (0..8).map(|_| request()).collect();
        until(|| waiters(&cache, &key) == 8).await;

        // The first request's client goes away mid-fetch: the fetch goes on.
        first.abort();
        assert!(first.await.is_err_and(|e| e.is_cancelled()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.add_permits(1);
        for request in waiting {
            let (got, _) = bytes_of(request.await.unwrap().unwrap());
            assert_eq!(got, body);
        }
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "one fetch served them all"
        );
        assert!(
            cache.flights.keys.lock().is_empty(),
            "no turn is left behind"
        );
        // With no request left at all, the turn still ends and keeps its copy.
        let [_, _, lone] = keys_of(&cid_of("lone"));
        origin.lock().insert(lone.clone(), body.clone());
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let only = {
            let (cache, key) = (cache.clone(), lone.clone());
            let fetch = gated_manifest(&origin, &gate, &started);
            tokio::spawn(async move { cache.serve(&key, fetch).await })
        };
        until(|| started.load(Ordering::SeqCst) == 2).await;
        only.abort();
        assert!(only.await.is_err_and(|e| e.is_cancelled()));
        gate.add_permits(1);
        until(|| cache.flights.keys.lock().is_empty()).await;
        let (got, source) = bytes_of(cache.serve(&lone, answering(failing)).await.unwrap());
        assert_eq!((got, source), (body, Source::Store));
    }

    /// The requests waiting for `key`'s turn beside the one that started it.
    fn waiters(cache: &Cache, key: &str) -> usize {
        let keys = cache.flights.keys.lock();
        keys.get(key)
            .map_or(0, |flight| flight.waiting.load(Ordering::SeqCst))
    }

    /// A fetch that counts itself in `started`, waits for `gate` and then
    /// answers `answer`.
    fn gated_answer(
        gate: &Arc<tokio::sync::Semaphore>,
        started: &Arc<AtomicUsize>,
        answer: fn() -> anyhow::Result<Upstream>,
    ) -> impl Fn(String) -> Boxed + Clone + Send + Sync + 'static {
        let (gate, started) = (gate.clone(), started.clone());
        move |_| -> Boxed {
            let (gate, started) = (gate.clone(), started.clone());
            Box::pin(async move {
                started.fetch_add(1, Ordering::SeqCst);
                let _released = gate.acquire().await;
                answer()
            })
        }
    }

    fn busy() -> anyhow::Result<Upstream> {
        Err(UpstreamBusy.into())
    }

    fn large() -> anyhow::Result<Upstream> {
        Ok(Upstream::Found(vec![7; REWRITTEN_MEM_BYTES + 1]))
    }

    /// A turn that fails answers every request that waited for it with its
    /// failure, a busy upstream as busy, after one fetch; nothing of it is
    /// remembered, so the next request starts a turn of its own.
    #[tokio::test]
    async fn a_failed_turn_answers_every_waiter_with_its_failure_after_one_fetch() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-failed-flight");
        let ledger = crate::publication::MemoryLedger::shared();
        let cache = pod(&dir, "a", &ledger, &holding(&[]));
        for (tag, answer, is_busy) in [("fails", failing as fn() -> _, false), ("busy", busy, true)]
        {
            let [_, _, key] = keys_of(&cid_of(tag));
            let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
            let requests: Vec<_> = (0..6)
                .map(|_| {
                    let (cache, key) = (cache.clone(), key.clone());
                    let fetch = gated_answer(&gate, &started, answer);
                    tokio::spawn(async move { cache.serve(&key, fetch).await })
                })
                .collect();
            until(|| waiters(&cache, &key) == 5).await;
            gate.add_permits(1);
            for request in requests {
                let Err(error) = request.await.unwrap() else {
                    panic!("a failed turn served {tag}");
                };
                assert_eq!(error.is::<UpstreamBusy>(), is_busy, "{error:#}");
                if !is_busy {
                    assert!(format!("{error:#}").contains("upstream disabled"));
                }
            }
            assert_eq!(started.load(Ordering::SeqCst), 1, "{tag}: one fetch");
            assert!(cache.flights.keys.lock().is_empty());
            let again = cache.serve(&key, gated_answer(&gate, &started, answer));
            gate.add_permits(1);
            assert!(again.await.is_err());
            assert_eq!(started.load(Ordering::SeqCst), 2, "{tag}: a new turn");
        }
    }

    /// A body larger than this pod keeps is handed to the requests that
    /// waited for its turn; only a later request fetches it again.
    #[tokio::test]
    async fn a_body_too_large_to_keep_is_shared_with_the_waiters_of_its_turn() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-large-flight");
        let ledger = crate::publication::MemoryLedger::shared();
        let cache = pod(&dir, "a", &ledger, &holding(&[]));
        let [_, _, key] = keys_of(&cid_of("large"));
        let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
        let requests: Vec<_> = (0..4)
            .map(|_| {
                let (cache, key) = (cache.clone(), key.clone());
                let fetch = gated_answer(&gate, &started, large);
                tokio::spawn(async move { cache.serve(&key, fetch).await })
            })
            .collect();
        until(|| waiters(&cache, &key) == 3).await;
        gate.add_permits(1);
        for request in requests {
            let (got, _) = bytes_of(request.await.unwrap().unwrap());
            assert_eq!(got.len(), REWRITTEN_MEM_BYTES + 1);
        }
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert!(cache.rewritten.within(&key, Duration::MAX).is_none());
    }

    /// A request that joins a running turn waits at most the flight wait and
    /// then answers busy (the route's 503), and one past the waiters a turn
    /// admits answers busy at once; the turn goes on for the rest.
    #[tokio::test]
    async fn a_waiter_past_its_deadline_or_the_waiter_cap_answers_busy() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-flight-bounds");
        let ledger = crate::publication::MemoryLedger::shared();
        let holdings = holding(&[]);
        let cache = Arc::new(
            Cache::new(dir.0.join("a"), 0, Some(shared_dir(&dir)), ledger.clone())
                .unwrap()
                .with_holdings(holdings.clone())
                .with_manifests(holdings.table())
                .with_flight_wait(Duration::from_millis(100)),
        );
        let [_, _, key] = keys_of(&cid_of("slow"));
        let body = manifest_json(&["a_mac"], Some(0));
        let origin: Origin = Default::default();
        origin.lock().insert(key.clone(), body.clone());
        let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
        let request = |cache: &Arc<Cache>| {
            let (cache, key) = (cache.clone(), key.clone());
            let fetch = gated_manifest(&origin, &gate, &started);
            tokio::spawn(async move { cache.serve(&key, fetch).await })
        };
        let first = request(&cache);
        until(|| started.load(Ordering::SeqCst) == 1).await;
        let late = request(&cache).await.unwrap();
        assert!(late.is_err_and(|e| e.is::<UpstreamBusy>()), "the deadline");
        assert_eq!(
            waiters(&cache, &key),
            0,
            "a waiter that left is not counted"
        );

        // Past the cap a request is not admitted, whatever the deadline.
        let patient = Arc::new(
            Cache::new(dir.0.join("b"), 0, Some(shared_dir(&dir)), ledger)
                .unwrap()
                .with_holdings(holdings.clone())
                .with_manifests(holdings.table()),
        );
        let (leader, reads) = (request(&patient), started.load(Ordering::SeqCst));
        until(|| started.load(Ordering::SeqCst) == reads + 1).await;
        let waiting: Vec<_> = (0..FLIGHT_WAITERS).map(|_| request(&patient)).collect();
        until(|| waiters(&patient, &key) == FLIGHT_WAITERS).await;
        let excess = request(&patient).await.unwrap();
        assert!(excess.is_err_and(|e| e.is::<UpstreamBusy>()), "the cap");
        assert_eq!(waiters(&patient, &key), FLIGHT_WAITERS);

        gate.add_permits(2);
        for request in waiting.into_iter().chain([first, leader]) {
            let (got, _) = bytes_of(request.await.unwrap().unwrap());
            assert_eq!(got, body);
        }
        assert_eq!(started.load(Ordering::SeqCst), reads + 1);
    }

    /// A request that waited through a denial of its entity answers a miss,
    /// not the body its turn fetched.
    #[tokio::test]
    async fn a_waiter_whose_entity_is_denied_during_its_wait_answers_a_miss() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-flight-denied");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("deniedlate");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let [_, _, key] = keys_of(&entity);
        let origin: Origin = Default::default();
        origin
            .lock()
            .insert(key.clone(), manifest_json(&["a_mac"], Some(1)));
        let (gate, started) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::default());
        let requests: Vec<_> = (0..3)
            .map(|_| {
                let (cache, key) = (cache.clone(), key.clone());
                let fetch = gated_manifest(&origin, &gate, &started);
                tokio::spawn(async move { cache.serve(&key, fetch).await })
            })
            .collect();
        until(|| waiters(&cache, &key) == 2).await;
        holdings.denied.lock().insert(entity.clone());
        gate.add_permits(1);
        for request in requests {
            assert!(matches!(request.await.unwrap().unwrap(), Served::Miss));
        }
        assert!(cache.rewritten.within(&key, Duration::MAX).is_none());
    }

    /// A noted miss still reads a manifest's row: one written since is
    /// served without asking the sources and clears the note.
    #[tokio::test]
    async fn a_manifest_stored_after_its_miss_was_noted_is_served_from_its_row() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-gone-row");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("converted");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let [_, _, key] = keys_of(&entity);
        let (origin, reads): (Origin, Arc<AtomicUsize>) = Default::default();
        let served = cache.serve(&key, counted_origin(&origin, &reads)).await;
        assert!(matches!(served.unwrap(), Served::Miss));
        assert!(cache.gone.noted(&key, REWRITTEN_KEY_LIFETIME));
        // The conversion job, or another replica, writes the row.
        let body = manifest_json(&["a_mac"], Some(0));
        let table = holdings.table();
        table
            .put(&key, &entity, &body, None, Assets::default())
            .await
            .unwrap();
        let (got, source) = bytes_of(
            cache
                .serve(&key, counted_origin(&origin, &reads))
                .await
                .unwrap(),
        );
        assert_eq!((got, source), (body, Source::Published));
        assert_eq!(reads.load(Ordering::SeqCst), 1, "the sources are spared");
        assert!(!cache.gone.noted(&key, REWRITTEN_KEY_LIFETIME));
    }

    /// Only a manifest key is remembered as gone: a key that merely starts
    /// like one, a reuse record and a key past the length bound ask the
    /// sources every time and leave nothing in memory.
    #[tokio::test]
    async fn only_manifest_keys_are_remembered_as_gone() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-gone-shape");
        let ledger = crate::publication::MemoryLedger::shared();
        let cache = pod(&dir, "a", &ledger, &holding(&[]));
        let entity = cid_of("shape");
        let junk = [
            format!("manifest/{}", "x".repeat(4096)),
            format!("manifest/{entity}_plan9.json"),
            "manifest/not-a-cid_mac.json".to_string(),
            format!("LOD/lod-reuse/{}", "y".repeat(4096)),
            format!("LOD/lod-reuse/{entity}"),
        ];
        let (origin, reads): (Origin, Arc<AtomicUsize>) = Default::default();
        for key in &junk {
            for _ in 0..2 {
                let served = cache.serve(key, counted_origin(&origin, &reads)).await;
                assert!(matches!(served.unwrap(), Served::Miss), "{key}");
            }
        }
        assert_eq!(reads.load(Ordering::SeqCst), junk.len() * 2);
        assert!(cache.gone.entries.lock().is_empty());
        let [_, _, manifest] = keys_of(&entity);
        assert!(manifest.len() <= GONE_KEY_BYTES);
        for _ in 0..2 {
            let served = cache
                .serve(&manifest, counted_origin(&origin, &reads))
                .await;
            assert!(matches!(served.unwrap(), Served::Miss));
        }
        assert_eq!(reads.load(Ordering::SeqCst), junk.len() * 2 + 1);
        assert_eq!(cache.gone.entries.lock().len(), 1);
    }

    /// A manifest the sources answer gone for, with no stored row, is a miss
    /// that asks nothing again for its lifetime.
    #[tokio::test]
    async fn a_manifest_gone_everywhere_is_remembered_as_a_miss_for_its_lifetime() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-gone-memory");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("gone");
        let holdings = holding(&[entity.as_str()]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let [_, _, key] = keys_of(&entity);
        let (origin, reads): (Origin, Arc<AtomicUsize>) = Default::default();
        for _ in 0..3 {
            let served = cache.serve(&key, counted_origin(&origin, &reads)).await;
            assert!(matches!(served.unwrap(), Served::Miss));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        // A gone answer beside an unread table is not remembered: the row may be there.
        let down = Arc::new(
            Cache::new(dir.0.join("down"), 0, Some(shared_dir(&dir)), ledger)
                .unwrap()
                .with_holdings(holdings.clone())
                .with_manifests(Arc::new(crate::publication::manifests::DownManifests)),
        );
        for _ in 0..2 {
            let served = down.serve(&key, counted_origin(&origin, &reads)).await;
            assert!(matches!(served.unwrap(), Served::Miss));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        // A failure is not remembered, and neither is an answer past the lifetime.
        expire(&cache, &key);
        assert!(cache.serve(&key, answering(failing)).await.is_err());
        let body = manifest_json(&["a_mac"], Some(0));
        origin.lock().insert(key.clone(), body.clone());
        let (got, source) = bytes_of(
            cache
                .serve(&key, counted_origin(&origin, &reads))
                .await
                .unwrap(),
        );
        assert_eq!((got, source), (body, Source::Upstream));
    }

    /// With request storing off the route only reads: what is stored is
    /// served, the rest is streamed, and a request writes neither the mount
    /// nor the manifest table, a denied entity's 404 included.
    #[tokio::test]
    async fn with_request_storing_off_a_request_writes_nothing() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-read-through");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("readonly");
        let holdings = holding(&[entity.as_str()]);
        let storing = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (storing.published.clone().unwrap(), holdings.table());
        let [lod, file, manifest] = keys_of(&entity);
        let other_manifest = format!("manifest/{entity}_windows.json");
        let other_lod = format!("LOD/2/{entity}_2_mac");
        let origin: Origin = Default::default();
        origin.lock().extend([
            (lod.clone(), b"lod".to_vec()),
            (other_lod.clone(), b"lod2".to_vec()),
            (file.clone(), b"scene".to_vec()),
            (manifest.clone(), manifest_json(&["s_mac"], Some(0))),
            (other_manifest.clone(), manifest_json(&["s_mac"], Some(0))),
            ("v49/assets/s_mac".to_string(), b"s".to_vec()),
        ]);
        for key in [&lod, &manifest] {
            bytes_of(storing.serve(key, origin_fetch(&origin)).await.unwrap());
        }
        storing.landed().await;
        storing.refreshed().await;
        let (writes, rows) = (
            table.writes(),
            published.recorded_keys(None, 100).await.unwrap(),
        );

        let reading = Arc::new(
            Cache::new(dir.0.join("b"), 0, Some(shared_dir(&dir)), ledger.clone())
                .unwrap()
                .with_holdings(holdings.clone())
                .with_manifests(holdings.table())
                .with_request_storing(false),
        );
        for key in [&lod, &manifest] {
            let (_, source) = bytes_of(reading.serve(key, answering(failing)).await.unwrap());
            assert_eq!(source, Source::Published, "{key}");
        }
        for key in [&other_lod, &file, &other_manifest] {
            let (_, source) = bytes_of(reading.serve(key, origin_fetch(&origin)).await.unwrap());
            assert_eq!(source, Source::Upstream, "{key}");
        }
        reading.landed().await;
        reading.refreshed().await;
        holdings.denied.lock().insert(entity.clone());
        for key in [&lod, &manifest, &file] {
            assert!(matches!(
                reading.serve(key, origin_fetch(&origin)).await.unwrap(),
                Served::Miss
            ));
        }
        assert_eq!(table.writes(), writes);
        assert_eq!(published.recorded_keys(None, 100).await.unwrap(), rows);
        assert!(published.contains(&lod));
        assert!(!published.contains(&other_lod) && !published.contains(&file));
        assert!(table.body(&manifest).await.unwrap().is_some());
    }

    /// With the database down (holdings, ledger and manifest table), a
    /// request is served from the sources and, when they fail too, from this
    /// pod's memory; nothing is stored.
    #[tokio::test]
    async fn a_database_outage_serves_from_the_sources_and_memory() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-db-outage");
        let ledger: Arc<dyn Ledger> = Arc::new(crate::publication::DownLedger);
        let entity = cid_of("outage");
        let holdings = holding(&[entity.as_str()]);
        holdings.down.store(true, Ordering::SeqCst);
        let cache = Arc::new(
            Cache::new(dir.0.join("a"), 0, Some(shared_dir(&dir)), ledger)
                .unwrap()
                .with_holdings(holdings.clone())
                .with_manifests(Arc::new(crate::publication::manifests::DownManifests)),
        );
        let [lod, file, manifest] = keys_of(&entity);
        let origin: Origin = Default::default();
        origin.lock().extend([
            (lod.clone(), b"lod".to_vec()),
            (file.clone(), b"scene".to_vec()),
            (manifest.clone(), manifest_json(&["s_mac"], Some(0))),
            ("v49/assets/s_mac".to_string(), b"s".to_vec()),
        ]);
        for key in [&lod, &file, &manifest] {
            let (body, source) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
            assert_eq!(
                (body, source),
                (origin.lock()[key].clone(), Source::Upstream)
            );
        }
        expire(&cache, &manifest);
        for key in [&lod, &file, &manifest] {
            let (body, _) = bytes_of(cache.serve(key, answering(failing)).await.unwrap());
            assert_eq!(body, origin.lock()[key], "{key} from memory");
        }

        // The catalogue answers again while the stores stay down: still served.
        holdings.down.store(false, Ordering::SeqCst);
        expire(&cache, &manifest);
        for key in [&lod, &file, &manifest] {
            let (body, _) = bytes_of(cache.serve(key, origin_fetch(&origin)).await.unwrap());
            assert_eq!(body, origin.lock()[key], "{key}");
        }
        cache.landed().await;
        cache.refreshed().await;
        let published = cache.published.clone().unwrap();
        assert!(!published.contains(&lod) && !published.contains(&file));
    }

    /// A denied entity's manifest retires on request with its own files and
    /// the shared bundle only it listed; a bundle another live manifest
    /// lists stays and is served. A manifest retired because its entity is
    /// merely not held leaves its bundles, and the sweep retires nothing
    /// more of them.
    #[tokio::test]
    async fn a_denial_retires_the_shared_bundles_only_its_manifest_listed() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-denied-bundles");
        let ledger = crate::publication::MemoryLedger::shared();
        let (denied, kept, gone) = (cid_of("denied"), cid_of("kept"), cid_of("gone"));
        let holdings = holding(&[&denied, &kept, &gone]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let (only, common, lonely) = (
            "v49/assets/only_mac",
            "v49/assets/common_mac",
            "v49/assets/lonely_mac",
        );
        let origin: Origin = Default::default();
        for key in [only, common, lonely] {
            origin
                .lock()
                .insert(key.to_string(), key.as_bytes().to_vec());
        }
        let own = format!("v49/{denied}/scene.json");
        origin.lock().insert(own.clone(), b"scene".to_vec());
        for (entity, files) in [
            (&denied, &["only_mac", "common_mac"][..]),
            (&kept, &["common_mac"][..]),
            (&gone, &["lonely_mac"][..]),
        ] {
            let key = format!("manifest/{entity}_mac.json");
            let body = manifest_json(files, Some(0));
            origin.lock().insert(key.clone(), body.clone());
            bytes_of(cache.serve(&key, origin_fetch(&origin)).await.unwrap());
            wait_stored(&*table, &key, &body).await;
        }
        bytes_of(cache.serve(&own, origin_fetch(&origin)).await.unwrap());
        cache.landed().await;
        for key in [only, common, lonely, own.as_str()] {
            assert!(published.contains(key), "{key}");
        }
        let denied_key = format!("manifest/{denied}_mac.json");
        assert_eq!(
            table.list(&denied_key).unwrap(),
            [only.to_string(), common.to_string()],
            "the row lists its shared bundles"
        );

        holdings.denied.lock().insert(denied.clone());
        for key in [denied_key.as_str(), own.as_str()] {
            assert!(matches!(
                cache.serve(key, origin_fetch(&origin)).await.unwrap(),
                Served::Miss
            ));
        }
        assert!(crate::shared::test_wait::until(async || !published.contains(only)).await);
        assert!(!published.contains(&own), "its own file");
        assert_eq!(table.body(&denied_key).await.unwrap(), None, "a tombstone");
        assert!(published.contains(common), "another live manifest lists it");
        let (bytes, source) = bytes_of(cache.serve(common, answering(failing)).await.unwrap());
        assert_eq!(
            (bytes.as_slice(), source),
            (common.as_bytes(), Source::Published)
        );

        // Merely not held: the manifest goes, its bundle stays; the sweep
        // re-reads the denied tombstone's list and finds nothing more.
        holdings.held.lock().remove(&gone);
        let swept = cache.sweep_not_held().await.unwrap();
        assert_eq!((swept.manifests, swept.assets), (1, 0), "{swept:?}");
        assert!(published.contains(lonely));
        assert!(published.contains(common));
        assert_eq!(table.list(&format!("manifest/{gone}_mac.json")), None);
    }

    /// A shared bundle on the mount with no ledger row is adopted, so the
    /// manifest listing it is stored, not refused on every refresh.
    #[tokio::test]
    async fn a_manifest_relying_on_an_unrecorded_shared_bundle_adopts_it_and_is_stored() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-unrecorded-bundle");
        let ledger = crate::publication::MemoryLedger::shared();
        let entity = cid_of("unrecorded");
        let holdings = holding(&[&entity]);
        let cache = pod(&dir, "a", &ledger, &holdings);
        let (published, table) = (cache.published.clone().unwrap(), holdings.table());
        let bundle = "v49/assets/unrecorded_mac";
        let path = published.path(bundle).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bundle.as_bytes()).unwrap();
        assert!(published.recorded(bundle).await.unwrap().is_none());

        let origin: Origin = Default::default();
        let key = format!("manifest/{entity}_mac.json");
        let body = manifest_json(&["unrecorded_mac"], Some(0));
        origin.lock().insert(key.clone(), body.clone());
        bytes_of(cache.serve(&key, origin_fetch(&origin)).await.unwrap());
        wait_stored(&*table, &key, &body).await;
        assert!(published.recorded(bundle).await.unwrap().is_some());
        assert_eq!(table.list(&key).unwrap(), [bundle.to_string()]);
    }

    /// On Postgres the sweep's denylist leg retires a denied manifest and the
    /// shared bundle only it listed, keeps the one a live manifest lists and
    /// the one of an entity merely not held, and does the same again from the
    /// tombstone's list on its next pass, retiring a bundle published after.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_postgres_sweep_retires_a_denied_manifests_unlisted_bundles() {
        use crate::publication::manifests::PgManifests;
        let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
            crate::publication::no_test_database();
            return;
        };
        let dir = crate::filecache::tests::tempdir("ab-cdn-denied-bundles-pg");
        let sync = Arc::new(crate::content::SyncStatus::default());
        sync.set_state(crate::content::SyncState::Syncing);
        let cache = Cache::new(
            dir.0.join("a"),
            0,
            Some(shared_dir(&dir)),
            Arc::new(crate::publication::PgLedger::new(pool.clone())),
        )
        .unwrap()
        .with_holdings(Arc::new(
            NodeHoldings::new(pool.clone(), Arc::new(crate::content::Denylist::default()))
                .with_sync(sync),
        ))
        .with_manifests(Arc::new(PgManifests::new(pool.clone())));
        let (published, table) = (
            cache.published.clone().unwrap(),
            PgManifests::new(pool.clone()),
        );
        let (denied, kept, gone) = (cid_of("denied"), cid_of("kept"), cid_of("gone"));
        for (id, entity) in [(1, &denied), (2, &kept)] {
            sqlx::query(
                "INSERT INTO content.deployments \
                   (id, deployer_address, version, entity_type, entity_id, entity_timestamp, \
                    entity_pointers, local_timestamp, auth_chain, deleter_deployment) \
                 VALUES ($1, '0xaa', 'v3', 'scene', $2, now(), ARRAY['0,0'], now(), '[]', NULL)",
            )
            .bind(id)
            .bind(entity)
            .execute(&pool)
            .await
            .unwrap();
        }
        // A world scene of another entity: the worlds catalogue decides.
        sqlx::query("INSERT INTO worlds.worlds (name, blocked_since) VALUES ('w.dcl.eth', NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes \
               (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ('w.dcl.eth', $1, '[]', '{}', '0xaa', ARRAY['0,0'], 1)",
        )
        .bind(cid_of("world"))
        .execute(&pool)
        .await
        .unwrap();
        let (only, common, lonely) = (
            "v49/assets/only_mac",
            "v49/assets/common_mac",
            "v49/assets/lonely_mac",
        );
        for key in [only, common, lonely] {
            published
                .publish(key, Bytes::from_static(b"b"))
                .await
                .unwrap();
        }
        for (entity, listed) in [
            (&denied, vec![only.to_string(), common.to_string()]),
            (&kept, vec![common.to_string()]),
            (&gone, vec![lonely.to_string()]),
        ] {
            let body = manifest_json(&["x_mac"], Some(0));
            let assets = Assets {
                listed: &listed,
                relied: &listed,
            };
            assert_eq!(
                table
                    .put(
                        &format!("manifest/{entity}_mac.json"),
                        entity,
                        &body,
                        None,
                        assets
                    )
                    .await
                    .unwrap(),
                Put::Written
            );
        }
        assert_eq!(
            table
                .unlisted(&[only.to_string(), "v49/assets/none_mac".to_string()])
                .await
                .unwrap(),
            ["v49/assets/none_mac"]
        );
        sqlx::query("INSERT INTO content.denylist (id, added_by) VALUES ($1, 'test')")
            .bind(&denied)
            .execute(&pool)
            .await
            .unwrap();

        let swept = cache.sweep_not_held().await.unwrap();
        assert_eq!((swept.manifests, swept.assets), (2, 1), "{swept:?}");
        assert!(!published.contains(only) && published.recorded(only).await.unwrap().is_none());
        for key in [common, lonely] {
            assert!(published.contains(key), "{key}");
        }
        let lists: Vec<(String, Option<Vec<String>>)> = sqlx::query_as(
            "SELECT entity_id, assets FROM ops.asset_bundle_manifests \
             WHERE retired_at IS NOT NULL ORDER BY entity_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            lists,
            [
                (
                    denied.clone(),
                    Some(vec![only.to_string(), common.to_string()])
                ),
                (gone.clone(), None),
            ],
            "a denied tombstone keeps its list, one not held drops it"
        );

        // Published again after the denial (a lagging replica): the next pass retires it.
        published
            .publish(only, Bytes::from_static(b"b"))
            .await
            .unwrap();
        let swept = cache.sweep_not_held().await.unwrap();
        assert_eq!((swept.manifests, swept.assets), (0, 1), "{swept:?}");
        assert!(!published.contains(only));
        assert!(published.contains(common));

        // A live row with no list, as one written by hand, keeps every bundle.
        sqlx::query("UPDATE ops.asset_bundle_manifests SET assets = NULL WHERE entity_id = $1")
            .bind(&kept)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            table
                .unlisted(&[only.to_string()])
                .await
                .unwrap()
                .is_empty()
        );
        let kept_key = format!("manifest/{kept}_mac.json");
        let read = table.generation(&kept_key).await.unwrap();
        let body = manifest_json(&["x_mac"], Some(0));
        let listed = vec![common.to_string()];
        assert_eq!(
            table
                .put(
                    &kept_key,
                    &kept,
                    &body,
                    read,
                    Assets {
                        listed: &listed,
                        relied: &listed
                    }
                )
                .await
                .unwrap(),
            Put::Written,
            "the same body fills its list"
        );
        assert_eq!(
            table.unlisted(&[only.to_string()]).await.unwrap(),
            [only.to_string()]
        );
    }

    /// Live manifest rows without a list (written by hand) are
    /// filled from their bodies by the holding sweep; while one cannot be
    /// read, no denied manifest's bundle is retired and the pass says so;
    /// once none is left, a denial retires the bundles only its manifest
    /// lists.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_sweep_fills_missing_manifest_lists_before_a_denial_retires_bundles() {
        use crate::publication::manifests::PgManifests;
        let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
            crate::publication::no_test_database();
            return;
        };
        let dir = crate::filecache::tests::tempdir("ab-cdn-fill-lists-pg");
        let sync = Arc::new(crate::content::SyncStatus::default());
        sync.set_state(crate::content::SyncState::Syncing);
        let cache = Cache::new(
            dir.0.join("a"),
            0,
            Some(shared_dir(&dir)),
            Arc::new(crate::publication::PgLedger::new(pool.clone())),
        )
        .unwrap()
        .with_holdings(Arc::new(
            NodeHoldings::new(pool.clone(), Arc::new(crate::content::Denylist::default()))
                .with_sync(sync),
        ))
        .with_manifests(Arc::new(PgManifests::new(pool.clone())));
        let (published, table) = (
            cache.published.clone().unwrap(),
            PgManifests::new(pool.clone()),
        );
        let (denied, kept, odd) = (cid_of("fdenied"), cid_of("fkept"), cid_of("fodd"));
        for (id, entity) in [(1, &denied), (2, &kept), (3, &odd)] {
            sqlx::query(
                "INSERT INTO content.deployments \
                   (id, deployer_address, version, entity_type, entity_id, entity_timestamp, \
                    entity_pointers, local_timestamp, auth_chain, deleter_deployment) \
                 VALUES ($1, '0xaa', 'v3', 'scene', $2, now(), ARRAY['0,0'], now(), '[]', NULL)",
            )
            .bind(id)
            .bind(entity)
            .execute(&pool)
            .await
            .unwrap();
        }
        let (only, common) = ("v49/assets/fonly_mac", "v49/assets/fcommon_mac");
        for key in [only, common] {
            published
                .publish(key, Bytes::from_static(b"b"))
                .await
                .unwrap();
        }
        let key_of = |entity: &str| format!("manifest/{entity}_mac.json");
        for (entity, body) in [
            (
                &denied,
                manifest_json(&["fonly_mac", "fcommon_mac"], Some(0)),
            ),
            (&kept, manifest_json(&["fcommon_mac"], Some(0))),
            (&odd, b"not a manifest".to_vec()),
        ] {
            assert_eq!(
                table
                    .put(&key_of(entity), entity, &body, None, Assets::default())
                    .await
                    .unwrap(),
                Put::Written
            );
        }
        sqlx::query("UPDATE ops.asset_bundle_manifests SET assets = NULL")
            .execute(&pool)
            .await
            .unwrap();

        let swept = cache.sweep_not_held().await.unwrap();
        assert_eq!(
            (
                swept.lists_filled,
                swept.lists_unreadable,
                swept.lists_missing
            ),
            (2, 1, true),
            "{swept:?}"
        );
        let lists: Vec<(String, Option<Vec<String>>)> = sqlx::query_as(
            "SELECT entity_id, assets FROM ops.asset_bundle_manifests ORDER BY entity_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let mut expected = vec![
            (
                denied.clone(),
                Some(vec![only.to_string(), common.to_string()]),
            ),
            (kept.clone(), Some(vec![common.to_string()])),
            (odd.clone(), None),
        ];
        expected.sort();
        assert_eq!(lists, expected);

        // While the unreadable row stands, a denial retires its manifest but no bundle.
        sqlx::query("INSERT INTO content.denylist (id, added_by) VALUES ($1, 'test')")
            .bind(&denied)
            .execute(&pool)
            .await
            .unwrap();
        let swept = cache.sweep_not_held().await.unwrap();
        assert_eq!((swept.manifests, swept.assets), (1, 0), "{swept:?}");
        assert!(swept.lists_missing);
        assert!(published.contains(only));

        // Once it is gone, the tombstone's list retires the bundle only it listed.
        assert!(table.retire(&key_of(&odd)).await.unwrap().is_some());
        let swept = cache.sweep_not_held().await.unwrap();
        assert_eq!((swept.assets, swept.lists_missing), (1, false), "{swept:?}");
        assert!(!published.contains(only));
        assert!(published.contains(common));
    }

    /// On a database, with two replicas: the sweep refuses an empty content
    /// catalogue and an incomplete sync, retires nothing for an entity in
    /// neither catalogue while the worlds one is empty or its mirror has no
    /// complete pass at rest, then retires the manifest, entity
    /// file and LOD of the entity in neither catalogue and leaves the content
    /// deployment's, the world scene's and the shared bundle. Only the
    /// lease's holder runs, and the replica that takes the lease next finds
    /// nothing left. Without the lease, two replicas running the manifest
    /// statement at once retire each row once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_holding_sweep_on_postgres_guards_the_catalogue_and_retires_once() {
        use crate::publication::manifests::PgManifests;
        let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
            crate::publication::no_test_database();
            return;
        };
        let other = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let dir = crate::filecache::tests::tempdir("ab-cdn-holding-sweep-pg");
        let sync = Arc::new(crate::content::SyncStatus::default());
        let replica = |pool: &sqlx::PgPool, name: &str| {
            let denylist = Arc::new(crate::content::Denylist::default());
            Cache::new(
                dir.0.join(name),
                0,
                Some(shared_dir(&dir)),
                Arc::new(crate::publication::PgLedger::new(pool.clone())),
            )
            .unwrap()
            .with_holdings(Arc::new(
                NodeHoldings::new(pool.clone(), denylist).with_sync(sync.clone()),
            ))
            .with_manifests(Arc::new(PgManifests::new(pool.clone())))
        };
        let (a, b) = (replica(&pool, "a"), replica(&other, "b"));
        let (published, table) = (a.published.clone().unwrap(), PgManifests::new(pool.clone()));
        let (kept, world, left) = (cid_of("kept"), cid_of("world"), cid_of("left"));
        let shared = "v49/assets/s_mac";
        let body = manifest_json(&["s_mac"], Some(0));
        published
            .publish(shared, Bytes::from_static(b"s"))
            .await
            .unwrap();
        for entity in [&kept, &world, &left] {
            let [lod, file, manifest] = keys_of(entity);
            for key in [&lod, &file] {
                published
                    .publish(key, Bytes::from_static(b"body"))
                    .await
                    .unwrap();
            }
            table
                .put(&manifest, entity, &body, None, Assets::default())
                .await
                .unwrap();
        }
        let stored = |entity: &str| {
            let (published, table) = (published.clone(), PgManifests::new(pool.clone()));
            let [lod, file, manifest] = keys_of(entity);
            async move {
                (
                    published.recorded(&lod).await.unwrap().is_some() && published.contains(&lod),
                    published.recorded(&file).await.unwrap().is_some() && published.contains(&file),
                    table.body(&manifest).await.unwrap().is_some(),
                )
            }
        };
        let refused = Swept {
            refused: true,
            ..Default::default()
        };

        // A complete sync over an empty content catalogue: a wiped database.
        sync.set_state(crate::content::SyncState::Syncing);
        assert_eq!(a.sweep_not_held().await.unwrap(), refused);
        assert!(
            retire_manifests_not_held(&pool, 10)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            entities_not_held(&pool, std::slice::from_ref(&left))
                .await
                .unwrap()
                .is_empty()
        );

        sqlx::query(
            "INSERT INTO content.deployments \
               (id, deployer_address, version, entity_type, entity_id, entity_timestamp, \
                entity_pointers, local_timestamp, auth_chain, deleter_deployment) \
             VALUES (1, '0xaa', 'v3', 'scene', $1, now(), ARRAY['0,0'], now(), '[]', NULL)",
        )
        .bind(&kept)
        .execute(&pool)
        .await
        .unwrap();
        // A live content catalogue beside an empty worlds one: an entity in
        // neither is unknown, and only a denylisted one is definitely not held.
        let no_scene = Swept {
            worlds_unknown: Some("no world scene"),
            left_manifests: 2,
            left_files: 4,
            ..Default::default()
        };
        assert_eq!(worlds_state(&pool).await.unwrap(), Worlds::NoScene);
        assert_eq!(a.sweep_not_held().await.unwrap(), no_scene);
        assert_eq!(stored(&left).await, (true, true, true));
        assert_eq!(stored(&world).await, (true, true, true));
        sqlx::query("INSERT INTO content.denylist (id, added_by) VALUES ($1, 'test')")
            .bind(&left)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            entities_not_held(&pool, &[left.clone(), world.clone()])
                .await
                .unwrap(),
            std::slice::from_ref(&left),
            "a denylisted entity is definite whatever the worlds catalogue"
        );
        sqlx::query("DELETE FROM content.denylist WHERE id = $1")
            .bind(&left)
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query(
            "INSERT INTO worlds.worlds (name, blocked_since) VALUES ('open.dcl.eth', NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes \
               (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ('open.dcl.eth', $1, '[]', '{}', '0xaa', ARRAY['0,0'], 1)",
        )
        .bind(&world)
        .execute(&pool)
        .await
        .unwrap();

        // A worlds mirror with no complete pass, then one walking: still unknown.
        sqlx::query(
            "INSERT INTO worlds.mirror_passes (mirror, source, cursor) \
             VALUES ('scenes', 'https://worlds.example', '')",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(!worlds_live(&pool).await.unwrap());
        assert_eq!(worlds_state(&pool).await.unwrap(), Worlds::MirrorIncomplete);
        // The world's entity is held now; the other one still stays, counted.
        assert_eq!(
            a.sweep_not_held().await.unwrap(),
            Swept {
                worlds_unknown: Some("incomplete worlds mirror pass"),
                left_manifests: 1,
                left_files: 2,
                ..Default::default()
            }
        );
        sqlx::query(
            "UPDATE worlds.mirror_passes SET pass_completed_at = now() WHERE mirror = 'scenes'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(!worlds_live(&pool).await.unwrap(), "a pass is walking");
        assert!(
            retire_manifests_not_held(&pool, 10)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(stored(&left).await, (true, true, true));
        sqlx::query("UPDATE worlds.mirror_passes SET cursor = NULL WHERE mirror = 'scenes'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(worlds_live(&pool).await.unwrap());
        assert_eq!(worlds_state(&pool).await.unwrap(), Worlds::Decides);
        assert!(
            entities_undecided(&pool, std::slice::from_ref(&left))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(manifests_undecided(&pool).await.unwrap(), 0);

        // A live catalogue whose sync is not complete, then an unsynced copy of a peer.
        sync.set_state(crate::content::SyncState::Bootstrapping);
        assert_eq!(a.sweep_not_held().await.unwrap(), refused);
        sync.set_state(crate::content::SyncState::Syncing);
        sync.set_unsynced_copy(true);
        assert_eq!(a.sweep_not_held().await.unwrap(), refused, "a peer's copy");
        assert_eq!(stored(&left).await, (true, true, true));
        sync.set_unsynced_copy(false);

        let namespace = format!("test-{}", uuid::Uuid::new_v4().simple());
        let leases = |pool: &sqlx::PgPool| {
            Arc::new(crate::jobs::Leases::new(
                pool.clone(),
                crate::jobs::LeaseSettings {
                    namespace: namespace.clone(),
                    ..Default::default()
                },
            ))
        };
        let (leases_a, leases_b) = (leases(&pool), leases(&other));
        let held = leases_a
            .try_acquire(HOLDING_SWEEP_JOB)
            .await
            .unwrap()
            .expect("the first replica takes the lease");
        assert!(
            leases_b
                .try_acquire(HOLDING_SWEEP_JOB)
                .await
                .unwrap()
                .is_none(),
            "the second replica does not run"
        );
        assert_eq!(
            a.sweep_not_held().await.unwrap(),
            Swept {
                manifests: 1,
                files: 2,
                ..Default::default()
            }
        );
        held.release().await;
        let next = leases_b
            .try_acquire(HOLDING_SWEEP_JOB)
            .await
            .unwrap()
            .expect("the lease is free");
        assert_eq!(b.sweep_not_held().await.unwrap(), Swept::default());
        next.release().await;

        assert_eq!(stored(&left).await, (false, false, false));
        assert_eq!(stored(&kept).await, (true, true, true));
        assert_eq!(stored(&world).await, (true, true, true));
        assert!(published.contains(shared));
        let [_, _, manifest] = keys_of(&left);
        assert!(
            table.generation(&manifest).await.unwrap().is_some(),
            "a tombstone"
        );

        let strangers: Vec<String> = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]
            .iter()
            .map(|tag| format!("manifest/{}_mac.json", cid_of(&format!("stranger{tag}"))))
            .collect();
        for key in &strangers {
            let entity = manifest_entity(key).unwrap();
            table
                .put(key, entity, &body, None, Assets::default())
                .await
                .unwrap();
        }
        let (first, second) = tokio::join!(
            retire_manifests_not_held(&pool, 100),
            retire_manifests_not_held(&other, 100)
        );
        let mut retired = [first.unwrap(), second.unwrap()].concat();
        retired.sort_unstable();
        assert_eq!(retired, {
            let mut all = strangers.clone();
            all.sort_unstable();
            all
        });
    }

    fn answer_of(status: u16, encoding: Option<&str>, body: &'static str) -> reqwest::Response {
        let mut builder = axum::http::Response::builder().status(status);
        if let Some(encoding) = encoding {
            builder = builder.header(header::CONTENT_ENCODING, encoding);
        }
        reqwest::Response::from(builder.body(body).unwrap())
    }

    /// A compressed body is a failed read: it would be stored and served
    /// under the node's own headers as a corrupt bundle. `identity` is a
    /// plain body, and a 404 is gone whatever its encoding.
    #[tokio::test]
    async fn a_compressed_body_is_a_failed_read() {
        for encoding in ["gzip", "br", "deflate", "GZIP"] {
            let read = read_answer(answer_of(200, Some(encoding), "x"), "cdn").await;
            assert!(read.is_err(), "{encoding}");
        }
        for encoding in [None, Some("identity"), Some("Identity")] {
            assert_eq!(
                read_answer(answer_of(200, encoding, "x"), "cdn")
                    .await
                    .unwrap(),
                Upstream::Found(b"x".to_vec()),
                "{encoding:?}"
            );
        }
        assert_eq!(
            read_answer(answer_of(404, Some("gzip"), ""), "cdn")
                .await
                .unwrap(),
            Upstream::Gone
        );
        assert_eq!(
            read_answer(answer_of(403, None, ""), "cdn").await.unwrap(),
            Upstream::Gone
        );
        assert!(read_answer(answer_of(500, None, ""), "cdn").await.is_err());
    }

    #[test]
    fn a_body_of_another_length_than_announced_is_a_failed_read() {
        assert!(check_length(Some(5), 5).is_ok());
        assert!(check_length(None, 5).is_ok());
        assert!(check_length(Some(6), 5).is_err());
        assert!(check_length(Some(4), 5).is_err());
    }

    #[test]
    fn only_an_explicitly_successful_manifest_counts() {
        let key =
            "manifest/bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq_windows.json";
        assert_eq!(
            manifest_success(
                key,
                br#"{"version":"v49","files":["a_windows"],"exitCode":12}"#
            ),
            Ok(ManifestFiles {
                entity: "bafkentityqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into(),
                version: "v49".into(),
                files: vec!["a_windows".into()],
            })
        );
        for bad in [
            &br#"{"version":"v49","files":["a_windows"],"exitCode":1}"#[..],
            br#"{"version":"v49","files":["a_windows"],"exitCode":5}"#,
            br#"{"version":"v49","files":["a_windows"]}"#,
            br#"{"version":"v49","files":["a_windows"],"exitCode":"0"}"#,
            br#"{"files":["a_windows"],"exitCode":0}"#,
            br#"{"version":"49","files":["a_windows"],"exitCode":0}"#,
            br#"{"version":"v49","files":[],"exitCode":0}"#,
            br#"{"version":"v49","files":["../a_windows"],"exitCode":0}"#,
            br#"{"version":"v49","files":[".hidden"],"exitCode":0}"#,
            br#"{"version":"v49","files":{"bafk":["bevy/t2/x"]},"exitCode":0}"#,
            b"not json",
        ] {
            assert!(
                manifest_success(key, bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        let ok = br#"{"version":"v49","files":["a_windows"],"exitCode":0}"#;
        assert!(manifest_success("v49/assets/a_windows", ok).is_err());
    }

    #[test]
    fn rewritten_keys_revalidate_and_bundles_are_immutable() {
        for key in [
            "manifest/bafk_mac.json",
            "manifest/odd.json",
            "LOD/lod-reuse/by-state/0abc.json",
        ] {
            assert_eq!(
                cache_control_for(key),
                "private, max-age=0, no-cache",
                "{key}"
            );
        }
        for key in [
            "v49/assets/bafk_mac",
            "v49/bafk/scene.json",
            "LOD/0/bafk_0_mac",
            "LOD/lods-bevy/lods/bafk_1.glb",
        ] {
            assert_eq!(
                cache_control_for(key),
                "public, max-age=31536000, immutable"
            );
        }
    }

    /// The held predicate on a database: a live content deployment or a
    /// scene of an unblocked world is held; an overwritten deployment, a
    /// blocked world's scene, a denylisted id and an unknown one are not.
    #[tokio::test]
    async fn entity_held_reads_the_content_and_worlds_catalogues() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            crate::publication::no_test_database();
            return;
        };
        sqlx::query(
            "INSERT INTO content.deployments \
               (id, deployer_address, version, entity_type, entity_id, entity_timestamp, \
                entity_pointers, local_timestamp, auth_chain, deleter_deployment) \
             VALUES (1, '0xaa', 'v3', 'scene', 'bafklive', now(), ARRAY['0,0'], now(), '[]', NULL), \
                    (2, '0xaa', 'v3', 'scene', 'bafkover', now(), ARRAY['0,0'], now(), '[]', 1), \
                    (3, '0xaa', 'v3', 'wearable', 'bafkdenied', now(), ARRAY['urn:x'], now(), '[]', NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO content.denylist (id, added_by) VALUES ('bafkdenied', 'test')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.worlds (name, blocked_since) \
             VALUES ('open.dcl.eth', NULL), ('shut.dcl.eth', now())",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes \
               (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ('open.dcl.eth', 'bafkworld', '[]', '{}', '0xaa', ARRAY['0,0'], 1), \
                    ('shut.dcl.eth', 'bafkshut', '[]', '{}', '0xaa', ARRAY['0,0'], 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (entity, held) in [
            ("bafklive", true),
            ("bafkworld", true),
            ("bafkover", false),
            ("bafkshut", false),
            ("bafkdenied", false),
            ("bafkunknown", false),
        ] {
            assert_eq!(entity_held(&pool, entity).await.unwrap(), held, "{entity}");
        }
    }

    #[test]
    fn a_publication_directory_inside_the_cache_is_refused() {
        let dir = crate::filecache::tests::tempdir("ab-cdn-nested");
        let ledger = crate::publication::MemoryLedger::shared();
        std::fs::create_dir_all(dir.0.join("cache/store/pub")).unwrap();
        std::fs::create_dir_all(dir.0.join("pub")).unwrap();
        std::fs::create_dir_all(dir.0.join("elsewhere")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.0.join("cache/store"), dir.0.join("alias")).unwrap();
            assert!(
                Cache::new(
                    dir.0.join("cache"),
                    0,
                    Some(dir.0.join("alias/pub")),
                    ledger.clone()
                )
                .is_err()
            );
        }
        assert!(
            Cache::new(
                dir.0.join("cache"),
                0,
                Some(dir.0.join("elsewhere/../cache/store/pub")),
                ledger.clone(),
            )
            .is_err()
        );
        assert!(
            Cache::new(
                dir.0.join("cache"),
                0,
                Some(dir.0.join("missing")),
                ledger.clone()
            )
            .is_err()
        );
        assert!(
            Cache::new(
                dir.0.join("cache"),
                0,
                Some(dir.0.join("cache/store/pub")),
                ledger.clone()
            )
            .is_err()
        );
        assert!(
            Cache::new(
                dir.0.join("pub/cache"),
                0,
                Some(dir.0.join("pub")),
                ledger.clone()
            )
            .is_err()
        );
        assert!(
            Cache::new(
                dir.0.join("cache"),
                0,
                Some(PathBuf::from("relative")),
                ledger.clone()
            )
            .is_err()
        );
    }

    #[test]
    fn content_types_come_from_the_name() {
        assert_eq!(content_type_for("v49/bafk/scene.json"), "application/json");
        assert_eq!(
            content_type_for("v49/bafk/bin/index.js"),
            "application/javascript"
        );
        assert_eq!(
            content_type_for("v49/bafk/main.crdt"),
            "application/octet-stream"
        );
        assert_eq!(
            content_type_for("LOD/0/bafk_0_mac"),
            "application/wasm",
            "a bundle, as the CDN answers"
        );
        assert_eq!(
            content_type_for("v49/assets/bafk_31d_mac"),
            "application/wasm"
        );
        assert_eq!(content_type_for("v16/bafybe_windows"), "application/wasm");
        assert_eq!(
            content_type_for("manifest/bafk_mac.json"),
            "application/json"
        );
    }
}
