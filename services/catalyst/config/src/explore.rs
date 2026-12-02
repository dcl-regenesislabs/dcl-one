//! The explore plane's settings: mirrors, the boot surface, imposters and the AB CDN.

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
    /// a vote under 100 VP does not weigh in `like_rate`/`like_score`. Empty,
    /// the default, asks none and scores every voter 0; the old service asked
    /// `https://score.snapshot.org/`.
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

    /// The bounded on-disk cache behind `/ab-cdn/*` (`explore::api::ab_cdn`);
    /// a dev `serve` points it at a writable directory. Each process sweeps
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
    /// posture's); empty runs no manifest mirror.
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

    /// The imposter CDN a missed tile is read through from (verified, then kept
    /// in the store); empty, no upstream. A mirror posture names the community
    /// imposter CDN. Temporary, until this node bakes its own tiles
    /// (decentraland/dcl-one#1711).
    #[arg(long, env = "BVIMPOSTERS_UPSTREAM_URL", default_value = "")]
    pub bvimposters_upstream_url: String,

    /// The realm key the upstream's tiles are stored under (a tile's crc is
    /// realm-independent, so this node asks under it whatever realm the client
    /// sent); empty, the Decentraland main realm's about URL. A key, never dialed.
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
    /// with BVIMPOSTERS_BAKE_ENABLED.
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

    /// The bake queue's depth, clamped to 1..=2.
    #[arg(long, env = "BVIMPOSTERS_BAKE_QUEUE_DEPTH", default_value_t = 1)]
    pub bvimposters_bake_queue_depth: u64,

    /// A bake's hard timeout; its process group is killed on expiry.
    #[arg(long, env = "BVIMPOSTERS_BAKE_TIMEOUT_SECS", default_value_t = 1800)]
    pub bvimposters_bake_timeout_secs: u64,

    /// Consecutive bake failures before a tile is quarantined.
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

#[cfg(test)]
mod tests {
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
