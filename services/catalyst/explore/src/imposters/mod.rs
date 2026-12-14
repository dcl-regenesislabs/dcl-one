//! The imposter supply for the bevy-explorer web client's distant LOD
//! (the old `catalyrst-bvimposters` single, port 5165, which the explorer
//! reaches at the `/bvimposters` prefix baked into its wasm):
//! `GET /imposters/realms/{realm}/{level}/{x},{y}.{crc}.zip` and the
//! `-spec.json` member of the same zip, served from a crc-keyed,
//! realm-independent zip store ([`crate::filecache`], its own
//! bounded directory beside the ONE hash-addressed store because the key is
//! tile + crc, not a content hash); the crc is the ETag, so there a matching
//! `If-None-Match` costs no store work (with publications, 304 answers only a
//! tile the request's realm is served, and `*` only an existing tile, apart
//! from a realm the table does not name, below);
//! `GET /status` reports the store.
//! A miss in the store is read through to the upstream imposter CDN
//! (`BVIMPOSTERS_UPSTREAM_URL`: the community CDN under `NODE_POSTURE=mirror`,
//! none on an island; temporary, until this node bakes its own tiles,
//! decentraland/dcl-one#1711), under the realm key its tiles are stored
//! under (`BVIMPOSTERS_UPSTREAM_REALM`; the crc derives only from scene entity
//! ids, so it is realm-independent and the realm of the request is ignored):
//! a fetched zip is checked against the requested key (its own spec must name
//! the requested crc and carry its spec member; that is a consistency check,
//! not authentication of the content) before any byte is served or lands in
//! the store, a tile outside the bake bounds is never fetched, at most
//! [`UPSTREAM_CONCURRENCY`] fetches run at once, an upstream miss (404/403) is
//! remembered for a minute, and an upstream failure or a zip that fails the
//! check answers 502 without being remembered. Past that, with `BVIMPOSTERS_BAKE_ENABLED` a miss
//! queues the tile for the engine's `impost` renderer ([`bake`]), unless its
//! bakes keep failing ([`quarantine`]), and the zips it writes land in the
//! store; off, the store holds what the upstream and an operator's seed
//! provide. Every other miss is a plain 404 (the explorer treats an absent
//! imposter as "none yet"). One periodic job sweeps interrupted landings and
//! evicts down to the byte budget.
//!
//! `IMPOSTERS_DIR` replaces that local store with durable, realm-specific
//! publications ([`crate::publication`],
//! `realms/<name>/<level>/<x>,<y>.<crc>.zip`), shared by every replica and
//! never evicted; the local store is then never created, and the pod keeps
//! archives only in its memory cache. `<name>` is a realm's canonical name
//! in the realm table ([`key::Realms`]: `BVIMPOSTERS_REALMS`, plus the
//! node's own addresses of the main realm under `PUBLIC_URL` and the
//! upstream's realm under `main` unless an entry names them). A request names a realm by that name or by a configured
//! spelling, as `<realm>`, `<realm>/` or `<realm>/about`, with any case of
//! scheme and host and with or without its default port
//! ([`key::same_realm`]); the table resolves it before anything else. A
//! realm it does not name (every world) is answered as on a node without
//! publications, except that nothing durable is kept: a zip is read through
//! to the upstream by tile and crc ([`unknown_realm`]) under the same
//! deadline and body cap, in [`UNKNOWN_REALM_CONCURRENCY`] slots of its own
//! (a request that waits past [`UNKNOWN_REALM_SLOT_WAIT`] for one answers
//! 503), once per key at a time, with its miss remembered for a minute, and
//! kept only in a memory cache of its own, apart from the one of the
//! upstream's realm (no publication, ledger row or bake); its spec and every
//! such request without an upstream are a 404. A known
//! realm is answered first from its own archive (no other realm's stands in
//! for it), read from `realms/<name>/` and then from the directories named
//! after its configured spellings, which are never written, verified
//! against its key on every read (a corrupt one is never served, and a
//! verified archive for its key replaces it through the store's repair,
//! decided under the key's ledger hold; a read changes nothing). The memory
//! cache and the upstream are keyed without a realm, so with publications on
//! they answer, of the table's realms, only requests of the upstream's realm
//! (none without an upstream); every other realm of the table is answered
//! from its publications alone.
//! Only a miss of `BVIMPOSTERS_BAKE_REALM` queues a bake, and a bake
//! publishes under that name the archives the renderer wrote for the realm
//! it loads, and no other. The upstream, bakes and seeds write only to
//! `realms/<name>/`. A table that fails its checks refuses startup.
//! When the ledger records other bytes for an upstream tile's key and its
//! published archive reads and verifies, the published archive is served
//! instead of the fetched one; a tile that cannot be published is served
//! without being kept, and a seed is published only under a realm of the
//! table that its operator names. The bake queue is then rows of
//! `ops.imposter_bakes` ([`bake_rows`]): every replica with the bake realm
//! queues its misses there without waiting, the baker claims them, and the
//! rows count each tile's failures and hold its cooldown; a bake works in
//! `IMPOSTER_BAKES_DIR`, which holds only its staging ([`bake`]). Without
//! `IMPOSTERS_DIR` all of this is as before, and `IMPOSTER_BAKES_DIR` only
//! moves the bake queue and staging out of the store root.
//!
//! Without publications the bake queue sits under the store root (or
//! `IMPOSTER_BAKES_DIR`) and one leased process bakes it: with a root local
//! to each process, the lease holder bakes its own
//! misses, and a store root shared between processes lets every replica's
//! misses reach it ([`bake`]). A local store refills from the upstream when
//! one is configured. The operator subcommands
//! `catalyst bvimposters seed <dir>` ([`seed`]) and `catalyst bvimposters
//! quarantine [list]` ([`quarantine_list::apply`]) work on the local store;
//! with `IMPOSTERS_DIR` the seed publishes instead and the quarantine refuses.

pub mod bake;
pub mod bake_rows;
pub mod key;
pub mod quarantine;
pub mod quarantine_list;
pub mod seed;
pub mod zips;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::shared::routing::get;
use anyhow::Context as _;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State as AxState};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::filecache::{FileCache, Served, Source, Supply};
use crate::jobs::{Jobs, PeriodicCfg};
use crate::publication::{IMPOSTERS, Ledger, Outcome, PublishedStore, Record, overlapping};
use key::{ImposterKey, parse_spec_request, parse_zip_request};

pub const DEFAULT_STORE_ROOT: &str = "/var/lib/catalyst/bvimposters";
pub const DEFAULT_STORE_MAX_BYTES: u64 = 21_474_836_480;
pub const DEFAULT_MEM_CACHE_BYTES: u64 = 268_435_456;
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(600);
pub const DEFAULT_UPSTREAM_REALM: &str = "https://realm-provider-ea.decentraland.org/main/about";
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(30);
/// A tile zip is a few MiB at most; anything past this is not one, whether
/// the upstream sends it or a bake leaves it.
pub(crate) const MAX_ARCHIVE_BYTES: usize = 64 << 20;
const UPSTREAM_BODY_CAP: usize = MAX_ARCHIVE_BYTES;
/// Upstream fetches in flight at once, across every tile of the table's realms.
const UPSTREAM_CONCURRENCY: usize = 8;
/// Upstream fetches in flight at once for the realms the table does not
/// name: slots of their own, so those requests never hold one of the
/// table's.
const UNKNOWN_REALM_CONCURRENCY: usize = 2;
/// How long a request of a realm the table does not name waits for one of
/// its slots before it answers 503.
const UNKNOWN_REALM_SLOT_WAIT: Duration = Duration::from_secs(5);

/// The old `BVIMPOSTERS_*` variables as `Config` carries them.
#[derive(Clone, Debug, Default)]
pub struct RawSettings {
    pub store_root: Option<String>,
    pub store_max_bytes: Option<u64>,
    pub mem_cache_bytes: Option<u64>,
    /// The imposter CDN a missed tile is read through from; unset or empty, none.
    pub upstream_url: Option<String>,
    /// The realm key the upstream's tiles are stored under; unset, the default.
    pub upstream_realm: Option<String>,
    /// `IMPOSTERS_DIR`: the durable publications; unset, none.
    pub publication_dir: Option<PathBuf>,
    /// `IMPOSTER_BAKES_DIR`: the bake workspace; unset, under the store root.
    pub bake_dir: Option<PathBuf>,
    /// `BVIMPOSTERS_REALMS`: each realm's name and spellings.
    pub realms: Vec<key::RealmEntry>,
    /// `PUBLIC_URL` when set: its about URL is a spelling of `main`.
    pub public_url: Option<String>,
    /// `BVIMPOSTERS_BAKE_REALM`: the canonical name the renderer bakes.
    pub bake_realm: Option<String>,
    pub bake: RawBakeSettings,
}

/// The old `BVIMPOSTERS_BAKE_*` / `BVIMPOSTERS_IMPOST_*` variables.
#[derive(Clone, Debug, Default)]
pub struct RawBakeSettings {
    pub enabled: bool,
    /// Strict generator confinement: protected storage roots; None leaves it off.
    pub confine: Option<Vec<PathBuf>>,
    pub wrapper: Option<String>,
    pub impost_bin: Option<String>,
    pub impost_server: Option<String>,
    pub impost_content_server: Option<String>,
    pub impost_sdk6_adaption_layer: Option<String>,
    pub queue_depth: Option<u64>,
    pub timeout_secs: Option<u64>,
    pub max_failures: Option<u64>,
    pub quarantine_secs: Option<u64>,
}

/// The upstream imposter CDN and the realm key its tiles live under.
/// Temporary: the read-through goes once this node bakes its own tiles
/// (decentraland/dcl-one#1711).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    /// No trailing slash.
    pub base: String,
    pub realm: String,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub store_root: PathBuf,
    pub store_max_bytes: u64,
    pub mem_cache_bytes: usize,
    /// Read-through for a missed tile; `None` = no upstream.
    pub upstream: Option<Upstream>,
    /// One upstream fetch's deadline, once it holds a slot.
    pub upstream_timeout: Duration,
    /// How long a request of a realm the table does not name waits for an
    /// upstream slot.
    pub unknown_realm_slot_wait: Duration,
    /// `IMPOSTERS_DIR`; `None` = the local store alone.
    pub publication_dir: Option<PathBuf>,
    /// `IMPOSTER_BAKES_DIR`; `None` = `bake/` and `tmp/` under the store root.
    pub bake_dir: Option<PathBuf>,
    /// The realm table's explicit entries; read only with publications.
    pub realms: Vec<key::RealmEntry>,
    /// The node's public URL, whose about URL is a spelling of `main`.
    pub public_url: Option<String>,
    /// The canonical name whose misses queue a bake and whose archives a
    /// bake publishes; read only with publications.
    pub bake_realm: Option<String>,
    /// Bake-on-miss; `None` = off.
    pub bake: Option<bake::BakeConfig>,
    /// `BVIMPOSTERS_BAKE_QUEUE_DEPTH`, 1 or 2: with publications, the rows
    /// queued or baking across the fleet, which every replica reads.
    pub bake_queue_depth: usize,
    pub bake_max_failures: u32,
    pub bake_quarantine_secs: u64,
}

impl Settings {
    pub fn resolve(raw: RawSettings) -> anyhow::Result<Self> {
        let non_empty = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let store_root = PathBuf::from(
            non_empty(&raw.store_root).unwrap_or_else(|| DEFAULT_STORE_ROOT.to_string()),
        );
        let upstream = match non_empty(&raw.upstream_url) {
            Some(url) => {
                let base = url.trim_end_matches('/').to_string();
                anyhow::ensure!(
                    base.starts_with("http://") || base.starts_with("https://"),
                    "BVIMPOSTERS_UPSTREAM_URL must be an http(s) URL"
                );
                Some(Upstream {
                    base,
                    realm: non_empty(&raw.upstream_realm)
                        .unwrap_or_else(|| DEFAULT_UPSTREAM_REALM.to_string()),
                })
            }
            None => None,
        };
        for (name, dir) in [
            ("IMPOSTERS_DIR", &raw.publication_dir),
            ("IMPOSTER_BAKES_DIR", &raw.bake_dir),
        ] {
            if let Some(dir) = dir {
                anyhow::ensure!(dir.is_absolute(), "{name} must be absolute");
            }
        }
        if let Some(published) = &raw.publication_dir {
            anyhow::ensure!(
                !raw.bake.enabled || raw.bake_dir.is_some(),
                "BVIMPOSTERS_BAKE_ENABLED with IMPOSTERS_DIR requires IMPOSTER_BAKES_DIR"
            );
            if let Some(bakes) = &raw.bake_dir {
                anyhow::ensure!(
                    !overlapping(bakes, published),
                    "IMPOSTER_BAKES_DIR must lie outside IMPOSTERS_DIR: bake work stays local"
                );
            }
        }
        let bake_queue_depth =
            crate::casts::to_usize(raw.bake.queue_depth.unwrap_or(1).clamp(1, 2));
        // Strict confinement's jobs must be canonical children of the root it verified.
        let mut bake_dir = raw.bake_dir.clone();
        let bake = if raw.bake.enabled {
            let server = non_empty(&raw.bake.impost_server)
                .context("BVIMPOSTERS_IMPOST_SERVER (the realm the renderer loads) is required with BVIMPOSTERS_BAKE_ENABLED")?;
            anyhow::ensure!(
                raw.publication_dir.is_none()
                    || key::realm_dir_of(&key::renderer_realm(&server)).is_some(),
                "BVIMPOSTERS_IMPOST_SERVER names no renderer output directory with IMPOSTERS_DIR: \
                 its about URL must stay within 255 bytes once percent-encoded"
            );
            let confined = if let Some(protected) = &raw.bake.confine {
                anyhow::ensure!(
                    non_empty(&raw.bake.wrapper).is_none(),
                    "GENERATOR_CONFINEMENT=strict requires the imposter baker without a display wrapper"
                );
                let root = raw
                    .bake_dir
                    .as_ref()
                    .context("GENERATOR_CONFINEMENT=strict requires IMPOSTER_BAKES_DIR")?;
                let root = std::fs::canonicalize(root)
                    .with_context(|| format!("resolving IMPOSTER_BAKES_DIR {}", root.display()))?;
                bake_dir = Some(root.clone());
                let mut protected = protected.clone();
                match &raw.publication_dir {
                    Some(published) => protected.push(published.clone()),
                    None => protected.push(store_root.clone()),
                }
                Some(Arc::new(
                    crate::shared::generator_work::open_confined(
                        &root,
                        &protected,
                        crate::shared::generator_work::GpuAccess::CharDevices,
                    )
                    .context("IMPOSTER_BAKES_DIR confinement")?,
                ))
            } else {
                None
            };
            Some(bake::BakeConfig {
                confined,
                wrapper: non_empty(&raw.bake.wrapper).unwrap_or_default(),
                bin: non_empty(&raw.bake.impost_bin).unwrap_or_else(|| "impost".to_string()),
                server,
                content_server: non_empty(&raw.bake.impost_content_server).unwrap_or_default(),
                sdk6_adaption_layer: non_empty(&raw.bake.impost_sdk6_adaption_layer)
                    .unwrap_or_default(),
                timeout: raw
                    .bake
                    .timeout_secs
                    .filter(|s| *s > 0)
                    .map_or(bake::DEFAULT_TIMEOUT, Duration::from_secs),
                queue_depth: bake_queue_depth,
                poll: bake::POLL,
            })
        } else {
            None
        };
        let settings = Self {
            store_root,
            store_max_bytes: raw
                .store_max_bytes
                .filter(|b| *b > 0)
                .unwrap_or(DEFAULT_STORE_MAX_BYTES),
            mem_cache_bytes: crate::casts::to_usize(
                raw.mem_cache_bytes
                    .filter(|b| *b > 0)
                    .unwrap_or(DEFAULT_MEM_CACHE_BYTES),
            ),
            upstream,
            upstream_timeout: UPSTREAM_TIMEOUT,
            unknown_realm_slot_wait: UNKNOWN_REALM_SLOT_WAIT,
            publication_dir: raw.publication_dir,
            bake_dir,
            realms: raw.realms,
            public_url: non_empty(&raw.public_url),
            bake_realm: non_empty(&raw.bake_realm),
            bake,
            bake_queue_depth,
            bake_max_failures: raw
                .bake
                .max_failures
                .filter(|n| *n > 0)
                .map_or(3, |n| u32::try_from(n).unwrap_or(u32::MAX)),
            bake_quarantine_secs: raw.bake.quarantine_secs.unwrap_or(86_400),
        };
        settings.realm_table()?;
        Ok(settings)
    }

    /// The realm table of the publications, checked: the explicit entries
    /// with the node's own addresses under `public_url` and the upstream's
    /// realm. The bake realm
    /// must be in it, and a baker must have one. Empty without publications,
    /// where no request is resolved.
    pub fn realm_table(&self) -> anyhow::Result<key::Realms> {
        if self.publication_dir.is_none() {
            return Ok(key::Realms::default());
        }
        let table = key::Realms::build(
            &self.realms,
            self.public_url.as_deref(),
            self.upstream.as_ref().map(|up| up.realm.as_str()),
        )?;
        match &self.bake_realm {
            Some(name) => anyhow::ensure!(
                table.contains(name),
                "BVIMPOSTERS_BAKE_REALM {name:?} is no realm of BVIMPOSTERS_REALMS"
            ),
            None => anyhow::ensure!(
                self.bake.is_none(),
                "BVIMPOSTERS_BAKE_ENABLED with IMPOSTERS_DIR requires BVIMPOSTERS_BAKE_REALM"
            ),
        }
        Ok(table)
    }

    pub fn for_tests(store_root: PathBuf) -> Self {
        Self {
            store_root,
            store_max_bytes: u64::MAX,
            mem_cache_bytes: 64 << 20,
            upstream: None,
            upstream_timeout: UPSTREAM_TIMEOUT,
            unknown_realm_slot_wait: UNKNOWN_REALM_SLOT_WAIT,
            publication_dir: None,
            bake_dir: None,
            realms: Vec::new(),
            public_url: None,
            bake_realm: None,
            bake: None,
            bake_queue_depth: 1,
            bake_max_failures: 3,
            bake_quarantine_secs: 86_400,
        }
    }
}

/// Where missed tiles are queued and who bakes them.
pub enum Baker {
    /// Without publications: marker files under the store root or
    /// `IMPOSTER_BAKES_DIR`, baked by this process ([`bake::BakeQueue`]).
    Files(Arc<bake::BakeQueue>),
    /// With publications: rows of `ops.imposter_bakes`, which every replica
    /// with the bake realm fills and the baker drains ([`bake_rows`]).
    Rows(Arc<bake_rows::RowBakes>),
}

pub struct State {
    pub settings: Settings,
    /// The pod-local store, only without publications: with them every
    /// archive lives in `published` alone.
    pub store: Option<Arc<FileCache>>,
    pub supply: Supply<ImposterKey>,
    /// `IMPOSTERS_DIR`: the realm-specific durable publications.
    pub published: Option<PublishedStore>,
    /// With publications on, the one realm of the table the memory cache and upstream
    /// answer for: the upstream realm's canonical name.
    store_realm: Option<String>,
    /// The realm table; empty without publications.
    realms: key::Realms,
    /// The bake failure quarantine of the local store (`quarantine.json` in
    /// its root); with publications the bake rows count failures instead.
    pub quarantine: Arc<quarantine::Quarantine>,
    pub bake: Option<Baker>,
    /// Asks the upstream imposter CDN: the node's shared guarded client.
    http: crate::http::Outbound,
    /// Bounds the upstream fetches in flight for the table's realms.
    upstream_slots: tokio::sync::Semaphore,
    /// With publications, what the realms the table does not name are
    /// served from: the upstream's archives by tile and crc, in memory only,
    /// apart from `supply` so that no copy of it stands in for a
    /// publication of the upstream's realm.
    unknown_supply: Supply<ImposterKey>,
    /// Bounds the upstream fetches in flight for those realms.
    unknown_slots: tokio::sync::Semaphore,
}

/// Every upstream slot of a request's class stayed taken past its wait.
#[derive(Debug)]
struct UpstreamBusy;

impl std::fmt::Display for UpstreamBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("every imposter upstream slot stayed taken")
    }
}

impl std::error::Error for UpstreamBusy {}

pub type Shared = Arc<State>;

/// A request named a realm the table does not have.
struct UnknownRealm;

impl State {
    /// Creates the store directories and runs the boot sweep. `bake_rows`
    /// is the bake queue of the publications; a node without them never
    /// asks it.
    pub async fn new(
        settings: Settings,
        http: crate::http::Outbound,
        ledger: Arc<dyn Ledger>,
        bake_rows: Arc<dyn bake_rows::BakeRows>,
    ) -> anyhow::Result<Shared> {
        let published = settings
            .publication_dir
            .clone()
            .map(|root| {
                PublishedStore::open(root.clone(), IMPOSTERS, ledger.clone()).with_context(|| {
                    format!("opening the imposter publications at {}", root.display())
                })
            })
            .transpose()?;
        let store = match &published {
            Some(_) => {
                crate::publication::warn_left_behind(
                    "BVIMPOSTERS_STORE_ROOT",
                    &settings.store_root,
                    "IMPOSTERS_DIR",
                );
                None
            }
            None => {
                let store = Arc::new(FileCache::new(
                    settings.store_root.clone(),
                    settings.store_max_bytes,
                ));
                store.init().with_context(|| {
                    format!(
                        "initializing the imposter store at {}",
                        settings.store_root.display()
                    )
                })?;
                let sweep = store.clone();
                tokio::task::spawn_blocking(move || sweep.maintenance_pass())
                    .await
                    .context("imposter store boot sweep")?;
                Some(store)
            }
        };
        tracing::info!(
            store = store
                .as_ref()
                .map(|_| settings.store_root.display().to_string()),
            publications = settings
                .publication_dir
                .as_ref()
                .map(|d| d.display().to_string()),
            budget_bytes = settings.store_max_bytes,
            bake = settings.bake.is_some(),
            upstream = settings.upstream.as_ref().map(|u| u.base.as_str()),
            upstream_realm = settings.upstream.as_ref().map(|u| u.realm.as_str()),
            "imposter supply"
        );
        let quarantine = Arc::new(quarantine::Quarantine::load(
            settings.store_root.join("quarantine.json"),
            settings.bake_max_failures,
            settings.bake_quarantine_secs,
        ));
        let realms = settings.realm_table()?;
        if published.is_some() && realms.is_empty() {
            tracing::warn!(
                "the imposter realm table is empty (BVIMPOSTERS_REALMS, PUBLIC_URL): every request is a 404"
            );
        }
        if let Some(root) = settings.publication_dir.clone() {
            let read = realms.all_read_dirs();
            let (unread, more) =
                tokio::task::spawn_blocking(move || unread_realm_dirs(&root, &read))
                    .await
                    .context("listing the imposter realm directories")?;
            if !unread.is_empty() {
                tracing::warn!(
                    directories = ?unread,
                    more,
                    "IMPOSTERS_DIR holds realm directories no realm of the table reads: their archives are never served (list each spelling used before in BVIMPOSTERS_REALMS)"
                );
            }
        }
        let store_realm = settings
            .upstream
            .as_ref()
            .and_then(|up| realms.resolve(&up.realm))
            .map(str::to_string);
        let bake = match (&store, &published, settings.bake.clone()) {
            (Some(store), _, Some(cfg)) => {
                tracing::info!(bin = %cfg.bin, server = %cfg.server, queue_depth = cfg.queue_depth, "imposter bake-on-miss enabled");
                let target = bake::BakeTarget::new(store.clone(), settings.bake_dir.clone());
                Some(Baker::Files(bake::BakeQueue::new(
                    cfg,
                    target,
                    quarantine.clone(),
                )))
            }
            (Some(_), _, None) => None,
            // The table check leaves no baker without a bake realm.
            (None, Some(published), cfg) => match settings.bake_realm.clone() {
                Some(name) => {
                    let baker = match cfg {
                        Some(cfg) => {
                            tracing::info!(bin = %cfg.bin, server = %cfg.server, realm = %name, "imposter bake-on-miss enabled");
                            let target = bake::BakeTarget::shared(
                                settings.bake_dir.clone().context(
                                    "imposter bakes with publications need IMPOSTER_BAKES_DIR",
                                )?,
                                published.clone(),
                                bake::BakeRealm {
                                    renderer: key::renderer_realm(&cfg.server),
                                    name: name.clone(),
                                },
                            );
                            Some((cfg, target))
                        }
                        None => None,
                    };
                    let mut policy = bake_rows::Policy::new(
                        settings.bake_max_failures,
                        Duration::from_secs(settings.bake_quarantine_secs),
                        baker
                            .as_ref()
                            .map_or(bake::DEFAULT_TIMEOUT, |(cfg, _)| cfg.timeout),
                    );
                    if let Some((cfg, _)) = &baker {
                        policy.poll = cfg.poll;
                    }
                    Some(Baker::Rows(bake_rows::RowBakes::new(
                        bake_rows,
                        name,
                        settings.bake_queue_depth,
                        policy,
                        baker,
                    )))
                }
                None => None,
            },
            (None, None, _) => unreachable!("a store exists without publications"),
        };
        let supply = match (&store, &published) {
            (Some(store), _) => Supply::new(store.clone(), settings.mem_cache_bytes),
            // The publication is read (verified) by `read_published` first; an
            // unverified second read here could serve a corrupt archive.
            (None, Some(_)) => Supply::memory(settings.mem_cache_bytes),
            (None, None) => unreachable!("a store exists without publications"),
        };
        let unknown_supply = Supply::memory(settings.mem_cache_bytes);
        Ok(Arc::new(Self {
            supply,
            unknown_supply,
            published,
            store_realm,
            realms,
            settings,
            store,
            quarantine,
            bake,
            http,
            upstream_slots: tokio::sync::Semaphore::new(UPSTREAM_CONCURRENCY),
            unknown_slots: tokio::sync::Semaphore::new(UNKNOWN_REALM_CONCURRENCY),
        }))
    }

    /// The supply's name for `key`: the store's realm-free file, or with
    /// publications the upstream realm's publication (only logged there).
    fn supply_rel(&self, key: &ImposterKey) -> String {
        match &self.store_realm {
            Some(realm) => key.published_rel(realm),
            None => key.rel(),
        }
    }

    /// The canonical name of a request's encoded `realm`: `Ok(None)` without
    /// publications, where no request is resolved, and `Err` for a realm the
    /// table does not name.
    fn resolve(&self, realm: &str) -> Result<Option<&str>, UnknownRealm> {
        if self.published.is_none() {
            return Ok(None);
        }
        self.realms
            .resolve_encoded(realm)
            .map(Some)
            .ok_or(UnknownRealm)
    }

    /// Whether the supply (memory cache, store or upstream) may answer a
    /// request of the resolved `realm`: always without publications (the
    /// legacy behaviour), else of the table's realms only the upstream's own
    /// ([`unknown_realm`] reads the upstream for the others).
    fn realm_free_serves(&self, realm: Option<&str>) -> bool {
        self.published.is_none() || (realm.is_some() && realm == self.store_realm.as_deref())
    }

    /// Queues a bake of a tile missed in the resolved `realm`, inside the
    /// bake bounds, without waiting. With publications, only a miss of the
    /// bake realm (`BVIMPOSTERS_BAKE_REALM`) asks: a bake publishes under no
    /// other. The row's class is read from the ledger first, detached
    /// ([`tile_published`]): a tile with an archive under any crc is a
    /// rebake, which waits behind every tile never baked.
    fn maybe_enqueue_bake_for(&self, realm: Option<&str>, tile: key::TileKey) {
        if !key::within_bake_bounds(&tile) {
            return;
        }
        match &self.bake {
            None => {}
            Some(Baker::Rows(rows)) => {
                let Some(realm) = realm.filter(|r| Some(*r) == self.settings.bake_realm.as_deref())
                else {
                    return;
                };
                let (published, dirs) = (self.published.clone(), self.realms.read_dirs(realm));
                rows.enqueue_classified(tile, tile_published(published, dirs, tile));
            }
            Some(Baker::Files(queue)) => {
                if self.quarantine.is_quarantined(&tile) {
                    tracing::info!(tile = %tile.label(), "bake suppressed, tile quarantined");
                } else if queue.enqueue(tile) {
                    tracing::info!(tile = %tile.label(), "bake enqueued");
                }
            }
        }
    }

    /// The sweep + eviction pass every ten minutes, after the boot pass, and
    /// the publications' hourly staging sweep.
    pub fn spawn_jobs(self: &Arc<Self>, jobs: &Jobs) {
        let bakes = match &self.bake {
            Some(Baker::Files(_)) => true,
            Some(Baker::Rows(rows)) => rows.bakes(),
            None => false,
        };
        if bakes && !jobs.fleet_jobs() {
            tracing::warn!(
                "this replica is configured to bake imposters but stands fleet jobs down (FLEET_JOBS_ENABLED=false): it does not take the imposters-bake lease and never bakes"
            );
        }
        match &self.bake {
            Some(Baker::Files(queue)) => queue.spawn_worker(jobs),
            Some(Baker::Rows(rows)) => rows.spawn_jobs(jobs),
            None => {}
        }
        if let Some(published) = self.published.clone() {
            published.spawn_staging_sweep(jobs, "imposters-staging-sweep");
        }
        let Some(store) = self.store.clone() else {
            return;
        };
        jobs.spawn_periodic(
            "imposters-maintenance",
            PeriodicCfg::every(MAINTENANCE_INTERVAL).after_first_interval(),
            move |_ctx| {
                let store = store.clone();
                async move {
                    tokio::task::spawn_blocking(move || store.maintenance_pass())
                        .await
                        .context("imposter store maintenance")?;
                    Ok(())
                }
            },
        );
    }
}

/// How many unread realm directories the startup warning names.
const UNREAD_DIRS_LISTED: usize = 20;

/// The directories under `<root>/realms` that are not in `read`: at most
/// [`UNREAD_DIRS_LISTED`] names, sorted, and how many more there are.
fn unread_realm_dirs(
    root: &std::path::Path,
    read: &std::collections::HashSet<String>,
) -> (Vec<String>, usize) {
    let Ok(entries) = std::fs::read_dir(root.join("realms")) else {
        return (Vec::new(), 0);
    };
    let mut unread: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !read.contains(name))
        .collect();
    unread.sort();
    let more = unread.len().saturating_sub(UNREAD_DIRS_LISTED);
    unread.truncate(UNREAD_DIRS_LISTED);
    (unread, more)
}

#[cfg(test)]
impl State {
    /// The queued tiles and the one baking, once this pod's enqueues ended.
    pub(crate) async fn bake_queue(&self) -> (Vec<key::TileKey>, Option<key::TileKey>) {
        match &self.bake {
            Some(Baker::Files(queue)) => queue.snapshot(),
            Some(Baker::Rows(rows)) => {
                let snapshot = rows.settled().await;
                (snapshot.queued, snapshot.baking.first().copied())
            }
            None => Default::default(),
        }
    }

    pub(crate) fn bake_target(&self) -> &bake::BakeTarget {
        match &self.bake {
            Some(Baker::Files(queue)) => queue.target(),
            Some(Baker::Rows(rows)) => rows.target().expect("this pod bakes"),
            None => panic!("this pod has no baker"),
        }
    }
}

/// `/status`, `/ping` and the tile route; mounted under `/bvimposters`.
/// Whether the ledger records an archive of `tile` under any crc in one of
/// the realm's directories `dirs`: one index probe per directory. Nothing of
/// the request but its tile is asked.
async fn tile_published(
    published: Option<PublishedStore>,
    dirs: Vec<String>,
    tile: key::TileKey,
) -> anyhow::Result<bool> {
    let Some(published) = published else {
        return Ok(false);
    };
    for dir in dirs {
        if published
            .records_under(&tile.published_prefix(&dir))
            .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/status", get(status))
        .route("/ping", get(|| async { "ok" }))
        .route("/imposters/realms/{realm}/{level}/{file}", get(imposter))
        .with_state(state)
}

async fn status(AxState(state): AxState<Shared>) -> Response {
    let usage = state.store.as_ref().map(|store| store.usage_snapshot());
    let mut rebakes = Vec::new();
    let (bake_enabled, bake_queue, bake_inflight, quarantine) = match &state.bake {
        Some(Baker::Rows(rows)) => {
            let snapshot = rows.snapshot().await;
            let refused = snapshot
                .refused
                .iter()
                .map(|r| json!({ "key": r.tile.label(), "until": r.until, "failures": r.failures }))
                .collect();
            rebakes = snapshot.rebakes;
            (
                rows.bakes(),
                snapshot.queued,
                snapshot.baking.first().copied(),
                refused,
            )
        }
        files => {
            let (queue, inflight) = match files {
                Some(Baker::Files(queue)) => queue.snapshot(),
                _ => Default::default(),
            };
            let quarantine: Vec<_> = state
                .quarantine
                .entries()
                .into_iter()
                .map(|(key, entry)| {
                    json!({ "key": key, "until": entry.until, "failures": entry.failures })
                })
                .collect();
            (files.is_some(), queue, inflight, quarantine)
        }
    };
    axum::Json(json!({
        "store_bytes": usage.as_ref().map(|u| u.bytes),
        "store_entries": usage.as_ref().map(|u| u.entries),
        "budget_bytes": state.store.as_ref().map(|store| store.max_bytes()),
        "bake_enabled": bake_enabled,
        "publications": state.published.is_some(),
        "bake_queue": bake_queue.iter().map(key::TileKey::label).collect::<Vec<_>>(),
        "bake_queue_rebakes": rebakes.iter().map(key::TileKey::label).collect::<Vec<_>>(),
        "bake_inflight": bake_inflight.map(|tile| tile.label()),
        "quarantine": quarantine,
    }))
    .into_response()
}

/// The upstream's URL of a tile: its store layout
/// (`/imposters/realms/{realm}/{level}/{x},{y}.{crc}.zip`) with the realm
/// percent-encoded as one path segment and every `%` encoded again, as the
/// engine builds it.
pub fn upstream_zip_url(up: &Upstream, key: &ImposterKey) -> String {
    let realm = urlencoding::encode(&up.realm).replace('%', "%25");
    format!("{}/imposters/realms/{realm}/{}", up.base, key.rel())
}

/// `Ok(None)` for an upstream 404/403, remembered as a miss; `Err` for a
/// failing upstream and for a zip that fails [`verify_archive`], neither
/// remembered. `Outbound::get` runs the SSRF guard on the host and on every
/// redirect hop.
async fn fetch_upstream(state: &State, key: &ImposterKey) -> anyhow::Result<Option<Vec<u8>>> {
    fetch_upstream_in(state, key, &state.upstream_slots, None).await
}

/// [`fetch_upstream`] under one of `slots`, waiting for it until `deadline`
/// at most ([`UpstreamBusy`] past it).
async fn fetch_upstream_in(
    state: &State,
    key: &ImposterKey,
    slots: &tokio::sync::Semaphore,
    deadline: Option<tokio::time::Instant>,
) -> anyhow::Result<Option<Vec<u8>>> {
    let Some(up) = &state.settings.upstream else {
        return Ok(None);
    };
    let url = upstream_zip_url(up, key);
    let shown = crate::api::mirror::shown(&url);
    let _slot = match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, slots.acquire())
            .await
            .map_err(|_| UpstreamBusy)?,
        None => slots.acquire().await,
    }
    .context("imposter upstream slots closed")?;
    let resp = state
        .http
        .get(&url)
        .timeout(state.settings.upstream_timeout)
        .send()
        .await
        .with_context(|| format!("{shown}: request failed"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::FORBIDDEN {
        return Ok(None);
    }
    if !status.is_success() {
        anyhow::bail!("{shown} answered {status}");
    }
    let body = crate::http::read_body_capped(resp, UPSTREAM_BODY_CAP)
        .await
        .with_context(|| format!("{shown}: reading the body"))?;
    verify_archive(&body, key).with_context(|| format!("{shown}: archive failed its check"))?;
    Ok(Some(body))
}

/// The bytes to serve for a verified upstream archive of `key`, and whether
/// they are the published copy: with publications, when the ledger records
/// other bytes for the upstream realm's key and the archive published there
/// verifies, that archive, and an error ([`crate::publication::Unreadable`])
/// when it could not be read; otherwise the fetched bytes, also when the
/// ledger cannot be read or the published archive is absent or fails its
/// check (a repair replaces that one).
async fn prefer_published(
    state: &State,
    key: &ImposterKey,
    fetched: Vec<u8>,
) -> anyhow::Result<(Vec<u8>, bool)> {
    let (Some(published), Some(dir)) = (&state.published, &state.store_realm) else {
        return Ok((fetched, false));
    };
    let rel = key.published_rel(dir);
    match published.recorded(&rel).await {
        Ok(Some(record)) if record.sha256 != Record::of(&fetched).sha256 => {}
        Ok(_) => return Ok((fetched, false)),
        Err(e) => {
            tracing::warn!(key = rel, error = %format!("{e:#}"), "imposter ledger unreadable; serving the fetched archive");
            return Ok((fetched, false));
        }
    }
    let check = *key;
    match published
        .read_verified(&rel, move |bytes| verify_archive(bytes, &check))
        .await
        .context("the upstream imposter archive differs from the published one")?
    {
        Some(kept) => {
            tracing::error!(
                key = rel,
                "upstream imposter archive conflicts with its publication; serving the published copy"
            );
            Ok((kept, true))
        }
        None => Ok((fetched, false)),
    }
}

/// Whether `bytes` are an archive of `key` that may be served: the zip
/// matches the key and carries its spec.
pub(crate) fn verify_archive(bytes: &[u8], key: &ImposterKey) -> anyhow::Result<()> {
    zips::verify_zip(bytes, key)?;
    zips::extract_spec(bytes, key)?.context("no spec member")?;
    Ok(())
}

/// The archive published for the resolved `realm`, if any: its directory,
/// then those of its configured spellings ([`key::Realms::read_dirs`]).
/// Verified against its key (a corrupt one is reported absent and left in
/// place for [`publish_verified`] to repair). An error when no spelling
/// holds a readable archive and one of them could not be read
/// ([`crate::publication::Unreadable`]): the tile may be published.
async fn read_published(
    state: &State,
    realm: Option<&str>,
    key: &ImposterKey,
) -> anyhow::Result<Option<Bytes>> {
    let (Some(published), Some(realm)) = (state.published.as_ref(), realm) else {
        return Ok(None);
    };
    let mut unreadable = None;
    for dir in state.realms.read_dirs(realm) {
        let check = *key;
        let read = published
            .read_verified(&key.published_rel(&dir), move |bytes| {
                verify_archive(bytes, &check)
            })
            .await;
        match read {
            Ok(Some(bytes)) => return Ok(Some(Bytes::from(bytes))),
            Ok(None) => {}
            Err(e) => unreadable = Some(e),
        }
    }
    unreadable.map_or(Ok(None), Err)
}

/// The answer for a tile whose published archive could not be read: the
/// tile may be published, so no miss and no bake.
fn unreadable() -> Response {
    crate::api::map::busy("imposter publication unreadable")
}

/// Publishes `bytes` under the key once they pass [`verify_archive`]; bytes
/// that fail it are refused with an error before the publication is touched,
/// whether the key is absent, identical or taken. A different archive already
/// published under the key is replaced only when it fails [`verify_archive`]
/// or no longer matches its record; a healthy one is kept and reported, never
/// overwritten (see [`crate::publication`]).
pub(crate) async fn publish_verified(
    published: &PublishedStore,
    rel: &str,
    key: &ImposterKey,
    bytes: Bytes,
) -> anyhow::Result<Outcome> {
    verify_archive(&bytes, key)
        .with_context(|| format!("{rel}: refusing to publish an invalid imposter archive"))?;
    let check = *key;
    let outcome = published
        .repair(rel, bytes, move |b| verify_archive(b, &check))
        .await?;
    if let Outcome::Conflict(_) = outcome {
        tracing::error!(key = rel, "imposter archive conflicts with its publication");
    }
    Ok(outcome)
}

/// Keeps an upstream zip: in the local store, or with publications on,
/// published under the upstream realm's canonical name. A
/// zip that cannot be kept is still served (see [`Supply::get_into`]).
async fn land_upstream(state: &State, key: &ImposterKey, bytes: Bytes) -> anyhow::Result<Outcome> {
    match (&state.store, &state.published, &state.store_realm) {
        (Some(store), _, _) => store
            .land(&key.rel(), &bytes)
            .await
            .map(|()| Outcome::Placed),
        (None, Some(published), Some(dir)) => {
            publish_verified(published, &key.published_rel(dir), key, bytes).await
        }
        _ => Ok(Outcome::Placed),
    }
}

pub async fn imposter(
    AxState(state): AxState<Shared>,
    Path((realm, level, file)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Ok(realm) = state.resolve(&realm) else {
        return unknown_realm(&state, &level, &file, &headers).await;
    };
    if file.ends_with("-spec.json") {
        return spec(&state, realm, &level, &file).await;
    }
    let Some(key) = parse_zip_request(&level, &file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // The realm-free store names a crc's bytes by the crc alone; publications
    // answer 304 only for a tile they serve the request's realm.
    if state.published.is_none() && etag_matches(&headers, key.crc, false) {
        return not_modified(key.crc);
    }
    // A published archive that could not be read still asks the upstream, and
    // never queues a bake: the tile may be published.
    let stored_unreadable = match read_published(&state, realm, &key).await {
        Ok(Some(bytes)) => {
            if etag_matches(&headers, key.crc, true) {
                return not_modified(key.crc);
            }
            return zip_response(bytes, key.crc, Source::Published);
        }
        Ok(None) => false,
        Err(_) => true,
    };
    if !state.realm_free_serves(realm) {
        if stored_unreadable {
            return unreadable();
        }
        state.maybe_enqueue_bake_for(realm, key.tile);
        return StatusCode::NOT_FOUND.into_response();
    }
    let from_publication = std::sync::atomic::AtomicBool::new(false);
    let served = if state.settings.upstream.is_some() && key::within_bake_bounds(&key.tile) {
        state
            .supply
            .get_into(
                &key,
                &state.supply_rel(&key),
                || async {
                    let Some(fetched) = fetch_upstream(&state, &key).await? else {
                        return Ok(None);
                    };
                    let (bytes, kept) = prefer_published(&state, &key, fetched).await?;
                    from_publication.store(kept, std::sync::atomic::Ordering::Relaxed);
                    Ok(Some(bytes))
                },
                |_| Ok(()),
                {
                    let state = state.clone();
                    move |bytes| async move { land_upstream(&state, &key, bytes).await }
                },
            )
            .await
    } else {
        // No upstream, or a tile outside the bake bounds (never fetched): the
        // store alone, so a tile baked meanwhile is never hidden behind a
        // remembered miss.
        state.supply.get_stored(&state.supply_rel(&key)).await
    };
    match served {
        Ok(Served::Hit(bytes, source)) => {
            if etag_matches(&headers, key.crc, true) {
                return not_modified(key.crc);
            }
            let source = if from_publication.load(std::sync::atomic::Ordering::Relaxed) {
                Source::Published
            } else {
                source
            };
            zip_response(bytes, key.crc, source)
        }
        Ok(Served::Miss) if stored_unreadable => unreadable(),
        Ok(Served::Miss) => {
            state.maybe_enqueue_bake_for(realm, key.tile);
            StatusCode::NOT_FOUND.into_response()
        }
        Err(err) if stored_unreadable || err.is::<crate::publication::Unreadable>() => {
            tracing::warn!(error = %format!("{err:#}"), key = %key.rel(), "imposter publication unreadable");
            unreadable()
        }
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), key = %key.rel(), "imposter upstream failed");
            state.maybe_enqueue_bake_for(realm, key.tile);
            (StatusCode::BAD_GATEWAY, "imposter upstream failed").into_response()
        }
    }
}

/// A realm the table does not name: the upstream's archive of the tile and
/// crc, or a 404, from [`State::unknown_supply`] (a memory copy, one fetch
/// per key at a time, an upstream miss remembered for a minute), never
/// published, recorded or baked. No publication is read, since no other
/// realm's archive stands in for one. The fetch takes one of
/// [`UNKNOWN_REALM_CONCURRENCY`] slots of its own, and a request that cannot
/// have one within [`Settings::unknown_realm_slot_wait`] of its arrival
/// answers 503. A tile outside the bake bounds is never fetched; the crc's
/// ETag answers 304 before any fetch.
async fn unknown_realm(state: &State, level: &str, file: &str, headers: &HeaderMap) -> Response {
    let Some(key) = parse_zip_request(level, file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if state.settings.upstream.is_none() || !key::within_bake_bounds(&key.tile) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if etag_matches(headers, key.crc, false) {
        return not_modified(key.crc);
    }
    let deadline = tokio::time::Instant::now() + state.settings.unknown_realm_slot_wait;
    let served = state
        .unknown_supply
        .get(
            &key,
            &key.rel(),
            || fetch_upstream_in(state, &key, &state.unknown_slots, Some(deadline)),
            |_| Ok(()),
        )
        .await;
    match served {
        Ok(Served::Hit(bytes, source)) => zip_response(bytes, key.crc, source),
        Ok(Served::Miss) => StatusCode::NOT_FOUND.into_response(),
        Err(err) if err.is::<UpstreamBusy>() => crate::api::map::busy("imposter upstream busy"),
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), key = %key.rel(), "imposter upstream failed");
            (StatusCode::BAD_GATEWAY, "imposter upstream failed").into_response()
        }
    }
}

async fn spec(state: &Shared, realm: Option<&str>, level: &str, file: &str) -> Response {
    let Some(key) = parse_spec_request(level, file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (zip, stored_unreadable) = match read_published(state, realm, &key).await {
        Ok(Some(zip)) => (Some(zip), false),
        Ok(None) => (None, false),
        Err(_) => (None, true),
    };
    let zip = match zip {
        None if state.realm_free_serves(realm) => state
            .supply
            .get_local(&key, &state.supply_rel(&key))
            .await
            .ok()
            .flatten(),
        zip => zip,
    };
    let Some(zip) = zip else {
        if stored_unreadable {
            return unreadable();
        }
        return StatusCode::NOT_FOUND.into_response();
    };
    match zips::extract_spec(&zip, &key) {
        Ok(Some(spec)) => (
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            spec,
        )
            .into_response(),
        Ok(None) => {
            tracing::warn!(%level, %file, "stored zip missing spec member");
            StatusCode::NOT_FOUND.into_response()
        }
        // Bytes that are no readable zip are a bad entry: evicted.
        Err(e) => {
            tracing::warn!(%level, %file, error = %format!("{e:#}"), "stored zip unreadable, evicting");
            state.supply.discard(&key, &key.rel());
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

fn etag_value(crc: u32) -> Option<HeaderValue> {
    HeaderValue::from_str(&format!("\"{crc}\"")).ok()
}

/// Whether If-None-Match names the crc, the key's ETag; `*` counts only when
/// `exists`, as it matches only a current representation.
fn etag_matches(headers: &HeaderMap, crc: u32, exists: bool) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let wanted = format!("\"{crc}\"");
    raw.split(',').map(str::trim).any(|tag| {
        (exists && tag == "*")
            || tag == wanted
            || tag.strip_prefix("W/").is_some_and(|t| t == wanted)
    })
}

fn not_modified(crc: u32) -> Response {
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    if let Some(etag) = etag_value(crc) {
        headers.insert(header::ETAG, etag);
    }
    response
}

fn zip_response(bytes: Bytes, crc: u32, source: Source) -> Response {
    let source_value = match source {
        Source::Store => HeaderValue::from_static("store"),
        Source::Upstream => HeaderValue::from_static("cdn"),
        Source::Published => HeaderValue::from_static("published"),
    };
    let mut response = (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/zip"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            ),
        ],
        bytes,
    )
        .into_response();
    if let Some(etag) = etag_value(crc) {
        response.headers_mut().insert(header::ETAG, etag);
    }
    response
        .headers_mut()
        .insert(HeaderName::from_static("x-bvi-source"), source_value);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filecache::tests::{TempDir, tempdir};

    /// The startup warning names the realm directories no table entry
    /// reads, sorted and bounded, and no file or read directory.
    #[test]
    fn unread_realm_directories_are_listed_bounded() {
        let dir = tempdir("imposters-unread-dirs");
        let realms = key::Realms::build(
            &[(
                "main".to_string(),
                vec!["https://realm.example.test/main".to_string()],
            )],
            None,
            None,
        )
        .unwrap();
        let read = realms.all_read_dirs();
        assert_eq!(unread_realm_dirs(&dir.0, &read), (vec![], 0), "no realms/");
        let root = dir.0.join("realms");
        for name in &read {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::write(root.join("a-file"), b"").unwrap();
        assert_eq!(unread_realm_dirs(&dir.0, &read), (vec![], 0));
        for i in 0..UNREAD_DIRS_LISTED + 3 {
            std::fs::create_dir_all(root.join(format!("old-{i:02}"))).unwrap();
        }
        let (unread, more) = unread_realm_dirs(&dir.0, &read);
        assert_eq!(unread.len(), UNREAD_DIRS_LISTED);
        assert_eq!((unread[0].as_str(), more), ("old-00", 3));
    }

    async fn state_with(dir: &TempDir) -> Shared {
        let settings = Settings::for_tests(dir.0.join("root"));
        std::fs::create_dir_all(&settings.store_root).unwrap();
        State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap()
    }

    /// The ledger of one test's publications: pods of one test, which share
    /// its temporary directory, share it as replicas share the database.
    fn ledger_for(dir: &TempDir) -> Arc<dyn Ledger> {
        static LEDGERS: std::sync::LazyLock<
            parking_lot::Mutex<std::collections::HashMap<PathBuf, Arc<dyn Ledger>>>,
        > = std::sync::LazyLock::new(Default::default);
        LEDGERS
            .lock()
            .entry(dir.0.clone())
            .or_insert_with(crate::publication::MemoryLedger::shared)
            .clone()
    }

    /// Realm table entries from literals.
    fn table(entries: &[(&str, &[&str])]) -> Vec<key::RealmEntry> {
        entries
            .iter()
            .map(|(name, spellings)| {
                (
                    name.to_string(),
                    spellings.iter().map(|s| s.to_string()).collect(),
                )
            })
            .collect()
    }

    /// A pod over the publications in `dir` with the realm table `realms`.
    async fn table_pod(
        dir: &TempDir,
        realms: &[(&str, &[&str])],
        edit: impl FnOnce(&mut Settings),
    ) -> Shared {
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let mut settings = Settings::for_tests(dir.0.join("local"));
        settings.publication_dir = Some(shared);
        settings.realms = table(realms);
        edit(&mut settings);
        State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap()
    }

    fn put_zip(state: &Shared, key: &ImposterKey) {
        let path = state.store.as_ref().unwrap().path(&key.rel()).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, zips::test_zip_bytes(key.tile.x, key.tile.y, key.crc)).unwrap();
    }

    async fn get_zip_with(state: &Shared, key: &ImposterKey, headers: HeaderMap) -> Response {
        imposter(
            AxState(state.clone()),
            Path((
                "content".to_string(),
                key.tile.level.to_string(),
                key.zip_name(),
            )),
            headers,
        )
        .await
    }

    #[cfg(unix)]
    fn fake_impost(dir: &TempDir, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.0.join("impost.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    #[cfg(unix)]
    async fn bake_state(dir: &TempDir, bin: String, max_failures: u32) -> (Shared, Jobs) {
        // a realm that is ready: the bake waits for `/about` to answer 200
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let realm = Router::new().route("/about", get(|| async { "{}" }));
        tokio::spawn(async move { axum::serve(listener, realm).await });
        let mut settings = Settings::for_tests(dir.0.join("root"));
        settings.bake = Some(bake::BakeConfig {
            confined: None,
            // Through sh, not exec: exec of the just-written script fails with
            // ETXTBSY while a sibling test's forked child still holds its write fd.
            wrapper: "/bin/sh".into(),
            bin,
            server,
            content_server: String::new(),
            sdk6_adaption_layer: String::new(),
            timeout: Duration::from_secs(20),
            queue_depth: 1,
            // A replica's marker reaches the baker by this poll, not a notify.
            poll: Duration::from_millis(100),
        });
        settings.bake_max_failures = max_failures;
        std::fs::create_dir_all(&settings.store_root).unwrap();
        let state = State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();
        let jobs = Jobs::new();
        state.spawn_jobs(&jobs);
        (state, jobs)
    }

    #[cfg(unix)]
    async fn status_of(state: &Shared) -> serde_json::Value {
        let response = status(AxState(state.clone())).await;
        serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap(),
        )
        .unwrap()
    }

    /// With bake-on-miss on, a missed tile is queued for the renderer, the
    /// zips it writes land in the store and the next request is a hit; a
    /// tile whose bakes keep failing is quarantined and not queued again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_miss_is_baked_and_a_poison_tile_is_quarantined() {
        let dir = tempdir("imp-bake");
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let fixture = dir.0.join("2,4.777.zip");
        std::fs::write(&fixture, zips::test_zip_bytes(2, 4, 777)).unwrap();
        let body = format!(
            "out=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--zip-output\" ]; then out=\"$2\"; fi\n  shift\ndone\nmkdir -p \"$out/imposters/realms/enc/0\"\ncp '{}' \"$out/imposters/realms/enc/0/\"",
            fixture.display()
        );
        let (state, _jobs) = bake_state(&dir, fake_impost(&dir, &body), 3).await;
        assert_eq!(status_of(&state).await["bake_enabled"], true);
        assert_eq!(
            get_zip_with(&state, &key, HeaderMap::new()).await.status(),
            StatusCode::NOT_FOUND
        );
        let landed = state.store.as_ref().unwrap().path(&key.rel()).unwrap();
        assert!(
            crate::shared::test_wait::until(async || landed.exists()).await,
            "the baked zip landed in the store"
        );
        let fresh = State::new(
            state.settings.clone(),
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();
        let response = get_zip_with(&fresh, &key, HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-bvi-source"], "store");

        let poison_dir = tempdir("imp-bake-poison");
        let (poisoned, _jobs) =
            bake_state(&poison_dir, fake_impost(&poison_dir, "exit 1"), 1).await;
        let tile_key = ImposterKey::new(0, 6, 8, 9).unwrap();
        assert_eq!(
            get_zip_with(&poisoned, &tile_key, HeaderMap::new())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(
            crate::shared::test_wait::until(async || {
                poisoned.quarantine.is_quarantined(&tile_key.tile)
            })
            .await,
            "the failing tile was never quarantined"
        );
        let status = status_of(&poisoned).await;
        assert_eq!(status["quarantine"][0]["key"], "0/6,8", "{status}");
        get_zip_with(&poisoned, &tile_key, HeaderMap::new()).await;
        assert_eq!(
            poisoned.bake_queue().await.0,
            Vec::<key::TileKey>::new(),
            "a quarantined tile is not queued"
        );
    }

    /// With a store root shared between processes, an API replica runs no
    /// baker, yet its miss is baked: the marker it leaves under the shared
    /// root reaches the process holding the lease.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_replica_miss_is_baked_by_the_leased_baker() {
        let dir = tempdir("imp-bake-replica");
        let key = ImposterKey::new(0, 4, 2, 555).unwrap();
        let fixture = dir.0.join("4,2.555.zip");
        std::fs::write(&fixture, zips::test_zip_bytes(4, 2, 555)).unwrap();
        let body = format!(
            "out=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--zip-output\" ]; then out=\"$2\"; fi\n  shift\ndone\nmkdir -p \"$out/imposters/realms/enc/0\"\ncp '{}' \"$out/imposters/realms/enc/0/\"",
            fixture.display()
        );
        let (baker, _jobs) = bake_state(&dir, fake_impost(&dir, &body), 3).await;
        let replica = State::new(
            baker.settings.clone(),
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();
        let replica_jobs = Jobs::new().with_fleet_jobs(false);
        replica.spawn_jobs(&replica_jobs);
        assert_eq!(status_of(&replica).await["bake_enabled"], true);
        assert_eq!(
            get_zip_with(&replica, &key, HeaderMap::new())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        let landed = baker.store.as_ref().unwrap().path(&key.rel()).unwrap();
        assert!(
            crate::shared::test_wait::until(async || landed.exists()).await,
            "the replica's miss was baked"
        );
        let response = get_zip_with(&replica, &key, HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn if_none_match_on_the_crc_etag_short_circuits() {
        let dir = tempdir("imp-etag");
        let state = state_with(&dir).await;
        let key = ImposterKey::new(0, 2, 100, 777).unwrap();

        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"777\""));
        let response = get_zip_with(&state, &key, headers).await;
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers()[header::ETAG], "\"777\"");

        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("W/\"1\", \"777\""),
        );
        assert_eq!(
            get_zip_with(&state, &key, headers).await.status(),
            StatusCode::NOT_MODIFIED
        );

        let star = || {
            let mut headers = HeaderMap::new();
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
            headers
        };
        assert_eq!(
            get_zip_with(&state, &key, star()).await.status(),
            StatusCode::NOT_FOUND,
            "`*` matches no absent tile"
        );

        put_zip(&state, &key);
        assert_eq!(
            get_zip_with(&state, &key, star()).await.status(),
            StatusCode::NOT_MODIFIED,
            "`*` matches a stored tile"
        );
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"778\""));
        let response = get_zip_with(&state, &key, headers).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::ETAG], "\"777\"");
        assert_eq!(response.headers()["x-bvi-source"], "store");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/zip");
    }

    #[tokio::test]
    async fn spec_is_served_from_the_stored_zip() {
        let dir = tempdir("imp-spec");
        let state = state_with(&dir).await;
        let key = ImposterKey::new(0, 0, 100, 3504527830).unwrap();
        let path = |state: &Shared| {
            imposter(
                AxState(state.clone()),
                Path((
                    "content".to_string(),
                    "0".to_string(),
                    "0,100.3504527830-spec.json".to_string(),
                )),
                HeaderMap::new(),
            )
        };
        assert_eq!(
            path(&state).await.status(),
            StatusCode::NOT_FOUND,
            "a spec is never fetched on its own"
        );
        put_zip(&state, &key);
        let response = path(&state).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["crc"], 3504527830u64);

        // A readable zip without the spec member is kept.
        let stored = state.store.as_ref().unwrap().path(&key.rel()).unwrap();
        std::fs::write(&stored, zips::test_zip_bytes(1, 1, 3504527830)).unwrap();
        let fresh = || {
            State::new(
                state.settings.clone(),
                crate::http::Outbound::for_tests(),
                ledger_for(&dir),
                bake_rows::MemoryBakeRows::shared(),
            )
        };
        assert_eq!(
            path(&fresh().await.unwrap()).await.status(),
            StatusCode::NOT_FOUND
        );
        assert!(stored.exists());

        // Bytes that are no readable zip are bad: evicted.
        std::fs::write(&stored, b"not a zip").unwrap();
        assert_eq!(
            path(&fresh().await.unwrap()).await.status(),
            StatusCode::NOT_FOUND
        );
        assert!(!stored.exists());
    }

    #[test]
    fn strict_bake_refuses_implicit_work_or_display_wrapper() {
        let raw = || RawSettings {
            bake: RawBakeSettings {
                enabled: true,
                confine: Some(vec![]),
                impost_server: Some("http://localhost".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let error = Settings::resolve(raw()).unwrap_err().to_string();
        assert!(error.contains("IMPOSTER_BAKES_DIR"), "{error}");
        let mut wrapped = raw();
        wrapped.bake.wrapper = Some("xvfb-run".into());
        let error = Settings::resolve(wrapped).unwrap_err().to_string();
        assert!(error.contains("display wrapper"), "{error}");
    }

    #[test]
    fn upstream_url_matches_the_engines() {
        let up = Upstream {
            base: "https://bevy-imposters.dclregenesislabs.xyz".to_string(),
            realm: "https://realm-provider.decentraland.org/main".to_string(),
        };
        // The engine's vector is not level-aligned, so the key is built directly.
        let key = ImposterKey {
            tile: key::TileKey {
                level: 3,
                x: -29,
                y: 55,
            },
            crc: 12345,
        };
        assert_eq!(
            upstream_zip_url(&up, &key),
            "https://bevy-imposters.dclregenesislabs.xyz/imposters/realms/https%253A%252F%252Frealm-provider.decentraland.org%252Fmain/3/-29,55.12345.zip"
        );
    }

    /// A tile the store lacks is read through from the upstream under its
    /// fixed realm key, checked, landed and then served from the store; an
    /// upstream 404 stays a 404, a bad upstream answers 502, a tile outside
    /// the bake bounds is never fetched, and a zip that fails the check (a
    /// spec naming another crc, no spec member) answers 502, is never kept
    /// and is fetched again by the next request.
    #[tokio::test]
    async fn a_miss_reads_through_the_upstream() {
        let dir = tempdir("imp-upstream");
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let absent = ImposterKey::new(0, 6, 8, 9).unwrap();
        let broken = ImposterKey::new(0, 10, 12, 5).unwrap();
        let outside = ImposterKey::new(0, 500, 0, 11).unwrap();
        let forged = ImposterKey::new(0, 14, 16, 13).unwrap();
        let specless = ImposterKey::new(0, 18, 20, 17).unwrap();
        let zip = zips::test_zip_bytes(2, 4, 777);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        let upstream = Router::new().route(
            "/imposters/realms/{realm}/{level}/{file}",
            get(
                move |Path((realm, _, file)): Path<(String, String, String)>| {
                    let zip = zip.clone();
                    let counted = counted.clone();
                    async move {
                        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        // the realm arrives double-encoded: decoded once, still encoded
                        assert_eq!(
                            realm,
                            "https%3A%2F%2Frealm-provider-ea.decentraland.org%2Fmain%2Fabout"
                        );
                        match file.as_str() {
                            "2,4.777.zip" => (StatusCode::OK, zip),
                            "10,12.5.zip" => (StatusCode::INTERNAL_SERVER_ERROR, Vec::new()),
                            // a zip whose spec names another crc than the key's
                            "14,16.13.zip" => (StatusCode::OK, zips::test_zip_bytes(14, 16, 99)),
                            "18,20.17.zip" => (
                                StatusCode::OK,
                                zips::stored_zip_bytes(&[("18,20.boimp".to_string(), vec![1; 8])])
                                    .unwrap(),
                            ),
                            _ => (StatusCode::NOT_FOUND, Vec::new()),
                        }
                    }
                },
            ),
        );
        tokio::spawn(async move { axum::serve(listener, upstream).await });
        let mut settings = Settings::for_tests(dir.0.join("root"));
        settings.upstream = Some(Upstream {
            base,
            realm: DEFAULT_UPSTREAM_REALM.to_string(),
        });
        std::fs::create_dir_all(&settings.store_root).unwrap();
        let state = State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();

        let response = get_zip_with(&state, &key, HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-bvi-source"], "cdn");
        state.supply.landed().await;
        assert!(
            state
                .store
                .as_ref()
                .unwrap()
                .path(&key.rel())
                .unwrap()
                .exists()
        );
        let response = get_zip_with(&state, &key, HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-bvi-source"], "store");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);

        assert_eq!(
            get_zip_with(&state, &absent, HeaderMap::new())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_zip_with(&state, &broken, HeaderMap::new())
                .await
                .status(),
            StatusCode::BAD_GATEWAY
        );

        let before = hits.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            get_zip_with(&state, &outside, HeaderMap::new())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), before);

        for rejected in [forged, specless] {
            for _ in 0..2 {
                let before = hits.load(std::sync::atomic::Ordering::SeqCst);
                assert_eq!(
                    get_zip_with(&state, &rejected, HeaderMap::new())
                        .await
                        .status(),
                    StatusCode::BAD_GATEWAY,
                    "{}",
                    rejected.rel()
                );
                assert_eq!(
                    hits.load(std::sync::atomic::Ordering::SeqCst),
                    before + 1,
                    "a rejected zip is not remembered"
                );
            }
            state.supply.landed().await;
            assert!(
                !state
                    .store
                    .as_ref()
                    .unwrap()
                    .path(&rejected.rel())
                    .unwrap()
                    .exists()
            );
        }
    }

    /// A local upstream answering every zip with `zip`, counting its hits.
    async fn upstream_serving(zip: Vec<u8>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        let upstream = Router::new().route(
            "/imposters/realms/{realm}/{level}/{file}",
            get(move || {
                let zip = zip.clone();
                let counted = counted.clone();
                async move {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (StatusCode::OK, zip)
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, upstream).await });
        (base, hits)
    }

    async fn shared_pod(
        dir: &TempDir,
        base: String,
        realm: &str,
        ledger: Arc<dyn Ledger>,
    ) -> Shared {
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let mut settings = Settings::for_tests(dir.0.join("local"));
        settings.publication_dir = Some(shared);
        settings.upstream = Some(Upstream {
            base,
            realm: realm.to_string(),
        });
        State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger,
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap()
    }

    /// With publications, an upstream miss is published under the upstream
    /// realm's canonical name and kept nowhere on the pod; the next request,
    /// and a replacement pod, read the publication.
    #[tokio::test]
    async fn an_upstream_miss_is_published_not_kept_locally() {
        let dir = tempdir("imp-upstream-shared");
        let realm = "https://realm-a.example.test/main";
        let enc = key::realm_dir_of(realm).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let (base, hits) = upstream_serving(realm_zip(2, 4, 777, 1)).await;
        let pod = shared_pod(&dir, base.clone(), realm, ledger_for(&dir)).await;
        assert!(pod.store.is_none());

        let (status, source, body) =
            body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
        assert_eq!(body, realm_zip(2, 4, 777, 1));
        pod.supply.landed().await;
        assert!(
            pod.published
                .as_ref()
                .unwrap()
                .contains(&key.published_rel("main"))
        );
        assert!(
            !dir.0.join("local").exists(),
            "nothing is written to the local store root"
        );

        let (status, source, _) = body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        let (status, _, _) =
            body_of(get_in_realm(&pod, &enc, 0, "2,4.777-spec.json".to_string()).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);

        drop(pod);
        let replacement = shared_pod(&dir, base, realm, ledger_for(&dir)).await;
        let (status, source, _) =
            body_of(get_in_realm(&replacement, &enc, 0, key.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A corrupt archive published in the upstream's own realm is never
    /// served, not even from the supply: the miss is read from the upstream
    /// and repairs the publication.
    #[tokio::test]
    async fn a_corrupt_archive_of_the_upstream_realm_is_repaired_not_served() {
        let dir = tempdir("imp-upstream-corrupt");
        let realm = "https://realm-a.example.test/main";
        let enc = key::realm_dir_of(realm).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let rel = key.published_rel("main");
        let good = realm_zip(2, 4, 777, 1);
        let (base, hits) = upstream_serving(good.clone()).await;
        let pod = shared_pod(&dir, base, realm, ledger_for(&dir)).await;
        let published = pod.published.clone().unwrap();
        let no_spec = zips::stored_zip_bytes(&[("2,4.boimp".to_string(), vec![1; 8])]).unwrap();
        for (round, corrupt) in [b"truncated".to_vec(), realm_zip(2, 4, 778, 1), no_spec]
            .into_iter()
            .enumerate()
        {
            assert!(published.retire(&rel).await.is_ok());
            published.publish(&rel, corrupt.into()).await.unwrap();
            pod.supply.discard(&key, &rel);
            let (status, source, body) =
                body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
            assert_eq!(body, good);
            pod.supply.landed().await;
            assert_eq!(
                published.read(&rel).await.unwrap().unwrap(),
                good,
                "repaired"
            );
            assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), round + 1);
        }
    }

    /// An upstream zip that cannot be published is still served, never a
    /// 502, and not remembered: the next request fetches and tries again.
    #[tokio::test]
    async fn an_upstream_zip_that_cannot_be_published_is_served_and_retried() {
        let dir = tempdir("imp-upstream-down");
        let realm = "https://realm-a.example.test/main";
        let enc = key::realm_dir_of(realm).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let (base, hits) = upstream_serving(realm_zip(2, 4, 777, 1)).await;
        let pod = shared_pod(&dir, base, realm, Arc::new(crate::publication::DownLedger)).await;
        for round in 1..=2 {
            let (status, source, body) =
                body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
            assert_eq!(body, realm_zip(2, 4, 777, 1));
            pod.supply.landed().await;
            assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), round);
        }
        assert!(
            !pod.published
                .as_ref()
                .unwrap()
                .contains(&key.published_rel("main"))
        );
        assert!(!dir.0.join("local").exists());
    }

    #[tokio::test]
    async fn the_store_alone_answers() {
        let dir = tempdir("imp-store");
        let state = state_with(&dir).await;
        let key = ImposterKey::new(1, 2, -4, 9).unwrap();
        assert_eq!(
            get_zip_with(&state, &key, HeaderMap::new()).await.status(),
            StatusCode::NOT_FOUND
        );
        put_zip(&state, &key);
        let response = get_zip_with(&state, &key, HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-bvi-source"], "store");
        let app = router(state.clone());
        use tower::ServiceExt;
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/status")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["bake_enabled"], false);
        assert!(v.get("readthrough_enabled").is_none());
    }

    #[test]
    fn a_realm_with_no_publication_directory_is_refused_at_startup() {
        let long = format!("https://{}.example.test/main/about", "r".repeat(240));
        let raw = |publications: bool, realm: &str, server: Option<&str>| RawSettings {
            upstream_url: Some("https://imposters.example.test".into()),
            upstream_realm: Some(realm.into()),
            publication_dir: publications.then(|| PathBuf::from("/srv/imposters")),
            bake_dir: Some(PathBuf::from("/srv/bakes")),
            bake_realm: server.map(|_| key::MAIN_REALM.to_string()),
            bake: RawBakeSettings {
                enabled: server.is_some(),
                impost_server: server.map(str::to_string),
                ..Default::default()
            },
            ..Default::default()
        };
        let refused = Settings::resolve(raw(true, &long, None)).unwrap_err();
        assert!(
            format!("{refused:#}").contains("BVIMPOSTERS_UPSTREAM_REALM"),
            "{refused:#}"
        );
        assert!(Settings::resolve(raw(true, ".hidden", None)).is_err());
        let server = format!("https://{}.example.test", "s".repeat(240));
        let refused =
            Settings::resolve(raw(true, DEFAULT_UPSTREAM_REALM, Some(&server))).unwrap_err();
        assert!(
            format!("{refused:#}").contains("BVIMPOSTERS_IMPOST_SERVER"),
            "{refused:#}"
        );
        assert!(
            Settings::resolve(raw(false, &long, Some(&server))).is_ok(),
            "the realm-free store keys no realm"
        );
        assert!(Settings::resolve(raw(true, DEFAULT_UPSTREAM_REALM, None)).is_ok());
    }

    #[test]
    fn settings_resolve_defaults_and_require_a_realm_to_bake() {
        let s = Settings::resolve(RawSettings::default()).unwrap();
        assert_eq!(s.store_root, PathBuf::from(DEFAULT_STORE_ROOT));
        assert_eq!(s.store_max_bytes, DEFAULT_STORE_MAX_BYTES);
        assert!(s.bake.is_none());
        let enabled = |server: Option<&str>| RawSettings {
            bake: RawBakeSettings {
                enabled: true,
                impost_server: server.map(str::to_string),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(
            Settings::resolve(enabled(None)).is_err(),
            "a bake with no realm to render is refused"
        );
        let s = Settings::resolve(enabled(Some("http://127.0.0.1:5210"))).unwrap();
        let bake = s.bake.unwrap();
        assert_eq!(bake.server, "http://127.0.0.1:5210");
        assert_eq!(bake.bin, "impost");
        assert_eq!(bake.queue_depth, 1);
    }

    /// With publications the realm table is checked at startup: a baker
    /// needs a bake realm, a named bake realm must be a canonical name of
    /// the table, and an invalid table is refused. The implicit spellings
    /// make `main`. An empty table and a replica that only names the bake
    /// realm start. Without publications none of it is read.
    #[test]
    fn the_realm_table_is_checked_at_startup() {
        let play: &[(&str, &[&str])] = &[("main", &["https://play.example.test"])];
        let raw =
            |realms: &[(&str, &[&str])], bake_realm: Option<&str>, baking: bool| RawSettings {
                publication_dir: Some(PathBuf::from("/srv/imposters")),
                bake_dir: Some(PathBuf::from("/srv/bakes")),
                realms: table(realms),
                bake_realm: bake_realm.map(str::to_string),
                bake: RawBakeSettings {
                    enabled: baking,
                    impost_server: Some("http://127.0.0.1:5210".into()),
                    ..Default::default()
                },
                ..Default::default()
            };
        let baker = Settings::resolve(raw(play, Some("main"), true)).unwrap();
        assert_eq!(baker.bake_realm.as_deref(), Some("main"));
        let realms = baker.realm_table().unwrap();
        assert_eq!(
            realms.resolve("https://play.example.test/about"),
            Some("main")
        );
        assert_eq!(
            realms.resolve("http://127.0.0.1:5210/about"),
            None,
            "the renderer's address is no spelling"
        );
        assert!(Settings::resolve(raw(play, Some("main"), false)).is_ok());
        assert!(Settings::resolve(raw(play, None, false)).is_ok());
        assert!(
            Settings::resolve(raw(&[], None, false)).is_ok(),
            "an empty table only warns"
        );
        for (case, refused) in [
            ("a baker with no bake realm", raw(play, None, true)),
            ("a blank bake realm", raw(play, Some(" "), true)),
            ("an unknown bake realm", raw(play, Some("other"), false)),
            (
                "a spelling for the bake realm",
                raw(play, Some("https://play.example.test"), true),
            ),
            ("no table for the bake realm", raw(&[], Some("main"), true)),
        ] {
            let err = Settings::resolve(refused).unwrap_err();
            assert!(
                format!("{err:#}").contains("BVIMPOSTERS_BAKE_REALM"),
                "{case}: {err:#}"
            );
        }
        let err = Settings::resolve(raw(&[("Main", &["a.test"])], None, false)).unwrap_err();
        assert!(format!("{err:#}").contains("BVIMPOSTERS_REALMS"), "{err:#}");

        let mut public = raw(&[], Some("main"), true);
        public.public_url = Some("https://play.example.test/".into());
        let realms = Settings::resolve(public).unwrap().realm_table().unwrap();
        assert_eq!(
            realms.resolve("https://play.example.test/about"),
            Some("main")
        );
        let mut upstream = raw(&[], Some("main"), true);
        upstream.upstream_url = Some("https://imposters.example.test".into());
        let realms = Settings::resolve(upstream).unwrap().realm_table().unwrap();
        assert_eq!(realms.resolve(DEFAULT_UPSTREAM_REALM), Some("main"));

        let mut legacy = raw(&[("Main", &[""])], Some("other"), true);
        legacy.publication_dir = None;
        let legacy = Settings::resolve(legacy).unwrap();
        assert!(legacy.realm_table().unwrap().is_empty());
    }

    fn realm_zip(x: i32, y: i32, crc: u32, fill: u8) -> Vec<u8> {
        let spec = json!({"imposters": {}, "crc": crc});
        zips::stored_zip_bytes(&[
            (
                format!("{x},{y}-spec.json"),
                serde_json::to_vec(&spec).unwrap(),
            ),
            (format!("{x},{y}.boimp"), vec![fill; 64]),
            (format!("{x},{y}-floor.boimp"), vec![fill; 32]),
        ])
        .unwrap()
    }

    async fn body_of(response: Response) -> (StatusCode, Option<String>, Vec<u8>) {
        let status = response.status();
        let source = response
            .headers()
            .get("x-bvi-source")
            .map(|v| v.to_str().unwrap().to_string());
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec();
        (status, source, body)
    }

    async fn get_in_realm(state: &Shared, realm: &str, level: u8, file: String) -> Response {
        imposter(
            AxState(state.clone()),
            Path((realm.to_string(), level.to_string(), file)),
            HeaderMap::new(),
        )
        .await
    }

    /// Two realms hold the same tile coordinates: realm A's is baked on pod
    /// A, which keeps no local store, and realm B's is published under its
    /// own name. Pod B (a replacement with no upstream and no baker) serves
    /// each realm its own bytes and spec, by spelling and by name, and a
    /// realm the table lacks none of them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn realm_archives_survive_replacement_without_aliasing() {
        let dir = tempdir("imp-publications");
        let realm_a = "https://realm-a.example.test/main";
        let realm_b = "https://realm-b.example.test";
        let realms: &[(&str, &[&str])] = &[("a", &[realm_a]), ("b", &[realm_b])];
        let enc_a = key::realm_dir_of(realm_a).unwrap();
        let enc_b = key::realm_dir_of(realm_b).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();

        let pod_a = table_pod(&dir, realms, |_| {}).await;
        assert!(pod_a.store.is_none());
        let published = pod_a.published.clone().unwrap();
        let renderer = key::renderer_realm("http://127.0.0.1:5210");
        let staging = dir.0.join("bakes-a/staging/bake-fixture");
        // The renderer's own directory, and one of realm B it must not publish.
        for (enc, fill) in [(&key::realm_dir_of(&renderer).unwrap(), 1u8), (&enc_b, 9u8)] {
            let level = staging.join("imposters/realms").join(enc).join("0");
            std::fs::create_dir_all(&level).unwrap();
            std::fs::write(level.join(key.zip_name()), realm_zip(2, 4, 777, fill)).unwrap();
        }
        let target = bake::BakeTarget::shared(
            dir.0.join("bakes-a"),
            published.clone(),
            bake::BakeRealm {
                renderer,
                name: "a".to_string(),
            },
        );
        assert_eq!(
            tokio::task::block_in_place(|| bake::harvest(&target, &staging, 0)).unwrap(),
            bake::Harvested {
                kept: 1,
                unpublished: 0,
                conflicted: 0,
                refused: 0
            }
        );
        assert!(
            !dir.0.join("local").exists(),
            "nothing is written to the local store root"
        );
        assert!(published.contains(&key.published_rel("a")));
        assert!(!published.contains(&key.published_rel("b")));
        publish_verified(
            &published,
            &key.published_rel("b"),
            &key,
            realm_zip(2, 4, 777, 2).into(),
        )
        .await
        .unwrap();
        drop(pod_a);

        let pod_b = table_pod(&dir, realms, |_| {}).await;
        for (enc, fill) in [
            (enc_a.as_str(), 1u8),
            ("a", 1),
            (enc_b.as_str(), 2),
            ("b", 2),
        ] {
            let (status, source, body) =
                body_of(get_in_realm(&pod_b, enc, 0, key.zip_name()).await).await;
            assert_eq!(status, StatusCode::OK, "{enc}");
            assert_eq!(source.as_deref(), Some("published"));
            assert_eq!(body, realm_zip(2, 4, 777, fill), "{enc}");
            let (status, _, spec) =
                body_of(get_in_realm(&pod_b, enc, 0, "2,4.777-spec.json".to_string()).await).await;
            assert_eq!(status, StatusCode::OK);
            let spec: serde_json::Value = serde_json::from_slice(&spec).unwrap();
            assert_eq!(spec["crc"], 777);
        }
        let other = key::realm_dir_of("https://realm-c.example.test").unwrap();
        let (status, _, _) = body_of(get_in_realm(&pod_b, &other, 0, key.zip_name()).await).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "no other realm's archive stands in"
        );
    }

    fn test_bake(server: &str) -> bake::BakeConfig {
        bake::BakeConfig {
            confined: None,
            wrapper: String::new(),
            bin: "impost".to_string(),
            server: server.to_string(),
            content_server: String::new(),
            sdk6_adaption_layer: String::new(),
            timeout: Duration::from_secs(30),
            queue_depth: 8,
            poll: bake::POLL,
        }
    }

    /// Realm A's archive is published. Realm B, with the same coordinates
    /// and crc but no archive of its own, gets a 404 for the zip and the
    /// spec and queues no bake; realm A, the upstream's and the bake realm,
    /// is served and its miss queues a bake; a bake publishes realm A's
    /// archive and nothing for realm B; and without publications every
    /// realm reads the realm-free store as before.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_realm_without_its_archive_never_gets_another_realms_bytes() {
        let dir = tempdir("imp-realm-isolation");
        let realm_a = "https://realm-a.example.test/main";
        let realm_b = "https://realm-b.example.test";
        let realms: &[(&str, &[&str])] = &[("a", &[realm_a]), ("b", &[realm_b])];
        let enc_a = key::realm_dir_of(realm_a).unwrap();
        let enc_b = key::realm_dir_of(realm_b).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let zip = "2,4.777.zip".to_string();
        let spec = "2,4.777-spec.json".to_string();
        let server = "http://127.0.0.1:5210";

        let pod = table_pod(&dir, realms, |settings| {
            settings.bake_dir = Some(dir.0.join("bakes"));
            settings.upstream = Some(Upstream {
                // Never reached: realm A is answered from the store, realm B
                // never asks.
                base: "http://127.0.0.1:9".to_string(),
                realm: realm_a.to_string(),
            });
            settings.bake = Some(test_bake(server));
            settings.bake_queue_depth = 8;
            settings.bake_realm = Some("a".to_string());
        })
        .await;
        assert!(pod.store.is_none());
        let published = pod.published.clone().unwrap();
        publish_verified(
            &published,
            &key.published_rel("a"),
            &key,
            realm_zip(2, 4, 777, 1).into(),
        )
        .await
        .unwrap();

        let (status, source, body) =
            body_of(get_in_realm(&pod, &enc_a, 0, zip.clone()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        assert_eq!(body, realm_zip(2, 4, 777, 1));
        for file in [zip.clone(), spec.clone()] {
            let (status, _, _) = body_of(get_in_realm(&pod, &enc_b, 0, file.clone()).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{file}");
        }
        let (queued, _) = pod.bake_queue().await;
        assert!(queued.is_empty(), "realm B queues no bake: {queued:?}");

        // A miss of the bake realm still queues its bake.
        let missing = ImposterKey::new(0, 3, 5, 9).unwrap();
        let (status, _, _) = body_of(get_in_realm(&pod, &enc_a, 0, missing.zip_name()).await).await;
        assert_ne!(status, StatusCode::OK);
        let (queued, _) = pod.bake_queue().await;
        assert_eq!(queued, vec![missing.tile]);

        // A bake staging both realms publishes the renderer's under realm A alone.
        let staging = dir.0.join("bakes/staging/bake-fixture");
        let renderer = key::realm_dir_of(&key::renderer_realm(server)).unwrap();
        for (enc, fill) in [(&renderer, 3u8), (&enc_b, 4u8)] {
            let level = staging.join("imposters/realms").join(enc).join("0");
            std::fs::create_dir_all(&level).unwrap();
            std::fs::write(level.join(missing.zip_name()), realm_zip(3, 5, 9, fill)).unwrap();
        }
        let target = pod.bake_target();
        assert_eq!(
            tokio::task::block_in_place(|| bake::harvest(target, &staging, 0)).unwrap(),
            bake::Harvested {
                kept: 1,
                unpublished: 0,
                conflicted: 0,
                refused: 0
            }
        );
        let (status, source, body) =
            body_of(get_in_realm(&pod, &enc_a, 0, missing.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        assert_eq!(body, realm_zip(3, 5, 9, 3));
        let (status, _, _) = body_of(get_in_realm(&pod, &enc_b, 0, missing.zip_name()).await).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "a bake publishes nothing for another realm"
        );

        // Realm B's own archive is served to it, and once retired is not
        // refilled from realm A.
        let rel_b = missing.published_rel("b");
        publish_verified(&published, &rel_b, &missing, realm_zip(3, 5, 9, 4).into())
            .await
            .unwrap();
        let (status, _, body) =
            body_of(get_in_realm(&pod, &enc_b, 0, missing.zip_name()).await).await;
        assert_eq!((status, body), (StatusCode::OK, realm_zip(3, 5, 9, 4)));
        published.retire(&rel_b).await.unwrap();
        let (status, _, _) = body_of(get_in_realm(&pod, &enc_b, 0, missing.zip_name()).await).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "a retired realm B archive is not refilled from realm A"
        );

        // Publications on without an upstream: each realm gets its own
        // publication and nothing else.
        let no_upstream = table_pod(&dir, realms, |_| {}).await;
        let (status, _, _) =
            body_of(get_in_realm(&no_upstream, &enc_a, 0, zip.clone()).await).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) =
            body_of(get_in_realm(&no_upstream, &enc_b, 0, zip.clone()).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Legacy: no publications, every realm reads the realm-free store.
        let legacy = State::new(
            Settings::for_tests(dir.0.join("legacy")),
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();
        legacy
            .store
            .as_ref()
            .unwrap()
            .land(&key.rel(), &realm_zip(2, 4, 777, 1))
            .await
            .unwrap();
        for enc in [&enc_a, &enc_b] {
            let (status, _, body) = body_of(get_in_realm(&legacy, enc, 0, zip.clone()).await).await;
            assert_eq!(
                (status, body),
                (StatusCode::OK, realm_zip(2, 4, 777, 1)),
                "{enc}"
            );
        }
    }

    /// A published archive that no longer matches its key, or lost its
    /// spec, is answered as absent, never served and never changed by the
    /// read; a plain publication cannot overwrite it, and a verified
    /// archive repairs it, leaving nothing beside the key. A healthy
    /// archive is never replaced that way.
    #[tokio::test]
    async fn a_corrupt_published_archive_is_never_served() {
        let dir = tempdir("imp-corrupt");
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let mut settings = Settings::for_tests(dir.0.join("a"));
        settings.publication_dir = Some(shared);
        settings.realms = table(&[("a", &["https://realm-a.example.test"])]);
        let pod = State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();
        let published = pod.published.clone().unwrap();
        let enc = key::realm_dir_of("https://realm-a.example.test").unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let rel = key.published_rel("a");
        let good = realm_zip(2, 4, 777, 1);
        let no_spec = zips::stored_zip_bytes(&[("2,4.boimp".to_string(), vec![1; 8])]).unwrap();
        for corrupt in [b"truncated".to_vec(), realm_zip(2, 4, 778, 1), no_spec] {
            published
                .publish(&rel, corrupt.clone().into())
                .await
                .unwrap();
            for file in [key.zip_name(), "2,4.777-spec.json".to_string()] {
                let (status, _, _) = body_of(get_in_realm(&pod, &enc, 0, file).await).await;
                assert_eq!(status, StatusCode::NOT_FOUND);
            }
            assert_eq!(
                published.read(&rel).await.unwrap().unwrap(),
                corrupt,
                "a read changes nothing"
            );
            assert!(matches!(
                published.publish(&rel, good.clone().into()).await.unwrap(),
                Outcome::Conflict(_)
            ));
            assert!(published.retire(&rel).await.unwrap());
        }
        published
            .publish(&rel, Bytes::from_static(b"truncated"))
            .await
            .unwrap();
        publish_verified(&published, &rel, &key, good.clone().into())
            .await
            .unwrap();
        let (status, source, _) = body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        let other = realm_zip(2, 4, 777, 2);
        assert_ne!(other, good);
        publish_verified(&published, &rel, &key, other.clone().into())
            .await
            .unwrap();
        assert_eq!(
            published.read(&rel).await.unwrap().unwrap(),
            good,
            "healthy bytes stay"
        );
        let key_path = published.path(&rel).unwrap();
        let beside = std::fs::read_dir(key_path.parent().unwrap())
            .unwrap()
            .flatten()
            .count();
        assert_eq!(beside, 1, "nothing is left beside the key");
    }

    /// Bytes that fail [`verify_archive`] (not a zip, a zip of another crc,
    /// a zip without its spec) are refused before the publication is touched:
    /// an absent key stays absent, a corrupt key keeps its bytes for a valid
    /// repair, and a healthy key keeps serving. Valid bytes still publish.
    #[tokio::test]
    async fn invalid_bytes_are_never_published() {
        let dir = tempdir("imp-invalid");
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let mut settings = Settings::for_tests(dir.0.join("a"));
        settings.publication_dir = Some(shared);
        settings.realms = table(&[("a", &["https://realm-a.example.test"])]);
        let pod = State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();
        let published = pod.published.clone().unwrap();
        let enc = key::realm_dir_of("https://realm-a.example.test").unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let rel = key.published_rel("a");
        let good = realm_zip(2, 4, 777, 1);
        let no_spec = zips::stored_zip_bytes(&[("2,4.boimp".to_string(), vec![1; 8])]).unwrap();
        let invalid = [b"truncated".to_vec(), realm_zip(2, 4, 778, 1), no_spec];
        let entries = |path: &std::path::Path| {
            std::fs::read_dir(path)
                .map(|rd| rd.flatten().count())
                .unwrap_or(0)
        };
        let parent = published
            .path(&rel)
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();

        for bad in &invalid {
            assert!(
                publish_verified(&published, &rel, &key, bad.clone().into())
                    .await
                    .is_err()
            );
            assert!(!published.contains(&rel), "an absent key stays absent");
        }
        let (status, _, _) = body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        published
            .publish(&rel, Bytes::from_static(b"corrupt"))
            .await
            .unwrap();
        let before = entries(&parent);
        for bad in &invalid {
            assert!(
                publish_verified(&published, &rel, &key, bad.clone().into())
                    .await
                    .is_err()
            );
            assert_eq!(published.read(&rel).await.unwrap().unwrap(), b"corrupt");
            assert_eq!(entries(&parent), before, "nothing is set aside");
        }
        publish_verified(&published, &rel, &key, good.clone().into())
            .await
            .unwrap();
        assert_eq!(published.read(&rel).await.unwrap().unwrap(), good);

        let before = entries(&parent);
        for bad in &invalid {
            assert!(
                publish_verified(&published, &rel, &key, bad.clone().into())
                    .await
                    .is_err()
            );
            assert_eq!(
                published.read(&rel).await.unwrap().unwrap(),
                good,
                "healthy bytes stay"
            );
            assert_eq!(entries(&parent), before);
        }
        publish_verified(&published, &rel, &key, good.clone().into())
            .await
            .unwrap();
        let (status, source, body) =
            body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref(), body),
            (StatusCode::OK, Some("published"), good)
        );
    }

    /// With publications on, an upstream zip that fails the check answers
    /// 502, publishes nothing, is fetched again by the next request and
    /// queues a bake of the bake realm.
    #[tokio::test]
    async fn a_rejected_upstream_archive_answers_502_and_queues_a_bake() {
        let dir = tempdir("imp-upstream-rejected");
        let realm = "https://realm-a.example.test/main";
        let enc = key::realm_dir_of(realm).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let (base, hits) = upstream_serving(realm_zip(2, 4, 778, 1)).await;
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let mut settings = Settings::for_tests(dir.0.join("local"));
        settings.publication_dir = Some(shared);
        settings.bake_dir = Some(dir.0.join("bakes"));
        settings.upstream = Some(Upstream {
            base,
            realm: realm.to_string(),
        });
        settings.bake = Some(test_bake("http://127.0.0.1:5210"));
        settings.bake_queue_depth = 8;
        settings.bake_realm = Some(key::MAIN_REALM.to_string());
        let pod = State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            bake_rows::MemoryBakeRows::shared(),
        )
        .await
        .unwrap();
        for round in 1..=2 {
            let (status, _, _) = body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY);
            pod.supply.landed().await;
            assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), round);
        }
        assert!(
            !pod.published
                .as_ref()
                .unwrap()
                .contains(&key.published_rel("main"))
        );
        assert_eq!(pod.bake_queue().await.0, vec![key.tile]);
    }

    /// An upstream archive that differs from the bytes the ledger records
    /// for the upstream realm's key is not served: the published archive
    /// is, and stays published.
    #[tokio::test]
    async fn a_conflicting_upstream_archive_serves_the_published_copy() {
        let dir = tempdir("imp-upstream-conflict");
        let realm = "https://realm-a.example.test/main";
        let enc = key::realm_dir_of(realm).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let rel = key.published_rel("main");
        let (kept, fetched) = (realm_zip(2, 4, 777, 1), realm_zip(2, 4, 777, 2));
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        // Another replica publishes the key between this pod's read of its
        // publication and the upstream's answer.
        let other = PublishedStore::open(shared.clone(), IMPOSTERS, ledger_for(&dir)).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let upstream = Router::new().route(
            "/imposters/realms/{realm}/{level}/{file}",
            get({
                let (other, rel, kept, fetched) =
                    (other.clone(), rel.clone(), kept.clone(), fetched.clone());
                move || {
                    let (other, rel, kept, fetched) =
                        (other.clone(), rel.clone(), kept.clone(), fetched.clone());
                    async move {
                        if !other.contains(&rel) {
                            other.publish(&rel, kept.into()).await.unwrap();
                        }
                        (StatusCode::OK, fetched)
                    }
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, upstream).await });
        let pod = shared_pod(&dir, base, realm, ledger_for(&dir)).await;

        let (status, source, body) =
            body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        assert_eq!(body, kept);
        pod.supply.landed().await;
        let published = pod.published.as_ref().unwrap();
        assert_eq!(published.read(&rel).await.unwrap().unwrap(), kept);
        assert_eq!(
            published.recorded(&rel).await.unwrap(),
            Some(Record::of(&kept))
        );
    }

    /// With publications on, a request naming the upstream's realm by its
    /// about URL is answered through the upstream configured without it.
    #[tokio::test]
    async fn the_upstream_realm_answers_under_its_about_url() {
        let dir = tempdir("imp-upstream-about");
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let (base, hits) = upstream_serving(realm_zip(2, 4, 777, 1)).await;
        let pod = shared_pod(
            &dir,
            base,
            "https://realm-a.example.test/main",
            ledger_for(&dir),
        )
        .await;
        let enc = key::realm_dir_of("https://realm-a.example.test/main/about").unwrap();
        let (status, source, body) =
            body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
        assert_eq!(body, realm_zip(2, 4, 777, 1));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        pod.supply.landed().await;
    }

    /// The fetched archive is served as is when the key has no row or its
    /// row records these very bytes.
    #[tokio::test]
    async fn an_upstream_archive_matching_its_row_is_served_as_fetched() {
        let dir = tempdir("imp-upstream-match");
        let realm = "https://realm-a.example.test/main";
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let zip = realm_zip(2, 4, 777, 1);
        let pod = shared_pod(&dir, "http://127.0.0.1:9".into(), realm, ledger_for(&dir)).await;
        assert_eq!(
            prefer_published(&pod, &key, zip.clone()).await.unwrap(),
            (zip.clone(), false),
            "no row"
        );
        let published = pod.published.as_ref().unwrap();
        published
            .publish(&key.published_rel("main"), zip.clone().into())
            .await
            .unwrap();
        assert_eq!(
            prefer_published(&pod, &key, zip.clone()).await.unwrap(),
            (zip, false),
            "the row records these bytes"
        );
    }

    /// With publications on, a miss queues a bake only when its request
    /// resolves to the bake realm, by any form of a configured spelling or by
    /// its name. The renderer's own address, which the table does not list,
    /// another realm of the table and an unknown realm queue none.
    #[tokio::test]
    async fn only_a_miss_of_the_bake_realm_queues_a_bake() {
        let dir = tempdir("imp-bake-gate");
        let server = "http://127.0.0.1:5210";
        let pod = table_pod(
            &dir,
            &[
                ("main", &["https://play.example.test"]),
                ("other", &["https://other.example.test"]),
            ],
            |settings| {
                settings.bake_dir = Some(dir.0.join("bakes"));
                settings.bake = Some(test_bake(server));
                settings.bake_queue_depth = 8;
                settings.bake_realm = Some("main".to_string());
            },
        )
        .await;
        let queue = async || {
            let mut tiles = pod.bake_queue().await.0;
            tiles.sort();
            tiles
        };
        let mut queued = Vec::new();
        for (x, request) in [
            (0, "https://play.example.test/about"),
            (1, "https://play.example.test/"),
            (2, "HTTPS://Play.Example.TEST:443"),
            (3, "main"),
        ] {
            let key = ImposterKey::new(0, x, 0, 9).unwrap();
            let enc = key::realm_dir_of(request).unwrap();
            let (status, _, _) = body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            queued.push(key.tile);
            assert_eq!(queue().await, queued, "{request}");
        }
        for request in [
            "http://127.0.0.1:5210/about",
            server,
            "https://other.example.test/about",
            "other",
            "https://unknown.example.test/about",
        ] {
            let key = ImposterKey::new(0, 4, 0, 9).unwrap();
            let enc = key::realm_dir_of(request).unwrap();
            let (status, _, _) = body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(queue().await, queued, "{request} queues none");
        }
    }

    /// A published tile whose archive cannot be read answers 503 for the
    /// archive and its spec, and queues no bake: the tile may be published.
    /// One fault is retried within the read.
    #[tokio::test]
    async fn an_unreadable_published_tile_answers_503_and_queues_no_bake() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tempdir("imp-unreadable");
        let pod = table_pod(
            &dir,
            &[("main", &["https://play.example.test"])],
            |settings| {
                settings.bake_dir = Some(dir.0.join("bakes"));
                settings.bake = Some(test_bake("http://127.0.0.1:5210"));
                settings.bake_queue_depth = 8;
                settings.bake_realm = Some("main".to_string());
            },
        )
        .await;
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let zip = realm_zip(2, 4, 777, 1);
        let published = pod.published.as_ref().unwrap();
        published
            .publish(&key.published_rel("main"), zip.clone().into())
            .await
            .unwrap();

        published.faults().read_fails.store(usize::MAX, SeqCst);
        for file in [key.zip_name(), "2,4.777-spec.json".to_string()] {
            let response = get_in_realm(&pod, "main", 0, file.clone()).await;
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let (status, _, _) = body_of(response).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{file}");
        }
        assert!(pod.bake_queue().await.0.is_empty());

        published.faults().read_fails.store(1, SeqCst);
        let (status, source, body) =
            body_of(get_in_realm(&pod, "main", 0, key.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        assert_eq!(body, zip);

        // The rig queues a real miss.
        let missing = ImposterKey::new(0, 3, 4, 777).unwrap();
        let (status, _, _) = body_of(get_in_realm(&pod, "main", 0, missing.zip_name()).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(pod.bake_queue().await.0, vec![missing.tile]);
    }

    /// An upstream archive that differs from the recorded bytes is not served
    /// while the published archive cannot be read: the answer is 503, and
    /// the fetched archive is not remembered.
    #[tokio::test]
    async fn a_conflicting_upstream_archive_never_stands_in_for_an_unreadable_publication() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tempdir("imp-upstream-conflict-unreadable");
        let realm = "https://realm-a.example.test/main";
        let enc = key::realm_dir_of(realm).unwrap();
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let rel = key.published_rel("main");
        let (kept, fetched) = (realm_zip(2, 4, 777, 1), realm_zip(2, 4, 777, 2));
        let (base, _) = upstream_serving(fetched.clone()).await;
        let pod = shared_pod(&dir, base, realm, ledger_for(&dir)).await;
        let published = pod.published.as_ref().unwrap();
        published.publish(&rel, kept.clone().into()).await.unwrap();

        published.faults().read_fails.store(usize::MAX, SeqCst);
        let err = prefer_published(&pod, &key, fetched).await.unwrap_err();
        assert!(err.is::<crate::publication::Unreadable>(), "{err:#}");
        let response = get_in_realm(&pod, &enc, 0, key.zip_name()).await;
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let (status, _, _) = body_of(response).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        pod.supply.landed().await;

        published.faults().read_fails.store(0, SeqCst);
        let (status, source, body) =
            body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some("published"))
        );
        assert_eq!(body, kept);
    }

    /// A replica that names the bake realm but runs no baker asks for a
    /// bake of a miss of it in the rows, and makes no local store or queue
    /// directory; its status shows the queue and no baker. With the rows
    /// down the miss is still a plain 404.
    #[tokio::test]
    async fn a_replica_without_a_baker_queues_its_misses_in_the_rows() {
        let dir = tempdir("imp-bake-gate-replica");
        let rows = bake_rows::MemoryBakeRows::shared();
        let shared = dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let mut settings = Settings::for_tests(dir.0.join("local"));
        settings.publication_dir = Some(shared);
        settings.realms = vec![(
            "main".to_string(),
            vec!["https://play.example.test".to_string()],
        )];
        settings.bake_realm = Some("main".to_string());
        let pod = State::new(
            settings,
            crate::http::Outbound::for_tests(),
            ledger_for(&dir),
            rows.clone(),
        )
        .await
        .unwrap();
        assert!(matches!(&pod.bake, Some(Baker::Rows(rows)) if !rows.bakes()));
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let (status, _, _) = body_of(get_in_realm(&pod, "main", 0, key.zip_name()).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(pod.bake_queue().await.0, vec![key.tile]);
        assert_eq!(rows.row("main", key.tile), Some((0, 0)));
        let status = status_of(&pod).await;
        assert_eq!(status["bake_enabled"], false, "{status}");
        assert_eq!(status["bake_queue"], json!(["0/2,4"]), "{status}");
        assert!(!dir.0.join("local").exists());

        rows.down.store(true, std::sync::atomic::Ordering::Relaxed);
        let other = ImposterKey::new(0, 3, 5, 778).unwrap();
        let (status, _, _) = body_of(get_in_realm(&pod, "main", 0, other.zip_name()).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        rows.down.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(pod.bake_queue().await.0, vec![key.tile]);
    }

    /// With publications on and the upstream down, a request naming the
    /// upstream's realm in any form of its spelling, or by its name, reads
    /// the archive published under the name instead of answering 502.
    #[tokio::test]
    async fn every_spelling_of_the_upstream_realm_reads_its_publication() {
        let dir = tempdir("imp-upstream-spellings");
        let realm = "https://realm-a.example.test/main";
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let pod = shared_pod(&dir, "http://127.0.0.1:9".into(), realm, ledger_for(&dir)).await;
        let published = pod.published.clone().unwrap();
        let rel = key.published_rel("main");
        publish_verified(&published, &rel, &key, realm_zip(2, 4, 777, 1).into())
            .await
            .unwrap();
        for request in [
            realm,
            "https://realm-a.example.test/main/about",
            "https://realm-a.example.test/main/",
            "HTTPS://Realm-A.example.test:443/main",
            "main",
        ] {
            let enc = key::realm_dir_of(request).unwrap();
            let (status, source, body) =
                body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!(
                (status, source.as_deref()),
                (StatusCode::OK, Some("published")),
                "{request}"
            );
            assert_eq!(body, realm_zip(2, 4, 777, 1));
            let (status, _, _) =
                body_of(get_in_realm(&pod, &enc, 0, "2,4.777-spec.json".to_string()).await).await;
            assert_eq!(status, StatusCode::OK, "{request}");
        }
    }

    /// The node's public URL and the renderer's address share `realms/main`:
    /// a miss in any spelling of the bake realm queues one bake, whose zip,
    /// written under the renderer's about URL, is published under the bake
    /// realm's name and then served to every spelling. The renderer's
    /// address itself is no name a request may use.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bake_answers_every_spelling_of_the_bake_realm() {
        let dir = tempdir("imp-bake-spellings");
        let server = "http://127.0.0.1:5210";
        let pod = table_pod(&dir, &[], |settings| {
            settings.public_url = Some("https://play.example.test".to_string());
            settings.bake_dir = Some(dir.0.join("bakes"));
            settings.bake = Some(test_bake(server));
            settings.bake_queue_depth = 8;
            settings.bake_realm = Some(key::MAIN_REALM.to_string());
        })
        .await;
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let spellings = [
            "https://play.example.test/about",
            "https://play.example.test",
            "https://PLAY.example.test:443/about/",
            "main",
        ];
        for request in spellings {
            let enc = key::realm_dir_of(request).unwrap();
            let (status, _, _) = body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{request}");
        }
        assert_eq!(pod.bake_queue().await.0, vec![key.tile]);

        let renderer = key::realm_dir_of(&key::renderer_realm(server)).unwrap();
        assert_eq!(renderer, "http%3A%2F%2F127.0.0.1%3A5210%2Fabout");
        let staging = dir.0.join("bakes/staging/bake-fixture");
        let level = staging.join("imposters/realms").join(&renderer).join("0");
        std::fs::create_dir_all(&level).unwrap();
        std::fs::write(level.join(key.zip_name()), realm_zip(2, 4, 777, 5)).unwrap();
        assert_eq!(
            tokio::task::block_in_place(|| bake::harvest(pod.bake_target(), &staging, 0)).unwrap(),
            bake::Harvested {
                kept: 1,
                unpublished: 0,
                conflicted: 0,
                refused: 0
            }
        );
        let published = pod.published.as_ref().unwrap();
        assert!(published.contains("realms/main/0/2,4.777.zip"));
        assert_eq!(
            std::fs::read_dir(published.root().join("realms"))
                .unwrap()
                .count(),
            1
        );
        for request in spellings {
            let enc = key::realm_dir_of(request).unwrap();
            let (status, source, body) =
                body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!(
                (status, source.as_deref()),
                (StatusCode::OK, Some("published")),
                "{request}"
            );
            assert_eq!(body, realm_zip(2, 4, 777, 5));
        }
        let (status, _, _) = body_of(get_in_realm(&pod, &renderer, 0, key.zip_name()).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "the renderer's address");
    }

    /// When the bake realm is the upstream's, a bake and the upstream publish
    /// under the one name, which every request of the realm reads.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bake_of_the_upstream_realm_lands_where_requests_read() {
        let dir = tempdir("imp-bake-upstream-realm");
        let realm = "https://realm-a.example.test/main";
        let server = "http://127.0.0.1:5210";
        let pod = table_pod(&dir, &[], |settings| {
            settings.bake_dir = Some(dir.0.join("bakes"));
            settings.upstream = Some(Upstream {
                base: "http://127.0.0.1:9".to_string(),
                realm: realm.to_string(),
            });
            settings.bake = Some(test_bake(server));
            settings.bake_queue_depth = 8;
            settings.bake_realm = Some(key::MAIN_REALM.to_string());
        })
        .await;
        assert_eq!(pod.store_realm.as_deref(), Some("main"));
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let staging = dir.0.join("bakes/staging/bake-fixture");
        let level = staging
            .join("imposters/realms")
            .join(key::realm_dir_of(&key::renderer_realm(server)).unwrap())
            .join("0");
        std::fs::create_dir_all(&level).unwrap();
        std::fs::write(level.join(key.zip_name()), realm_zip(2, 4, 777, 6)).unwrap();
        tokio::task::block_in_place(|| bake::harvest(pod.bake_target(), &staging, 0)).unwrap();
        assert!(
            pod.published
                .as_ref()
                .unwrap()
                .contains(&key.published_rel("main"))
        );
        for request in [realm.to_string(), format!("{realm}/about")] {
            let enc = key::realm_dir_of(&request).unwrap();
            let (status, source, _) =
                body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
            assert_eq!(
                (status, source.as_deref()),
                (StatusCode::OK, Some("published")),
                "{request}"
            );
        }
    }

    /// Archives in the directory named after a configured spelling or after
    /// its about URL are read, though never written there, by every
    /// spelling and by name; an archive under the canonical name comes first.
    #[tokio::test]
    async fn an_archive_under_a_configured_spellings_directory_is_still_read() {
        let dir = tempdir("imp-legacy-dirs");
        let realm = "https://Realm-A.example.test/main";
        let about = "https://realm-a.example.test/main/about";
        let pod = shared_pod(&dir, "http://127.0.0.1:9".into(), realm, ledger_for(&dir)).await;
        let published = pod.published.as_ref().unwrap();
        let spelled = ImposterKey::new(0, 2, 4, 777).unwrap();
        let normal = ImposterKey::new(0, 3, 5, 9).unwrap();
        for (key, legacy, fill) in [(&spelled, realm, 7u8), (&normal, about, 8u8)] {
            let rel = key.published_rel(&key::realm_dir_of(legacy).unwrap());
            publish_verified(
                published,
                &rel,
                key,
                realm_zip(key.tile.x, key.tile.y, key.crc, fill).into(),
            )
            .await
            .unwrap();
        }
        for request in [realm, about, "main"] {
            let enc = key::realm_dir_of(request).unwrap();
            for (key, fill) in [(&spelled, 7u8), (&normal, 8u8)] {
                let (status, source, body) =
                    body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
                assert_eq!(
                    (status, source.as_deref()),
                    (StatusCode::OK, Some("published")),
                    "{request}"
                );
                assert_eq!(body, realm_zip(key.tile.x, key.tile.y, key.crc, fill));
            }
            let (status, _, _) =
                body_of(get_in_realm(&pod, &enc, 0, "2,4.777-spec.json".to_string()).await).await;
            assert_eq!(status, StatusCode::OK, "{request}");
        }
        publish_verified(
            published,
            &spelled.published_rel("main"),
            &spelled,
            realm_zip(2, 4, 777, 1).into(),
        )
        .await
        .unwrap();
        let (_, _, body) = body_of(get_in_realm(&pod, "main", 0, spelled.zip_name()).await).await;
        assert_eq!(body, realm_zip(2, 4, 777, 1), "the canonical name first");
    }

    /// A request whose realm the table does not name (a world's about URL
    /// among them) is served the upstream's archive of the tile and crc with
    /// main's headers, fetched once for every such realm and then served
    /// from memory, and keeps nothing durable: no publication is read (not
    /// even an archive under the request's own spelling) or written, no row,
    /// no bake. Its spec is a 404 and the crc's ETag a 304 with no fetch.
    /// The configured realm afterwards still fetches the tile and publishes
    /// it: the memory copy of the unknown realms never stands in for it.
    #[tokio::test]
    async fn an_unknown_realm_is_read_through_and_keeps_nothing() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tempdir("imp-unknown-realm");
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let zip = realm_zip(2, 4, 777, 1);
        let (base, hits) = upstream_serving(zip.clone()).await;
        let pod = table_pod(&dir, &[], |settings| {
            settings.bake_dir = Some(dir.0.join("bakes"));
            settings.upstream = Some(Upstream {
                base,
                realm: "https://realm-a.example.test/main".to_string(),
            });
            settings.bake = Some(test_bake("http://127.0.0.1:5210"));
            settings.bake_queue_depth = 8;
            settings.bake_realm = Some(key::MAIN_REALM.to_string());
        })
        .await;
        let published = pod.published.as_ref().unwrap();
        let unknown = "https://unknown.example.test/main";
        let about = format!("{unknown}/about");
        // Where a read of the request's own spelling would find them.
        for spelling in [unknown, about.as_str()] {
            let rel = key.published_rel(&key::realm_dir_of(spelling).unwrap());
            publish_verified(published, &rel, &key, realm_zip(2, 4, 777, 3).into())
                .await
                .unwrap();
        }
        let requests = [
            key::realm_dir_of(unknown).unwrap(),
            key::realm_dir_of(&about).unwrap(),
            key::realm_dir_of(
                "https://worlds-content-server.decentraland.org/world/name.dcl.eth/about",
            )
            .unwrap(),
            "unknown".to_string(),
            "https://realm-a.example.test/other".to_string(),
            "%FF".to_string(),
            "..".to_string(),
        ];
        for (n, realm) in requests.iter().enumerate() {
            let response = get_in_realm(&pod, realm, 0, key.zip_name()).await;
            let headers = response.headers().clone();
            let (status, source, body) = body_of(response).await;
            let from = if n == 0 { "cdn" } else { "store" };
            assert_eq!(
                (status, source.as_deref()),
                (StatusCode::OK, Some(from)),
                "{realm}"
            );
            assert_eq!(body, zip, "{realm}: the upstream's bytes");
            assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
            assert_eq!(
                headers[header::CACHE_CONTROL],
                "public, max-age=31536000, immutable"
            );
            assert_eq!(headers[header::ETAG], "\"777\"");
            pod.unknown_supply.landed().await;
            assert_eq!(hits.load(SeqCst), 1, "{realm}: one fetch for every realm");
            let mut tagged = HeaderMap::new();
            tagged.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"777\""));
            let response = imposter(
                AxState(pod.clone()),
                Path((realm.clone(), "0".to_string(), key.zip_name())),
                tagged,
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{realm}");
            let (status, _, _) =
                body_of(get_in_realm(&pod, realm, 0, "2,4.777-spec.json".to_string()).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{realm} spec");
        }
        assert_eq!(hits.load(SeqCst), 1);
        pod.supply.landed().await;
        assert_eq!(pod.bake_queue().await, (Vec::new(), None));
        assert!(!published.contains(&key.published_rel("main")));
        assert_eq!(
            published
                .recorded(&key.published_rel("main"))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            std::fs::read_dir(published.root().join("realms"))
                .unwrap()
                .count(),
            2,
            "only the two planted directories"
        );

        let (status, source, body) =
            body_of(get_in_realm(&pod, "main", 0, key.zip_name()).await).await;
        assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
        assert_eq!(body, zip);
        assert_eq!(hits.load(SeqCst), 2);
        pod.supply.landed().await;
        assert!(published.contains(&key.published_rel("main")), "published");
    }

    /// A local upstream answering each zip request with what `answer` gives
    /// for its file name, counting its requests.
    async fn upstream_answering<F, Fut>(answer: F) -> (String, Arc<std::sync::atomic::AtomicUsize>)
    where
        F: Fn(String) -> Fut + Clone + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        let upstream = Router::new().route(
            "/imposters/realms/{realm}/{level}/{file}",
            get(move |Path((_, _, file)): Path<(String, String, String)>| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                answer(file)
            }),
        );
        tokio::spawn(async move { axum::serve(listener, upstream).await });
        (base, hits)
    }

    /// A pod over publications whose upstream is `base`, whose realm the
    /// table names `main`.
    async fn unknown_realm_pod(dir: &TempDir, base: String, slot_wait: Duration) -> Shared {
        table_pod(dir, &[], |settings| {
            settings.upstream = Some(Upstream {
                base,
                realm: "https://realm-a.example.test/main".to_string(),
            });
            settings.unknown_realm_slot_wait = slot_wait;
        })
        .await
    }

    fn world_realm(n: usize) -> String {
        key::realm_dir_of(&format!(
            "https://worlds.example.test/world/w{n}.dcl.eth/about"
        ))
        .unwrap()
    }

    /// Requests of realms the table does not name for one tile, arriving
    /// together, fetch it once; a tile the upstream lacks is asked once and
    /// then answered from the remembered miss. Nothing reaches the mount or
    /// the ledger.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn unknown_realm_requests_for_a_tile_fetch_it_once() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tempdir("imp-unknown-once");
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let absent = ImposterKey::new(0, 2, 4, 778).unwrap();
        let zip = realm_zip(2, 4, 777, 1);
        let served = zip.clone();
        let (base, hits) = upstream_answering(move |file: String| {
            let zip = served.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                if file == "2,4.777.zip" {
                    (StatusCode::OK, zip).into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }
        })
        .await;
        let pod = unknown_realm_pod(&dir, base, UNKNOWN_REALM_SLOT_WAIT).await;
        let requests: Vec<_> = (0..8)
            .map(|n| {
                let (pod, realm) = (pod.clone(), world_realm(n));
                tokio::spawn(async move {
                    body_of(get_in_realm(&pod, &realm, 0, key.zip_name()).await).await
                })
            })
            .collect();
        for request in requests {
            let (status, _, body) = request.await.unwrap();
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, zip);
        }
        assert_eq!(hits.load(SeqCst), 1, "one fetch for the eight requests");
        for n in 0..3 {
            let (status, _, _) =
                body_of(get_in_realm(&pod, &world_realm(n), 0, absent.zip_name()).await).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        assert_eq!(hits.load(SeqCst), 2, "the miss is asked once");
        pod.unknown_supply.landed().await;
        let published = pod.published.as_ref().unwrap();
        assert!(
            std::fs::read_dir(published.root().join("realms"))
                .map_or(true, |mut d| d.next().is_none()),
            "no file"
        );
        for rel in [key.published_rel("main"), absent.published_rel("main")] {
            assert_eq!(published.recorded(&rel).await.unwrap(), None, "no row");
        }
    }

    /// With every slot of the realms the table does not name held by a
    /// fetch that does not end, another such request answers 503 once its
    /// wait is out, and a miss of the upstream's realm is still fetched and
    /// served: the two never share a slot.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn held_unknown_realm_slots_leave_the_upstream_realm_served() {
        let dir = tempdir("imp-unknown-slots");
        let known = ImposterKey::new(0, 3, 5, 9).unwrap();
        let waiting = ImposterKey::new(0, 2, 4, 777).unwrap();
        let (base, _) = upstream_answering(|file: String| async move {
            if file == "3,5.9.zip" {
                (StatusCode::OK, realm_zip(3, 5, 9, 1)).into_response()
            } else {
                std::future::pending::<Response>().await
            }
        })
        .await;
        let wait = Duration::from_millis(300);
        let pod = unknown_realm_pod(&dir, base, wait).await;
        let holding: Vec<_> = (0..UNKNOWN_REALM_CONCURRENCY)
            .map(|n| {
                let (pod, realm) = (pod.clone(), world_realm(n));
                let key = ImposterKey::new(0, 0, 0, u32::try_from(n).unwrap() + 1).unwrap();
                tokio::spawn(async move { get_in_realm(&pod, &realm, 0, key.zip_name()).await })
            })
            .collect();
        tokio::time::timeout(Duration::from_secs(10), async {
            while pod.unknown_slots.available_permits() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the slots are taken");
        assert_eq!(pod.upstream_slots.available_permits(), UPSTREAM_CONCURRENCY);

        let started = tokio::time::Instant::now();
        let response = get_in_realm(&pod, &world_realm(9), 0, waiting.zip_name()).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(started.elapsed() >= wait);
        assert!(started.elapsed() < Duration::from_secs(5));

        let (status, source, body) =
            body_of(get_in_realm(&pod, "main", 0, known.zip_name()).await).await;
        assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
        assert_eq!(body, realm_zip(3, 5, 9, 1));
        for request in holding {
            request.abort();
        }
    }

    /// Without an upstream, a realm the table does not name is a 404 that
    /// reads, bakes and keeps nothing.
    #[tokio::test]
    async fn an_unknown_realm_without_an_upstream_is_a_404() {
        let dir = tempdir("imp-unknown-no-upstream");
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let pod = table_pod(
            &dir,
            &[("main", &["https://play.example.test"])],
            |settings| {
                settings.bake_dir = Some(dir.0.join("bakes"));
                settings.bake = Some(test_bake("http://127.0.0.1:5210"));
                settings.bake_queue_depth = 8;
                settings.bake_realm = Some("main".to_string());
            },
        )
        .await;
        let world =
            key::realm_dir_of("https://play.example.test/world/name.dcl.eth/about").unwrap();
        for file in [key.zip_name(), "2,4.777-spec.json".to_string()] {
            for tag in [None, Some("\"777\"")] {
                let mut headers = HeaderMap::new();
                if let Some(tag) = tag {
                    headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static(tag));
                }
                let response = imposter(
                    AxState(pod.clone()),
                    Path((world.clone(), "0".to_string(), file.clone())),
                    headers,
                )
                .await;
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{file} {tag:?}");
            }
        }
        assert_eq!(pod.bake_queue().await, (Vec::new(), None));
        assert!(
            std::fs::read_dir(pod.published.as_ref().unwrap().root().join("realms"))
                .map_or(true, |mut d| d.next().is_none())
        );
    }

    /// With publications, 304 answers only a tile the request's realm is
    /// served: an absent key and `*` without a tile get the answer their
    /// request without If-None-Match would. A realm the table lacks gets
    /// main's 304 for the crc's tag.
    #[tokio::test]
    async fn publications_answer_304_only_for_a_tile_they_serve() {
        let dir = tempdir("imp-etag-published");
        let realm = "https://realm-a.example.test/main";
        let key = ImposterKey::new(0, 2, 4, 777).unwrap();
        let absent = ImposterKey::new(0, 2, 4, 778).unwrap();
        let pod = shared_pod(&dir, "http://127.0.0.1:9".into(), realm, ledger_for(&dir)).await;
        let enc = key::realm_dir_of(realm).unwrap();
        publish_verified(
            pod.published.as_ref().unwrap(),
            &key.published_rel("main"),
            &key,
            realm_zip(2, 4, 777, 7).into(),
        )
        .await
        .unwrap();
        let get = |realm: String, key: ImposterKey, tag: &'static str| {
            let pod = pod.clone();
            async move {
                let mut headers = HeaderMap::new();
                headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static(tag));
                imposter(
                    AxState(pod),
                    Path((realm, "0".to_string(), key.zip_name())),
                    headers,
                )
                .await
                .status()
            }
        };
        let other = key::realm_dir_of("https://unknown.example.test").unwrap();
        assert_eq!(
            get(enc.clone(), key, "\"777\"").await,
            StatusCode::NOT_MODIFIED
        );
        assert_eq!(get(enc.clone(), key, "*").await, StatusCode::NOT_MODIFIED);
        // A realm the table lacks is answered as main does: the crc's tag
        // before any read, `*` by the upstream (down here).
        assert_eq!(
            get(other.clone(), key, "\"777\"").await,
            StatusCode::NOT_MODIFIED
        );
        assert_eq!(get(other, key, "*").await, StatusCode::BAD_GATEWAY);
        // The upstream (refused port) fails, so the absent key is no hit.
        assert_eq!(
            get(enc.clone(), absent, "\"778\"").await,
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(get(enc, absent, "*").await, StatusCode::BAD_GATEWAY);
    }

    /// A seed imported by the realm's name or by a spelling of it lands in
    /// the one directory, which every spelling of the realm and its name
    /// read; a realm the table lacks is refused and writes nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_seed_answers_every_spelling_of_its_realm() {
        let dir = tempdir("imp-seed-spelling");
        let pod = table_pod(
            &dir,
            &[("main", &["https://node.example.test/main"])],
            |_| {},
        )
        .await;
        let cache = |name: &str, x: i32| {
            let corpus = dir.0.join(name).join("0");
            std::fs::create_dir_all(&corpus).unwrap();
            std::fs::write(
                corpus.join(format!("{x},4-spec.json")),
                br#"{"imposters":{},"crc":777}"#,
            )
            .unwrap();
            std::fs::write(corpus.join(format!("{x},4.boimp")), [7u8; 16]).unwrap();
            std::fs::write(corpus.join(format!("{x},4-floor.boimp")), [8u8; 16]).unwrap();
            dir.0.join(name)
        };
        let seeds = [
            ("main", cache("by-name", 2)),
            (
                "HTTPS://Node.example.test/main/about",
                cache("by-spelling", 6),
            ),
        ];
        for (realm, source) in seeds.clone() {
            let (published, realms) = (pod.published.clone().unwrap(), pod.realms.clone());
            let counts = tokio::task::spawn_blocking(move || {
                seed::seed_published(&published, &realms, realm, &source)
            })
            .await
            .unwrap()
            .unwrap();
            assert_eq!(counts.imported, 1, "{realm}");
        }
        let (published, realms) = (pod.published.clone().unwrap(), pod.realms.clone());
        let source = seeds[0].1.clone();
        let refused = tokio::task::spawn_blocking(move || {
            seed::seed_published(
                &published,
                &realms,
                "https://node.example.test/other",
                &source,
            )
        })
        .await
        .unwrap();
        assert!(refused.is_err(), "a realm the table lacks");
        let published = pod.published.as_ref().unwrap();
        assert_eq!(
            std::fs::read_dir(published.root().join("realms"))
                .unwrap()
                .count(),
            1,
            "one directory"
        );
        for x in [2, 6] {
            let key = ImposterKey::new(0, x, 4, 777).unwrap();
            assert!(published.contains(&key.published_rel("main")));
            for spelling in [
                "https://node.example.test/main/about",
                "https://node.example.test/main",
                "https://node.example.test/main/",
                "HTTPS://Node.Example.TEST:443/main/about",
                "main",
            ] {
                let enc = key::realm_dir_of(spelling).unwrap();
                let (status, source, _) =
                    body_of(get_in_realm(&pod, &enc, 0, key.zip_name()).await).await;
                assert_eq!(
                    (status, source.as_deref()),
                    (StatusCode::OK, Some("published")),
                    "{spelling}"
                );
            }
            let other = key::realm_dir_of("https://node.example.test/other/about").unwrap();
            assert_eq!(
                get_in_realm(&pod, &other, 0, key.zip_name()).await.status(),
                StatusCode::NOT_FOUND,
                "another path is another realm"
            );
        }
    }

    #[test]
    fn publication_directories_stay_apart_from_bakes() {
        let raw = |publication: &str, bakes: Option<&str>| RawSettings {
            store_root: Some("/var/lib/catalyst/bvimposters".into()),
            publication_dir: Some(PathBuf::from(publication)),
            bake_dir: bakes.map(PathBuf::from),
            ..RawSettings::default()
        };
        assert!(
            Settings::resolve(raw(
                "/shared/imposters",
                Some("/local/scratch/imposter-bakes")
            ))
            .is_ok()
        );
        let mut baking = raw("/shared/imposters", None);
        baking.bake.enabled = true;
        baking.bake.impost_server = Some("https://catalyst.example".into());
        let err = Settings::resolve(baking).unwrap_err();
        assert!(format!("{err:#}").contains("IMPOSTER_BAKES_DIR"), "{err:#}");
        assert!(
            Settings::resolve(raw("/shared/imposters", Some("/shared/imposters/bakes"))).is_err()
        );
        assert!(Settings::resolve(raw("relative", None)).is_err());
    }
}
