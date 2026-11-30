//! `GET /v1/logs/tail`: new log lines as server-sent events, read from the store, never from
//! process memory, so any replica serves any stream.
//!
//! - The stream follows insertion order `(InsertedAt, Timestamp, Seq, EventId)`: a batch that
//!   reaches the store late is still delivered, which an event-time cursor would skip. Rows are
//!   read only once they are older than the commit lag, so an insert still committing is read
//!   on a later poll instead of being passed over.
//! - Each `log` event's `id` is its position ([`TailPosition`]); `Last-Event-ID` resumes after
//!   it on any replica, at most an hour back. `lines` replays the newest lines first, each carrying the stream's start
//!   position, so a reconnect after the replay resumes where the live part began.
//! - Access is rechecked every `recheck` (through the permission cache); a refusal ends the
//!   stream with an `error` event, as does a recheck that keeps failing past its grace. The
//!   stream closes without an error (the client reconnects and resumes) when the scoped login
//!   expires, after `max_duration`, or when the store keeps failing.
//! - `: ping` comments keep idle connections open; `retry:` sets the reconnect delay.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{OriginalUri, Query, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use crate::api::{Params, Shared, log_entry, now_ms};
use crate::auth::{Caller, Operation};
use crate::cursor::TailPosition;
use crate::error::ApiError;
use crate::queries::{self, LogRow, StartRow};
use crate::range::retention_start_ms;
use crate::scene::Scene;

/// Lines `lines` may replay at most.
pub const MAX_REPLAY: u32 = 1000;
/// Tails one address may hold open on this process.
pub const MAX_TAILS_PER_ADDRESS: usize = 4;
/// Tails one client source (its address, or a trusted proxy's `X-Real-IP`) may hold open on
/// this process, whatever wallets it signs with.
pub const MAX_TAILS_PER_SOURCE: usize = 16;
/// Consecutive failed polls after which the stream closes for the client to resume elsewhere.
const MAX_POLL_FAILURES: u32 = 5;
/// How far back a `Last-Event-ID` resumes: an older one resumes here, so a stale or forged id
/// cannot turn a tail into a scan of the whole retention.
const MAX_RESUME_AGE_MS: i64 = 60 * 60 * 1000;
/// The wait before a failed recheck is tried again.
const RECHECK_RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy)]
pub struct TailSettings {
    pub poll: Duration,
    pub commit_lag_ms: u32,
    pub batch: u32,
    pub recheck: Duration,
    /// How long a recheck may keep failing (store or node unavailable) before the stream ends.
    pub recheck_grace: Duration,
    pub max_duration: Duration,
    pub keep_alive: Duration,
    /// The `retry:` the client reconnects after.
    pub retry: Duration,
}

impl Default for TailSettings {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(1),
            commit_lag_ms: 2000,
            // 200 entries of 8192 characters stay under the store's result cap.
            batch: 200,
            recheck: Duration::from_secs(300),
            recheck_grace: Duration::from_secs(300),
            max_duration: Duration::from_secs(30 * 60),
            keep_alive: Duration::from_secs(15),
            retry: Duration::from_secs(2),
        }
    }
}

/// The open tails of this process: a global cap, a per-address one and a per-source one.
pub struct Tails {
    slots: Arc<Semaphore>,
    open: Arc<Mutex<HashMap<String, usize>>>,
}

#[derive(Debug)]
pub struct TailGuard {
    _slot: OwnedSemaphorePermit,
    keys: Vec<String>,
    open: Arc<Mutex<HashMap<String, usize>>>,
}

impl Drop for TailGuard {
    fn drop(&mut self) {
        let mut counts = self.open.lock();
        for key in &self.keys {
            if let Some(n) = counts.get_mut(key) {
                *n -= 1;
                if *n == 0 {
                    counts.remove(key);
                }
            }
        }
    }
}

impl Tails {
    pub fn new(max: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(max.max(1))),
            open: Arc::default(),
        }
    }

    /// A slot for `address`'s tail from `source` (`None` when the peer names no client).
    pub fn open(&self, address: &str, source: Option<&str>) -> Result<TailGuard, ApiError> {
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::unavailable("Too many open tails; try again shortly", 5))?;
        let mut keys = vec![format!("address:{address}")];
        let mut caps = vec![MAX_TAILS_PER_ADDRESS];
        if let Some(source) = source {
            keys.push(format!("source:{source}"));
            caps.push(MAX_TAILS_PER_SOURCE);
        }
        let mut counts = self.open.lock();
        if keys
            .iter()
            .zip(&caps)
            .any(|(key, cap)| counts.get(key).is_some_and(|n| n >= cap))
        {
            return Err(ApiError::too_many(
                "Too many open tails for this address",
                30,
            ));
        }
        for key in &keys {
            *counts.entry(key.clone()).or_insert(0) += 1;
        }
        Ok(TailGuard {
            _slot: slot,
            keys,
            open: self.open.clone(),
        })
    }
}

fn log_event(row: &LogRow, id: &TailPosition) -> Event {
    Event::default()
        .event("log")
        .id(id.encode())
        .data(log_entry(row).to_string())
}

fn error_event(message: &str) -> Event {
    Event::default()
        .event("error")
        .data(json!({ "error": message }).to_string())
}

pub async fn tail(
    State(state): State<Shared>,
    uri: OriginalUri,
    headers: HeaderMap,
    Query(params): Query<Params>,
) -> Result<Response, ApiError> {
    let (caller, scene) = state.admit(Operation::LogsRead, &uri, &headers).await?;
    let lines = match params
        .get("lines")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        None => 0,
        Some(raw) => raw
            .parse::<u32>()
            .ok()
            .filter(|n| *n <= MAX_REPLAY)
            .ok_or_else(|| ApiError::bad_request("lines must be an integer from 0 to 1000"))?,
    };
    let resume = match headers.get("last-event-id").map(HeaderValue::to_str) {
        None => None,
        Some(Ok(raw)) if raw.trim().is_empty() => None,
        Some(Ok(raw)) => Some(
            TailPosition::decode(raw)
                .ok_or_else(|| ApiError::bad_request("Invalid Last-Event-ID"))?,
        ),
        Some(Err(_)) => return Err(ApiError::bad_request("Invalid Last-Event-ID")),
    };
    let guard = state.tails.open(
        &caller.address,
        catalyst_shared::eip1654_budget::current_source().as_deref(),
    )?;
    let settings = state.tail;
    let key = scene.key();
    let retention_s = retention_start_ms(now_ms()).div_euclid(1000);

    let (start, replay) = match resume {
        Some(position) => {
            let oldest = now_ms() - MAX_RESUME_AGE_MS;
            let position = if position.inserted_ms < oldest {
                TailPosition::after_inserted(oldest)
            } else {
                position
            };
            (position, Vec::new())
        }
        None => {
            let rows: Vec<StartRow> = state
                .store
                .rows(&queries::tail_start(
                    state.scope(&key),
                    settings.commit_lag_ms,
                ))
                .await?;
            let start_ms = rows
                .first()
                .map(|r| r.start_ms)
                .ok_or_else(|| ApiError::unavailable("The telemetry store gave no clock", 5))?;
            let replay: Vec<LogRow> = if lines > 0 {
                crate::api::log_page(&state.store, lines, |n| {
                    queries::tail_replay(
                        state.scope(&key),
                        start_ms,
                        retention_s,
                        n,
                        crate::api::MAX_MESSAGE_CHARS,
                    )
                })
                .await?
                .1
            } else {
                Vec::new()
            };
            (TailPosition::after_inserted(start_ms), replay)
        }
    };

    let (tx, mut rx) = mpsc::channel::<Event>(64);
    tokio::spawn(follow(
        state.clone(),
        caller,
        scene,
        start,
        replay,
        tx,
        guard,
    ));
    let stream =
        futures::stream::poll_fn(move |cx| rx.poll_recv(cx).map(|e| e.map(Ok::<_, Infallible>)));
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(settings.keep_alive).text("ping"))
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

/// What ends a stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Recheck {
    Continue,
    /// Access is gone: end with this `error`.
    Refused(String),
    /// The scene now resolves to another key (redeployed elsewhere): close, the client resumes.
    Moved,
    /// The check could not run.
    Failed,
}

pub fn recheck_outcome(result: &Result<Arc<Scene>, ApiError>, key: &str) -> Recheck {
    match result {
        Ok(scene) if scene.key() == key => Recheck::Continue,
        Ok(_) => Recheck::Moved,
        Err(e) if matches!(e.status.as_u16(), 400 | 401 | 403 | 404) => {
            Recheck::Refused(e.message.clone())
        }
        Err(_) => Recheck::Failed,
    }
}

async fn follow(
    state: Shared,
    caller: Caller,
    scene: Arc<Scene>,
    start: TailPosition,
    replay: Vec<LogRow>,
    tx: mpsc::Sender<Event>,
    _guard: TailGuard,
) {
    let settings = state.tail;
    let key = scene.key();
    let send = |event: Event| {
        let tx = tx.clone();
        async move { tx.send(event).await.is_ok() }
    };
    if !send(Event::default().retry(settings.retry)).await {
        return;
    }
    for row in replay.iter().rev() {
        if !send(log_event(row, &start)).await {
            return;
        }
    }
    let opened = Instant::now();
    let mut position = start;
    let mut next_recheck = opened + settings.recheck;
    let mut failing_since: Option<Instant> = None;
    let mut poll_failures = 0;
    loop {
        let now = Instant::now();
        if now.duration_since(opened) >= settings.max_duration
            || caller.expires_ms.is_some_and(|exp| now_ms() >= exp)
        {
            return;
        }
        if now >= next_recheck {
            let result = state
                .access
                .authorize(&caller.target, &caller.address)
                .await;
            match recheck_outcome(&result, &key) {
                Recheck::Continue => {
                    failing_since = None;
                    next_recheck = now + settings.recheck;
                }
                Recheck::Moved => return,
                Recheck::Refused(message) => {
                    send(error_event(&message)).await;
                    return;
                }
                Recheck::Failed => {
                    let since = *failing_since.get_or_insert(now);
                    if now.duration_since(since) >= settings.recheck_grace {
                        send(error_event("Access to the scene could not be rechecked")).await;
                        return;
                    }
                    next_recheck = now + RECHECK_RETRY.min(settings.recheck);
                }
            }
        }
        let retention_s = retention_start_ms(now_ms()).div_euclid(1000);
        let query = queries::tail_poll(
            state.scope(&key),
            position,
            retention_s,
            settings.commit_lag_ms,
            settings.batch,
            crate::api::MAX_MESSAGE_CHARS,
        );
        let mut full = false;
        match state.store.rows::<LogRow>(&query).await {
            Ok(rows) => {
                poll_failures = 0;
                full = rows.len() >= settings.batch as usize;
                for row in &rows {
                    position = row.tail_position();
                    if !send(log_event(row, &position)).await {
                        return;
                    }
                }
            }
            Err(error) => {
                poll_failures += 1;
                tracing::debug!(%error, "tail poll failed");
                if poll_failures >= MAX_POLL_FAILURES {
                    return;
                }
            }
        }
        if !full {
            tokio::select! {
                () = tokio::time::sleep(settings.poll) => {}
                () = tx.closed() => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Parcel;

    #[test]
    fn tail_slots_are_capped_globally_and_per_address() {
        let tails = Tails::new(5);
        let held: Vec<_> = (0..MAX_TAILS_PER_ADDRESS)
            .map(|_| tails.open("0xa", None).unwrap())
            .collect();
        assert_eq!(tails.open("0xa", None).unwrap_err().status.as_u16(), 429);
        let other = tails.open("0xb", None).unwrap();
        assert_eq!(tails.open("0xc", None).unwrap_err().status.as_u16(), 503);
        drop(held);
        drop(other);
        assert!(tails.open("0xa", None).is_ok());
    }

    #[test]
    fn one_source_cannot_hold_every_slot_with_fresh_wallets() {
        let tails = Tails::new(100);
        let held: Vec<_> = (0..MAX_TAILS_PER_SOURCE)
            .map(|i| tails.open(&format!("0x{i}"), Some("203.0.113.7")).unwrap())
            .collect();
        assert_eq!(
            tails
                .open("0xfresh", Some("203.0.113.7"))
                .unwrap_err()
                .status
                .as_u16(),
            429
        );
        assert!(tails.open("0xfresh", Some("198.51.100.1")).is_ok());
        drop(held);
        assert!(tails.open("0xfresh", Some("203.0.113.7")).is_ok());
    }

    #[test]
    fn rechecks_end_on_refusal_and_close_on_a_moved_scene() {
        let scene = Arc::new(Scene {
            world: None,
            entity_id: "e".into(),
            base: Parcel { x: 1, y: 1 },
            parcels: vec![Parcel { x: 1, y: 1 }],
            logs_permissions: vec![],
        });
        assert_eq!(
            recheck_outcome(&Ok(scene.clone()), "genesis:1,1"),
            Recheck::Continue
        );
        assert_eq!(recheck_outcome(&Ok(scene), "genesis:0,0"), Recheck::Moved);
        assert_eq!(
            recheck_outcome(&Err(ApiError::forbidden("gone")), "k"),
            Recheck::Refused("gone".into())
        );
        assert_eq!(
            recheck_outcome(&Err(ApiError::unavailable("later", 5)), "k"),
            Recheck::Failed
        );
    }
}
