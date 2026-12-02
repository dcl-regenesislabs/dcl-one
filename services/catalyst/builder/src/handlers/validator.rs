//! The wearable validator's routes: `POST /v1/validator/claims`,
//! `POST /v1/validator/claims/:validationId/lease` and builder-server's
//! `POST /v1/collections/:id/validation-result`.
//!
//! Each call passes, in order: the per-source limit (60 a minute across the
//! three, 429; a call that names no single client, which is every call
//! behind a gateway `HTTP_TRUSTED_PROXY_CIDRS` doesn't list, spends no
//! budget, as every other budget here treats one — and such a gateway also
//! loses `x-original-path`, so a call it rewrote no longer matches the path
//! the validator signed and is refused), the route's body cap (413), the
//! signature
//! (`shared::validator_signature` over the path the validator requested, the
//! secret from `WEARABLE_VALIDATOR_CALLBACK_SECRET`), the `builder`
//! flag, and the seen-signature record that refuses a replay; every
//! refusal among the last three is the same 401 `Unauthorized`, and none of
//! them reads the database before the signature verifies. Then the body is
//! parsed.
//!
//! Each route runs in one transaction, which the seen-signature record joins:
//! a call the node refuses rolls it back, so the validator may make the same
//! signed call again, and only a call whose work committed spends its
//! signature. The exception is the `builder` flag being off: the signature
//! verified, so it is kept and the call can't be made again once the flag
//! turns on.

use axum::Json;
use axum::extract::{FromRequestParts, OriginalUri, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use chrono::DateTime;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::SharedState;
use crate::auth::{SignedPath, signed_path};
use crate::http::{ApiData, ApiError, iso};
use crate::shared::limits::RateLimitDecision;
use crate::shared::signed_fetch::{candidate_paths, header_str};
use crate::shared::validator_signature::{
    SIGNATURE_HEADER, TIMESTAMP_HEADER, WINDOW_MS, timestamp_ms, verify,
};
use crate::validator::{self, claims};

/// The claim and lease bodies' cap.
pub const SMALL_BODY: usize = 4 << 10;
/// The verdict body's cap.
pub const VERDICT_BODY: usize = 5 << 20;

/// A validator call within its source's limit: its headers, method and the
/// path it was requested at.
pub struct Called {
    headers: HeaderMap,
    method: String,
    path: SignedPath,
}

impl FromRequestParts<SharedState> for Called {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &SharedState) -> Result<Self, ApiError> {
        if let Some(source) = crate::limits::source(&parts.headers)
            && state.validator_calls.check(&source) == RateLimitDecision::Deny
        {
            return Err(ApiError::http(
                429,
                "Too many requests, try again in a minute",
            ));
        }
        let original = parts
            .extensions
            .get::<OriginalUri>()
            .map_or(&parts.uri, |original| &original.0);
        Ok(Self {
            path: signed_path(original, &parts.uri),
            headers: parts.headers.clone(),
            method: parts.method.as_str().to_string(),
        })
    }
}

fn unauthorized() -> ApiError {
    ApiError::unauthorized("Unauthorized")
}

/// A validator call whose signature verified, fresh and never seen before:
/// made only here, the proof `access::validator_verdict` takes.
#[derive(Debug)]
pub struct Verified(());

/// The verified signature of a validator call and the end of its window:
/// reached without reading the database, so a forgery is refused before any
/// connection is taken.
struct Signed {
    mac: String,
    expires: DateTime<chrono::Utc>,
}

fn signed(state: &SharedState, called: &Called, body: &[u8]) -> Result<Signed, ApiError> {
    let secret = state
        .settings
        .validator_secret
        .as_ref()
        .ok_or_else(unauthorized)?;
    let timestamp = header_str(&called.headers, TIMESTAMP_HEADER).ok_or_else(unauthorized)?;
    let signature = header_str(&called.headers, SIGNATURE_HEADER).ok_or_else(unauthorized)?;
    let mac = verify(
        secret.bytes(),
        timestamp,
        signature,
        &called.method,
        &candidate_paths(&called.headers, &called.path),
        body,
        (state.now)().timestamp_millis(),
    )
    .ok_or_else(unauthorized)?;
    let expires = timestamp_ms(timestamp)
        .and_then(|sent| DateTime::from_timestamp_millis(sent + WINDOW_MS))
        .ok_or_else(unauthorized)?;
    Ok(Signed { mac, expires })
}

/// What an authenticated call may do next.
enum Admission {
    /// The signature verified, was fresh, and the area is on.
    Verified(Verified),
    /// The call is refused with its signature already recorded, so the same
    /// signed call can't be made again inside its window.
    Spent(ApiError),
}

/// Records `signed` on the call's own transaction, so a call the node
/// refuses rolls its signature back with everything else it wrote. The one
/// refusal that keeps it is the area being off: the signature verified, and
/// letting the call be made again would only hold it for the moment the
/// area turns on.
async fn authenticate(
    conn: &mut sqlx::PgConnection,
    state: &SharedState,
    signed: Signed,
    path: &str,
) -> Result<Admission, ApiError> {
    let fresh = sqlx::query(
        "INSERT INTO builder.validator_seen_signatures (signature, expires_at) VALUES ($1, $2) \
         ON CONFLICT (signature) DO NOTHING",
    )
    .bind(&signed.mac)
    .bind(signed.expires.naive_utc())
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    if !fresh {
        tracing::info!(%path, "builder validation: a signature seen before is refused");
        return Err(unauthorized());
    }
    if !validator::enabled(&mut *conn, state).await? {
        tracing::info!(%path, "builder validation: the automated review is off; the signature is spent");
        return Ok(Admission::Spent(unauthorized()));
    }
    Ok(Admission::Verified(Verified(())))
}

fn invalid_body() -> ApiError {
    ApiError::bad_request("Invalid request body")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimBody {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LeaseBody {
    claim_id: Uuid,
}

/// `POST /v1/validator/claims` (body `{}`): the oldest claimable request's
/// manifest, or 204 when there is none.
pub async fn claim(
    State(state): State<SharedState>,
    called: Called,
    body: Bytes,
) -> Result<Response, ApiError> {
    let signature = signed(&state, &called, &body)?;
    let mut tx = state.items.pool().begin().await?;
    match authenticate(&mut tx, &state, signature, &called.path.request).await {
        Err(refusal) => {
            let _ = tx.rollback().await;
            return Err(refusal);
        }
        Ok(Admission::Spent(refusal)) => {
            tx.commit().await?;
            return Err(refusal);
        }
        Ok(Admission::Verified(_)) => {}
    }
    let answer = match serde_json::from_slice::<ClaimBody>(&body) {
        Err(_) => Err(invalid_body()),
        Ok(ClaimBody {}) => claims::claim(&mut tx, &state).await,
    };
    let claimed = match answer {
        Ok(claimed) => claimed,
        Err(refusal) => {
            let _ = tx.rollback().await;
            return Err(refusal);
        }
    };
    tx.commit().await?;
    Ok(match claimed {
        Some(claimed) => Json(ApiData::ok(claimed)).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

/// `POST /v1/validator/claims/:validationId/lease` (body `{"claimId"}`):
/// the lease's new end, or 409 when the claim is not current.
pub async fn lease(
    State(state): State<SharedState>,
    called: Called,
    Path(validation): Path<String>,
    body: Bytes,
) -> Result<Json<ApiData<serde_json::Value>>, ApiError> {
    let signature = signed(&state, &called, &body)?;
    let mut tx = state.items.pool().begin().await?;
    match authenticate(&mut tx, &state, signature, &called.path.request).await {
        Err(refusal) => {
            let _ = tx.rollback().await;
            return Err(refusal);
        }
        Ok(Admission::Spent(refusal)) => {
            tx.commit().await?;
            return Err(refusal);
        }
        Ok(Admission::Verified(_)) => {}
    }
    let answer = match serde_json::from_slice::<LeaseBody>(&body) {
        Err(_) => Err(invalid_body()),
        Ok(LeaseBody { claim_id }) => match Uuid::parse_str(&validation) {
            Err(_) => Ok(None),
            Ok(validation) => claims::extend(&mut tx, state.as_ref(), validation, claim_id).await,
        },
    };
    let until = match answer {
        Ok(Some(until)) => until,
        other => {
            let _ = tx.rollback().await;
            return Err(match other {
                Err(refusal) => refusal,
                _ => ApiError::conflict("The claim is not current"),
            });
        }
    };
    tx.commit().await?;
    Ok(Json(ApiData::ok(json!({ "leaseUntil": iso(&until) }))))
}

/// `POST /v1/collections/:id/validation-result`: 204 once the verdict is
/// taken, whether or not its claim was current.
pub async fn verdict(
    State(state): State<SharedState>,
    called: Called,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let signature = signed(&state, &called, &body)?;
    let mut tx = state.items.pool().begin().await?;
    let verified = match authenticate(&mut tx, &state, signature, &called.path.request).await {
        Err(refusal) => {
            let _ = tx.rollback().await;
            return Err(refusal);
        }
        Ok(Admission::Spent(refusal)) => {
            tx.commit().await?;
            return Err(refusal);
        }
        Ok(Admission::Verified(verified)) => verified,
    };
    let answer = match claims::Verdict::parse(&body) {
        Err(refusal) => Err(refusal),
        Ok(parsed) => claims::settle(&mut tx, &state, &id, parsed, &verified).await,
    };
    let told = match answer {
        Ok(told) => told,
        Err(refusal) => {
            let _ = tx.rollback().await;
            return Err(refusal);
        }
    };
    tx.commit().await?;
    told.send(&state);
    Ok(StatusCode::NO_CONTENT)
}
