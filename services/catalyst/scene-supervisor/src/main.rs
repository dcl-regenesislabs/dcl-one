//! `catalyst-scene-supervisor`: the scene pod's supervisor process (crate docs in `lib.rs`).

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss
)]

use std::time::Duration;

use clap::Parser;

use catalyst_scene_supervisor::annotations::SceneMeta;
use catalyst_scene_supervisor::config::Cli;
use catalyst_scene_supervisor::engine::Paths;
use catalyst_scene_supervisor::metrics::{self, Readiness};
use catalyst_scene_supervisor::mint::{MintClient, Policy};
use catalyst_scene_supervisor::supervisor::Throttles;
use catalyst_scene_supervisor::telemetry::otlp::Exporter;
use catalyst_scene_supervisor::{Setup, exit, run, telemetry};

/// Exports end before the legacy metric queue's 10 s deadline would.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(8);

#[tokio::main]
async fn main() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("catalyst_scene_supervisor=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .json()
        .init();
    let code = match setup().await {
        Ok(setup) => run(setup, shutdown_signal()).await,
        Err(e) => {
            tracing::error!(error = %e, "scene supervisor setup failed");
            exit::SETUP
        }
    };
    std::process::exit(code);
}

async fn setup() -> anyhow::Result<Setup> {
    let cli = Cli::parse();
    cli.check()?;
    let meta = SceneMeta::load(&cli.annotations)?;
    let handle = metrics::install()?;
    let readiness = Readiness::default();
    let listener = metrics::bind(cli.bind).await?;
    tokio::spawn({
        let readiness = readiness.clone();
        async move {
            if let Err(e) = metrics::serve(listener, handle, readiness).await {
                tracing::error!(error = %e, "the health listener stopped");
                std::process::exit(exit::SETUP);
            }
        }
    });
    let exporter = match &cli.otlp_endpoint {
        Some(endpoint) => Some(Exporter::new(
            endpoint,
            cli.telemetry_token_path.clone(),
            EXPORT_TIMEOUT,
        )?),
        None => {
            tracing::info!("scene telemetry export disabled (OTEL_EXPORTER_OTLP_ENDPOINT not set)");
            None
        }
    };
    tracing::info!(
        scene = %meta.entity_hash,
        execution = %meta.execution_id,
        realm = %meta.realm,
        "supervising scene"
    );
    Ok(Setup {
        paths: Paths {
            starts: cli.starts_path.clone(),
            ..Paths::in_dir(&cli.control_dir)
        },
        mint: MintClient::new(
            cli.mint_url.clone(),
            cli.mint_token_path.clone(),
            Policy::default(),
        )?,
        telemetry: telemetry::Config {
            exporter,
            limits: cli.limits(),
            timings: telemetry::Timings::default(),
            service_name: cli.service_name.clone(),
            instance_id: cli.instance_id(),
            environment: cli.deployment_environment().to_owned(),
        },
        throttles: Throttles::default(),
        readiness,
        meta,
    })
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut interrupt), Ok(mut term)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        tracing::error!("installing signal handlers");
        return std::future::pending().await;
    };
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = term.recv() => {}
    }
}
