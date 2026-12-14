//! The controller's series, recorded through `dcl-metrics`:
//!
//! - `multiplayer_room_events_total{outcome}`: `handled`, `ignored`, `refused` (a scene
//!   not hosted, without a cluster read), `malformed`, `dropped` (every handler busy), `pending_full` (a room not queued; the occupied list
//!   retries it);
//! - `multiplayer_starts_total{outcome}`: `created`, `exists`, `terminating`, `error`,
//!   and each guard's refusal;
//! - `multiplayer_stops_total{reason}`: `empty`, `superseded`, `completed`, `failed`
//!   (a failed or stuck pod deleted after its cooldown), `malformed`, `stale_room` (a Genesis
//!   room named with a realm name the gatekeeper confirms the node no longer has), `misplaced`,
//!   and each realm refusal;
//! - `multiplayer_mints_total{kind,outcome}`: one per kind asked, `ok` or `fail`;
//! - `multiplayer_mint_refusals_total{error}`: the contract's error codes;
//! - `multiplayer_reconcile_total{outcome}`: `ok` or `error`;
//! - `multiplayer_token_reviews_total{source}`: mint tokens resolved by `review` or
//!   `cache`;
//! - `multiplayer_upstream_failures_total{kind}`: reads that failed: `roster`, `content`,
//!   `occupied`, `adapter`, `adapter_refused`; a steady rate is a pod that cannot stop or join.
//!   `realm_mismatch` counts each Genesis room the gatekeeper names with another realm name than
//!   this controller read from `/about`: while it rises no Genesis room is started;
//! - `multiplayer_scene_pods`: the managed pods seen by the last pass;
//! - `multiplayer_occupied_failures_total`: pods found failed or stuck while their room
//!   had players (or its roster could not be read), counted by the replica that stamped
//!   `failed-at`; each is replaced after the cooldown;
//! - `multiplayer_failing_occupied_scenes`: scenes with players whose pod is in
//!   `CrashLoopBackOff` or is stamped `failed-at` and cooling down, as of the last pass. It drops
//!   while a replacement or a restarted container briefly runs, so alert on
//!   `max_over_time(...[15m]) > 0`, or on the failure counter's `increase`.
//!
//! [`serve`] answers `/metrics`, `/health/live` and `/health/ready` (ready after a pass).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use dcl_metrics::{
    CounterFamily, Descriptor, GaugeFamily, PrometheusBuilder, PrometheusHandle, Registry, Unit,
};

const EVENTS: CounterFamily<1> = CounterFamily::new(
    "multiplayer_room_events_total",
    "Room events by outcome.",
    Some(Unit::Count),
    &["outcome"],
);
const STARTS: CounterFamily<1> = CounterFamily::new(
    "multiplayer_starts_total",
    "Scene pod start attempts by outcome.",
    Some(Unit::Count),
    &["outcome"],
);
const STOPS: CounterFamily<1> = CounterFamily::new(
    "multiplayer_stops_total",
    "Scene pods stopped by reason.",
    Some(Unit::Count),
    &["reason"],
);
const MINTS: CounterFamily<2> = CounterFamily::new(
    "multiplayer_mints_total",
    "Credentials minted for scene pods by kind and outcome.",
    Some(Unit::Count),
    &["kind", "outcome"],
);
const REFUSALS: CounterFamily<1> = CounterFamily::new(
    "multiplayer_mint_refusals_total",
    "Mint requests refused by error code.",
    Some(Unit::Count),
    &["error"],
);
const RECONCILE: CounterFamily<1> = CounterFamily::new(
    "multiplayer_reconcile_total",
    "Reconciliation passes by outcome.",
    Some(Unit::Count),
    &["outcome"],
);
const TOKEN_REVIEWS: CounterFamily<1> = CounterFamily::new(
    "multiplayer_token_reviews_total",
    "Mint tokens resolved, by source: `review` (a TokenReview) or `cache`.",
    Some(Unit::Count),
    &["source"],
);
const UPSTREAM_FAILURES: CounterFamily<1> = CounterFamily::new(
    "multiplayer_upstream_failures_total",
    "Gatekeeper and content reads that failed, by kind.",
    Some(Unit::Count),
    &["kind"],
);
const PODS: GaugeFamily<0> = GaugeFamily::new(
    "multiplayer_scene_pods",
    "Managed scene pods seen by the last pass.",
    None,
    &[],
);

const OCCUPIED_FAILURES: CounterFamily<0> = CounterFamily::new(
    "multiplayer_occupied_failures_total",
    "Scene pods that failed while their room had players.",
    Some(Unit::Count),
    &[],
);
const FAILING: GaugeFamily<0> = GaugeFamily::new(
    "multiplayer_failing_occupied_scenes",
    "Scenes with players whose pod is crash looping or awaits replacement after a failure.",
    None,
    &[],
);

const FAMILIES: &[Descriptor] = &[
    EVENTS.descriptor,
    STARTS.descriptor,
    STOPS.descriptor,
    MINTS.descriptor,
    REFUSALS.descriptor,
    RECONCILE.descriptor,
    TOKEN_REVIEWS.descriptor,
    UPSTREAM_FAILURES.descriptor,
    PODS.descriptor,
    OCCUPIED_FAILURES.descriptor,
    FAILING.descriptor,
];

pub fn event(outcome: &'static str) {
    EVENTS.handle([outcome]).increment(1);
}

pub fn start(outcome: &'static str) {
    STARTS.handle([outcome]).increment(1);
}

pub fn stop(reason: &'static str) {
    STOPS.handle([reason]).increment(1);
}

pub fn mint(kind: &'static str, ok: bool) {
    MINTS
        .handle([kind, if ok { "ok" } else { "fail" }])
        .increment(1);
}

pub fn refusal(error: &'static str) {
    REFUSALS.handle([error]).increment(1);
}

pub fn reconcile(ok: bool) {
    RECONCILE
        .handle([if ok { "ok" } else { "error" }])
        .increment(1);
}

pub fn token_review(source: &'static str) {
    TOKEN_REVIEWS.handle([source]).increment(1);
}

/// A gatekeeper or content read that failed: `roster`, `content`, `occupied`, `adapter`,
/// `adapter_refused`, or disagreed on a Genesis room's name: `realm_mismatch`.
pub fn read_failure(kind: &'static str) {
    UPSTREAM_FAILURES.handle([kind]).increment(1);
}

pub fn pods(count: usize) {
    PODS.handle([])
        .set(f64::from(u32::try_from(count).unwrap_or(u32::MAX)));
}

pub fn occupied_failure() {
    OCCUPIED_FAILURES.handle([]).increment(1);
}

pub fn failing(count: usize) {
    FAILING
        .handle([])
        .set(f64::from(u32::try_from(count).unwrap_or(u32::MAX)));
}

pub fn prometheus_builder() -> PrometheusBuilder {
    Registry::new(&[FAMILIES])
        .expect("valid controller descriptors")
        .builder(PrometheusBuilder::new())
        .expect("valid controller buckets")
}

pub fn install() -> anyhow::Result<PrometheusHandle> {
    Registry::new(&[FAMILIES])?.install(PrometheusBuilder::new())
}

/// Ready while a reconciliation pass completed within `stale_after`: a replica that can no
/// longer list its pods (API server unreachable, access lost) turns unready.
#[derive(Clone)]
pub struct Readiness {
    last: Arc<parking_lot::Mutex<Option<tokio::time::Instant>>>,
    stale_after: Duration,
}

impl Readiness {
    pub fn new(stale_after: Duration) -> Self {
        Self {
            last: Arc::default(),
            stale_after,
        }
    }

    /// A pass completed now.
    pub fn set(&self) {
        *self.last.lock() = Some(tokio::time::Instant::now());
    }

    pub fn get(&self) -> bool {
        self.last
            .lock()
            .is_some_and(|at| at.elapsed() <= self.stale_after)
    }
}

pub fn router(handle: PrometheusHandle, ready: Readiness) -> axum::Router {
    use axum::routing::get;
    axum::Router::new()
        .route(
            "/metrics",
            get(move || {
                let handle = handle.clone();
                dcl_metrics::render(handle)
            }),
        )
        .route("/health/live", get(|| async { "alive" }))
        .route(
            "/health/ready",
            get(move || {
                let ready = ready.clone();
                async move {
                    if ready.get() {
                        (StatusCode::OK, "ready")
                    } else {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            "no recent reconciliation pass",
                        )
                    }
                }
            }),
        )
}

pub async fn serve(
    bind: SocketAddr,
    handle: PrometheusHandle,
    ready: Readiness,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .map_err(|e| anyhow::anyhow!("binding MULTIPLAYER_METRICS_BIND {bind}: {e}"))?;
    tracing::info!(%bind, "multiplayer /metrics and /health listening");
    tokio::spawn(dcl_metrics::upkeep(handle.clone()));
    axum::serve(listener, router(handle, ready)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    #[tokio::test(start_paused = true)]
    async fn series_render_and_readiness_follows_the_last_pass() {
        let recorder = prometheus_builder().build_recorder();
        let handle = recorder.handle();
        let ready = Readiness::new(Duration::from_secs(60));
        dcl_metrics::with_local_recorder(&recorder, || {
            start("created");
            mint("storage-delegation", true);
            refusal("not-assigned");
            pods(3);
            failing(2);
            occupied_failure();
        });
        let get = |path: &str| {
            axum::http::Request::get(path)
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let app = router(handle, ready.clone());
        let response = app.clone().oneshot(get("/metrics")).await.unwrap();
        let text = String::from_utf8(
            axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            text.contains(r#"multiplayer_starts_total{outcome="created"} 1"#),
            "{text}"
        );
        assert!(
            text.contains(r#"multiplayer_mints_total{kind="storage-delegation",outcome="ok"} 1"#)
        );
        assert!(text.contains("multiplayer_scene_pods 3"));
        assert!(text.contains("multiplayer_failing_occupied_scenes 2"));
        assert!(text.contains("multiplayer_occupied_failures_total 1"));
        let status = |r: axum::response::Response| r.status();
        assert_eq!(
            status(app.clone().oneshot(get("/health/ready")).await.unwrap()),
            StatusCode::SERVICE_UNAVAILABLE
        );
        ready.set();
        assert_eq!(
            status(app.clone().oneshot(get("/health/ready")).await.unwrap()),
            StatusCode::OK
        );
        tokio::time::advance(Duration::from_secs(61)).await;
        assert_eq!(
            status(app.oneshot(get("/health/ready")).await.unwrap()),
            StatusCode::SERVICE_UNAVAILABLE,
            "a replica whose passes stopped completing turns unready"
        );
    }
}
