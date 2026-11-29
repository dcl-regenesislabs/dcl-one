//! The supervisor's Prometheus series and its `/metrics`, `/health/live`, `/health/started`
//! and `/health/ready` listener. Started means the control FIFOs exist, so the engine container
//! may start (the sidecar's startup probe). Ready means the current engine reported `scene-live`. The `telemetry_*` and
//! `scene_stats_snapshots_rejected_total` series keep the legacy server's names.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::StatusCode;
use dcl_metrics::{
    CounterFamily, Descriptor, GaugeFamily, PrometheusBuilder, PrometheusHandle, Registry, Unit,
};

const MINT_RESPONSES: CounterFamily<2> = CounterFamily::new(
    "scene_supervisor_mint_responses_total",
    "Mint endpoint answers by purpose and outcome.",
    Some(Unit::Count),
    &["purpose", "outcome"],
);
const ENGINE_CONNECTIONS: CounterFamily<0> = CounterFamily::new(
    "scene_supervisor_engine_connections_total",
    "Engine incarnations that opened the control channel.",
    Some(Unit::Count),
    &[],
);
const ENGINE_LINES_DROPPED: CounterFamily<1> = CounterFamily::new(
    "scene_supervisor_engine_lines_dropped_total",
    "Engine stdout lines dropped by reason.",
    Some(Unit::Count),
    &["reason"],
);
const COMMANDS_DROPPED: CounterFamily<0> = CounterFamily::new(
    "scene_supervisor_commands_dropped_total",
    "Commands not written because the engine was gone or not reading.",
    Some(Unit::Count),
    &[],
);
const ENGINE_LOGS_SUPPRESSED: CounterFamily<1> = CounterFamily::new(
    "scene_supervisor_engine_logs_suppressed_total",
    "Supervisor log lines about engine output left out over the per-minute bound, by site.",
    Some(Unit::Count),
    &["site"],
);
const READY: GaugeFamily<0> = GaugeFamily::new(
    "scene_supervisor_scene_ready",
    "1 while the current engine has the scene live.",
    None,
    &[],
);
const LOGS_DROPPED: CounterFamily<1> = CounterFamily::new(
    "telemetry_logs_dropped_total",
    "Scene log lines not exported, by reason.",
    Some(Unit::Count),
    &["reason"],
);
const EXPORT_FAILURES: CounterFamily<1> = CounterFamily::new(
    "telemetry_export_failures_total",
    "Failed OTLP export batches by signal.",
    Some(Unit::Count),
    &["signal"],
);
const METRIC_FIELDS_DROPPED: CounterFamily<1> = CounterFamily::new(
    "telemetry_metric_fields_dropped_total",
    "Scene stats fields not exported, by reason.",
    Some(Unit::Count),
    &["reason"],
);
const METRIC_SNAPSHOTS_DROPPED: CounterFamily<1> = CounterFamily::new(
    "telemetry_metric_snapshots_dropped_total",
    "Scene stats snapshots not exported, by reason.",
    Some(Unit::Count),
    &["reason"],
);
const STATS_REJECTED: CounterFamily<1> = CounterFamily::new(
    "scene_stats_snapshots_rejected_total",
    "Scene stats snapshots refused by the sanitizer, by reason.",
    Some(Unit::Count),
    &["reason"],
);

const FAMILIES: &[Descriptor] = &[
    MINT_RESPONSES.descriptor,
    ENGINE_CONNECTIONS.descriptor,
    ENGINE_LINES_DROPPED.descriptor,
    COMMANDS_DROPPED.descriptor,
    ENGINE_LOGS_SUPPRESSED.descriptor,
    READY.descriptor,
    LOGS_DROPPED.descriptor,
    EXPORT_FAILURES.descriptor,
    METRIC_FIELDS_DROPPED.descriptor,
    METRIC_SNAPSHOTS_DROPPED.descriptor,
    STATS_REJECTED.descriptor,
];

pub fn mint_response(purpose: &'static str, outcome: &'static str) {
    MINT_RESPONSES.handle([purpose, outcome]).increment(1);
}

pub fn engine_connected() {
    ENGINE_CONNECTIONS.handle([]).increment(1);
}

pub fn engine_line_dropped(reason: &'static str) {
    ENGINE_LINES_DROPPED.handle([reason]).increment(1);
}

pub fn command_dropped() {
    COMMANDS_DROPPED.handle([]).increment(1);
}

pub fn engine_log_suppressed(site: &'static str) {
    ENGINE_LOGS_SUPPRESSED.handle([site]).increment(1);
}

pub fn logs_dropped(reason: &'static str, count: u64) {
    LOGS_DROPPED.handle([reason]).increment(count);
}

pub fn export_failed(signal: &'static str) {
    EXPORT_FAILURES.handle([signal]).increment(1);
}

pub fn metric_field_dropped(reason: &'static str) {
    METRIC_FIELDS_DROPPED.handle([reason]).increment(1);
}

pub fn metric_snapshots_dropped(reason: &'static str, count: u64) {
    METRIC_SNAPSHOTS_DROPPED.handle([reason]).increment(count);
}

pub fn stats_rejected(reason: &'static str) {
    STATS_REJECTED.handle([reason]).increment(1);
}

/// A control loop that has not beaten for this long is not alive; it beats every
/// [`HEARTBEAT`].
pub const LIVENESS_STALE: std::time::Duration = std::time::Duration::from_secs(30);
pub const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(5);

/// The liveness, startup and readiness answers, and the readiness gauge.
#[derive(Clone, Default)]
pub struct Readiness {
    ready: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    beat: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}

impl Readiness {
    /// The control loop is turning.
    pub fn beat(&self) {
        *self
            .beat
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::time::Instant::now());
    }

    /// Alive unless the control loop has beaten and then stopped for [`LIVENESS_STALE`].
    pub fn alive(&self) -> bool {
        self.beat
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none_or(|at| at.elapsed() < LIVENESS_STALE)
    }

    pub fn set(&self, ready: bool) {
        self.ready.store(ready, Ordering::Release);
        READY.handle([]).set(if ready { 1.0 } else { 0.0 });
    }

    pub fn get(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// The control FIFOs exist.
    pub fn set_started(&self) {
        self.started.store(true, Ordering::Release);
    }

    pub fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
}

/// A recorder with the supervisor's series, for `dcl_metrics::with_local_recorder`.
#[cfg(test)]
pub(crate) fn test_recorder() -> dcl_metrics::PrometheusRecorder {
    Registry::new(&[FAMILIES])
        .and_then(|registry| registry.build_recorder(PrometheusBuilder::new()))
        .expect("the supervisor's series register")
}

/// Installs the process recorder once at startup.
pub fn install() -> anyhow::Result<PrometheusHandle> {
    let handle = Registry::new(&[FAMILIES])?.install(PrometheusBuilder::new())?;
    READY.handle([]).set(0.0);
    Ok(handle)
}

pub fn router(handle: PrometheusHandle, readiness: Readiness) -> axum::Router {
    use axum::routing::get;
    axum::Router::new()
        .route("/metrics", get(move || dcl_metrics::render(handle.clone())))
        .route("/health/live", {
            let readiness = readiness.clone();
            get(move || {
                let alive = readiness.alive();
                async move {
                    if alive {
                        (StatusCode::OK, "alive")
                    } else {
                        (StatusCode::SERVICE_UNAVAILABLE, "control loop stalled")
                    }
                }
            })
        })
        .route("/health/started", {
            let readiness = readiness.clone();
            get(move || {
                let started = readiness.started();
                async move {
                    if started {
                        (StatusCode::OK, "started")
                    } else {
                        (StatusCode::SERVICE_UNAVAILABLE, "control FIFOs not ready")
                    }
                }
            })
        })
        .route(
            "/health/ready",
            get(move || {
                let ready = readiness.get();
                async move {
                    if ready {
                        (StatusCode::OK, "ready")
                    } else {
                        (StatusCode::SERVICE_UNAVAILABLE, "scene not live")
                    }
                }
            }),
        )
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    handle: PrometheusHandle,
    readiness: Readiness,
) -> anyhow::Result<()> {
    tokio::spawn(dcl_metrics::upkeep(handle.clone()));
    axum::serve(listener, router(handle, readiness)).await?;
    Ok(())
}

pub async fn bind(bind: SocketAddr) -> anyhow::Result<tokio::net::TcpListener> {
    tokio::net::TcpListener::bind(bind)
        .await
        .map_err(|e| anyhow::anyhow!("binding SCENE_SUPERVISOR_BIND {bind}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    async fn get(app: &axum::Router, path: &str) -> (StatusCode, String) {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::get(path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn readiness_follows_the_scene_and_series_render() {
        let recorder = test_recorder();
        let handle = recorder.handle();
        let readiness = Readiness::default();
        dcl_metrics::with_local_recorder(&recorder, || {
            mint_response("initial", "ok");
            logs_dropped("rate_limit", 2);
            readiness.set(true);
        });
        let app = router(handle, readiness.clone());
        assert_eq!(get(&app, "/health/ready").await.0, StatusCode::OK);
        let (_, text) = get(&app, "/metrics").await;
        assert!(
            text.contains(
                r#"scene_supervisor_mint_responses_total{purpose="initial",outcome="ok"} 1"#
            ),
            "{text}"
        );
        assert!(
            text.contains(r#"telemetry_logs_dropped_total{reason="rate_limit"} 2"#),
            "{text}"
        );
        assert_eq!(
            get(&app, "/health/started").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        readiness.set_started();
        assert_eq!(get(&app, "/health/started").await.0, StatusCode::OK);
        assert_eq!(get(&app, "/health/live").await.0, StatusCode::OK);
        *readiness.beat.lock().unwrap() =
            std::time::Instant::now().checked_sub(LIVENESS_STALE + LIVENESS_STALE);
        assert_eq!(
            get(&app, "/health/live").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        readiness.beat();
        assert_eq!(get(&app, "/health/live").await.0, StatusCode::OK);
        readiness.ready.store(false, Ordering::Release);
        assert_eq!(
            get(&app, "/health/ready").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
