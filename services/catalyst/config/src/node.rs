//! The process-level settings and the local-authority write switches.

use clap::Args;

use crate::storage::StorageConfig;

/// The process: its database pool, HTTP listener and public URLs, and which jobs it runs.
#[derive(Args, Clone, Debug)]
pub struct NodeConfig {
    /// mirror, island or journey: the defaults of every sync, mirror, index,
    /// upstream, cache and write variable this one name expands into before
    /// the arguments are parsed (`catalyst posture show <name>`; a variable
    /// set in the environment wins). Unset: every upstream and write is off.
    /// Read from the environment alone.
    #[arg(long, env = "NODE_POSTURE")]
    pub node_posture: Option<String>,

    /// Postgres DSN of the `catalyst` database, e.g.
    /// postgres:///catalyst?host=/run/postgresql&user=catalyst (peer auth: no
    /// password; one that carries one is still never printed by --help)
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    pub database_url: String,

    /// The ONE pool: the old content pool (20) plus the old sync pool (40)
    /// served the same database from one process, so 60 is their sum. Every
    /// `serve` and `index` process opens its own, so the server must admit
    /// their sum (`infra/containers/README.md`, "PostgreSQL connections").
    #[arg(long, env = "PG_POOL_SIZE", default_value_t = 60)]
    pub pg_pool_size: u32,

    /// The sync worker's own pool, apart from PG_POOL_SIZE so a bootstrap can never take the
    /// request handlers' connections. 0 derives a third of PG_POOL_SIZE (2..=16); any value is
    /// capped below PG_POOL_SIZE.
    #[arg(long, env = "SYNC_PG_POOL_SIZE", default_value_t = 0)]
    pub sync_pg_pool_size: u32,

    #[arg(long, env = "HTTP_SERVER_HOST", default_value = "127.0.0.1")]
    pub http_server_host: String,

    /// Registered in ports.toml as the catalyst-v2 dev HTTP port.
    #[arg(long, env = "HTTP_SERVER_PORT", default_value_t = 5210)]
    pub http_server_port: u16,

    /// Direct backend proxies allowed to supply a single, overwritten X-Real-IP
    /// for referral quotas, the `/contents` rate limit and the per-source budget
    /// of contract-wallet signature checks, and the `x-original-path` signed
    /// requests are verified against. Empty trusts only a loopback peer; behind
    /// an unlisted proxy, signed requests on paths it rewrote are refused. These
    /// are the backend proxy networks, not the proxy's own upstream CDN
    /// networks.
    #[arg(long, env = "HTTP_TRUSTED_PROXY_CIDRS", value_delimiter = ',')]
    pub http_trusted_proxy_cidrs: Vec<ipnet::IpNet>,

    /// Third-party hosts the scene proxy forwards to (`scene_proxy` in the root crate).
    #[arg(long, env = "SCENE_PROXY_HOSTS", value_delimiter = ',')]
    pub scene_proxy_hosts: Vec<String>,

    /// Operator-local Prometheus scrape listener, separate from the application API.
    #[arg(long, env = "SERVE_METRICS_BIND", default_value = "127.0.0.1:5006")]
    pub serve_metrics_bind: String,

    /// Operator-local scrape listener used by the standalone index process.
    #[arg(long, env = "INDEX_METRICS_BIND", default_value = "127.0.0.1:5008")]
    pub index_metrics_bind: String,

    /// The standalone profile-images process's listener: `/metrics` and its
    /// health check, `/health` (also `/health/live`, `/health/ready`). Loopback by
    /// default; it also accepts another address, for a cluster that probes or
    /// scrapes the worker from outside its pod and restricts access to it.
    #[arg(
        long,
        env = "PROFILE_IMAGES_METRICS_BIND",
        default_value = "127.0.0.1:5009"
    )]
    pub profile_images_metrics_bind: String,

    #[command(flatten)]
    pub storage: StorageConfig,

    /// Require Linux Landlock and separate block work volumes for enabled generators.
    #[arg(long, env = "GENERATOR_CONFINEMENT", default_value = "off", value_parser = ["off", "strict"])]
    pub generator_confinement: String,

    #[arg(long, env = "RUST_LOG", default_value = "info")]
    pub rust_log: String,

    /// Base URL clients reach this node at; content/lambdas URLs derive from
    /// it unless given. Defaults to http://<bind address>.
    #[arg(long, env = "PUBLIC_URL")]
    pub public_url: Option<String>,

    #[arg(long, env = "CONTENT_URL")]
    pub content_url: Option<String>,

    #[arg(long, env = "LAMBDAS_URL")]
    pub lambdas_url: Option<String>,

    #[arg(long, env = "REALM_NAME")]
    pub realm_name: Option<String>,

    #[arg(long, env = "ETH_NETWORK", default_value = "mainnet")]
    pub eth_network: String,

    #[arg(long, env = "ENTITIES_CACHE_CONTROL_MAX_AGE", default_value_t = 10)]
    pub entities_cache_control_max_age: u64,

    /// nginx `X-Accel-Redirect` prefix for GET /contents (production sets
    /// /__protected_storage); unset streams the blob from this process.
    #[arg(long, env = "STORAGE_X_ACCEL_BASE")]
    pub storage_x_accel_base: Option<String>,

    /// The satellite tiles /about advertises (`<base>/{z}/{x}/{y}.jpg`); empty
    /// is this node's own `<PUBLIC_URL>/satellite`.
    #[arg(long, env = "MAP_SATELLITE_BASE_URL", default_value = "")]
    pub map_satellite_base_url: String,

    /// Magic application audience for account deletion.
    #[arg(long, env = "MAGIC_CLIENT_ID")]
    pub magic_client_id: Option<String>,

    /// Magic admin credential for account deletion, or MAGIC_SECRET_KEY_FILE.
    #[arg(long, env = "MAGIC_SECRET_KEY", hide_env_values = true)]
    pub magic_secret_key: Option<String>,

    /// Exact browser origins authorized to request Magic account deletion. Empty refuses all origins.
    #[arg(long, env = "ACCOUNT_DELETION_ALLOWED_ORIGINS", value_delimiter = ';')]
    pub account_deletion_allowed_origins: Vec<String>,

    /// Hourly Magic deletion attempt limit (wallet).
    #[arg(long, env = "ACCOUNT_DELETION_WALLET_LIMIT", default_value_t = 3)]
    pub account_deletion_wallet_limit: u32,

    /// Hourly Magic deletion attempt limit (network).
    #[arg(long, env = "ACCOUNT_DELETION_NETWORK_LIMIT", default_value_t = 20)]
    pub account_deletion_network_limit: u32,

    /// Hourly Magic deletion attempt limit (global).
    #[arg(long, env = "ACCOUNT_DELETION_GLOBAL_LIMIT", default_value_t = 120)]
    pub account_deletion_global_limit: u32,

    /// The map service `/lambdas/users/{address}/lands` points its parcel and
    /// estate images at (`<base>/v1/parcels/{x}/{y}/map.png`); empty is this
    /// node's own `<PUBLIC_URL>/api`. `NODE_POSTURE=mirror` sets
    /// `https://api.decentraland.org`, the base of the subgraph's images.
    #[arg(long, env = "LAND_IMAGE_BASE_URL", default_value = "")]
    pub land_image_base_url: String,

    /// The minimap image /about advertises; empty is this node's own
    /// `<PUBLIC_URL>/api/v1/minimap.png`.
    #[arg(long, env = "MAP_PARCEL_VIEW_URL", default_value = "")]
    pub map_parcel_view_url: String,

    #[arg(long, env = "DEPLOYMENTS_QUERY_TIMEOUT_SECS", default_value_t = 10)]
    pub deployments_query_timeout_secs: u64,

    /// Whole-request timeout; 0 disables it.
    #[arg(long, env = "REQUEST_TIMEOUT_SECS", default_value_t = 60)]
    pub request_timeout_secs: u64,

    /// Overrides the build-time CATALYST_COMMIT_HASH in /about and /status.
    #[arg(long, env = "COMMIT_HASH")]
    pub commit_hash: Option<String>,

    /// lamb2's overload check: /about answers `acceptingUsers: false` while the
    /// host's one-minute load average per CPU or its used memory is above
    /// 90%. Off by default under every posture: the figures are host-wide,
    /// and a node shares its host with sync, Postgres and builds.
    #[arg(long, env = "ABOUT_RESOURCE_CHECK", default_value_t = false, action = clap::ArgAction::Set)]
    pub about_resource_check: bool,

    /// Development only. Report `Syncing` (healthy, accepting users) although no
    /// sync worker is attached, so the content read contracts can be replayed
    /// against whatever the database holds. Without it a node without a worker
    /// stays `Bootstrapping` and answers /about with 503. Deploys keep the
    /// bootstrapping 503 while SYNC_SOURCE names a peer; an empty SYNC_SOURCE
    /// (no sync at all) makes the node its own authority.
    #[arg(long, env = "SERVE_UNSYNCED", default_value_t = false)]
    pub serve_unsynced: bool,

    /// Development only, with SERVE_UNSYNCED while SYNC_SOURCE names a peer:
    /// the entity types (comma-separated, e.g. `profile`) this unsynced copy
    /// still takes signed deploys of. Each passes the full validation, and its
    /// timestamp is recent, so it supersedes the peer's older entity.
    #[arg(long, env = "SERVE_UNSYNCED_DEPLOY_TYPES", default_value = "")]
    pub serve_unsynced_deploy_types: String,

    /// Attach the peer sync worker: bootstrap from `SYNC_SOURCE`'s snapshots
    /// and pointer changes, then follow it. The worker owns the
    /// Bootstrapping -> Syncing transition /about reports.
    #[arg(long, env = "SYNC_ENABLED", default_value_t = false)]
    pub sync_enabled: bool,

    /// Run the fleet-wide jobs in this process: sync, the upstream mirrors,
    /// the chain indexers, the prunes, everything that changes the shared
    /// database, the storage tree or an upstream. Every API replica must set
    /// it false: a process with it true also serves comms' /ws, /ws/v4 and the
    /// socket-reading connector routes and runs the island subscriber, which
    /// mints every cluster change. False, the process runs only the
    /// per-process jobs, the fleet-wide jobs if FLEET_JOBS_STANDBY is set, and
    /// explicitly enabled Comms cleanup leases.
    #[arg(long, env = "FLEET_JOBS_ENABLED", default_value_t = true, action = clap::ArgAction::Set)]
    pub fleet_jobs_enabled: bool,

    /// Let this API replica (FLEET_JOBS_ENABLED=false) contend for every
    /// fleet-wide job lease, so the jobs resume here when the primary's
    /// process ends. It serves no /ws and runs no island subscriber: those
    /// stay with the primary. Needs job leases and NATS, and the settings,
    /// keys and storage mounts of the primary: a job that takes its lease
    /// here runs with this process's configuration.
    #[arg(long, env = "FLEET_JOBS_STANDBY", default_value_t = false, action = clap::ArgAction::Set)]
    pub fleet_jobs_standby: bool,
    /// Hold the connector role of the primary under a job lease
    /// (`comms-connector-primary`): the process admits /ws and /ws/v4 sockets
    /// and runs the island subscriber only while it holds the lease. When it
    /// loses the lease session it closes its sockets with 1012, answers 503 to
    /// upgrades and admits again once it has the lease back. Off, the primary
    /// admits sockets from startup to shutdown whatever happens to its lease
    /// session. Needs FLEET_JOBS_ENABLED=true, job leases and NATS.
    #[arg(long, env = "CONNECTOR_ROLE_LEASED", default_value_t = false, action = clap::ArgAction::Set)]
    pub connector_role_leased: bool,

    /// Allow this serve to take the durable Comms cleanup leases even when
    /// FLEET_JOBS_ENABLED=false. Enable job leases on the primary and standby.
    /// Match their database, lease namespace, NATS broker, LiveKit deployment
    /// and voice expiry settings.
    #[arg(long, env = "COMMS_CLEANUP_STANDBY", default_value_t = false, action = clap::ArgAction::Set)]
    pub comms_cleanup_standby: bool,

    /// Hold a Postgres session advisory lock per fleet-wide job, so several
    /// processes on one database run each of them in one process at a time
    /// (`jobs::Leases`). The locks belong to one backend: `DATABASE_URL` must
    /// be a direct connection or a pooler in session mode, never transaction
    /// mode. Off, they run unconditionally: a node that never runs a second
    /// process.
    #[arg(long, env = "JOB_LEASES_ENABLED", default_value_t = true, action = clap::ArgAction::Set)]
    pub job_leases_enabled: bool,

    /// Prefix of the lease lock names. Two fleets sharing one Postgres
    /// cluster must not share it.
    #[arg(long, env = "JOB_LEASE_NAMESPACE", default_value = "catalyst")]
    pub job_lease_namespace: String,

    /// How often the lease session is checked, in milliseconds (at least
    /// 3000). A check that fails or takes longer loses every lease of this
    /// process, so this bounds how long a process that lost its session keeps
    /// believing it holds a lease. `catalyst pulse` reads the same variable
    /// for its generation lease.
    #[arg(long, env = "JOB_LEASE_KEEPALIVE_MS", default_value_t = 5000)]
    pub job_lease_keepalive_ms: u64,

    /// How often a standby job asks for its lease again, in milliseconds (at
    /// least `JOB_LEASE_KEEPALIVE_MS`), plus up to a quarter of jitter: the
    /// longest a fleet-wide job waits for a new runner after its holder ends.
    #[arg(long, env = "JOB_LEASE_POLL_MS", default_value_t = 15000)]
    pub job_lease_poll_ms: u64,

    /// How many API processes (`catalyst serve`, the primary included) the
    /// node runs behind its gateway. The limits on one identity that stay in
    /// process memory are divided by it, rounded up and never below 1, so the
    /// node's total is about the configured value: charge lookups per wallet,
    /// and uploads and upload bytes in flight per client address. The byte
    /// share is never below one maximum-size upload, so the default byte
    /// budgets are not divided and the node's total for them is this count
    /// times the budget. The gateway does not pin a client to a process, so a
    /// divided limit is a ceiling, and a process that is down takes its share
    /// with it. Every process of the node sets the same value; change it
    /// together with the process count.
    #[arg(
        long,
        env = "FLEET_API_PROCESSES",
        default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..=1024)
    )]
    pub fleet_api_processes: u32,

    /// Run every periodic job's first pass at startup, without jitter or a
    /// first interval. For tests that must see each job's first pass (and
    /// what it sends) within seconds; a fleet keeps the spread.
    #[arg(long, env = "JOBS_FIRST_PASS_NOW", default_value_t = false, action = clap::ArgAction::Set)]
    pub jobs_first_pass_now: bool,
}

/// The connections a `serve` or `index` process opens beside its pools: the
/// job lease session, the credits balance listener (two while a stalled one
/// closes) and the lock session of one index build.
pub const PG_CONNECTIONS_BESIDE_POOLS: u32 = 4;

impl NodeConfig {
    /// Whether this process contends for the fleet-wide jobs: the primary, and
    /// an API replica that stands by for them.
    pub fn runs_fleet_jobs(&self) -> bool {
        self.fleet_jobs_enabled || self.fleet_jobs_standby
    }

    /// Whether this `serve` is the one process that holds the connector
    /// sockets and runs the island subscriber. A fleet-jobs standby is not.
    pub fn connector_primary(&self) -> bool {
        self.fleet_jobs_enabled
    }

    /// Whether this `serve` opens the sync pool: only a process that can hold
    /// the `sync` lease runs the worker, so a plain API replica never uses one.
    pub fn opens_sync_pool(&self) -> bool {
        self.sync_enabled && self.runs_fleet_jobs()
    }

    /// The most PostgreSQL connections this `serve` holds at once.
    pub fn serve_pg_connections(&self) -> u32 {
        let sync = if self.opens_sync_pool() {
            self.sync_pool_size()
        } else {
            0
        };
        self.pg_pool_size + sync + PG_CONNECTIONS_BESIDE_POOLS
    }

    /// The most PostgreSQL connections a `catalyst index` holds at once.
    pub fn index_pg_connections(&self) -> u32 {
        self.pg_pool_size + PG_CONNECTIONS_BESIDE_POOLS
    }

    /// What to log when the API processes of the node can ask PostgreSQL for
    /// more connections than it admits: `own` for this process and a replica's
    /// share for each of the other `FLEET_API_PROCESSES`, which are taken to
    /// set the same `PG_POOL_SIZE`. `admitted` is `db::connection_limit`.
    pub fn pg_budget_warning(&self, own: u32, admitted: u32) -> Option<String> {
        let replica = self.pg_pool_size + PG_CONNECTIONS_BESIDE_POOLS;
        let others = self.fleet_api_processes.saturating_sub(1);
        let needed = u64::from(own) + u64::from(others) * u64::from(replica);
        (needed > u64::from(admitted)).then(|| {
            format!(
                "the node's API processes can open {needed} PostgreSQL connections \
                 ({own} here, {replica} in each of {others} more) and the server admits \
                 {admitted}: past that a connection is refused and the request waits out \
                 the pool's acquire timeout. Lower PG_POOL_SIZE or raise max_connections; \
                 the index, Pulse and the message router need theirs too"
            )
        })
    }

    pub fn sync_pool_size(&self) -> u32 {
        let cap = self.pg_pool_size.saturating_sub(1).max(1);
        match self.sync_pg_pool_size {
            0 => (self.pg_pool_size / 3).clamp(2, 16).min(cap),
            n => n.min(cap),
        }
    }

    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.http_server_host, self.http_server_port)
    }

    /// `PUBLIC_URL` without its trailing slash, else `http://<bind address>`.
    pub fn own_url(&self) -> String {
        self.public_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(|u| u.trim_end_matches('/').to_string())
            .unwrap_or_else(|| format!("http://{}", self.bind_addr()))
    }

    pub fn init_tracing(&self) {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(&self.rust_log))
            .with_target(false)
            .init();
    }
}

/// The local-authority switches of the social and content planes and of the data plane's
/// market half, and the upstream local content deploys are forwarded to (with both forwarding
/// lanes' retry schedule); the creator, worlds and operator planes keep theirs beside their
/// settings.
#[derive(Args, Clone, Debug)]
pub struct WritesConfig {
    // social: the first slice where this node is the authority for user
    // writes (communities, friendships, blocks, settings, moderation,
    // notifications, badges). Off by default: every mutating request to a
    // social route answers 503 until it is turned on; back up first
    // (DATABASE.md, "Bootstrap, schema versions and local writes").
    #[arg(long, env = "SOCIAL_WRITES_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub social_writes_enabled: bool,

    // content writes (src/content/writes.rs): the content server's local
    // write path, POST /entities and DELETE /scenes/{coord}. Off by default:
    // both answer 503 until it is turned on; back up first (DATABASE.md,
    // "Bootstrap, schema versions and local writes"); the social switch's twin.
    #[arg(long, env = "CONTENT_WRITES_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub content_writes_enabled: bool,

    /// The old content server's `READ_ONLY`: `true` turns the content write
    /// path off as `CONTENT_WRITES_ENABLED=false` does, whatever that says
    /// (the refusal wins), and `POST /entities` and `DELETE /scenes/{coord}`
    /// answer the router's not-found, as the old server, which did not
    /// register the route. The console's read-only toggle cannot lift it.
    #[arg(long, env = "READ_ONLY", default_value_t = false, action = clap::ArgAction::Set)]
    pub read_only: bool,

    /// A catalyst base URL every local deploy is sent on to, unchanged, at
    /// `<url>/content/entities` once it committed here (src/content/forward.rs;
    /// local authority is unchanged). Unset forwards nothing. A public http(s)
    /// origin with no path (not the `/content` URL) that is not this node,
    /// checked at startup.
    #[arg(long, env = "CONTENT_FORWARD_UPSTREAM_URL")]
    pub content_forward_upstream_url: Option<String>,

    /// Sends a forwarded deployment gets before it is `failed`: a 5xx, 404,
    /// 405, 408, 425, 429 or a transport error is retried, any other status
    /// is the upstream's verdict. Both forwarding lanes (content, worlds).
    /// The retries end sooner, unsent, once the entity is older than the
    /// upstream takes (a catalyst 20 minutes from its signature, a worlds
    /// server 5); the default schedule (about 30 minutes) outlasts both.
    #[arg(long, env = "FORWARD_MAX_ATTEMPTS", default_value_t = 12)]
    pub forward_max_attempts: u32,

    /// The first retry's delay, seconds; each retry doubles it, up to five
    /// minutes (both forwarding lanes).
    #[arg(long, env = "FORWARD_RETRY_BASE_SECS", default_value_t = 5)]
    pub forward_retry_base_secs: u64,

    /// Bearer of the content operator routes (`GET /content/forwarding`,
    /// `/content/forwarding/{entityId}` and its `POST .../retry`; or
    /// CATALYRST_CONTENT_ADMIN_TOKEN_FILE); unset refuses them.
    #[arg(long, env = "CATALYRST_CONTENT_ADMIN_TOKEN", hide_env_values = true)]
    pub catalyrst_content_admin_token: Option<String>,

    /// The data plane's write switch, the one list of what it gates. Off by
    /// default: each write route below answers 503 with `Retry-After` and
    /// each job below does not run, while the reads keep answering. Places:
    /// favorites, likes and reports. Events: creating, editing and deleting
    /// events, RSVPs, poster uploads, event profile settings and
    /// subscriptions. Marketplace: signed trades, local lists and picks,
    /// cancellations, federated bids, orders and trades, moderation and
    /// disputes, coupons and the coupon-sync job, campaign images. Shop: MANA
    /// actions and executions, NAME custody, outfits and notify
    /// subscriptions. Also the economy relay's transactions
    /// (OPS_WRITES_ENABLED decides them in trial mode), the price override
    /// console, rentals, and the presence archive unless
    /// PRESENCE_COLLECTOR_ENABLED is set. Open while off: the MANA quote,
    /// `POST /v1/payments/verify`, the relayer controls, the Wert and Transak
    /// on-ramp routes, the historical holdings reads and the profile faces
    /// read.
    #[arg(long, env = "DATA_WRITES_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub data_writes_enabled: bool,
}

impl WritesConfig {
    /// Whether the content write path is on: `CONTENT_WRITES_ENABLED` and
    /// not `READ_ONLY`.
    pub fn content_writes(&self) -> bool {
        self.content_writes_enabled && !self.read_only
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    fn parse(args: &[&str]) -> Result<Config, clap::Error> {
        Config::parse_for_tests(args)
    }

    #[test]
    fn the_api_process_count_defaults_to_one_and_is_bounded() {
        let with = |count: &str| {
            parse(&[
                "x",
                "--database-url",
                "postgres:///catalyst",
                "--fleet-api-processes",
                count,
            ])
        };
        let cli = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        assert_eq!(cli.node.fleet_api_processes, 1);
        assert_eq!(with("3").unwrap().node.fleet_api_processes, 3);
        assert_eq!(with("1024").unwrap().node.fleet_api_processes, 1024);
        for refused in ["0", "1025", "-1", "two"] {
            assert!(with(refused).is_err(), "{refused} is refused");
        }
    }

    #[test]
    fn defaults_and_flags() {
        let cli = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        assert_eq!(cli.node.http_server_port, 5210);
        assert_eq!(cli.node.bind_addr(), "127.0.0.1:5210");
        assert_eq!(cli.node.serve_metrics_bind, "127.0.0.1:5006");
        assert_eq!(
            cli.node.storage.storage_root_folder,
            "/var/lib/catalyst/content"
        );
        assert_eq!(cli.node.rust_log, "info");
        assert_eq!(cli.node.pg_pool_size, 60);
        assert_eq!(cli.node.sync_pool_size(), 16);
        for (pg, sync, want) in [(24, 0, 8), (3, 0, 2), (2, 0, 1), (24, 30, 23), (24, 4, 4)] {
            let c = super::NodeConfig {
                pg_pool_size: pg,
                sync_pg_pool_size: sync,
                ..cli.node.clone()
            };
            assert_eq!(
                c.sync_pool_size(),
                want,
                "PG_POOL_SIZE={pg} SYNC_PG_POOL_SIZE={sync}"
            );
        }
        // The primary adds its sync pool; a replica, which never holds the
        // sync lease, does not.
        let primary = super::NodeConfig {
            sync_enabled: true,
            ..cli.node.clone()
        };
        let replica = super::NodeConfig {
            fleet_jobs_enabled: false,
            fleet_api_processes: 4,
            ..primary.clone()
        };
        assert_eq!(cli.node.serve_pg_connections(), 64);
        assert_eq!(primary.serve_pg_connections(), 80);
        assert!(!replica.opens_sync_pool());
        assert_eq!(replica.serve_pg_connections(), 64);
        // A fleet-jobs standby can hold the sync lease, so it opens the pool,
        // but it is never the connector primary.
        let standby = super::NodeConfig {
            fleet_jobs_standby: true,
            ..replica.clone()
        };
        assert!(standby.runs_fleet_jobs() && !standby.connector_primary());
        assert!(!replica.runs_fleet_jobs() && !replica.connector_primary());
        assert!(primary.runs_fleet_jobs() && primary.connector_primary());
        assert_eq!(standby.serve_pg_connections(), 80);
        assert_eq!(replica.index_pg_connections(), 64);
        // One primary and three replicas: 80 + 3 * 64.
        let primary = super::NodeConfig {
            fleet_api_processes: 4,
            ..primary
        };
        assert_eq!(primary.pg_budget_warning(80, 272), None);
        let warning = primary.pg_budget_warning(80, 97).unwrap();
        assert!(warning.contains("can open 272") && warning.contains("admits 97"));
        assert_eq!(cli.node.pg_budget_warning(64, 97), None);
        assert_eq!(cli.node.job_lease_namespace, "catalyst");
        assert_eq!(cli.node.job_lease_keepalive_ms, 5000);
        assert_eq!(cli.node.job_lease_poll_ms, 15000);
        assert_eq!(cli.node.eth_network, "mainnet");
        assert_eq!(cli.node.request_timeout_secs, 60);
        assert!(cli.node.public_url.is_none());
        assert!(
            !cli.node.serve_unsynced,
            "readiness is never advertised by default"
        );

        let cli = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--http-server-port",
            "1",
            "--http-server-host",
            "0.0.0.0",
        ])
        .unwrap();
        assert_eq!(cli.node.bind_addr(), "0.0.0.0:1");

        let cli = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--serve-unsynced",
        ])
        .unwrap();
        assert!(cli.node.serve_unsynced);
    }

    #[test]
    fn trusted_backend_proxy_networks_are_explicit_and_validated() {
        let defaults = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        assert!(defaults.node.http_trusted_proxy_cidrs.is_empty());
        let config = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--http-trusted-proxy-cidrs",
            "192.0.2.0/24,2001:db8::/32",
        ])
        .unwrap();
        assert_eq!(config.node.http_trusted_proxy_cidrs.len(), 2);
        assert!(
            config.node.http_trusted_proxy_cidrs[0]
                .contains(&"192.0.2.8".parse::<std::net::IpAddr>().unwrap())
        );
        assert!(
            parse(&[
                "x",
                "--database-url",
                "postgres:///catalyst",
                "--http-trusted-proxy-cidrs",
                "192.0.2.1/33"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "x",
                "--database-url",
                "postgres:///catalyst",
                "--http-trusted-proxy-cidrs",
                "invalid"
            ])
            .is_err()
        );
    }

    #[test]
    fn social_defaults_are_the_old_binaries_values_and_writes_are_off() {
        let cli = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        let c = cli;
        assert!(!c.writes.social_writes_enabled, "social writes are opt-in");
        assert!(!c.writes.content_writes_enabled, "local deploys are opt-in");
        assert!(!c.writes.read_only && !c.writes.content_writes());
        assert!(
            c.writes.content_forward_upstream_url.is_none()
                && c.writes.catalyrst_content_admin_token.is_none(),
            "nothing is forwarded until an operator names an upstream"
        );
        assert_eq!(
            (
                c.writes.forward_max_attempts,
                c.writes.forward_retry_base_secs
            ),
            (12, 5)
        );
        assert!(
            !c.writes.data_writes_enabled,
            "data-plane writes are opt-in, the social switch's twin"
        );
    }

    #[test]
    fn read_only_turns_content_writes_off_whatever_the_switch_says() {
        let writes = |extra: &[&str]| {
            let args = [&["x", "--database-url", "postgres:///catalyst"][..], extra].concat();
            parse(&args).unwrap().writes.content_writes()
        };
        assert!(writes(&["--content-writes-enabled", "true"]));
        assert!(!writes(&[
            "--content-writes-enabled",
            "true",
            "--read-only",
            "true"
        ]));
        assert!(!writes(&[
            "--content-writes-enabled",
            "false",
            "--read-only",
            "false"
        ]));
        assert!(!writes(&["--read-only", "true"]));
        assert!(
            parse(&[
                "x",
                "--database-url",
                "postgres:///catalyst",
                "--read-only",
                "yes"
            ])
            .is_err(),
            "only true or false"
        );
    }

    /// Refusals name `DATA_WRITES_ENABLED` in `--help` as the list of what
    /// the switch gates, so the list has to be there.
    #[test]
    fn help_lists_what_data_writes_gate() {
        let help = match parse(&["x", "--help"]) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("--help must not parse"),
        };
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        let start = help
            .find("--data-writes-enabled")
            .expect("--data-writes-enabled in --help");
        let rest = &help[start + 2..];
        let entry = &rest[..rest.find(" --").unwrap_or(rest.len())];
        for gated in [
            "Places: favorites",
            "RSVPs",
            "signed trades",
            "rentals",
            "Open while off",
        ] {
            assert!(entry.contains(gated), "--help lacks {gated:?}: {entry}");
        }
    }
}
