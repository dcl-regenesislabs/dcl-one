//! `catalyst-multiplayer-hosting`: the controller's process (crate docs in `lib.rs`). It takes
//! room events from NATS, reconciles scene pods on a timer, serves the mint endpoint on
//! `MULTIPLAYER_HOSTING_MINT_BIND` and `/metrics` and `/health/*` on
//! `MULTIPLAYER_HOSTING_METRICS_BIND`, until SIGINT or SIGTERM.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss
)]

use std::sync::Arc;
use std::time::Duration;

use clap::Parser;

use catalyst_multiplayer_hosting::ROOM_EVENTS_SUBJECT;
use catalyst_multiplayer_hosting::config::{Cli, key_from_env};
use catalyst_multiplayer_hosting::content::ContentClient;
use catalyst_multiplayer_hosting::controller::{Controller, Tuning};
use catalyst_multiplayer_hosting::gatekeeper::Gatekeeper;
use catalyst_multiplayer_hosting::guards::{Guards, Realms};
use catalyst_multiplayer_hosting::metrics::{self, Readiness};
use catalyst_multiplayer_hosting::mint::Minter;
use catalyst_multiplayer_hosting::pods::{PodTemplate, Pods};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new("catalyst_multiplayer_hosting=info")
    });
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
    // kube's TLS and reqwest's share one provider.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let cli = Cli::parse();
    let fallbacks = cli.engine_service_urls.production_fallbacks();
    if !fallbacks.is_empty() {
        tracing::warn!(
            services = fallbacks.join(","),
            "no base-domain in MULTIPLAYER_HOSTING_ENGINE_SERVICE_URLS: scene engines reach these services on decentraland.org"
        );
    }
    let key = Arc::new(key_from_env()?);
    tracing::info!(address = key.address(), "authoritative key loaded");

    let handle = metrics::install()?;
    // Longer than the slowest pass: 200 pods behind 5 s content and 8 s roster deadlines.
    let ready = Readiness::new(cli.reconcile_interval() * 3 + Duration::from_secs(300));
    tokio::spawn({
        let (handle, ready, bind) = (handle.clone(), ready.clone(), cli.metrics_bind);
        async move {
            if let Err(e) = metrics::serve(bind, handle, ready).await {
                tracing::error!(error = %e, "the metrics listener stopped");
                std::process::exit(1);
            }
        }
    });

    let client = kube::Client::try_default().await?;
    let mut content = ContentClient::new(&cli.content_url, &cli.worlds_content_url)?;
    if let Some(url) = &cli.genesis_about_url {
        content = content.with_genesis_about(url);
    }
    let gatekeeper = Gatekeeper::new(&cli.gatekeeper_url, key.clone())?;
    // Players sign the node's realm: Genesis City's rooms carry it, never an assumed `main`.
    let genesis = content
        .genesis_room_realm(GENESIS_ABOUT_ATTEMPTS, Duration::from_secs(5))
        .await?;
    tracing::info!(
        realm = genesis.as_str(),
        "Genesis City's rooms are named with the node's realm"
    );

    let minter = Arc::new(
        Minter::new(
            client.clone(),
            Realms::new(&cli.allowed_realms, &cli.denied_world_names),
            &cli.namespace,
            &cli.scene_service_account,
            content.clone(),
            gatekeeper.clone(),
            key,
            Duration::from_secs(cli.storage_delegation_ttl_minutes * 60),
            Duration::from_secs(cli.credits_delegation_ttl_minutes * 60),
        )
        .with_genesis_room_realm(genesis.clone()),
    );
    let listener = tokio::net::TcpListener::bind(cli.mint_bind)
        .await
        .map_err(|e| anyhow::anyhow!("binding MULTIPLAYER_HOSTING_MINT_BIND: {e}"))?;
    tracing::info!(bind = %cli.mint_bind, "mint endpoint listening");
    let (stopping, mut stop_minting) = tokio::sync::watch::channel(false);
    let mint_server = tokio::spawn(async move {
        let service = minter
            .router()
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        let drained = async move {
            let _ = stop_minting.wait_for(|stop| *stop).await;
        };
        if let Err(e) = axum::serve(listener, service)
            .with_graceful_shutdown(drained)
            .await
        {
            tracing::error!(error = %e, "the mint listener stopped");
            std::process::exit(1);
        }
    });

    let controller = Arc::new(
        Controller::new(
            Pods::new(client, &cli.namespace),
            PodTemplate::from_cli(&cli)?,
            content,
            gatekeeper,
            Guards::new(
                &cli.allowed_realms,
                &cli.denied_world_names,
                cli.start_cap,
                Duration::from_secs(cli.start_window_secs),
                Duration::from_secs(cli.failure_cooldown_secs),
            )
            .with_max_parcels(cli.max_scene_parcels as usize)
            .with_max_pods(cli.max_scene_pods as usize),
            cli.empty_grace(),
        )
        .with_genesis_room_realm(genesis)
        .with_tuning(Tuning {
            concurrency: cli.reconcile_concurrency as usize,
            stuck_after: chrono::Duration::seconds(
                i64::try_from(cli.stuck_after_secs).unwrap_or(i64::MAX),
            ),
        }),
    );

    // The room feed is retried here, never by exiting: the mint must stay up without NATS.
    let consumer = tokio::spawn(consume_forever(
        controller.clone(),
        cli.nats_url.clone(),
        cli.event_concurrency as usize,
    ));

    let mut tick = tokio::time::interval(cli.reconcile_interval());
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    let outcome = loop {
        tokio::select! {
            _ = &mut shutdown => break Ok(()),
            _ = tick.tick() => {}
        }
        // A signal ends a pass midway: every cluster call is idempotent or preconditioned.
        tokio::select! {
            _ = &mut shutdown => break Ok(()),
            result = controller.reconcile() => match result {
                Ok(()) => {
                    metrics::reconcile(true);
                    ready.set();
                }
                Err(error) => {
                    metrics::reconcile(false);
                    tracing::warn!(%error, "reconciliation pass failed");
                }
            },
        }
    };
    consumer.abort();
    // Mints in flight finish; the pod retries anything refused after this.
    let _ = stopping.send(true);
    if tokio::time::timeout(MINT_DRAIN, mint_server).await.is_err() {
        tracing::warn!("mints still in flight at shutdown");
    }
    outcome
}

/// How long the room feed waits before connecting again.
const NATS_RETRY: Duration = Duration::from_secs(5);

/// Subscribes to the room events and consumes them, reconnecting whenever the subscription
/// ends or cannot be made; meanwhile reconciliation alone keeps rooms hosted.
async fn consume_forever(controller: Arc<Controller>, url: String, concurrency: usize) {
    loop {
        match async_nats::connect(&url).await {
            Ok(nats) => match nats.subscribe(ROOM_EVENTS_SUBJECT).await {
                Ok(subscription) => {
                    controller.clone().consume(subscription, concurrency).await;
                    tracing::warn!("the room event subscription ended; subscribing again");
                }
                Err(error) => tracing::warn!(%error, "subscribing to the room events"),
            },
            Err(error) => tracing::warn!(%error, "connecting to NATS"),
        }
        tokio::time::sleep(NATS_RETRY).await;
    }
}

/// Reads of the node's `/about` at startup, 5 s apart, before the controller gives up.
const GENESIS_ABOUT_ATTEMPTS: u32 = 60;

/// How long a shutdown waits for mints in flight: under the pod's termination grace period.
const MINT_DRAIN: Duration = Duration::from_secs(10);

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).expect("installing the SIGINT handler");
    let mut term = signal(SignalKind::terminate()).expect("installing the SIGTERM handler");
    tokio::select! {
        _ = interrupt.recv() => tracing::info!("SIGINT received"),
        _ = term.recv() => tracing::info!("SIGTERM received"),
    }
}
