//! The scene pod supervisor (`docs/adr/2026-11-28-multiplayer-hosting-pod-per-scene.md`,
//! `docs/comms/multiplayer-hosting-channels.md`). It runs beside the headless engine in each
//! scene pod and is the only container holding the pod's identity tokens:
//!
//! - reads the scene from the pod's annotations ([`annotations`]);
//! - bridges the engine's stdin and stdout through FIFOs on a shared volume ([`engine`]);
//! - on each engine start, mints the room adapter, storage and credits delegations and the Pulse
//!   grant from the controller ([`mint`]) and sends the pod's single `add-scene`; answers the
//!   engine's renewal requests and re-dials the room ([`supervisor`]);
//! - serves readiness (the scene is live) and metrics ([`metrics`]), and maps terminal outcomes
//!   to exit codes ([`exit`]);
//! - exports the scene's logs and stats over OTLP with the legacy record shape and per-scene
//!   log budget ([`telemetry`]).
//!
//! Pod contract: the supervisor starts before the engine (a sidecar whose startup probe is
//! `/health/started`, which answers 200 once the FIFOs exist); the engine container mounts the
//! control volume and runs
//! `exec headless --orchestrated ... <"$SCENE_CONTROL_DIR/ctl.in" >"$SCENE_CONTROL_DIR/ctl.out"`.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss
)]

pub mod annotations;
pub mod config;
pub mod engine;
pub mod exit;
pub mod metrics;
pub mod mint;
pub mod protocol;
pub mod supervisor;
pub mod telemetry;

use std::future::Future;
use std::sync::Arc;

use annotations::SceneMeta;
use engine::{Paths, Starts};
use metrics::Readiness;
use mint::MintClient;
use supervisor::{Supervisor, Throttles};
use telemetry::Telemetry;

/// The client for the mint endpoint and the collector: in-cluster calls that carry a token
/// never go through a proxy or follow a redirect.
pub(crate) fn http_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// Everything [`run`] needs, built by `main` from [`config::Cli`] or by tests.
pub struct Setup {
    pub meta: SceneMeta,
    pub paths: Paths,
    pub mint: MintClient,
    pub telemetry: telemetry::Config,
    pub throttles: Throttles,
    pub readiness: Readiness,
}

/// Creates the FIFOs, starts the bridge and telemetry, and supervises until a terminal
/// outcome or `shutdown`, which resolves to the exit code to end with. Returns the process
/// exit code.
pub async fn run(setup: Setup, shutdown: impl Future<Output = i32>) -> i32 {
    if let Err(e) = setup.paths.create_fifos() {
        tracing::error!(error = %e, "creating the control FIFOs");
        return exit::SETUP;
    }
    // a count that cannot be written would send a stale `engineStart` on every restart
    let starts = Starts::new(setup.paths.starts.clone());
    if let Err(e) = starts.check() {
        tracing::error!(error = %e, path = %setup.paths.starts.display(), "recording engine starts");
        return exit::SETUP;
    }
    // the engine container starts only after this (the startup probe on /health/started), so
    // its first run never finds the FIFOs missing
    setup.readiness.set_started();
    let telemetry = Telemetry::new(&setup.meta, setup.telemetry);
    telemetry.start();
    let (tx, rx) = tokio::sync::mpsc::channel(256);
    engine::spawn(setup.paths.clone(), Arc::new(telemetry.clone()), tx);
    Supervisor {
        meta: setup.meta,
        mint: setup.mint,
        starts,
        telemetry,
        readiness: setup.readiness,
        throttles: setup.throttles,
    }
    .run(rx, shutdown)
    .await
}
