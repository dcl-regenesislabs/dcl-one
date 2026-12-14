//! The `catalyst pulse` process: the `PULSE_*` environment contract of the
//! old executable, read exactly as it read it (unset and blank mean the
//! default, a typo fails startup), and the server assembled from it.

use std::env::VarError;
use std::sync::Arc;

use super::PulseServer;
use super::cluster::feed::{ClusterFeedPublisher, NoopClusterFeedPublisher};
use super::cluster::nats::{
    DEFAULT_CHANNEL_CAPACITY, DEFAULT_COMMIT_HASH, DEFAULT_DISCOVERY_INTERVAL_MS,
    DEFAULT_SERVER_NAME, NatsClusterFeed, NatsFeedOptions,
};
use super::cluster::{
    ClusterOptions, ClusterTracker, DEFAULT_CLUSTERS_ENABLED, DEFAULT_DWELL_PASSES,
    DEFAULT_ID_PREFIX, DEFAULT_PASS_INTERVAL_MS, DEFAULT_SESSION_RETENTION_PASSES,
    format_cluster_id,
};
use super::handshake::MAX_TIMESTAMP_SKEW_MS;
use super::hardening::{
    DEFAULT_DISCRETE_BURST, DEFAULT_DISCRETE_RATE_PER_SEC, DEFAULT_INPUT_BURST,
    DEFAULT_INPUT_MAX_HZ, DEFAULT_REPLAY_ENTRIES_PER_SOURCE, DEFAULT_REPLAY_ENTRIES_PER_WALLET,
    DEFAULT_REPLAY_ENTRIES_WHITELISTED, DisconnectReason, GameplayRateLimiter,
    HandshakeReplayPolicy, IpWhitelist,
};
use super::interest::{SpatialAreaOfInterest, SpatialAreaOfInterestOptions};
use super::server::{
    DEFAULT_MAX_PEERS, DEFAULT_RING_CAPACITY, DEFAULT_SIMULATION_STEPS, ENET_CAPACITY,
    ENET_CAPACITY_U32, PEER_SLOT_CAPACITY, WT_CAPACITY,
};
use super::transport::webtransport::WtConfig;
use super::transport::webtransport::config::{
    DEFAULT_MAX_DATAGRAM_BYTES, DEFAULT_MAX_MESSAGE_BYTES, DEFAULT_SERVICE_TIMEOUT_MS,
};

const DEFAULT_BIND: &str = "0.0.0.0:9000";
const DEFAULT_WT_BIND: &str = "0.0.0.0:7743";
pub const DEFAULT_LOG_FILTER: &str = "catalyst=info";
const DEFAULT_REPLAY_STATE_PATH: &str = "data/pulse-replay.tsv";
// Every transport slot has a preallocated snapshot ring.
const MAX_SNAPSHOT_HISTORY_CAPACITY: usize = 256;
// The simulation ticker also polls pending connection timeouts.
const MAX_SIMULATION_BASE_TICK_MS: u32 = 1_000;

const BOOL_TRUE: &[&str] = &["1", "true", "yes", "on"];
const BOOL_FALSE: &[&str] = &["0", "false", "no", "off"];

/// Literal pairs on purpose: this table is the process's env contract, and the defaults quoted
/// here are pinned to the constants by `tests::env_docs_defaults_track_the_constants`, so a
/// lockstep bump of a constant fails the build until the prose follows.
pub const ENV_DOCS: &[(&str, &str)] = &[
    (
        "PULSE_LEGACY_HANDSHAKE",
        "obsolete authentication request, validation only: strict lowercase true/false; absent or blank keeps legacy public authentication; accepts true, rejects false as unsupported",
    ),
    (
        "PULSE_V4_ENABLED",
        "obsolete authentication request, validation only: strict lowercase true/false; absent or blank keeps public V4 authentication unavailable; accepts false, rejects true as unavailable",
    ),
    (
        "COMMS_MODERATOR_TOKEN",
        "required moderator bearer for the Pulse ban poll",
    ),
    (
        "AUTHORITATIVE_SERVER_ADDRESS",
        "authoritative scene host wallet (catalyst secrets init writes one); Pulse alone accepts a comma-separated list here. Each listed wallet can exceed the parcel budget on authenticated listener handshakes and updates for encoded AoIs up to 4096 bytes. The same wallets are the only signers of scene-listener grants; a malformed value fails startup",
    ),
    (
        "PULSE_BANS_URL",
        "required HTTPS moderator GET /bans endpoint (loopback HTTP permitted)",
    ),
    (
        "PULSE_AVATAR_ADMISSION_URL",
        "optional HTTPS Gatekeeper avatar admission endpoint; uses COMMS_MODERATOR_TOKEN (loopback HTTP permitted)",
    ),
    (
        "REALM_NAME",
        "additional public Genesis realm when avatar admission is enabled; use the same value as Gatekeeper",
    ),
    (
        "PULSE_BANS_POLL_INTERVAL_SECONDS",
        "positive ban poll interval (default 30)",
    ),
    ("PULSE_BIND", "ENet/UDP bind address (default 0.0.0.0:9000)"),
    (
        "PULSE_MAX_PEERS",
        "admitted connections across ENet and WebTransport, including pending authentication and closing connections, in 1..=4095 (default 4095)",
    ),
    (
        "PULSE_SIMULATION_STEPS_MS",
        "three comma-separated tier intervals in milliseconds, positive and nondecreasing whole multiples of the first interval, which drives the simulation ticker and can be at most 1000 ms (default 50,100,200)",
    ),
    (
        "PULSE_SNAPSHOT_HISTORY_CAPACITY",
        "retained snapshots per peer slot in 1..=256 (default 20)",
    ),
    (
        "PULSE_RESYNC_WITH_DELTA",
        "try a targeted delta on resync when the requested baseline is retained; otherwise send full state, with 1/true/yes/on or 0/false/no/off, case-insensitive (default false)",
    ),
    (
        "PULSE_METRICS_BIND",
        "prometheus /metrics bind address (default 127.0.0.1:5005)",
    ),
    (
        "PULSE_INPUT_MAX_HZ",
        "gameplay input rate cap in Hz (default 20)",
    ),
    (
        "PULSE_INPUT_BURST",
        "gameplay input burst allowance (default 16)",
    ),
    (
        "PULSE_DISCRETE_RATE_PER_SEC",
        "discrete-action rate cap per second (default 20)",
    ),
    (
        "PULSE_DISCRETE_BURST",
        "discrete-action burst allowance (default 16)",
    ),
    (
        "PULSE_SCENE_LISTENER_MAX_PARCELS",
        "scene-listener AoI budget in parcels, except for a listener admitted by a grant: that listener is bounded by its grant's area, which only the multiplayer controller's MULTIPLAYER_MAX_SCENE_PARCELS limits below the map, and like the authoritative host it is priced only past a 4096-byte encoded AoI. A priced AoI counts the sum of rect areas over every announced realm plus 4 per realm (default 4096)",
    ),
    (
        "PULSE_SCENE_LISTENER_WALLETS",
        "comma-separated wallets allowed to open a scene listener, in addition to AUTHORITATIVE_SERVER_ADDRESS; any other listener needs a grant signed by AUTHORITATIVE_SERVER_ADDRESS, and with neither set every listener handshake is refused",
    ),
    (
        "PULSE_IP_LIMITER_ENABLED",
        "enforce concurrent source-IP connection caps; still counts when disabled (default false)",
    ),
    (
        "PULSE_IP_LIMITER_MAX_CONCURRENCY",
        "concurrent players per source IP across ENet and WebTransport, including pending authentication; 0 means unlimited (default 10)",
    ),
    (
        "PULSE_IP_LIMITER_SCENE_LISTENER_MAX_CONCURRENCY",
        "concurrent validated listeners per source IP across both transports; 0 means unlimited (default 2)",
    ),
    (
        "PULSE_FLAGS_URL",
        "explicit full pulse.json URL; HTTPS (loopback HTTP permitted), unset disables remote configuration; initial fetch 5s, request timeout 10s, poll 60s, body at most 1MiB; failures retain last good settings, removed keys restore local settings",
    ),
    (
        "PULSE_IP_LIMITER_WHITELIST",
        "comma-separated exact source IPs of trusted infrastructure, IPv4 or IPv6 (a dotted entry also matches the v4-mapped peer), no CIDR; exempts connection caps, PULSE_REPLAY_ENTRIES_PER_SOURCE (they share PULSE_REPLAY_ENTRIES_WHITELISTED instead) and PULSE_SCENE_LISTENER_MAX_PARCELS on handshake or update; still counted, auth/bans/pre-auth/global transport bounds and other AoI rules apply; an entry that is not an IP fails startup (default unset)",
    ),
    (
        "PULSE_AOI_TIER0_RADIUS",
        "player AoI tier-0 radius in world units: peers this close get full-detail updates (default 30)",
    ),
    (
        "PULSE_AOI_TIER1_RADIUS",
        "player AoI tier-1 radius in world units: peers between tier-0 and this get reduced-detail updates (default 60)",
    ),
    (
        "PULSE_AOI_MAX_RADIUS",
        "player AoI cutoff in world units: peers between tier-1 and this get position-only updates, beyond it they are invisible; at most 800 (default 200)",
    ),
    (
        "PULSE_WT_ENABLED",
        "enables the WebTransport front door: 1/true/yes/on or 0/false/no/off, case-insensitive, unset or blank is off, anything else fails startup (default off)",
    ),
    (
        "PULSE_WT_BIND",
        "WebTransport bind address (default 0.0.0.0:7743)",
    ),
    (
        "PULSE_WT_CERT_PEM",
        "inline TLS certificate PEM for WebTransport (takes precedence over PULSE_WT_CERT_PATH)",
    ),
    (
        "PULSE_WT_CERT_PATH",
        "path to the WebTransport TLS certificate PEM",
    ),
    (
        "PULSE_WT_KEY_PEM",
        "inline TLS key PEM for WebTransport (takes precedence over PULSE_WT_KEY_PATH)",
    ),
    ("PULSE_WT_KEY_PATH", "path to the WebTransport TLS key PEM"),
    (
        "PULSE_WT_MAX_DATAGRAM_BYTES",
        "max WebTransport datagram size in bytes (default 1200)",
    ),
    (
        "PULSE_WT_MAX_MESSAGE_BYTES",
        "max WebTransport message size in bytes (default 4096)",
    ),
    (
        "PULSE_CLUSTERS_ENABLED",
        "derive peer clusters every pass: 1/true/yes/on or 0/false/no/off, case-insensitive, blank or unset keeps the default, anything else fails startup (default true)",
    ),
    (
        "PULSE_CLUSTERS_PASS_INTERVAL_MS",
        "milliseconds between clustering passes; not a bound on broker delivery or client convergence (default 1000)",
    ),
    (
        "PULSE_CLUSTERS_DWELL_PASSES",
        "consecutive passes that must agree on a new assignment before it is published; 1 disables the debounce (default 3)",
    ),
    (
        "PULSE_CLUSTERS_ID_PREFIX",
        "prefix of every boot-scoped cluster ID, up to 75 ASCII letters, digits, hyphens, or underscores (default C)",
    ),
    (
        "PULSE_CLUSTERS_SESSION_RETENTION_PASSES",
        "passes a departed wallet's last published assignment is retained so a new session can name it as displaced; 0 disables the annotation (default 300)",
    ),
    (
        "PULSE_NATS_URL",
        "broker URL for the cluster feed and the statistics stream, which carries the native members even with clustering off; blank or unset leaves the tracker in stats-only mode, deriving clusters and reporting metrics while publishing nothing (default unset)",
    ),
    (
        "NATS_URL",
        "fallback broker URL, read only when PULSE_NATS_URL is blank or unset (default unset)",
    ),
    (
        "PULSE_NATS_SERVER_NAME",
        "name this server announces on the engine.discovery heartbeat, and the connection name the broker shows on /connz (default pulse)",
    ),
    (
        "COMMIT_HASH",
        "commit of the deployed build, announced on the engine.discovery heartbeat so consumers can tell two deployments of one version apart (default unknown)",
    ),
    (
        "PULSE_NATS_DISCOVERY_INTERVAL_MS",
        "milliseconds between engine.discovery heartbeats (default 10000)",
    ),
    (
        "PULSE_NATS_CHANNEL_CAPACITY",
        "distinct peers that may hold an undelivered assignment at once; past it the longest-admitted is evicted and counted on pulse_nats_dropped_total (default 1024)",
    ),
    (
        "PULSE_REPLAY_STATE_PATH",
        "standalone durable consumed-handshake journal, created with its directory on first start; startup fails closed if it cannot be opened or parsed; excludes PULSE_REPLAY_STATE_DIR (default data/pulse-replay.tsv)",
    ),
    (
        "PULSE_REPLAY_STATE_DIR",
        "absolute path of the retained replay-state directory, which holds the journal (journal.tsv) and its lock and compaction siblings; replaces PULSE_REPLAY_STATE_PATH, which must then be unset; the directory and a journal with its floor record must already exist, otherwise startup fails and nothing is admitted (default unset)",
    ),
    (
        "PULSE_REPLAY_STATE_INITIALIZE",
        "true creates a missing journal in PULSE_REPLAY_STATE_DIR with a floor two freshness windows past the wall clock, refusing every handshake until the clock passes it; an existing journal is opened unchanged; only with the previous writer stopped; set it for one start only (default false)",
    ),
    (
        "PULSE_REPLAY_ENTRIES_PER_SOURCE",
        "consumed-handshake entries one source may hold while they are fresh, where a source is an IPv4 address, an IPv6 /64 and, separately, an IPv6 /48, so every subscriber of an IPv6 provider that shares one /48 shares one quota, as clients behind one IPv4 NAT address do; raise it before binding IPv6 for such networks; a handshake over it is refused with the pre-auth IP limit code; PULSE_IP_LIMITER_WHITELIST sources are exempt; 0 means unlimited (default 256)",
    ),
    (
        "PULSE_REPLAY_ENTRIES_WHITELISTED",
        "consumed-handshake entries all PULSE_IP_LIMITER_WHITELIST sources may hold together while they are fresh, in one shared bucket in place of PULSE_REPLAY_ENTRIES_PER_SOURCE; a handshake over it is refused with the pre-auth budget code and may be retried once older entries leave the freshness window; the default is about half the table; 0 means unlimited (default 4096)",
    ),
    (
        "PULSE_REPLAY_ENTRIES_PER_WALLET",
        "consumed-handshake entries one wallet may hold while they are fresh, including handshakes signed ahead of the server clock; a client signs one per connection attempt, so the default sits above the reconnect cadence of one client; defense in depth beside the per-source and whitelisted quotas, which bound the table; a handshake over it is refused with the pre-auth budget code and may be retried once older entries leave the freshness window; applies to every source; 0 means unlimited (default 32)",
    ),
    (
        "ARCHIPELAGO_CONTROL_V4_AUDIENCE",
        "shared audience for configured legacy ownership and its NATS control-position bridge; must match PULSE_V4_AUDIENCE when both are set (default unset)",
    ),
    (
        "PULSE_V4_AUDIENCE",
        "compatibility audience input for the internal control-position bridge; does not enable public V4 authentication (default unset)",
    ),
    (
        "NODE_POSTURE",
        "island or journey holds PULSE_ROOM_AUTHORITY_URL, PULSE_NATS_URL and NATS_URL to loopback, \
         .localhost and .invalid names and PUBLIC_URL's host (default unset: no check)",
    ),
    (
        "PUBLIC_URL",
        "this node's own address, the one outside host island and journey let those URLs name (default unset)",
    ),
    ("RUST_LOG", "tracing filter (default catalyst=info)"),
];

/// The URLs `NODE_POSTURE` holds to loopback and this node's own host.
const POSTURE_CHECKED: [&str; 6] = [
    "PUBLIC_URL",
    "PULSE_ROOM_AUTHORITY_URL",
    "PULSE_BANS_URL",
    "PULSE_AVATAR_ADMISSION_URL",
    "PULSE_NATS_URL",
    "NATS_URL",
];

/// Under `NODE_POSTURE=island` or `journey` the room authority and the broker
/// are loopback or this node's own, as serve's own URLs are
/// (`catalyst_config::posture::check_values`).
fn refuse_outside_hosts(env: &catalyst_config::posture::Lookup) -> anyhow::Result<()> {
    let Some(posture) = catalyst_config::posture::from_env(env)? else {
        return Ok(());
    };
    catalyst_config::posture::check_values(
        posture,
        POSTURE_CHECKED
            .into_iter()
            .filter_map(|key| env(key).map(|value| (key, value))),
    )
}

/// Reject historical requests for an authentication mode this process cannot serve.
/// These values validate the shipped posture; they never configure server capabilities.
pub fn validate_auth_requests(
    legacy: Result<String, VarError>,
    v4: Result<String, VarError>,
) -> anyhow::Result<()> {
    if !parse_or(
        "PULSE_LEGACY_HANDSHAKE",
        env_value("PULSE_LEGACY_HANDSHAKE", legacy)?,
        true,
    )? {
        anyhow::bail!(
            "PULSE_LEGACY_HANDSHAKE=false is unsupported; Pulse supports only legacy public authentication"
        );
    }
    if parse_or(
        "PULSE_V4_ENABLED",
        env_value("PULSE_V4_ENABLED", v4)?,
        false,
    )? {
        anyhow::bail!(
            "PULSE_V4_ENABLED=true is unavailable; Pulse does not provide public authentication via V4"
        );
    }
    Ok(())
}

/// `catalyst pulse`: tracing, the Prometheus exporter, and the server assembled from the
/// environment; returns when the loop ends.
pub async fn run_from_env() -> anyhow::Result<()> {
    run_from_env_with_generation_until(None, std::future::pending()).await
}

pub async fn run_from_env_with_generation_until(
    generation: Option<Arc<dyn crate::interfaces::PulseGeneration>>,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    validate_auth_requests(
        std::env::var("PULSE_LEGACY_HANDSHAKE"),
        std::env::var("PULSE_V4_ENABLED"),
    )?;
    let options = StartupOptions::from_lookup(&|key| std::env::var(key))?;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(DEFAULT_LOG_FILTER));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
    refuse_outside_hosts(&|key| std::env::var(key).ok())?;

    let ban_poller = super::bans::BanPoller::from_lookup(&|key| std::env::var(key).ok())?;
    let metrics_bind = super::metrics::metrics_bind_from_env()?;
    crate::metrics::install_prometheus_exporter(metrics_bind)?;
    super::metrics::register_resync_seq_gap_series();
    super::metrics::nats_connected(false);
    tracing::info!(%metrics_bind, "pulse /metrics listening");
    let bind = std::env::var("PULSE_BIND")
        .unwrap_or_else(|_| DEFAULT_BIND.to_string())
        .parse()?;
    let wt = webtransport_config_from_env()?;
    let aoi = aoi_options_from_env()?;
    tracing::info!(
        tier0 = aoi.tier0_radius,
        tier1 = aoi.tier1_radius,
        max = aoi.max_radius,
        "player AoI radii"
    );
    let mut server = PulseServer::with_config(
        PEER_SLOT_CAPACITY,
        options.snapshot_history_capacity,
        &options.simulation_steps_ms,
        options.resync_with_delta,
    );
    if let Some(url) = env_value(
        "PULSE_AVATAR_ADMISSION_URL",
        std::env::var("PULSE_AVATAR_ADMISSION_URL"),
    )? {
        let token = std::env::var("COMMS_MODERATOR_TOKEN")
            .map_err(|_| anyhow::anyhow!("avatar admission requires COMMS_MODERATOR_TOKEN"))?;
        let genesis = env_value("REALM_NAME", std::env::var("REALM_NAME"))?;
        server = server.with_avatar_authority(Arc::new(super::server::HttpAvatarAuthority::new(
            &url, &token, genesis,
        )?));
    }
    server.max_admitted_connections = options.max_peers;
    let tick_ms = u64::from(server.simulation.base_tick_ms);
    server.ban_snapshots = Some(ban_poller.spawn());
    let replay_state = replay_state_from(
        env_value(
            "PULSE_REPLAY_STATE_PATH",
            std::env::var("PULSE_REPLAY_STATE_PATH"),
        )?,
        env_value(
            "PULSE_REPLAY_STATE_DIR",
            std::env::var("PULSE_REPLAY_STATE_DIR"),
        )?,
        env_value(
            "PULSE_REPLAY_STATE_INITIALIZE",
            std::env::var("PULSE_REPLAY_STATE_INITIALIZE"),
        )?,
    )?;
    server.replay_policy =
        open_replay_policy(&replay_state, chrono::Utc::now().timestamp_millis())?;
    server.replay_policy.set_max_entries_per_source(env_or(
        "PULSE_REPLAY_ENTRIES_PER_SOURCE",
        DEFAULT_REPLAY_ENTRIES_PER_SOURCE,
    )?);
    server.replay_policy.set_max_entries_per_wallet(env_or(
        "PULSE_REPLAY_ENTRIES_PER_WALLET",
        DEFAULT_REPLAY_ENTRIES_PER_WALLET,
    )?);
    server.replay_policy.set_max_entries_whitelisted(env_or(
        "PULSE_REPLAY_ENTRIES_WHITELISTED",
        DEFAULT_REPLAY_ENTRIES_WHITELISTED,
    )?);
    tracing::info!("durable Pulse handshake replay protection enabled");
    server.gameplay_limiter = GameplayRateLimiter::new(
        env_or("PULSE_INPUT_MAX_HZ", DEFAULT_INPUT_MAX_HZ)?,
        env_or("PULSE_INPUT_BURST", DEFAULT_INPUT_BURST)?,
        env_or("PULSE_DISCRETE_RATE_PER_SEC", DEFAULT_DISCRETE_RATE_PER_SEC)?,
        env_or("PULSE_DISCRETE_BURST", DEFAULT_DISCRETE_BURST)?,
    );
    server.aoi = SpatialAreaOfInterest::new(aoi);
    apply_scene_listener_env(&mut server, &|key| std::env::var(key).ok())?;
    let fallback = limiter_options_from_lookup(&|key| std::env::var(key).ok())?;
    server.apply_ip_limiter_options(fallback.clone());
    if let Some(url) = env_value("PULSE_FLAGS_URL", std::env::var("PULSE_FLAGS_URL"))? {
        let (initial, receiver) = super::flags::FlagsPoller::new(&url, fallback)?
            .start()
            .await;
        server.apply_ip_limiter_options(initial);
        server.flag_snapshots = Some(receiver);
    }
    let control_audience = control_audience_from(
        env_value(
            "ARCHIPELAGO_CONTROL_V4_AUDIENCE",
            std::env::var("ARCHIPELAGO_CONTROL_V4_AUDIENCE"),
        )?,
        env_value("PULSE_V4_AUDIENCE", std::env::var("PULSE_V4_AUDIENCE"))?,
    )?;
    if let Some(audience) = control_audience.as_deref() {
        anyhow::ensure!(
            generation
                .as_ref()
                .is_some_and(|authority| authority.binding().valid()
                    && authority.binding().audience == audience
                    && !authority.lost().is_cancelled()),
            "configured Pulse requires the root's current deployment generation"
        );
    }
    server.clusters =
        clusters_from_env_with_generation(control_audience.as_deref(), generation.clone())?;
    if let Some(clusters) = &server.clusters {
        clusters.bind_identity(&mut server.identity);
    }
    let cluster_publisher = server
        .clusters
        .as_ref()
        .map(|clusters| clusters.publisher());
    server.population = population_publisher(
        cluster_publisher.clone(),
        nats_url_from_env()?.is_some(),
        || population_feed_from_env_with_generation(generation.clone()),
    )?;
    let publisher = cluster_publisher.or_else(|| server.population.clone());
    let run = server.run_with_webtransport_until(bind, tick_ms, wt, shutdown);
    let result = if let Some(authority) = &generation {
        tokio::select! {
            biased;
            _ = authority.lost().cancelled() => Err(anyhow::anyhow!("Pulse deployment generation was revoked")),
            result = run => result,
        }
    } else {
        run.await
    };
    if let Some(authority) = &generation {
        authority.lost().cancel();
    }
    if let Some(publisher) = publisher {
        publisher.shutdown().await;
    }
    result
}

/// Where the consumed-handshake journal lives.
#[derive(Debug, PartialEq, Eq)]
enum ReplayState {
    /// `PULSE_REPLAY_STATE_PATH`, or its default: a file created with its directory on first start.
    Standalone(std::path::PathBuf),
    /// `PULSE_REPLAY_STATE_DIR`: an existing retained directory whose journal must already exist,
    /// unless `initialize` (`PULSE_REPLAY_STATE_INITIALIZE`) asks to create a missing one.
    Retained {
        dir: std::path::PathBuf,
        initialize: bool,
    },
}

/// Unset and blank mean unset. The two placements exclude each other, so an operator moving to
/// the retained directory cannot leave the journal silently on the old path, and initialization
/// applies to the retained directory only.
fn replay_state_from(
    path: Option<String>,
    dir: Option<String>,
    initialize: Option<String>,
) -> anyhow::Result<ReplayState> {
    let path = path.filter(|value| !value.trim().is_empty());
    let dir = dir.filter(|value| !value.trim().is_empty());
    let initialize = parse_bool("PULSE_REPLAY_STATE_INITIALIZE", initialize)?;
    match (path, dir) {
        (Some(_), Some(_)) => anyhow::bail!(
            "PULSE_REPLAY_STATE_PATH and PULSE_REPLAY_STATE_DIR are both set; set only one"
        ),
        (None, Some(dir)) => {
            let dir = std::path::PathBuf::from(dir);
            anyhow::ensure!(
                dir.is_absolute(),
                "PULSE_REPLAY_STATE_DIR `{}`: must be an absolute path",
                dir.display()
            );
            Ok(ReplayState::Retained { dir, initialize })
        }
        (path, None) => {
            anyhow::ensure!(
                !initialize,
                "PULSE_REPLAY_STATE_INITIALIZE applies only to PULSE_REPLAY_STATE_DIR"
            );
            Ok(ReplayState::Standalone(
                path.unwrap_or_else(|| DEFAULT_REPLAY_STATE_PATH.to_string())
                    .into(),
            ))
        }
    }
}

/// The durable replay policy over `state`; any failure, including unverified continuity of a
/// retained journal, refuses startup, so nothing is admitted.
fn open_replay_policy(state: &ReplayState, now_ms: i64) -> anyhow::Result<HandshakeReplayPolicy> {
    let capacity = ENET_CAPACITY + WT_CAPACITY;
    match state {
        ReplayState::Standalone(path) => {
            HandshakeReplayPolicy::durable(true, MAX_TIMESTAMP_SKEW_MS, capacity, path, now_ms)
                .map_err(|error| anyhow::anyhow!("cannot open the Pulse replay journal: {error}"))
        }
        ReplayState::Retained { dir, initialize } => HandshakeReplayPolicy::retained(
            true,
            MAX_TIMESTAMP_SKEW_MS,
            capacity,
            dir,
            *initialize,
            now_ms,
        )
        .map_err(|error| {
            anyhow::anyhow!(
                "cannot open the retained Pulse replay journal in `{}`: {error}; admission stays closed until the journal is restored or initialized",
                dir.display()
            )
        }),
    }
}

struct StartupOptions {
    max_peers: usize,
    snapshot_history_capacity: usize,
    simulation_steps_ms: [u32; 3],
    resync_with_delta: bool,
}

impl StartupOptions {
    fn from_lookup(lookup: &impl Fn(&str) -> Result<String, VarError>) -> anyhow::Result<Self> {
        let read = |key| env_value(key, lookup(key));
        let max_peers = parse_or(
            "PULSE_MAX_PEERS",
            read("PULSE_MAX_PEERS")?,
            DEFAULT_MAX_PEERS,
        )?;
        anyhow::ensure!(
            (1..=ENET_CAPACITY).contains(&max_peers),
            "PULSE_MAX_PEERS must be in 1..={ENET_CAPACITY}"
        );

        let history_key = "PULSE_SNAPSHOT_HISTORY_CAPACITY";
        let snapshot_history_capacity =
            parse_or(history_key, read(history_key)?, DEFAULT_RING_CAPACITY)?;
        anyhow::ensure!(
            (1..=MAX_SNAPSHOT_HISTORY_CAPACITY).contains(&snapshot_history_capacity),
            "{history_key} must be in 1..={MAX_SNAPSHOT_HISTORY_CAPACITY}"
        );

        let resync_key = "PULSE_RESYNC_WITH_DELTA";
        Ok(Self {
            max_peers,
            snapshot_history_capacity,
            simulation_steps_ms: simulation_steps_from(read("PULSE_SIMULATION_STEPS_MS")?)?,
            resync_with_delta: parse_bool(resync_key, read(resync_key)?)?,
        })
    }
}

fn simulation_steps_from(raw: Option<String>) -> anyhow::Result<[u32; 3]> {
    let Some(value) = raw
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(DEFAULT_SIMULATION_STEPS);
    };
    let parse_error = || {
        anyhow::anyhow!(
            "PULSE_SIMULATION_STEPS_MS: expected three positive, nondecreasing, comma-separated whole multiples of tier 0"
        )
    };
    let intervals = value
        .splitn(4, ',')
        .map(|part| part.trim().parse::<u32>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| parse_error())?;
    let [tier0, tier1, tier2] = intervals.as_slice() else {
        return Err(parse_error());
    };
    if *tier0 == 0
        || tier1 < tier0
        || tier2 < tier1
        || !tier1.is_multiple_of(*tier0)
        || !tier2.is_multiple_of(*tier0)
    {
        return Err(parse_error());
    }
    anyhow::ensure!(
        *tier0 <= MAX_SIMULATION_BASE_TICK_MS,
        "PULSE_SIMULATION_STEPS_MS: tier 0 must be at most {MAX_SIMULATION_BASE_TICK_MS} ms"
    );
    Ok([*tier0, *tier1, *tier2])
}

fn limiter_options_from_lookup(
    env: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<super::ip_limiter::IpLimiterOptions> {
    let cap = |key: &str, default: usize| -> anyhow::Result<usize> {
        let Some(raw) = env(key).filter(|raw| !raw.trim().is_empty()) else {
            return Ok(default);
        };
        raw.trim()
            .parse::<i32>()
            .ok()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| anyhow::anyhow!("{key} must be an integer from 0 to 2147483647"))
    };
    Ok(super::ip_limiter::IpLimiterOptions {
        enabled: parse_bool_or(
            "PULSE_IP_LIMITER_ENABLED",
            env("PULSE_IP_LIMITER_ENABLED"),
            false,
        )?,
        max_concurrency: cap("PULSE_IP_LIMITER_MAX_CONCURRENCY", 10)?,
        scene_listener_max_concurrency: cap("PULSE_IP_LIMITER_SCENE_LISTENER_MAX_CONCURRENCY", 2)?,
        whitelist: ip_whitelist_from(env("PULSE_IP_LIMITER_WHITELIST"))?,
    })
}

fn listener_wallets_from(
    env: &dyn Fn(&str) -> Option<String>,
    key: &str,
) -> anyhow::Result<std::collections::HashSet<String>> {
    let mut wallets = std::collections::HashSet::new();
    for wallet in env(key)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let address = crate::Address::parse(wallet)
            .map_err(|e| anyhow::anyhow!("{key} must list wallet addresses: {e}"))?;
        wallets.insert(address.as_str().to_owned());
    }
    Ok(wallets)
}

/// The scene-listener allow-list, exempt hosts and grant signers `run_from_env` gives the server.
pub(crate) fn apply_scene_listener_env(
    server: &mut PulseServer,
    env: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<()> {
    let hosts = listener_wallets_from(env, "AUTHORITATIVE_SERVER_ADDRESS")?;
    let mut listeners = listener_wallets_from(env, "PULSE_SCENE_LISTENER_WALLETS")?;
    listeners.extend(hosts.iter().cloned());
    if listeners.is_empty() {
        tracing::warn!(
            "PULSE_SCENE_LISTENER_WALLETS and AUTHORITATIVE_SERVER_ADDRESS are unset; scene listeners are refused"
        );
    }
    server.scene_listener_wallets = Some(listeners);
    // the host key also signs scene-listener grants
    server.scene_listener_grant_signers.clone_from(&hosts);
    server.authoritative_listener_wallets = hosts;
    Ok(())
}

fn ip_whitelist_from(raw: Option<String>) -> anyhow::Result<IpWhitelist> {
    IpWhitelist::parse(raw.as_deref().unwrap_or_default())
        .map_err(|e| anyhow::anyhow!("PULSE_IP_LIMITER_WHITELIST {e}"))
}

fn control_audience_from(
    shared: Option<String>,
    compatibility: Option<String>,
) -> anyhow::Result<Option<String>> {
    let normalize = |raw: Option<String>| -> anyhow::Result<Option<String>> {
        let value = raw.unwrap_or_default().trim().to_owned();
        if value.len() > 256 {
            anyhow::bail!("control position audience must be at most 256 bytes");
        }
        Ok((!value.is_empty()).then_some(value))
    };
    let shared = normalize(shared)?;
    let compatibility = normalize(compatibility)?;
    if matches!((&shared, &compatibility), (Some(a), Some(b)) if a != b) {
        anyhow::bail!("ARCHIPELAGO_CONTROL_V4_AUDIENCE and PULSE_V4_AUDIENCE must match");
    }
    Ok(shared.or(compatibility))
}

/// Player AoI radii from the environment, upstream's defaults where unset. A radius that fails to
/// parse or an ordering that empties a tier is a startup error, because the fallback would change
/// what every player sees, silently.
fn aoi_options_from_env() -> anyhow::Result<SpatialAreaOfInterestOptions> {
    let defaults = SpatialAreaOfInterestOptions::default();
    let options = SpatialAreaOfInterestOptions {
        tier0_radius: env_or("PULSE_AOI_TIER0_RADIUS", defaults.tier0_radius)?,
        tier1_radius: env_or("PULSE_AOI_TIER1_RADIUS", defaults.tier1_radius)?,
        max_radius: env_or("PULSE_AOI_MAX_RADIUS", defaults.max_radius)?,
    };
    options.validate()?;
    Ok(options)
}

/// Build the WebTransport config from the environment, or `None` when disabled. WebTransport is
/// off unless `PULSE_WT_ENABLED` is truthy; when on, it needs a certificate + key (inline PEM or
/// a file path) -- a browser cannot reach a raw ENet/UDP socket, so this is the browser front door.
fn webtransport_config_from_env() -> anyhow::Result<Option<WtConfig>> {
    if !env_bool("PULSE_WT_ENABLED")? {
        return Ok(None);
    }

    let bind_addr = std::env::var("PULSE_WT_BIND")
        .unwrap_or_else(|_| DEFAULT_WT_BIND.to_string())
        .parse()
        .map_err(|e| anyhow::anyhow!("PULSE_WT_BIND: {e}"))?;

    let cert_pem = read_pem("PULSE_WT_CERT_PEM", "PULSE_WT_CERT_PATH")?
        .ok_or_else(|| anyhow::anyhow!("PULSE_WT_ENABLED but no PULSE_WT_CERT_PEM/PATH set"))?;
    let key_pem = read_pem("PULSE_WT_KEY_PEM", "PULSE_WT_KEY_PATH")?
        .ok_or_else(|| anyhow::anyhow!("PULSE_WT_ENABLED but no PULSE_WT_KEY_PEM/PATH set"))?;

    Ok(Some(WtConfig {
        bind_addr,
        cert_pem,
        key_pem,
        slot_base: ENET_CAPACITY_U32,
        slot_capacity: WT_CAPACITY,
        max_datagram_bytes: env_or("PULSE_WT_MAX_DATAGRAM_BYTES", DEFAULT_MAX_DATAGRAM_BYTES)?,
        max_message_bytes: env_or("PULSE_WT_MAX_MESSAGE_BYTES", DEFAULT_MAX_MESSAGE_BYTES)?,
        service_timeout_ms: DEFAULT_SERVICE_TIMEOUT_MS,
        server_full_reason: DisconnectReason::ServerFull.code(),
    }))
}

fn cluster_id_prefix_from(raw: Result<String, VarError>) -> anyhow::Result<String> {
    const KEY: &str = "PULSE_CLUSTERS_ID_PREFIX";
    let prefix = parse_or(KEY, env_value(KEY, raw)?, DEFAULT_ID_PREFIX.to_string())?;
    // Reserve room for the longest cluster number the tracker can mint.
    let cluster = format_cluster_id(&prefix, uuid::Uuid::nil(), u64::MAX);
    let room = crate::rooms::island_room_name(&cluster);
    anyhow::ensure!(
        matches!(
            crate::rooms::room_scope(&room),
            Some(crate::rooms::RoomScope::Island(_))
        ),
        "{KEY} must be at most 75 bytes and contain only ASCII letters, digits, hyphens, or underscores"
    );
    Ok(prefix)
}

/// The cluster tracker, or `None` when clustering is off entirely -- which leaves every cluster
/// path out of the server loop rather than running a tracker that publishes nothing. Publishing
/// nothing is the separate, and far more common, stats-only mode: clustering on with no broker URL.
fn clusters_from_env_with_generation(
    control_audience: Option<&str>,
    generation: Option<Arc<dyn crate::interfaces::PulseGeneration>>,
) -> anyhow::Result<Option<ClusterTracker>> {
    if !env_bool_or("PULSE_CLUSTERS_ENABLED", DEFAULT_CLUSTERS_ENABLED)? {
        tracing::info!("peer clustering disabled");
        return Ok(None);
    }
    let pass_interval_ms = env_or("PULSE_CLUSTERS_PASS_INTERVAL_MS", DEFAULT_PASS_INTERVAL_MS)?;
    if pass_interval_ms == 0 {
        tracing::info!("peer clustering disabled: PULSE_CLUSTERS_PASS_INTERVAL_MS is not positive");
        return Ok(None);
    }
    let options = ClusterOptions {
        enabled: true,
        pass_interval_ms,
        dwell_passes: env_or("PULSE_CLUSTERS_DWELL_PASSES", DEFAULT_DWELL_PASSES)?,
        id_prefix: cluster_id_prefix_from(std::env::var("PULSE_CLUSTERS_ID_PREFIX"))?,
        session_retention_passes: env_or(
            "PULSE_CLUSTERS_SESSION_RETENTION_PASSES",
            DEFAULT_SESSION_RETENTION_PASSES,
        )?,
    };
    tracing::info!(
        pass_interval_ms = options.pass_interval_ms,
        dwell_passes = options.dwell_passes,
        id_prefix = %options.id_prefix,
        "peer clustering enabled"
    );
    Ok(Some(ClusterTracker::new(
        options,
        ENET_CAPACITY + WT_CAPACITY,
        cluster_feed_from_env_with_generation(control_audience, generation)?,
    )))
}

/// The deployed build's commit, which is what a discovery consumer tells deployments apart by.
/// Unset or blank advertises `unknown`, which is upstream's fallback -- the crate version is
/// deliberately not used, because every build of one version shares it.
fn commit_hash_from_env() -> String {
    match std::env::var("COMMIT_HASH") {
        Ok(hash) if !hash.trim().is_empty() => hash.trim().to_string(),
        _ => DEFAULT_COMMIT_HASH.to_string(),
    }
}

/// The broker URL, `PULSE_NATS_URL` first and the shared `NATS_URL` after it, so a host that
/// already exports one broker for its services needs no Pulse-specific copy of it.
fn nats_url_from_env() -> anyhow::Result<Option<String>> {
    for key in ["PULSE_NATS_URL", "NATS_URL"] {
        let value = env_value(key, std::env::var(key))?;
        match value.as_deref().map(str::trim) {
            Some(url) if !url.is_empty() => return Ok(Some(url.to_string())),
            _ => continue,
        }
    }
    Ok(None)
}

/// The feed options both Pulse feeds read from the environment: the cluster feed and the
/// statistics-only feed differ only in `statistics_only`.
fn nats_feed_options_from_env(
    url: String,
    statistics_only: bool,
) -> anyhow::Result<NatsFeedOptions> {
    Ok(NatsFeedOptions {
        url,
        server_name: env_or("PULSE_NATS_SERVER_NAME", DEFAULT_SERVER_NAME.to_string())?,
        commit_hash: commit_hash_from_env(),
        discovery_interval_ms: env_or(
            "PULSE_NATS_DISCOVERY_INTERVAL_MS",
            DEFAULT_DISCOVERY_INTERVAL_MS,
        )?,
        capacity: env_or("PULSE_NATS_CHANNEL_CAPACITY", DEFAULT_CHANNEL_CAPACITY)?,
        statistics_only,
    })
}

fn cluster_feed_from_env_with_generation(
    control_audience: Option<&str>,
    generation: Option<Arc<dyn crate::interfaces::PulseGeneration>>,
) -> anyhow::Result<Arc<dyn ClusterFeedPublisher>> {
    let Some(url) = nats_url_from_env()? else {
        tracing::info!("cluster feed in stats-only mode: no broker URL set");
        return Ok(Arc::new(NoopClusterFeedPublisher));
    };
    let options = nats_feed_options_from_env(url, false)?;
    if options.capacity == 0 {
        tracing::warn!(
            "PULSE_NATS_CHANNEL_CAPACITY is not positive: each assignment evicts the previous one, \
             so almost everything is lost -- watch pulse_nats_dropped_total"
        );
    }
    if options.discovery_interval_ms == 0 {
        tracing::warn!(
            "PULSE_NATS_DISCOVERY_INTERVAL_MS is not positive: assignments and topology still \
             publish, the service is not advertised on engine.discovery"
        );
    }
    tracing::info!(server_name = %options.server_name, "cluster feed publishing");
    let feed = NatsClusterFeed::spawn_with_generation(options, generation);
    if let Some(audience) = control_audience {
        feed.enable_control_positions(audience)
            .map_err(anyhow::Error::msg)?;
        tracing::info!(%audience, "control position clustering enabled");
    }
    Ok(Arc::new(feed))
}

/// Where the member pass publishes: the cluster feed when clustering runs, else a feed of its
/// own (`statistics_only`), and nothing without a broker.
fn population_publisher(
    clusters: Option<Arc<dyn ClusterFeedPublisher>>,
    broker_configured: bool,
    statistics_only: impl FnOnce() -> anyhow::Result<Option<Arc<dyn ClusterFeedPublisher>>>,
) -> anyhow::Result<Option<Arc<dyn ClusterFeedPublisher>>> {
    if !broker_configured {
        return Ok(None);
    }
    match clusters {
        Some(clusters) => Ok(Some(clusters)),
        None => statistics_only(),
    }
}

/// The feed of a Pulse with a broker but no clustering: the statistics stream and nothing else,
/// so clustering off silences no count. Assignments, lookups, topology and discovery stay what
/// they are with clustering off: not served.
fn population_feed_from_env_with_generation(
    generation: Option<Arc<dyn crate::interfaces::PulseGeneration>>,
) -> anyhow::Result<Option<Arc<dyn ClusterFeedPublisher>>> {
    let Some(url) = nats_url_from_env()? else {
        return Ok(None);
    };
    let options = nats_feed_options_from_env(url, true)?;
    tracing::info!(server_name = %options.server_name, "statistics stream publishing without clustering");
    Ok(Some(Arc::new(NatsClusterFeed::spawn_with_generation(
        options, generation,
    ))))
}

fn env_bool(key: &str) -> anyhow::Result<bool> {
    parse_bool(key, env_value(key, std::env::var(key))?)
}

fn env_bool_or(key: &str, default: bool) -> anyhow::Result<bool> {
    parse_bool_or(key, env_value(key, std::env::var(key))?, default)
}

/// Unset and blank mean off; the documented spellings match trimmed and case-insensitively;
/// anything else is a startup error, because reading a typo as "off" would close the browser
/// front door silently.
fn parse_bool(key: &str, raw: Option<String>) -> anyhow::Result<bool> {
    parse_bool_or(key, raw, false)
}

/// As `parse_bool`, for a setting whose unset state is on: unset and blank both take `default`,
/// which keeps a blanked-out env template reading as the shipped behaviour rather than silently
/// turning a feature off.
fn parse_bool_or(key: &str, raw: Option<String>, default: bool) -> anyhow::Result<bool> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    let value = raw.trim().to_ascii_lowercase();
    if value.is_empty() {
        Ok(default)
    } else if BOOL_FALSE.contains(&value.as_str()) {
        Ok(false)
    } else if BOOL_TRUE.contains(&value.as_str()) {
        Ok(true)
    } else {
        anyhow::bail!(
            "{key} `{}`: expected one of {} or {}",
            raw.trim(),
            BOOL_TRUE.join("/"),
            BOOL_FALSE.join("/")
        )
    }
}

fn env_or<T>(key: &str, default: T) -> anyhow::Result<T>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    parse_or(key, env_value(key, std::env::var(key))?, default)
}

/// Unset is the default; a value that is not UTF-8 fails startup naming the key, because reading
/// it as unset would swap an operator's explicit setting for the default without a trace.
fn env_value(key: &str, raw: Result<String, VarError>) -> anyhow::Result<Option<String>> {
    match raw {
        Ok(value) => Ok(Some(value)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(value)) => {
            anyhow::bail!("{key} `{}`: not valid UTF-8", value.to_string_lossy())
        }
    }
}

/// Unset and blank both mean the default; anything else must parse.
fn parse_or<T>(key: &str, raw: Option<String>, default: T) -> anyhow::Result<T>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    match raw.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => value
            .parse()
            .map_err(|e| anyhow::anyhow!("{key} `{value}`: {e}")),
        _ => Ok(default),
    }
}

/// Read a PEM blob from an inline env var (takes precedence) or a file path.
fn read_pem(inline_key: &str, path_key: &str) -> anyhow::Result<Option<String>> {
    if let Ok(pem) = std::env::var(inline_key)
        && !pem.trim().is_empty()
    {
        return Ok(Some(pem));
    }
    if let Ok(path) = std::env::var(path_key)
        && !path.trim().is_empty()
    {
        return Ok(Some(
            std::fs::read_to_string(&path)
                .map_err(|e| anyhow::anyhow!("reading {path_key}={path}: {e}"))?,
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_member_pass_publishes_whenever_a_broker_is_configured_with_or_without_clustering() {
        use crate::pulse::cluster::feed::RecordingClusterFeed;
        let own: Arc<dyn ClusterFeedPublisher> = Arc::new(RecordingClusterFeed::default());
        let clustering: Arc<dyn ClusterFeedPublisher> = Arc::new(RecordingClusterFeed::default());
        // Clustering off, broker set: a feed of its own, built only now.
        let chosen = population_publisher(None, true, || Ok(Some(own.clone())))
            .unwrap()
            .expect("clustering off still publishes the members");
        assert!(Arc::ptr_eq(&chosen, &own));
        // Clustering on, broker set: the cluster feed carries them, and no second feed is built.
        let chosen = population_publisher(Some(clustering.clone()), true, || {
            panic!("a second feed would open a second connection")
        })
        .unwrap()
        .unwrap();
        assert!(Arc::ptr_eq(&chosen, &clustering));
        // No broker: no member pass, whatever clustering does.
        for clusters in [None, Some(clustering.clone())] {
            assert!(
                population_publisher(clusters, false, || panic!("no broker, no feed"))
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            population_publisher(None, true, || Ok(None))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn cluster_id_prefix_keeps_worst_case_island_rooms_valid() {
        for raw in [Err(VarError::NotPresent), Ok(" \t ".to_string())] {
            assert_eq!(cluster_id_prefix_from(raw).unwrap(), DEFAULT_ID_PREFIX);
        }

        let longest = format!("{}0_-", "a".repeat(72));
        assert_eq!(
            cluster_id_prefix_from(Ok(longest.clone())).unwrap(),
            longest
        );

        for invalid in ["a".repeat(76), "a.b".into(), "a b".into(), "é".into()] {
            let error = cluster_id_prefix_from(Ok(invalid)).unwrap_err().to_string();
            assert!(error.starts_with("PULSE_CLUSTERS_ID_PREFIX"), "{error}");
        }
    }

    fn auth_raw(raw: Option<&str>) -> Result<String, VarError> {
        raw.map(str::to_owned).ok_or(VarError::NotPresent)
    }

    #[test]
    fn obsolete_auth_settings_accept_only_the_shipped_posture() {
        for legacy in [None, Some(""), Some(" \t "), Some("true"), Some(" true ")] {
            for v4 in [None, Some(""), Some(" \t "), Some("false"), Some(" false ")] {
                validate_auth_requests(auth_raw(legacy), auth_raw(v4)).unwrap();
            }
        }
        for (legacy, v4, key) in [
            (Some("false"), Some("false"), "PULSE_LEGACY_HANDSHAKE"),
            (Some("true"), Some("true"), "PULSE_V4_ENABLED"),
            (Some("false"), Some("true"), "PULSE_LEGACY_HANDSHAKE"),
            (Some(" false "), None, "PULSE_LEGACY_HANDSHAKE"),
            (None, Some(" true "), "PULSE_V4_ENABLED"),
        ] {
            let error = validate_auth_requests(auth_raw(legacy), auth_raw(v4))
                .unwrap_err()
                .to_string();
            assert!(error.starts_with(key), "{error}");
            assert!(error.contains("public authentication"), "{error}");
        }
    }

    #[test]
    fn obsolete_auth_settings_reuse_strict_typed_boolean_errors() {
        for key in ["PULSE_LEGACY_HANDSHAKE", "PULSE_V4_ENABLED"] {
            for bad in [
                "TRUE",
                "FALSE",
                "True",
                "False",
                "1",
                "0",
                "yes",
                "no",
                "on",
                "off",
                "maybe",
                "true false",
            ] {
                let value = format!(" {bad} ");
                let (legacy, v4) = if key == "PULSE_LEGACY_HANDSHAKE" {
                    (auth_raw(Some(&value)), auth_raw(None))
                } else {
                    (auth_raw(None), auth_raw(Some(&value)))
                };
                let error = validate_auth_requests(legacy, v4).unwrap_err().to_string();
                let expected = parse_or(key, Some(value), false).unwrap_err().to_string();
                assert_eq!(error, expected, "{key}={bad}");
                assert!(error.starts_with(&format!("{key} `{bad}`")), "{error}");
            }
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn obsolete_auth_settings_reject_non_unicode_without_treating_it_as_unset() {
        #[cfg(unix)]
        let raw = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(vec![0xff])
        };
        #[cfg(windows)]
        let raw = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800])
        };
        for key in ["PULSE_LEGACY_HANDSHAKE", "PULSE_V4_ENABLED"] {
            let invalid = Err(VarError::NotUnicode(raw.clone()));
            let (legacy, v4) = if key == "PULSE_LEGACY_HANDSHAKE" {
                (invalid, auth_raw(None))
            } else {
                (auth_raw(None), invalid)
            };
            let error = validate_auth_requests(legacy, v4).unwrap_err().to_string();
            assert!(error.starts_with(key), "{error}");
            assert!(error.ends_with("not valid UTF-8"), "{error}");
        }
    }

    #[test]
    fn obsolete_auth_sentinels_are_documented_as_validation_not_switches() {
        for (key, allowed, rejected) in [
            ("PULSE_LEGACY_HANDSHAKE", "true", "false"),
            ("PULSE_V4_ENABLED", "false", "true"),
        ] {
            let doc = doc_for(key);
            for text in [
                "validation only",
                "strict lowercase true/false",
                "absent or blank",
                &format!("accepts {allowed}"),
                &format!("rejects {rejected}"),
            ] {
                assert!(doc.contains(text), "{key}: missing {text:?}: {doc}");
            }
        }
    }

    #[test]
    fn obsolete_auth_requests_fail_before_startup_side_effects() {
        const TEST: &str =
            "pulse::env::tests::obsolete_auth_requests_fail_before_startup_side_effects";
        const CHILD: &str = "CATALYST_TEST_PULSE_AUTH_STARTUP_ERROR";
        if let Ok(expected) = std::env::var(CHILD) {
            // Isolate configuration from the existing Windows debug startup-stack limit.
            // No production stack/resource setting changes are made by this fixture.
            let error = std::thread::Builder::new()
                .stack_size(16 * 1024 * 1024)
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap()
                        .block_on(run_from_env())
                        .unwrap_err()
                        .to_string()
                })
                .unwrap()
                .join()
                .unwrap();
            assert!(
                error.starts_with(&expected),
                "expected {expected:?}, got {error:?}"
            );
            return;
        }
        let run =
            |legacy: Option<&std::ffi::OsStr>, v4: Option<&std::ffi::OsStr>, expected: &str| {
                let mut command = std::process::Command::new(std::env::current_exe().unwrap());
                command
                    .env_clear()
                    .args(["--exact", TEST, "--nocapture"])
                    .env(CHILD, expected)
                    .env("PULSE_BIND", "invalid native bind")
                    .env("PULSE_METRICS_BIND", "invalid metrics bind")
                    .env("PULSE_FLAGS_URL", "invalid remote URL")
                    .env("PULSE_WT_ENABLED", "true")
                    .env("PULSE_WT_CERT_PATH", "missing-test-certificate")
                    .env("PULSE_REPLAY_STATE_PATH", "must-not-create-replay-journal")
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped());
                if let Some(raw) = legacy {
                    command.env("PULSE_LEGACY_HANDSHAKE", raw);
                }
                if let Some(raw) = v4 {
                    command.env("PULSE_V4_ENABLED", raw);
                }
                let mut child = command.spawn().unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while child.try_wait().unwrap().is_none() {
                    if std::time::Instant::now() >= deadline {
                        child.kill().unwrap();
                        child.wait().unwrap();
                        panic!("Pulse auth startup child exceeded 10s: {legacy:?}/{v4:?}");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let output = child.wait_with_output().unwrap();
                assert!(
                    output.status.success(),
                    "{legacy:?}/{v4:?}: {}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            };
        let next = "COMMS_MODERATOR_TOKEN is required for Pulse bans";
        for (legacy, v4, expected) in [
            (None, None, next),
            (Some("true"), Some("false"), next),
            (Some("  "), Some("\t"), next),
            (Some(" true "), Some(" false "), next),
            (
                Some("false"),
                None,
                "PULSE_LEGACY_HANDSHAKE=false is unsupported",
            ),
            (None, Some("true"), "PULSE_V4_ENABLED=true is unavailable"),
            (Some("TRUE"), None, "PULSE_LEGACY_HANDSHAKE `TRUE`"),
            (None, Some("1"), "PULSE_V4_ENABLED `1`"),
        ] {
            run(
                legacy.map(std::ffi::OsStr::new),
                v4.map(std::ffi::OsStr::new),
                expected,
            );
        }
        #[cfg(any(unix, windows))]
        {
            #[cfg(unix)]
            let raw = {
                use std::os::unix::ffi::OsStringExt;
                std::ffi::OsString::from_vec(vec![0xff])
            };
            #[cfg(windows)]
            let raw = {
                use std::os::windows::ffi::OsStringExt;
                std::ffi::OsString::from_wide(&[0xd800])
            };
            run(Some(&raw), None, "PULSE_LEGACY_HANDSHAKE `");
            run(None, Some(&raw), "PULSE_V4_ENABLED `");
        }
    }

    #[test]
    fn control_position_audience_is_independent_of_public_auth_and_conflicts_fail_closed() {
        assert_eq!(control_audience_from(None, None).unwrap(), None);
        assert_eq!(
            control_audience_from(Some("  ".into()), None).unwrap(),
            None
        );
        for (shared, compatibility) in [
            (Some("realm".into()), None),
            (None, Some("realm".into())),
            (Some(" realm ".into()), Some("realm".into())),
        ] {
            assert_eq!(
                control_audience_from(shared, compatibility)
                    .unwrap()
                    .as_deref(),
                Some("realm")
            );
        }
        assert!(control_audience_from(Some("one".into()), Some("two".into())).is_err());
        assert!(control_audience_from(Some("a".repeat(257)), None).is_err());
        assert!(control_audience_from(None, Some("a".repeat(257))).is_err());
    }
    use crate::pulse::hardening::{
        DEFAULT_SCENE_LISTENER_MAX_PARCELS, SCENE_LISTENER_REALM_BUDGET_COST,
    };
    use crate::pulse::interest::{
        AOI_MAX_RADIUS_CEILING, DEFAULT_AOI_MAX_RADIUS, DEFAULT_AOI_TIER0_RADIUS,
        DEFAULT_AOI_TIER1_RADIUS,
    };
    use crate::pulse::metrics::DEFAULT_METRICS_BIND;

    fn doc_for(key: &str) -> &'static str {
        ENV_DOCS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, doc)| *doc)
            .unwrap_or_else(|| panic!("{key} is read by this module but missing from ENV_DOCS"))
    }

    #[test]
    fn env_docs_defaults_track_the_constants() {
        let pinned = [
            ("PULSE_BIND", DEFAULT_BIND.to_string()),
            ("PULSE_METRICS_BIND", DEFAULT_METRICS_BIND.to_string()),
            ("PULSE_INPUT_MAX_HZ", DEFAULT_INPUT_MAX_HZ.to_string()),
            ("PULSE_INPUT_BURST", DEFAULT_INPUT_BURST.to_string()),
            (
                "PULSE_DISCRETE_RATE_PER_SEC",
                DEFAULT_DISCRETE_RATE_PER_SEC.to_string(),
            ),
            ("PULSE_DISCRETE_BURST", DEFAULT_DISCRETE_BURST.to_string()),
            (
                "PULSE_REPLAY_ENTRIES_PER_SOURCE",
                DEFAULT_REPLAY_ENTRIES_PER_SOURCE.to_string(),
            ),
            (
                "PULSE_REPLAY_ENTRIES_PER_WALLET",
                DEFAULT_REPLAY_ENTRIES_PER_WALLET.to_string(),
            ),
            (
                "PULSE_REPLAY_ENTRIES_WHITELISTED",
                DEFAULT_REPLAY_ENTRIES_WHITELISTED.to_string(),
            ),
            (
                "PULSE_SCENE_LISTENER_MAX_PARCELS",
                DEFAULT_SCENE_LISTENER_MAX_PARCELS.to_string(),
            ),
            (
                "PULSE_AOI_TIER0_RADIUS",
                DEFAULT_AOI_TIER0_RADIUS.to_string(),
            ),
            (
                "PULSE_AOI_TIER1_RADIUS",
                DEFAULT_AOI_TIER1_RADIUS.to_string(),
            ),
            ("PULSE_AOI_MAX_RADIUS", DEFAULT_AOI_MAX_RADIUS.to_string()),
            ("PULSE_MAX_PEERS", DEFAULT_MAX_PEERS.to_string()),
            (
                "PULSE_SIMULATION_STEPS_MS",
                DEFAULT_SIMULATION_STEPS
                    .map(|value| value.to_string())
                    .join(","),
            ),
            (
                "PULSE_SNAPSHOT_HISTORY_CAPACITY",
                DEFAULT_RING_CAPACITY.to_string(),
            ),
            ("PULSE_RESYNC_WITH_DELTA", false.to_string()),
            ("PULSE_WT_BIND", DEFAULT_WT_BIND.to_string()),
            (
                "PULSE_CLUSTERS_ENABLED",
                DEFAULT_CLUSTERS_ENABLED.to_string(),
            ),
            (
                "PULSE_CLUSTERS_PASS_INTERVAL_MS",
                DEFAULT_PASS_INTERVAL_MS.to_string(),
            ),
            (
                "PULSE_CLUSTERS_DWELL_PASSES",
                DEFAULT_DWELL_PASSES.to_string(),
            ),
            ("PULSE_CLUSTERS_ID_PREFIX", DEFAULT_ID_PREFIX.to_string()),
            (
                "PULSE_CLUSTERS_SESSION_RETENTION_PASSES",
                DEFAULT_SESSION_RETENTION_PASSES.to_string(),
            ),
            ("PULSE_NATS_URL", "unset".to_string()),
            ("NATS_URL", "unset".to_string()),
            (
                "PULSE_REPLAY_STATE_PATH",
                DEFAULT_REPLAY_STATE_PATH.to_string(),
            ),
            ("PULSE_REPLAY_STATE_DIR", "unset".to_string()),
            ("PULSE_REPLAY_STATE_INITIALIZE", false.to_string()),
            (
                "PULSE_WT_MAX_DATAGRAM_BYTES",
                DEFAULT_MAX_DATAGRAM_BYTES.to_string(),
            ),
            ("RUST_LOG", DEFAULT_LOG_FILTER.to_string()),
        ];
        for (key, default) in &pinned {
            let doc = doc_for(key);
            let suffix = format!("(default {default})");
            assert!(
                doc.ends_with(&suffix),
                "{key}: `{doc}` must end with `{suffix}`"
            );
        }
        assert!(
            doc_for("PULSE_WT_MAX_MESSAGE_BYTES")
                .ends_with(&format!("(default {DEFAULT_MAX_MESSAGE_BYTES})"))
        );
        for (key, default) in [
            ("COMMIT_HASH", DEFAULT_COMMIT_HASH.to_string()),
            ("PULSE_NATS_SERVER_NAME", DEFAULT_SERVER_NAME.to_string()),
            (
                "PULSE_NATS_DISCOVERY_INTERVAL_MS",
                DEFAULT_DISCOVERY_INTERVAL_MS.to_string(),
            ),
            (
                "PULSE_NATS_CHANNEL_CAPACITY",
                DEFAULT_CHANNEL_CAPACITY.to_string(),
            ),
        ] {
            let doc = doc_for(key);
            let suffix = format!("(default {default})");
            assert!(
                doc.ends_with(&suffix),
                "{key}: `{doc}` must end with `{suffix}`"
            );
        }
        assert!(
            doc_for("PULSE_SCENE_LISTENER_MAX_PARCELS").contains(&format!(
                "plus {SCENE_LISTENER_REALM_BUDGET_COST} per realm"
            )),
            "the per-realm budget cost is documented next to the parcel budget"
        );
        assert!(
            doc_for("PULSE_AOI_MAX_RADIUS").contains(&format!("at most {AOI_MAX_RADIUS_CEILING}")),
            "the radius ceiling is documented next to the default"
        );
        let wt = doc_for("PULSE_WT_ENABLED");
        assert!(
            wt.contains(&BOOL_TRUE.join("/")) && wt.contains(&BOOL_FALSE.join("/")),
            "the accepted boolean spellings are documented: `{wt}`"
        );
    }

    #[test]
    fn scene_listener_wallets_join_the_authoritative_server_and_fail_closed() {
        let host = "0xAbCdEf0123456789abcdef0123456789ABCDEF01";
        let extra = "0x1111111111111111111111111111111111111111";
        let lookup = |pairs: Vec<(&'static str, &'static str)>| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string())
            }
        };
        let allowed = |pairs| -> anyhow::Result<_> {
            let mut srv = PulseServer::new();
            apply_scene_listener_env(&mut srv, &lookup(pairs))?;
            Ok(srv.scene_listener_wallets.unwrap())
        };
        let none = allowed(vec![]).unwrap();
        assert!(
            none.is_empty(),
            "no configured wallet refuses every listener"
        );
        let host_only = allowed(vec![("AUTHORITATIVE_SERVER_ADDRESS", host)]).unwrap();
        assert_eq!(host_only.len(), 1);
        assert!(host_only.contains(&host.to_ascii_lowercase()));
        let both = allowed(vec![
            ("PULSE_SCENE_LISTENER_WALLETS", extra),
            ("AUTHORITATIVE_SERVER_ADDRESS", host),
        ])
        .unwrap();
        assert_eq!(both.len(), 2, "an extra listener never drops the host");
        assert!(both.contains(extra) && both.contains(&host.to_ascii_lowercase()));
        for bad in ["nope", "0x123"] {
            assert!(
                allowed(vec![("PULSE_SCENE_LISTENER_WALLETS", bad)]).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn only_the_authoritative_server_signs_listener_grants() {
        let host = "0xAbCdEf0123456789abcdef0123456789ABCDEF01";
        let extra = "0x1111111111111111111111111111111111111111";
        let signers = |pairs: Vec<(&'static str, &'static str)>| {
            let mut srv = PulseServer::new();
            apply_scene_listener_env(&mut srv, &|key| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string())
            })
            .unwrap();
            srv.scene_listener_grant_signers
        };
        assert!(signers(vec![]).is_empty(), "no host, no grant");
        assert_eq!(
            signers(vec![
                ("PULSE_SCENE_LISTENER_WALLETS", extra),
                ("AUTHORITATIVE_SERVER_ADDRESS", host),
            ]),
            std::collections::HashSet::from([host.to_ascii_lowercase()])
        );
    }

    #[test]
    fn ip_whitelist_is_unset_by_default_and_a_typo_fails_startup() {
        assert!(ip_whitelist_from(None).unwrap().is_empty());
        assert!(ip_whitelist_from(Some("  ".into())).unwrap().is_empty());
        let list = ip_whitelist_from(Some("10.0.0.7, ::1".into())).unwrap();
        assert!(list.contains("::ffff:10.0.0.7") && list.contains("::1"));
        let err = ip_whitelist_from(Some("10.0.0.7,10.0.0.0/8".into())).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("PULSE_IP_LIMITER_WHITELIST `10.0.0.0/8`: "),
            "{err}"
        );
        let doc = doc_for("PULSE_IP_LIMITER_WHITELIST");
        assert!(doc.ends_with("(default unset)"), "{doc}");
        assert!(doc.contains("PULSE_SCENE_LISTENER_MAX_PARCELS"), "{doc}");
    }

    #[test]
    fn local_limiter_settings_keep_baseline_defaults_and_validate_caps() {
        let defaults = limiter_options_from_lookup(&|_| None).unwrap();
        assert!(!defaults.enabled);
        assert_eq!(defaults.max_concurrency, 10);
        assert_eq!(defaults.scene_listener_max_concurrency, 2);
        assert!(defaults.whitelist.is_empty());
        let configured = limiter_options_from_lookup(&|key| match key {
            "PULSE_IP_LIMITER_ENABLED" => Some("yes".into()),
            "PULSE_IP_LIMITER_MAX_CONCURRENCY" => Some("0".into()),
            "PULSE_IP_LIMITER_SCENE_LISTENER_MAX_CONCURRENCY" => Some("3".into()),
            "PULSE_IP_LIMITER_WHITELIST" => Some("::ffff:192.0.2.1".into()),
            _ => None,
        })
        .unwrap();
        assert!(configured.enabled);
        assert_eq!(configured.max_concurrency, 0);
        assert_eq!(configured.scene_listener_max_concurrency, 3);
        assert!(configured.whitelist.contains("192.0.2.1"));
        for bad in ["-1", "ten", "1.5", "2147483648"] {
            assert!(
                limiter_options_from_lookup(
                    &|key| (key == "PULSE_IP_LIMITER_MAX_CONCURRENCY").then(|| bad.into())
                )
                .is_err()
            );
        }
    }

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn island_and_journey_hold_the_room_authority_and_broker_to_loopback() {
        for posture in ["island", "journey"] {
            for (key, value) in [
                (
                    "PULSE_ROOM_AUTHORITY_URL",
                    "https://authority.example.org/internal/pulse/room-authority/v1",
                ),
                ("PULSE_NATS_URL", "nats://broker.example.org:4222"),
                ("NATS_URL", "broker.example.org:4222"),
            ] {
                let env = lookup(&[("NODE_POSTURE", posture), (key, value)]);
                let err = refuse_outside_hosts(&env).unwrap_err().to_string();
                assert!(err.contains(&format!("{key} names ")), "{err}");
            }
            let env = lookup(&[
                ("NODE_POSTURE", posture),
                ("PUBLIC_URL", "https://node.example.org"),
                (
                    "PULSE_ROOM_AUTHORITY_URL",
                    "https://node.example.org/internal/pulse/room-authority/v1",
                ),
                ("PULSE_NATS_URL", "nats://127.0.0.1:4222"),
            ]);
            refuse_outside_hosts(&env).unwrap();
        }
        let outside = ("PULSE_NATS_URL", "nats://broker.example.org:4222");
        refuse_outside_hosts(&lookup(&[("NODE_POSTURE", "mirror"), outside])).unwrap();
        refuse_outside_hosts(&lookup(&[outside])).unwrap();
    }

    #[test]
    fn env_docs_keys_are_unique() {
        let mut keys: Vec<&str> = ENV_DOCS.iter().map(|(k, _)| *k).collect();
        keys.sort_unstable();
        let before = keys.len();
        keys.dedup();
        assert_eq!(before, keys.len(), "duplicate ENV_DOCS key");
    }

    #[test]
    fn pulse_startup_options_use_documented_defaults_and_explicit_overrides() {
        let defaults = StartupOptions::from_lookup(&|_| Err(VarError::NotPresent)).unwrap();
        assert_eq!(defaults.max_peers, DEFAULT_MAX_PEERS);
        assert_eq!(defaults.snapshot_history_capacity, DEFAULT_RING_CAPACITY);
        assert_eq!(defaults.simulation_steps_ms, DEFAULT_SIMULATION_STEPS);
        assert!(!defaults.resync_with_delta);

        let settings = lookup(&[
            ("PULSE_MAX_PEERS", " 128 "),
            ("PULSE_SNAPSHOT_HISTORY_CAPACITY", "50"),
            ("PULSE_SIMULATION_STEPS_MS", " 25, 75, 150 "),
            ("PULSE_RESYNC_WITH_DELTA", "YeS"),
        ]);
        let overrides =
            StartupOptions::from_lookup(&|key| settings(key).ok_or(VarError::NotPresent)).unwrap();
        assert_eq!(overrides.max_peers, 128);
        assert_eq!(overrides.snapshot_history_capacity, 50);
        assert_eq!(overrides.simulation_steps_ms, [25, 75, 150]);
        assert!(overrides.resync_with_delta);
    }

    #[test]
    fn pulse_startup_options_reject_invalid_operator_settings() {
        for (key, value) in [
            ("PULSE_MAX_PEERS", "0"),
            ("PULSE_MAX_PEERS", "4096"),
            ("PULSE_SNAPSHOT_HISTORY_CAPACITY", "0"),
            ("PULSE_SNAPSHOT_HISTORY_CAPACITY", "257"),
            ("PULSE_SIMULATION_STEPS_MS", "0,100,200"),
            ("PULSE_SIMULATION_STEPS_MS", "1001,2002,4004"),
            ("PULSE_SIMULATION_STEPS_MS", "50,100"),
            ("PULSE_SIMULATION_STEPS_MS", "50,100,200,400"),
            ("PULSE_SIMULATION_STEPS_MS", "50,75,200"),
            ("PULSE_SIMULATION_STEPS_MS", "50,200,100"),
            ("PULSE_SIMULATION_STEPS_MS", "50,100,fast"),
            ("PULSE_RESYNC_WITH_DELTA", "sometimes"),
        ] {
            let options = StartupOptions::from_lookup(&|candidate| {
                (candidate == key)
                    .then(|| value.to_owned())
                    .ok_or(VarError::NotPresent)
            });
            let err = options.err().expect("invalid Pulse startup option");
            assert!(err.to_string().starts_with(key), "{err}");
        }
    }

    #[test]
    fn parse_bool_is_strict_case_insensitive_and_off_when_unset() {
        let key = "PULSE_WT_ENABLED";
        assert!(!parse_bool(key, None).unwrap());
        assert!(!parse_bool(key, Some("   ".into())).unwrap());
        for on in ["1", "true", "TRUE", " Yes ", "On", "yES"] {
            assert!(parse_bool(key, Some(on.into())).unwrap(), "{on:?}");
        }
        for off in ["0", "false", "FALSE", " No ", "Off", "fAlSe"] {
            assert!(!parse_bool(key, Some(off.into())).unwrap(), "{off:?}");
        }
        for bad in ["maybe", "2", "enabled", "t", "y", "-1", "true false"] {
            let err = parse_bool(key, Some(format!(" {bad} "))).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!(
                    "PULSE_WT_ENABLED `{bad}`: expected one of 1/true/yes/on or 0/false/no/off"
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn replay_state_keeps_the_standalone_path_and_binds_the_retained_directory_explicitly() {
        use crate::pulse::hardening::{RETAINED_INITIAL_FLOOR_WINDOWS, RETAINED_REPLAY_JOURNAL};

        let standalone = |path: &str| ReplayState::Standalone(path.into());
        assert_eq!(
            replay_state_from(None, None, None).unwrap(),
            standalone(DEFAULT_REPLAY_STATE_PATH)
        );
        assert_eq!(
            replay_state_from(Some(" ".into()), Some("".into()), Some("".into())).unwrap(),
            standalone(DEFAULT_REPLAY_STATE_PATH)
        );
        assert_eq!(
            replay_state_from(Some("/tmp/pulse-replay.tsv".into()), None, None).unwrap(),
            standalone("/tmp/pulse-replay.tsv")
        );
        assert_eq!(
            replay_state_from(None, Some("/local/state/pulse-replay".into()), None).unwrap(),
            ReplayState::Retained {
                dir: "/local/state/pulse-replay".into(),
                initialize: false,
            }
        );
        assert_eq!(
            replay_state_from(
                None,
                Some("/local/state/pulse-replay".into()),
                Some("true".into())
            )
            .unwrap(),
            ReplayState::Retained {
                dir: "/local/state/pulse-replay".into(),
                initialize: true,
            }
        );
        for (path, dir, initialize, expected) in [
            (
                Some("/tmp/pulse-replay.tsv"),
                Some("/local/state/pulse-replay"),
                None,
                "both set",
            ),
            (None, Some("local/state"), None, "must be an absolute path"),
            (
                None,
                None,
                Some("true"),
                "applies only to PULSE_REPLAY_STATE_DIR",
            ),
            (
                Some("/tmp/pulse-replay.tsv"),
                None,
                Some("true"),
                "applies only to PULSE_REPLAY_STATE_DIR",
            ),
            (
                None,
                Some("/local/state/pulse-replay"),
                Some("maybe"),
                "PULSE_REPLAY_STATE_INITIALIZE `maybe`",
            ),
        ] {
            let error = replay_state_from(
                path.map(String::from),
                dir.map(String::from),
                initialize.map(String::from),
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert_eq!(RETAINED_INITIAL_FLOOR_WINDOWS, 2);
        assert!(doc_for("PULSE_REPLAY_STATE_INITIALIZE").contains("two freshness windows"));
        assert!(doc_for("PULSE_REPLAY_STATE_DIR").contains(RETAINED_REPLAY_JOURNAL));
    }

    #[test]
    fn a_missing_retained_journal_refuses_startup() {
        let dir = std::env::temp_dir().join(format!(
            "catalyrst-pulse-env-retained-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let retained = ReplayState::Retained {
            dir: dir.clone(),
            initialize: false,
        };
        let error = open_replay_policy(&retained, 1_700_000_000_000)
            .err()
            .expect("a missing journal refuses startup")
            .to_string();
        assert!(error.contains("journal is missing"), "{error}");
        assert!(error.contains("admission stays closed"), "{error}");
        assert!(
            !dir.join(crate::pulse::hardening::RETAINED_REPLAY_JOURNAL)
                .exists(),
            "a refused start creates no journal"
        );
        let missing = ReplayState::Retained {
            dir: dir.join("not-mounted"),
            initialize: true,
        };
        let error = open_replay_policy(&missing, 1_700_000_000_000)
            .err()
            .expect("a missing directory refuses startup even when initializing")
            .to_string();
        assert!(error.contains("directory is missing"), "{error}");
        assert!(!dir.join("not-mounted").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_or_defaults_on_unset_or_blank_and_rejects_garbage() {
        assert_eq!(parse_or("K", None, 30.0f32).unwrap(), 30.0);
        assert_eq!(parse_or("K", Some("  ".into()), 30.0f32).unwrap(), 30.0);
        assert_eq!(parse_or("K", Some(" 75.5 ".into()), 30.0f32).unwrap(), 75.5);
        assert_eq!(parse_or("K", Some("7".into()), 1u32).unwrap(), 7);
        let err = parse_or("PULSE_AOI_MAX_RADIUS", Some("far".into()), 200.0f32).unwrap_err();
        assert!(
            err.to_string().starts_with("PULSE_AOI_MAX_RADIUS `far`"),
            "{err}"
        );
        for garbage in ["lots", "-1", "16.5", "0x10"] {
            let err = parse_or("PULSE_INPUT_BURST", Some(garbage.into()), 16u32).unwrap_err();
            assert!(
                err.to_string()
                    .starts_with(&format!("PULSE_INPUT_BURST `{garbage}`")),
                "{err}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn env_value_distinguishes_unset_from_not_unicode() {
        use std::os::unix::ffi::OsStringExt;
        assert_eq!(
            env_value("K", Ok("7".into())).unwrap(),
            Some("7".to_string())
        );
        assert_eq!(env_value("K", Err(VarError::NotPresent)).unwrap(), None);
        let raw = std::ffi::OsString::from_vec(vec![b'o', b'n', 0xff]);
        let err = env_value("PULSE_WT_ENABLED", Err(VarError::NotUnicode(raw))).unwrap_err();
        assert_eq!(
            err.to_string(),
            "PULSE_WT_ENABLED `on\u{fffd}`: not valid UTF-8"
        );
    }
}
