//! `catalyst-scene-insights`: the scene insights API (crate docs in `lib.rs`), listening on
//! `SCENE_INSIGHTS_BIND`, and its health routes on `SCENE_INSIGHTS_HEALTH_BIND`, until SIGINT or
//! SIGTERM.

use std::sync::Arc;
use std::time::Duration;

use clap::Parser;

use catalyst_scene_insights::access::Access;
use catalyst_scene_insights::api::{self, AppState};
use catalyst_scene_insights::auth::Verifiers;
use catalyst_scene_insights::config::{Cli, PASSWORD_ENV, secret_from_env};
use catalyst_scene_insights::store::{Store, StoreConfig};
use catalyst_scene_insights::tail::{self, TailSettings};
use catalyst_scene_insights::upstream::Upstream;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("catalyst_scene_insights=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let cli = Cli::parse();
    let password = secret_from_env(PASSWORD_ENV)?
        .ok_or_else(|| anyhow::anyhow!("{PASSWORD_ENV} (or {PASSWORD_ENV}_FILE) is required"))?;
    let store = Store::new(StoreConfig {
        url: cli.clickhouse_url.clone(),
        user: cli.clickhouse_user.clone(),
        password,
        database: cli.clickhouse_database.clone(),
        max_concurrent: cli.clickhouse_max_concurrent_queries,
        tail_queries: cli.clickhouse_tail_queries,
        query_timeout: cli.query_timeout(),
    })?;
    let eip1654 = match &cli.eth_rpc_url {
        Some(url) if !url.is_empty() => {
            Some(catalyst_shared::eip1654_budget::cached_budgeted_validator(
                url.clone(),
                dcl_auth::rpc_client()?,
            ))
        }
        _ => {
            tracing::warn!("no SCENE_INSIGHTS_ETH_RPC_URL: contract-wallet signatures are refused");
            None
        }
    };
    let upstream = Upstream::new(cli.upstream_urls())?;
    let max_tails = tail::capacity(cli.max_tails, cli.clickhouse_tail_queries);
    if max_tails < cli.max_tails {
        tracing::warn!(
            asked = cli.max_tails,
            serving = max_tails,
            "SCENE_INSIGHTS_MAX_TAILS is over what the tail queries carry; raise SCENE_INSIGHTS_CLICKHOUSE_TAIL_QUERIES to serve more"
        );
    }
    let state = Arc::new(AppState::new(
        Verifiers::new(eip1654)?,
        Access::new(upstream, Duration::from_secs(cli.permission_cache_secs)),
        store,
        cli.metrics_service_name.clone().filter(|s| !s.is_empty()),
        TailSettings {
            recheck: Duration::from_secs(cli.tail_recheck_secs.max(1)),
            ..TailSettings::default()
        },
        max_tails,
        cli.requests_per_minute,
    ));

    let listener = tokio::net::TcpListener::bind(cli.bind)
        .await
        .map_err(|e| anyhow::anyhow!("binding SCENE_INSIGHTS_BIND: {e}"))?;
    let health = tokio::net::TcpListener::bind(cli.health_bind)
        .await
        .map_err(|e| anyhow::anyhow!("binding SCENE_INSIGHTS_HEALTH_BIND: {e}"))?;
    tracing::info!(bind = %cli.bind, health = %cli.health_bind, "scene insights listening");
    // One signal stops both listeners.
    let (stop, _) = tokio::sync::watch::channel(false);
    let api = axum::serve(listener, api::app(state.clone(), cli.trusted_proxies()?))
        .with_graceful_shutdown(wait(stop.clone()));
    let probes = axum::serve(health, api::health_router(state.clone()))
        .with_graceful_shutdown(wait(stop.clone()));
    tokio::spawn(async move {
        shutdown_signal().await;
        // Open tails end so graceful shutdown completes; their clients resume elsewhere.
        state.stop_tails();
        let _ = stop.send(true);
    });
    tokio::try_join!(async { api.await }, async { probes.await })?;
    Ok(())
}

async fn wait(stop: tokio::sync::watch::Sender<bool>) {
    let mut rx = stop.subscribe();
    let _ = rx.wait_for(|stopped| *stopped).await;
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).expect("installing the SIGINT handler");
    let mut term = signal(SignalKind::terminate()).expect("installing the SIGTERM handler");
    tokio::select! {
        _ = interrupt.recv() => tracing::info!("SIGINT received"),
        _ = term.recv() => tracing::info!("SIGTERM received"),
    }
}
