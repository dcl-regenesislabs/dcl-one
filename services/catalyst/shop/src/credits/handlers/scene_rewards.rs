//! Scene reward programs over HTTP (`credits::scene_rewards`): the admin
//! routes ops sets programs up with, and the route a scene's authoritative
//! server pays through.
//!
//! The admin routes take the studio routes' gates: a read admin for reads, a
//! write admin with a bound body for writes. The grant route is not a
//! player's signed fetch: its signer is the ephemeral key of an
//! `Audience: credits` claim signed by `AUTHORITATIVE_SERVER_ADDRESS` (the
//! key the multiplayer orchestrator mints claims with), the signed metadata
//! carries `hashPayload`, the SHA-256 of the exact body, and the claim names
//! the world, scene entity and base parcel the request comes from. Any
//! failure of that is `NOT_AUTHORIZED` and says nothing more.

use std::sync::LazyLock;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Map, Value as JsonValue, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use super::studios::{PageQuery, json_object};
use crate::credits::SharedState;
use crate::credits::admin::{require_read_admin, require_write_admin};
use crate::credits::scene_rewards::{
    GrantAsk, GrantRefusal, MAX_GRANT_BODY_BYTES, Prepare, ProgramError, apply_approval,
    apply_status, apply_update, parse_new_program, parse_wallet,
};
use crate::credits::studios::{StudioError, USD_CENTS_PER_CREDIT};
use crate::shared::authoritative_delegation::{CREDITS_AUDIENCE, verify_audience_claim};
use crate::shared::routing::{erase, get, post};
use crate::shared::signed_fetch::{PayloadPolicy, SignedPath, parse_metadata, require_signer_at};

/// How far ahead a claim may expire: the orchestrator mints 15 minutes, and
/// a minute of clock skew.
const MAX_CLAIM_TTL_MINUTES: i64 = 16;

/// Grant transactions one replica runs at once. Each holds a pooled
/// connection while it waits for its studio's lock, so a burst of rewards
/// never takes more than these from every other route; one finding them all
/// busy is `RATE_LIMITED` at once rather than queued.
const MAX_GRANT_TRANSACTIONS: usize = 2;
static GRANT_TRANSACTIONS: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(MAX_GRANT_TRANSACTIONS));

/// The same paths in the credits router and the canonical `/shop-api` one.
pub fn router() -> Router<SharedState> {
    Router::new()
        .route(
            "/admin/scene-rewards/programs",
            get(list_programs).post(erase(create_program)),
        )
        .route(
            "/admin/scene-rewards/programs/{program_id}",
            get(get_program).patch(erase(update_program)),
        )
        .route(
            "/admin/scene-rewards/programs/{program_id}/status",
            post(set_status),
        )
        .route(
            "/admin/scene-rewards/programs/{program_id}/genesis-approval",
            post(approve_genesis),
        )
        .route(
            "/admin/scene-rewards/programs/{program_id}/receipts",
            get(list_receipts),
        )
        .route("/scene-rewards/programs/{program_id}/grants", post(grant))
}

impl IntoResponse for ProgramError {
    fn into_response(self) -> Response {
        let (status, body) = match self {
            Self::Invalid(message) => (
                StatusCode::BAD_REQUEST,
                json!({ "error": message, "code": "INVALID_REQUEST" }),
            ),
            Self::ProgramNotFound => (
                StatusCode::NOT_FOUND,
                json!({ "error": "Program not found", "code": "PROGRAM_NOT_FOUND" }),
            ),
            Self::StudioNotFound => (
                StatusCode::NOT_FOUND,
                json!({ "error": "Studio not found", "code": "STUDIO_NOT_FOUND" }),
            ),
            Self::RevisionConflict(current) => (
                StatusCode::CONFLICT,
                json!({
                    "error": "The program changed since that revision",
                    "code": "REVISION_CONFLICT",
                    "currentRevision": current,
                }),
            ),
            Self::DeployersRequired => (
                StatusCode::CONFLICT,
                json!({ "error": "The program names no deployer", "code": "DEPLOYERS_REQUIRED" }),
            ),
            Self::GenesisApprovalRequired => (
                StatusCode::CONFLICT,
                json!({
                    "error": "The program has no Genesis City approval that describes it",
                    "code": "GENESIS_APPROVAL_REQUIRED",
                }),
            ),
            Self::Internal(error) => {
                tracing::error!(%error, "scene reward program write failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "Internal server error" }),
                )
            }
        };
        (status, Json(body)).into_response()
    }
}

/// Admin refusals answer as the studio routes do.
fn refused(error: crate::credits::errors::ApiError) -> Response {
    StudioError::Refused(error).into_response()
}

fn internal(error: sqlx::Error) -> Response {
    ProgramError::from(error).into_response()
}

fn body_object(body: &Bytes) -> Result<Map<String, JsonValue>, Response> {
    json_object(body).map_err(IntoResponse::into_response)
}

/// A program id as stored, or 404: a malformed id names no program.
fn program_id(raw: &str) -> Result<String, Response> {
    uuid::Uuid::parse_str(raw)
        .map(|id| id.to_string())
        .map_err(|_| ProgramError::ProgramNotFound.into_response())
}

#[derive(Debug, Default, Deserialize)]
struct ListQuery {
    #[serde(rename = "studioId")]
    studio_id: Option<String>,
    #[serde(flatten)]
    page: PageQuery,
}

/// `GET /admin/scene-rewards/programs`: programs, newest first, optionally
/// for one studio.
async fn list_programs(
    State(state): State<SharedState>,
    Query(query): Query<ListQuery>,
    original: OriginalUri,
    headers: HeaderMap,
) -> Response {
    if let Err(e) =
        require_read_admin(&state, &headers, "/admin/scene-rewards/programs", &original).await
    {
        return refused(e);
    }
    let studio_id = match query.studio_id.as_deref().map(uuid::Uuid::parse_str) {
        None => None,
        Some(Ok(id)) => Some(id.to_string()),
        Some(Err(_)) => {
            return ProgramError::Invalid("studioId must be a uuid".into()).into_response();
        }
    };
    let (limit, offset) = query.page.page();
    match state
        .credits
        .scene_reward_programs(studio_id.as_deref(), limit, offset)
        .await
    {
        Ok((programs, total)) => Json(json!({
            "programs": programs.iter().map(|p| p.to_json()).collect::<Vec<_>>(),
            "total": total,
        }))
        .into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /admin/scene-rewards/programs`: a new program, paused.
async fn create_program(
    State(state): State<SharedState>,
    original: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_write_admin(
        &state,
        &headers,
        "post",
        "/admin/scene-rewards/programs",
        &original,
        &body,
    )
    .await
    {
        Ok(actor) => actor,
        Err(e) => return refused(e),
    };
    let body = match body_object(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let created = match parse_new_program(&body, &actor) {
        Ok(program) => state.credits.create_scene_reward_program(&program).await,
        Err(e) => Err(e),
    };
    match created {
        Ok(program) => {
            tracing::info!(program_id = %program.id, studio_id = %program.studio_id, actor = %actor, "scene reward program created");
            (
                StatusCode::CREATED,
                Json(json!({ "program": program.to_json() })),
            )
                .into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// `GET /admin/scene-rewards/programs/{programId}`.
async fn get_program(
    State(state): State<SharedState>,
    Path(raw): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
) -> Response {
    let route = format!("/admin/scene-rewards/programs/{raw}");
    if let Err(e) = require_read_admin(&state, &headers, &route, &original).await {
        return refused(e);
    }
    let id = match program_id(&raw) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match state.credits.scene_reward_program(&id).await {
        Ok(Some(program)) => Json(json!({ "program": program.to_json() })).into_response(),
        Ok(None) => ProgramError::ProgramNotFound.into_response(),
        Err(e) => internal(e),
    }
}

/// The write admin over `route`, then `change` applied to the locked program.
#[allow(
    clippy::too_many_arguments,
    reason = "the request parts each admin write route extracts"
)]
async fn change(
    state: &SharedState,
    headers: &HeaderMap,
    method: &str,
    route: &str,
    original: &OriginalUri,
    raw_id: &str,
    body: &Bytes,
    apply: impl FnOnce(
        &mut crate::credits::scene_rewards::Program,
        &Map<String, JsonValue>,
        &str,
    ) -> Result<(), ProgramError>,
) -> Response {
    let actor = match require_write_admin(state, headers, method, route, original, body).await {
        Ok(actor) => actor,
        Err(e) => return refused(e),
    };
    let id = match program_id(raw_id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let body = match body_object(body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    match state
        .credits
        .change_scene_reward_program(&id, &actor, |program| apply(program, &body, &actor))
        .await
    {
        Ok(program) => {
            tracing::info!(program_id = %program.id, revision = program.revision, status = %program.status, actor = %actor, route, "scene reward program changed");
            Json(json!({ "program": program.to_json() })).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// `PATCH /admin/scene-rewards/programs/{programId}`.
async fn update_program(
    State(state): State<SharedState>,
    Path(raw): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let route = format!("/admin/scene-rewards/programs/{raw}");
    change(
        &state,
        &headers,
        "patch",
        &route,
        &original,
        &raw,
        &body,
        |p, b, _| apply_update(p, b),
    )
    .await
}

/// `POST /admin/scene-rewards/programs/{programId}/status`.
async fn set_status(
    State(state): State<SharedState>,
    Path(raw): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let route = format!("/admin/scene-rewards/programs/{raw}/status");
    change(
        &state,
        &headers,
        "post",
        &route,
        &original,
        &raw,
        &body,
        |p, b, _| apply_status(p, b),
    )
    .await
}

/// `POST /admin/scene-rewards/programs/{programId}/genesis-approval`.
async fn approve_genesis(
    State(state): State<SharedState>,
    Path(raw): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let route = format!("/admin/scene-rewards/programs/{raw}/genesis-approval");
    let now_ms = Utc::now().timestamp_millis();
    change(
        &state,
        &headers,
        "post",
        &route,
        &original,
        &raw,
        &body,
        |p, b, actor| apply_approval(p, b, actor, now_ms),
    )
    .await
}

/// `GET /admin/scene-rewards/programs/{programId}/receipts`: newest first.
async fn list_receipts(
    State(state): State<SharedState>,
    Path(raw): Path<String>,
    Query(page): Query<PageQuery>,
    original: OriginalUri,
    headers: HeaderMap,
) -> Response {
    let route = format!("/admin/scene-rewards/programs/{raw}/receipts");
    if let Err(e) = require_read_admin(&state, &headers, &route, &original).await {
        return refused(e);
    }
    let id = match program_id(&raw) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let (limit, offset) = page.page();
    match state
        .credits
        .scene_reward_receipts(&id, limit, offset)
        .await
    {
        Ok((receipts, total)) => {
            Json(json!({ "receipts": receipts, "total": total })).into_response()
        }
        Err(e) => internal(e),
    }
}

fn refusal(
    refusal: GrantRefusal,
    program_id: Option<uuid::Uuid>,
    body: Option<&(String, String, bool)>,
    reason: &str,
) -> Response {
    tracing::info!(
        program_id = %program_id.map(|id| id.to_string()).unwrap_or_default(),
        outcome_id = body.map(|(_, outcome, _)| outcome.as_str()).unwrap_or_default(),
        recipient = body.map(|(recipient, _, _)| recipient.as_str()).unwrap_or_default(),
        code = refusal.code(),
        reason,
        "scene reward refused"
    );
    refusal_response(refusal)
}

fn refusal_response(refusal: GrantRefusal) -> Response {
    let status = StatusCode::from_u16(refusal.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
    (status, Json(json!({ "ok": false, "code": refusal.code() }))).into_response()
}

/// The signed metadata's `hashPayload`.
fn signed_payload_hash(headers: &HeaderMap) -> Option<(String, Option<String>)> {
    let raw = headers.get("x-identity-metadata")?.to_str().ok()?;
    let metadata = parse_metadata(raw).ok()?;
    let object = metadata.as_object()?;
    let hash = object.get("hashPayload")?.as_str()?.to_string();
    let signer = object
        .get("signer")
        .and_then(JsonValue::as_str)
        .map(str::to_string);
    Some((hash, signer))
}

/// The grant body: `recipient`, `outcomeId` and `recipientConnected`.
fn parse_grant_body(body: &[u8]) -> Option<(String, String, bool)> {
    let value: JsonValue = serde_json::from_slice(body).ok()?;
    let recipient = parse_wallet(value.get("recipient")?)?;
    let outcome = value.get("outcomeId")?.as_str()?;
    let outcome_ok = (1..=128).contains(&outcome.len())
        && outcome
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    let connected = value.get("recipientConnected")?.as_bool()?;
    outcome_ok.then(|| (recipient, outcome.to_string(), connected))
}

/// `POST /scene-rewards/programs/{programId}/grants`: a scene's
/// authoritative server pays a player (see the module doc and
/// `credits::scene_rewards`).
async fn grant(
    State(state): State<SharedState>,
    Path(raw): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let program_id = uuid::Uuid::parse_str(&raw).ok();
    // Only bounded, validated identifiers enter the diagnostic context. Do
    // not log the body, signed metadata, claim or authentication headers.
    let parsed = (body.len() <= MAX_GRANT_BODY_BYTES)
        .then(|| parse_grant_body(&body))
        .flatten();
    let refuse = |error, reason: &str| refusal(error, program_id, parsed.as_ref(), reason);
    if body.len() > MAX_GRANT_BODY_BYTES {
        let mut response = refuse(GrantRefusal::InvalidRequest, "body_too_large");
        *response.status_mut() = StatusCode::PAYLOAD_TOO_LARGE;
        return response;
    }
    let route = format!("/scene-rewards/programs/{raw}/grants");
    let Ok(signer) = require_signer_at(
        &headers,
        "post",
        &SignedPath::at(&original.0, &route),
        PayloadPolicy::V6Only,
        None,
    )
    .await
    else {
        return refuse(GrantRefusal::NotAuthorized, "signature_invalid");
    };
    // A scene's own signed fetch is never a payment, and the signature must
    // cover these exact bytes.
    let digest = hex::encode(Sha256::digest(&body));
    match signed_payload_hash(&headers) {
        Some((hash, signer_kind))
            if hash.eq_ignore_ascii_case(&digest)
                && signer_kind.as_deref() != Some("decentraland-kernel-scene") => {}
        _ => return refuse(GrantRefusal::NotAuthorized, "payload_not_bound"),
    }
    let Some(scope) = headers
        .get("x-authoritative-scope")
        .and_then(|v| v.to_str().ok())
    else {
        return refuse(GrantRefusal::NotAuthorized, "claim_missing");
    };
    let claim = match verify_audience_claim(
        scope,
        CREDITS_AUDIENCE,
        signer.as_str(),
        &state.settings.scene_rewards_trusted_roots,
        chrono::Duration::minutes(MAX_CLAIM_TTL_MINUTES),
        Utc::now(),
    ) {
        Ok(claim) => claim,
        Err(reason) => {
            return refuse(GrantRefusal::NotAuthorized, reason);
        }
    };
    let Some((recipient, outcome_id, recipient_connected)) = parsed.as_ref() else {
        return refuse(GrantRefusal::InvalidRequest, "body_invalid");
    };
    let Some(program_id) = program_id else {
        return refuse(GrantRefusal::NotAuthorized, "program_id_invalid");
    };
    let ask = GrantAsk {
        program_id: program_id.to_string(),
        claim: claim.scope,
        recipient: recipient.clone(),
        outcome_id: outcome_id.clone(),
        recipient_connected: *recipient_connected,
    };
    let prepared = match state
        .credits
        .prepare_scene_reward(ask, state.settings.scene_rewards_enabled, Utc::now())
        .await
    {
        Ok(Prepare::Answered(paid)) => return paid_response(&paid),
        Ok(Prepare::Ready(prepared)) => prepared,
        Err(e) => return refuse(e, e.code()),
    };
    let Ok(_permit) = GRANT_TRANSACTIONS.try_acquire() else {
        return refuse(GrantRefusal::RateLimited, "transaction_capacity");
    };
    match state.credits.pay_scene_reward(&prepared).await {
        Ok(paid) => {
            if !paid.replayed {
                tracing::info!(program_id = %program_id, receipt_id = %paid.receipt_id, "scene reward paid");
            }
            paid_response(&paid)
        }
        // Eligibility causes are logged where they are decided, and never
        // included in the public response.
        Err(GrantRefusal::RecipientNotEligible) => {
            refusal_response(GrantRefusal::RecipientNotEligible)
        }
        Err(e) => refuse(e, e.code()),
    }
}

fn paid_response(paid: &crate::credits::scene_rewards::Paid) -> Response {
    let status = if paid.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    (
        status,
        Json(json!({
            "ok": true,
            "replayed": paid.replayed,
            "receiptId": paid.receipt_id,
            "credits": paid.usd_cents / USD_CENTS_PER_CREDIT,
            "usdCents": paid.usd_cents,
        })),
    )
        .into_response()
}
