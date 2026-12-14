//! The operator plane's settings: the write switch, the RPC relay and the console.

use clap::Args;

/// The operator plane's write switch.
#[derive(Args, Clone, Debug)]
pub struct OpsConfig {
    // ops: the operator plane (src/ops, src/credits, src/explore/imposters).
    // The credits ledger and the console's mutating routes are local
    // authority, so they sit behind the social switch's twin.
    #[arg(long, env = "OPS_WRITES_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub ops_writes_enabled: bool,
}

/// The read-only EVM relay.
#[derive(Args, Clone, Debug)]
pub struct RpcConfig {
    // ops/rpc (the old catalyrst-rpc): the read-only EVM relay. Gateway keys
    // sit in the upstream URLs, so every one is hidden and readable from `_FILE`.
    /// The relay's admin bearer (or `_FILE`); unset, /rpc/admin/rpc/* answers 403.
    #[arg(long, env = "CATALYRST_RPC_ADMIN_TOKEN", hide_env_values = true)]
    pub catalyrst_rpc_admin_token: Option<String>,

    /// Admit self-hosted upstreams by internal name (the host's own stack stays refused).
    #[arg(long, env = "CATALYRST_RPC_ALLOW_PRIVATE_UPSTREAM", default_value_t = false, action = clap::ArgAction::Set)]
    pub catalyrst_rpc_allow_private_upstream: bool,

    #[arg(long, env = "RPC_UPSTREAM_MAINNET", hide_env_values = true)]
    pub rpc_upstream_mainnet: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_ETHEREUM", hide_env_values = true)]
    pub rpc_upstream_ethereum: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_SEPOLIA", hide_env_values = true)]
    pub rpc_upstream_sepolia: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_POLYGON", hide_env_values = true)]
    pub rpc_upstream_polygon: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_MATIC", hide_env_values = true)]
    pub rpc_upstream_matic: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_AMOY", hide_env_values = true)]
    pub rpc_upstream_amoy: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_MUMBAI", hide_env_values = true)]
    pub rpc_upstream_mumbai: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_ARBITRUM", hide_env_values = true)]
    pub rpc_upstream_arbitrum: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_OPTIMISM", hide_env_values = true)]
    pub rpc_upstream_optimism: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_AVALANCHE", hide_env_values = true)]
    pub rpc_upstream_avalanche: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_BINANCE", hide_env_values = true)]
    pub rpc_upstream_binance: Option<String>,
    #[arg(long, env = "RPC_UPSTREAM_FANTOM", hide_env_values = true)]
    pub rpc_upstream_fantom: Option<String>,
}

/// The operator console's sign-in and its abgen admin link.
#[derive(Args, Clone, Debug)]
pub struct AdminConfig {
    // ops/admin (the old catalyrst-live console): SIWE sign-in into an HMAC cookie.
    /// The console's cookie and nonce HMAC key (or `_FILE`); unset disables sign-in.
    #[arg(long, env = "SESSION_SECRET", hide_env_values = true)]
    pub session_secret: Option<String>,

    /// Comma-separated wallets allowed to sign in; empty disables the console.
    #[arg(long, env = "ADMIN_ADDRESSES", default_value = "")]
    pub admin_addresses: String,

    #[arg(long, env = "ADMIN_SESSION_TTL_SECS", default_value_t = 43_200)]
    pub admin_session_ttl_secs: i64,

    /// Drop the cookie's Secure flag (plain-http labs only).
    #[arg(long, env = "ADMIN_COOKIE_INSECURE", default_value_t = false, action = clap::ArgAction::Set)]
    pub admin_cookie_insecure: bool,

    /// The abgen runtime's admin endpoint the console's `/admin/api/create/*`
    /// calls (registry re-ingest, cache flush, queues, denylist) and the worlds
    /// `POST /reprocess-ab` hands scenes to: a loopback URL only (abgen binds
    /// `127.0.0.1:5147`); unset, the console routes answer the
    /// unconfigured-service envelope and `/reprocess-ab` answers 500.
    #[arg(long, env = "ABGEN_ADMIN_URL")]
    pub abgen_admin_url: Option<String>,

    /// The abgen asset-bundle function's full ARN
    /// (`arn:aws:lambda:<region>:<account>:function:<name>`). Set, every
    /// scene, wearable and emote this node published itself is queued in
    /// `ops.abgen_conversion`
    /// and handed to that function by an asynchronous invocation
    /// (src/abgen.rs); it needs `PUBLIC_URL`, which the function reads the
    /// entity from, `ABGEN_RESULT_CDN`, which the node reads to verify each
    /// conversion, and AWS credentials in the environment. Unset or empty,
    /// nothing is queued or invoked.
    #[arg(long, env = "ABGEN_LAMBDA_FUNCTION")]
    pub abgen_lambda_function: Option<String>,

    /// The `http(s)` address the function named by `ABGEN_LAMBDA_FUNCTION`
    /// publishes its results to, where the node reads
    /// `manifest/<entityId>_<platform>.json` to verify a conversion. It is the
    /// function's own store, not `ABGEN_UPSTREAM_AB_CDN` (the upstream of
    /// `/ab-cdn`), and must be a passive store: an address that builds on
    /// request must not be used. `/ab-cdn` also reads it, for any key its
    /// upstream answers 404 or 403 for or with no upstream, so a manifest of
    /// an entity converted only here is served and not retired. No default and
    /// no posture sets it; required while `ABGEN_LAMBDA_FUNCTION` is set.
    #[arg(long, env = "ABGEN_RESULT_CDN")]
    pub abgen_result_cdn: Option<String>,

    /// abgen's admin bearer (or `_FILE`) for its queue and denylist controls.
    #[arg(long, env = "AB_REGISTRY_ADMIN_TOKEN", hide_env_values = true)]
    pub ab_registry_admin_token: Option<String>,
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    fn parse(args: &[&str]) -> Result<Config, clap::Error> {
        Config::parse_for_tests(args)
    }

    #[test]
    fn ops_defaults_are_the_old_binaries_values_and_writes_are_off() {
        let c = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        assert!(
            !c.ops.ops_writes_enabled,
            "operator-plane writes are opt-in"
        );
        assert!(
            c.rpc.catalyrst_rpc_admin_token.is_none()
                && !c.rpc.catalyrst_rpc_allow_private_upstream
        );
        assert!(
            c.rpc.rpc_upstream_mainnet.is_none()
                && c.rpc.rpc_upstream_polygon.is_none()
                && c.rpc.rpc_upstream_fantom.is_none(),
            "no default upstream: an unset network is unsupported"
        );
        assert!(
            c.admin.session_secret.is_none()
                && c.admin.admin_addresses.is_empty()
                && !c.admin.admin_cookie_insecure
        );
        assert_eq!(c.admin.admin_session_ttl_secs, 43_200);
        assert!(c.admin.abgen_admin_url.is_none() && c.admin.ab_registry_admin_token.is_none());
        assert!(
            Config::non_empty(&c.admin.abgen_lambda_function).is_none(),
            "no asset-bundle function is invoked until an operator names one"
        );
        assert!(
            Config::non_empty(&c.admin.abgen_result_cdn).is_none(),
            "no results address until an operator names one"
        );

        let c = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--ops-writes-enabled",
            "true",
            "--credits-mock-card",
            "true",
            "--ab-cdn-enabled",
            "false",
            "--admin-addresses",
            "0xAbC, 0xdef",
            "--rpc-upstream-polygon",
            "https://rpc.example/polygon",
        ])
        .unwrap();
        assert_eq!(
            (
                c.admin.admin_addresses.as_str(),
                c.rpc.rpc_upstream_polygon.as_deref()
            ),
            ("0xAbC, 0xdef", Some("https://rpc.example/polygon"))
        );
    }
}
