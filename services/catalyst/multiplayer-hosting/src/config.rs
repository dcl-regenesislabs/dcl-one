//! What `catalyst-multiplayer-hosting` reads from its environment, under the
//! `MULTIPLAYER_HOSTING_` prefix. The authoritative key (`AUTHORITATIVE_SERVER_PRIVATE_KEY`, or
//! `_FILE`) is read apart from the flags, never from the command line.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

#[derive(clap::Parser, Debug, Clone)]
#[command(
    name = "catalyst-multiplayer-hosting",
    about = "Starts one engine pod per authoritativeMultiplayer scene and mints its credentials"
)]
pub struct Cli {
    /// The broker `serve` publishes `comms.room_events.v1` on.
    #[arg(long, env = "MULTIPLAYER_HOSTING_NATS_URL", hide_env_values = true)]
    pub nats_url: String,

    /// The gatekeeper's base, e.g. `<serve>/comms-gatekeeper`: `POST /get-server-scene-adapter`
    /// and the signed `GET /v1/scene-rooms` routes are under it.
    #[arg(long, env = "MULTIPLAYER_HOSTING_GATEKEEPER_URL")]
    pub gatekeeper_url: String,

    /// The Genesis City content server, e.g. `<serve>/content`.
    #[arg(long, env = "MULTIPLAYER_HOSTING_CONTENT_URL")]
    pub content_url: String,

    /// The node's `/about`; unset: the content URL's node. Its `configurations.realmName`
    /// (the node's `REALM_NAME`) names Genesis City's rooms, `scene:<realmName>:<hash>`, and is
    /// what Genesis scene pods announce. Read at startup until it answers (5 min at most); a name
    /// no room can carry stops the controller. A changed `REALM_NAME` needs a restart.
    #[arg(long, env = "MULTIPLAYER_HOSTING_GENESIS_ABOUT_URL")]
    pub genesis_about_url: Option<String>,

    /// The worlds content server, e.g. `<serve>/worlds-content-server`.
    #[arg(long, env = "MULTIPLAYER_HOSTING_WORLDS_CONTENT_URL")]
    pub worlds_content_url: String,

    /// The namespace scene pods run in; the controller creates pods nowhere else.
    #[arg(long, env = "MULTIPLAYER_HOSTING_NAMESPACE", default_value = "scenes")]
    pub namespace: String,

    /// The service account scene pods run as; a mint token from any other is refused.
    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_SCENE_SERVICE_ACCOUNT",
        default_value = "scene-pod"
    )]
    pub scene_service_account: String,

    /// The headless engine image, pinned by digest (`…@sha256:<64 hex>`). New pods get the
    /// current pair; a running pod keeps the pair recorded on it until it stops, and keeps
    /// minting.
    #[arg(long, env = "MULTIPLAYER_HOSTING_ENGINE_IMAGE", value_parser = pinned_image)]
    pub engine_image: String,

    /// The supervisor image, pinned by digest.
    #[arg(long, env = "MULTIPLAYER_HOSTING_SUPERVISOR_IMAGE", value_parser = pinned_image)]
    pub supervisor_image: String,

    /// The engine's per-service overrides, `service=value` joined by commas; each becomes
    /// `--<service> <value>`. `base-domain=<domain>` composes every service not listed as
    /// `<sub>.<domain>`; `pulse-server` is `host[:port]`, `ethereum-rpc` and `social-rpc` are
    /// ws(s) URLs, the rest http(s) URLs. Without `base-domain`, a service not listed is a
    /// `decentraland.org` host, which the controller warns about at startup.
    #[arg(long, env = "MULTIPLAYER_HOSTING_ENGINE_SERVICE_URLS", default_value = "", value_parser = service_urls)]
    pub engine_service_urls: ServiceUrls,

    /// The engine's `--scene-threads`: one scene per pod needs few.
    #[arg(long, env = "MULTIPLAYER_HOSTING_SCENE_THREADS", default_value_t = 2, value_parser = clap::value_parser!(u16).range(1..=16))]
    pub scene_threads: u16,

    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_MEMORY_REQUEST", value_parser = quantity,
        default_value = "384Mi"
    )]
    pub memory_request: String,

    #[arg(long, env = "MULTIPLAYER_HOSTING_CPU_REQUEST", value_parser = quantity, default_value = "250m")]
    pub cpu_request: String,

    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_MEMORY_LIMIT", value_parser = quantity,
        default_value = "512Mi"
    )]
    pub memory_limit: String,

    /// The engine's writable `HOME` (an `emptyDir` at `/data`): its session log, scene locks and
    /// asset cache. Past it the kubelet evicts the pod, which is then replaced.
    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_ENGINE_HOME_SIZE", value_parser = quantity,
        default_value = "1Gi"
    )]
    pub engine_home_size: String,

    /// Unset: no CPU limit.
    #[arg(long, env = "MULTIPLAYER_HOSTING_CPU_LIMIT", value_parser = quantity)]
    pub cpu_limit: Option<String>,

    /// The scene node pool's labels, `key=value` joined by commas.
    #[arg(long, env = "MULTIPLAYER_HOSTING_NODE_SELECTOR", default_value = "", value_parser = pairs)]
    pub node_selector: Pairs,

    /// The scene node pool's taints to tolerate, `key=value:Effect` (or `key:Effect`) joined by
    /// commas.
    #[arg(long, env = "MULTIPLAYER_HOSTING_TOLERATIONS", default_value = "", value_parser = tolerations)]
    pub tolerations: Tolerations,

    /// The mint endpoint as scene pods reach it, handed to the supervisor.
    #[arg(long, env = "MULTIPLAYER_HOSTING_MINT_URL")]
    pub mint_url: String,

    /// The telemetry collector's OTLP endpoint, handed to the supervisor when set.
    #[arg(long, env = "MULTIPLAYER_HOSTING_TELEMETRY_URL")]
    pub telemetry_url: Option<String>,

    /// The deployment's `ENV`, handed to the supervisor when set.
    #[arg(long, env = "MULTIPLAYER_HOSTING_ENV")]
    pub env: Option<String>,

    /// The in-cluster mint listener.
    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_MINT_BIND",
        default_value = "0.0.0.0:5213"
    )]
    pub mint_bind: SocketAddr,

    /// Where `/metrics`, `/health/live` and `/health/ready` listen.
    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_METRICS_BIND",
        default_value = "127.0.0.1:5009"
    )]
    pub metrics_bind: SocketAddr,

    /// How long a room stays empty before its pod is stopped.
    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_EMPTY_GRACE_SECS",
        default_value_t = 60,
        value_parser = clap::value_parser!(u64).range(0..=DAY_SECS)
    )]
    pub empty_grace_secs: u64,

    /// How often occupancy, activity and pod health are reconciled.
    #[arg(long, env = "MULTIPLAYER_HOSTING_RECONCILE_INTERVAL_SECS", default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=3600))]
    pub reconcile_interval_secs: u64,

    /// Pod starts per window in this replica (the legacy 6 per 60 s). A scene whose pod failed
    /// since its room last emptied takes at most half the cap, and fresh starts leave it the
    /// last slot until one retry has started in the window, so neither starves the other.
    #[arg(long, env = "MULTIPLAYER_HOSTING_START_CAP", default_value_t = 6, value_parser = clap::value_parser!(u32).range(1..))]
    pub start_cap: u32,

    #[arg(long, env = "MULTIPLAYER_HOSTING_START_WINDOW_SECS", default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..=DAY_SECS))]
    pub start_window_secs: u64,

    /// Scene pods running at once, a cost guard (the legacy `MAX_CONCURRENT_SCENE_WORKERS`):
    /// counted from the last pass's pod list and this replica's starts since, so two replicas
    /// can overshoot it by a few starts.
    #[arg(long, env = "MULTIPLAYER_HOSTING_MAX_SCENE_PODS", default_value_t = 200, value_parser = clap::value_parser!(u32).range(1..))]
    pub max_scene_pods: u32,

    /// How long a failed pod (phase `Failed`, evicted, supervisor exit 78, or stuck) is kept,
    /// stamped `hosting.decentraland.org/failed-at` and refused minting, before it is deleted
    /// and its room started again if the roster reads players. Held in the cluster, so both
    /// replicas and a controller restart honour it. Container restarts never fail a pod: the
    /// kubelet backs them off, up to 5 minutes.
    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_FAILURE_COOLDOWN_SECS",
        default_value_t = 60,
        value_parser = clap::value_parser!(u64).range(0..=DAY_SECS)
    )]
    pub failure_cooldown_secs: u64,

    /// The realms hosted: world names, `main` for Genesis City, or `*` for every one. Empty
    /// hosts nothing.
    #[arg(long, env = "MULTIPLAYER_HOSTING_ALLOWED_REALMS", default_value = "")]
    pub allowed_realms: String,

    /// Worlds never started from room events (with or without `.dcl.eth`).
    #[arg(
        long,
        env = "MULTIPLAYER_HOSTING_DENIED_WORLD_NAMES",
        default_value = ""
    )]
    pub denied_world_names: String,

    /// Not revoked on a stop: the default leaves margin under the 60-minute ceiling.
    #[arg(long, env = "MULTIPLAYER_HOSTING_STORAGE_DELEGATION_TTL_MINUTES", default_value_t = 45, value_parser = clap::value_parser!(u64).range(10..=60))]
    pub storage_delegation_ttl_minutes: u64,

    /// credits-server refuses a claim expiring more than 16 minutes ahead.
    #[arg(long, env = "MULTIPLAYER_HOSTING_CREDITS_DELEGATION_TTL_MINUTES", default_value_t = 15, value_parser = clap::value_parser!(u64).range(6..=15))]
    pub credits_delegation_ttl_minutes: u64,

    /// Pulse's `PULSE_SCENE_LISTENER_MAX_PARCELS`. Pulse charges a listener's realm 4 parcels
    /// of it, so a scene of more than this minus 4 parcels gets no pod.
    #[arg(long, env = "MULTIPLAYER_HOSTING_MAX_SCENE_PARCELS", default_value_t = 4096, value_parser = clap::value_parser!(u32).range(1..))]
    pub max_scene_parcels: u32,

    /// Room events handled at once; past it a join is queued for the reconciliation pass's
    /// retry and a leave is dropped (the pass reads the roster).
    #[arg(long, env = "MULTIPLAYER_HOSTING_EVENT_CONCURRENCY", default_value_t = 16, value_parser = clap::value_parser!(u32).range(1..))]
    pub event_concurrency: u32,

    /// Pods reconciled at once in a pass.
    #[arg(long, env = "MULTIPLAYER_HOSTING_RECONCILE_CONCURRENCY", default_value_t = 8, value_parser = clap::value_parser!(u32).range(1..=64))]
    pub reconcile_concurrency: u32,

    /// How long a scene pod may stay `Pending` (unschedulable, or its supervisor never started)
    /// or wait on its image or container creation before it counts as failed and is replaced
    /// after the cooldown.
    #[arg(long, env = "MULTIPLAYER_HOSTING_STUCK_AFTER_SECS", default_value_t = 300, value_parser = clap::value_parser!(u64).range(30..=DAY_SECS))]
    pub stuck_after_secs: u64,

    /// The engine's `DCL_SCENE_LOG_MAX_LINES` (per scene, per tick); an invalid value is not set.
    #[arg(long, env = "MULTIPLAYER_HOSTING_ENGINE_LOG_MAX_LINES", default_value = crate::pods::DEFAULT_LOG_MAX_LINES)]
    pub engine_log_max_lines: String,

    /// The engine's `DCL_SCENE_LOG_MAX_LINE_BYTES`; an invalid value is not set.
    #[arg(long, env = "MULTIPLAYER_HOSTING_ENGINE_LOG_MAX_LINE_BYTES", default_value = crate::pods::DEFAULT_LOG_MAX_LINE_BYTES)]
    pub engine_log_max_line_bytes: String,
}

impl Cli {
    pub fn empty_grace(&self) -> Duration {
        Duration::from_secs(self.empty_grace_secs)
    }

    pub fn reconcile_interval(&self) -> Duration {
        Duration::from_secs(self.reconcile_interval_secs)
    }
}

/// `AUTHORITATIVE_SERVER_PRIVATE_KEY`, else `AUTHORITATIVE_SERVER_PRIVATE_KEY_FILE`'s contents.
pub fn key_from_env() -> anyhow::Result<dcl_auth::Wallet> {
    let raw = catalyst_config::config::Config::secret_from_env("AUTHORITATIVE_SERVER_PRIVATE_KEY")?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "AUTHORITATIVE_SERVER_PRIVATE_KEY (or AUTHORITATIVE_SERVER_PRIVATE_KEY_FILE) is required"
            )
        })?;
    crate::parse_authoritative_key(&raw)
}

/// The longest duration setting, in seconds: time arithmetic on it cannot overflow.
pub const DAY_SECS: u64 = 86_400;

/// A Kubernetes quantity (`512Mi`, `250m`, `1.5`, `1e3`), so a bad value fails at startup instead
/// of every pod create.
fn quantity(raw: &str) -> Result<String, String> {
    let (number, suffix) = raw
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '+'))
        .map_or((raw, ""), |i| raw.split_at(i));
    let digits = number.strip_prefix('+').unwrap_or(number);
    let number_ok = !digits.is_empty()
        && digits != "."
        && digits.matches('.').count() <= 1
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let suffix_ok = matches!(
        suffix,
        "" | "Ki"
            | "Mi"
            | "Gi"
            | "Ti"
            | "Pi"
            | "Ei"
            | "n"
            | "u"
            | "m"
            | "k"
            | "M"
            | "G"
            | "T"
            | "P"
            | "E"
    ) || suffix
        .strip_prefix(['e', 'E'])
        .map(|e| e.strip_prefix(['+', '-']).unwrap_or(e))
        .is_some_and(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit()));
    if number_ok && suffix_ok {
        Ok(raw.to_owned())
    } else {
        Err(format!("`{raw}` is not a Kubernetes quantity"))
    }
}

/// An image reference pinned by digest.
pub fn pinned_image(raw: &str) -> Result<String, String> {
    let digest = raw
        .rsplit_once("@sha256:")
        .map(|(_, d)| d)
        .ok_or_else(|| format!("`{raw}` is not pinned by digest (`@sha256:`)"))?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(format!("`{raw}` does not end in a sha256 digest"));
    }
    Ok(raw.to_owned())
}

/// The `sha256:<hex>` an image reference is pinned to.
pub fn image_digest(image: &str) -> Option<&str> {
    image.rsplit_once('@').map(|(_, d)| d)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceUrls(pub Vec<(String, String)>);

/// The engine's service override flags (`system_api_types::services`) and `base-domain`; an
/// unknown flag makes the engine exit 78 on every start, so it is refused here.
const ENGINE_SERVICES: &[&str] = &[
    "base-domain",
    "realm-provider",
    "catalyst",
    "worlds-server",
    "places",
    "comms-gatekeeper",
    "preview-gatekeeper",
    "auth-api",
    "auth-page",
    "abgen-cdn",
    "storage",
    "ethereum-rpc",
    "social-rpc",
    "social-api",
    "opensea",
    "reels",
    "map-api",
    "camera-reel",
    "events",
    "badges",
    "notifications",
    "assets-cdn",
    "marketplace-api",
    "autotranslate",
    "dcl-lists",
    "archipelago-stats",
    "builder-api",
    "feature-flags",
    "pulse-server",
];

/// The services a scene server reaches; without `base-domain`, one not overridden is a
/// `decentraland.org` host.
pub const SERVER_SERVICES: &[&str] = &[
    "realm-provider",
    "catalyst",
    "worlds-server",
    "places",
    "comms-gatekeeper",
    "abgen-cdn",
    "storage",
    "ethereum-rpc",
    "social-rpc",
    "social-api",
    "opensea",
    "feature-flags",
    "pulse-server",
];

impl ServiceUrls {
    /// The server services that fall back to `decentraland.org`: none once `base-domain` is set.
    pub fn production_fallbacks(&self) -> Vec<&'static str> {
        let set = |name: &str| self.0.iter().any(|(s, _)| s == name);
        if set("base-domain") {
            return Vec::new();
        }
        SERVER_SERVICES
            .iter()
            .copied()
            .filter(|s| !set(s))
            .collect()
    }
}

/// `host` or `host:port`: a DNS name or IPv4 address and an optional port, nothing else.
fn authority(raw: &str, port: bool) -> bool {
    let (host, rest) = match raw.rsplit_once(':') {
        Some((h, p)) if port => (h, Some(p)),
        _ => (raw, None),
    };
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    host_ok && rest.is_none_or(|p| p.parse::<u16>().is_ok_and(|p| p > 0))
}

fn service_urls(raw: &str) -> Result<ServiceUrls, String> {
    let mut out = Vec::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (service, value) = item
            .split_once('=')
            .ok_or_else(|| format!("`{item}` is not service=url"))?;
        if !ENGINE_SERVICES.contains(&service) {
            return Err(format!("`{service}` is not an engine service flag"));
        }
        match service {
            // An authority: the engine's transport supplies the port when there is none.
            "pulse-server" if !authority(value, true) => {
                return Err(format!("`{value}` is not host[:port]"));
            }
            "base-domain" if !authority(value, false) => {
                return Err(format!("`{value}` is not a domain"));
            }
            "pulse-server" | "base-domain" => {}
            _ => {
                let url = url::Url::parse(value).map_err(|e| format!("`{value}`: {e}"))?;
                let websocket = matches!(service, "ethereum-rpc" | "social-rpc");
                let schemes: &[&str] = if websocket {
                    &["ws", "wss"]
                } else {
                    &["http", "https"]
                };
                if !schemes.contains(&url.scheme()) {
                    return Err(format!("`{value}` is not a {} url", schemes.join(" or ")));
                }
            }
        }
        if out.iter().any(|(s, _)| s == service) {
            return Err(format!("`{service}` is given twice"));
        }
        out.push((service.to_owned(), value.to_owned()));
    }
    Ok(ServiceUrls(out))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pairs(pub BTreeMap<String, String>);

fn pairs(raw: &str) -> Result<Pairs, String> {
    let mut out = BTreeMap::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (k, v) = item
            .split_once('=')
            .ok_or_else(|| format!("`{item}` is not key=value"))?;
        if k.is_empty() {
            return Err(format!("`{item}` has no key"));
        }
        out.insert(k.to_owned(), v.to_owned());
    }
    Ok(Pairs(out))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toleration {
    pub key: String,
    pub value: Option<String>,
    pub effect: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tolerations(pub Vec<Toleration>);

fn tolerations(raw: &str) -> Result<Tolerations, String> {
    let mut out = Vec::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (taint, effect) = item
            .rsplit_once(':')
            .ok_or_else(|| format!("`{item}` is not key=value:Effect"))?;
        if !matches!(effect, "NoSchedule" | "PreferNoSchedule" | "NoExecute") {
            return Err(format!("`{effect}` is not a taint effect"));
        }
        let (key, value) = match taint.split_once('=') {
            Some((k, v)) => (k, Some(v.to_owned())),
            None => (taint, None),
        };
        if key.is_empty() {
            return Err(format!("`{item}` has no key"));
        }
        out.push(Toleration {
            key: key.to_owned(),
            value,
            effect: effect.to_owned(),
        });
    }
    Ok(Tolerations(out))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use clap::Parser;

    pub(crate) const ENGINE: &str = "registry.example.org/engine@sha256:1111111111111111111111111111111111111111111111111111111111111111";
    pub(crate) const SUPERVISOR: &str = "registry.example.org/supervisor@sha256:2222222222222222222222222222222222222222222222222222222222222222";

    pub(crate) fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        let mut argv = vec![
            "catalyst-multiplayer-hosting",
            "--nats-url",
            "nats://127.0.0.1:4222",
            "--gatekeeper-url",
            "http://127.0.0.1:5000/comms-gatekeeper",
            "--content-url",
            "http://127.0.0.1:5000/content",
            "--worlds-content-url",
            "http://127.0.0.1:5000/worlds-content-server",
            "--namespace",
            "scenes",
            "--engine-image",
            ENGINE,
            "--supervisor-image",
            SUPERVISOR,
            "--mint-url",
            "http://multiplayer-hosting.hosting:5213/internal/multiplayer-hosting/v1/credentials",
        ];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv)
    }

    #[test]
    fn defaults_are_the_adr_s() {
        let cli = parse(&[]).unwrap();
        assert_eq!(
            (cli.memory_request.as_str(), cli.cpu_request.as_str()),
            ("384Mi", "250m")
        );
        assert_eq!(cli.memory_limit, "512Mi");
        assert_eq!(cli.empty_grace(), Duration::from_secs(60));
        assert_eq!((cli.start_cap, cli.start_window_secs), (6, 60));
        assert_eq!(cli.max_scene_pods, 200);
        assert_eq!(cli.failure_cooldown_secs, 60);
        assert_eq!(cli.storage_delegation_ttl_minutes, 45);
        assert_eq!(cli.credits_delegation_ttl_minutes, 15);
        assert_eq!(cli.scene_service_account, "scene-pod");
        assert_eq!(cli.max_scene_parcels, 4096);
        assert_eq!(cli.stuck_after_secs, 300);
        assert_eq!(cli.reconcile_concurrency, 8);
        assert_eq!(
            (
                cli.engine_log_max_lines.as_str(),
                cli.engine_log_max_line_bytes.as_str()
            ),
            ("1000", "8192")
        );
    }

    #[test]
    fn pulse_takes_an_authority_and_the_base_domain_a_domain() {
        let ok = |v: &str| parse(&["--engine-service-urls", v]).is_ok();
        assert!(ok("pulse-server=pulse.example.org"));
        assert!(ok("pulse-server=10.0.0.7:7777"));
        assert!(ok("base-domain=example.org"));
        for bad in [
            "pulse-server=wss://pulse.example.org",
            "pulse-server=pulse.example.org/x",
            "pulse-server=pulse.example.org:0",
            "pulse-server=pulse.example.org:99999",
            "pulse-server=",
            "base-domain=https://example.org",
            "base-domain=example.org:443",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    #[test]
    fn services_left_on_production_hosts_are_named() {
        let urls = |v: &str| {
            parse(&["--engine-service-urls", v])
                .unwrap()
                .engine_service_urls
        };
        let some = urls("catalyst=https://node.example.org,pulse-server=pulse.example.org");
        let fallbacks = some.production_fallbacks();
        assert!(fallbacks.contains(&"comms-gatekeeper"));
        assert!(!fallbacks.contains(&"catalyst") && !fallbacks.contains(&"pulse-server"));
        assert!(
            urls("base-domain=example.org")
                .production_fallbacks()
                .is_empty()
        );
        assert_eq!(urls("").production_fallbacks().len(), SERVER_SERVICES.len());
    }

    #[test]
    fn images_must_be_pinned_by_digest() {
        assert!(parse(&["--engine-image", "registry.example.org/engine:latest"]).is_err());
        assert!(parse(&["--engine-image", "registry.example.org/engine@sha256:abc"]).is_err());
        assert_eq!(
            image_digest(ENGINE),
            Some("sha256:1111111111111111111111111111111111111111111111111111111111111111")
        );
    }

    #[test]
    fn lists_parse() {
        let cli = parse(&[
            "--engine-service-urls",
            "catalyst=https://node.example.org, pulse-server=pulse.example.org:7777",
            "--node-selector",
            "pool=scenes,arch=arm64",
            "--tolerations",
            "dedicated=scenes:NoSchedule,spot:NoExecute",
        ])
        .unwrap();
        assert_eq!(cli.engine_service_urls.0.len(), 2);
        assert_eq!(cli.node_selector.0["pool"], "scenes");
        assert_eq!(cli.tolerations.0[1].value, None);
        assert!(parse(&["--engine-service-urls", "Catalyst=https://x"]).is_err());
        assert!(parse(&["--engine-service-urls", "catalyst=file:///etc"]).is_err());
        assert!(parse(&["--engine-service-urls", "catalyts=https://x"]).is_err());
        assert!(parse(&["--engine-service-urls", "catalyst=wss://x"]).is_err());
        assert!(parse(&["--engine-service-urls", "social-rpc=https://x"]).is_err());
        assert!(
            parse(&[
                "--engine-service-urls",
                "catalyst=https://a,catalyst=https://b"
            ])
            .is_err()
        );
        assert!(parse(&["--tolerations", "a=b:Sometimes"]).is_err());
        assert!(parse(&["--credits-delegation-ttl-minutes", "16"]).is_err());
        assert!(parse(&["--empty-grace-secs", "86401"]).is_err());
        assert!(parse(&["--reconcile-interval-secs", "0"]).is_err());
        for good in ["512Mi", "250m", "1", "1.5", "1e3", "2Gi"] {
            assert!(parse(&["--memory-limit", good]).is_ok(), "{good}");
        }
        for bad in ["512MB", "lots", "", "1.2.3", "Mi", "1e"] {
            assert!(parse(&["--engine-home-size", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--cpu-limit", "two"]).is_err());
        assert!(parse(&["--max-scene-pods", "0"]).is_err());
    }
}
