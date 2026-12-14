//! `/auth-api`: the explorer and web sign-in relay. A client posts a signing
//! request, a wallet page recovers it by id and posts the outcome, and the
//! requester polls for it; a signed identity is parked for a device to
//! pick up once. The state lives in `explore_api.auth_requests`,
//! `auth_identities` and `auth_identity_tombstones` with a short TTL (5 min
//! requests, 1 h identities), so every API replica behind the gateway serves
//! the same requests (DATABASE.md "Auth API relay state workload").

use crate::shared::routing::{delete, erase, get, post};
use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequest, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, Duration, NaiveDateTime, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::api::Shared as AppState;
use crate::api::internal_error;
use crate::auth::AuthChain;
use crate::casts;
use crate::shared::auth_relays::{self, RelayClaim};
use crate::shared::client_ip::{
    client_ip, is_internal, is_trusted_proxy, normalize_ip, single_real_ip, source_key,
};

mod accounts;
pub use accounts::FAMILIES;
mod contract_checks;
mod identities;
mod socket;
pub use socket::SOCKET_FAMILIES;
pub(crate) use socket::{SocketBindings, router as socket_router};
mod validation;

pub(crate) use accounts::MagicDeletion;
pub use contract_checks::ContractChecks;
use contract_checks::{Budgeted, Offline, Spent};

use identities::{create_identity, get_identity};
pub use identities::{sweep_expired_identities, sweep_identity_tombstones};
use validation::{
    ChainRefusal, needs_contract_check, validate_auth_chain, validate_request_message,
};

const REQUEST_TTL_SECONDS: i64 = 300;
const MAX_PENDING_REQUESTS: usize = 10_000;
const MAX_REQUESTS_PER_SOURCE: usize = 100;
const DEFAULT_BODY_SIZE_BYTES: usize = 16 * 1024;
const IDENTITY_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
const CLIENT_HEADER: &str = "x-dcl-client";
const CORRELATION_HEADER: &str = "x-correlation-id";

fn client_tag(headers: &HeaderMap) -> &str {
    headers
        .get(CLIENT_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 80
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
        })
        .unwrap_or("unknown")
}

async fn record_request_telemetry(req: Request, next: Next) -> Response {
    let client = client_tag(req.headers()).to_owned();
    let correlation_id = req
        .headers()
        .get(CORRELATION_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .unwrap_or_else(Uuid::new_v4)
        .to_string();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let mut response = next.run(req).await;
    let status = response.status();
    let response_class = format!("{}xx", status.as_u16() / 100);
    if let Ok(value) = HeaderValue::from_str(&correlation_id) {
        response.headers_mut().insert(CORRELATION_HEADER, value);
    }
    response.headers_mut().insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static(CORRELATION_HEADER),
    );
    tracing::info!(
        target: "catalyst::auth_api_request",
        %client,
        %correlation_id,
        %method,
        %path,
        status = status.as_u16(),
        %response_class,
        "auth-api request"
    );
    response
}

/// Prunes expired requests and identities and aged tombstones on an
/// interval under the fleet lease. Every eligible owner can clean all shared
/// rows, including deletion attempts created by a Magic-enabled API replica.
pub fn spawn_identity_sweeper(state: &AppState, jobs: &crate::jobs::Jobs) {
    let state = std::sync::Arc::downgrade(state);
    jobs.spawn_periodic_leased(
        "auth-api-identity-sweep",
        crate::jobs::PeriodicCfg::every(IDENTITY_SWEEP_INTERVAL).after_first_interval(),
        move |_ctx| {
            let state = state.clone();
            async move {
                if let Some(state) = state.upgrade() {
                    // First, so no other sweep's failure skips it: a relayed call whose session
                    // stopped past its ceiling ends as unknown, with the node's indeterminate
                    // outcome for the app. A failure is left to the next sweep (or the request's
                    // next claim or outcome), not to the sweeps after it.
                    if let Err(err) = auth_relays::expire_stale(&state.pool).await {
                        tracing::warn!(
                            error = %err,
                            "auth sweep: could not end stale relay claims; the next sweep retries"
                        );
                    }
                    let now = Utc::now();
                    let mut conn = state.pool.acquire().await?;
                    sweep_expired_identities(&mut conn, now).await?;
                    sweep_identity_tombstones(&mut conn, now).await?;
                    sweep_expired_requests(&mut conn, now).await?;
                    accounts::sweep_attempts(&mut conn).await?;
                }
                Ok(())
            }
        },
    );
}

/// Serializes request admission across replicas: the cap check and its
/// insert run in one transaction holding this lock.
const REQUEST_ADMISSION_LOCK: &str = "explore_api.auth_requests:admission";

/// The instant a handler works with, at the database's microsecond
/// precision, so the expiration a response carries is the one stored.
fn now_micros() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(6)
}

fn naive(at: DateTime<Utc>) -> NaiveDateTime {
    at.naive_utc()
}

#[derive(Debug, Clone)]
pub struct ChallengeRecord {
    pub request_id: String,
    pub method: String,
    pub params: Vec<Value>,
    pub sender: Option<String>,
    pub code: u32,
    pub challenge: String,
    pub created_at: DateTime<Utc>,
    pub expiration: DateTime<Utc>,
    pub requires_validation: bool,
    pub status: ChallengeStatus,
    /// The creating network's [`request_source`] key, for the pending cap.
    pub source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengeStatus {
    Pending,
    /// The outcome is stored (`auth_requests.outcome`) until it is delivered.
    Signed,
    Fulfilled,
}

impl ChallengeStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Signed => "signed",
            Self::Fulfilled => "fulfilled",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "signed" => Self::Signed,
            "fulfilled" => Self::Fulfilled,
            _ => Self::Pending,
        }
    }
}

#[derive(sqlx::FromRow)]
struct RequestRow {
    request_id: String,
    method: String,
    params: String,
    sender: Option<String>,
    code: i16,
    challenge: String,
    created_at: NaiveDateTime,
    expiration: NaiveDateTime,
    requires_validation: bool,
    status: String,
    source: Option<String>,
}

impl RequestRow {
    fn into_record(self) -> ChallengeRecord {
        ChallengeRecord {
            request_id: self.request_id,
            method: self.method,
            params: serde_json::from_str(&self.params).unwrap_or_default(),
            sender: self.sender,
            code: u32::try_from(self.code).unwrap_or_default(),
            challenge: self.challenge,
            created_at: self.created_at.and_utc(),
            expiration: self.expiration.and_utc(),
            requires_validation: self.requires_validation,
            status: ChallengeStatus::parse(&self.status),
            source: self.source,
        }
    }
}

macro_rules! request_columns {
    () => {
        "request_id, method, params::text AS params, sender, code, challenge, created_at, \
         expiration, requires_validation, status, source"
    };
}

/// Stores a new pending or fulfilled request (the create handler, inside its
/// admission transaction; tests seed rows with it). A signed request only
/// comes from [`submit_outcome`], which stores its outcome.
async fn insert_request(conn: &mut PgConnection, record: &ChallengeRecord) -> sqlx::Result<()> {
    let params = serde_json::to_string(&record.params).unwrap_or_else(|_| "[]".into());
    sqlx::query(
        "INSERT INTO explore_api.auth_requests (request_id, method, params, sender, code, \
         challenge, created_at, expiration, requires_validation, status, source) \
         VALUES ($1, $2, $3::json, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&record.request_id)
    .bind(&record.method)
    .bind(params)
    .bind(&record.sender)
    .bind(i16::try_from(record.code).unwrap_or_default())
    .bind(&record.challenge)
    .bind(naive(record.created_at))
    .bind(naive(record.expiration))
    .bind(record.requires_validation)
    .bind(record.status.as_str())
    .bind(&record.source)
    .execute(conn)
    .await
    .map(drop)
}

async fn load_request(
    state: &AppState,
    id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<ChallengeRecord>> {
    let row: Option<RequestRow> = sqlx::query_as(concat!(
        "SELECT ",
        request_columns!(),
        " FROM explore_api.auth_requests WHERE request_id = $1 AND expiration >= $2"
    ))
    .bind(id)
    .bind(naive(now))
    .fetch_optional(&state.pool)
    .await?;
    Ok(row.map(RequestRow::into_record))
}

#[derive(Debug, Deserialize)]
pub struct CreateRequestBody {
    pub method: String,
    #[serde(default)]
    pub params: Option<Vec<Value>>,
    #[serde(rename = "authChain", default)]
    pub auth_chain: Option<AuthChain>,
    #[serde(flatten)]
    pub unknown_fields: Map<String, Value>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CreateRequestResponse {
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub expiration: DateTime<Utc>,
    pub code: u32,
    pub challenge: String,
}

#[derive(Debug, Serialize)]
pub struct RecoverResponse {
    pub expiration: DateTime<Utc>,
    pub code: u32,
    pub method: String,
    pub params: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    pub challenge: String,
    /// The request's relayed call, once the transactions relay has taken one for it
    /// (`shared::auth_relays`): a page shows it instead of asking for a signature.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<RelayView>,
}

/// A request's relayed call as `GET /v2/requests/{id}` shows it.
#[derive(Debug, Serialize)]
pub struct RelayView {
    /// `in_flight`, `sent` or `unknown`.
    pub state: &'static str,
    #[serde(rename = "txHash", skip_serializing_if = "Option::is_none")]
    pub tx_hash: Option<String>,
}

impl From<RelayClaim> for RelayView {
    fn from(claim: RelayClaim) -> Self {
        Self {
            state: claim.state.as_str(),
            tx_hash: claim.tx_hash,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct OutcomeError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct HttpOutcomeMessage {
    pub sender: String,
    /// `Some(Value::Null)` when the body carries `"result": null`; `None` when the key is absent.
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<OutcomeError>,
    #[serde(rename = "authChain", default, skip_serializing_if = "Option::is_none")]
    pub auth_chain: Option<AuthChain>,
}

fn present_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Debug, Serialize, Clone)]
pub struct OutcomeResponseMessage {
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub sender: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<OutcomeError>,
    #[serde(rename = "authChain", skip_serializing_if = "Option::is_none")]
    pub auth_chain: Option<AuthChain>,
}

#[derive(Debug, Serialize)]
pub struct ErrorBody {
    pub error: String,
}

#[derive(Debug, Serialize)]
pub struct EvictedBody {
    pub error: String,
    #[serde(rename = "createdAt")]
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ValidationStatusResponse {
    #[serde(rename = "requiresValidation")]
    pub requires_validation: bool,
}

#[derive(Debug, Serialize)]
pub struct LiveResponse {
    pub timestamp: i64,
}

/// The sign-in relay under the gateway's `/auth-api` prefix (the old
/// `rewrite ^/auth-api/?(.*)$ /auth/$1`): `/auth-api/requests`,
/// `/auth-api/v2/requests/{id}[/outcome,/validation]`, `/auth-api/identities`.
/// The old bearer-guarded `/admin/auth/*` routes are the console's
/// `explorer-api/{challenges-list,challenge-get,challenge-revoke,
/// identities-list,identity-revoke}` calls (`ops::admin::explore`).
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/health/live", get(health_live))
        .route("/health", get(health_live))
        .route("/accounts", delete(accounts::delete_account))
        .route("/requests", post(create_request))
        .route(
            "/requests/{id}",
            get(get_request_outcome).post(erase(post_request_outcome_legacy)),
        )
        .route("/v2/requests/{id}", get(get_request_v2))
        .route("/v2/requests/{id}/outcome", post(post_request_outcome))
        .route(
            "/v2/requests/{id}/validation",
            post(post_request_validation).get(erase(get_request_validation)),
        )
        .route("/identities", post(create_identity))
        .route("/identities/{id}", get(get_identity))
        .layer(middleware::from_fn(enforce_body_cap))
        .layer(middleware::from_fn(record_request_telemetry))
        .layer(middleware::from_fn(crate::shared::cors::decentraland_cors))
        .layer(DefaultBodyLimit::max(DEFAULT_BODY_SIZE_BYTES))
}

struct RelayJson<T>(T);

impl<S, T> FromRequest<S> for RelayJson<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let body = Bytes::from_request(req, state).await.map_err(|error| {
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                payload_too_large()
            } else {
                invalid_json_body()
            }
        })?;
        serde_json::from_slice(&body)
            .map(Self)
            .map_err(|_| invalid_json_body())
    }
}

pub(super) fn invalid_json_body() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "Bad request", "message": "Invalid JSON body" })),
    )
        .into_response()
}

async fn enforce_body_cap(req: Request, next: Next) -> Response {
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|len| len > DEFAULT_BODY_SIZE_BYTES) {
        return payload_too_large();
    }
    let res = next.run(req).await;
    if res.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return payload_too_large();
    }
    res
}

fn challenge_view(record: &ChallengeRecord) -> Value {
    json!({
        "requestId": record.request_id,
        "method": record.method,
        "sender": record.sender,
        "code": record.code,
        "createdAt": record.created_at,
        "expiration": record.expiration,
        "requiresValidation": record.requires_validation,
        "status": record.status.as_str(),
    })
}

fn admin_db_error(err: sqlx::Error) -> (StatusCode, Value) {
    tracing::error!(%err, "auth-api console call");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": "auth-api state unavailable" }),
    )
}

/// The console's `explorer-api/challenges-list`.
pub async fn admin_list_challenges(state: &AppState) -> (StatusCode, Value) {
    let rows: Vec<RequestRow> = match sqlx::query_as(concat!(
        "SELECT ",
        request_columns!(),
        " FROM explore_api.auth_requests ORDER BY created_at, request_id"
    ))
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => return admin_db_error(err),
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| challenge_view(&row.into_record()))
        .collect();
    (
        StatusCode::OK,
        json!({ "count": items.len(), "challenges": items }),
    )
}

/// The console's `explorer-api/challenge-get`.
pub async fn admin_get_challenge(state: &AppState, id: &str) -> (StatusCode, Value) {
    let row: Option<RequestRow> = match sqlx::query_as(concat!(
        "SELECT ",
        request_columns!(),
        " FROM explore_api.auth_requests WHERE request_id = $1"
    ))
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(row) => row,
        Err(err) => return admin_db_error(err),
    };
    match row {
        Some(row) => (StatusCode::OK, challenge_view(&row.into_record())),
        None => (
            StatusCode::NOT_FOUND,
            json!({ "error": "challenge_not_found", "requestId": id }),
        ),
    }
}

/// The console's `explorer-api/challenge-revoke`.
pub async fn admin_revoke_challenge(state: &AppState, id: &str) -> (StatusCode, Value) {
    let removed = match sqlx::query("DELETE FROM explore_api.auth_requests WHERE request_id = $1")
        .bind(id)
        .execute(&state.pool)
        .await
    {
        Ok(done) => done.rows_affected() > 0,
        Err(err) => return admin_db_error(err),
    };
    let status = if removed {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    (
        status,
        json!({ "ok": removed, "requestId": id, "revoked": removed }),
    )
}

/// The console's `explorer-api/identities-list`.
pub async fn admin_list_identities(state: &AppState) -> (StatusCode, Value) {
    let rows: Vec<(String, String, bool, NaiveDateTime, NaiveDateTime)> = match sqlx::query_as(
        "SELECT identity_id, ip_address, is_mobile, created_at, expiration \
         FROM explore_api.auth_identities ORDER BY created_at, identity_id",
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => return admin_db_error(err),
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(
            |(identity_id, ip_address, is_mobile, created_at, expiration)| {
                json!({
                    "identityId": identity_id,
                    "ipAddress": ip_address,
                    "isMobile": is_mobile,
                    "createdAt": created_at.and_utc(),
                    "expiration": expiration.and_utc(),
                })
            },
        )
        .collect();
    (
        StatusCode::OK,
        json!({ "count": items.len(), "identities": items }),
    )
}

/// The console's `explorer-api/identity-revoke`: the identity goes, its
/// tombstone stays without a reason, so a pickup answers "evicted".
pub async fn admin_revoke_identity(state: &AppState, id: &str) -> (StatusCode, Value) {
    let removed =
        match sqlx::query("DELETE FROM explore_api.auth_identities WHERE identity_id = $1")
            .bind(id)
            .execute(&state.pool)
            .await
        {
            Ok(done) => done.rows_affected() > 0,
            Err(err) => return admin_db_error(err),
        };
    let status = if removed {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    (
        status,
        json!({ "ok": removed, "identityId": id, "revoked": removed }),
    )
}

async fn health_live() -> impl IntoResponse {
    Json(LiveResponse {
        timestamp: Utc::now().timestamp_millis(),
    })
}

/// Sets the transaction just begun on `conn` to READ COMMITTED, whatever the database's default:
/// each statement then reads what committed before it, which the request cleanup's locked
/// re-read of claims relies on ([`delete_expired_requests`]).
async fn read_committed(conn: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(conn)
        .await
        .map(drop)
}

/// The periodic sweep's [`delete_expired_requests`], in a READ COMMITTED transaction of its own.
pub async fn sweep_expired_requests(
    conn: &mut PgConnection,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    read_committed(&mut tx).await?;
    let removed = delete_expired_requests(&mut tx, now).await?;
    tx.commit().await?;
    Ok(removed)
}

/// Drops requests past their expiry, but keeps one whose call was relayed (it has a claim) until
/// [`auth_relays::kept_until`]: an hour past the later of its expiry and its claim's ceiling, so a
/// later post of that call is answered from the claim and its relay can still settle it. Like
/// every writer of a claim, it locks a request's row before reading whether it has one: a claim
/// being taken has committed by then, and a row another transaction holds is left to the next
/// sweep. `conn` is in a READ COMMITTED transaction ([`read_committed`]), so the second statement
/// reads the claims committed before the rows were locked.
async fn delete_expired_requests(conn: &mut PgConnection, now: DateTime<Utc>) -> sqlx::Result<u64> {
    const NOT_KEPT: &str = "NOT EXISTS (SELECT 1 FROM explore_api.auth_request_relays c \
         WHERE c.request_id = r.request_id AND greatest(r.expiration, c.in_flight_until) >= $2)";
    let retained = naive(now - auth_relays::CLAIM_RETENTION);
    let expired: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT r.request_id FROM explore_api.auth_requests r \
         WHERE r.expiration < $1 AND {NOT_KEPT} \
         FOR UPDATE OF r SKIP LOCKED"
    )))
    .bind(naive(now))
    .bind(retained)
    .fetch_all(&mut *conn)
    .await?;
    if expired.is_empty() {
        return Ok(0);
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM explore_api.auth_requests r WHERE r.request_id = ANY($1) AND {NOT_KEPT}"
    )))
    .bind(&expired)
    .bind(retained)
    .execute(&mut *conn)
    .await
    .map(|done| done.rows_affected())
}

/// The network a request comes from, for the pending caps, IPv6 by its /64:
/// a trusted proxy's `X-Real-IP` (the proxy itself when it sends none), or a
/// public peer. An untrusted private peer is most likely an unlisted gateway
/// whose address would put every client in one bucket, so it, like a request
/// without a socket, has no source and only the global cap applies. The
/// request chain is not bound to the request, so the caps never key on the
/// signer.
pub(super) fn request_source(
    headers: &HeaderMap,
    peer: Option<std::net::SocketAddr>,
    trusted_proxies: &[ipnet::IpNet],
) -> Option<String> {
    request_source_with(headers, peer, trusted_proxies, &UNTRUSTED_PEER_WARNED)
}

fn request_source_with(
    headers: &HeaderMap,
    peer: Option<std::net::SocketAddr>,
    trusted_proxies: &[ipnet::IpNet],
    warned: &std::sync::atomic::AtomicBool,
) -> Option<String> {
    let peer = peer?.ip().to_canonical();
    let ip = if is_trusted_proxy(peer, trusted_proxies) {
        single_real_ip(headers).unwrap_or(peer)
    } else if is_internal(peer) {
        warn_untrusted_internal_peer_once(peer, warned);
        return None;
    } else {
        peer
    };
    Some(source_key(&ip.to_string()))
}

/// Once per process, as content warns for deploys.
static UNTRUSTED_PEER_WARNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Once per process, for any untrusted private or loopback peer: a proxy
/// missing from the setting, or clients that all arrive from private
/// addresses. `true` when this call logged.
fn warn_untrusted_internal_peer_once(
    peer: std::net::IpAddr,
    warned: &std::sync::atomic::AtomicBool,
) -> bool {
    use std::sync::atomic::Ordering;
    if warned.load(Ordering::Relaxed) || warned.swap(true, Ordering::Relaxed) {
        return false;
    }
    tracing::warn!(
        %peer,
        "/auth-api: a private or loopback peer is not in HTTP_TRUSTED_PROXY_CIDRS, so \
         sign-ins from it get no per-network cap; list the backend proxy networks there"
    );
    true
}

/// Takes the admission lock of `key` for the rest of the transaction: the
/// creates of every replica pass their cap check and insert one at a time.
pub(super) async fn admission_lock(conn: &mut PgConnection, key: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(conn)
        .await
        .map(drop)
}

/// Rows held, unexpired requests whose outcome has not been delivered, and
/// those of them from `source`, in one pass over the table.
async fn request_counts(
    conn: &mut PgConnection,
    source: Option<&str>,
    now: DateTime<Utc>,
) -> sqlx::Result<(i64, i64, i64)> {
    sqlx::query_as(
        "SELECT count(*), \
                count(*) FILTER (WHERE expiration >= $1 AND status <> 'fulfilled'), \
                count(*) FILTER (WHERE expiration >= $1 AND status <> 'fulfilled' \
                                   AND source = $2) \
         FROM explore_api.auth_requests",
    )
    .bind(naive(now))
    .bind(source)
    .fetch_one(conn)
    .await
}

/// Refuses a new request once the relay or its network holds too many
/// unexpired requests whose outcome has not been delivered. Runs inside the
/// create's READ COMMITTED transaction ([`begin_admission`]), after
/// [`admission_lock`].
async fn request_capacity_refusal(
    conn: &mut PgConnection,
    source: Option<&str>,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<Response>> {
    let max = casts::len_i64(MAX_PENDING_REQUESTS);
    let mut counts = request_counts(conn, source, now).await?;
    if counts.0 >= max {
        delete_expired_requests(conn, now).await?;
        // Delivered records only answer 410; under pressure the oldest go,
        // just enough to admit one more. One whose call was relayed stays: a
        // later post of that call is answered from its claim (a delivered
        // request never takes a new claim, so no lock is needed to read it).
        let (len, ..) = request_counts(conn, source, now).await?;
        if len >= max {
            sqlx::query(
                "DELETE FROM explore_api.auth_requests WHERE request_id IN ( \
                     SELECT r.request_id FROM explore_api.auth_requests r \
                     WHERE r.status = 'fulfilled' AND NOT EXISTS ( \
                         SELECT 1 FROM explore_api.auth_request_relays c \
                         WHERE c.request_id = r.request_id) \
                     ORDER BY r.created_at LIMIT $1)",
            )
            .bind(len + 1 - max)
            .execute(&mut *conn)
            .await?;
        }
        counts = request_counts(conn, source, now).await?;
    }
    // The caps bound requests in flight, not how many are created: a sender
    // can still free its own slot by posting and fetching an outcome.
    let (_, live, from_source) = counts;
    if live >= max {
        return Ok(Some(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorBody {
                    error: "Too many pending requests, retry shortly".into(),
                }),
            )
                .into_response(),
        ));
    }
    Ok(
        (source.is_some() && from_source >= casts::len_i64(MAX_REQUESTS_PER_SOURCE))
            .then(too_many_from_network),
    )
}

fn too_many_from_network() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(ErrorBody {
            error: "Too many pending requests from this network, try again later".into(),
        }),
    )
        .into_response()
}

async fn create_request(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    RelayJson(body): RelayJson<CreateRequestBody>,
) -> Response {
    let validated = match validate_request_message(&body) {
        Ok(validated) => validated,
        Err(msg) => return bad_request(&msg),
    };
    let now = now_micros();
    let source = request_source(
        &headers,
        peer.map(|Extension(ConnectInfo(p))| p),
        &state.settings.trusted_proxy_cidrs,
    );
    let chain = validated.auth_chain;
    let offline = match validate_auth_chain(chain, Some(&Offline::default())).await {
        Ok(verified) => verified,
        Err(refusal) => return chain_refused(refusal),
    };
    let budget = budgeted(&state, source.as_deref());
    // A network with no contract-wallet budget left costs no database count.
    if needs_contract_check(chain)
        && budget.is_some()
        && let Err(spent) = state
            .contract_checks
            .has_room(source.as_deref(), std::time::Instant::now())
    {
        return chain_refused(ChainRefusal::Throttled(spent));
    }
    // Before the RPC and the admission lock.
    // A network at its cap neither reaches the RPC nor queues on the lock every
    // create takes, holding pool connections.
    match network_at_cap(&state, Pending::Requests, source.as_deref(), now).await {
        Ok(false) => {}
        Ok(true) => return too_many_from_network(),
        Err(err) => return internal_error("auth-api: counting the network's requests", err),
    }
    let sender = if needs_contract_check(chain) {
        match validate_auth_chain(chain, as_validator(&budget)).await {
            Ok(verified) => verified.sender,
            Err(refusal) => return chain_refused(throttled_if_spent(&budget, refusal)),
        }
    } else {
        offline.sender
    }
    .to_lowercase();

    let request_id = Uuid::new_v4().to_string();
    let expiration = now + Duration::seconds(REQUEST_TTL_SECONDS);
    let code = random_pairing_code();
    let challenge = build_challenge(&request_id, code, &now, &body.method, validated.params);

    let record = ChallengeRecord {
        request_id: request_id.clone(),
        method: body.method.clone(),
        params: validated.params.to_vec(),
        sender: Some(sender),
        code,
        challenge: challenge.clone(),
        created_at: now,
        expiration,
        requires_validation: false,
        status: ChallengeStatus::Pending,
        source: source.clone(),
    };
    match admit_request(&state, &record, now).await {
        Ok(None) => {}
        Ok(Some(refusal)) => return refusal,
        Err(err) => return internal_error("auth-api: storing the request", err),
    }
    if let Some(budget) = budget {
        budget.refund();
    }

    (
        StatusCode::CREATED,
        Json(CreateRequestResponse {
            request_id,
            expiration,
            code,
            challenge,
        }),
    )
        .into_response()
}

/// The relay's tables with a per-network cap of live rows.
#[derive(Clone, Copy)]
enum Pending {
    Requests,
    Identities,
}

impl Pending {
    /// A network's live rows, by `source` and the expiry bound.
    fn count_sql(self) -> &'static str {
        match self {
            Pending::Requests => {
                "SELECT count(*) FROM explore_api.auth_requests \
                 WHERE source = $1 AND expiration >= $2 AND status <> 'fulfilled'"
            }
            Pending::Identities => {
                "SELECT count(*) FROM explore_api.auth_identities \
                 WHERE source = $1 AND expiration >= $2"
            }
        }
    }

    fn cap(self) -> usize {
        match self {
            Pending::Requests => MAX_REQUESTS_PER_SOURCE,
            Pending::Identities => identities::MAX_IDENTITIES_PER_SOURCE,
        }
    }
}

/// Whether `source` holds its cap of live rows in `table`, counted without
/// the admission lock; under the lock the count is taken again, exactly. No
/// source has no per-network cap.
async fn network_at_cap(
    state: &AppState,
    table: Pending,
    source: Option<&str>,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let Some(source) = source else {
        return Ok(false);
    };
    let from_source: i64 = sqlx::query_scalar(table.count_sql())
        .bind(source)
        .bind(naive(now))
        .fetch_one(&state.pool)
        .await?;
    Ok(from_source >= casts::len_i64(table.cap()))
}

/// The caps checked and the request stored in one transaction under the
/// admission lock, so concurrent creates on any replica cannot overshoot.
async fn admit_request(
    state: &AppState,
    record: &ChallengeRecord,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<Response>> {
    // The caller already refused a network over its cap (`network_at_cap`);
    // under the lock the count is taken again, exactly.
    let mut tx = begin_admission(&state.pool).await?;
    admission_lock(&mut tx, REQUEST_ADMISSION_LOCK).await?;
    if let Some(refusal) = request_capacity_refusal(&mut tx, record.source.as_deref(), now).await? {
        return Ok(Some(refusal));
    }
    insert_request(&mut tx, record).await?;
    tx.commit().await?;
    Ok(None)
}

/// A request create's transaction, READ COMMITTED whatever the database's default: its counts
/// read what committed before the admission lock was granted, and its cleanup of expired requests
/// re-reads claims after it locks their rows ([`delete_expired_requests`]).
async fn begin_admission(
    pool: &sqlx::PgPool,
) -> sqlx::Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = pool.begin().await?;
    read_committed(&mut tx).await?;
    Ok(tx)
}

/// The answer for a request that is not there to work with, or the record.
async fn found_request(
    state: &AppState,
    id: &str,
    now: DateTime<Utc>,
) -> Result<ChallengeRecord, Box<Response>> {
    match load_request(state, id, now).await {
        Ok(Some(record)) => Ok(record),
        Ok(None) => Err(Box::new(not_found(id))),
        Err(err) => Err(Box::new(internal_error(
            "auth-api: reading the request",
            err,
        ))),
    }
}

async fn get_request_v2(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let now = now_micros();
    let (record, relay) = match load_request_with_relay(&state, &id, now).await {
        Ok(Some(found)) => found,
        Ok(None) => return not_found(&id),
        Err(err) => return internal_error("auth-api: reading the request", err),
    };
    let relay = relay.map(RelayView::from);
    if record.status == ChallengeStatus::Fulfilled {
        // The app has read its outcome; a relayed call's hash learned since stays on the relay.
        return match relay {
            Some(relay) => (
                StatusCode::GONE,
                Json(json!({
                    "error": format!("Request with id \"{id}\" has already been fulfilled"),
                    "relay": relay,
                })),
            )
                .into_response(),
            None => gone_already_fulfilled(&id),
        };
    }
    let body = RecoverResponse {
        expiration: record.expiration,
        code: record.code,
        method: record.method,
        params: record.params,
        sender: record.sender,
        challenge: record.challenge,
        relay,
    };
    (StatusCode::OK, Json(body)).into_response()
}

async fn get_request_outcome(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let record = match found_request(&state, &id, now_micros()).await {
        Ok(record) => record,
        Err(answer) => return *answer,
    };
    match record.status {
        ChallengeStatus::Fulfilled => return gone_already_fulfilled(&id),
        ChallengeStatus::Pending => return StatusCode::NO_CONTENT.into_response(),
        ChallengeStatus::Signed => {}
    }
    // Delivered once: the poller whose update moves signed to fulfilled gets
    // the outcome; the record then frees its slot and keeps only the 410.
    // A concurrent poller waits on the row lock, finds it no longer signed
    // and returns nothing.
    let delivered = claim_outcome(&state.pool, &id, now_micros()).await;
    match delivered {
        Ok(Some(outcome)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            outcome,
        )
            .into_response(),
        // Another poller took it, or it was revoked meanwhile.
        Ok(None) => match found_request(&state, &id, now_micros()).await {
            Ok(record) if record.status == ChallengeStatus::Pending => {
                StatusCode::NO_CONTENT.into_response()
            }
            Ok(_) => gone_already_fulfilled(&id),
            Err(answer) => *answer,
        },
        Err(err) => internal_error("auth-api: delivering the outcome", err),
    }
}

async fn claim_outcome<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "UPDATE explore_api.auth_requests AS r \
         SET status = 'fulfilled', outcome = NULL, params = '[]', challenge = '' \
         FROM (SELECT request_id, outcome FROM explore_api.auth_requests \
               WHERE request_id = $1 AND status = 'signed' AND expiration >= $2 FOR UPDATE) AS signed \
         WHERE r.request_id = signed.request_id \
         RETURNING signed.outcome::text",
    )
    .bind(id)
    .bind(naive(now))
    .fetch_optional(conn)
    .await
}

async fn post_request_outcome(
    state: State<AppState>,
    peer: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    path: Path<String>,
    body: RelayJson<HttpOutcomeMessage>,
) -> Response {
    submit_outcome(state, peer, headers, path, body).await
}

async fn post_request_outcome_legacy(
    state: State<AppState>,
    peer: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    path: Path<String>,
    body: RelayJson<HttpOutcomeMessage>,
) -> Response {
    submit_outcome(state, peer, headers, path, body).await
}

fn already_answered(id: &str, status: ChallengeStatus) -> Response {
    if status == ChallengeStatus::Fulfilled {
        return gone_already_fulfilled(id);
    }
    bad_request(&format!(
        "Request with id \"{}\" already has a response",
        id
    ))
}

async fn submit_outcome(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RelayJson(body): RelayJson<HttpOutcomeMessage>,
) -> Response {
    if let Err(msg) = validate_outcome_body(&body) {
        return bad_request(&msg);
    }

    // The pending request first: a chain for an unknown id reaches no RPC.
    let now = now_micros();
    let record = match found_request(&state, &id, now).await {
        Ok(record) => record,
        Err(answer) => return *answer,
    };
    if record.status != ChallengeStatus::Pending {
        return already_answered(&id, record.status);
    }

    let source = request_source(
        &headers,
        peer.map(|Extension(ConnectInfo(p))| p),
        &state.settings.trusted_proxy_cidrs,
    );
    let budget = budgeted(&state, source.as_deref());
    if let Some(chain) = body.auth_chain.as_ref() {
        if let Err(refusal) = validate_auth_chain(chain, Some(&Offline::default())).await {
            return chain_refused(refusal);
        }
        if needs_contract_check(chain)
            && let Err(refusal) = validate_auth_chain(chain, as_validator(&budget)).await
        {
            return chain_refused(throttled_if_spent(&budget, refusal));
        }
    }

    let outcome = OutcomeResponseMessage {
        request_id: id.clone(),
        sender: body.sender,
        result: body.result,
        error: body.error,
        auth_chain: body.auth_chain,
    };
    let outcome = match serde_json::to_string(&outcome) {
        Ok(outcome) => outcome,
        Err(err) => return internal_error("auth-api: encoding the outcome", err),
    };
    match auth_relays::store_outcome(&state.pool, &id, &outcome).await {
        Ok(auth_relays::OutcomeStore::Stored) => {
            if let Some(budget) = budget {
                budget.refund();
            }
            StatusCode::OK.into_response()
        }
        Ok(auth_relays::OutcomeStore::Answered(status)) => {
            already_answered(&id, ChallengeStatus::parse(&status))
        }
        Ok(auth_relays::OutcomeStore::OwnedByRelay) => outcome_owned_by_relay(&id),
        Ok(auth_relays::OutcomeStore::Gone) => match found_request(&state, &id, now_micros()).await
        {
            Ok(record) => already_answered(&id, record.status),
            Err(answer) => *answer,
        },
        Err(err) => internal_error("auth-api: storing the outcome", err),
    }
}

/// The answer to an outcome posted for a request whose relayed call owns its outcome, while no
/// outcome is stored: the node stores it once the call settles (`shared::auth_relays`). It is not
/// an answered request (the text never says so, so a page does not count its post as delivered):
/// the poster may post again, and meets an answered request once the node stored the outcome.
fn outcome_owned_by_relay(id: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": format!(
                "Request with id \"{id}\" is answered by its relayed call; this outcome was not stored"
            ),
            "code": "outcome_owned_by_relay",
        })),
    )
        .into_response()
}

/// An unexpired request and its relayed call, if the transactions relay took one, read in one
/// statement: a request answered or revoked between two reads cannot show a stale claim.
async fn load_request_with_relay(
    state: &AppState,
    id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<(ChallengeRecord, Option<RelayClaim>)>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        #[sqlx(flatten)]
        request: RequestRow,
        relay_state: Option<String>,
        relay_tx_hash: Option<String>,
        relay_call_hash: Option<String>,
        relay_reviewed_call: Option<String>,
        relay_in_flight_until: Option<NaiveDateTime>,
    }
    let row: Option<Row> = sqlx::query_as(
        "SELECT r.request_id, r.method, r.params::text AS params, r.sender, r.code, r.challenge, \
         r.created_at, r.expiration, r.requires_validation, r.status, r.source, \
         c.state AS relay_state, c.tx_hash AS relay_tx_hash, c.call_hash AS relay_call_hash, \
         c.reviewed_call AS relay_reviewed_call, c.in_flight_until AS relay_in_flight_until \
         FROM explore_api.auth_requests r \
         LEFT JOIN explore_api.auth_request_relays c ON c.request_id = r.request_id \
         WHERE r.request_id = $1 AND r.expiration >= $2",
    )
    .bind(id)
    .bind(naive(now))
    .fetch_optional(&state.pool)
    .await?;
    Ok(row.map(|row| {
        let relay = match (
            row.relay_state,
            row.relay_call_hash,
            row.relay_reviewed_call,
            row.relay_in_flight_until,
        ) {
            (Some(state), Some(call_hash), Some(reviewed_call), Some(until)) => {
                Some(RelayClaim::read_at(
                    &state,
                    row.relay_tx_hash,
                    call_hash,
                    reviewed_call,
                    until,
                    now,
                ))
            }
            _ => None,
        };
        (row.request.into_record(), relay)
    }))
}

async fn post_request_validation(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let record = match found_request(&state, &id, now_micros()).await {
        Ok(record) => record,
        Err(answer) => return *answer,
    };
    if record.status == ChallengeStatus::Fulfilled {
        return gone_already_fulfilled(&id);
    }
    let marked = sqlx::query(
        "UPDATE explore_api.auth_requests SET requires_validation = true \
         WHERE request_id = $1 AND status <> 'fulfilled' AND expiration >= $2",
    )
    .bind(&id)
    .bind(naive(now_micros()))
    .execute(&state.pool)
    .await;
    match marked {
        Ok(done) if done.rows_affected() > 0 => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => match found_request(&state, &id, now_micros()).await {
            Ok(_) => gone_already_fulfilled(&id),
            Err(answer) => *answer,
        },
        Err(err) => internal_error("auth-api: marking the request", err),
    }
}

async fn get_request_validation(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let record = match found_request(&state, &id, now_micros()).await {
        Ok(record) => record,
        Err(answer) => return *answer,
    };
    if record.status == ChallengeStatus::Fulfilled {
        return gone_already_fulfilled(&id);
    }
    (
        StatusCode::OK,
        Json(ValidationStatusResponse {
            requires_validation: record.requires_validation,
        }),
    )
        .into_response()
}

fn random_pairing_code() -> u32 {
    loop {
        let bytes = *Uuid::new_v4().as_bytes();
        for (i, byte) in bytes.into_iter().enumerate() {
            if i == 6 || i == 8 {
                continue;
            }
            if byte < 200 {
                return u32::from(byte % 100);
            }
        }
    }
}

fn build_challenge(
    request_id: &str,
    code: u32,
    now: &DateTime<Utc>,
    method: &str,
    params: &[Value],
) -> String {
    let params_blob = serde_json::to_string(params).unwrap_or_else(|_| "[]".into());
    format!(
        "Decentraland Login\nRequest: {}\nCode: {}\nMethod: {}\nParams: {}\nIssued: {}",
        request_id,
        code,
        method,
        params_blob,
        now.to_rfc3339()
    )
}

fn not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(ErrorBody {
            error: format!("Request with id \"{}\" not found", id),
        }),
    )
        .into_response()
}

fn gone_already_fulfilled(id: &str) -> Response {
    (
        StatusCode::GONE,
        Json(ErrorBody {
            error: format!("Request with id \"{}\" has already been fulfilled", id),
        }),
    )
        .into_response()
}

/// The state's validator with its calls charged to `source`'s budget of
/// contract-wallet checks; `None` without a validator.
fn budgeted<'a>(state: &'a AppState, source: Option<&'a str>) -> Option<Budgeted<'a>> {
    state
        .eip1654_validator()
        .map(|v| Budgeted::new(v, &state.contract_checks, source))
}

fn as_validator<'a>(
    budget: &'a Option<Budgeted<'_>>,
) -> Option<&'a dyn crate::auth::eip1654::Eip1654Validator> {
    budget
        .as_ref()
        .map(|b| b as &dyn crate::auth::eip1654::Eip1654Validator)
}

/// `refusal`, or a 429 when a call was refused because a budget was spent.
fn throttled_if_spent(budget: &Option<Budgeted<'_>>, refusal: ChainRefusal) -> ChainRefusal {
    match budget.as_ref().and_then(Budgeted::spent) {
        Some(spent) => ChainRefusal::Throttled(spent),
        None => refusal,
    }
}

fn chain_refused(refusal: ChainRefusal) -> Response {
    match refusal {
        ChainRefusal::Invalid(msg) => bad_request(&msg),
        ChainRefusal::Throttled(spent) => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(ErrorBody {
                error: match spent {
                    Spent::Network => {
                        "Too many contract wallet signature checks from this network, try again later"
                    }
                    Spent::Replica => {
                        "Too many contract wallet signature checks on this node, try again later"
                    }
                }
                .into(),
            }),
        )
            .into_response(),
        ChainRefusal::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ErrorBody {
                error: "Contract wallet signature verification unavailable".into(),
            }),
        )
            .into_response(),
    }
}

fn bad_request(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrorBody {
            error: msg.to_string(),
        }),
    )
        .into_response()
}

fn payload_too_large() -> Response {
    Response::builder()
        .status(StatusCode::PAYLOAD_TOO_LARGE)
        .header(header::CONNECTION, "close")
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from("Payload Too Large"))
        .expect("static payload-too-large response")
}

fn validate_outcome_body(body: &HttpOutcomeMessage) -> Result<(), String> {
    if !crate::auth::is_eth_address(&body.sender) {
        return Err("sender must be a valid address".into());
    }
    match (body.result.is_some(), body.error.is_some()) {
        (true, false) | (false, true) => Ok(()),
        (false, false) => Err("Outcome must include either a result or an error".into()),
        (true, true) => Err("Outcome must include either a result or an error, not both".into()),
    }
}

fn is_valid_uuid(s: &str) -> bool {
    s.len() == 36
        && Uuid::parse_str(s).is_ok_and(|u| {
            u.get_version_num() == 4 && matches!(u.get_variant(), uuid::Variant::RFC4122)
        })
}

fn ips_match(stored: &str, request: &str) -> bool {
    if stored.is_empty() || request.is_empty() {
        return false;
    }
    let a = normalize_ip(stored);
    let b = normalize_ip(request);
    if a == b {
        return true;
    }
    let octets_a: Vec<&str> = a.split('.').collect();
    let octets_b: Vec<&str> = b.split('.').collect();
    if octets_a.len() == 4
        && octets_b.len() == 4
        && octets_a.iter().all(|o| o.parse::<u8>().is_ok())
        && octets_b.iter().all(|o| o.parse::<u8>().is_ok())
    {
        return octets_a[..3] == octets_b[..3];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderName;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        map
    }

    #[test]
    fn client_tag_accepts_versioned_known_clients_and_marks_everything_else_unknown() {
        assert_eq!(
            client_tag(&headers(&[(CLIENT_HEADER, "dcl-web/1")])),
            "dcl-web/1"
        );
        assert_eq!(
            client_tag(&headers(&[(CLIENT_HEADER, "dcl-native/0.5.0")])),
            "dcl-native/0.5.0"
        );
        assert_eq!(client_tag(&headers(&[])), "unknown");
        assert_eq!(
            client_tag(&headers(&[(CLIENT_HEADER, "spaces are invalid")])),
            "unknown"
        );
    }

    #[tokio::test]
    async fn request_telemetry_returns_the_supplied_or_generated_correlation_id() {
        use tower::ServiceExt;

        let app = Router::new()
            .route("/", get(|| async { StatusCode::NO_CONTENT }))
            .layer(middleware::from_fn(record_request_telemetry))
            .layer(middleware::from_fn(crate::shared::cors::decentraland_cors));
        let supplied = "4ef97fa3-9dcf-4630-9bc4-5f742706e87a";
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(CLIENT_HEADER, "dcl-web/1")
                    .header(CORRELATION_HEADER, supplied)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()[CORRELATION_HEADER], supplied);
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS],
            CORRELATION_HEADER
        );

        let response = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let generated = response.headers()[CORRELATION_HEADER].to_str().unwrap();
        assert!(Uuid::parse_str(generated).is_ok());
    }

    #[test]
    fn pairing_code_within_range() {
        for _ in 0..1000 {
            assert!(random_pairing_code() < 100);
        }
    }

    #[test]
    fn pairing_code_independent_of_challenge_timestamp() {
        let now = Utc::now();
        let stamp_code = now.timestamp_subsec_nanos() % 100;
        let codes: std::collections::HashSet<u32> =
            (0..128).map(|_| random_pairing_code()).collect();
        assert!(codes.len() > 1);
        assert!(codes.iter().any(|c| *c != stamp_code));
        let challenge = build_challenge("req-1", 42, &now, "personal_sign", &[]);
        assert!(challenge.contains("Code: 42"));
    }

    #[test]
    fn request_ttl_matches_the_upstream_default() {
        assert_eq!(REQUEST_TTL_SECONDS, 300);
    }

    fn outcome(
        sender: &str,
        result: Option<Value>,
        error: Option<OutcomeError>,
    ) -> HttpOutcomeMessage {
        HttpOutcomeMessage {
            sender: sender.into(),
            result,
            error,
            auth_chain: None,
        }
    }

    #[test]
    fn outcome_sender_must_be_an_eth_address() {
        let sig = Some(Value::from("0xdeadbeef"));
        assert!(
            validate_outcome_body(&outcome(
                "0x1234567890123456789012345678901234567890",
                sig.clone(),
                None
            ))
            .is_ok()
        );
        for bad in [
            "",
            "not-an-address",
            "0x123",
            "1234567890123456789012345678901234567890",
            "0x123456789012345678901234567890123456789z",
        ] {
            assert_eq!(
                validate_outcome_body(&outcome(bad, sig.clone(), None)).unwrap_err(),
                "sender must be a valid address"
            );
        }
    }

    #[test]
    fn uuid_accepts_hyphenated_v4_in_either_case() {
        assert!(is_valid_uuid("8c545b52-c08e-4c39-a854-46e2b5b03c48"));
        assert!(is_valid_uuid("8C545B52-C08E-4C39-A854-46E2B5B03C48"));
    }

    #[test]
    fn uuid_rejects_non_v4_versions_and_nil() {
        assert!(!is_valid_uuid("c232ab00-9414-11ec-b909-0242ac120002"));
        assert!(!is_valid_uuid("00000000-0000-0000-0000-000000000000"));
    }

    #[test]
    fn uuid_rejects_non_hyphenated_encodings() {
        assert!(!is_valid_uuid("8c545b52c08e4c39a85446e2b5b03c48"));
        assert!(!is_valid_uuid("{8c545b52-c08e-4c39-a854-46e2b5b03c48}"));
        assert!(!is_valid_uuid(
            "urn:uuid:8c545b52-c08e-4c39-a854-46e2b5b03c48"
        ));
    }

    #[test]
    fn uuid_rejects_non_rfc4122_variant_nibbles() {
        assert!(!is_valid_uuid("8c545b52-c08e-4c39-c854-46e2b5b03c48"));
        assert!(!is_valid_uuid("8c545b52-c08e-4c39-7854-46e2b5b03c48"));
    }

    #[test]
    fn outcome_requires_exactly_one_of_result_or_error() {
        let addr = "0x1234567890123456789012345678901234567890";
        let err = OutcomeError {
            code: 4001,
            message: "User rejected the request".into(),
            data: None,
        };
        assert!(validate_outcome_body(&outcome(addr, Some(Value::from("0xsig")), None)).is_ok());
        assert!(validate_outcome_body(&outcome(addr, None, Some(err.clone()))).is_ok());
        assert_eq!(
            validate_outcome_body(&outcome(addr, None, None)).unwrap_err(),
            "Outcome must include either a result or an error"
        );
        assert_eq!(
            validate_outcome_body(&outcome(addr, Some(Value::from("0xsig")), Some(err)))
                .unwrap_err(),
            "Outcome must include either a result or an error, not both"
        );
    }

    #[test]
    fn a_present_null_result_is_kept_apart_from_a_missing_one() {
        let addr = "0x1234567890123456789012345678901234567890";
        let body: HttpOutcomeMessage =
            serde_json::from_value(json!({ "sender": addr, "result": null })).unwrap();
        assert_eq!(body.result, Some(Value::Null));
        assert!(validate_outcome_body(&body).is_ok());
        let missing: HttpOutcomeMessage =
            serde_json::from_value(json!({ "sender": addr })).unwrap();
        assert!(missing.result.is_none());
    }

    #[tokio::test]
    async fn an_outcome_without_result_or_error_is_rejected() {
        let (status, body) = call(
            &router().await,
            json_post(
                "/v2/requests/8c545b52-c08e-4c39-a854-46e2b5b03c48/outcome",
                serde_json::to_vec(
                    &json!({ "sender": "0x1234567890123456789012345678901234567890" }),
                )
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["error"],
            "Outcome must include either a result or an error"
        );
    }

    async fn router() -> Router {
        routes().with_state(crate::api::tests_support::state_without_db().await)
    }

    use crate::api::tests_support::{ScratchDb, scratch_database, state_on_pool};

    /// A scratch database and a replica's state over it; `None` (the test
    /// skips) without `CATALYST_TEST_DATABASE_URL`.
    async fn replica() -> Option<(ScratchDb, AppState)> {
        let db = scratch_database().await?;
        let state = state_on_pool(db.pool.clone()).await;
        Some((db, state))
    }

    /// A second replica: its own state and pool on the same database.
    async fn other_replica(db: &ScratchDb) -> AppState {
        state_on_pool(db.second_pool().await).await
    }

    fn app(state: &AppState) -> Router {
        Router::new().nest("/auth-api", routes().with_state(state.clone()))
    }

    fn json_request(method: &str, uri: &str, body: Vec<u8>) -> Request {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, body.len())
            .header("x-real-ip", "203.0.113.9")
            .body(Body::from(body))
            .unwrap()
    }

    fn json_post(uri: &str, body: Vec<u8>) -> Request {
        json_request("POST", uri, body)
    }

    async fn assert_upstream_payload_too_large(res: Response, uri: &str) {
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE, "{uri}");
        assert_eq!(
            res.headers()
                .get(header::CONNECTION)
                .and_then(|v| v.to_str().ok()),
            Some("close"),
            "{uri}"
        );
        let bytes = axum::body::to_bytes(res.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert_eq!(bytes.as_ref(), b"Payload Too Large", "{uri}");
    }

    fn padded_request_body(padding: usize) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "method": "eth_sendTransaction",
            "params": [format!("0x{}", "ab".repeat(padding))],
        }))
        .unwrap()
    }

    fn delegated(ephemeral: &str) -> AuthChain {
        use alloy_signer::SignerSync;
        let signer = crate::shared::signed_fetch::test_support::wallet();
        let message = format!(
            "Decentraland Login\nEphemeral address: {ephemeral}\nExpiration: 2100-01-01T00:00:00.000Z"
        );
        let signature = format!(
            "0x{}",
            hex::encode(
                signer
                    .sign_message_sync(message.as_bytes())
                    .unwrap()
                    .as_bytes()
            )
        );
        vec![
            crate::auth::AuthLink {
                link_type: crate::auth::AuthLinkType::SIGNER,
                payload: crate::shared::signed_fetch::test_support::address(),
                signature: None,
            },
            crate::auth::AuthLink {
                link_type: crate::auth::AuthLinkType::EcdsaEphemeral,
                payload: message,
                signature: Some(signature),
            },
        ]
    }

    async fn call(app: &Router, req: Request) -> (StatusCode, Value) {
        use tower::ServiceExt;
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn get_req(uri: &str) -> Request {
        Request::builder()
            .uri(uri)
            .header("x-real-ip", "203.0.113.9")
            .body(Body::empty())
            .unwrap()
    }

    fn contract_request(signature: &str) -> Vec<u8> {
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let chain =
            validation::contract_wallet::chain(&format!("{:#x}", ephemeral.address()), signature);
        serde_json::to_vec(
            &json!({ "method": "personal_sign", "params": ["hi"], "authChain": chain }),
        )
        .unwrap()
    }

    fn contract_outcome(signature: &str) -> Vec<u8> {
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        serde_json::to_vec(&json!({
            "sender": validation::contract_wallet::CONTRACT,
            "result": "0xsig",
            "authChain": validation::contract_wallet::chain(
                &format!("{:#x}", ephemeral.address()),
                signature,
            ),
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn contract_wallet_chains_need_the_validator() {
        use validation::contract_wallet::{SIGNATURE, Wallet};
        let state = crate::api::tests_support::state_without_db().await;
        let app = Router::new().nest("/auth-api", routes().with_state(state.clone()));
        let (status, body) = call(
            &app,
            json_post("/auth-api/requests", contract_request(SIGNATURE)),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(
            body["error"],
            "Contract wallet signature verification unavailable"
        );

        assert!(state.attach_eip1654(Some(std::sync::Arc::new(Wallet::default()))));
        let (status, body) = call(
            &app,
            json_post("/auth-api/requests", contract_request("0xbad0")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }

    /// An identity post from the contract wallet: its signed-fetch chain's
    /// contract link signed `header_sig`, its identity chain's `identity_sig`.
    fn contract_identity_post(header_sig: &str, identity_sig: &str, peer: Option<&str>) -> Request {
        use crate::shared::signed_fetch as sf;
        use alloy_signer::SignerSync;
        use validation::contract_wallet::chain;
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let eph_address = format!("{:#x}", ephemeral.address());
        let identity = json!({
            "ephemeralIdentity": { "address": eph_address, "privateKey": format!("0x{}", hex::encode(ephemeral.to_bytes())), "publicKey": "0x04" },
            "expiration": "2100-01-01T00:00:00.000Z",
            "authChain": chain(&eph_address, identity_sig),
        });
        let mut req = json_post(
            "/auth-api/identities",
            serde_json::to_vec(&json!({ "identity": identity })).unwrap(),
        );
        if let Some(peer) = peer {
            req = from_peer(req, peer);
        }
        let timestamp = Utc::now().timestamp_millis().to_string();
        let payload = sf::build_payload_v6("post", "/auth-api/identities", &timestamp, "{}");
        let signature = ephemeral.sign_message_sync(payload.as_bytes()).unwrap();
        let mut links = chain(&eph_address, header_sig);
        links.push(crate::auth::AuthLink {
            link_type: crate::auth::AuthLinkType::EcdsaSignedEntity,
            payload,
            signature: Some(signature.to_string()),
        });
        let headers = req.headers_mut();
        headers.insert(sf::AUTH_TIMESTAMP_HEADER, timestamp.parse().unwrap());
        headers.insert(sf::AUTH_METADATA_HEADER, "{}".parse().unwrap());
        for (i, link) in links.iter().enumerate() {
            headers.insert(
                axum::http::HeaderName::try_from(format!("{}{i}", sf::AUTH_CHAIN_HEADER_PREFIX))
                    .unwrap(),
                serde_json::to_string(link).unwrap().parse().unwrap(),
            );
        }
        req
    }

    #[tokio::test]
    async fn a_contract_wallet_identity_is_checked_without_the_rpc_until_its_owner_matches() {
        use validation::contract_wallet::{SIGNATURE, Unreachable, Wallet, chain};
        let state = crate::api::tests_support::state_without_db().await;
        let app = Router::new().nest("/auth-api", routes().with_state(state.clone()));
        let (status, err) = call(&app, contract_identity_post(SIGNATURE, SIGNATURE, None)).await;
        assert_eq!(
            (status, err["error"].as_str()),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Some("Contract wallet signature verification unavailable")
            ),
            "no validator"
        );

        let unreachable = crate::api::tests_support::state_without_db().await;
        assert!(unreachable.attach_eip1654(Some(std::sync::Arc::new(Unreachable))));
        let (status, err) = call(
            &Router::new().nest("/auth-api", routes().with_state(unreachable)),
            contract_identity_post(SIGNATURE, SIGNATURE, None),
        )
        .await;
        assert_eq!(
            (status, err["error"].as_str()),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Some("Contract wallet signature verification unavailable")
            ),
            "an RPC that cannot answer the signed fetch's contract link"
        );

        let wallet = std::sync::Arc::new(Wallet::default());
        assert!(state.attach_eip1654(Some(wallet.clone())));
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let eph_address = format!("{:#x}", ephemeral.address());
        let identity = json!({
            "ephemeralIdentity": { "address": eph_address, "privateKey": format!("0x{}", hex::encode(ephemeral.to_bytes())), "publicKey": "0x04" },
            "expiration": "2100-01-01T00:00:00.000Z",
            "authChain": chain(&eph_address, SIGNATURE),
        });
        let mut req = json_post(
            "/auth-api/identities",
            serde_json::to_vec(&json!({ "identity": identity })).unwrap(),
        );
        req.headers_mut().extend(
            crate::shared::signed_fetch::test_support::signed_headers(
                "post",
                "/auth-api/identities",
                "{}",
                true,
            )
            .await,
        );
        let (status, err) = call(&app, req).await;
        assert_eq!(
            (status, err["error"].as_str()),
            (
                StatusCode::FORBIDDEN,
                Some("Request sender does not match identity owner")
            )
        );
        assert_eq!(wallet.calls(), 0, "a 403 costs no contract call");

        let mut forged = contract_identity_post(SIGNATURE, SIGNATURE, None);
        let ts = forged.headers()[crate::shared::signed_fetch::AUTH_TIMESTAMP_HEADER]
            .to_str()
            .unwrap()
            .parse::<i64>()
            .unwrap();
        forged.headers_mut().insert(
            crate::shared::signed_fetch::AUTH_TIMESTAMP_HEADER,
            (ts + 1).to_string().parse().unwrap(),
        );
        let (status, err) = call(&app, forged).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{err}");
        assert_eq!(
            wallet.calls(),
            0,
            "a forged request chain costs no contract call"
        );

        let (status, err) = call(&app, contract_identity_post(SIGNATURE, "0xbad0", None)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        assert!(wallet.calls() > 0);
    }

    #[tokio::test]
    async fn a_network_that_spends_its_contract_checks_reaches_no_validator() {
        use validation::contract_wallet::{SIGNATURE, Wallet};
        let Some((db, state)) = replica().await else {
            return;
        };
        let wallet = std::sync::Arc::new(Wallet::default());
        assert!(state.attach_eip1654(Some(wallet.clone())));
        let app = app(&state);
        let mut refused = 0;
        let throttled = loop {
            let (status, err) = call(
                &app,
                contract_identity_post("0xbad0", SIGNATURE, Some("203.0.113.5:1")),
            )
            .await;
            if status != StatusCode::UNAUTHORIZED {
                break (status, err);
            }
            refused += 1;
            assert!(refused <= contract_checks::PER_SOURCE, "never throttled");
        };
        assert_eq!(
            (throttled.0, throttled.1["error"].as_str()),
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some(
                    "Too many contract wallet signature checks from this network, try again later"
                )
            ),
            "the signed-fetch chain is charged too"
        );
        assert_eq!(
            u32::try_from(wallet.calls()).unwrap(),
            contract_checks::PER_SOURCE,
            "each call is charged"
        );
        let asked = wallet.calls();
        let (status, _) = call(
            &app,
            contract_identity_post("0xbad0", SIGNATURE, Some("203.0.113.5:2")),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            wallet.calls(),
            asked,
            "a spent network reaches no validator"
        );
        let (status, _) = call(
            &app,
            contract_identity_post("0xbad0", SIGNATURE, Some("198.51.100.7:1")),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "another network is still asked"
        );
        assert!(wallet.calls() > asked);
        db.teardown().await;
    }

    #[tokio::test]
    async fn a_network_with_no_budget_left_is_refused_before_any_count() {
        use validation::contract_wallet::{SIGNATURE, Wallet};
        // No database behind this state: a count would answer 500.
        let state = crate::api::tests_support::state_without_db().await;
        let wallet = std::sync::Arc::new(Wallet::default());
        assert!(state.attach_eip1654(Some(wallet.clone())));
        for _ in 0..contract_checks::PER_SOURCE {
            assert!(
                state
                    .contract_checks
                    .charge(Some("203.0.113.5"), std::time::Instant::now())
                    .is_ok()
            );
        }
        let app = Router::new().nest("/auth-api", routes().with_state(state));
        let spent =
            Some("Too many contract wallet signature checks from this network, try again later");
        let (status, err) = call(
            &app,
            from_peer(
                json_post("/auth-api/requests", contract_request(SIGNATURE)),
                "203.0.113.5:1",
            ),
        )
        .await;
        assert_eq!(
            (status, err["error"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, spent)
        );
        let (status, err) = call(
            &app,
            contract_identity_post(SIGNATURE, SIGNATURE, Some("203.0.113.5:1")),
        )
        .await;
        assert_eq!(
            (status, err["error"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, spent)
        );
        assert_eq!(wallet.calls(), 0);
    }

    #[tokio::test]
    async fn a_network_at_its_identity_cap_spends_no_contract_call() {
        use validation::contract_wallet::{SIGNATURE, Wallet};
        let Some((db, state)) = replica().await else {
            return;
        };
        let wallet = std::sync::Arc::new(Wallet::default());
        assert!(state.attach_eip1654(Some(wallet.clone())));
        let app = app(&state);
        let now = now_micros();
        let mut conn = state.pool.acquire().await.unwrap();
        for i in 0..identities::MAX_IDENTITIES_PER_SOURCE {
            identities::insert_identity(
                &mut conn,
                &identities::IdentityRecord {
                    identity_id: format!("i{i}"),
                    identity: Value::Null,
                    ip_address: String::new(),
                    source: Some("203.0.113.5".into()),
                    is_mobile: false,
                    created_at: now,
                    expiration: now + Duration::seconds(3600),
                    auth_request_id: None,
                },
            )
            .await
            .unwrap();
        }
        drop(conn);
        let (status, err) = call(
            &app,
            contract_identity_post(SIGNATURE, SIGNATURE, Some("203.0.113.5:1")),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{err}");
        assert_eq!(wallet.calls(), 0);
        db.teardown().await;
    }

    #[tokio::test]
    async fn a_contract_wallet_request_is_created_with_the_contract_as_sender() {
        use validation::contract_wallet::{CONTRACT, SIGNATURE, Wallet};
        let Some((db, state)) = replica().await else {
            return;
        };
        let wallet = std::sync::Arc::new(Wallet::default());
        assert!(state.attach_eip1654(Some(wallet.clone())));
        let app = app(&state);
        let (status, created) = call(
            &app,
            json_post("/auth-api/requests", contract_request(SIGNATURE)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["requestId"].as_str().unwrap();
        let (status, recovered) = call(&app, get_req(&format!("/auth-api/v2/requests/{id}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(recovered["sender"], CONTRACT);

        let asked = wallet.calls();
        let (status, _) = call(
            &app,
            json_post(
                "/auth-api/v2/requests/8c545b52-c08e-4c39-a854-46e2b5b03c48/outcome",
                contract_outcome(SIGNATURE),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(wallet.calls(), asked, "an unknown id reaches no validator");

        let without_validator = self::app(&other_replica(&db).await);
        let (status, body) = call(
            &without_validator,
            json_post(
                &format!("/auth-api/v2/requests/{id}/outcome"),
                contract_outcome(SIGNATURE),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        let (status, body) = call(
            &app,
            json_post(
                &format!("/auth-api/v2/requests/{id}/outcome"),
                contract_outcome("0xbad0"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (status, body) = call(
            &app,
            json_post(
                &format!("/auth-api/v2/requests/{id}/outcome"),
                contract_outcome(SIGNATURE),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        db.teardown().await;
    }

    #[tokio::test]
    async fn a_spent_budget_says_whose_it_was() {
        for (spent, says) in [
            (
                Spent::Network,
                "Too many contract wallet signature checks from this network, try again later",
            ),
            (
                Spent::Replica,
                "Too many contract wallet signature checks on this node, try again later",
            ),
        ] {
            let res = chain_refused(ChainRefusal::Throttled(spent));
            assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
            let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()["error"],
                says
            );
        }
    }

    #[tokio::test]
    async fn a_malformed_chain_is_refused_before_the_network_count() {
        let state = crate::api::tests_support::state_without_db().await;
        let app = Router::new().nest("/auth-api", routes().with_state(state));
        let mut chain = delegated("0x00000000000000000000000000000000000000e1");
        chain[1].signature = Some(format!("0x{}", "11".repeat(65)));
        let body = serde_json::to_vec(
            &json!({ "method": "personal_sign", "params": ["hi"], "authChain": chain }),
        )
        .unwrap();
        let (status, err) = call(
            &app,
            from_peer(json_post("/auth-api/requests", body), "203.0.113.5:1"),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "no database behind this state: {err}"
        );
    }

    #[tokio::test]
    async fn a_network_that_spends_its_refused_contract_checks_posts_no_outcome() {
        use validation::contract_wallet::{SIGNATURE, Wallet};
        let Some((db, state)) = replica().await else {
            return;
        };
        let wallet = std::sync::Arc::new(Wallet::default());
        assert!(state.attach_eip1654(Some(wallet.clone())));
        let app = app(&state);
        let (status, created) = call(
            &app,
            from_peer(
                json_post("/auth-api/requests", contract_request(SIGNATURE)),
                "198.51.100.7:1",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let outcome = format!(
            "/auth-api/v2/requests/{}/outcome",
            created["requestId"].as_str().unwrap()
        );
        let post = |signature: &str, peer: &str| {
            from_peer(json_post(&outcome, contract_outcome(signature)), peer)
        };
        let before = wallet.calls();
        let mut refused = 0;
        while wallet.calls() - before < contract_checks::PER_SOURCE as usize {
            let (status, body) = call(&app, post("0xbad0", "203.0.113.5:1")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            refused += 1;
            assert!(refused <= contract_checks::PER_SOURCE);
        }
        let asked = wallet.calls();
        let (status, body) = call(&app, post(SIGNATURE, "203.0.113.5:2")).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
        assert_eq!(
            wallet.calls(),
            asked,
            "a spent network reaches no validator"
        );
        let (status, body) = call(&app, post(SIGNATURE, "198.51.100.7:2")).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "another network still answers: {body}"
        );
        db.teardown().await;
    }

    #[tokio::test]
    async fn only_the_fleet_owner_sweeps_shared_auth_rows_without_magic_credentials() {
        use crate::jobs::{JobState, Jobs, LeaseSettings};
        use std::time::Duration;

        let sweep_report = |jobs: &Jobs| {
            jobs.report()
                .into_iter()
                .find(|job| job.name == "auth-api-identity-sweep")
                .expect("registered Auth sweeper")
        };
        let Some((db, api)) = replica().await else {
            return;
        };
        let owner = other_replica(&db).await;
        assert!(owner.settings.magic_deletion.is_none());
        sqlx::query(
            "INSERT INTO explore_api.magic_deletion_attempts(token_key, address_key, requested_at)
             VALUES ('old', 'wallet', now() - interval '2 days'), ('new', 'wallet', now())",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let api_jobs = Jobs::with_leases(api.pool.clone(), LeaseSettings::default())
            .with_fleet_jobs(false)
            .with_first_pass_now(true);
        spawn_identity_sweeper(&api, &api_jobs);
        tokio::time::timeout(Duration::from_secs(5), async {
            while sweep_report(&api_jobs).state != JobState::StoodDown {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let owner_jobs = Jobs::with_leases(owner.pool.clone(), LeaseSettings::default())
            .with_first_pass_now(true);
        spawn_identity_sweeper(&owner, &owner_jobs);
        tokio::time::timeout(Duration::from_secs(10), async {
            while sweep_report(&owner_jobs).passes == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(sweep_report(&owner_jobs).last_error.is_none());
        let remaining: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT token_key FROM explore_api.magic_deletion_attempts")
                .fetch_all(&db.pool)
                .await
                .unwrap();
        assert_eq!(remaining, vec![b"new".to_vec()]);
        assert_eq!(sweep_report(&api_jobs).passes, 0);
        assert!(owner_jobs.shutdown(Duration::from_secs(5)).await.is_empty());
        assert!(api_jobs.shutdown(Duration::from_secs(5)).await.is_empty());
        db.teardown().await;
    }

    #[tokio::test]
    async fn socket_io_pushes_validation_and_outcome_written_by_another_replica() {
        use tower::ServiceExt;

        let Some((db, socket_state)) = replica().await else {
            return;
        };
        let jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
        socket_state.auth_sockets.spawn(&socket_state, &jobs);
        let socket_router = crate::api::router(socket_state.clone());
        let http_router = crate::api::router(other_replica(&db).await);
        let endpoint = "/auth-api/socket.io/?EIO=4&transport=polling";
        let exchange = |method: &'static str, uri: String, body: String| {
            let app = socket_router.clone();
            async move {
                let response = app
                    .oneshot(
                        Request::builder()
                            .method(method)
                            .uri(uri)
                            .header(header::ORIGIN, "https://decentraland.org")
                            .header(header::CONTENT_TYPE, "text/plain")
                            .body(Body::from(body))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = axum::body::to_bytes(response.into_body(), 65_536)
                    .await
                    .unwrap();
                String::from_utf8(bytes.to_vec()).unwrap()
            }
        };
        let open = exchange("GET", endpoint.into(), String::new()).await;
        let handshake: Value = serde_json::from_str(open.strip_prefix('0').unwrap()).unwrap();
        let session = format!("{endpoint}&sid={}", handshake["sid"].as_str().unwrap());
        exchange("POST", session.clone(), "40".into()).await;
        assert!(
            exchange("GET", session.clone(), String::new())
                .await
                .starts_with("40")
        );

        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let chain = delegated(&format!("{:#x}", ephemeral.address()));
        let request = json!(["request", {
            "method": "eth_sendTransaction", "params": [{}], "authChain": chain
        }]);
        exchange("POST", session.clone(), format!("421{request}")).await;
        let ack = loop {
            let packet = exchange("GET", session.clone(), String::new()).await;
            if packet != "2" {
                break packet;
            }
            exchange("POST", session.clone(), "3".into()).await;
        };
        let reply: Value = serde_json::from_str(
            ack.strip_prefix("431")
                .unwrap_or_else(|| panic!("expected request acknowledgement, got {ack:?}")),
        )
        .unwrap();
        let id = reply[0]["requestId"].as_str().unwrap();

        let path = format!("/auth-api/v2/requests/{id}");
        let (status, _) = call(
            &http_router,
            json_post(&format!("{path}/validation"), vec![]),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let push = exchange("GET", session.clone(), String::new()).await;
        let event: Value = serde_json::from_str(push.strip_prefix("42").unwrap()).unwrap();
        assert_eq!(
            event,
            json!(["request-validation-status", { "requestId": id, "code": reply[0]["code"] }])
        );

        let sender = "0x1234567890123456789012345678901234567890";
        let outcome = serde_json::to_vec(&json!({ "sender": sender, "result": null })).unwrap();
        let (status, _) = call(&http_router, json_post(&format!("{path}/outcome"), outcome)).await;
        assert_eq!(status, StatusCode::OK);
        let push = exchange("GET", session, String::new()).await;
        let event: Value = serde_json::from_str(push.strip_prefix("42").unwrap()).unwrap();
        assert_eq!(
            event,
            json!(["outcome", { "requestId": id, "sender": sender, "result": null }])
        );
        let (status, _) = call(&http_router, get_req(&format!("/auth-api/requests/{id}"))).await;
        assert_eq!(status, StatusCode::GONE);
        assert!(
            jobs.shutdown(std::time::Duration::from_secs(5))
                .await
                .is_empty()
        );
        db.teardown().await;
    }

    #[tokio::test]
    async fn a_null_result_is_delivered_as_null() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let chain = delegated(&format!("{:#x}", ephemeral.address()));
        let body = serde_json::to_vec(
            &json!({ "method": "eth_sendTransaction", "params": [{}], "authChain": chain }),
        )
        .unwrap();
        let (status, created) = call(&app, json_post("/auth-api/requests", body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["requestId"].as_str().unwrap().to_string();

        let outcome = serde_json::to_vec(
            &json!({ "sender": "0x1234567890123456789012345678901234567890", "result": null }),
        )
        .unwrap();
        let (status, body) = call(
            &app,
            json_post(&format!("/auth-api/v2/requests/{id}/outcome"), outcome),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, answered) = call(&app, get_req(&format!("/auth-api/requests/{id}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answered.get("result"), Some(&Value::Null), "{answered}");
        assert!(answered.get("error").is_none());
    }

    #[tokio::test]
    async fn a_sign_in_request_is_recovered_answered_and_fulfilled_once() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let chain = delegated(&format!("{:#x}", ephemeral.address()));
        let body = serde_json::to_vec(
            &json!({ "method": "personal_sign", "params": ["hello"], "authChain": chain }),
        )
        .unwrap();
        let (status, created) = call(&app, json_post("/auth-api/requests", body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["requestId"].as_str().unwrap().to_string();
        assert!(
            created["challenge"]
                .as_str()
                .unwrap()
                .contains(&format!("Request: {id}"))
        );

        let (status, recovered) = call(&app, get_req(&format!("/auth-api/v2/requests/{id}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(recovered["method"], "personal_sign");
        assert_eq!(
            recovered["sender"],
            crate::shared::signed_fetch::test_support::address()
        );
        let (status, _) = call(&app, get_req(&format!("/auth-api/requests/{id}"))).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "pending");

        let (status, _) = call(
            &app,
            json_post(
                &format!("/auth-api/v2/requests/{id}/validation"),
                Vec::new(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, v) = call(
            &app,
            get_req(&format!("/auth-api/v2/requests/{id}/validation")),
        )
        .await;
        assert_eq!(v["requiresValidation"], true);

        let sender = "0xabcdefABCDEFabcdefABCDEFabcdefABCDEFabcd";
        let outcome = serde_json::to_vec(&json!({ "sender": sender, "result": "0xsig" })).unwrap();
        let (status, _) = call(
            &app,
            json_post(
                &format!("/auth-api/v2/requests/{id}/outcome"),
                outcome.clone(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, again) = call(
            &app,
            json_post(&format!("/auth-api/v2/requests/{id}/outcome"), outcome),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
        let (status, answered) = call(&app, get_req(&format!("/auth-api/requests/{id}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answered["result"], "0xsig");
        assert_eq!(answered["sender"], sender);
        assert_eq!(answered["requestId"], id);
        let (status, gone) = call(&app, get_req(&format!("/auth-api/requests/{id}"))).await;
        assert_eq!(status, StatusCode::GONE);
        assert_eq!(
            gone["error"],
            format!("Request with id \"{id}\" has already been fulfilled")
        );
        let (status, _) = call(
            &app,
            get_req("/auth-api/requests/8c545b52-c08e-4c39-a854-46e2b5b03c48"),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        db.teardown().await;
    }

    #[tokio::test]
    async fn an_identity_is_parked_by_its_owner_and_picked_up_once_from_the_same_network() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let eph_address = format!("{:#x}", ephemeral.address());
        let identity = json!({
            "ephemeralIdentity": { "address": eph_address, "privateKey": format!("0x{}", hex::encode(ephemeral.to_bytes())), "publicKey": "0x04" },
            "expiration": "2100-01-01T00:00:00.000Z",
            "authChain": delegated(&eph_address),
        });
        let body = serde_json::to_vec(&json!({ "identity": identity })).unwrap();
        let unsigned = call(&app, json_post("/auth-api/identities", body.clone())).await;
        assert_eq!(
            (unsigned.0, unsigned.1["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("Invalid Auth Chain")),
            "{}",
            unsigned.1
        );

        let headers = crate::shared::signed_fetch::test_support::signed_headers(
            "post",
            "/auth-api/identities",
            "{}",
            true,
        )
        .await;
        let mut req = json_post("/auth-api/identities", body);
        req.headers_mut().extend(headers);
        let (status, created) = call(&app, req).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["identityId"].as_str().unwrap().to_string();
        assert_eq!(admin_list_identities(&state).await.1["count"], 1);

        let other_network = Request::builder()
            .uri(format!("/auth-api/identities/{id}"))
            .header("x-real-ip", "198.51.100.7")
            .body(Body::empty())
            .unwrap();
        let (status, err) = call(&app, other_network).await;
        assert_eq!(
            (status, err["error"].as_str()),
            (StatusCode::FORBIDDEN, Some("IP address mismatch"))
        );
        let (status, err) = call(&app, get_req(&format!("/auth-api/identities/{id}"))).await;
        assert_eq!(
            (status, err["error"].as_str()),
            (
                StatusCode::NOT_FOUND,
                Some("Identity was deleted due to IP mismatch")
            )
        );
        db.teardown().await;
    }

    fn from_peer(mut req: Request, peer: &str) -> Request {
        req.extensions_mut()
            .insert(ConnectInfo(peer.parse::<std::net::SocketAddr>().unwrap()));
        req
    }

    fn record(id: &str, source: &str, expiration: DateTime<Utc>) -> ChallengeRecord {
        ChallengeRecord {
            request_id: id.into(),
            method: "personal_sign".into(),
            params: Vec::new(),
            sender: Some("0x1234567890123456789012345678901234567890".into()),
            code: 1,
            challenge: String::new(),
            created_at: Utc::now(),
            expiration,
            requires_validation: false,
            status: ChallengeStatus::Pending,
            source: Some(source.into()),
        }
    }

    #[tokio::test]
    async fn a_network_is_capped_on_pending_requests_and_a_replayed_chain_locks_no_one_out() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let body = serde_json::to_vec(&json!({ "method": "personal_sign", "params": ["hi"], "authChain": delegated(&format!("{:#x}", ephemeral.address())) })).unwrap();
        let post = |peer: &str| from_peer(json_post("/auth-api/requests", body.clone()), peer);
        for _ in 0..MAX_REQUESTS_PER_SOURCE {
            let (status, created) = call(&app, post("203.0.113.5:4000")).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
        }
        let (status, _) = call(&app, post("203.0.113.5:4001")).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let wallet = std::sync::Arc::new(validation::contract_wallet::Wallet::default());
        assert!(state.attach_eip1654(Some(wallet.clone())));
        let (status, _) = call(
            &app,
            from_peer(
                json_post(
                    "/auth-api/requests",
                    contract_request(validation::contract_wallet::SIGNATURE),
                ),
                "203.0.113.5:4001",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            wallet.calls(),
            0,
            "a network over its cap reaches no validator"
        );
        let (status, _) = call(&app, post("198.51.100.7:4000")).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "the same chain from another network is not refused"
        );
        let (status, _) = call(&app, json_post("/auth-api/requests", body.clone())).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "a request without a source has no per-network cap"
        );
        for _ in 0..MAX_REQUESTS_PER_SOURCE {
            let (status, _) = call(&app, post("10.0.0.9:4000")).await;
            assert_eq!(
                status,
                StatusCode::CREATED,
                "an unlisted private gateway does not put every client in one bucket"
            );
        }

        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT request_id FROM explore_api.auth_requests WHERE source = '203.0.113.5'",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let outcome = serde_json::to_vec(
            &json!({ "sender": "0x1234567890123456789012345678901234567890", "error": { "code": 1, "message": "no" } }),
        )
        .unwrap();
        for id in &ids {
            let (status, _) = call(
                &app,
                json_post(
                    &format!("/auth-api/v2/requests/{id}/outcome"),
                    outcome.clone(),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }
        let (status, _) = call(&app, post("203.0.113.5:4002")).await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "an answer posted to the request does not free its slot"
        );
        for id in &ids {
            let (status, _) = call(&app, get_req(&format!("/auth-api/requests/{id}"))).await;
            assert_eq!(status, StatusCode::OK, "the requester picks up its outcome");
        }
        let (status, _) = call(&app, post("203.0.113.5:4003")).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "a delivered outcome frees the slot"
        );
        let (status, _) = call(&app, get_req(&format!("/auth-api/requests/{}", ids[0]))).await;
        assert_eq!(
            status,
            StatusCode::GONE,
            "a delivered request still answers 410"
        );
        db.teardown().await;
    }

    #[test]
    fn an_untrusted_private_peer_without_x_real_ip_warns() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let peer = |s: &str| Some(s.parse::<std::net::SocketAddr>().unwrap());
        let warned = AtomicBool::new(false);
        let public = request_source_with(&HeaderMap::new(), peer("203.0.113.5:1"), &[], &warned);
        assert_eq!(public.as_deref(), Some("203.0.113.5"));
        assert!(
            !warned.load(Ordering::Relaxed),
            "a public peer is not warned about"
        );
        let private = request_source_with(&HeaderMap::new(), peer("172.17.0.1:1"), &[], &warned);
        assert_eq!(private, None);
        assert!(warned.load(Ordering::Relaxed));
    }

    #[test]
    fn the_untrusted_peer_warning_is_logged_once() {
        let warned = std::sync::atomic::AtomicBool::new(false);
        let peer: std::net::IpAddr = "10.0.0.5".parse().unwrap();
        assert!(warn_untrusted_internal_peer_once(peer, &warned));
        assert!(!warn_untrusted_internal_peer_once(peer, &warned));
    }

    #[test]
    fn request_sources_group_ipv6_by_64_and_trust_only_listed_proxies() {
        let none = HeaderMap::new();
        let peer = |s: &str| Some(s.parse::<std::net::SocketAddr>().unwrap());
        assert_eq!(
            request_source(&none, peer("[2001:db8:1:2::9]:1"), &[]),
            request_source(&none, peer("[2001:db8:1:2:abcd::1]:1"), &[])
        );
        assert_ne!(
            request_source(&none, peer("[2001:db8:1:2::9]:1"), &[]),
            request_source(&none, peer("[2001:db8:1:3::9]:1"), &[])
        );
        let spoofed = headers(&[("x-real-ip", "198.51.100.7")]);
        assert_eq!(
            request_source(&spoofed, peer("203.0.113.5:1"), &[]).as_deref(),
            Some("203.0.113.5"),
            "a public untrusted peer's header is ignored"
        );
        let proxies = ["10.0.0.0/8".parse().unwrap()];
        assert_eq!(
            request_source(&spoofed, peer("10.0.0.5:1"), &proxies).as_deref(),
            Some("198.51.100.7")
        );
        assert_eq!(
            request_source(&none, peer("10.0.0.5:1"), &proxies).as_deref(),
            Some("10.0.0.5"),
            "a trusted proxy without X-Real-IP is its own source"
        );
        assert_eq!(
            request_source(&spoofed, peer("10.0.0.5:1"), &[]),
            None,
            "an unlisted private gateway gives no source"
        );
        assert_eq!(request_source(&spoofed, None, &proxies), None);
    }

    /// `n` pending requests `r0..`, each from its own network, expiring at
    /// `expiration`, created a second apart (`r0` oldest), in one statement.
    async fn seed_requests(
        state: &AppState,
        n: usize,
        status: ChallengeStatus,
        expiration: DateTime<Utc>,
        now: DateTime<Utc>,
    ) {
        sqlx::query(
            "INSERT INTO explore_api.auth_requests (request_id, method, params, sender, code, \
             challenge, created_at, expiration, status, source) \
             SELECT 'r' || i, 'personal_sign', '[]', NULL, 1, '', \
                    $3 - make_interval(secs => $1 - i), $2, $4, 's' || i \
             FROM generate_series(0, $1 - 1) AS i",
        )
        .bind(i32::try_from(n).unwrap())
        .bind(naive(expiration))
        .bind(naive(now))
        .bind(status.as_str())
        .execute(&state.pool)
        .await
        .unwrap();
    }

    async fn refusal(
        state: &AppState,
        source: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<StatusCode> {
        let mut tx = begin_admission(&state.pool).await.unwrap();
        admission_lock(&mut tx, REQUEST_ADMISSION_LOCK)
            .await
            .unwrap();
        let refused = request_capacity_refusal(&mut tx, source, now)
            .await
            .unwrap()
            .map(|r| r.status());
        tx.commit().await.unwrap();
        refused
    }

    async fn request_ids(state: &AppState) -> Vec<String> {
        sqlx::query_scalar("SELECT request_id FROM explore_api.auth_requests ORDER BY request_id")
            .fetch_all(&state.pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn the_global_cap_counts_only_unexpired_requests() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let now = now_micros();
        seed_requests(
            &state,
            MAX_PENDING_REQUESTS,
            ChallengeStatus::Pending,
            now - Duration::seconds(1),
            now,
        )
        .await;
        assert_eq!(
            refusal(&state, Some("new"), now).await,
            None,
            "expired requests hold no slot"
        );
        seed_requests(
            &state,
            MAX_PENDING_REQUESTS,
            ChallengeStatus::Pending,
            now + Duration::seconds(REQUEST_TTL_SECONDS),
            now,
        )
        .await;
        assert_eq!(
            refusal(&state, None, now).await,
            Some(StatusCode::SERVICE_UNAVAILABLE)
        );
        db.teardown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn concurrent_creates_on_two_replicas_never_overshoot_a_network_cap() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let replicas = [app(&state), app(&other_replica(&db).await)];
        let now = now_micros();
        let mut conn = state.pool.acquire().await.unwrap();
        for i in 0..MAX_REQUESTS_PER_SOURCE - 3 {
            let id = format!("r{i}");
            insert_request(
                &mut conn,
                &record(
                    &id,
                    "203.0.113.5",
                    now + Duration::seconds(REQUEST_TTL_SECONDS),
                ),
            )
            .await
            .unwrap();
        }
        drop(conn);
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let body = serde_json::to_vec(&json!({ "method": "personal_sign", "params": ["hi"], "authChain": delegated(&format!("{:#x}", ephemeral.address())) })).unwrap();
        let calls: Vec<_> = (0..32)
            .map(|i| {
                let app = replicas[i % 2].clone();
                let req = from_peer(
                    json_post("/auth-api/requests", body.clone()),
                    &format!("203.0.113.5:{}", 5000 + i),
                );
                tokio::spawn(async move { call(&app, req).await.0 })
            })
            .collect();
        let mut created = 0;
        for call in calls {
            let status = call.await.unwrap();
            if status == StatusCode::CREATED {
                created += 1;
            } else {
                assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            }
        }
        assert_eq!(created, 3, "only the free slots are taken");
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM explore_api.auth_requests WHERE source = '203.0.113.5'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(held, casts::len_i64(MAX_REQUESTS_PER_SOURCE));
        db.teardown().await;
    }

    #[tokio::test]
    async fn delivered_requests_go_first_when_the_relay_is_full() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let now = now_micros();
        let live = now + Duration::seconds(REQUEST_TTL_SECONDS);
        seed_requests(
            &state,
            MAX_PENDING_REQUESTS,
            ChallengeStatus::Fulfilled,
            live,
            now,
        )
        .await;
        assert_eq!(refusal(&state, Some("new"), now).await, None);
        let ids = request_ids(&state).await;
        assert_eq!(
            ids.len(),
            MAX_PENDING_REQUESTS - 1,
            "only enough delivered records go to admit one more"
        );
        assert!(
            !ids.iter().any(|id| id == "r0"),
            "the oldest delivered record goes first"
        );
        assert!(ids.iter().any(|id| id == "r1"));
        db.teardown().await;
    }

    #[tokio::test]
    async fn the_sweep_removes_expired_requests() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let now = now_micros();
        let mut conn = state.pool.acquire().await.unwrap();
        for (id, expiration) in [
            ("old", now - Duration::seconds(300)),
            ("just-expired", now - Duration::seconds(1)),
            ("live", now + Duration::seconds(60)),
        ] {
            insert_request(&mut conn, &record(id, "", expiration))
                .await
                .unwrap();
        }
        assert_eq!(sweep_expired_requests(&mut conn, now).await.unwrap(), 2);
        assert_eq!(
            sweep_expired_requests(&mut conn, now).await.unwrap(),
            0,
            "a second sweep, as another replica runs it, finds nothing"
        );
        drop(conn);
        assert_eq!(request_ids(&state).await, ["live"]);
        db.teardown().await;
    }

    #[tokio::test]
    async fn a_network_is_capped_on_pending_identities_but_a_signer_is_not() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let post = || async {
            let ephemeral = alloy_signer_local::PrivateKeySigner::random();
            let eph_address = format!("{:#x}", ephemeral.address());
            let identity = json!({
                "ephemeralIdentity": { "address": eph_address, "privateKey": format!("0x{}", hex::encode(ephemeral.to_bytes())), "publicKey": "0x04" },
                "expiration": "2100-01-01T00:00:00.000Z",
                "authChain": delegated(&eph_address),
            });
            let body = serde_json::to_vec(&json!({ "identity": identity })).unwrap();
            let headers = crate::shared::signed_fetch::test_support::signed_headers(
                "post",
                "/auth-api/identities",
                "{}",
                true,
            )
            .await;
            let mut req = json_post("/auth-api/identities", body);
            req.headers_mut().extend(headers);
            req
        };
        for _ in 0..8 {
            let (status, body) = call(&app, from_peer(post().await, "198.51.100.7:1")).await;
            assert_eq!(
                status,
                StatusCode::CREATED,
                "one signer is not capped: {body}"
            );
        }
        let now = now_micros();
        let mut conn = state.pool.acquire().await.unwrap();
        for i in 0..identities::MAX_IDENTITIES_PER_SOURCE {
            identities::insert_identity(
                &mut conn,
                &identities::IdentityRecord {
                    identity_id: format!("i{i}"),
                    identity: Value::Null,
                    ip_address: String::new(),
                    source: Some("203.0.113.5".into()),
                    is_mobile: false,
                    created_at: now,
                    expiration: now + Duration::seconds(3600),
                    auth_request_id: None,
                },
            )
            .await
            .unwrap();
        }
        drop(conn);
        let (status, _) = call(&app, from_peer(post().await, "203.0.113.5:1")).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let (status, _) = call(&app, from_peer(post().await, "198.51.100.7:2")).await;
        assert_eq!(status, StatusCode::CREATED);
        db.teardown().await;
    }

    #[tokio::test]
    async fn the_console_calls_list_and_revoke_pending_requests() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let body = serde_json::to_vec(&json!({ "method": "eth_signTypedData_v4", "params": [], "authChain": delegated(&format!("{:#x}", ephemeral.address())) })).unwrap();
        let (_, created) = call(&app, json_post("/auth-api/requests", body)).await;
        let id = created["requestId"].as_str().unwrap().to_string();
        assert_eq!(admin_list_challenges(&state).await.1["count"], 1);
        assert_eq!(
            admin_get_challenge(&state, &id).await.1["status"],
            "pending"
        );
        assert_eq!(admin_revoke_challenge(&state, &id).await.0, StatusCode::OK);
        assert_eq!(
            admin_revoke_challenge(&state, &id).await.0,
            StatusCode::NOT_FOUND
        );
        let (status, _) = call(&app, get_req(&format!("/auth-api/v2/requests/{id}"))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        db.teardown().await;
    }

    fn request_body() -> Vec<u8> {
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let chain = delegated(&format!("{:#x}", ephemeral.address()));
        serde_json::to_vec(
            &json!({ "method": "personal_sign", "params": ["hello"], "authChain": chain }),
        )
        .unwrap()
    }

    async fn identity_post() -> Request {
        identity_post_with(json!({})).await
    }

    /// An identity create whose body also carries `extra`'s fields.
    async fn identity_post_with(extra: Value) -> Request {
        let ephemeral = alloy_signer_local::PrivateKeySigner::random();
        let eph_address = format!("{:#x}", ephemeral.address());
        let identity = json!({
            "ephemeralIdentity": { "address": eph_address, "privateKey": format!("0x{}", hex::encode(ephemeral.to_bytes())), "publicKey": "0x04" },
            "expiration": "2100-01-01T00:00:00.000Z",
            "authChain": delegated(&eph_address),
        });
        let mut body = json!({ "identity": identity });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let body = serde_json::to_vec(&body).unwrap();
        let headers = crate::shared::signed_fetch::test_support::signed_headers(
            "post",
            "/auth-api/identities",
            "{}",
            true,
        )
        .await;
        let mut req = json_post("/auth-api/identities", body);
        req.headers_mut().extend(headers);
        req
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_request_created_on_one_replica_is_recovered_answered_and_polled_on_another() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let (a, b) = (app(&state), app(&other_replica(&db).await));
        let (status, created) = call(&a, json_post("/auth-api/requests", request_body())).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["requestId"].as_str().unwrap().to_string();

        let (status, recovered) = call(&b, get_req(&format!("/auth-api/v2/requests/{id}"))).await;
        assert_eq!(status, StatusCode::OK, "{recovered}");
        assert_eq!(recovered["code"], created["code"]);
        assert_eq!(recovered["challenge"], created["challenge"]);
        assert_eq!(recovered["expiration"], created["expiration"]);
        assert_eq!(recovered["params"], json!(["hello"]));
        let (status, _) = call(&a, get_req(&format!("/auth-api/requests/{id}"))).await;
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "pending on the other replica"
        );

        let validation = format!("/auth-api/v2/requests/{id}/validation");
        let (status, _) = call(&b, json_post(&validation, Vec::new())).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, v) = call(&a, get_req(&validation)).await;
        assert_eq!(v["requiresValidation"], true);

        let outcome = serde_json::to_vec(
            &json!({ "sender": "0x1234567890123456789012345678901234567890", "result": "0xsig" }),
        )
        .unwrap();
        let path = format!("/auth-api/v2/requests/{id}/outcome");
        let (status, _) = call(&b, json_post(&path, outcome.clone())).await;
        assert_eq!(status, StatusCode::OK);
        let (status, again) = call(&a, json_post(&path, outcome)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
        assert_eq!(
            again["error"],
            format!("Request with id \"{id}\" already has a response")
        );

        let polls: Vec<_> = [a.clone(), b.clone()]
            .into_iter()
            .map(|app| {
                let req = get_req(&format!("/auth-api/requests/{id}"));
                tokio::spawn(async move { call(&app, req).await })
            })
            .collect();
        let mut answers = Vec::new();
        for poll in polls {
            answers.push(poll.await.unwrap());
        }
        answers.sort_by_key(|(status, _)| status.as_u16());
        assert_eq!(answers[0].0, StatusCode::OK, "one poller gets the outcome");
        assert_eq!(answers[0].1["result"], "0xsig");
        assert_eq!(answers[0].1["requestId"], id);
        assert_eq!(
            answers[0].1["sender"],
            "0x1234567890123456789012345678901234567890"
        );
        assert_eq!(
            answers[1].0,
            StatusCode::GONE,
            "the other finds it delivered"
        );
        assert_eq!(
            answers[1].1["error"],
            format!("Request with id \"{id}\" has already been fulfilled")
        );
        let (status, _) = call(&b, get_req(&format!("/auth-api/v2/requests/{id}"))).await;
        assert_eq!(status, StatusCode::GONE);
        let kept: (String, String, Option<String>) = sqlx::query_as(
            "SELECT params::text, challenge, outcome::text FROM explore_api.auth_requests \
             WHERE request_id = $1",
        )
        .bind(&id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(
            kept,
            ("[]".into(), String::new(), None),
            "a delivered request keeps nothing but its 410"
        );
        db.teardown().await;
    }

    #[tokio::test]
    async fn an_expired_request_answers_404_on_any_replica() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let (a, b) = (app(&state), app(&other_replica(&db).await));
        let now = now_micros();
        let mut conn = state.pool.acquire().await.unwrap();
        insert_request(
            &mut conn,
            &record("expired", "203.0.113.5", now - Duration::seconds(1)),
        )
        .await
        .unwrap();
        drop(conn);
        let (status, body) = call(&b, get_req("/auth-api/v2/requests/expired")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "Request with id \"expired\" not found");
        let (status, _) = call(&a, get_req("/auth-api/requests/expired")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        db.teardown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_identity_parked_on_one_replica_is_picked_up_once_on_another() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let (a, b) = (app(&state), app(&other_replica(&db).await));
        let (status, created) = call(&a, identity_post().await).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["identityId"].as_str().unwrap().to_string();
        let (status, picked) = call(&b, get_req(&format!("/auth-api/identities/{id}"))).await;
        assert_eq!(status, StatusCode::OK, "{picked}");
        assert_eq!(picked["identity"]["expiration"], "2100-01-01T00:00:00.000Z");
        let (status, again) = call(&a, get_req(&format!("/auth-api/identities/{id}"))).await;
        assert_eq!(
            (status, again["error"].as_str()),
            (StatusCode::NOT_FOUND, Some("Identity was already consumed"))
        );

        let (_, created) = call(&b, identity_post().await).await;
        let id = created["identityId"].as_str().unwrap().to_string();
        let pickups: Vec<_> = [a.clone(), b.clone(), a.clone(), b.clone()]
            .into_iter()
            .map(|app| {
                let req = get_req(&format!("/auth-api/identities/{id}"));
                tokio::spawn(async move { call(&app, req).await })
            })
            .collect();
        let mut answers = Vec::new();
        for pickup in pickups {
            answers.push(pickup.await.unwrap());
        }
        let delivered = answers
            .iter()
            .filter(|(status, _)| *status == StatusCode::OK)
            .count();
        assert_eq!(delivered, 1, "{answers:?}");
        for (status, body) in answers.iter().filter(|(s, _)| *s != StatusCode::OK) {
            assert_eq!(
                (*status, body["error"].as_str()),
                (StatusCode::NOT_FOUND, Some("Identity was already consumed"))
            );
        }
        db.teardown().await;
    }

    #[tokio::test]
    async fn auth_routes_use_the_allowlist_for_preflight_and_responses() {
        use tower::ServiceExt;
        let state = crate::api::tests_support::state_without_db().await;
        let app = crate::api::router(state);
        for (origin, allowed) in [
            ("https://decentraland.org", true),
            ("http://localhost:3000", true),
            ("https://decentraland.org.example.com", false),
            ("null", false),
        ] {
            let preflight = Request::builder()
                .method("OPTIONS")
                .uri("/auth-api/identities/0f007385-b6f9-44b7-aeb2-748605afe1a9")
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .header(
                    header::ACCESS_CONTROL_REQUEST_HEADERS,
                    "x-identity-verifier",
                )
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(preflight).await.unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            assert_eq!(
                response.headers().get(header::ACCESS_CONTROL_ALLOW_HEADERS),
                allowed
                    .then(|| HeaderValue::from_static("x-identity-verifier"))
                    .as_ref(),
            );
            let request = Request::builder()
                .uri("/auth-api/health")
                .header(header::ORIGIN, origin)
                .body(Body::empty())
                .unwrap();
            for response in [response, app.clone().oneshot(request).await.unwrap()] {
                assert_eq!(
                    response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                    allowed.then(|| HeaderValue::from_static(origin)).as_ref(),
                );
            }
        }
    }

    #[tokio::test]
    async fn invalid_json_bodies_use_the_relay_error_envelope() {
        let state = crate::api::tests_support::state_without_db().await;
        let app = app(&state);
        for uri in [
            "/auth-api/requests",
            "/auth-api/requests/test",
            "/auth-api/v2/requests/test/outcome",
        ] {
            for request in [
                json_post(uri, b"{".to_vec()),
                json_post(uri, b"[]".to_vec()),
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .body(Body::from("{}"))
                    .unwrap(),
            ] {
                let (status, body) = call(&app, request).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
                assert_eq!(
                    body,
                    json!({ "error": "Bad request", "message": "Invalid JSON body" })
                );
            }
        }
        let signed = crate::shared::signed_fetch::test_support::signed_headers(
            "post",
            "/auth-api/identities",
            "{}",
            true,
        )
        .await;
        for mut request in [
            json_post("/auth-api/identities", b"{".to_vec()),
            json_post("/auth-api/identities", b"[]".to_vec()),
            Request::builder()
                .method("POST")
                .uri("/auth-api/identities")
                .body(Body::from("{}"))
                .unwrap(),
        ] {
            request.headers_mut().extend(signed.clone());
            let (status, body) = call(&app, request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(
                body,
                json!({ "error": "Bad request", "message": "Invalid JSON body" })
            );
        }
    }

    #[tokio::test]
    async fn unsigned_identity_posts_fail_auth_before_json_parsing() {
        let state = crate::api::tests_support::state_without_db().await;
        let app = app(&state);
        for request in [
            json_post("/auth-api/identities", b"{}".to_vec()),
            json_post("/auth-api/identities", b"{".to_vec()),
            json_post("/auth-api/identities", b"[]".to_vec()),
        ] {
            let (status, body) = call(&app, request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(
                body,
                json!({
                    "error": "Invalid Auth Chain",
                    "message": "This endpoint requires a signed fetch request. See ADR-44.",
                })
            );
        }
        let bad_sig = crate::shared::signed_fetch::test_support::signed_headers(
            "post",
            "/auth-api/wrong",
            "{}",
            true,
        )
        .await;
        let mut req = json_post("/auth-api/identities", b"{".to_vec());
        req.headers_mut().extend(bad_sig);
        let (status, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    }

    #[tokio::test]
    async fn request_json_is_decoded_without_a_json_content_type() {
        let state = crate::api::tests_support::state_without_db().await;
        let app = app(&state);
        for content_type in [None, Some("text/plain")] {
            let mut request = Request::builder().method("POST").uri("/auth-api/requests");
            if let Some(content_type) = content_type {
                request = request.header(header::CONTENT_TYPE, content_type);
            }
            let request = request
                .body(Body::from(r#"{"method":"eth_sendTransaction"}"#))
                .unwrap();
            let (status, body) = call(&app, request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body, json!({ "error": "params is required" }));
        }
    }

    /// An identity bound to a deep-link request is served to the verifier it
    /// was derived from, from any network; a pickup with a wrong verifier or
    /// none, from the same IP, another network or a mobile create, is refused
    /// (401) and leaves it parked.
    #[tokio::test]
    async fn a_bound_identity_is_served_only_to_its_verifier() {
        let Some(db) = scratch_database().await else {
            return;
        };
        const VERIFIER: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        const OTHER: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let pickup = |id: &str, ip: &str, verifier: Option<&str>| {
            let mut req = Request::builder()
                .uri(format!("/auth-api/identities/{id}"))
                .header("x-real-ip", ip);
            if let Some(verifier) = verifier {
                req = req.header("x-identity-verifier", verifier);
            }
            req.body(Body::empty()).unwrap()
        };
        let bound = json!({ "authRequestId": "0F007385-B6F9-44B7-AEB2-748605AFE1A9" });

        let state = state_on_pool(db.pool.clone()).await;
        let main = app(&state);
        let (status, body) = call(
            &main,
            identity_post_with(json!({ "authRequestId": "not-a-uuid" })).await,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        let (status, created) = call(&main, identity_post_with(bound.clone()).await).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["identityId"].as_str().unwrap().to_string();
        let (status, body) = call(&main, pickup(&id, "203.0.113.9", Some(OTHER))).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("Invalid identity verifier"))
        );
        for ip in ["203.0.113.9", "198.51.100.7"] {
            let (status, body) = call(&main, pickup(&id, ip, None)).await;
            assert_eq!(
                (status, body["error"].as_str()),
                (StatusCode::UNAUTHORIZED, Some("Invalid identity verifier")),
                "{ip}"
            );
        }
        let (status, body) = call(&main, pickup(&id, "198.51.100.7", Some(VERIFIER))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = call(&main, pickup(&id, "203.0.113.9", Some(VERIFIER))).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some("Identity was already consumed"))
        );

        // An identity with no binding keeps the IP check, verifier or not.
        let (_, created) = call(&main, identity_post().await).await;
        let id = created["identityId"].as_str().unwrap().to_string();
        let (status, _) = call(&main, pickup(&id, "198.51.100.7", Some(VERIFIER))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body) = call(&main, pickup(&id, "203.0.113.9", None)).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (
                StatusCode::NOT_FOUND,
                Some("Identity was deleted due to IP mismatch")
            )
        );

        // A mobile create skips the IP check but not the verifier.
        let mut mobile = bound.clone();
        mobile["isMobile"] = json!(true);
        let (_, created) = call(&main, identity_post_with(mobile).await).await;
        let id = created["identityId"].as_str().unwrap().to_string();
        let (status, _) = call(&main, pickup(&id, "198.51.100.7", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body) = call(&main, pickup(&id, "198.51.100.7", Some(VERIFIER))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        db.teardown().await;
    }

    #[tokio::test]
    async fn expired_identities_and_aged_tombstones_are_swept() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let (a, b) = (app(&state), app(&other_replica(&db).await));
        let now = now_micros();
        let ids = [
            "8c545b52-c08e-4c39-a854-46e2b5b03c48",
            "9d545b52-c08e-4c39-a854-46e2b5b03c48",
        ];
        let mut conn = state.pool.acquire().await.unwrap();
        for id in ids {
            identities::insert_identity(
                &mut conn,
                &identities::IdentityRecord {
                    identity_id: id.into(),
                    identity: json!({}),
                    ip_address: "203.0.113.9".into(),
                    source: None,
                    is_mobile: false,
                    created_at: now - Duration::seconds(3601),
                    expiration: now - Duration::seconds(1),
                    auth_request_id: None,
                },
            )
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO explore_api.auth_identity_tombstones (identity_id, created_at) \
                 VALUES ($1, $2)",
            )
            .bind(id)
            .bind(naive(now - Duration::seconds(3601)))
            .execute(&mut *conn)
            .await
            .unwrap();
        }
        let (status, body) = call(&a, get_req(&format!("/auth-api/identities/{}", ids[0]))).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::GONE, Some("Identity has expired")),
            "an expired identity read before the sweep"
        );
        let (status, body) = call(&b, get_req(&format!("/auth-api/identities/{}", ids[0]))).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some("Identity has expired"))
        );

        assert_eq!(sweep_expired_identities(&mut conn, now).await.unwrap(), 1);
        assert_eq!(sweep_expired_identities(&mut conn, now).await.unwrap(), 0);
        let (status, body) = call(&b, get_req(&format!("/auth-api/identities/{}", ids[1]))).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some("Identity was evicted"))
        );
        assert_eq!(
            body["createdAt"],
            json!(now - Duration::seconds(3601)),
            "the tombstone keeps its creation"
        );

        let later = now + Duration::days(14);
        assert_eq!(
            sweep_identity_tombstones(&mut conn, later).await.unwrap(),
            2
        );
        assert_eq!(
            sweep_identity_tombstones(&mut conn, later).await.unwrap(),
            0
        );
        drop(conn);
        let (status, body) = call(&a, get_req(&format!("/auth-api/identities/{}", ids[1]))).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some("Identity not found"))
        );
        db.teardown().await;
    }

    #[test]
    fn body_cap_matches_the_upstream_shared_route_cap() {
        assert_eq!(DEFAULT_BODY_SIZE_BYTES, 16 * 1024);
    }

    #[tokio::test]
    async fn oversized_bodies_are_refused_on_every_posting_route() {
        use tower::ServiceExt;

        let app = router().await;
        let oversized = padded_request_body(DEFAULT_BODY_SIZE_BYTES);
        assert!(oversized.len() > DEFAULT_BODY_SIZE_BYTES);

        for uri in [
            "/requests",
            "/requests/8c545b52-c08e-4c39-a854-46e2b5b03c48",
            "/v2/requests/8c545b52-c08e-4c39-a854-46e2b5b03c48/outcome",
            "/v2/requests/8c545b52-c08e-4c39-a854-46e2b5b03c48/validation",
            "/identities",
        ] {
            let res = app
                .clone()
                .oneshot(json_post(uri, oversized.clone()))
                .await
                .unwrap();
            assert_upstream_payload_too_large(res, uri).await;
        }
    }

    #[tokio::test]
    async fn an_oversized_body_is_refused_on_a_reading_free_get_route() {
        use tower::ServiceExt;

        let app = router().await;
        let oversized = padded_request_body(DEFAULT_BODY_SIZE_BYTES);
        let uri = "/requests/8c545b52-c08e-4c39-a854-46e2b5b03c48";

        let res = app
            .oneshot(json_request("GET", uri, oversized))
            .await
            .unwrap();
        assert_upstream_payload_too_large(res, uri).await;
    }

    #[tokio::test]
    async fn an_undeclared_oversized_body_is_refused_with_the_same_envelope() {
        use tower::ServiceExt;

        let app = router().await;
        let uri = "/requests";
        let req = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-real-ip", "203.0.113.9")
            .body(Body::from(padded_request_body(DEFAULT_BODY_SIZE_BYTES)))
            .unwrap();

        let res = app.oneshot(req).await.unwrap();
        assert_upstream_payload_too_large(res, uri).await;
    }

    #[tokio::test]
    async fn a_body_of_exactly_the_cap_is_not_refused() {
        use tower::ServiceExt;

        let app = router().await;
        let at_cap = vec![b' '; DEFAULT_BODY_SIZE_BYTES];

        let res = app.oneshot(json_post("/requests", at_cap)).await.unwrap();
        assert_ne!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn bodies_under_the_cap_reach_the_handler() {
        use tower::ServiceExt;

        let app = router().await;
        let accepted = padded_request_body(1024);
        assert!(accepted.len() < DEFAULT_BODY_SIZE_BYTES);

        let res = app.oneshot(json_post("/requests", accepted)).await.unwrap();
        assert_ne!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    // A request whose call the transactions relay took (`shared::auth_relays`).

    const RELAY_SENDER: &str = "0x1234567890123456789012345678901234567890";
    /// The contract `relayed_request` reviews a call to.
    const RELAY_CONTRACT: &str = "0x00000000000000000000000000000000000000c1";

    /// A relay claim to seed: its state, its hash, and how long it stays in flight.
    type ClaimSeed<'a> = (&'a str, Option<&'a str>, Duration);

    /// A pending request for `RELAY_SENDER` reviewing a call to `RELAY_CONTRACT` with data
    /// `0x02`, with a relay claim seeded as `claim` when one is given; its id.
    async fn relayed_request(state: &AppState, claim: Option<ClaimSeed<'_>>) -> String {
        let id = Uuid::new_v4().to_string();
        let now = now_micros();
        let params = json!([{ "to": RELAY_CONTRACT, "data": "0x02" }]);
        sqlx::query(
            "INSERT INTO explore_api.auth_requests (request_id, method, params, sender, code, \
             challenge, created_at, expiration, requires_validation, status, source) \
             VALUES ($1, 'eth_sendTransaction', $5::json, $2, 1, 'c', $3, $4, false, 'pending', \
                     NULL)",
        )
        .bind(&id)
        .bind(RELAY_SENDER)
        .bind(naive(now))
        .bind(naive(now + Duration::minutes(5)))
        .bind(params.to_string())
        .execute(&state.pool)
        .await
        .unwrap();
        if let Some((claim_state, tx_hash, in_flight_for)) = claim {
            sqlx::query(
                "INSERT INTO explore_api.auth_request_relays \
                 (request_id, call_hash, reviewed_call, verified_as, token, state, tx_hash, \
                  claimed_at, in_flight_until) \
                 VALUES ($1, '0x00', '0x00', '0:0x00:s', 'session', $2, $3, $4, $5)",
            )
            .bind(&id)
            .bind(claim_state)
            .bind(tx_hash)
            .bind(naive(now))
            .bind(naive(now + in_flight_for))
            .execute(&state.pool)
            .await
            .unwrap();
        }
        id
    }

    /// Claims `id` for the relayed call `relayed_request` reviews, as the transactions relay
    /// would, in flight for `ceiling`.
    async fn claim_relayed(state: &AppState, id: &str, ceiling: Duration) {
        let claimed = auth_relays::claim(
            &state.pool,
            &auth_relays::CallClaim {
                request_id: id,
                sender: RELAY_SENDER,
                call: auth_relays::RelayedCall {
                    contract: RELAY_CONTRACT,
                    inner: &[2],
                    chain_id: 137,
                },
                call_hash: "0x00",
                token: "session",
                verified_as: "0:0x00:s",
                ceiling,
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(claimed, auth_relays::Claim::Taken { .. }),
            "{claimed:?}"
        );
    }

    fn outcome_post(id: &str, body: Value) -> Request {
        json_post(
            &format!("/auth-api/v2/requests/{id}/outcome"),
            serde_json::to_vec(&body).unwrap(),
        )
    }

    fn declined() -> Value {
        json!({ "sender": RELAY_SENDER, "error": { "code": 4001, "message": "declined" } })
    }

    fn unconfirmed() -> Value {
        json!({ "sender": RELAY_SENDER, "error": { "code": 999, "message": auth_relays::UNCONFIRMED_MESSAGE } })
    }

    /// The app's poll of `id`'s outcome.
    async fn polled(app: &Router, id: &str) -> (StatusCode, Value) {
        call(app, get_req(&format!("/auth-api/requests/{id}"))).await
    }

    /// While the relay is sending a request's call no page's outcome is taken, and the refusal
    /// is not an answered request (`outcome_owned_by_relay`, without "already has a response"): the page
    /// may post again. A request with no relayed call takes one as before.
    #[tokio::test]
    async fn an_outcome_waits_while_the_requests_call_is_relayed() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let plain = relayed_request(&state, None).await;
        let (status, body) = call(&app, outcome_post(&plain, declined())).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let relayed =
            relayed_request(&state, Some(("in_flight", None, Duration::minutes(3)))).await;
        for outcome in [
            declined(),
            unconfirmed(),
            json!({ "sender": RELAY_SENDER, "result": format!("0x{:064x}", 1) }),
        ] {
            let (status, body) = call(&app, outcome_post(&relayed, outcome)).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "outcome_owned_by_relay", "{body}");
            let error = body["error"].as_str().unwrap();
            assert!(!error.contains("already has a response"), "{error}");
            assert!(!error.contains("already been fulfilled"), "{error}");
        }
        let (status, _) = polled(&app, &relayed).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "nothing stored");
    }

    /// The sole page that submitted the call gives up before the relay answers (its post deadline)
    /// and posts that the outcome is unknown: refused while the call is in flight. Once the relay
    /// settles the call with its hash, the node stores it, and the app's poll gets it.
    #[tokio::test]
    async fn a_late_hash_reaches_the_app_after_its_submitter_gave_up() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let id = relayed_request(&state, None).await;
        claim_relayed(&state, &id, Duration::minutes(3)).await;
        let (status, body) = call(&app, outcome_post(&id, unconfirmed())).await;
        assert_eq!(
            (status, body["code"].clone()),
            (StatusCode::CONFLICT, json!("outcome_owned_by_relay")),
            "{body}"
        );
        let (status, _) = polled(&app, &id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let hash = format!("0x{:064x}", 0xabc);
        auth_relays::settle(
            &state.pool,
            &id,
            "session",
            auth_relays::Settled::Sent(&hash),
        )
        .await
        .unwrap();
        let (status, outcome) = polled(&app, &id).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        assert_eq!(outcome["result"], hash.as_str(), "{outcome}");
        assert_eq!(outcome["sender"], RELAY_SENDER, "{outcome}");
        // The page posting again now meets an answered request.
        let (status, body) = call(&app, outcome_post(&id, unconfirmed())).await;
        assert_eq!(status, StatusCode::GONE, "{body}");
    }

    /// A relayed call whose fate is unknown stores the node's indeterminate outcome; one proven
    /// not sent stores nothing and lets the request be answered by a page.
    #[tokio::test]
    async fn a_settled_call_answers_the_app_and_a_released_one_lets_a_page_answer() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let unknown = relayed_request(&state, None).await;
        claim_relayed(&state, &unknown, Duration::minutes(3)).await;
        auth_relays::settle(
            &state.pool,
            &unknown,
            "session",
            auth_relays::Settled::Unknown,
        )
        .await
        .unwrap();
        let (status, outcome) = polled(&app, &unknown).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        assert_eq!(outcome["error"]["code"], 999, "{outcome}");
        assert!(outcome.get("result").is_none(), "{outcome}");

        let released = relayed_request(&state, None).await;
        claim_relayed(&state, &released, Duration::minutes(3)).await;
        auth_relays::settle(
            &state.pool,
            &released,
            "session",
            auth_relays::Settled::Released,
        )
        .await
        .unwrap();
        let (status, body) = call(&app, outcome_post(&released, declined())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, outcome) = polled(&app, &released).await;
        assert_eq!(outcome["error"]["code"], 4001, "{outcome}");
    }

    /// A release its session reports past the claim's ceiling (the call proven not sent, too late)
    /// ends the same whether the sweeper ran first or not: the claim stays unknown, with the
    /// node's indeterminate outcome, and no page's decline is taken. Before the ceiling a release
    /// lets go of the request, and a page answers it.
    #[tokio::test]
    async fn a_release_past_the_ceiling_ends_as_unknown_whichever_runs_first() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let claim_state = |id: String| {
            let pool = state.pool.clone();
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT state FROM explore_api.auth_request_relays WHERE request_id = $1",
                )
                .bind(id)
                .fetch_optional(&pool)
                .await
                .unwrap()
            }
        };
        for swept_first in [true, false] {
            let id = relayed_request(&state, None).await;
            claim_relayed(&state, &id, Duration::minutes(-1)).await;
            if swept_first {
                assert!(auth_relays::expire_stale(&state.pool).await.unwrap() >= 1);
            }
            auth_relays::settle(&state.pool, &id, "session", auth_relays::Settled::Released)
                .await
                .unwrap();
            assert_eq!(
                claim_state(id.clone()).await.as_deref(),
                Some("unknown"),
                "swept first: {swept_first}"
            );
            let (status, body) = call(&app, outcome_post(&id, declined())).await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "swept first: {swept_first}: {body}"
            );
            let (status, outcome) = polled(&app, &id).await;
            assert_eq!(status, StatusCode::OK, "swept first: {swept_first}");
            assert_eq!(
                outcome["error"]["code"], 999,
                "swept first: {swept_first}: {outcome}"
            );
        }

        let id = relayed_request(&state, None).await;
        claim_relayed(&state, &id, Duration::minutes(3)).await;
        auth_relays::settle(&state.pool, &id, "session", auth_relays::Settled::Released)
            .await
            .unwrap();
        assert_eq!(claim_state(id.clone()).await, None, "released");
        let (status, body) = call(&app, outcome_post(&id, declined())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    /// A claim of `id` for the call `relayed_request` reviews, by the relay session `token`, as
    /// the relay asks for it: what it answers.
    async fn relay_claim(state: &AppState, id: &str, token: &str) -> auth_relays::Claim {
        auth_relays::claim(
            &state.pool,
            &auth_relays::CallClaim {
                request_id: id,
                sender: RELAY_SENDER,
                call: auth_relays::RelayedCall {
                    contract: RELAY_CONTRACT,
                    inner: &[2],
                    chain_id: 137,
                },
                call_hash: "0x00",
                token,
                verified_as: "0:0x00:s",
                ceiling: Duration::minutes(3),
            },
        )
        .await
        .unwrap()
    }

    /// Sets the expiration of the requests `ids`.
    async fn expire_requests(state: &AppState, ids: &[&str], expiration: DateTime<Utc>) {
        sqlx::query(
            "UPDATE explore_api.auth_requests SET expiration = $2 WHERE request_id = ANY($1)",
        )
        .bind(ids)
        .bind(naive(expiration))
        .execute(&state.pool)
        .await
        .unwrap();
    }

    /// A claim taken late can outlive its request, and its call may land after the request
    /// expired: the claim answers that call's posts past the expiry (a claim, or the relay's
    /// recovery read), and the sweep keeps the request with its claim until `kept_until`, an hour
    /// past the later of its expiry and its claim's ceiling (here the ceiling). An expired
    /// request without a claim is refused (`Expired`) and swept at once. A request with no record
    /// left is `Missing`, never a refusal: nothing shows what was sent for it.
    #[tokio::test]
    async fn a_claimed_request_answers_its_posts_past_expiry_until_its_retention() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let claimed = relayed_request(&state, None).await;
        let taken = relay_claim(&state, &claimed, "session").await;
        let unclaimed = relayed_request(&state, None).await;
        let expiry = now_micros() - Duration::seconds(1);
        expire_requests(&state, &[&claimed, &unclaimed], expiry).await;
        let ceiling: chrono::NaiveDateTime = sqlx::query_scalar(
            "SELECT in_flight_until FROM explore_api.auth_request_relays WHERE request_id = $1",
        )
        .bind(&claimed)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let kept = auth_relays::kept_until(naive(expiry), ceiling);
        assert_eq!(
            kept,
            ceiling + auth_relays::CLAIM_RETENTION,
            "the ceiling is later"
        );
        assert!(
            matches!(taken, auth_relays::Claim::Taken { kept_until, .. } if kept_until > naive(now_micros())),
            "{taken:?}"
        );

        let held = relay_claim(&state, &claimed, "late").await;
        assert!(
            matches!(&held, auth_relays::Claim::Held(c) if c.state == auth_relays::RelayState::InFlight),
            "{held:?}"
        );
        assert!(
            auth_relays::recover(&state.pool, &claimed)
                .await
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            auth_relays::recover_settled(&state.pool, &claimed)
                .await
                .unwrap(),
            auth_relays::Lookup::Claimed(_)
        ));
        assert_eq!(
            relay_claim(&state, &unclaimed, "late").await,
            auth_relays::Claim::Refused(auth_relays::Refusal::Expired)
        );
        assert_eq!(
            auth_relays::recover_settled(&state.pool, &unclaimed)
                .await
                .unwrap(),
            auth_relays::Lookup::Unclaimed
        );

        let mut conn = state.pool.acquire().await.unwrap();
        let now = now_micros();
        assert_eq!(
            sweep_expired_requests(&mut conn, now).await.unwrap(),
            1,
            "the unclaimed request goes"
        );
        assert_eq!(
            auth_relays::recover_settled(&state.pool, &unclaimed)
                .await
                .unwrap(),
            auth_relays::Lookup::Missing
        );
        let retention = auth_relays::CLAIM_RETENTION;
        let at = |t: chrono::NaiveDateTime| t.and_utc();
        assert_eq!(
            sweep_expired_requests(&mut conn, expiry + retention + Duration::seconds(1))
                .await
                .unwrap(),
            0,
            "past an hour after its expiry, the claim's ceiling still keeps it"
        );
        assert_eq!(
            sweep_expired_requests(&mut conn, at(kept) - Duration::seconds(1))
                .await
                .unwrap(),
            0,
            "the claimed one stays until kept_until"
        );
        assert!(matches!(
            relay_claim(&state, &claimed, "late").await,
            auth_relays::Claim::Held(_)
        ));
        assert_eq!(
            sweep_expired_requests(&mut conn, at(kept) + Duration::seconds(1))
                .await
                .unwrap(),
            1,
            "past kept_until it goes"
        );
        drop(conn);
        assert_eq!(
            relay_claim(&state, &claimed, "late").await,
            auth_relays::Claim::Missing
        );
        assert_eq!(
            auth_relays::recover_settled(&state.pool, &claimed)
                .await
                .unwrap(),
            auth_relays::Lookup::Missing
        );
    }

    /// The cleanup of expired requests runs READ COMMITTED whatever the database's default, at
    /// both of its entries. Under a REPEATABLE READ default, a create's admission transaction
    /// that took its snapshot before a claim committed would select the claimed request, delete
    /// it with that old snapshot and fail on the claim (40001). Both the capacity check of a
    /// create and the periodic sweep keep the claimed request and remove the unclaimed one.
    #[tokio::test]
    async fn the_request_cleanup_reads_committed_claims_under_a_repeatable_read_default() {
        let Some((db, _)) = replica().await else {
            return;
        };
        let pool = db
            .pool_with_settings(&[("default_transaction_isolation", "repeatable read")])
            .await;
        let state = crate::api::tests_support::state_on_pool(pool.clone()).await;
        let now = now_micros();
        seed_requests(
            &state,
            MAX_PENDING_REQUESTS,
            ChallengeStatus::Fulfilled,
            now + Duration::seconds(REQUEST_TTL_SECONDS),
            now,
        )
        .await;
        let claimed = relayed_request(&state, None).await;
        expire_requests(&state, &[&claimed], now - Duration::minutes(2)).await;

        // The create's transaction takes its snapshot, then a claim on the expired request
        // commits (inserted as a relay would have, before the request expired).
        let mut admitting = begin_admission(&pool).await.unwrap();
        admission_lock(&mut admitting, REQUEST_ADMISSION_LOCK)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO explore_api.auth_request_relays \
             (request_id, call_hash, reviewed_call, verified_as, token, state, claimed_at, \
              in_flight_until) \
             VALUES ($1, '0x00', '0x00', '0:0x00:s', 'session', 'unknown', $2, $2)",
        )
        .bind(&claimed)
        .bind(naive(now - Duration::minutes(3)))
        .execute(&pool)
        .await
        .unwrap();
        let refused = request_capacity_refusal(&mut admitting, Some("new"), now)
            .await
            .unwrap();
        assert!(refused.is_none());
        admitting.commit().await.unwrap();
        assert!(
            request_ids(&state).await.contains(&claimed),
            "the claimed request stays"
        );

        let unclaimed = relayed_request(&state, None).await;
        expire_requests(&state, &[&unclaimed], now - Duration::minutes(2)).await;
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(sweep_expired_requests(&mut conn, now).await.unwrap(), 1);
        drop(conn);
        let ids = request_ids(&state).await;
        assert!(ids.contains(&claimed) && !ids.contains(&unclaimed));
        db.teardown().await;
    }

    /// The sweep never deletes a request whose claim is being taken: it locks the expired rows
    /// before it reads whether they have a claim, and leaves a row another transaction holds to
    /// the next sweep, which then reads the committed claim.
    #[tokio::test]
    async fn the_sweep_never_takes_a_claim_being_taken() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let id = relayed_request(&state, None).await;
        let mut claiming = auth_relays::begin(&state.pool).await.unwrap();
        sqlx::query("SELECT 1 FROM explore_api.auth_requests WHERE request_id = $1 FOR UPDATE")
            .bind(&id)
            .execute(&mut *claiming)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO explore_api.auth_request_relays \
             (request_id, call_hash, reviewed_call, verified_as, token, state, claimed_at, \
              in_flight_until) \
             VALUES ($1, '0x00', '0x00', '0:0x00:s', 'session', 'in_flight', $2, $3)",
        )
        .bind(&id)
        .bind(naive(now_micros()))
        .bind(naive(now_micros() + Duration::minutes(3)))
        .execute(&mut *claiming)
        .await
        .unwrap();
        // A sweep at a time past the request's expiry, while the claim is uncommitted.
        let past_expiry = now_micros() + Duration::minutes(10);
        let sweep = tokio::spawn({
            let pool = state.pool.clone();
            async move {
                let mut conn = pool.acquire().await.unwrap();
                sweep_expired_requests(&mut conn, past_expiry)
                    .await
                    .unwrap()
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        claiming.commit().await.unwrap();
        assert_eq!(sweep.await.unwrap(), 0, "the held row is left alone");
        let mut conn = state.pool.acquire().await.unwrap();
        assert_eq!(
            sweep_expired_requests(&mut conn, past_expiry)
                .await
                .unwrap(),
            0,
            "the next sweep reads the claim and keeps the request"
        );
        drop(conn);
        assert!(
            auth_relays::recover(&state.pool, &id)
                .await
                .unwrap()
                .is_some(),
            "the claim stands"
        );
    }

    /// Under pressure the eviction of delivered requests skips one whose call was relayed: a
    /// later post of that call is still answered from its claim. The next oldest goes instead.
    #[tokio::test]
    async fn the_eviction_keeps_a_delivered_request_whose_call_was_relayed() {
        let Some((db, state)) = replica().await else {
            return;
        };
        let now = now_micros();
        let live = now + Duration::seconds(REQUEST_TTL_SECONDS);
        seed_requests(
            &state,
            MAX_PENDING_REQUESTS,
            ChallengeStatus::Fulfilled,
            live,
            now,
        )
        .await;
        sqlx::query(
            "INSERT INTO explore_api.auth_request_relays \
             (request_id, call_hash, reviewed_call, verified_as, token, state, tx_hash, \
              claimed_at, in_flight_until) \
             VALUES ('r0', '0x00', '0x00', '0:0x00:s', 'session', 'sent', $1, $2, $2)",
        )
        .bind(format!("0x{:064x}", 0xe1))
        .bind(naive(now))
        .execute(&state.pool)
        .await
        .unwrap();
        assert_eq!(refusal(&state, Some("new"), now).await, None);
        let ids = request_ids(&state).await;
        assert_eq!(ids.len(), MAX_PENDING_REQUESTS - 1);
        assert!(ids.iter().any(|id| id == "r0"), "the relayed one stays");
        assert!(
            !ids.iter().any(|id| id == "r1"),
            "the next oldest goes instead"
        );
        db.teardown().await;
    }

    /// Two posts claiming one request at the same moment contend for its row lock: one takes it,
    /// and the other is answered the claim it holds. Neither fails.
    #[tokio::test]
    async fn two_claims_at_once_take_a_request_once() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        for _ in 0..20 {
            let id = relayed_request(&state, None).await;
            let (a, b) = tokio::join!(
                relay_claim(&state, &id, "computer"),
                relay_claim(&state, &id, "phone")
            );
            let taken = [&a, &b]
                .iter()
                .filter(|c| matches!(c, auth_relays::Claim::Taken { .. }))
                .count();
            let held = [&a, &b]
                .iter()
                .filter(|c| matches!(c, auth_relays::Claim::Held(_)))
                .count();
            assert_eq!((taken, held), (1, 1), "{a:?} {b:?}");
        }
    }

    /// Past its ceiling a claim in flight ends as unknown (the sweeper, or the next outcome
    /// posted), with the node's indeterminate outcome: a page's decline is never stored for it.
    /// A hash the stopped session learns late replaces that outcome while it is undelivered, and
    /// leaves a delivered one alone: the app is never told a decline, nor two outcomes.
    #[tokio::test]
    async fn past_its_ceiling_a_claim_takes_no_decline_and_a_late_hash_never_contradicts() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let hash = format!("0x{:064x}", 0xdef);

        // Undelivered: the late hash replaces the indeterminate outcome.
        let undelivered = relayed_request(&state, None).await;
        claim_relayed(&state, &undelivered, Duration::minutes(-1)).await;
        assert!(auth_relays::expire_stale(&state.pool).await.unwrap() >= 1);
        let (status, body) = call(&app, outcome_post(&undelivered, declined())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("already has a response"),
            "{body}"
        );
        auth_relays::settle(
            &state.pool,
            &undelivered,
            "session",
            auth_relays::Settled::Sent(&hash),
        )
        .await
        .unwrap();
        let (status, outcome) = polled(&app, &undelivered).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        assert_eq!(outcome["result"], hash.as_str(), "{outcome}");

        // The next outcome posted ends it too; once the app has the indeterminate outcome, the
        // late hash updates only the claim.
        let delivered = relayed_request(&state, None).await;
        claim_relayed(&state, &delivered, Duration::minutes(-1)).await;
        let (status, body) = call(&app, outcome_post(&delivered, declined())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (status, outcome) = polled(&app, &delivered).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        assert_eq!(
            outcome["error"]["code"], 999,
            "the node's, not the decline: {outcome}"
        );
        auth_relays::settle(
            &state.pool,
            &delivered,
            "session",
            auth_relays::Settled::Sent(&hash),
        )
        .await
        .unwrap();
        let (status, _) = polled(&app, &delivered).await;
        assert_eq!(status, StatusCode::GONE, "delivered once");
        let (status, shown) =
            call(&app, get_req(&format!("/auth-api/v2/requests/{delivered}"))).await;
        assert_eq!(status, StatusCode::GONE, "{shown}");
        assert_eq!(
            shown["relay"],
            json!({ "state": "sent", "txHash": hash }),
            "{shown}"
        );
    }

    /// A claim and an outcome for one request are ordered by the request row's lock, whatever
    /// the database's default isolation: an outcome posted while a relay holds the lock to claim
    /// the request waits, and then finds the claim; a claim attempted after an outcome is stored
    /// finds the request answered. Under a REPEATABLE READ default, an outcome writer that kept
    /// its first snapshot would miss the claim committed while it waited.
    #[tokio::test]
    async fn a_claim_and_an_outcome_are_ordered_by_the_request_row() {
        let Some((db, _)) = replica().await else {
            return;
        };
        for isolation in ["read committed", "repeatable read"] {
            let pool = db
                .pool_with_settings(&[("default_transaction_isolation", isolation)])
                .await;
            let state = crate::api::tests_support::state_on_pool(pool.clone()).await;
            let app = app(&state);
            let id = relayed_request(&state, None).await;
            let mut claiming = auth_relays::begin(&pool).await.unwrap();
            sqlx::query("SELECT 1 FROM explore_api.auth_requests WHERE request_id = $1 FOR UPDATE")
                .bind(&id)
                .execute(&mut *claiming)
                .await
                .unwrap();
            let posting = tokio::spawn({
                let (app, id) = (app.clone(), id.clone());
                async move { call(&app, outcome_post(&id, declined())).await }
            });
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert!(
                !posting.is_finished(),
                "{isolation}: the outcome waits on the request row"
            );
            sqlx::query(
                "INSERT INTO explore_api.auth_request_relays \
                 (request_id, call_hash, reviewed_call, verified_as, token, state, claimed_at, \
                  in_flight_until) \
                 VALUES ($1, '0x00', '0x00', '0:0x00:s', 'session', 'in_flight', $2, $3)",
            )
            .bind(&id)
            .bind(naive(now_micros()))
            .bind(naive(now_micros() + Duration::minutes(3)))
            .execute(&mut *claiming)
            .await
            .unwrap();
            claiming.commit().await.unwrap();
            let (status, body) = posting.await.unwrap();
            assert_eq!(status, StatusCode::CONFLICT, "{isolation}: {body}");
            assert_eq!(
                body["code"], "outcome_owned_by_relay",
                "{isolation}: {body}"
            );

            // The other order: an answered request is not claimed.
            let answered = relayed_request(&state, None).await;
            let (status, body) = call(&app, outcome_post(&answered, declined())).await;
            assert_eq!(status, StatusCode::OK, "{isolation}: {body}");
            let claimed = auth_relays::claim(
                &pool,
                &auth_relays::CallClaim {
                    request_id: &answered,
                    sender: RELAY_SENDER,
                    call: auth_relays::RelayedCall {
                        contract: RELAY_CONTRACT,
                        inner: &[2],
                        chain_id: 137,
                    },
                    call_hash: "0x00",
                    token: "session",
                    verified_as: "0:0x00:s",
                    ceiling: Duration::minutes(3),
                },
            )
            .await
            .unwrap();
            assert_eq!(
                claimed,
                auth_relays::Claim::Refused(auth_relays::Refusal::Answered),
                "{isolation}"
            );
        }
    }

    /// A request's relayed call shows on `GET /v2/requests/{id}` once the relay took one, so a page
    /// can show it instead of asking for a signature; a request without one has no `relay`.
    #[tokio::test]
    async fn a_requests_relayed_call_shows_with_it() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let hash = format!("0x{:064x}", 0xabc);
        let sent = relayed_request(&state, Some(("sent", Some(&hash), Duration::minutes(3)))).await;
        let (status, body) = call(&app, get_req(&format!("/auth-api/v2/requests/{sent}"))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["relay"],
            json!({ "state": "sent", "txHash": hash }),
            "{body}"
        );
        let stale = relayed_request(&state, Some(("in_flight", None, Duration::minutes(-1)))).await;
        let (_, body) = call(&app, get_req(&format!("/auth-api/v2/requests/{stale}"))).await;
        assert_eq!(body["relay"], json!({ "state": "unknown" }), "{body}");
        let plain = relayed_request(&state, None).await;
        let (status, body) = call(&app, get_req(&format!("/auth-api/v2/requests/{plain}"))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("relay").is_none(), "{body}");
    }

    /// A relayed call settled as unknown stores the node's indeterminate outcome; a hash the
    /// session learns later replaces it while the app has not read it (`signed`), under the
    /// request's lock. Once the app read it (`fulfilled`), the hash goes on the relay only, and
    /// `GET /v2/requests/{id}` shows it with its 410.
    #[tokio::test]
    async fn an_unknown_outcome_takes_a_late_hash_until_the_app_reads_it() {
        let Some((_db, state)) = replica().await else {
            return;
        };
        let app = app(&state);
        let hash = format!("0x{:064x}", 0x123);

        let unread = relayed_request(&state, None).await;
        claim_relayed(&state, &unread, Duration::minutes(3)).await;
        auth_relays::settle(
            &state.pool,
            &unread,
            "session",
            auth_relays::Settled::Unknown,
        )
        .await
        .unwrap();
        auth_relays::settle(
            &state.pool,
            &unread,
            "session",
            auth_relays::Settled::Sent(&hash),
        )
        .await
        .unwrap();
        let (status, outcome) = polled(&app, &unread).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        assert_eq!(outcome["result"], hash.as_str(), "{outcome}");
        assert!(outcome.get("error").is_none(), "{outcome}");

        let read = relayed_request(&state, None).await;
        claim_relayed(&state, &read, Duration::minutes(3)).await;
        auth_relays::settle(&state.pool, &read, "session", auth_relays::Settled::Unknown)
            .await
            .unwrap();
        let (status, outcome) = polled(&app, &read).await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        assert_eq!(outcome["error"]["code"], 999, "{outcome}");
        auth_relays::settle(
            &state.pool,
            &read,
            "session",
            auth_relays::Settled::Sent(&hash),
        )
        .await
        .unwrap();
        let (status, _) = polled(&app, &read).await;
        assert_eq!(status, StatusCode::GONE, "the app read one outcome");
        let (status, shown) = call(&app, get_req(&format!("/auth-api/v2/requests/{read}"))).await;
        assert_eq!(status, StatusCode::GONE, "{shown}");
        assert_eq!(
            shown["relay"],
            json!({ "state": "sent", "txHash": hash }),
            "{shown}"
        );
    }
}
