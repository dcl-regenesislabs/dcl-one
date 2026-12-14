//! The routes, and the health routes on their own listener. Every signed route names its
//! scene in the path, `/v1/realms/{realm}/scenes/{parcel}/...`, so the signature covers it. Each
//! verifies the request for its operation, limits the caller, resolves the scene and checks
//! access, and only then queries the store under the scope it authorized. Query parameters only
//! filter and position inside that scope. Every answer is `Cache-Control: private, no-store`,
//! and every error, unknown routes and methods included, is `{"error": reason}`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{FromRequestParts, OriginalUri, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use catalyst_shared::limits::{RateLimitDecision, RateLimiter};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::access::{Access, Grant};
use crate::auth::{Caller, Operation, Verifiers, verify};
use crate::cursor::SearchCursor;
use crate::error::ApiError;
use crate::queries::{self, LogFilters, LogRow, MetricKind, Order, Series};
use crate::range::{self, Range, iso_ms};
use crate::scene::SceneTarget;
use crate::store::{Store, StoreError};
use crate::tail::{TailSettings, Tails};

/// The scene every signed route sits under.
pub const SCENE_ROUTE: &str = "/v1/realms/{realm}/scenes/{parcel}";
/// Rows of one logs page at most.
pub const MAX_PAGE: u32 = 1000;
pub const DEFAULT_PAGE: u32 = 100;
/// Characters of a message returned; a longer one is cut and marked `truncated`.
pub const MAX_MESSAGE_CHARS: u32 = 8192;
/// Buckets of one metric series at most.
pub const MAX_BUCKETS: i64 = 1500;
/// About this many buckets when no step is given.
const DEFAULT_BUCKETS: i64 = 300;
const MIN_STEP: i64 = 10;
const MAX_STEP: i64 = 86_400;
const MAX_EXECUTIONS: u32 = 1000;
const MAX_METRICS: u32 = 1000;
/// `q` length in characters: under 3 the store's trigram index cannot narrow the scan.
const MIN_QUERY_CHARS: usize = 3;
const MAX_QUERY_CHARS: usize = 256;
/// Requests one address may have running on this process at once (a tail counts while it
/// starts, not while it follows).
pub const MAX_IN_FLIGHT_PER_ADDRESS: usize = 2;
const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// How long a readiness answer is reused.
const READY_TTL: Duration = Duration::from_secs(5);

pub const LEVELS: [&str; 4] = ["debug", "info", "warn", "error"];
pub const SOURCES: [&str; 3] = ["scene", "engine", "stderr"];

/// The requests each address has running.
#[derive(Default)]
pub struct InFlight {
    counts: Arc<Mutex<HashMap<String, usize>>>,
}

/// One running request; dropping it frees the slot.
#[derive(Debug)]
pub struct InFlightGuard {
    address: String,
    counts: Arc<Mutex<HashMap<String, usize>>>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut counts = self.counts.lock();
        if let Some(n) = counts.get_mut(&self.address) {
            *n -= 1;
            if *n == 0 {
                counts.remove(&self.address);
            }
        }
    }
}

impl InFlight {
    pub fn enter(&self, address: &str) -> Result<InFlightGuard, ApiError> {
        let mut counts = self.counts.lock();
        let n = counts.entry(address.to_owned()).or_insert(0);
        if *n >= MAX_IN_FLIGHT_PER_ADDRESS {
            return Err(ApiError::too_many(
                "Too many requests running for this address; wait for one to finish",
                1,
            ));
        }
        *n += 1;
        Ok(InFlightGuard {
            address: address.to_owned(),
            counts: self.counts.clone(),
        })
    }
}

pub struct AppState {
    pub verifiers: Verifiers,
    pub access: Access,
    pub store: Store,
    pub metrics_service: Option<String>,
    pub tail: TailSettings,
    pub tails: Tails,
    limiter: RateLimiter,
    in_flight: InFlight,
    ready: Mutex<Option<(Instant, bool)>>,
    stopping: watch::Sender<bool>,
}

/// An admitted request: who asked, what it may read, and its in-flight slot.
pub struct Admitted {
    pub caller: Caller,
    pub target: SceneTarget,
    pub grant: Grant,
    pub key: String,
    pub in_flight: InFlightGuard,
}

impl AppState {
    pub fn new(
        verifiers: Verifiers,
        access: Access,
        store: Store,
        metrics_service: Option<String>,
        tail: TailSettings,
        max_tails: usize,
        requests_per_minute: u32,
    ) -> Self {
        Self {
            verifiers,
            access,
            store,
            metrics_service,
            tail,
            tails: Tails::new(max_tails),
            limiter: RateLimiter::new(requests_per_minute.max(1), Duration::from_secs(60)),
            in_flight: InFlight::default(),
            ready: Mutex::new(None),
            stopping: watch::channel(false).0,
        }
    }

    /// Ends every open tail (the process is stopping); the clients resume elsewhere.
    pub fn stop_tails(&self) {
        self.stopping.send_replace(true);
    }

    /// Changes to `true` when the tails must end.
    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.stopping.subscribe()
    }

    fn limit(&self, key: &str) -> Result<(), ApiError> {
        match self.limiter.check(key) {
            RateLimitDecision::Allow => Ok(()),
            RateLimitDecision::Deny => Err(ApiError::too_many("Too many requests", 10)),
        }
    }

    /// Verifies, limits and authorizes a request for the scene its path names.
    pub async fn admit(
        &self,
        operation: Operation,
        uri: &OriginalUri,
        headers: &HeaderMap,
        scene: &ScenePath,
    ) -> Result<Admitted, ApiError> {
        if let Some(source) = catalyst_shared::eip1654_budget::current_source() {
            self.limit(&format!("source:{source}"))?;
        }
        let target = SceneTarget::from_path(&scene.realm, &scene.parcel)?;
        let caller = verify(&self.verifiers, operation, &uri.0, headers).await?;
        self.limit(&format!("address:{}", caller.address))?;
        let in_flight = self.in_flight.enter(&caller.address)?;
        let grant = self.access.authorize(&target, &caller.address).await?;
        let key = grant.scene.key();
        Ok(Admitted {
            caller,
            target,
            grant,
            key,
            in_flight,
        })
    }

    fn service(&self) -> Option<&str> {
        self.metrics_service.as_deref()
    }
}

pub type Shared = Arc<AppState>;

pub fn router(state: Shared) -> Router {
    Router::new()
        .route(&format!("{SCENE_ROUTE}/logs"), get(logs))
        .route(&format!("{SCENE_ROUTE}/executions"), get(executions))
        .route(&format!("{SCENE_ROUTE}/metrics"), get(metric_names))
        .route(
            &format!("{SCENE_ROUTE}/metrics/{{metric}}/series"),
            get(metric_series),
        )
        .fallback(|| async { ApiError::not_found("No such route") })
        .method_not_allowed_fallback(|| async {
            ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "Only GET is served")
        })
        .layer(axum::middleware::map_response(no_store))
        .with_state(state)
}

/// Every answer is one wallet's view of a scene: never stored by a cache.
async fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

/// `/health/live` and `/health/ready`, served on their own listener
/// (`SCENE_INSIGHTS_HEALTH_BIND`), so the API port can stay open to the gateway alone.
pub fn health_router(state: Shared) -> Router {
    Router::new()
        .route(
            "/health/live",
            get(|| async { Json(json!({ "status": "ok" })) }),
        )
        .route("/health/ready", get(ready))
        .with_state(state)
}

/// [`router`] behind the client-source scope the contract-wallet budget and the request limit
/// key on, served with the peer address.
pub fn app(
    state: Shared,
    trusted_proxies: Vec<ipnet::IpNet>,
) -> axum::extract::connect_info::IntoMakeServiceWithConnectInfo<Router, SocketAddr> {
    catalyst_shared::eip1654_budget::scope_client_source(router(state), trusted_proxies)
        .into_make_service_with_connect_info::<SocketAddr>()
}

/// The scene a route names: `realm` and `parcel` as the path has them.
#[derive(Debug, Clone)]
pub struct ScenePath {
    pub realm: String,
    pub parcel: String,
    /// The metric of `.../metrics/{metric}/series`.
    pub metric: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for ScenePath {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Path(mut segments) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|e| ApiError::bad_request(e.body_text()))?;
        let mut take = |name: &str| segments.remove(name);
        Ok(Self {
            realm: take("realm").unwrap_or_default(),
            parcel: take("parcel").unwrap_or_default(),
            metric: take("metric"),
        })
    }
}

/// The query string, its rejections answered as `{"error"}`.
#[derive(Debug, Clone, Default)]
pub struct Params(pub HashMap<String, String>);

impl<S: Send + Sync> FromRequestParts<S> for Params {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Query::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map(|Query(params)| Self(params))
            .map_err(|e| ApiError::bad_request(e.body_text()))
    }
}

pub fn param<'a>(params: &'a Params, name: &str) -> Option<&'a str> {
    params
        .0
        .get(name)
        .map(String::as_str)
        .filter(|v| !v.is_empty())
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The entry the CLI prints: `id` empty when the line has no event id.
pub fn log_entry(row: &LogRow) -> Value {
    let level = LEVELS
        .get(usize::from(row.level))
        .copied()
        .unwrap_or("info");
    let source = if SOURCES.contains(&row.source.as_str()) {
        row.source.as_str()
    } else {
        "unknown"
    };
    json!({
        "id": if row.event_id.is_nil() { String::new() } else { row.event_id.to_string() },
        "timestamp": iso_ms(row.ts_ns.div_euclid(1_000_000)),
        "level": level,
        "source": source,
        "executionId": row.execution_id,
        "entityId": row.entity_id,
        "message": row.message,
        "truncated": row.truncated != 0,
    })
}

/// The logs filters, validated: the same for a page and for the tail.
pub fn log_filters(params: &Params) -> Result<LogFilters, ApiError> {
    let min_level = param(params, "level")
        .map(|raw| {
            let level = raw.trim().to_lowercase();
            LEVELS
                .iter()
                .position(|l| *l == level)
                .and_then(|i| u8::try_from(i).ok())
                .ok_or_else(|| ApiError::bad_request("level must be debug, info, warn or error"))
        })
        .transpose()?;
    let mut sources = Vec::new();
    if let Some(raw) = param(params, "source") {
        for source in raw.split(',').map(|s| s.trim().to_lowercase()) {
            if !SOURCES.contains(&source.as_str()) {
                return Err(ApiError::bad_request(
                    "source must be a comma-separated list of scene, engine, stderr",
                ));
            }
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
    }
    let execution = param(params, "execution")
        .map(|raw| {
            let ok = (1..=128).contains(&raw.len())
                && raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b));
            ok.then(|| raw.to_owned())
                .ok_or_else(|| ApiError::bad_request("Invalid execution"))
        })
        .transpose()?;
    let text = param(params, "q")
        .map(|raw| {
            (MIN_QUERY_CHARS..=MAX_QUERY_CHARS)
                .contains(&raw.chars().count())
                .then(|| raw.to_owned())
                .ok_or_else(|| ApiError::bad_request("q must be 3 to 256 characters"))
        })
        .transpose()?;
    Ok(LogFilters {
        min_level,
        sources,
        execution,
        text,
    })
}

/// `limit`: 1 or more, capped at [`MAX_PAGE`].
pub fn page_limit(params: &Params) -> Result<u32, ApiError> {
    match param(params, "limit") {
        None => Ok(DEFAULT_PAGE),
        Some(raw) => raw
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|n| *n >= 1)
            .map(|n| u32::try_from(n.min(u64::from(MAX_PAGE))).unwrap_or(MAX_PAGE))
            .ok_or_else(|| ApiError::bad_request("limit must be a positive integer")),
    }
}

/// Whether the client asked for the live tail (`Accept: text/event-stream`).
fn wants_event_stream(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|range| {
            range
                .split(';')
                .next()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("text/event-stream"))
        })
}

/// `GET .../logs`: a page of matching lines (`application/json`), or the live tail
/// (`text/event-stream`, see [`crate::tail`]).
async fn logs(
    State(state): State<Shared>,
    uri: OriginalUri,
    headers: HeaderMap,
    scene: ScenePath,
    params: Params,
) -> Result<Response, ApiError> {
    let admitted = state
        .admit(Operation::LogsRead, &uri, &headers, &scene)
        .await?;
    if wants_event_stream(&headers) {
        return crate::tail::tail(state, admitted, &headers, &params).await;
    }
    let now = now_ms();
    let range = range::resolve(param(&params, "from"), param(&params, "to"), HOUR, now)?;
    let filters = log_filters(&params)?;
    let limit = page_limit(&params)?;
    let order = match param(&params, "order") {
        None | Some("desc") => Order::Desc,
        Some("asc") => Order::Asc,
        Some(_) => return Err(ApiError::bad_request("order must be asc or desc")),
    };
    let cursor = param(&params, "cursor")
        .map(|raw| SearchCursor::decode(raw).ok_or_else(|| ApiError::bad_request("Invalid cursor")))
        .transpose()?;
    let scope = admitted.grant.scope(&admitted.key);
    let (limit, mut rows) = log_page(&state.store, limit, |n| {
        queries::search_logs(
            scope,
            range,
            &filters,
            order,
            cursor,
            n + 1,
            MAX_MESSAGE_CHARS,
        )
    })
    .await?;
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next = more
        .then(|| rows.last().map(|r| r.search_cursor().encode()))
        .flatten();
    Ok(Json(json!({
        "sceneKey": admitted.key,
        "logs": rows.iter().map(log_entry).collect::<Vec<_>>(),
        "nextCursor": next,
        "retentionStart": iso_ms(range::retention_start_ms(now)),
    }))
    .into_response())
}

/// The rows of `query(limit)`. A result over the store's size cap is asked again with a tenth
/// of the rows, down to one: a shorter log page with a cursor is still a page, and a shorter
/// replay replays fewer lines. Answers the limit the rows were read with.
pub async fn log_page<F>(
    store: &Store,
    mut limit: u32,
    query: F,
) -> Result<(u32, Vec<LogRow>), ApiError>
where
    F: Fn(u32) -> queries::Query,
{
    loop {
        match store.rows(&query(limit)).await {
            Ok(rows) => return Ok((limit, rows)),
            Err(StoreError::TooLarge) if limit > 1 => limit = (limit / 10).max(1),
            Err(error) => return Err(error.into()),
        }
    }
}

async fn executions(
    State(state): State<Shared>,
    uri: OriginalUri,
    headers: HeaderMap,
    scene: ScenePath,
    params: Params,
) -> Result<Response, ApiError> {
    let admitted = state
        .admit(Operation::ExecutionsRead, &uri, &headers, &scene)
        .await?;
    let now = now_ms();
    let range = range::resolve(param(&params, "from"), param(&params, "to"), DAY, now)?;
    let mut rows: Vec<queries::ExecutionRow> = state
        .store
        .rows(&queries::executions(
            admitted.grant.scope(&admitted.key),
            range,
            state.service(),
            MAX_EXECUTIONS + 1,
        ))
        .await?;
    let truncated = rows.len() > MAX_EXECUTIONS as usize;
    rows.truncate(MAX_EXECUTIONS as usize);
    let executions: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "executionId": r.execution_id,
                "entityId": r.entity_id,
                "firstSeen": iso_ms(r.first_ns.div_euclid(1_000_000)),
                "lastSeen": iso_ms(r.last_ns.div_euclid(1_000_000)),
                "instanceId": r.instance_id,
                "logLines": r.lines,
            })
        })
        .collect();
    Ok(Json(json!({
        "sceneKey": admitted.key,
        "executions": executions,
        "truncated": truncated,
        "retentionStart": iso_ms(range::retention_start_ms(now)),
    }))
    .into_response())
}

async fn metric_names(
    State(state): State<Shared>,
    uri: OriginalUri,
    headers: HeaderMap,
    scene: ScenePath,
    params: Params,
) -> Result<Response, ApiError> {
    let admitted = state
        .admit(Operation::MetricsRead, &uri, &headers, &scene)
        .await?;
    let range = range::resolve(param(&params, "from"), param(&params, "to"), DAY, now_ms())?;
    let mut rows: Vec<queries::MetricNameRow> = state
        .store
        .rows(&queries::metric_names(
            admitted.grant.scope(&admitted.key),
            range,
            state.service(),
            MAX_METRICS + 1,
        ))
        .await?;
    let truncated = rows.len() > MAX_METRICS as usize;
    rows.truncate(MAX_METRICS as usize);
    Ok(Json(json!({
        "sceneKey": admitted.key,
        "from": range.from_iso(),
        "to": range.to_iso(),
        "metrics": rows.iter().map(|r| json!({"name": r.name, "type": r.kind, "unit": r.unit})).collect::<Vec<_>>(),
        "truncated": truncated,
    }))
    .into_response())
}

/// A metric name as the CLI sends it: `dcl.scene.<group>.<field>`.
pub fn is_metric_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("dcl.scene.") else {
        return false;
    };
    let mut parts = rest.split('.');
    let part_ok = |p: Option<&str>| {
        p.is_some_and(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
    };
    part_ok(parts.next()) && part_ok(parts.next()) && parts.next().is_none()
}

/// The bucket width: `step` (10 to 86400 s), else about [`DEFAULT_BUCKETS`] buckets over the
/// range; refused when the range holds more than [`MAX_BUCKETS`].
pub fn series_step(params: &Params, range: Range) -> Result<i64, ApiError> {
    let span_s = (range.to_ms - range.from_ms).div_euclid(1000).max(1);
    let step = match param(params, "step") {
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|s| (MIN_STEP..=MAX_STEP).contains(s))
            .ok_or_else(|| ApiError::bad_request("step must be an integer from 10 to 86400"))?,
        None => ((span_s + DEFAULT_BUCKETS - 1) / DEFAULT_BUCKETS).clamp(MIN_STEP, MAX_STEP),
    };
    let buckets = range.to_ms.div_euclid(1000).div_euclid(step)
        - range.from_ms.div_euclid(1000).div_euclid(step)
        + 1;
    if buckets > MAX_BUCKETS {
        return Err(ApiError::bad_request(format!(
            "The range holds {buckets} buckets of {step}s, over the {MAX_BUCKETS} limit; increase step"
        )));
    }
    Ok(step)
}

/// The series' points, one per bucket of the range, `null` where nothing was stored.
pub fn series_points(
    kind: MetricKind,
    rows: &[queries::BucketRow],
    range: Range,
    step: i64,
) -> Vec<Value> {
    let by_bucket: HashMap<i64, &queries::BucketRow> = rows.iter().map(|r| (r.bucket, r)).collect();
    let first = range.from_ms.div_euclid(1000).div_euclid(step);
    let last = range.to_ms.div_euclid(1000).div_euclid(step);
    (first..=last)
        .map(|bucket| {
            let t = iso_ms(bucket * step * 1000);
            let row = by_bucket.get(&bucket);
            let a = row.and_then(|r| r.a).filter(|v| v.is_finite());
            match kind {
                MetricKind::Gauge => {
                    let b = row.and_then(|r| r.b).filter(|v| v.is_finite());
                    json!({ "t": t, "avg": a, "max": b })
                }
                MetricKind::Sum => {
                    #[expect(clippy::cast_precision_loss, reason = "a step is at most 86400")]
                    let rate = a.map(|sum| sum / step as f64);
                    json!({ "t": t, "sum": a, "rate": rate })
                }
            }
        })
        .collect()
}

async fn metric_series(
    State(state): State<Shared>,
    uri: OriginalUri,
    headers: HeaderMap,
    scene: ScenePath,
    params: Params,
) -> Result<Response, ApiError> {
    let admitted = state
        .admit(Operation::MetricsRead, &uri, &headers, &scene)
        .await?;
    let metric = scene.metric.clone().unwrap_or_default();
    if !is_metric_name(&metric) {
        return Err(ApiError::bad_request(
            "metric must be dcl.scene.<group>.<field> (lowercase letters, digits and _)",
        ));
    }
    let range = range::resolve(param(&params, "from"), param(&params, "to"), HOUR, now_ms())?;
    let step = series_step(&params, range)?;
    let execution = log_filters(&Params(HashMap::from_iter(
        param(&params, "execution").map(|e| ("execution".to_owned(), e.to_owned())),
    )))?
    .execution;
    let key = admitted.key.clone();
    let scope = admitted.grant.scope(&key);
    let step_s = u32::try_from(step).unwrap_or(u32::MAX);
    let mut found = None;
    for kind in [MetricKind::Gauge, MetricKind::Sum] {
        let series = Series {
            kind,
            metric: &metric,
            range,
            step_s,
            execution: execution.as_deref(),
            service: state.service(),
            max_buckets: u32::try_from(MAX_BUCKETS + 1).unwrap_or(u32::MAX),
        };
        let rows: Vec<queries::BucketRow> = state
            .store
            .rows(&queries::metric_series(scope, &series))
            .await?;
        if !rows.is_empty() {
            found = Some((kind, rows));
            break;
        }
    }
    let mut body = json!({
        "sceneKey": key,
        "metric": metric,
        "type": Value::Null,
        "unit": "",
        "stepSeconds": step,
        "from": range.from_iso(),
        "to": range.to_iso(),
        "points": [],
    });
    if let Some((kind, rows)) = found {
        let unit = rows
            .iter()
            .find(|r| !r.unit.is_empty())
            .map(|r| r.unit.clone())
            .unwrap_or_default();
        body["points"] = Value::Array(series_points(kind, &rows, range, step));
        body["type"] = json!(match kind {
            MetricKind::Gauge => "gauge",
            MetricKind::Sum => "sum",
        });
        if kind == MetricKind::Sum {
            body["rateUnit"] = json!(format!("{}/s", if unit.is_empty() { "1" } else { &unit }));
        }
        body["unit"] = json!(unit);
    }
    Ok(Json(body).into_response())
}

/// Ready while the store answers the reader and the node answers the access checks.
async fn ready(State(state): State<Shared>) -> Response {
    let cached = *state.ready.lock();
    let ok = match cached {
        Some((at, ok)) if at.elapsed() < READY_TTL => ok,
        _ => {
            let (store, node) = tokio::join!(state.store.ping(), state.access.probe());
            let ok = store && node;
            *state.ready.lock() = Some((Instant::now(), ok));
            ok
        }
    };
    if ok {
        Json(json!({ "status": "ok" })).into_response()
    } else {
        ApiError::unavailable("The telemetry store or the node is unreachable", 5).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_runs_at_most_two_requests_at_once() {
        let in_flight = InFlight::default();
        let first = in_flight.enter("0xa").unwrap();
        let _second = in_flight.enter("0xa").unwrap();
        let refused = in_flight.enter("0xa").unwrap_err();
        assert_eq!(
            (refused.status.as_u16(), refused.retry_after),
            (429, Some(1))
        );
        assert!(in_flight.enter("0xb").is_ok());
        drop(first);
        assert!(in_flight.enter("0xa").is_ok());
    }

    #[test]
    fn the_tail_is_the_event_stream_representation() {
        let accept = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::ACCEPT, value.parse().unwrap());
            wants_event_stream(&headers)
        };
        assert!(accept("text/event-stream"));
        assert!(accept(
            "application/json;q=0.5, Text/Event-Stream; charset=utf-8"
        ));
        assert!(!accept("application/json"));
        assert!(!accept("*/*"));
        assert!(!wants_event_stream(&HeaderMap::new()));
    }
}
