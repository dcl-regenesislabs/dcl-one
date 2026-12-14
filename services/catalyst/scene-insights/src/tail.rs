//! The live tail, `GET /v1/realms/{realm}/scenes/{parcel}/logs` with
//! `Accept: text/event-stream`: new matching lines as server-sent events, read from the store,
//! never from process memory, so any replica serves any stream. The page's filters (`level`,
//! `source`, `q`, `execution`) apply; `limit` (0-1000) replays the newest lines first.
//!
//! - The stream follows insertion order `(InsertedAt, Timestamp, Seq, EventId)`: a batch that
//!   reaches the store late is still delivered, which an event-time cursor would skip. Rows are
//!   read only once they are older than the commit lag, so an insert still committing is read
//!   on a later poll instead of being passed over.
//! - Each `log` event's `id` is its position ([`TailPosition`]); `Last-Event-ID` resumes after
//!   it on any replica, at most an hour back. Replayed lines carry the stream's start position,
//!   so a reconnect after the replay resumes where the live part began.
//! - Access is rechecked every `recheck` (through the permission cache); a refusal ends the
//!   stream with an `error` event, as does a recheck that keeps failing past its grace. The
//!   stream closes without an error (the client reconnects and resumes) when the scoped login
//!   expires, after `max_duration`, when the store keeps failing, or when the process stops.
//! - Polls run on the store's tail slots, apart from the request slots. A poll the store is too
//!   busy for is load, not a failure: the tail waits longer (doubling to 30 s, jittered, never
//!   past its end or its next recheck) and stays open. The open tails are held to what those
//!   slots carry ([`capacity`]).
//! - `: ping` comments keep idle connections open; `retry:` sets the reconnect delay.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use crate::access::Grant;
use crate::api::{Admitted, Params, Shared, log_entry, log_filters, now_ms, param};
use crate::auth::Caller;
use crate::cursor::TailPosition;
use crate::error::ApiError;
use crate::queries::{self, LogFilters, LogRow, StartRow};
use crate::range::retention_start_ms;
use crate::scene::SceneTarget;
use crate::store::StoreError;

/// Lines `lines` may replay at most.
pub const MAX_REPLAY: u32 = 1000;
/// Tails one address may hold open on this process.
pub const MAX_TAILS_PER_ADDRESS: usize = 4;
/// Tails one client source (its address, or a trusted proxy's `X-Real-IP`) may hold open on
/// this process, whatever wallets it signs with.
pub const MAX_TAILS_PER_SOURCE: usize = 16;
/// Failed polls since the last answered one after which the stream closes for the client to
/// resume elsewhere; a busy store is not counted.
const MAX_POLL_FAILURES: u32 = 5;
/// Open tails one tail-poll slot carries: each polls once per `poll` and holds the slot for its
/// query, so with more a poll waits for the slot more often than it runs.
pub const TAILS_PER_TAIL_QUERY: usize = 25;
/// The longest a tail waits after a busy store before it polls again.
const MAX_BUSY_WAIT: Duration = Duration::from_secs(30);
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

/// The open tails this process serves: `max_tails`, held to what its tail-poll slots carry.
pub fn capacity(max_tails: usize, tail_queries: usize) -> usize {
    max_tails
        .min(tail_queries.saturating_mul(TAILS_PER_TAIL_QUERY))
        .max(1)
}

/// A stream's polls since the last one the store answered.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Polls {
    failures: u32,
    busy: u32,
}

impl Polls {
    pub fn answered(&mut self) {
        *self = Self::default();
    }

    /// The wait before the next poll after `error`, or `None` when the stream closes. A busy
    /// store doubles the wait up to [`MAX_BUSY_WAIT`] and counts nothing; any other error
    /// counts toward [`MAX_POLL_FAILURES`].
    pub fn failed(&mut self, error: &StoreError, poll: Duration) -> Option<Duration> {
        if *error == StoreError::Busy {
            self.busy = self.busy.saturating_add(1);
            let factor = 1u32.checked_shl(self.busy).unwrap_or(u32::MAX);
            return Some(poll.saturating_mul(factor).min(MAX_BUSY_WAIT).max(poll));
        }
        self.failures += 1;
        (self.failures < MAX_POLL_FAILURES).then_some(poll)
    }
}

/// `wait` cut by up to half, so tails that backed off together do not poll together again.
fn jittered(wait: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let roll = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
        % 1000;
    let half = wait / 2;
    half + half * u32::try_from(roll).unwrap_or(0) / 1000
}

/// The stream's next deadline, when the loop must run again whatever the wait.
#[derive(Debug, Clone, Copy)]
struct Due {
    opened: Instant,
    max_duration: Duration,
    next_recheck: Instant,
    /// The scoped login's expiry, in wall milliseconds.
    expires_ms: i64,
}

impl Due {
    /// The time left until the earliest of `max_duration`, the login's expiry and the recheck.
    fn left(&self, now: Instant, now_ms: i64) -> Duration {
        let lifetime = self
            .max_duration
            .saturating_sub(now.saturating_duration_since(self.opened));
        let login = Duration::from_millis(
            u64::try_from(self.expires_ms.saturating_sub(now_ms)).unwrap_or(0),
        );
        let recheck = self.next_recheck.saturating_duration_since(now);
        lifetime.min(login).min(recheck)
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

/// Opens the tail for an admitted `.../logs` request that asked for `text/event-stream`.
pub async fn tail(
    state: Shared,
    admitted: Admitted,
    headers: &HeaderMap,
    params: &Params,
) -> Result<Response, ApiError> {
    if ["from", "to", "order", "cursor"]
        .iter()
        .any(|name| param(params, name).is_some())
    {
        return Err(ApiError::bad_request(
            "from, to, order and cursor page the logs; the live tail takes limit and the filters",
        ));
    }
    let filters = log_filters(params)?;
    let lines = match param(params, "limit").map(str::trim) {
        None => 0,
        Some(raw) => raw
            .parse::<u32>()
            .ok()
            .filter(|n| *n <= MAX_REPLAY)
            .ok_or_else(|| ApiError::bad_request("limit must be an integer from 0 to 1000"))?,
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
    let Admitted {
        caller,
        target,
        grant,
        key,
        in_flight,
    } = admitted;
    let guard = state.tails.open(
        &caller.address,
        catalyst_shared::eip1654_budget::current_source().as_deref(),
    )?;
    let settings = state.tail;
    let scope = grant.scope(&key);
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
                .rows(&queries::tail_start(scope, settings.commit_lag_ms))
                .await?;
            let start_ms = rows
                .first()
                .map(|r| r.start_ms)
                .ok_or_else(|| ApiError::unavailable("The telemetry store gave no clock", 5))?;
            let replay: Vec<LogRow> = if lines > 0 {
                crate::api::log_page(&state.store, lines, |n| {
                    queries::tail_replay(
                        scope,
                        &filters,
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
    // The stream does not count as a running request once it follows.
    drop(in_flight);

    let (tx, mut rx) = mpsc::channel::<Event>(64);
    tokio::spawn(follow(
        state.clone(),
        Stream {
            caller,
            target,
            grant,
            key,
            filters,
        },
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

/// What a stream follows: who asked, the scene and grant it was opened under, and its filters.
struct Stream {
    caller: Caller,
    target: SceneTarget,
    grant: Grant,
    key: String,
    filters: LogFilters,
}

/// What ends a stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Recheck {
    Continue,
    /// Access is gone: end with this `error`.
    Refused(String),
    /// The scene now resolves to another key, entity or reach: close, the client resumes.
    Moved,
    /// The check could not run.
    Failed,
}

/// A recheck against the grant the stream opened with: another key, entity or reach closes it.
pub fn recheck_outcome(result: &Result<Grant, ApiError>, opened: &Grant) -> Recheck {
    let same = |now: &Grant| {
        now.reach == opened.reach
            && now.scene.key() == opened.scene.key()
            && now.scene.entity_id == opened.scene.entity_id
    };
    match result {
        Ok(now) if same(now) => Recheck::Continue,
        Ok(_) => Recheck::Moved,
        Err(e) if matches!(e.status.as_u16(), 400 | 401 | 403 | 404) => {
            Recheck::Refused(e.message.clone())
        }
        Err(_) => Recheck::Failed,
    }
}

async fn follow(
    state: Shared,
    stream: Stream,
    start: TailPosition,
    replay: Vec<LogRow>,
    tx: mpsc::Sender<Event>,
    _guard: TailGuard,
) {
    let settings = state.tail;
    let mut stopping = state.stopping();
    let scope = stream.grant.scope(&stream.key);
    let send = |event: Event| {
        let tx = tx.clone();
        async move { tx.send(event).await.is_ok() }
    };
    if !send(Event::default().retry(settings.retry)).await {
        return;
    }
    // Consumed, so the replay is not held for the life of the stream.
    for row in replay.into_iter().rev() {
        if !send(log_event(&row, &start)).await {
            return;
        }
    }
    let opened = Instant::now();
    let mut position = start;
    let mut next_recheck = opened + settings.recheck;
    let mut failing_since: Option<Instant> = None;
    let mut polls = Polls::default();
    loop {
        let now = Instant::now();
        if *stopping.borrow()
            || now.duration_since(opened) >= settings.max_duration
            || now_ms() >= stream.caller.expires_ms
        {
            return;
        }
        if now >= next_recheck {
            let result = state
                .access
                .authorize(&stream.target, &stream.caller.address)
                .await;
            match recheck_outcome(&result, &stream.grant) {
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
            scope,
            &stream.filters,
            position,
            retention_s,
            settings.commit_lag_ms,
            settings.batch,
            crate::api::MAX_MESSAGE_CHARS,
        );
        let mut full = false;
        let mut wait = settings.poll;
        match state.store.tail_rows::<LogRow>(&query).await {
            Ok(rows) => {
                polls.answered();
                full = rows.len() >= settings.batch as usize;
                for row in &rows {
                    position = row.tail_position();
                    if !send(log_event(row, &position)).await {
                        return;
                    }
                }
            }
            Err(error) => {
                tracing::debug!(%error, "tail poll failed");
                match polls.failed(&error, settings.poll) {
                    Some(next) if error == StoreError::Busy => wait = jittered(next),
                    Some(next) => wait = next,
                    None => return,
                }
            }
        }
        if !full {
            // a back-off never sleeps past the stream's end or its next recheck
            let due = Due {
                opened,
                max_duration: settings.max_duration,
                next_recheck,
                expires_ms: stream.caller.expires_ms,
            };
            let wait = wait.min(due.left(Instant::now(), now_ms()));
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = tx.closed() => return,
                _ = stopping.changed() => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Reach;
    use crate::scene::{Parcel, Scene};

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
    fn a_busy_store_backs_a_tail_off_and_never_closes_it() {
        let poll = Duration::from_secs(1);
        let mut polls = Polls::default();
        let waits: Vec<u64> = (0..8)
            .map(|_| polls.failed(&StoreError::Busy, poll).unwrap().as_secs())
            .collect();
        assert_eq!(waits, [2, 4, 8, 16, 30, 30, 30, 30]);
        for _ in 0..100 {
            assert_eq!(polls.failed(&StoreError::Busy, poll), Some(MAX_BUSY_WAIT));
        }
        // An answered poll starts the back-off over.
        polls.answered();
        assert_eq!(
            polls.failed(&StoreError::Busy, poll),
            Some(Duration::from_secs(2))
        );
        // A poll interval over the cap is never shortened.
        let slow = Duration::from_secs(45);
        assert_eq!(Polls::default().failed(&StoreError::Busy, slow), Some(slow));
    }

    #[test]
    fn a_wait_ends_at_the_earliest_of_the_lifetime_the_login_and_the_recheck() {
        let opened = Instant::now();
        let now = opened + Duration::from_secs(100);
        let now_ms = 1_000_000;
        let due = Due {
            opened,
            max_duration: Duration::from_secs(1800),
            next_recheck: now + Duration::from_secs(300),
            expires_ms: now_ms + 3_600_000,
        };
        // Nothing is due within the longest back-off: the wait stands.
        assert!(due.left(now, now_ms) >= MAX_BUSY_WAIT);
        assert_eq!(due.left(now, now_ms), Duration::from_secs(300));
        let lifetime = Due {
            max_duration: Duration::from_secs(107),
            ..due
        };
        assert_eq!(lifetime.left(now, now_ms), Duration::from_secs(7));
        let login = Due {
            expires_ms: now_ms + 4_500,
            ..due
        };
        assert_eq!(login.left(now, now_ms), Duration::from_millis(4_500));
        let recheck = Due {
            next_recheck: now + Duration::from_secs(3),
            ..due
        };
        assert_eq!(recheck.left(now, now_ms), Duration::from_secs(3));
        assert_eq!(
            MAX_BUSY_WAIT.min(recheck.left(now, now_ms)),
            Duration::from_secs(3)
        );
        // Anything already due leaves no wait.
        for past in [
            Due {
                max_duration: Duration::from_secs(100),
                ..due
            },
            Due {
                expires_ms: now_ms - 1,
                ..due
            },
            Due {
                next_recheck: opened,
                ..due
            },
        ] {
            assert_eq!(past.left(now, now_ms), Duration::ZERO);
        }
    }

    #[test]
    fn other_poll_failures_close_the_stream_at_the_fifth() {
        let poll = Duration::from_secs(1);
        let mut polls = Polls::default();
        for _ in 1..MAX_POLL_FAILURES {
            assert_eq!(polls.failed(&StoreError::Timeout, poll), Some(poll));
            // Busy polls in between neither count nor reset the count.
            assert!(polls.failed(&StoreError::Busy, poll).is_some());
        }
        assert_eq!(
            polls.failed(&StoreError::Unavailable("down".into()), poll),
            None
        );

        let mut polls = Polls::default();
        for _ in 1..MAX_POLL_FAILURES {
            assert!(polls.failed(&StoreError::Timeout, poll).is_some());
        }
        polls.answered();
        assert_eq!(polls.failed(&StoreError::Timeout, poll), Some(poll));
    }

    #[test]
    fn the_jitter_keeps_a_wait_between_half_and_all_of_it() {
        let wait = Duration::from_secs(8);
        for _ in 0..200 {
            let cut = jittered(wait);
            assert!(cut >= wait / 2 && cut <= wait, "{cut:?}");
        }
    }

    #[test]
    fn open_tails_are_held_to_what_the_tail_slots_carry() {
        assert_eq!(capacity(200, 1), TAILS_PER_TAIL_QUERY);
        assert_eq!(capacity(200, 8), 200);
        assert_eq!(capacity(10, 1), 10);
        assert_eq!(capacity(0, 1), 1);
        assert_eq!(capacity(usize::MAX, usize::MAX), usize::MAX);
    }

    fn grant(base: i64, entity: &str, reach: Reach) -> Grant {
        Grant {
            scene: Arc::new(Scene {
                world: None,
                entity_id: entity.into(),
                base: Parcel { x: base, y: base },
                parcels: vec![Parcel { x: base, y: base }],
                logs_permissions: vec![],
            }),
            reach,
        }
    }

    #[test]
    fn rechecks_end_on_refusal_and_close_on_a_moved_scene_or_grant() {
        let opened = grant(1, "e", Reach::Deployment);
        assert_eq!(
            recheck_outcome(&Ok(opened.clone()), &opened),
            Recheck::Continue
        );
        for moved in [
            grant(0, "e", Reach::Deployment),
            grant(1, "redeployed", Reach::Deployment),
            grant(1, "e", Reach::Retention),
        ] {
            assert_eq!(recheck_outcome(&Ok(moved), &opened), Recheck::Moved);
        }
        assert_eq!(
            recheck_outcome(&Err(ApiError::forbidden("gone")), &opened),
            Recheck::Refused("gone".into())
        );
        assert_eq!(
            recheck_outcome(&Err(ApiError::unavailable("later", 5)), &opened),
            Recheck::Failed
        );
    }
}
