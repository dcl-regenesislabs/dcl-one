//! Segment destination webhooks for Explorer events (`POST /forward`) and
//! web identify events (`POST /forward-web`), mounted under `/events-notifier`
//! behind the Social writes switch. Each delivery verifies the Segment
//! HMAC before parsing and storing an immutable `social.client_events` row.
//! Explorer events also verify the wallet's login delegation. A copied
//! delegation does not prove that the wallet sent the event; consumers must
//! not flag a wallet on these client claims alone.
//!
//! Checkpoint onboarding is not served. Login events remain ordinary client
//! events and do not record onboarding progress. The retained events feed
//! badges and the `social.client_events` notification channel. The leased
//! purge bounds retention with `CLIENT_EVENTS_RETENTION_DAYS`.
//!
//! `SEGMENT_SIGNING_KEY` is the shared HMAC-SHA1 key (`x-signature`); unset,
//! deliveries answer 503. A signature refusal is 401, invalid input 400,
//! and accepted deliveries answer `{ok: true}` (`validationPassed` on web).
//! The writes switch answers 503 with `Retry-After`.

mod explorer;
pub mod store;
mod web;

use std::sync::Arc;
use std::time::Duration;

use crate::shared::routing::post;
use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::jobs::{Jobs, PeriodicCfg};

/// The settings `serve` resolves from `Config` (`SocialConfig`).
#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// `SEGMENT_SIGNING_KEY`; unset, every route answers 503.
    pub signing_key: Option<String>,
    /// `FORCE_EXPLORER_CONTEXT_VALIDATION`: a soft context check refuses the event.
    pub force_context_validation: bool,
    /// `SEGMENT_EXPECTED_REALM` and `SEGMENT_EXPECTED_REALM_URL`: the realm
    /// check of the notifier's production environment; unset, skipped.
    pub expected_realm: Option<String>,
    pub expected_realm_url: Option<String>,
    /// `SEGMENT_WEB_PROJECT_ID`: the project whose identify events are stored.
    pub web_project_id: String,
    /// `CLIENT_EVENTS_RETENTION_DAYS`.
    pub retention: Duration,
}

pub struct State {
    pub pool: PgPool,
    pub settings: Settings,
}

pub type SharedState = Arc<State>;

impl State {
    pub fn new(pool: PgPool, settings: Settings) -> Self {
        Self { pool, settings }
    }

    /// The hourly purge of rows older than the retention: at most a million
    /// rows a pass, so the table keeps up with some 280 inserts a second.
    pub fn spawn_jobs(self: &Arc<Self>, jobs: &Jobs) {
        let state = self.clone();
        jobs.spawn_periodic_leased(
            "client-events-purge",
            PeriodicCfg::every(Duration::from_secs(3600))
                .with_jitter(Duration::from_secs(60))
                .with_error_backoff(Duration::from_secs(3600)),
            move |ctx| {
                let state = state.clone();
                async move {
                    let retention = chrono::Duration::from_std(state.settings.retention)?;
                    let deleted = store::purge(&state.pool, chrono::Utc::now() - retention).await?;
                    if deleted > 0 {
                        tracing::info!(deleted, "client events purge pass");
                        ctx.progress(format!("deleted {deleted}"));
                    }
                    Ok(())
                }
            },
        );
    }
}

/// The routes, unprefixed: nest under `/events-notifier`. Segment events are
/// small; bodies are capped at 256 KiB.
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/forward", post(explorer::forward))
        .route("/forward-web", post(web::forward))
        .layer(axum::extract::DefaultBodyLimit::max(256 * 1024))
        .with_state(state)
}

/// The notifier's envelope: `{ok: false, error}` under `status`.
fn refused(status: StatusCode, error: &str) -> Response {
    reply(status, json!({ "ok": false, "error": error }))
}

fn reply(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// The signature check every route runs first: 503 without a key, 401 when
/// `x-signature` is missing or is not the body's HMAC.
fn gate(state: &State, headers: &HeaderMap, body: &[u8]) -> Result<(), Response> {
    let Some(key) = state.settings.signing_key.as_deref() else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::RETRY_AFTER, "3600"),
            ],
            json!({
                "ok": false,
                "error": "Service Unavailable",
                "message": "SEGMENT_SIGNING_KEY is not set: this node is not a Segment destination",
            })
            .to_string(),
        )
            .into_response());
    };
    let signature = headers.get("x-signature").and_then(|v| v.to_str().ok());
    if !crate::shared::segment_signature::verify(key.as_bytes(), body, signature) {
        tracing::warn!(
            signature = signature.unwrap_or("empty-signature"),
            "Segment webhook: invalid signature"
        );
        return Err(refused(StatusCode::UNAUTHORIZED, "Invalid signature"));
    }
    Ok(())
}

/// `new Date(value).getTime()` for the RFC 3339 strings Segment sends.
fn parse_time(value: Option<&Value>) -> Option<chrono::DateTime<chrono::Utc>> {
    let text = value?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
}

/// An object of the pairs whose value is present: what `JSON.stringify`
/// keeps of an object literal with `undefined` members.
fn object(pairs: &[(&str, Option<&Value>)]) -> Value {
    Value::Object(
        pairs
            .iter()
            .filter_map(|(key, value)| value.map(|v| (key.to_string(), v.clone())))
            .collect(),
    )
}

/// A non-empty string member of `value`.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// The bound on the identity columns a client string reaches (`key`, the
/// session, anonymous and realm ids, the IP): the row's key and the notify
/// payload, which Postgres caps at 8000 bytes once escaped (a quote or a
/// backslash doubles, a control character is six bytes, so [`identity`]
/// refuses those), so a longer optional value is absent and a longer
/// `messageId` refuses the event.
pub(crate) const MAX_IDENTITY_BYTES: usize = 512;

/// [`text`] within [`MAX_IDENTITY_BYTES`] and free of control characters.
fn identity<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    text(value, key).filter(|s| s.len() <= MAX_IDENTITY_BYTES && !s.chars().any(char::is_control))
}
