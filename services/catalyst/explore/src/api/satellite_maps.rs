//! The satellite map's photo tiles as JPEG, `GET /satellite-maps/sections/{sx},{sy}/{version}/{level}/{x},{y}.jpg`,
//! and the capture versions they are served at, `GET /satellite-maps/manifest.json`.
//!
//! The Bevy capture worker publishes versioned JPEG files under `SATELLITE_MAPS_PUBLISHED_DIR`. Its manifest overlays
//! the upstream sections. Previous local versions remain readable during a rollout or rollback. For an upstream
//! section available as Basis Universal KTX2 (`SatelliteMaps/...ktx2` on the abgen CDN), this route reads and converts
//! it with `dcl_satellite_tiles`, the code the engine runs. The JPEG is kept in a bounded file cache of its own,
//! `<AB_CDN_CACHE_DIR>/satellite-maps` with the `SATELLITE_MAPS_CACHE_MAX_BYTES` budget, so tiles never evict asset
//! bundles.
//!
//! - **Versions.** A tile is read upstream only at the version the upstream manifest names for its section. The
//!   manifest is re-read every five minutes, and at most every 30 seconds when a request names a version it lacks. So
//!   tile requests can discover a new capture before the five-minute refresh. `manifest.json` answers
//!   the versions this node serves.
//! - **Caching.** A tile's path carries its capture version, so a tile never changes: it is served with a year-long
//!   immutable cache policy. An upstream 404 or 403 is remembered for a minute and answers 404. An upstream failure, a
//!   tile that is not a single-level Basis KTX2, or a failed conversion answers 502, and nothing is cached.
//! - **Cancellation.** A miss's read, conversion and landing run in a task of their own. A request the client drops, as
//!   map panning does all the time, still leaves its tile in the cache.
//!
//! The upstream is `SATELLITE_MAPS_UPSTREAM_URL`, which the mirror posture sets to the public CDN. When it is blank, or
//! the asset-bundle CDN is off (`AB_CDN_ENABLED`), only locally published sections are available.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use crate::shared::routing::get;
use anyhow::Context as _;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dcl_satellite_tiles::{SECTIONS, Tile};
use tokio::io::AsyncReadExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};
use tokio::time::Instant;

use super::Shared;
use crate::filecache::{FileCache, Served, Source, Supply};

pub const DEFAULT_UPSTREAM: &str = "https://abgen-cdn.decentraland.org/SatelliteMaps";
/// The tiles' file cache budget. A version has 87,360 tiles of a few hundred KB, so this holds the most viewed few
/// thousand.
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 2_147_483_648;
/// Encoded tiles memoised in memory across requests (a 1024px JPEG is a few hundred KB).
const MEM_CACHE_BYTES: usize = 64 << 20;
/// A tile is 1024px square; its KTX2 is well under this.
const BODY_CAP: usize = 16 << 20;
/// The manifest names 64 sections.
const MANIFEST_CAP: usize = 64 << 10;
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(30);
/// A manifest read holds back the misses that wait for it, so it gives up sooner than a tile read.
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Upstream tile reads in flight at once.
const UPSTREAM_IN_FLIGHT: usize = 8;
/// Conversions running at once: each takes tens of milliseconds of one core and a few MB of memory.
const TRANSCODES_IN_FLIGHT: usize = 4;
/// How long a miss waits for an upstream or conversion slot before it answers 503.
const SLOT_WAIT: Duration = Duration::from_secs(10);
/// How long a manifest read is trusted.
const MANIFEST_TTL: Duration = Duration::from_secs(300);
/// The soonest the manifest is read again after a read, failed or not, for a version it lacks.
const MANIFEST_RECHECK: Duration = Duration::from_secs(30);
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// An upstream miss is remembered for a minute.
const NOT_FOUND_CACHE: &str = "public, max-age=60";
const MANIFEST_CACHE: &str = "public, max-age=60";
const NO_STORE: &str = "no-store";

/// The tile queue is full or a miss waited too long for a slot.
#[derive(Debug)]
struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("satellite map tiles busy")
    }
}

impl std::error::Error for Busy {}

/// A tile at a version the manifest does not name for its section.
#[derive(Debug)]
struct NotCurrent;

impl std::fmt::Display for NotCurrent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not the section's current capture")
    }
}

impl std::error::Error for NotCurrent {}

/// A KTX2 tile's JPEG, or why it has none.
type Transcoder = fn(&[u8]) -> Result<Vec<u8>, &'static str>;

/// Bound detached work across distinct keys as well as clients waiting on a hot tile.
const MAX_TILE_READS: usize = 128;
const MAX_TILE_CLIENTS: usize = 256;
type TileResult = Arc<anyhow::Result<Served>>;

pub struct Tiles {
    reads: parking_lot::Mutex<HashMap<String, broadcast::Sender<TileResult>>>,
    pub(super) supply: Supply<String>,
    versions: Versions,
    upstream_reads: Arc<Semaphore>,
    transcodes: Arc<Semaphore>,
    transcoder: Transcoder,
}

impl Tiles {
    pub(super) fn new(settings: &super::Settings) -> anyhow::Result<Self> {
        let supply = if !settings.ab_cdn_enabled || settings.sources.satellite_maps.is_empty() {
            Supply::memory(MEM_CACHE_BYTES)
        } else {
            let dir = settings.ab_cdn_cache_dir.join("satellite-maps");
            if let Some(root) = &settings.ab_cdn_publication_dir {
                anyhow::ensure!(
                    !crate::publication::overlapping(root, &dir),
                    "satellite map cache and ASSET_BUNDLES_DIR must not overlap"
                );
            }
            let store = Arc::new(FileCache::new(
                dir.clone(),
                settings.satellite_maps_cache_max_bytes,
            ));
            match store.init() {
                Ok(()) => Supply::new(store, MEM_CACHE_BYTES),
                // A node using shared publications may have no writable local cache.
                Err(error) if settings.ab_cdn_publication_dir.is_some() => {
                    tracing::warn!(%error, "keeping satellite map tiles in memory only");
                    Supply::memory(MEM_CACHE_BYTES)
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("satellite map tile cache {}", dir.display()));
                }
            }
        };
        Ok(Self::with(
            supply,
            UPSTREAM_IN_FLIGHT,
            TRANSCODES_IN_FLIGHT,
            dcl_satellite_tiles::tile_jpeg,
        ))
    }

    fn with(
        supply: Supply<String>,
        reads: usize,
        transcodes: usize,
        transcoder: Transcoder,
    ) -> Self {
        Self {
            reads: Default::default(),
            supply,
            versions: Versions::default(),
            upstream_reads: Arc::new(Semaphore::new(reads)),
            transcodes: Arc::new(Semaphore::new(transcodes)),
            transcoder,
        }
    }

    /// Reads a tile's KTX2 with `read` under an upstream slot, then converts it under a conversion slot.
    ///
    /// - The conversion slot is taken before the upstream slot is let go. So a read body waits for a conversion only
    ///   while it holds an upstream slot: at most `UPSTREAM_IN_FLIGHT` bodies wait, and no new read starts meanwhile.
    /// - The conversion slot moves into the blocking task, so it stays taken until the conversion ends.
    async fn read_and_transcode<F, Fut>(&self, read: F) -> anyhow::Result<Option<Vec<u8>>>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<Option<Vec<u8>>>>,
    {
        let upstream = acquire(&self.upstream_reads, "upstream").await?;
        let Some(ktx2) = read().await? else {
            return Ok(None);
        };
        let transcode = acquire(&self.transcodes, "transcode").await?;
        drop(upstream);
        let transcoder = self.transcoder;
        let jpeg = tokio::task::spawn_blocking(move || {
            let _slot = transcode;
            transcoder(&ktx2)
        })
        .await
        .context("the transcode task failed")?
        .map_err(|e| anyhow::anyhow!(e))?;
        Ok(Some(jpeg))
    }
}

/// A slot of `limit`, or [`Busy`] when none frees within [`SLOT_WAIT`].
async fn acquire(limit: &Arc<Semaphore>, what: &str) -> anyhow::Result<OwnedSemaphorePermit> {
    let Ok(slot) = tokio::time::timeout(SLOT_WAIT, limit.clone().acquire_owned()).await else {
        return Err(Busy.into());
    };
    slot.with_context(|| format!("satellite map {what} limit closed"))
}

/// The upstream manifest's capture version for each section, as last read.
#[derive(Debug)]
struct Manifest {
    sections: HashMap<(u32, u32), String>,
    read_at: Instant,
}

impl Manifest {
    /// Whether `tile` is at its section's current version.
    fn names(&self, tile: &Tile) -> bool {
        self.sections.get(&(tile.sx, tile.sy)) == Some(&tile.version)
    }
}

/// The manifest, read once at a time and re-read as [`Versions::current`] says.
#[derive(Default)]
struct Versions {
    held: parking_lot::RwLock<Option<Arc<Manifest>>>,
    /// When the last read started, whatever its outcome.
    tried_at: parking_lot::Mutex<Option<Instant>>,
    reading: tokio::sync::Mutex<()>,
}

impl Versions {
    /// The manifest to judge `tile` by (any tile when `None`). It is read with `read` when none is held, or when the held
    /// one is older than [`MANIFEST_TTL`] or lacks `tile`'s version, and the last read started over [`MANIFEST_RECHECK`]
    /// ago. A failed read keeps the held manifest; with none held, the failure is the answer.
    async fn current<F, Fut>(&self, tile: Option<&Tile>, read: F) -> anyhow::Result<Arc<Manifest>>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<HashMap<(u32, u32), String>>>,
    {
        let settled = |held: &Option<Arc<Manifest>>| {
            held.as_ref()
                .filter(|m| m.read_at.elapsed() < MANIFEST_TTL && tile.is_none_or(|t| m.names(t)))
                .cloned()
        };
        if let Some(manifest) = settled(&self.held.read()) {
            return Ok(manifest);
        }
        let _reading = self.reading.lock().await;
        // a read that finished while this one waited may have settled it
        let held = self.held.read().clone();
        if let Some(manifest) = settled(&held) {
            return Ok(manifest);
        }
        let recent = self
            .tried_at
            .lock()
            .is_some_and(|at| at.elapsed() < MANIFEST_RECHECK);
        if recent {
            return held.context("the satellite map manifest is unavailable");
        }
        // A cancelled read leaves the next caller free to try immediately.
        let started = Instant::now();
        let result = read().await;
        *self.tried_at.lock() = Some(started);
        match result {
            Ok(sections) => {
                let manifest = Arc::new(Manifest {
                    sections,
                    read_at: Instant::now(),
                });
                *self.held.write() = Some(manifest.clone());
                Ok(manifest)
            }
            Err(e) => match held {
                Some(manifest) => {
                    tracing::warn!(error = %format!("{e:#}"), "satellite map manifest read failed, keeping the last one");
                    Ok(manifest)
                }
                None => Err(e),
            },
        }
    }
}

/// The sections of a manifest body, `{"sections": {"<sx>,<sy>": "<version>", ...}}`. An entry outside the 8 by 8 sections
/// or with an unusable version is skipped; a body with no usable entry is refused.
fn parse_manifest(body: &[u8]) -> anyhow::Result<HashMap<(u32, u32), String>> {
    #[derive(serde::Deserialize)]
    struct Document {
        // each value is checked on its own, so one that is not a string skips only its entry
        sections: HashMap<String, serde_json::Value>,
    }
    let document: Document =
        serde_json::from_slice(body).context("not a satellite map manifest")?;
    let section = |key: &str| -> Option<(u32, u32)> {
        let (sx, sy) = key.split_once(',')?;
        let (sx, sy) = (sx.parse().ok()?, sy.parse().ok()?);
        (sx < SECTIONS && sy < SECTIONS).then_some((sx, sy))
    };
    let sections: HashMap<_, _> = document
        .sections
        .into_iter()
        .filter_map(|(key, version)| match version {
            serde_json::Value::String(version) if dcl_satellite_tiles::is_version(&version) => {
                Some((section(&key)?, version))
            }
            _ => None,
        })
        .collect();
    anyhow::ensure!(
        !sections.is_empty(),
        "the satellite map manifest names no section"
    );
    Ok(sections)
}

async fn read_manifest(state: &Shared) -> anyhow::Result<HashMap<(u32, u32), String>> {
    let upstream = &state.settings.sources.satellite_maps;
    let url = format!("{}/manifest.json", upstream.trim_end_matches('/'));
    let target = state.settings.guarded_url(&url)?;
    let shown = super::mirror::shown(&url);
    let resp = state
        .http
        .get(target)
        .timeout(MANIFEST_TIMEOUT)
        .send()
        .await
        .with_context(|| format!("{shown}: request failed"))?;
    let status = resp.status();
    anyhow::ensure!(status.is_success(), "{shown} answered {status}");
    let body = crate::http::read_body_capped(resp, MANIFEST_CAP)
        .await
        .with_context(|| format!("{shown}: reading the body"))?;
    parse_manifest(&body).with_context(|| shown.clone())
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/manifest.json", get(manifest))
        .route("/{*path}", get(tile))
}

/// The JPEG's key in the file cache: a plain relative path, no escapes or commas.
fn cache_key(tile: &Tile) -> String {
    let Tile {
        sx,
        sy,
        version,
        level,
        x,
        y,
    } = tile;
    format!("{sx}_{sy}/{version}/{level}/{x}_{y}.jpg")
}

/// The tile's JPEG: the upstream KTX2, converted. `None` when the upstream has no such tile; [`NotCurrent`] when the tile
/// is not at its section's current version.
async fn fetch_and_transcode(state: &Shared, tile: &Tile) -> anyhow::Result<Option<Vec<u8>>> {
    let tiles = &state.satellite_maps;
    let manifest = tiles
        .versions
        .current(Some(tile), || read_manifest(state))
        .await?;
    if !manifest.names(tile) {
        return Err(NotCurrent.into());
    }
    let upstream = &state.settings.sources.satellite_maps;
    let url = format!("{}/{}", upstream.trim_end_matches('/'), tile.source_path());
    let target = state.settings.guarded_url(&url)?;
    let shown = super::mirror::shown(&url);
    let read = move || async move {
        let resp = state
            .http
            .get(target)
            .timeout(UPSTREAM_TIMEOUT)
            .send()
            .await
            .context("request failed")?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::FORBIDDEN {
            return Ok(None);
        }
        anyhow::ensure!(status.is_success(), "answered {status}");
        let body = crate::http::read_body_capped(resp, BODY_CAP)
            .await
            .context("reading the body")?;
        Ok(Some(body))
    };
    // the context keeps the error's type, so a `Busy` is still one
    tiles
        .read_and_transcode(read)
        .await
        .map_err(|e| e.context(shown))
}

fn serves_tiles(state: &Shared) -> bool {
    state.settings.ab_cdn_enabled && !state.settings.sources.satellite_maps.is_empty()
}

// This namespace belongs to the Bevy publisher. Keep it within the shared 64-byte version limit.
fn bevy_version(version: &str) -> bool {
    version.strip_prefix("bevy-").is_some_and(|hash| {
        hash.len() == 56
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

async fn published_sections(root: &std::path::Path) -> anyhow::Result<BTreeMap<String, String>> {
    let file = match tokio::fs::File::open(root.join("manifest.json")).await {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(MANIFEST_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    anyhow::ensure!(
        bytes.len() <= MANIFEST_CAP,
        "published satellite manifest is too large"
    );
    #[derive(serde::Deserialize)]
    struct Published {
        sections: BTreeMap<String, String>,
    }
    let doc: Published = serde_json::from_slice(&bytes)?;
    for (section, version) in &doc.sections {
        let valid_section = matches!(section.as_bytes(), [b'0'..=b'7', b',', b'0'..=b'7']);
        anyhow::ensure!(
            valid_section && bevy_version(version),
            "invalid published satellite section"
        );
    }
    Ok(doc.sections)
}

async fn published_tile(root: &std::path::Path, tile: &Tile) -> std::io::Result<Response> {
    let path = root
        .join("sections")
        .join(format!("{},{}", tile.sx, tile.sy))
        .join(&tile.version)
        .join(tile.level.to_string())
        .join(format!("{},{}.jpg", tile.x, tile.y));
    let file = tokio::fs::File::open(path).await?;
    let len = file.metadata().await?.len();
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
            (header::CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE)),
            (header::CONTENT_LENGTH, HeaderValue::from(len)),
            (
                axum::http::HeaderName::from_static("x-satellite-source"),
                HeaderValue::from_static("bevy"),
            ),
        ],
        axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(file)),
    )
        .into_response())
}

fn plain(status: StatusCode, cache: &'static str, body: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, HeaderValue::from_static(cache))],
        body,
    )
        .into_response()
}

async fn tile(State(state): State<Shared>, Path(path): Path<String>) -> Response {
    let Some(tile) = Tile::parse(path.trim_start_matches('/'), "jpg") else {
        return plain(
            StatusCode::NOT_FOUND,
            NOT_FOUND_CACHE,
            "no such satellite map tile",
        );
    };
    if let Some(root) = &state.settings.satellite_maps_published_dir
        && bevy_version(&tile.version)
    {
        return match published_tile(root, &tile).await {
            Ok(response) => response,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                plain(StatusCode::NOT_FOUND, NO_STORE, "no such published tile")
            }
            Err(e) => {
                tracing::warn!(error = %e, "published satellite tile read failed");
                plain(
                    StatusCode::SERVICE_UNAVAILABLE,
                    NO_STORE,
                    "published tile unavailable",
                )
            }
        };
    }
    if !serves_tiles(&state) {
        return plain(
            StatusCode::NOT_FOUND,
            NO_STORE,
            "satellite map tiles off on this node",
        );
    }
    let key = cache_key(&tile);
    let Ok(mut result) = TileRead::subscribe(&state, &key, tile) else {
        return super::map::busy("satellite map tiles busy");
    };
    match result.recv().await {
        Ok(served) => answer(&served, &key),
        Err(error) => answer(&Err(error.into()), &key),
    }
}

/// Only the producer outlives its client. Concurrent requests share its result,
/// including failures, until the read ends. Dropping a waiter drops its receiver.
struct TileRead {
    state: Shared,
    key: String,
}

impl Drop for TileRead {
    fn drop(&mut self) {
        // Release the key even if the producer panics.
        self.state.satellite_maps.reads.lock().remove(&self.key);
    }
}

impl TileRead {
    fn subscribe(
        state: &Shared,
        key: &str,
        tile: Tile,
    ) -> Result<broadcast::Receiver<TileResult>, Busy> {
        let mut reads = state.satellite_maps.reads.lock();
        if let Some(sender) = reads.get(key) {
            if sender.receiver_count() >= MAX_TILE_CLIENTS {
                return Err(Busy);
            }
            return Ok(sender.subscribe());
        }
        if reads.len() >= MAX_TILE_READS {
            return Err(Busy);
        }
        let (sender, receiver) = broadcast::channel(1);
        reads.insert(key.to_owned(), sender.clone());
        drop(reads);
        let read = Self {
            state: state.clone(),
            key: key.to_owned(),
        };
        tokio::spawn(async move {
            let result = read
                .state
                .satellite_maps
                .supply
                .get(
                    &read.key,
                    &read.key,
                    || fetch_and_transcode(&read.state, &tile),
                    |_| Ok(()),
                )
                .await;
            // A request arriving after this response may retry a transient error.
            drop(read);
            let _ = sender.send(Arc::new(result));
        });
        Ok(receiver)
    }
}

/// The response to a tile request, from what the cache served.
fn answer(served: &anyhow::Result<Served>, key: &str) -> Response {
    match served {
        Ok(Served::Hit(bytes, source)) => {
            let source = match source {
                Source::Store => "store",
                Source::Published => "published",
                Source::Upstream => "upstream",
            };
            (
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
                    (header::CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE)),
                    (
                        header::HeaderName::from_static("x-satellite-source"),
                        HeaderValue::from_static(source),
                    ),
                ],
                bytes.clone(),
            )
                .into_response()
        }
        Ok(Served::Miss) => plain(
            StatusCode::NOT_FOUND,
            NOT_FOUND_CACHE,
            "no such satellite map tile",
        ),
        Err(err) if err.is::<NotCurrent>() => plain(
            StatusCode::NOT_FOUND,
            NOT_FOUND_CACHE,
            "not the section's current satellite map capture",
        ),
        Err(err) if err.is::<Busy>() => super::map::busy("satellite map tiles busy"),
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), key, "satellite map tile failed");
            plain(
                StatusCode::BAD_GATEWAY,
                NO_STORE,
                "satellite map tile upstream failed",
            )
        }
    }
}

/// The capture versions this node serves tiles at: `{"sections": {"<sx>,<sy>": "<version>", ...}}`.
async fn manifest(State(state): State<Shared>) -> Response {
    let mut local = BTreeMap::new();
    let mut cache = MANIFEST_CACHE;
    if let Some(root) = &state.settings.satellite_maps_published_dir {
        match published_sections(root).await {
            Ok(sections) => local = sections,
            Err(err) => {
                tracing::warn!(error = %err, "published satellite manifest read failed");
                if !serves_tiles(&state) {
                    return plain(
                        StatusCode::SERVICE_UNAVAILABLE,
                        NO_STORE,
                        "published satellite manifest unavailable",
                    );
                }
                cache = NO_STORE;
            }
        }
    }
    if !serves_tiles(&state) && local.is_empty() {
        return plain(
            StatusCode::NOT_FOUND,
            NO_STORE,
            "satellite map tiles off on this node",
        );
    }
    if serves_tiles(&state) && local.len() < (SECTIONS * SECTIONS) as usize {
        match state
            .satellite_maps
            .versions
            .current(None, || read_manifest(&state))
            .await
        {
            Ok(manifest) => {
                for ((sx, sy), version) in &manifest.sections {
                    local
                        .entry(format!("{sx},{sy}"))
                        .or_insert_with(|| version.clone());
                }
            }
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "satellite map manifest failed");
                cache = NO_STORE;
                if local.is_empty() {
                    return plain(
                        StatusCode::BAD_GATEWAY,
                        NO_STORE,
                        "satellite map manifest upstream failed",
                    );
                }
            }
        }
    }
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static(cache))],
        axum::Json(serde_json::json!({ "sections": local })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_keyed_without_escapes_or_commas() {
        let tile = Tile::parse("sections/3%2C3/2026-11-09-143044/5/12%2C12.jpg", "jpg").unwrap();
        assert_eq!(cache_key(&tile), "3_3/2026-11-09-143044/5/12_12.jpg");
        assert!(crate::filecache::valid_rel(&cache_key(&tile)));
    }

    #[test]
    fn a_manifest_keeps_its_usable_sections() {
        let sections = parse_manifest(
            br#"{"sections": {"0,0": "2026-11-09-143044", "7,7": "v2", "8,0": "v", "0,-1": "v", "1,1": "../x",
                "2,2": "", "x": "v", "3,3,3": "v", "4,4": null, "5,5": 7, "6,6": ["v"]}, "other": 1}"#,
        )
        .unwrap();
        assert_eq!(
            sections,
            HashMap::from([
                ((0, 0), "2026-11-09-143044".to_owned()),
                ((7, 7), "v2".to_owned())
            ])
        );
        assert!(parse_manifest(br#"{"sections": {"9,9": "v"}}"#).is_err());
        assert!(parse_manifest(br#"{"sections": {"4,4": null}}"#).is_err());
        assert!(parse_manifest(br#"{"sections": []}"#).is_err());
        assert!(parse_manifest(b"not json").is_err());
    }

    fn sections(version: &str) -> HashMap<(u32, u32), String> {
        HashMap::from([((3, 3), version.to_owned())])
    }

    fn tile_at(version: &str) -> Tile {
        Tile::parse(&format!("sections/3%2C3/{version}/5/12%2C12.jpg"), "jpg").unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_cold_manifest_read_allows_an_immediate_retry() {
        let versions = Versions::default();
        let mut read = Box::pin(versions.current(None, std::future::pending));
        assert!(futures::poll!(&mut read).is_pending());
        drop(read);
        let retry = versions
            .current(None, || async { Ok(sections("a")) })
            .await
            .unwrap();
        assert!(retry.names(&tile_at("a")));
    }

    /// The manifest is read once and trusted for five minutes; a version it lacks re-reads it at most every 30 seconds;
    /// a failed read keeps the last one, and with none held it fails the request.
    #[tokio::test(start_paused = true)]
    async fn the_manifest_is_reread_when_old_or_lacking_a_version_at_most_every_30_seconds() {
        let versions = Versions::default();
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let read = |answer: anyhow::Result<HashMap<(u32, u32), String>>| {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::ready(answer)
        };
        let reads_so_far = || reads.load(std::sync::atomic::Ordering::SeqCst);

        // with nothing held, a failed read fails the request, and the next read waits 30 seconds
        let failed = versions
            .current(Some(&tile_at("a")), || read(Err(anyhow::anyhow!("down"))))
            .await;
        assert!(failed.is_err());
        assert!(
            versions
                .current(None, || read(Ok(sections("a"))))
                .await
                .is_err()
        );
        assert_eq!(reads_so_far(), 1);
        tokio::time::advance(MANIFEST_RECHECK).await;

        let manifest = versions
            .current(Some(&tile_at("a")), || read(Ok(sections("a"))))
            .await
            .unwrap();
        assert!(manifest.names(&tile_at("a")));
        assert_eq!(reads_so_far(), 2);
        // trusted: no read for its own version, nor for another one within 30 seconds of the last read
        tokio::time::advance(Duration::from_secs(10)).await;
        versions
            .current(Some(&tile_at("a")), || read(Ok(sections("b"))))
            .await
            .unwrap();
        let manifest = versions
            .current(Some(&tile_at("b")), || read(Ok(sections("b"))))
            .await
            .unwrap();
        assert!(!manifest.names(&tile_at("b")));
        assert_eq!(reads_so_far(), 2);

        // 30 seconds after the last read, a version it lacks reads it again: a new capture
        tokio::time::advance(Duration::from_secs(20)).await;
        let manifest = versions
            .current(Some(&tile_at("b")), || read(Ok(sections("b"))))
            .await
            .unwrap();
        assert!(manifest.names(&tile_at("b")));
        assert_eq!(reads_so_far(), 3);

        // five minutes on it is read again even for its own version; a failed read keeps the last one
        tokio::time::advance(MANIFEST_TTL).await;
        let manifest = versions
            .current(Some(&tile_at("b")), || read(Err(anyhow::anyhow!("down"))))
            .await
            .unwrap();
        assert!(manifest.names(&tile_at("b")));
        assert_eq!(reads_so_far(), 4);
        versions
            .current(Some(&tile_at("b")), || read(Ok(sections("c"))))
            .await
            .unwrap();
        assert_eq!(
            reads_so_far(),
            4,
            "a failed read also waits 30 seconds for the next"
        );
    }

    fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
        response.headers().get(name).and_then(|v| v.to_str().ok())
    }

    #[test]
    fn each_outcome_answers_its_status_and_cache_policy() {
        let hit = answer(
            &Ok(Served::Hit(
                bytes::Bytes::from_static(&[0xFF, 0xD8]),
                Source::Upstream,
            )),
            "k",
        );
        assert_eq!(hit.status(), StatusCode::OK);
        assert_eq!(header(&hit, "cache-control"), Some(IMMUTABLE));
        assert_eq!(header(&hit, "content-type"), Some("image/jpeg"));
        assert_eq!(header(&hit, "x-satellite-source"), Some("upstream"));

        for not_found in [
            answer(&Ok(Served::Miss), "k"),
            answer(&Err(NotCurrent.into()), "k"),
        ] {
            assert_eq!(not_found.status(), StatusCode::NOT_FOUND);
            assert_eq!(header(&not_found, "cache-control"), Some(NOT_FOUND_CACHE));
        }

        // a busy node says when to come back and is never cached, even under context
        let busy = answer(&Err(anyhow::Error::new(Busy).context("abgen-cdn/x")), "k");
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(header(&busy, "retry-after"), Some("5"));
        assert_eq!(header(&busy, "cache-control"), Some(NO_STORE));

        let failed = answer(
            &Err(anyhow::anyhow!("not a single-level Basis KTX2 tile")),
            "k",
        );
        assert_eq!(failed.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(header(&failed, "cache-control"), Some(NO_STORE));
    }

    /// A transcoder that waits for the test to let it finish, counting the transcodes that have started.
    mod gate {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Condvar, Mutex};

        pub static STARTED: AtomicUsize = AtomicUsize::new(0);
        static OPEN: Mutex<bool> = Mutex::new(false);
        static TURN: Condvar = Condvar::new();

        pub fn held(_: &[u8]) -> Result<Vec<u8>, &'static str> {
            STARTED.fetch_add(1, Ordering::SeqCst);
            let mut open = OPEN.lock().unwrap();
            while !*open {
                open = TURN.wait(open).unwrap();
            }
            Ok(vec![0xFF, 0xD8, 0xFF])
        }

        pub fn open() {
            *OPEN.lock().unwrap() = true;
            TURN.notify_all();
        }

        pub fn started() -> usize {
            STARTED.load(Ordering::SeqCst)
        }
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    /// The transcode slot stays taken until the transcode ends, even when its request goes away; a read body waits for a
    /// transcode slot holding its upstream slot, so a read beyond the upstream slots never starts meanwhile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transcode_slots_outlive_their_requests_and_bodies_wait_on_their_upstream_slots() {
        // a failing assertion still lets the held transcodes end, or the runtime would wait on them forever
        struct OpenOnExit;
        impl Drop for OpenOnExit {
            fn drop(&mut self) {
                gate::open();
            }
        }
        let _open_on_exit = OpenOnExit;
        let dir = std::env::temp_dir().join(format!("satellite-maps-slots-{}", std::process::id()));
        let store = Arc::new(crate::filecache::FileCache::new(dir.clone(), u64::MAX));
        store.init().unwrap();
        let tiles = Arc::new(Tiles::with(
            Supply::new(store, MEM_CACHE_BYTES),
            2,
            1,
            gate::held,
        ));
        let body = || async { Ok(Some(vec![1u8, 2, 3])) };

        // A takes the one transcode slot; its request is then cancelled
        let a = tokio::spawn({
            let tiles = tiles.clone();
            async move { tiles.read_and_transcode(body).await }
        });
        until("A's transcode", || gate::started() == 1).await;
        a.abort();
        assert!(a.await.unwrap_err().is_cancelled());
        assert_eq!(
            tiles.transcodes.available_permits(),
            0,
            "the cancelled request's transcode still holds its slot"
        );
        assert_eq!(
            tiles.upstream_reads.available_permits(),
            2,
            "A let its upstream slot go once it had a transcode slot"
        );

        // B and C read their bodies and wait for the transcode slot, each holding an upstream slot
        let waiting: Vec<_> = (0..2)
            .map(|_| {
                let tiles = tiles.clone();
                tokio::spawn(async move { tiles.read_and_transcode(body).await })
            })
            .collect();
        until("B and C on their upstream slots", || {
            tiles.upstream_reads.available_permits() == 0
        })
        .await;
        // D cannot start its read: no upstream slot is free
        let read_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d = tokio::spawn({
            let (tiles, read_started) = (tiles.clone(), read_started.clone());
            async move {
                tiles
                    .read_and_transcode(move || async move {
                        read_started.store(true, std::sync::atomic::Ordering::SeqCst);
                        Ok(Some(vec![4u8]))
                    })
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !read_started.load(std::sync::atomic::Ordering::SeqCst),
            "no read beyond the upstream slots starts"
        );
        assert_eq!(
            gate::started(),
            1,
            "nothing else transcodes while A's transcode runs"
        );

        // A's transcode ends: the slot frees, and B, C and D each transcode in turn
        gate::open();
        until("the transcode slot back", || {
            tiles.transcodes.available_permits() == 1
                && tiles.upstream_reads.available_permits() == 2
                && gate::started() == 4
        })
        .await;
        for task in waiting {
            assert!(task.await.unwrap().unwrap().is_some());
        }
        assert!(d.await.unwrap().unwrap().is_some());
        let _ = std::fs::remove_dir_all(dir);
    }
}
