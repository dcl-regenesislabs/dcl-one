//! The process configuration: `SCENE_INSIGHTS_*` environment variables (or the matching flags).
//! The store password comes from `SCENE_INSIGHTS_CLICKHOUSE_PASSWORD` or a file named by
//! `SCENE_INSIGHTS_CLICKHOUSE_PASSWORD_FILE`, never a flag.

use std::net::SocketAddr;
use std::time::Duration;

use clap::Parser;

use crate::upstream::UpstreamUrls;

pub const PASSWORD_ENV: &str = "SCENE_INSIGHTS_CLICKHOUSE_PASSWORD";

#[derive(Debug, Clone, Parser)]
#[command(
    name = "catalyst-scene-insights",
    about = "Scene insights: logs, live tail, executions and metrics of multiplayer scenes, read from the telemetry store",
    after_help = "The store password: SCENE_INSIGHTS_CLICKHOUSE_PASSWORD or SCENE_INSIGHTS_CLICKHOUSE_PASSWORD_FILE."
)]
pub struct Cli {
    /// Where the API listens.
    #[arg(long, env = "SCENE_INSIGHTS_BIND", default_value = "0.0.0.0:5000")]
    pub bind: SocketAddr,

    /// Where `/health/live` and `/health/ready` listen, apart from the API, so the API port can
    /// be open to the gateway alone.
    #[arg(
        long,
        env = "SCENE_INSIGHTS_HEALTH_BIND",
        default_value = "0.0.0.0:5001"
    )]
    pub health_bind: SocketAddr,

    /// The store's HTTP interface, e.g. `http://clickhouse.example:8123`.
    #[arg(long, env = "SCENE_INSIGHTS_CLICKHOUSE_URL")]
    pub clickhouse_url: String,

    /// The store's read-only user.
    #[arg(long, env = "SCENE_INSIGHTS_CLICKHOUSE_USER")]
    pub clickhouse_user: String,

    /// The telemetry database.
    #[arg(
        long,
        env = "SCENE_INSIGHTS_CLICKHOUSE_DATABASE",
        default_value = "scene_telemetry"
    )]
    pub clickhouse_database: String,

    /// Queries this process runs at once. The reader's concurrency limit is shared by every
    /// replica: keep this times the replica count under it.
    #[arg(
        long,
        env = "SCENE_INSIGHTS_CLICKHOUSE_MAX_CONCURRENT_QUERIES",
        default_value_t = 5
    )]
    pub clickhouse_max_concurrent_queries: usize,

    /// One query's time limit, in seconds; a query past it answers 504.
    #[arg(long, env = "SCENE_INSIGHTS_QUERY_TIMEOUT_SECS", default_value_t = 10)]
    pub query_timeout_secs: u64,

    /// The `service.name` scene metrics are exported under, when known: the metric tables sort
    /// by it first, so naming it lets a query skip other services' rows.
    #[arg(long, env = "SCENE_INSIGHTS_METRICS_SERVICE_NAME")]
    pub metrics_service_name: Option<String>,

    /// The scene source this deployment serves (`dcl-one`, or `org` for decentraland.org
    /// scenes): the network its access checks read. Every query binds it next to the scene key,
    /// since a scene key is unique only within its source.
    #[arg(long, env = "SCENE_INSIGHTS_SOURCE", default_value = "dcl-one")]
    pub source: String,

    /// The node whose public routes the access check reads, e.g. `https://node.example`.
    #[arg(long, env = "SCENE_INSIGHTS_CATALYST_URL")]
    pub catalyst_url: String,

    /// The content server; unset: `<catalyst>/content`.
    #[arg(long, env = "SCENE_INSIGHTS_CONTENT_URL")]
    pub content_url: Option<String>,

    /// The worlds content server; unset: `<catalyst>/worlds-content-server`.
    #[arg(long, env = "SCENE_INSIGHTS_WORLDS_URL")]
    pub worlds_url: Option<String>,

    /// The lambdas root; unset: `<catalyst>/lambdas`.
    #[arg(long, env = "SCENE_INSIGHTS_LAMBDAS_URL")]
    pub lambdas_url: Option<String>,

    /// The Ethereum JSON-RPC endpoint contract-wallet (EIP-1654) signatures are checked on; unset,
    /// contract wallets are refused.
    #[arg(long, env = "SCENE_INSIGHTS_ETH_RPC_URL", hide_env_values = true)]
    pub eth_rpc_url: Option<String>,

    /// Proxies whose single `X-Real-IP` names the client (comma-separated CIDRs); the client
    /// address keys the request and contract-wallet budgets.
    #[arg(
        long,
        env = "SCENE_INSIGHTS_TRUSTED_PROXY_CIDRS",
        value_delimiter = ',',
        default_value = ""
    )]
    pub trusted_proxy_cidrs: Vec<String>,

    /// The longest an access answer is cached, in seconds: the scene, World permission and
    /// decision caches each keep half of it.
    #[arg(
        long,
        env = "SCENE_INSIGHTS_PERMISSION_CACHE_SECS",
        default_value_t = 60
    )]
    pub permission_cache_secs: u64,

    /// How often an open tail rechecks access, in seconds.
    #[arg(long, env = "SCENE_INSIGHTS_TAIL_RECHECK_SECS", default_value_t = 300)]
    pub tail_recheck_secs: u64,

    /// Open tails this process serves at once.
    #[arg(long, env = "SCENE_INSIGHTS_MAX_TAILS", default_value_t = 200)]
    pub max_tails: usize,

    /// Requests one client address or wallet may make per minute.
    #[arg(
        long,
        env = "SCENE_INSIGHTS_REQUESTS_PER_MINUTE",
        default_value_t = 120
    )]
    pub requests_per_minute: u32,
}

impl Cli {
    pub fn upstream_urls(&self) -> UpstreamUrls {
        let base = self.catalyst_url.trim_end_matches('/');
        UpstreamUrls {
            content: self
                .content_url
                .clone()
                .unwrap_or_else(|| format!("{base}/content")),
            worlds: self
                .worlds_url
                .clone()
                .unwrap_or_else(|| format!("{base}/worlds-content-server")),
            lambdas: self
                .lambdas_url
                .clone()
                .unwrap_or_else(|| format!("{base}/lambdas")),
        }
    }

    pub fn trusted_proxies(&self) -> anyhow::Result<Vec<ipnet::IpNet>> {
        self.trusted_proxy_cidrs
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse()
                    .map_err(|e| anyhow::anyhow!("SCENE_INSIGHTS_TRUSTED_PROXY_CIDRS: {s}: {e}"))
            })
            .collect()
    }

    /// The scene source, refused when empty: it would match no stored row.
    pub fn source(&self) -> anyhow::Result<String> {
        let source = self.source.trim();
        if source.is_empty() {
            anyhow::bail!("SCENE_INSIGHTS_SOURCE must not be empty");
        }
        Ok(source.to_owned())
    }

    pub fn query_timeout(&self) -> Duration {
        Duration::from_secs(self.query_timeout_secs.clamp(1, 60))
    }
}

/// `name` from the environment, else the trimmed content of the file `name_FILE` names.
pub fn secret_from_env(name: &str) -> anyhow::Result<Option<String>> {
    if let Ok(value) = std::env::var(name)
        && !value.is_empty()
    {
        return Ok(Some(value));
    }
    match std::env::var(format!("{name}_FILE")) {
        Ok(path) if !path.is_empty() => {
            let value = std::fs::read_to_string(&path)
                .map_err(|e| anyhow::anyhow!("reading {name}_FILE: {e}"))?;
            Ok(Some(value.trim_end_matches(['\r', '\n']).to_owned()))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_urls_derive_from_the_node() {
        let cli = Cli::try_parse_from([
            "x",
            "--clickhouse-url",
            "http://clickhouse.example:8123",
            "--clickhouse-user",
            "reader",
            "--catalyst-url",
            "https://node.example/",
            "--worlds-url",
            "https://worlds.example",
        ])
        .unwrap();
        let urls = cli.upstream_urls();
        assert_eq!(urls.content, "https://node.example/content");
        assert_eq!(urls.worlds, "https://worlds.example");
        assert_eq!(urls.lambdas, "https://node.example/lambdas");
        assert_eq!(cli.bind.port(), 5000);
        assert_eq!(cli.health_bind.port(), 5001);
        assert!(cli.trusted_proxies().unwrap().is_empty());
        assert_eq!(cli.source().unwrap(), "dcl-one");
    }

    #[test]
    fn an_empty_source_is_refused() {
        let cli = Cli::try_parse_from([
            "x",
            "--clickhouse-url",
            "http://clickhouse.example:8123",
            "--clickhouse-user",
            "reader",
            "--catalyst-url",
            "https://node.example",
            "--source",
            " ",
        ])
        .unwrap();
        assert!(cli.source().is_err());
    }
}
