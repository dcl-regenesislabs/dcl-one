//! The explore plane's settings: mirrors, the boot surface, imposters and the AB CDN.

use std::path::PathBuf;

use clap::Args;

/// Explore: the places, world-catalogue and events mirrors and the explorer boot surface.
#[derive(Args, Clone, Debug)]
pub struct ExploreConfig {
    // explore: the places, world-catalogue and events mirrors (the old
    // catalyrst-places / catalyrst-events names).
    /// Mirror the place catalogue from `PLACES_UPSTREAM_URL`.
    #[arg(long, env = "PLACES_MIRROR_UPSTREAM", default_value_t = false, action = clap::ArgAction::Set)]
    pub places_mirror_upstream: bool,

    /// Explicit upstream places API (the mirror posture's: Decentraland's);
    /// refused if private, loopback or this node, and empty with the mirror on.
    #[arg(long, env = "PLACES_UPSTREAM_URL", default_value = "")]
    pub places_upstream_url: String,

    #[arg(long, env = "PLACES_MIRROR_INTERVAL_SECS", default_value_t = 3600)]
    pub places_mirror_interval_secs: u64,

    /// Derive the whole place catalogue from this node's active scene
    /// deployments (the old production mode); without `PLACES_MIRROR_UPSTREAM`
    /// only. Every node derives its own local scenes either way.
    #[arg(long, env = "PLACES_DERIVE_FROM_CONTENT", default_value_t = false, action = clap::ArgAction::Set)]
    pub places_derive_from_content: bool,

    /// One derive pass per this many seconds (`places-derive`).
    #[arg(long, env = "PLACES_DERIVE_INTERVAL_SECS", default_value_t = 300)]
    pub places_derive_interval_secs: u64,

    /// Mirror the world catalogue (the places API's `/api/worlds` list) from `WORLDS_UPSTREAM_URL`.
    #[arg(long, env = "WORLDS_MIRROR_UPSTREAM", default_value_t = false, action = clap::ArgAction::Set)]
    pub worlds_mirror_upstream: bool,

    /// The places API the world list mirrors from (the mirror posture's).
    #[arg(long, env = "WORLDS_UPSTREAM_URL", default_value = "")]
    pub worlds_upstream_url: String,

    #[arg(long, env = "WORLDS_MIRROR_INTERVAL_SECS", default_value_t = 3600)]
    pub worlds_mirror_interval_secs: u64,

    /// Mirror the event catalogue from `EVENTS_UPSTREAM_URL`.
    #[arg(long, env = "EVENTS_MIRROR_UPSTREAM", default_value_t = false, action = clap::ArgAction::Set)]
    pub events_mirror_upstream: bool,

    /// The events API the catalogue mirrors from (the mirror posture's).
    #[arg(long, env = "EVENTS_UPSTREAM_URL", default_value = "")]
    pub events_upstream_url: String,

    #[arg(long, env = "EVENTS_MIRROR_INTERVAL_SECS", default_value_t = 3600)]
    pub events_mirror_interval_secs: u64,

    /// The feature-flags service the Foundation event creators are read from (`<base>/events.json`, every five
    /// minutes, whatever `EXPLORER_MIRRORS_ENABLED` says); empty reads none and labels no creator.
    #[arg(long, env = "EVENTS_FEATURE_FLAGS_URL", default_value = "")]
    pub events_feature_flags_url: String,

    /// Optional `X-Address-Hash` that request adds beside its decentraland.org Referer (the old events service's
    /// `FEATURE_FLAGS_USER_ID`); labelling works without it. Also accepts EVENTS_FEATURE_FLAGS_USER_ID_FILE.
    #[arg(long, env = "EVENTS_FEATURE_FLAGS_USER_ID", hide_env_values = true)]
    pub events_feature_flags_user_id: Option<String>,

    /// Adopt the rows the events mirror wrote as this node's own (`origin = 'local'`), once the old service stops and the mirror is off; `explore.mirror_state` records it, so it runs once per database.
    #[arg(long, env = "EVENTS_MIRROR_ADOPT", default_value_t = false, action = clap::ArgAction::Set)]
    pub events_mirror_adopt: bool,

    /// Legacy website origin for sitemap URLs, world-event default posters and Slack links.
    #[arg(
        long,
        env = "EVENTS_BASE_URL",
        default_value = "https://events.decentraland.org"
    )]
    pub events_base_url: String,

    /// Public Sites origin for event notification page links.
    #[arg(
        long,
        env = "EVENTS_SITE_URL",
        default_value = "https://decentraland.org"
    )]
    pub events_site_url: String,

    /// The jump-in site the event notifications link to
    /// (`JUMP_IN_SITE_URL/events?id=&position=&realm=`, the old service's
    /// `Notifications/index.ts:18,30-39`); also the prefix the Slack
    /// submission notice recognises as a generated event link.
    #[arg(
        long,
        env = "JUMP_IN_SITE_URL",
        default_value = "https://decentraland.org/jump"
    )]
    pub jump_in_site_url: String,

    /// Bearer for `GET /api/events/moderation` and the admin-only event
    /// filters; unset refuses them.
    #[arg(long, env = "CATALYRST_EVENTS_ADMIN_TOKEN", hide_env_values = true)]
    pub catalyrst_events_admin_token: Option<String>,

    /// Optional Slack-compatible moderation webhook; unset disables delivery.
    /// Requires OPS_WRITES_ENABLED. Also accepts SLACK_WEBHOOK_FILE.
    #[arg(long, env = "SLACK_WEBHOOK", hide_env_values = true)]
    pub events_slack_webhook: Option<String>,

    /// Queue the reminder job's `:runner:` upcoming-event Slack notice, one per
    /// occurrence, through the moderation outbox to SLACK_WEBHOOK. Disabled by
    /// default; requires OPS_WRITES_ENABLED and a nonempty webhook.
    #[arg(long, env = "EVENTS_UPCOMING_SUMMARIES_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub events_upcoming_summaries_enabled: bool,

    /// The places admin bearer (the reports queue, POIs, moderation,
    /// featured, rankings; also PLACES_ADMIN_AUTH_TOKEN_FILE); unset refuses it.
    #[arg(long, env = "PLACES_ADMIN_AUTH_TOKEN", hide_env_values = true)]
    pub places_admin_auth_token: Option<String>,

    /// The data team's automated-ranking bearer (also DATA_TEAM_AUTH_TOKEN_FILE).
    #[arg(long, env = "DATA_TEAM_AUTH_TOKEN", hide_env_values = true)]
    pub data_team_auth_token: Option<String>,

    /// Wallets whose signed fetch may moderate places (highlight, rating,
    /// disable), comma-separated.
    #[arg(long, env = "PLACES_ADMIN_ADDRESSES", value_delimiter = ',')]
    pub places_admin_addresses: Vec<String>,

    /// The places site the social cards' canonical URLs and the moderation
    /// notices link to (the old service's `PLACES_BASE_URL`, `Place/utils.ts`).
    #[arg(
        long,
        env = "PLACES_BASE_URL",
        default_value = "https://decentraland.org/places"
    )]
    pub places_base_url: String,

    /// The Snapshot score API the favorite and like writes ask for the
    /// signer's voting power (upstream's `fetchScore`, `Snapshot/utils.ts:90`);
    /// a vote under 100 VP does not weigh in `like_rate`/`like_score`.
    /// Only a node with `DATA_WRITES_ENABLED` records local votes and asks
    /// this API; the mirror posture leaves those writes off by default.
    /// `NODE_POSTURE=mirror` sets `https://score.snapshot.org/`; island,
    /// journey and a node with no posture leave it empty. Empty asks none
    /// and scores every voter 0: with user writes on, `catalyst serve` under
    /// `NODE_POSTURE=mirror` refuses to start (`catalyst index` records no
    /// vote and starts) and every other node logs a startup warning.
    #[arg(long, env = "SNAPSHOT_SCORE_URL", default_value = "")]
    pub snapshot_score_url: String,

    /// Optional Slack-compatible webhook for the places moderation notices
    /// (a disable, a rating upgrade); unset captures none. Requires
    /// OPS_WRITES_ENABLED. Also accepts PLACES_MODERATION_WEBHOOK_FILE.
    #[arg(long, env = "PLACES_MODERATION_WEBHOOK", hide_env_values = true)]
    pub places_moderation_webhook: Option<String>,

    /// Optional Slack-compatible webhook for the place ingestion notices of
    /// the `places-derive` job (a new place, an updated place, places
    /// overwritten by a deployment, a scene whose metadata cannot be read,
    /// repeated failed passes). Unset, the default, queues and posts none;
    /// set, it also runs the `moderation-hook` delivery job without
    /// OPS_WRITES_ENABLED. Also accepts PLACES_INGESTION_WEBHOOK_FILE.
    #[arg(long, env = "PLACES_INGESTION_WEBHOOK", hide_env_values = true)]
    pub places_ingestion_webhook: Option<String>,

    /// Origins the explore `/api` CORS allows beside upstream's lists
    /// (places and events alike): comma-separated JavaScript-style regular
    /// expressions matched against the Origin header as written, e.g.
    /// `^https://explore\.example\.org$`. Empty adds none; an invalid
    /// pattern refuses to start.
    #[arg(long, env = "EXPLORE_CORS_ORIGINS", value_delimiter = ',')]
    pub explore_cors_origins: Vec<String>,

    // explore/api: the explorer boot surface (realm provider,
    // local Registry gateway, dcl-lists, denylist, feature flags, atlas map).
    /// Run the four explorer mirrors (lists, denylist, feature flags, tile
    /// grid) against the `EXPLORER_*_SOURCE_URL` sources; off, the routes
    /// serve what the database holds. The local Registry gateway remains available
    /// independently when its backend is configured.
    #[arg(long, env = "EXPLORER_MIRRORS_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub explorer_mirrors_enabled: bool,

    /// The bounded on-disk cache behind `/ab-cdn/*` (`explore::api::ab_cdn`)
    /// when `ASSET_BUNDLES_DIR` is unset, never created when it is set; a
    /// dev `serve` points it at a writable directory. Each process sweeps
    /// and evicts it on its own, so it is kept local to the process; a
    /// shared one would need that maintenance run as one leased job.
    #[arg(
        long,
        env = "AB_CDN_CACHE_DIR",
        default_value = "/var/lib/catalyst/ab-cdn"
    )]
    pub ab_cdn_cache_dir: String,

    #[arg(long, env = "AB_CDN_CACHE_MAX_BYTES", default_value_t = 21_474_836_480)]
    pub ab_cdn_cache_max_bytes: u64,

    /// The satellite map tiles' own file cache budget, in `<AB_CDN_CACHE_DIR>/satellite-maps`
    /// (`explore::api::satellite_maps`): apart from the bundles' budget, so tiles never evict bundles.
    #[arg(
        long,
        env = "SATELLITE_MAPS_CACHE_MAX_BYTES",
        default_value_t = 2_147_483_648
    )]
    pub satellite_maps_cache_max_bytes: u64,

    /// Directory of immutable Bevy JPEG sections and their atomically published manifest.
    #[arg(long, env = "SATELLITE_MAPS_PUBLISHED_DIR", value_parser = absolute_dir)]
    pub satellite_maps_published_dir: Option<PathBuf>,

    /// The durable asset-bundle publications (`<producer-key>`: bundle
    /// files; manifests are rows of `ops.asset_bundle_manifests`, and a
    /// `manifest/…` file here is not read) every replica shares; an existing
    /// absolute directory the node never creates, apart from
    /// `AB_CDN_CACHE_DIR` even through links. Unset, fetched objects stay in
    /// the evicting cache alone. Set, it is the only copy, and only entities
    /// this node holds (deployed in its content or Worlds catalogue, not
    /// denylisted) are published: a held entity's wearable, emote or LOD key
    /// is published here immutably as it is fetched (one that cannot be
    /// published is served without being kept); a held entity's successful
    /// manifest has the files it lists fetched and published, then its row
    /// written; anything else is served without being stored. A manifest is
    /// asked from the sources again once this pod's copy is a minute old.
    /// No answer of a source removes a stored key: a 404 or 403 is a miss
    /// for that request. A stored key is removed when a request names an
    /// entity on the content denylist, and by the hourly holding sweep for
    /// entities the node no longer holds or its denylist names. The
    /// conversion job (`ABGEN_LAMBDA_FUNCTION`) publishes its finished
    /// results here too.
    #[arg(long, env = "ASSET_BUNDLES_DIR", value_parser = absolute_dir)]
    pub asset_bundles_dir: Option<PathBuf>,

    /// Whether an `/ab-cdn` request stores what it fetched. Off, requests
    /// serve from the sources and the stored copies but write neither the
    /// mount nor manifest rows: for when the conversion job is the only
    /// publisher.
    #[arg(long, env = "AB_CDN_STORE_ON_REQUEST", default_value_t = true, action = clap::ArgAction::Set)]
    pub ab_cdn_store_on_request: bool,

    /// The explorer mirrors' sources (the mirror posture's: Decentraland's);
    /// an empty one runs no mirror of it.
    #[arg(long, env = "EXPLORER_LISTS_SOURCE_URL", default_value = "")]
    pub explorer_lists_source_url: String,

    #[arg(long, env = "EXPLORER_DENYLIST_SOURCE_URL", default_value = "")]
    pub explorer_denylist_source_url: String,

    #[arg(long, env = "EXPLORER_FEATURE_FLAGS_SOURCE_URL", default_value = "")]
    pub explorer_feature_flags_source_url: String,

    /// The Registry `/asset-bundle-registry/entities/*`, `/worlds/*/manifest`,
    /// `/denylist` and `/queues/status` reads go to, without a cache: a loopback
    /// URL is the local abgen runtime with native Registry state, any other a
    /// public Registry. Empty answers the entity reads `[]`. Profiles are
    /// always served from this node's own entities.
    #[arg(long, env = "EXPLORER_REGISTRY_SOURCE_URL", default_value = "")]
    pub explorer_registry_source_url: String,

    /// The render directory `/satellite/{z}/{x}/{y}` is painted from
    /// (`manifest.json`, `<cx>/<cy>.png`, `<cx>/<cy>.t.png`), mirrored into
    /// the blob store with the explorer mirrors (the old satelliteMirror);
    /// unset or blank, the satellite mirror does not run.
    #[arg(long, env = "SATELLITE_MIRROR_UPSTREAM_URL")]
    pub satellite_mirror_upstream_url: Option<String>,

    #[arg(long, env = "SATELLITE_MIRROR_INTERVAL_SECS", default_value_t = 21_600)]
    pub satellite_mirror_interval_secs: u64,

    /// The render rig may be a private (tailnet) address: the satellite pass reads that one configured upstream past the SSRF
    /// guard (the relay's CATALYRST_RPC_ALLOW_PRIVATE_UPSTREAM rule).
    #[arg(long, env = "SATELLITE_MIRROR_ALLOW_PRIVATE_UPSTREAM", default_value_t = false, action = clap::ArgAction::Set)]
    pub satellite_mirror_allow_private_upstream: bool,

    /// Decoded region renders held in memory, in MiB (the old map service's budget).
    #[arg(long, env = "SATELLITE_SOURCE_BUDGET_MB", default_value_t = 256)]
    pub satellite_source_budget_mb: usize,

    /// Encoded satellite tiles held in memory.
    #[arg(long, env = "SATELLITE_OUTPUT_ENTRIES", default_value_t = 4096)]
    pub satellite_output_entries: usize,

    /// The genesis manifest served at `/world-manifest.json`, mirrored with
    /// the explorer mirrors (the old worldManifestMirror; the mirror
    /// posture's); empty runs no manifest mirror, and the node serves the
    /// manifest it computes from its own active scenes instead. Read through
    /// [`ExploreConfig::world_manifest_upstream`].
    #[arg(long, env = "WORLD_MANIFEST_UPSTREAM_URL", default_value = "")]
    pub world_manifest_upstream_url: String,

    #[arg(
        long,
        env = "WORLD_MANIFEST_MIRROR_INTERVAL_SECS",
        default_value_t = 86_400
    )]
    pub world_manifest_mirror_interval_secs: u64,

    /// The event poster bucket `/poster[-vertical]/{file}` reads through
    /// while `EVENTS_MIRROR_UPSTREAM` is on (the old `@upstream-poster`; the
    /// mirror posture's); empty reads none.
    #[arg(long, env = "EVENTS_POSTER_UPSTREAM_URL", default_value = "")]
    pub events_poster_upstream_url: String,

    /// Where the OpenSea resolver sends what it cannot answer (the old
    /// `@dcl_opensea` location); empty (the default) keeps its own 404.
    #[arg(long, env = "OPENSEA_FALLBACK_URL", default_value = "")]
    pub opensea_fallback_url: String,

    /// The CryptoKitties API the OpenSea resolver asks for that contract,
    /// beside an Ethereum RPC upstream only (the mirror posture's); empty
    /// skips that leg.
    #[arg(long, env = "OPENSEA_CRYPTOKITTIES_API", default_value = "")]
    pub opensea_cryptokitties_api: String,

    /// The IPFS gateways (comma-separated, in order) the OpenSea resolver
    /// reads token metadata through (the mirror posture's); empty reads no
    /// `ipfs://` metadata.
    #[arg(long, env = "OPENSEA_IPFS_GATEWAYS", default_value = "")]
    pub opensea_ipfs_gateways: String,

    /// The realm document's `comms.adapter` (the deploy tree sets
    /// `fixed-adapter:archipelago:<ws>://<domain>/ws` while Pulse and NATS run).
    #[arg(long, env = "COMMS_ADAPTER", default_value = "offline:offline")]
    pub comms_adapter: String,

    /// The adapter both `comms` blocks advertise: the realm document's
    /// (`offline:offline` when unset) and `/about`'s (`content::about_comms`,
    /// left out when unset). The deploy tree sets `archipelago:<ws>://<domain>/ws`.
    #[arg(long, env = "COMMS_FIXED_ADAPTER")]
    pub comms_fixed_adapter: Option<String>,

    /// The realm document's `bff.publicUrl`.
    #[arg(long, env = "BFF_URL", default_value = "/bff")]
    pub bff_url: String,
}

impl ExploreConfig {
    /// `WORLD_MANIFEST_UPSTREAM_URL` trimmed and without trailing slashes,
    /// so a blank or a bare `/` names no copy. The route's copy mode and the
    /// startup warning both read this one value, so they cannot disagree.
    pub fn world_manifest_upstream(&self) -> &str {
        self.world_manifest_upstream_url
            .trim()
            .trim_end_matches('/')
    }
}

/// The imposter store and its bakes.
#[derive(Args, Clone, Debug)]
pub struct ImpostersConfig {
    /// The imposter zip store (`explore::imposters`): a bounded directory
    /// beside the ONE store, filled by this node's own bakes, seeds and
    /// reads through the optional upstream (`BVIMPOSTERS_UPSTREAM_URL`, the
    /// community imposter CDN in the mirror posture), with the bake queue
    /// under `bake/`. Each process sweeps and evicts it on its own, so it is
    /// kept local to the process, and a local store refills from the
    /// upstream when one is set. A store shared between processes is not
    /// supported: it would need that maintenance run as one leased job, and
    /// the baker a guard against running without job leases, and neither
    /// exists.
    #[arg(
        long,
        env = "BVIMPOSTERS_STORE_ROOT",
        default_value = "/var/lib/catalyst/bvimposters"
    )]
    pub bvimposters_store_root: String,

    #[arg(
        long,
        env = "BVIMPOSTERS_STORE_MAX_BYTES",
        default_value_t = 21_474_836_480
    )]
    pub bvimposters_store_max_bytes: u64,

    #[arg(
        long,
        env = "BVIMPOSTERS_MEM_CACHE_BYTES",
        default_value_t = 268_435_456
    )]
    pub bvimposters_mem_cache_bytes: u64,

    /// The durable completed imposter archives every replica shares
    /// (`realms/<name>/<level>/<x>,<y>.<crc>.zip`, `<name>` a realm's
    /// canonical name in the realm table, `BVIMPOSTERS_REALMS`); an existing
    /// absolute directory the node never creates, apart from
    /// `BVIMPOSTERS_STORE_ROOT` even through links. Unset, tiles stay in the
    /// evicting, realm-independent store alone. Set, it is the only copy and
    /// that store is never created: a request whose realm the table does not
    /// name (every world) is read through to the upstream by tile and crc and
    /// kept nowhere, a 404 without an upstream; any other is served from its
    /// realm's verified archive, the upstream answers only the upstream's realm, and
    /// upstream reads, bakes and seeds publish under the realm's canonical
    /// name (an upstream zip that cannot be published is served unkept, and
    /// one that differs from the bytes recorded for its key yields to the
    /// published archive when that archive verifies). A realm is read from
    /// `realms/<name>/`, then from the directories named after its configured
    /// spellings (the spelling percent-encoded, and its about URL), which are
    /// read and never written. `If-None-Match` answers 304
    /// only for a tile served to the request's realm.
    #[arg(long, env = "IMPOSTERS_DIR", value_parser = absolute_dir)]
    pub imposters_dir: Option<PathBuf>,

    /// The realm table of the imposter publications (`IMPOSTERS_DIR`):
    /// `name=spelling[,spelling…];name=…`. A name is `[a-z0-9][a-z0-9_-]{0,62}`
    /// and is the realm's directory; a spelling is how requests name the
    /// realm (a realm URL or a World name). With or without `/about`, a
    /// trailing slash, its default port or the case of its scheme and host a
    /// spelling is the same realm, and a request may also give the name
    /// itself. The node's own addresses of the main realm (`<PUBLIC_URL>`,
    /// `<PUBLIC_URL>/main`, `<PUBLIC_URL>/realm-provider-ea/main`,
    /// `<PUBLIC_URL>/realm-provider-ea`) and, with an upstream,
    /// `BVIMPOSTERS_UPSTREAM_REALM` join the realm `main` unless an entry
    /// already names them; an entry naming one of the node's addresses takes
    /// the others too. Startup refuses a repeated name, a spelling that
    /// is empty, has a query, fragment or user info, names no directory or
    /// appears under two names, and more than 16 realms or 16 spellings of
    /// one realm. The same on every replica.
    #[arg(long, env = "BVIMPOSTERS_REALMS", default_value = "", value_parser = parse_imposter_realms)]
    pub bvimposters_realms: ImposterRealms,

    /// The realm, by its name in `BVIMPOSTERS_REALMS`, that the renderer
    /// bakes: only a miss of this realm queues a bake, and a bake's archives
    /// are published under it. With `IMPOSTERS_DIR` every replica that has
    /// it queues its misses in the database (`ops.imposter_bakes`), for the
    /// replica with `BVIMPOSTERS_BAKE_ENABLED` that holds the bake lease. The
    /// same on every replica; required with `BVIMPOSTERS_BAKE_ENABLED` and
    /// `IMPOSTERS_DIR`, and it must be in the table. Unset, no miss queues a
    /// bake.
    #[arg(long, env = "BVIMPOSTERS_BAKE_REALM")]
    pub bvimposters_bake_realm: Option<String>,

    /// The local workspace of imposter bakes (queue markers, locks and the
    /// renderer's staging) in place of `<BVIMPOSTERS_STORE_ROOT>/bake` and
    /// `<BVIMPOSTERS_STORE_ROOT>/tmp`; absolute, outside `IMPOSTERS_DIR`, and
    /// required to bake with it, where it holds only the staging: the queue
    /// and the failure counts are then rows of `ops.imposter_bakes`.
    #[arg(long, env = "IMPOSTER_BAKES_DIR", value_parser = absolute_dir)]
    pub imposter_bakes_dir: Option<PathBuf>,

    /// The imposter CDN a missed tile is read through from (verified, then kept
    /// in the store; a zip that fails the check answers 502 and is not
    /// remembered); empty, no upstream. A mirror posture names the community
    /// imposter CDN. Temporary, until this node bakes its own tiles
    /// (decentraland/dcl-one#1711).
    #[arg(long, env = "BVIMPOSTERS_UPSTREAM_URL", default_value = "")]
    pub bvimposters_upstream_url: String,

    /// The realm key the upstream's tiles are stored under (a tile's crc is
    /// realm-independent, so this node asks under it whatever realm the client
    /// sent); empty, the Decentraland main realm's about URL. A key, never dialed.
    /// With `IMPOSTERS_DIR` it is a spelling of the realm `main` unless
    /// `BVIMPOSTERS_REALMS` names it, its tiles are published under that
    /// realm's name, and one with no directory of its own (empty, control
    /// characters, a leading dot, or over 255 bytes percent-encoded) refuses
    /// startup.
    /// Temporary, with `BVIMPOSTERS_UPSTREAM_URL` (decentraland/dcl-one#1711).
    #[arg(long, env = "BVIMPOSTERS_UPSTREAM_REALM", default_value = "")]
    pub bvimposters_upstream_realm: String,

    /// Bake a missed tile with the engine's `impost` renderer (off: the store serves only
    /// what was seeded).
    #[arg(long, env = "BVIMPOSTERS_BAKE_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub bvimposters_bake_enabled: bool,

    /// A command prefix giving the renderer a display (e.g. `xvfb-run -a`).
    #[arg(long, env = "BVIMPOSTERS_BAKE_WRAPPER")]
    pub bvimposters_bake_wrapper: Option<String>,

    /// The renderer binary; unset, `impost` from PATH.
    #[arg(long, env = "BVIMPOSTERS_IMPOST_BIN")]
    pub bvimposters_impost_bin: Option<String>,

    /// The realm the renderer loads (this node, e.g. http://127.0.0.1:5210); required
    /// with BVIMPOSTERS_BAKE_ENABLED. With `IMPOSTERS_DIR` it is an address,
    /// not a name requests use: the archives the renderer writes for it are
    /// published under `BVIMPOSTERS_BAKE_REALM`, and an about URL over 255
    /// bytes percent-encoded refuses startup.
    #[arg(long, env = "BVIMPOSTERS_IMPOST_SERVER")]
    pub bvimposters_impost_server: Option<String>,

    /// The catalyst root the renderer reads content from (the engine appends
    /// `/content/`); unset, the realm's own.
    #[arg(long, env = "BVIMPOSTERS_IMPOST_CONTENT_SERVER")]
    pub bvimposters_impost_content_server: Option<String>,

    /// The SDK6 adaption layer bundle the renderer runs legacy scenes with
    /// (`/renderer-artifacts/sdk6-adaption-layer/main/index.min.js` of the
    /// web client artifact); unset, an SDK6 scene bakes empty.
    #[arg(long, env = "BVIMPOSTERS_IMPOST_SDK6_ADAPTION_LAYER")]
    pub bvimposters_impost_sdk6_adaption_layer: Option<String>,

    /// The bake queue's depth, clamped to 1..=2. With `IMPOSTERS_DIR` it is
    /// the tiles queued or baking across the fleet (`ops.imposter_bakes`),
    /// read by every replica with `BVIMPOSTERS_BAKE_REALM`: the same on each.
    #[arg(long, env = "BVIMPOSTERS_BAKE_QUEUE_DEPTH", default_value_t = 1)]
    pub bvimposters_bake_queue_depth: u64,

    /// A bake's hard timeout; its process group is killed on expiry.
    #[arg(long, env = "BVIMPOSTERS_BAKE_TIMEOUT_SECS", default_value_t = 1800)]
    pub bvimposters_bake_timeout_secs: u64,

    /// Consecutive bake failures before a tile is quarantined: not baked
    /// again for `BVIMPOSTERS_BAKE_QUARANTINE_SECS`. With `IMPOSTERS_DIR` the
    /// baker counts them in the tile's `ops.imposter_bakes` row.
    #[arg(long, env = "BVIMPOSTERS_BAKE_MAX_FAILURES", default_value_t = 3)]
    pub bvimposters_bake_max_failures: u64,

    #[arg(
        long,
        env = "BVIMPOSTERS_BAKE_QUARANTINE_SECS",
        default_value_t = 86_400
    )]
    pub bvimposters_bake_quarantine_secs: u64,
}

/// The asset-bundle CDN read-through and the map metadata links.
#[derive(Args, Clone, Debug)]
pub struct AbCdnConfig {
    // explore/api: the asset-bundle CDN read-through cache and the map
    // metadata links (the old catalyrst-ab-cdn bundle and catalyrst-map).
    /// The upstream asset-bundle CDN `/ab-cdn` reads through; unset or empty,
    /// none (every object comes from this node's cache and abgen).
    #[arg(long, env = "ABGEN_UPSTREAM_AB_CDN")]
    pub abgen_upstream_ab_cdn: Option<String>,

    /// Off, every /ab-cdn object answers 404 (the cache directory and budget
    /// are `AB_CDN_CACHE_DIR` / `AB_CDN_CACHE_MAX_BYTES` under explore/api above).
    #[arg(long, env = "AB_CDN_ENABLED", default_value_t = true, action = clap::ArgAction::Set)]
    pub ab_cdn_enabled: bool,

    /// The satellite map's KTX2 tiles and their manifest, which `/satellite-maps` serves as JPEG (off with the
    /// asset-bundle CDN); empty serves none. The mirror posture names Decentraland's (`NODE_POSTURE`).
    #[arg(long, env = "SATELLITE_MAPS_UPSTREAM_URL", default_value = "")]
    pub satellite_maps_upstream_url: String,

    /// What the LAND/Estate metadata `image` points at; unset, `<PUBLIC_URL>/api/v1`.
    #[arg(long, env = "MAP_IMAGE_BASE_URL")]
    pub map_image_base_url: Option<String>,

    /// The marketplace the metadata's `external_url` links to; unset yields no link.
    #[arg(long, env = "MAP_EXTERNAL_BASE_URL")]
    pub map_external_base_url: Option<String>,

    /// Where an estate's `map.png` redirects when the grid holds none of its
    /// parcels (a dissolved or unknown estate), as the atlas does.
    #[arg(
        long,
        env = "MAP_DISSOLVED_ESTATE_IMAGE_URL",
        default_value = "https://ui.decentraland.org/dissolved_estate.png"
    )]
    pub map_dissolved_estate_image_url: String,
}

/// `BVIMPOSTERS_REALMS` as written: each realm's name with its spellings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImposterRealms(pub Vec<(String, Vec<String>)>);

/// Splits `name=spelling[,spelling…];name=…`; what a name or spelling may
/// be is decided where the table is built.
pub fn parse_imposter_realms(value: &str) -> Result<ImposterRealms, String> {
    let mut realms = Vec::new();
    for entry in value.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let (name, spellings) = entry
            .split_once('=')
            .ok_or_else(|| format!("{entry:?} is not name=spelling[,spelling…]"))?;
        realms.push((
            name.trim().to_string(),
            spellings.split(',').map(|s| s.trim().to_string()).collect(),
        ));
    }
    Ok(ImposterRealms(realms))
}

/// A directory override must be absolute: a relative one would follow the
/// working directory of whichever command opened it.
fn absolute_dir(value: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("{value:?} is not an absolute path"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn publication_directories_are_opt_in_and_absolute() {
        let unset =
            crate::config::Config::parse_env_for_tests([("DATABASE_URL", "postgres://x/y")])
                .unwrap();
        assert_eq!(unset.explore.asset_bundles_dir, None);
        assert_eq!(unset.imposters.imposters_dir, None);
        assert_eq!(unset.imposters.imposter_bakes_dir, None);
        let set = crate::config::Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres://x/y"),
            ("ASSET_BUNDLES_DIR", "/shared/asset-bundles"),
            ("IMPOSTERS_DIR", "/shared/imposters"),
            ("IMPOSTER_BAKES_DIR", "/local/scratch/imposter-bakes"),
        ])
        .unwrap();
        assert_eq!(
            set.explore.asset_bundles_dir.as_deref(),
            Some(std::path::Path::new("/shared/asset-bundles"))
        );
        assert_eq!(
            set.imposters.imposters_dir.as_deref(),
            Some(std::path::Path::new("/shared/imposters"))
        );
        assert_eq!(
            set.imposters.imposter_bakes_dir.as_deref(),
            Some(std::path::Path::new("/local/scratch/imposter-bakes"))
        );
        for name in ["ASSET_BUNDLES_DIR", "IMPOSTERS_DIR", "IMPOSTER_BAKES_DIR"] {
            assert!(
                crate::config::Config::parse_env_for_tests([
                    ("DATABASE_URL", "postgres://x/y"),
                    (name, "relative/dir"),
                ])
                .is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn request_storing_is_on_unless_turned_off() {
        let parse = |value: Option<&str>| {
            let mut vars = vec![("DATABASE_URL", "postgres://x/y")];
            vars.extend(value.map(|value| ("AB_CDN_STORE_ON_REQUEST", value)));
            crate::config::Config::parse_env_for_tests(vars)
                .map(|config| config.explore.ab_cdn_store_on_request)
        };
        assert!(parse(None).unwrap());
        assert!(parse(Some("true")).unwrap());
        assert!(!parse(Some("false")).unwrap());
        assert!(parse(Some("maybe")).is_err());
    }

    #[test]
    fn the_imposter_realm_table_is_split_as_written() {
        use super::{ImposterRealms, parse_imposter_realms};
        let parsed = |value: &str| parse_imposter_realms(value).map(|realms| realms.0);
        assert_eq!(parsed(""), Ok(Vec::new()));
        assert_eq!(parsed(" ; "), Ok(Vec::new()));
        assert_eq!(
            parsed("main=https://a.test/main, https://b.test/about ; world = my.dcl.eth;"),
            Ok(vec![
                (
                    "main".to_string(),
                    vec![
                        "https://a.test/main".to_string(),
                        "https://b.test/about".to_string()
                    ]
                ),
                ("world".to_string(), vec!["my.dcl.eth".to_string()]),
            ])
        );
        // Kept for the table's own checks to refuse.
        assert_eq!(
            parsed("main=,a"),
            Ok(vec![(
                "main".to_string(),
                vec![String::new(), "a".to_string()]
            )])
        );
        assert!(parsed("https://a.test/main").is_err(), "no name");
        let unset =
            crate::config::Config::parse_env_for_tests([("DATABASE_URL", "postgres://x/y")])
                .unwrap();
        assert_eq!(
            unset.imposters.bvimposters_realms,
            ImposterRealms::default()
        );
        assert_eq!(unset.imposters.bvimposters_bake_realm, None);
        let set = crate::config::Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres://x/y"),
            ("BVIMPOSTERS_REALMS", "main=https://a.test/main"),
            ("BVIMPOSTERS_BAKE_REALM", "main"),
        ])
        .unwrap();
        assert_eq!(
            set.imposters.bvimposters_realms.0,
            [("main".to_string(), vec!["https://a.test/main".to_string()])]
        );
        assert_eq!(
            set.imposters.bvimposters_bake_realm.as_deref(),
            Some("main")
        );
        assert!(
            crate::config::Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres://x/y"),
                ("BVIMPOSTERS_REALMS", "no-equals-sign"),
            ])
            .is_err()
        );
    }

    #[test]
    fn upcoming_summary_opt_in_is_independent_of_a_moderation_webhook() {
        let disabled = crate::config::Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres://x/y"),
            ("SLACK_WEBHOOK", "https://example.org/moderation"),
        ])
        .unwrap();
        assert!(!disabled.explore.events_upcoming_summaries_enabled);
        for (value, expected) in [("true", true), ("false", false)] {
            let config = crate::config::Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres://x/y"),
                ("EVENTS_UPCOMING_SUMMARIES_ENABLED", value),
            ])
            .unwrap();
            assert_eq!(config.explore.events_upcoming_summaries_enabled, expected);
        }
    }
}
