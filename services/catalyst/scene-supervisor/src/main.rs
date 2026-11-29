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
    // installed first: as PID 1 the process would otherwise ignore SIGTERM until they are
    let signals = shutdown_signals();
    let (listener_failed, failed) = tokio::sync::oneshot::channel();
    let code = match setup(listener_failed).await {
        Ok(setup) => run(setup, shutdown(signals, failed)).await,
        Err(e) => {
            tracing::error!(error = %e, "scene supervisor setup failed");
            exit::SETUP
        }
    };
    std::process::exit(code);
}

async fn setup(listener_failed: tokio::sync::oneshot::Sender<()>) -> anyhow::Result<Setup> {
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
                // ends the run through its drain and telemetry flush
                let _ = listener_failed.send(());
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

type Signals = Option<(tokio::signal::unix::Signal, tokio::signal::unix::Signal)>;

fn shutdown_signals() -> Signals {
    use tokio::signal::unix::{SignalKind, signal};
    match (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) {
        (Ok(interrupt), Ok(term)) => Some((interrupt, term)),
        _ => {
            tracing::error!("installing signal handlers");
            None
        }
    }
}

/// SIGTERM or SIGINT, or the health listener failing; resolves to the exit code.
async fn shutdown(signals: Signals, listener_failed: tokio::sync::oneshot::Receiver<()>) -> i32 {
    let Some((mut interrupt, mut term)) = signals else {
        return exit::SETUP;
    };
    tokio::select! {
        _ = interrupt.recv() => exit::TERMINATED,
        _ = term.recv() => exit::TERMINATED,
        Ok(()) = listener_failed => exit::SETUP,
    }
}
