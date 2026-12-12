//! The builder's wire contract, as builder-server answers it: successes are
//! `{"ok":true,"data":...}` ([`ApiData`]); failures are
//! `{"ok":false,"data":...,"error":msg}` with the refusal's status and
//! `data` (`{}` unless the refusal names more). A database or internal
//! failure answers 500 `Internal Server Error` and never its detail, which
//! [`enveloped`] logs with the request's method and route. Every
//! timestamp is written as a JavaScript `Date` serializes:
//! `YYYY-MM-DDTHH:MM:SS.mmmZ` ([`iso`]).

use std::fmt;

use axum::Json;
use axum::extract::MatchedPath;
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::Serializer;
use serde_json::{Value, json};

pub use crate::shared::errors::ApiData;

const INTERNAL_MESSAGE: &str = "Internal Server Error";

/// A 500's cause, carried from [`ApiError::into_response`] to [`enveloped`].
#[derive(Clone)]
struct Failure {
    kind: &'static str,
    detail: String,
}
const TOO_MANY: &str = "Too many requests, try again in a minute";

/// What a published or locked refusal is about: upstream words the two
/// differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    Collection,
    Item,
}

/// Why a builder route refused a request: the one place each reason gets its
/// status ([`Refusal::status`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// 400: the request or its body is not one the route takes.
    Invalid,
    /// 401: the caller's identity is unknown (no, a malformed or an
    /// unverifiable signature).
    Unauthenticated,
    /// 403: the signer is known and holds no role the request needs.
    Denied,
    /// 404.
    NotFound,
    /// 408: an upload did not arrive in time.
    TimedOut,
    /// 409: the request conflicts with the current state.
    Conflict,
    /// 413: a body, an upload or a wallet's unpublished share is past its bound.
    TooLarge,
    /// 423: the collection is locked.
    Locked,
    /// 429: the caller or the node is past a rate or a daily bound.
    TooMany,
    /// 200 with `ok:false`: upstream's handler throws without a status.
    ThrownWithoutStatus,
    /// 500 with upstream's words, unlike a hidden internal failure.
    Failed,
    /// 502: a service the route waits on did not answer it.
    BadGateway,
    /// 503: the node can't tell yet; the client retries.
    Unavailable,
    /// 507: the node's unpublished share is past its bound.
    StorageFull,
}

impl Refusal {
    /// The status the refusal answers with.
    pub fn status(self) -> u16 {
        match self {
            Self::ThrownWithoutStatus => 200,
            Self::Invalid => 400,
            Self::Unauthenticated => 401,
            Self::Denied => 403,
            Self::NotFound => 404,
            Self::TimedOut => 408,
            Self::Conflict => 409,
            Self::TooLarge => 413,
            Self::Locked => 423,
            Self::TooMany => 429,
            Self::Failed => 500,
            Self::BadGateway => 502,
            Self::Unavailable => 503,
            Self::StorageFull => 507,
        }
    }
}

/// A builder route's failure, answered in upstream's envelope.
#[derive(Debug)]
pub enum ApiError {
    /// A refusal with its reason, error text and `data`.
    Refused {
        refusal: Refusal,
        error: String,
        data: Value,
    },
    /// A database failure: logged, answered as a bare 500.
    Database(sqlx::Error),
    /// Any other failure: logged, answered as a bare 500.
    Internal(String),
    /// 429 with a `Retry-After` of the wait, in whole seconds.
    Limited(std::time::Duration),
    /// 503 with `error` and a `Retry-After` of `after_secs`.
    RetryLater { error: String, after_secs: u64 },
}

impl ApiError {
    /// A refusal for `refusal` with `error` and empty `data`.
    pub fn refused(refusal: Refusal, error: impl Into<String>) -> Self {
        Self::Refused {
            refusal,
            error: error.into(),
            data: json!({}),
        }
    }
    /// [`Refusal::Invalid`].
    pub fn bad_request(error: impl Into<String>) -> Self {
        Self::refused(Refusal::Invalid, error)
    }
    /// [`Refusal::Unauthenticated`].
    pub fn unauthorized(error: impl Into<String>) -> Self {
        Self::refused(Refusal::Unauthenticated, error)
    }
    /// [`Refusal::Denied`].
    pub fn forbidden(error: impl Into<String>) -> Self {
        Self::refused(Refusal::Denied, error)
    }
    /// [`Refusal::NotFound`].
    pub fn not_found(error: impl Into<String>) -> Self {
        Self::refused(Refusal::NotFound, error)
    }
    /// [`Refusal::TimedOut`].
    pub fn timed_out(error: impl Into<String>) -> Self {
        Self::refused(Refusal::TimedOut, error)
    }
    /// [`Refusal::Conflict`].
    pub fn conflict(error: impl Into<String>) -> Self {
        Self::refused(Refusal::Conflict, error)
    }
    /// [`Refusal::TooLarge`].
    pub fn too_large(error: impl Into<String>) -> Self {
        Self::refused(Refusal::TooLarge, error)
    }
    /// [`Refusal::TooMany`].
    pub fn too_many(error: impl Into<String>) -> Self {
        Self::refused(Refusal::TooMany, error)
    }
    /// [`Refusal::ThrownWithoutStatus`].
    pub fn thrown_without_status(error: impl Into<String>) -> Self {
        Self::refused(Refusal::ThrownWithoutStatus, error)
    }
    /// [`Refusal::Failed`].
    pub fn failed(error: impl Into<String>) -> Self {
        Self::refused(Refusal::Failed, error)
    }
    /// [`Refusal::BadGateway`].
    pub fn bad_gateway(error: impl Into<String>) -> Self {
        Self::refused(Refusal::BadGateway, error)
    }
    /// [`Refusal::Unavailable`].
    pub fn service_unavailable(error: impl Into<String>) -> Self {
        Self::refused(Refusal::Unavailable, error)
    }
    /// [`Refusal::StorageFull`].
    pub fn storage_full(error: impl Into<String>) -> Self {
        Self::refused(Refusal::StorageFull, error)
    }
    /// 500, with `detail` logged and never answered.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::Internal(detail.into())
    }

    /// The refusal with upstream's `data` for it.
    pub fn with_data(self, data: Value) -> Self {
        match self {
            Self::Refused { refusal, error, .. } => Self::Refused {
                refusal,
                error,
                data,
            },
            other => other,
        }
    }

    /// `withAuthentication`'s refusal: 401 `Unauthenticated`, `message`
    /// under `data`.
    pub fn unauthenticated(message: &str) -> Self {
        Self::unauthorized("Unauthenticated").with_data(json!({ "message": message }))
    }

    /// 409 for a write to published content; `action` is upstream's
    /// (`deleted`, `updated`, `updated or inserted`, `inserted`,
    /// `inserted or updated`, `updated with a new rarity`).
    pub fn published(subject: Subject, id: &str, action: &str) -> Self {
        let error = match subject {
            Subject::Collection => format!("The collection is published. It can't be {action}."),
            Subject::Item => format!(
                "The collection that contains this item has been already published. The item can't be {action}."
            ),
        };
        Self::conflict(error).with_data(json!({ "id": id }))
    }

    /// [`Refusal::Locked`].
    pub fn locked(error: impl Into<String>) -> Self {
        Self::refused(Refusal::Locked, error)
    }

    /// 423 for a write to a locked collection or one of its items, worded as
    /// upstream words each.
    pub fn locked_subject(subject: Subject, id: &str, action: &str) -> Self {
        let error = match subject {
            Subject::Collection => format!("The collection is locked. It can't be {action}."),
            Subject::Item => {
                format!("The collection for the item is locked. The item can't be {action}.")
            }
        };
        Self::locked(error).with_data(json!({ "id": id }))
    }

    /// `GET /v1/items/:collectionAddress/:itemId/contents` for an item no
    /// published collection holds: upstream's handler throws without a
    /// status, so it answers 200 with `ok:false` (its `Item.router.spec.ts`
    /// asserts it).
    pub fn item_does_not_exist() -> Self {
        Self::thrown_without_status("The item doesn't exist.")
    }

    /// The status the failure answers with.
    pub fn status(&self) -> u16 {
        match self {
            Self::Refused { refusal, .. } => refusal.status(),
            Self::Database(_) | Self::Internal(_) => 500,
            Self::Limited(_) => Refusal::TooMany.status(),
            Self::RetryLater { .. } => Refusal::Unavailable.status(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { error, .. } => f.write_str(error),
            Self::Database(e) => write!(f, "database error: {e}"),
            Self::Internal(m) => f.write_str(m),
            Self::Limited(_) => f.write_str(TOO_MANY),
            Self::RetryLater { error, .. } => f.write_str(error),
        }
    }
}

impl std::error::Error for ApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(e) => Some(e),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        Self::Database(e)
    }
}

impl From<crate::storage::StorageError> for ApiError {
    fn from(error: crate::storage::StorageError) -> Self {
        match error {
            crate::storage::StorageError::Authority(error) => {
                tracing::warn!(%error, "builder blob authority unavailable");
                Self::service_unavailable("content authority temporarily unavailable")
            }
            crate::storage::StorageError::NotRefreshed(error) => {
                tracing::warn!(%error, "a stored builder blob could not be kept");
                Self::RetryLater {
                    error: "The content store is busy; retry shortly".into(),
                    after_secs: crate::storage::REFRESH_RETRY_AFTER_SECS,
                }
            }
            other => Self::internal(other.to_string()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, error, data, failure) = match self {
            Self::Limited(wait) => {
                let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
                let mut response = envelope(Refusal::TooMany.status(), TOO_MANY, json!({}));
                if let Ok(after) = seconds.clamp(1, 86_400).to_string().try_into() {
                    response.headers_mut().insert(header::RETRY_AFTER, after);
                }
                return response;
            }
            Self::RetryLater { error, after_secs } => {
                let mut response = envelope(Refusal::Unavailable.status(), &error, json!({}));
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, after_secs.into());
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                );
                return response;
            }
            Self::Refused {
                refusal,
                error,
                data,
            } => (refusal.status(), error, data, None),
            Self::Database(e) => (
                500,
                INTERNAL_MESSAGE.to_string(),
                json!({}),
                Some(Failure {
                    kind: "database",
                    detail: e.to_string(),
                }),
            ),
            Self::Internal(m) => (
                500,
                INTERNAL_MESSAGE.to_string(),
                json!({}),
                Some(Failure {
                    kind: "internal",
                    detail: m,
                }),
            ),
        };
        let mut response = envelope(status, &error, data);
        if response.status().is_server_error() {
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-store"),
            );
        }
        if let Some(failure) = failure {
            response.extensions_mut().insert(failure);
        }
        response
    }
}

fn envelope(status: u16, error: &str, data: Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(json!({ "ok": false, "data": data, "error": error })),
    )
        .into_response()
}

/// `t` as `Date.prototype.toISOString` writes it.
pub fn iso(t: &DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `serialize_with` for a timestamp field.
pub fn iso_timestamp<S: Serializer>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&iso(t))
}

/// `serialize_with` for an optional timestamp field (`null` when absent).
pub fn iso_timestamp_opt<S: Serializer>(
    t: &Option<DateTime<Utc>>,
    s: S,
) -> Result<S::Ok, S::Error> {
    match t {
        Some(t) => iso_timestamp(t, s),
        None => s.serialize_none(),
    }
}

/// Logs and takes the cause a 500 carries, so a caller outside the builder's
/// router, such as the operator console's direct handler calls, records it as
/// [`enveloped`] does for the router's own answers.
pub fn log_failure(method: &str, route: &str, response: &mut Response) {
    if let Some(Failure { kind, detail }) = response.extensions_mut().remove::<Failure>() {
        tracing::error!(method, route, kind, error = %detail, "builder route failed");
    }
}

/// A refusal the router answered itself (an extractor's, a method the route
/// does not serve) in the envelope, with the status's own words instead of
/// the parser's; an unusable JSON body is upstream's `Invalid request body`.
/// A 500's cause is logged here with the request's method and route.
pub async fn enveloped(method: Method, route: MatchedPath, mut response: Response) -> Response {
    log_failure(method.as_str(), route.as_str(), &mut response);
    let status = response.status();
    let is_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if is_json || !(status.is_client_error() || status.is_server_error()) {
        return response;
    }
    let (status, error) = match status {
        StatusCode::UNPROCESSABLE_ENTITY | StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            (400, "Invalid request body")
        }
        other => (other.as_u16(), other.canonical_reason().unwrap_or("Error")),
    };
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(header::CONTENT_TYPE);
    parts.headers.remove(header::CONTENT_LENGTH);
    let mut answer = envelope(status, error, json!({}));
    answer.headers_mut().extend(parts.headers);
    answer
}

/// `Cache-Control: private, no-store` on a route that reads a signature.
pub async fn private_response(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn wire(err: ApiError) -> (StatusCode, Value) {
        let resp = err.into_response();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn a_handler_called_outside_the_router_logs_the_cause_and_stops_carrying_it() {
        let mut answer = ApiError::internal("the pool is closed").into_response();
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(answer.extensions().get::<Failure>().is_some());
        log_failure("PATCH", "/v1/collections/{id}/items/status", &mut answer);
        assert!(answer.extensions().get::<Failure>().is_none());
    }

    #[tokio::test]
    async fn a_store_that_could_not_keep_its_blob_is_retried_later() {
        let error =
            crate::storage::StorageError::NotRefreshed(std::io::ErrorKind::PermissionDenied.into());
        let response = ApiError::from(error).into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "5");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({ "ok": false, "data": {}, "error": "The content store is busy; retry shortly" })
        );
    }

    #[tokio::test]
    async fn a_refusal_is_the_upstream_failure_envelope() {
        assert_eq!(
            wire(ApiError::not_found("Not found")).await,
            (
                StatusCode::NOT_FOUND,
                json!({ "ok": false, "data": {}, "error": "Not found" })
            )
        );
        assert_eq!(
            wire(
                ApiError::unauthorized("Unauthorized").with_data(json!({ "eth_address": "0xabc" }))
            )
            .await,
            (
                StatusCode::UNAUTHORIZED,
                json!({ "ok": false, "data": { "eth_address": "0xabc" }, "error": "Unauthorized" })
            )
        );
        assert_eq!(
            wire(ApiError::unauthenticated("Invalid signature")).await,
            (
                StatusCode::UNAUTHORIZED,
                json!({ "ok": false, "data": { "message": "Invalid signature" }, "error": "Unauthenticated" })
            )
        );
    }

    #[tokio::test]
    async fn published_and_locked_refusals_carry_upstreams_text_and_id() {
        assert_eq!(
            wire(ApiError::published(
                Subject::Collection,
                "c1",
                "updated or inserted"
            ))
            .await,
            (
                StatusCode::CONFLICT,
                json!({ "ok": false, "data": { "id": "c1" }, "error": "The collection is published. It can't be updated or inserted." })
            )
        );
        assert_eq!(
            wire(ApiError::published(Subject::Item, "i1", "deleted")).await,
            (
                StatusCode::CONFLICT,
                json!({ "ok": false, "data": { "id": "i1" }, "error": "The collection that contains this item has been already published. The item can't be deleted." })
            )
        );
        assert_eq!(
            wire(ApiError::locked_subject(
                Subject::Collection,
                "c1",
                "deleted"
            ))
            .await,
            (
                StatusCode::LOCKED,
                json!({ "ok": false, "data": { "id": "c1" }, "error": "The collection is locked. It can't be deleted." })
            )
        );
        assert_eq!(
            wire(ApiError::locked_subject(
                Subject::Item,
                "i1",
                "inserted or updated"
            ))
            .await,
            (
                StatusCode::LOCKED,
                json!({ "ok": false, "data": { "id": "i1" }, "error": "The collection for the item is locked. The item can't be inserted or updated." })
            )
        );
    }

    #[tokio::test]
    async fn each_refusal_answers_upstreams_status_with_its_words() {
        for (refused, status) in [
            (ApiError::thrown_without_status("thrown"), 200),
            (ApiError::bad_request("invalid"), 400),
            (ApiError::unauthorized("who"), 401),
            (ApiError::forbidden("denied"), 403),
            (ApiError::not_found("missing"), 404),
            (ApiError::timed_out("late"), 408),
            (ApiError::conflict("conflict"), 409),
            (ApiError::too_large("large"), 413),
            (ApiError::locked("locked"), 423),
            (ApiError::too_many("many"), 429),
            (ApiError::failed("failed"), 500),
            (ApiError::bad_gateway("gateway"), 502),
            (ApiError::service_unavailable("unavailable"), 503),
            (ApiError::storage_full("full"), 507),
        ] {
            let error = refused.to_string();
            assert_eq!(
                wire(refused).await,
                (
                    StatusCode::from_u16(status).unwrap(),
                    json!({ "ok": false, "data": {}, "error": error })
                ),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn the_missing_item_contents_answer_ok_false_with_200() {
        assert_eq!(
            wire(ApiError::item_does_not_exist()).await,
            (
                StatusCode::OK,
                json!({ "ok": false, "data": {}, "error": "The item doesn't exist." })
            )
        );
    }

    #[tokio::test]
    async fn database_and_internal_errors_do_not_expose_details() {
        for err in [
            ApiError::Database(sqlx::Error::Protocol(
                "relation \"builder.items\" at /var/lib/x".into(),
            )),
            ApiError::internal("storing bafy: /srv/blobs/ab/cd: permission denied"),
        ] {
            assert_eq!(
                wire(err).await,
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "ok": false, "data": {}, "error": "Internal Server Error" })
                )
            );
        }
    }

    #[test]
    fn timestamps_are_written_as_javascript_dates() {
        let t = DateTime::parse_from_rfc3339("2023-11-14T22:13:20.123456+00:00")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(iso(&t), "2023-11-14T22:13:20.123Z");
        let whole = DateTime::from_timestamp_millis(1_767_225_600_000).unwrap();
        assert_eq!(iso(&whole), "2026-01-01T00:00:00.000Z");
        #[derive(serde::Serialize)]
        struct Row {
            #[serde(serialize_with = "iso_timestamp")]
            at: DateTime<Utc>,
            #[serde(serialize_with = "iso_timestamp_opt")]
            maybe: Option<DateTime<Utc>>,
        }
        assert_eq!(
            serde_json::to_value(Row {
                at: whole,
                maybe: None
            })
            .unwrap(),
            json!({ "at": "2026-01-01T00:00:00.000Z", "maybe": null })
        );
    }
}
