//! Blob pins: a blob a request serves stays on disk for the whole transfer, whichever process
//! unlinks.
//!
//! On a tree shared over NFS an unlink by another host fails the next read of a descriptor
//! already open (`ESTALE`), so a reader needs the file kept until its last byte, not only until
//! it opens it. A row of `ops.blob_handoff_pins` does that: every unlink check under the
//! exclusive store lock ([`STORE_LOCK_KEY`]: the collector, a writer's reclaim of the blobs it
//! staged, the history prune, the eviction of a refused read-through copy, the replacement of a
//! community's federated content and the expiry of a partial upload) reads the live pins of its
//! keys ([`pinned_among`]) and keeps them. A pinned file an unlink skipped is left to the
//! collector, which takes it once the pin has expired and no row names it.
//!
//! A pin is taken ([`take`]) under the shared store lock, with a re-check that the file is
//! stored, and expires by the database clock, so either the re-check finds the file gone or the
//! unlink sees the pin. Three readers use it:
//!
//! - **A body of at most [`INLINE_LIMIT`]** is read whole before the response starts
//!   ([`HandoffPins::body`]) and takes no pin: no descriptor outlives the read, and a read an
//!   unlink cut answers a miss, never a cut transfer.
//! - **A larger body the application streams** holds a stream pin for as long as its body lives
//!   ([`HandoffPins::body`]): the pin is taken before the first byte, the file is opened again
//!   under it, and one task per process renews the rows of the bodies still alive every
//!   [`STREAM_RENEW_INTERVAL`] ([`renew`]). A body that ends or is dropped stops being renewed,
//!   and its row, like a dead process's, expires within [`STREAM_LIFETIME`].
//! - **A path handed to the gateway** (`X-Accel-Redirect`) is pinned for [`handoff_window`]: the
//!   time nginx takes to open it plus the transfer at [`HANDOFF_MIN_RATE`]. The application
//!   cannot see the gateway finish, so a file whose window would pass [`HANDOFF_MAX_WINDOW`] is
//!   not handed over; the application streams it under a stream pin.
//!
//! A renewal only extends a row with [`STREAM_RENEW_MARGIN`] of life left and is cut after a
//! third of that margin: an unlink check then reads either the renewed row or the old one, still
//! live at its `now()`. A renewal that failed is tried again every quarter interval. A key whose
//! row a renewal found short of the margin, or whose row expired with no renewal, has lapsed:
//! the lapse is logged and counted once ([`STREAM_PIN_LAPSES`]), its row is written again by
//! every pass that reaches the database until a write succeeds, and an unlink meanwhile may have
//! taken the file. A process that cannot renew for 105 s or less lapses no pin.
//!
//! No pin, no stream: a pin not taken within its budget (no connection, an unlink batch holding
//! the lock, a database fault, a schema without the table) is an error and the route answers 503
//! for a body over [`INLINE_LIMIT`]. A database this process cannot reach says nothing about the
//! one the collector reaches, and a collector past its reference read unlinks without it. A
//! missing pin table makes every unlink check fail, so nothing is unlinked without the pins
//! being read.
//!
//! A streamed body whose read fails or whose file ends before its last byte is a cut body: it is
//! logged and counted once ([`BODY_CUTS`]). A body the client drops is not. A path handed to the
//! gateway is read by nginx and none of its cuts are seen here.
//!
//! Each process remembers the pins it took, so a blob served often is pinned once per window,
//! not once per request. The leased [`SWEEP_JOB`] deletes expired rows ([`sweep`]).

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use parking_lot::Mutex;
use sqlx::PgPool;

use super::{GcError, STORE_LOCK_KEY, lock_store_shared_within};
use crate::{Namespace, OpenedContent, Storage, StorageError};

/// The time the gateway has to open a path after the response that names it, before the
/// transfer: the fixed part of [`handoff_window`].
pub const HANDOFF_WINDOW: Duration = Duration::from_secs(60);

/// The slowest transfer a handoff pin is sized for, in bytes a second (512 kbit/s).
pub const HANDOFF_MIN_RATE: u64 = 64 * 1024;

/// The longest [`handoff_window`]; a larger file (about 221 MiB) is streamed by the application
/// under a stream pin instead.
pub const HANDOFF_MAX_WINDOW: Duration = Duration::from_secs(3600);

/// The largest body [`HandoffPins::body`] reads whole instead of pinning.
pub const INLINE_LIMIT: u64 = 256 * 1024;

/// How long a stream pin's row lives past its last renewal: what a dead process's pin still
/// holds.
pub const STREAM_LIFETIME: Duration = Duration::from_secs(300);

/// How often a process renews the rows of the bodies it is streaming.
pub const STREAM_RENEW_INTERVAL: Duration = Duration::from_secs(60);

/// The life a row must have left for a renewal to extend it; a renewal statement is cut after a
/// third of it.
pub const STREAM_RENEW_MARGIN: Duration = Duration::from_secs(30);

/// The whole budget of a pin whose caller has another answer (a body within [`INLINE_LIMIT`]): a
/// pool connection, the shared store lock (tried once), the existence re-check and the commit.
pub const PIN_WAIT: Duration = Duration::from_secs(1);

/// The whole budget of a pin whose failure is a 503: it waits this long for a slot, a connection
/// and the shared lock behind an unlink hold (about [`super::UNLINK_HOLD`]).
pub const BODY_PIN_WAIT: Duration = Duration::from_secs(5);

/// Pins one process takes at once, each holding a pool connection.
pub const PIN_CONCURRENCY: u32 = 8;

/// The leased job that runs [`sweep`]: one process per lease namespace.
pub const SWEEP_JOB: &str = "storage-handoff-pin-sweep";

/// How often [`SWEEP_JOB`] runs.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(600);

/// Rows one [`sweep`] statement deletes at most.
pub const SWEEP_BATCH: i64 = 5_000;

/// Stream pins whose row expired, or may have, before a renewal reached it.
pub const STREAM_PIN_LAPSES: dcl_metrics::CounterFamily<0> = dcl_metrics::CounterFamily::new(
    "storage_stream_pin_lapses_total",
    "Blob bodies being streamed whose pin was not renewed in time, so an unlink may have cut them",
    None,
    &[],
);

/// Streamed bodies that ended before their last byte, by the read error: `estale` (the file was
/// unlinked or replaced by another host), `not_found` or `other` (another error, or the file
/// ending early).
pub const BODY_CUTS: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "storage_body_cuts_total",
    "Blob bodies streamed by the application that ended before their last byte",
    None,
    &["reason"],
);

/// The pins a process remembers at most; past it, the ones that no longer cover a window are
/// forgotten, and if all still do, all of them.
const HELD_ENTRIES: usize = 65_536;

/// How long the file of `size` bytes stays pinned when its path is handed to the gateway:
/// [`HANDOFF_WINDOW`] plus the transfer at [`HANDOFF_MIN_RATE`]. `None` past
/// [`HANDOFF_MAX_WINDOW`]: such a file is not handed over.
pub fn handoff_window(size: u64) -> Option<Duration> {
    let window = HANDOFF_WINDOW + Duration::from_secs(size.div_ceil(HANDOFF_MIN_RATE));
    (window <= HANDOFF_MAX_WINDOW).then_some(window)
}

/// The timing of stream pins ([`STREAM_LIFETIME`], [`STREAM_RENEW_INTERVAL`],
/// [`STREAM_RENEW_MARGIN`]).
#[derive(Debug, Clone, Copy)]
pub struct StreamTiming {
    pub lifetime: Duration,
    pub interval: Duration,
    pub margin: Duration,
}

impl Default for StreamTiming {
    fn default() -> Self {
        Self {
            lifetime: STREAM_LIFETIME,
            interval: STREAM_RENEW_INTERVAL,
            margin: STREAM_RENEW_MARGIN,
        }
    }
}

impl StreamTiming {
    /// The life a row must have left for a body to start under it: all but one interval, so a
    /// key being streamed, renewed every interval, is not written again for each new body.
    fn needed(self) -> Duration {
        self.lifetime - self.interval
    }

    /// The longest one renewal statement may take: a pass is at most two of them.
    fn statement(self) -> Duration {
        self.margin / 3
    }

    /// The pause after a pass that failed.
    fn retry(self) -> Duration {
        self.interval / 4
    }
}

type Entry = (Namespace, String);

/// The bodies this process is streaming, by key, and whether their renewal task runs.
#[derive(Default)]
struct Streams {
    active: HashMap<Entry, Active>,
    renewing: bool,
}

/// One key being streamed.
struct Active {
    bodies: usize,
    /// Until when its row lives at least, by the last renewal that counted.
    covered: Instant,
    /// Its row expired, or may have, and no renewal has counted since.
    lapsed: bool,
}

struct Inner {
    stream: StreamTiming,
    /// The pins this process took, with the instant until which each row lives at least.
    held: Mutex<HashMap<Entry, Instant>>,
    slots: tokio::sync::Semaphore,
    streams: Mutex<Streams>,
}

/// The pins of one process: the ones it took and the bodies it is streaming under them.
#[derive(Clone)]
pub struct HandoffPins {
    inner: Arc<Inner>,
}

impl Default for HandoffPins {
    fn default() -> Self {
        Self::with_stream_timing(StreamTiming::default())
    }
}

/// [`HandoffPins::body`]'s answer.
pub enum Served {
    Body(axum::body::Body),
    /// The file was unlinked before a pin held it: a miss.
    Gone,
}

/// How a pin waits for a slot and the shared lock.
#[derive(Clone, Copy)]
enum Wait {
    /// Fails at once behind an unlink batch or [`PIN_CONCURRENCY`] pins, within [`PIN_WAIT`].
    Try,
    /// Waits up to [`BODY_PIN_WAIT`] in all.
    Queue,
}

impl HandoffPins {
    pub fn with_stream_timing(stream: StreamTiming) -> Self {
        assert!(
            stream.lifetime >= stream.interval * 2 + stream.margin * 3,
            "a stream pin must outlive two renewals and their margin"
        );
        Self {
            inner: Arc::new(Inner {
                stream,
                held: Mutex::new(HashMap::new()),
                slots: tokio::sync::Semaphore::new(PIN_CONCURRENCY as usize),
                streams: Mutex::new(Streams::default()),
            }),
        }
    }

    /// The bodies this process is streaming under a pin.
    pub fn streaming(&self) -> usize {
        self.inner
            .streams
            .lock()
            .active
            .values()
            .map(|key| key.bodies)
            .sum()
    }

    /// Keeps `key` in `storage`'s tree for at least `window` from now, for a path handed to the
    /// gateway ([`handoff_window`]). `Ok(true)` when the file is stored and pinned (a pin this
    /// process holds that still covers the window answers without the database); `Ok(false)`
    /// when the re-check under the shared lock finds the file gone. An error takes no pin. A
    /// file within [`INLINE_LIMIT`] (`inline`), which the caller can serve without a pin, does
    /// not wait behind an unlink batch or [`PIN_CONCURRENCY`] pins ([`GcError::LockTimeout`]).
    pub async fn pin(
        &self,
        pool: &PgPool,
        storage: &Storage,
        key: &str,
        window: Duration,
        inline: bool,
    ) -> Result<bool, GcError> {
        let wait = if inline { Wait::Try } else { Wait::Queue };
        // A row lives twice its window, so a blob served often is written once per window.
        self.pin_for(pool, storage, key, window, window * 2, wait)
            .await
    }

    /// A pin with at least `needed` of life left: the one this process remembers, or a new row
    /// that lives `lifetime`.
    async fn pin_for(
        &self,
        pool: &PgPool,
        storage: &Storage,
        key: &str,
        needed: Duration,
        lifetime: Duration,
        wait: Wait,
    ) -> Result<bool, GcError> {
        let started = Instant::now();
        let entry = (storage.namespace(), key.to_string());
        if self
            .inner
            .held
            .lock()
            .get(&entry)
            .is_some_and(|until| *until >= started + needed)
        {
            return Ok(true);
        }
        let taken = match wait {
            Wait::Try => {
                let Ok(_slot) = self.inner.slots.try_acquire() else {
                    return Err(GcError::LockTimeout);
                };
                tokio::time::timeout(PIN_WAIT, take(pool, storage, key, lifetime, None)).await
            }
            Wait::Queue => {
                tokio::time::timeout(BODY_PIN_WAIT, async {
                    let _slot = self.inner.slots.acquire().await;
                    let left = BODY_PIN_WAIT.saturating_sub(started.elapsed());
                    take(pool, storage, key, lifetime, Some(left)).await
                })
                .await
            }
        }
        .map_err(|_| GcError::LockTimeout)??;
        if taken {
            // Counted from before the row's clock read, so it ends no later than the row.
            self.inner.remember(entry, started + lifetime);
        }
        Ok(taken)
    }

    /// The body of `key`, already opened as `opened`: the whole file after `consumed` (what a
    /// preceding `read_range(0, ..)` took off its front), or `range` (`start..=end`, within the
    /// file). A body within [`INLINE_LIMIT`] is read whole here and needs no pin. A larger one
    /// is streamed from a descriptor opened under a stream pin, which lives until the body ends
    /// or is dropped. [`Served::Gone`] when the file was unlinked first. An error when no pin
    /// could be taken: nothing is streamed without one.
    pub async fn body(
        &self,
        pool: &PgPool,
        storage: &Storage,
        key: &str,
        mut opened: OpenedContent,
        consumed: Bytes,
        range: Option<(u64, u64)>,
    ) -> Result<Served, GcError> {
        let size = opened.size;
        let (start, end) = range.unwrap_or((
            u64::try_from(consumed.len()).unwrap_or(u64::MAX),
            size.saturating_sub(1),
        ));
        let prefix = if range.is_some() {
            Bytes::new()
        } else {
            consumed
        };
        if start >= size || end < start {
            return Ok(Served::Body(prefix.into()));
        }
        let end = end.min(size - 1);
        if end - start < INLINE_LIMIT {
            return match opened.read_range(start, end).await {
                Ok(rest) if prefix.is_empty() => Ok(Served::Body(rest.into())),
                Ok(rest) => Ok(Served::Body([prefix, rest].concat().into())),
                // Cut by an unlink: the store no longer holds it.
                Err(_) if matches!(storage.exist(key).await, Ok(false)) => Ok(Served::Gone),
                Err(error) => Err(error.into()),
            };
        }
        drop(opened);
        let timing = self.inner.stream;
        let pinned = self
            .pin_for(
                pool,
                storage,
                key,
                timing.needed(),
                timing.lifetime,
                Wait::Queue,
            )
            .await?;
        if !pinned {
            return Ok(Served::Gone);
        }
        let pin = self.streaming_pin(pool, (storage.namespace(), key.to_string()));
        // Opened under the pin: the descriptor the caller held may be of a file unlinked and
        // stored again before it.
        let Some(reopened) = storage.open_checked(key).await? else {
            return Ok(Served::Gone);
        };
        if reopened.size != size {
            return Err(StorageError::Io(std::io::Error::other(
                "a stored file changed size between two opens",
            ))
            .into());
        }
        let expected = prefix.len() as u64 + (end - start + 1);
        let rest = reopened.into_range_stream(start, end).await?;
        let stream =
            futures::stream::iter((!prefix.is_empty()).then_some(Ok::<_, std::io::Error>(prefix)))
                .chain(rest);
        Ok(Served::Body(axum::body::Body::from_stream(Pinned::new(
            stream,
            Some(pin),
            (storage.namespace(), key.to_string()),
            expected,
        ))))
    }

    /// Counts one more body on `entry` and starts the renewal task when none runs.
    fn streaming_pin(&self, pool: &PgPool, entry: Entry) -> StreamPin {
        // What `pin_for` just found or wrote.
        let covered = self.inner.held.lock().get(&entry).copied();
        let mut streams = self.inner.streams.lock();
        streams
            .active
            .entry(entry.clone())
            .or_insert(Active {
                bodies: 0,
                covered: covered.unwrap_or_else(Instant::now),
                lapsed: false,
            })
            .bodies += 1;
        if !streams.renewing {
            streams.renewing = true;
            tokio::spawn(renew_while_streaming(self.inner.clone(), pool.clone()));
        }
        StreamPin {
            inner: self.inner.clone(),
            entry,
        }
    }
}

impl Inner {
    fn remember(&self, entry: Entry, until: Instant) {
        let mut held = self.held.lock();
        if held.len() >= HELD_ENTRIES && !held.contains_key(&entry) {
            let useful = Instant::now() + HANDOFF_WINDOW;
            held.retain(|_, until| *until >= useful);
            if held.len() >= HELD_ENTRIES {
                held.clear();
            }
        }
        let kept = held.entry(entry).or_insert(until);
        *kept = (*kept).max(until);
    }
}

/// One body's share of a stream pin: dropping it stops the renewal of a key no body reads.
struct StreamPin {
    inner: Arc<Inner>,
    entry: Entry,
}

impl Drop for StreamPin {
    fn drop(&mut self) {
        let mut streams = self.inner.streams.lock();
        if let Some(key) = streams.active.get_mut(&self.entry) {
            key.bodies -= 1;
            if key.bodies == 0 {
                streams.active.remove(&self.entry);
            }
        }
    }
}

/// A body's stream and its pin, let go when the stream ends, fails or is dropped. A body that
/// fails or ends short is logged and counted once.
struct Pinned<S> {
    stream: S,
    pin: Option<StreamPin>,
    entry: Entry,
    sent: u64,
    expected: u64,
    done: bool,
}

impl<S> Pinned<S> {
    fn new(stream: S, pin: Option<StreamPin>, entry: Entry, expected: u64) -> Self {
        Self {
            stream,
            pin,
            entry,
            sent: 0,
            expected,
            done: false,
        }
    }

    fn cut(&self, error: &std::io::Error) {
        let reason = cut_reason(error);
        BODY_CUTS.handle([reason]).increment(1);
        tracing::warn!(
            namespace = self.entry.0.name(),
            cid = %self.entry.1,
            sent = self.sent,
            expected = self.expected,
            reason,
            kind = %error.kind(),
            os_error = error.raw_os_error(),
            %error,
            "a blob body was cut before its last byte"
        );
    }
}

/// The `reason` label of a read error that cut a body.
fn cut_reason(error: &std::io::Error) -> &'static str {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ESTALE) {
        return "estale";
    }
    if error.kind() == std::io::ErrorKind::NotFound {
        "not_found"
    } else {
        "other"
    }
}

impl<S: Stream<Item = std::io::Result<Bytes>> + Unpin> Stream for Pinned<S> {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let next = self.stream.poll_next_unpin(cx);
        match &next {
            Poll::Ready(Some(Ok(chunk))) => self.sent += chunk.len() as u64,
            Poll::Ready(Some(Err(error))) if !self.done => {
                self.done = true;
                self.cut(error);
            }
            Poll::Ready(None) if !self.done => {
                self.done = true;
                if self.sent < self.expected {
                    self.cut(&std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "stored file ended before its size",
                    ));
                }
            }
            _ => {}
        }
        if matches!(next, Poll::Ready(None | Some(Err(_)))) {
            self.pin = None;
        }
        next
    }
}

/// Renews the rows of the bodies `pins` is streaming, every interval, until none is left. A
/// pass that failed is tried again sooner. A key lapses when a renewal that ran in time did not
/// extend its row, or when no renewal has counted by the time its row expires; a lapsed key's
/// row is written again after every renewal that succeeds, until that write succeeds.
async fn renew_while_streaming(pins: Arc<Inner>, pool: PgPool) {
    let timing = pins.stream;
    let mut pause = timing.interval;
    loop {
        tokio::time::sleep(pause).await;
        // Sorted, so two processes renewing the same keys lock their rows in one order.
        let mut keys: Vec<Entry> = {
            let mut streams = pins.streams.lock();
            if streams.active.is_empty() {
                streams.renewing = false;
                return;
            }
            streams.active.keys().cloned().collect()
        };
        keys.sort_by(|a, b| (a.0.name(), &a.1).cmp(&(b.0.name(), &b.1)));
        let started = Instant::now();
        let renewed = tokio::time::timeout(timing.statement(), renew(&pool, &keys, timing)).await;
        let renewed = match renewed {
            Ok(Ok(renewed)) => Some(renewed),
            Ok(Err(error)) => {
                tracing::warn!(%error, "stream pins were not renewed; trying again");
                None
            }
            Err(_) => {
                tracing::warn!("renewing stream pins timed out; trying again");
                None
            }
        };
        pause = if renewed.is_some() {
            timing.interval
        } else {
            timing.retry()
        };
        let lapse = pins.settle(&keys, renewed.as_ref(), started);
        if lapse.new > 0 {
            STREAM_PIN_LAPSES
                .handle([])
                .increment(u64::try_from(lapse.new).unwrap_or(u64::MAX));
            tracing::warn!(
                keys = lapse.new,
                "stream pins lapsed before their renewal; an unlink may have cut their bodies"
            );
        }
        // Written on every pass that reached the database until a write counts.
        if renewed.is_none() || lapse.keys.is_empty() {
            continue;
        }
        let started = Instant::now();
        let written = tokio::time::timeout(
            timing.statement(),
            write(&pool, &lapse.keys, timing.lifetime, timing.statement()),
        )
        .await;
        match written {
            Ok(Ok(())) => pins.cover(&lapse.keys, started),
            Ok(Err(error)) => {
                tracing::warn!(%error, "lapsed stream pins were not written again; trying again");
                pause = timing.retry();
            }
            Err(_) => {
                tracing::warn!("writing lapsed stream pins again timed out; trying again");
                pause = timing.retry();
            }
        }
    }
}

/// [`Inner::settle`]'s answer.
#[derive(Debug, PartialEq, Eq)]
struct Lapse {
    /// Every key lapsed and not written again since.
    keys: Vec<Entry>,
    /// How many of them lapsed in this pass.
    new: usize,
}

impl Inner {
    /// Records a pass over `keys` begun at `started` (`renewed`: the rows it extended, `None`
    /// when it failed) and answers the keys lapsed so far, counting those that lapsed in it.
    fn settle(&self, keys: &[Entry], renewed: Option<&HashSet<Entry>>, started: Instant) -> Lapse {
        let mut extended = Vec::new();
        let mut lapsed = Vec::new();
        let mut new = 0;
        {
            let mut streams = self.streams.lock();
            for entry in keys {
                let Some(key) = streams.active.get_mut(entry) else {
                    continue;
                };
                let now_lapsed = match renewed {
                    Some(renewed) if renewed.contains(entry) => {
                        key.covered = started + self.stream.lifetime;
                        key.lapsed = false;
                        extended.push(entry.clone());
                        continue;
                    }
                    // The row had less than the margin left, or was gone.
                    Some(_) => true,
                    None => Instant::now() >= key.covered,
                };
                if now_lapsed && !key.lapsed {
                    key.lapsed = true;
                    new += 1;
                }
                if key.lapsed {
                    lapsed.push(entry.clone());
                }
            }
        }
        for entry in extended {
            self.remember(entry, started + self.stream.lifetime);
        }
        Lapse { keys: lapsed, new }
    }

    /// `keys` were written again by a statement begun at `started`.
    fn cover(&self, keys: &[Entry], started: Instant) {
        let mut streams = self.streams.lock();
        for entry in keys {
            if let Some(key) = streams.active.get_mut(entry) {
                key.covered = started + self.stream.lifetime;
                key.lapsed = false;
            }
        }
    }
}

fn columns(keys: &[Entry]) -> (Vec<&str>, Vec<&str>) {
    keys.iter().map(|(n, key)| (n.name(), key.as_str())).unzip()
}

/// Extends to a lifetime from now the rows of `keys` that have a margin of life left, and
/// answers those. An unlink check that misses the extension reads the old row, which outlives
/// the statement: the server ends it, and a commit not sent after it, within less than the margin.
async fn renew(
    pool: &PgPool,
    keys: &[Entry],
    timing: StreamTiming,
) -> Result<HashSet<Entry>, sqlx::Error> {
    let (namespaces, cids) = columns(keys);
    let mut tx = cut_after(pool, timing.statement()).await?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "UPDATE ops.blob_handoff_pins p \
         SET expires_at = GREATEST(p.expires_at, \
             timezone('UTC', clock_timestamp()) + make_interval(secs => $3)) \
         FROM unnest($1::text[], $2::text[]) AS k (namespace, cid) \
         WHERE p.namespace = k.namespace AND p.cid = k.cid \
           AND p.expires_at > timezone('UTC', clock_timestamp()) + make_interval(secs => $4) \
         RETURNING p.namespace, p.cid",
    )
    .bind(&namespaces)
    .bind(&cids)
    .bind(timing.lifetime.as_secs_f64())
    .bind(timing.margin.as_secs_f64())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let renewed: HashSet<(String, String)> = rows.into_iter().collect();
    Ok(keys
        .iter()
        .filter(|(n, key)| renewed.contains(&(n.name().to_string(), key.clone())))
        .cloned()
        .collect())
}

/// Writes the rows of lapsed `keys` again. Not ordered with an unlink: whether the file is still
/// there is the reader's to find.
async fn write(
    pool: &PgPool,
    keys: &[Entry],
    lifetime: Duration,
    limit: Duration,
) -> Result<(), sqlx::Error> {
    let (namespaces, cids) = columns(keys);
    let mut tx = cut_after(pool, limit).await?;
    sqlx::query(
        "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
         SELECT k.namespace, k.cid, \
                timezone('UTC', clock_timestamp()) + make_interval(secs => $3) \
         FROM unnest($1::text[], $2::text[]) AS k (namespace, cid) \
         ON CONFLICT (namespace, cid) DO UPDATE \
         SET expires_at = GREATEST(ops.blob_handoff_pins.expires_at, EXCLUDED.expires_at)",
    )
    .bind(&namespaces)
    .bind(&cids)
    .bind(lifetime.as_secs_f64())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// A transaction the server ends when a statement, or the wait for the next one, passes
/// `limit`: work its caller stopped waiting for must not go on holding rows or the store lock,
/// nor commit later.
async fn cut_after(
    pool: &PgPool,
    limit: Duration,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('statement_timeout', $1, true), \
         set_config('idle_in_transaction_session_timeout', $1, true)",
    )
    .bind(format!("{}ms", limit.as_millis().max(1)))
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}

/// One pin: the shared lock, the re-check and the row, in one transaction. A file found gone
/// rolls it back. With no `lock_wait` a lock an unlink batch holds is not waited for.
async fn take(
    pool: &PgPool,
    storage: &Storage,
    key: &str,
    lifetime: Duration,
    lock_wait: Option<Duration>,
) -> Result<bool, GcError> {
    // Past the lock wait, so a lock not granted answers `LockTimeout`, not a cancelled statement.
    let mut tx = cut_after(pool, lock_wait.unwrap_or(PIN_WAIT) + PIN_WAIT).await?;
    match lock_wait {
        Some(wait) => lock_store_shared_within(&mut tx, wait).await?,
        None => {
            let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock_shared($1)")
                .bind(STORE_LOCK_KEY)
                .fetch_one(&mut *tx)
                .await?;
            if !locked {
                return Err(GcError::LockTimeout);
            }
        }
    }
    if !storage.exist(key).await? {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
         VALUES ($1, $2, timezone('UTC', clock_timestamp()) + make_interval(secs => $3)) \
         ON CONFLICT (namespace, cid) DO UPDATE \
         SET expires_at = GREATEST(ops.blob_handoff_pins.expires_at, EXCLUDED.expires_at)",
    )
    .bind(storage.namespace().name())
    .bind(key)
    .bind(lifetime.as_secs_f64())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// The keys among `keys` a live pin holds in one of `namespaces`. Read under the exclusive store
/// lock, it sees every pin committed before the lock was granted. `now()` is the transaction's
/// start, never later than the unlink, so a pin counts as live at least until it expires.
pub async fn pinned_among(
    conn: &mut sqlx::PgConnection,
    namespaces: &[Namespace],
    keys: &[String],
) -> Result<HashSet<String>, GcError> {
    if keys.is_empty() {
        return Ok(HashSet::new());
    }
    let names: Vec<&str> = namespaces.iter().map(|n| n.name()).collect();
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT cid FROM ops.blob_handoff_pins \
         WHERE namespace = ANY($1) AND cid = ANY($2) AND expires_at > timezone('UTC', now())",
    )
    .bind(&names)
    .bind(keys)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Expired rows in no order: no index holds `expires_at`, so a batch is one scan without a sort.
const SWEEP_SQL: &str = "DELETE FROM ops.blob_handoff_pins \
     WHERE (namespace, cid) IN ( \
         SELECT namespace, cid FROM ops.blob_handoff_pins \
         WHERE expires_at <= timezone('UTC', clock_timestamp()) \
         LIMIT $1 FOR UPDATE SKIP LOCKED) \
       AND expires_at <= timezone('UTC', clock_timestamp())";

/// Deletes up to [`SWEEP_BATCH`] expired pins and answers how many. A pin pushed later
/// meanwhile is kept: the outer predicate is re-read on the locked row.
pub async fn sweep(pool: &PgPool) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(SWEEP_SQL)
        .bind(SWEEP_BATCH)
        .execute(pool)
        .await?
        .rows_affected())
}

#[cfg(test)]
mod bench;

#[cfg(test)]
mod tests {
    use super::super::{
        GcOptions, Pins, collect, lock_store_exclusive, lock_store_exclusive_within,
        published_among, referenced_among, referenced_rows_among_in, referenced_rows_among_on,
        scan_scenes, unlink_orphans_on,
    };
    use super::*;
    use bytes::Bytes;

    const WINDOW: Duration = HANDOFF_WINDOW;

    const COLLECT_NOW: GcOptions = GcOptions {
        dry_run: false,
        min_age: Duration::ZERO,
        allow_empty_reference_set: true,
    };

    /// A database that holds the pins' expiry index loses it to its step, and the object pass
    /// makes no index on `expires_at`; the rows stay and the sweep still takes the expired one.
    #[tokio::test]
    async fn the_expiry_index_step_drops_the_index_and_keeps_the_rows() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::raw_sql(
            "CREATE INDEX blob_handoff_pins_expires_at_idx ON ops.blob_handoff_pins (expires_at); \
             INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) VALUES \
                 ('content', 'bafkreiexpired', timezone('UTC', now()) - interval '1 minute'), \
                 ('content', 'bafkreilive', timezone('UTC', now()) + interval '5 minutes'); \
             DELETE FROM meta.schema_steps WHERE step = '0133_blob_handoff_pins_expiry_index';",
        )
        .execute(&pool)
        .await
        .unwrap();
        let done = crate::db::schema_migrate::migrate(
            &pool,
            crate::db::SCHEMA_SQL,
            crate::db::MIGRATIONS_SQL,
        )
        .await
        .unwrap();
        assert_eq!(done.steps, ["0133_blob_handoff_pins_expiry_index"]);
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT indexname::text FROM pg_indexes \
             WHERE schemaname = 'ops' AND tablename = 'blob_handoff_pins'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(indexes, ["blob_handoff_pins_pkey"]);
        assert_eq!(sweep(&pool).await.unwrap(), 1);
        let left: Vec<String> = sqlx::query_scalar("SELECT cid FROM ops.blob_handoff_pins")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(left, ["bafkreilive"]);
    }

    /// A store over a database of its own holding one unreferenced blob.
    async fn rig() -> Option<(PgPool, Storage, String, std::path::PathBuf)> {
        let pool = crate::db::scratch::isolated_pool(4).await?;
        let dir = std::env::temp_dir().join(format!("handoff-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let body = Bytes::from(format!("handoff {}", uuid::Uuid::new_v4()));
        let key = dcl_auth::hash_bytes_v1(&body);
        storage.store(&key, body).await.unwrap();
        Some((pool, storage, key, dir))
    }

    async fn rows(pool: &PgPool, key: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM ops.blob_handoff_pins WHERE cid = $1")
            .bind(key)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn expire(pool: &PgPool, key: &str) {
        sqlx::query(
            "UPDATE ops.blob_handoff_pins \
             SET expires_at = timezone('UTC', now()) - interval '1 second' WHERE cid = $1",
        )
        .bind(key)
        .execute(pool)
        .await
        .unwrap();
    }

    /// Every unlink check keeps a pinned key; the charge for published content does not count
    /// it; once the pin expires the collector takes the file and the sweep the row.
    #[tokio::test]
    async fn a_live_pin_keeps_a_blob_from_every_unlink_check() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        let pins = HandoffPins::default();
        assert!(pins.pin(&pool, &storage, &key, WINDOW, true).await.unwrap());
        let keys = vec![key.clone()];
        let tree = Pins::new(&storage, &[]);
        assert!(
            referenced_among(&pool, tree, &keys)
                .await
                .unwrap()
                .contains(&key)
        );
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            referenced_rows_among_on(&mut conn, &keys)
                .await
                .unwrap()
                .contains(&key)
        );
        let content = referenced_rows_among_in(&mut conn, Namespace::Content, &keys).await;
        assert!(content.unwrap().contains(&key));
        let private = referenced_rows_among_in(&mut conn, Namespace::ItemFiles, &keys).await;
        assert!(private.unwrap().is_empty(), "a pin holds its own tree only");
        drop(conn);
        assert!(
            published_among(&pool, tree, &keys)
                .await
                .unwrap()
                .is_empty()
        );

        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!((report.candidates, report.removed), (1, 0), "{report:?}");
        let scan = scan_scenes(&pool, &keys).await.unwrap();
        let mut lock = lock_store_exclusive(&pool).await.unwrap();
        let failed = unlink_orphans_on(&mut lock, tree, &keys, &scan)
            .await
            .unwrap();
        lock.commit().await.unwrap();
        assert!(failed.failed.is_empty() && failed.unsettled.is_empty());
        assert!(
            storage.exist(&key).await.unwrap(),
            "a staged-blob reclaim keeps it"
        );

        expire(&pool, &key).await;
        assert_eq!(sweep(&pool).await.unwrap(), 1);
        assert_eq!(rows(&pool, &key).await, 0);
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 1, "{report:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Moves `key`'s pin `seconds` closer to its expiry, as if that time had passed.
    async fn elapse(pool: &PgPool, key: &str, seconds: f64) {
        sqlx::query(
            "UPDATE ops.blob_handoff_pins \
             SET expires_at = expires_at - make_interval(secs => $2) WHERE cid = $1",
        )
        .bind(key)
        .bind(seconds)
        .execute(pool)
        .await
        .unwrap();
    }

    /// The paused handoff: the gateway opens the file a while after the response, while the
    /// collector runs; within the window it finds the file, past it the promise ends. Time
    /// passes on the database clock the pin expires by.
    #[tokio::test]
    async fn a_delayed_reader_finds_the_file_within_the_window_only() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        let pins = HandoffPins::default();
        assert!(pins.pin(&pool, &storage, &key, WINDOW, true).await.unwrap());
        elapse(&pool, &key, WINDOW.as_secs_f64() / 2.0).await;
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 0, "{report:?}");
        assert!(
            storage.open(&key).await.unwrap().is_some(),
            "the gateway opens it"
        );

        // The row lives twice the window.
        elapse(&pool, &key, WINDOW.as_secs_f64() * 1.5).await;
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 1, "{report:?}");
        assert!(storage.open(&key).await.unwrap().is_none());
        // A process that holds no pin of its own goes to the database.
        assert!(
            !HandoffPins::default()
                .pin(&pool, &storage, &key, WINDOW, true)
                .await
                .unwrap(),
            "nothing to pin"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A pin refused while an unlink batch holds the exclusive lock takes no pin, and one taken
    /// after the batch finds the file gone; a pin committed first is seen by the batch that
    /// follows.
    #[tokio::test]
    async fn a_pin_and_an_unlink_batch_are_ordered_by_the_store_lock() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        let storage = std::sync::Arc::new(storage);
        let mut batch = lock_store_exclusive(&pool).await.unwrap();
        let refused = HandoffPins::default()
            .pin(&pool, &storage, &key, WINDOW, true)
            .await;
        assert!(matches!(refused, Err(GcError::LockTimeout)), "{refused:?}");
        let keys = vec![key.clone()];
        let referenced = referenced_rows_among_in(&mut batch, Namespace::Content, &keys).await;
        assert!(referenced.unwrap().is_empty());
        storage.delete_strict(&key).await.unwrap();
        batch.commit().await.unwrap();
        assert!(
            !HandoffPins::default()
                .pin(&pool, &storage, &key, WINDOW, true)
                .await
                .unwrap(),
            "the re-check finds it gone"
        );
        assert_eq!(rows(&pool, &key).await, 0);

        let body = Bytes::from(format!("again {}", uuid::Uuid::new_v4()));
        let other = dcl_auth::hash_bytes_v1(&body);
        storage.store(&other, body).await.unwrap();
        assert!(
            HandoffPins::default()
                .pin(&pool, &storage, &other, WINDOW, true)
                .await
                .unwrap()
        );
        let mut batch = lock_store_exclusive(&pool).await.unwrap();
        let others = vec![other.clone()];
        let referenced = referenced_rows_among_in(&mut batch, Namespace::Content, &others).await;
        assert!(referenced.unwrap().contains(&other));
        batch.rollback().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A batch that holds the lock, or pins already in flight, make a pin fail at once, leaving
    /// the caller to serve its descriptor; a held pin answers without the database.
    #[tokio::test]
    async fn a_pin_gives_up_after_its_budget_and_a_held_pin_skips_the_database() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        let pins = HandoffPins::default();
        let batch = lock_store_exclusive_within(&pool, Duration::from_secs(5))
            .await
            .unwrap();
        let started = Instant::now();
        let refused = pins.pin(&pool, &storage, &key, WINDOW, true).await;
        assert!(matches!(refused, Err(GcError::LockTimeout)), "{refused:?}");
        assert!(started.elapsed() < PIN_WAIT, "the lock is not waited for");
        batch.rollback().await.unwrap();

        let busy = pins.inner.slots.try_acquire_many(PIN_CONCURRENCY).unwrap();
        let refused = pins.pin(&pool, &storage, &key, WINDOW, true).await;
        assert!(matches!(refused, Err(GcError::LockTimeout)), "{refused:?}");
        assert_eq!(rows(&pool, &key).await, 0, "no slot, no pin");
        drop(busy);

        assert!(pins.pin(&pool, &storage, &key, WINDOW, true).await.unwrap());
        sqlx::query("DELETE FROM ops.blob_handoff_pins")
            .execute(&pool)
            .await
            .unwrap();
        assert!(pins.pin(&pool, &storage, &key, WINDOW, true).await.unwrap());
        assert_eq!(
            rows(&pool, &key).await,
            0,
            "the held pin answered from memory"
        );
        // Another process holds no pin of its own and writes the row.
        assert!(
            HandoffPins::default()
                .pin(&pool, &storage, &key, WINDOW, true)
                .await
                .unwrap()
        );
        assert_eq!(rows(&pool, &key).await, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Without the pin table nothing is unlinked: every check fails, and so does a pin.
    #[tokio::test]
    async fn unlinks_fail_closed_without_the_pin_table() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        sqlx::query("DROP TABLE ops.blob_handoff_pins")
            .execute(&pool)
            .await
            .unwrap();
        assert!(collect(&pool, &storage, &[], COLLECT_NOW).await.is_err());
        assert!(storage.exist(&key).await.unwrap());
        let keys = vec![key.clone()];
        let mut conn = pool.acquire().await.unwrap();
        assert!(referenced_rows_among_on(&mut conn, &keys).await.is_err());
        drop(conn);
        assert!(
            HandoffPins::default()
                .pin(&pool, &storage, &key, WINDOW, true)
                .await
                .is_err()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The sweep deletes expired rows only, in bounded batches, and a pin pushed later survives.
    #[tokio::test]
    async fn the_sweep_deletes_expired_pins_only() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
             SELECT 'content', 'expired-' || n, timezone('UTC', now()) - interval '1 minute' \
             FROM generate_series(1, $1) n \
             UNION ALL SELECT 'content', 'live', timezone('UTC', now()) + interval '1 minute'",
        )
        .bind(i32::try_from(SWEEP_BATCH).unwrap() + 3)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(sweep(&pool).await.unwrap(), SWEEP_BATCH.unsigned_abs());
        assert_eq!(sweep(&pool).await.unwrap(), 3);
        assert_eq!(sweep(&pool).await.unwrap(), 0);
        let left: Vec<String> = sqlx::query_scalar("SELECT cid FROM ops.blob_handoff_pins")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(left, ["live"]);
    }

    /// [`INLINE_LIMIT`] as a length.
    const INLINE: usize = 256 * 1024;

    /// Stream pin timing for tests: a renewal statement may take a second on a loaded runner.
    const QUICK: StreamTiming = StreamTiming {
        lifetime: Duration::from_secs(12),
        interval: Duration::from_secs(1),
        margin: Duration::from_secs(3),
    };

    /// The longest a test waits for something the renewal task does.
    const RENEWAL_DEADLINE: Duration = Duration::from_secs(30);

    /// [`rig`] with an unreferenced blob of `len` bytes.
    async fn rig_of(len: usize) -> Option<(PgPool, Storage, String, Bytes, std::path::PathBuf)> {
        let (pool, storage, small, dir) = rig().await?;
        storage.delete_strict(&small).await.unwrap();
        let mut body = uuid::Uuid::new_v4().as_bytes().to_vec();
        body.resize(len, 7);
        let body = Bytes::from(body);
        let key = dcl_auth::hash_bytes_v1(&body);
        storage.store(&key, body.clone()).await.unwrap();
        Some((pool, storage, key, body, dir))
    }

    /// The body of `key` as a route serves it, and its chunks.
    async fn stream(
        pins: &HandoffPins,
        pool: &PgPool,
        storage: &Storage,
        key: &str,
        range: Option<(u64, u64)>,
    ) -> axum::body::BodyDataStream {
        let opened = storage.open(key).await.unwrap().unwrap();
        match pins
            .body(pool, storage, key, opened, Bytes::new(), range)
            .await
        {
            Ok(Served::Body(body)) => body.into_data_stream(),
            Ok(Served::Gone) => panic!("gone"),
            Err(error) => panic!("{error}"),
        }
    }

    async fn rest(mut chunks: axum::body::BodyDataStream) -> Vec<u8> {
        let mut read = Vec::new();
        while let Some(chunk) = chunks.next().await {
            read.extend_from_slice(&chunk.unwrap());
        }
        read
    }

    #[test]
    fn a_handoff_window_grows_with_the_file_up_to_its_cap() {
        assert_eq!(u64::try_from(INLINE), Ok(INLINE_LIMIT));
        assert_eq!(handoff_window(0), Some(HANDOFF_WINDOW));
        assert_eq!(
            handoff_window(60 * HANDOFF_MIN_RATE),
            Some(HANDOFF_WINDOW + Duration::from_secs(60))
        );
        let largest = (HANDOFF_MAX_WINDOW - HANDOFF_WINDOW).as_secs() * HANDOFF_MIN_RATE;
        assert_eq!(handoff_window(largest), Some(HANDOFF_MAX_WINDOW));
        assert_eq!(handoff_window(largest + 1), None);
    }

    /// The download on one process while another collects: the collector, through its own
    /// handle on the same tree, leaves a blob nothing references for as long as its body is
    /// read, past the life of the first row, and takes it once the body has ended.
    #[tokio::test]
    async fn a_collection_on_another_process_leaves_a_blob_being_streamed() {
        let Some((pool, storage, key, blob, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let collector = Storage::from_config(&dir).await.unwrap();
        let pins = HandoffPins::with_stream_timing(QUICK);
        let mut chunks = stream(&pins, &pool, &storage, &key, None).await;
        let mut read = chunks.next().await.unwrap().unwrap().to_vec();
        assert_eq!(pins.streaming(), 1);

        // Past the first row's life: only a renewed pin still holds.
        tokio::time::sleep(QUICK.lifetime + QUICK.interval * 2).await;
        let report = collect(&pool, &collector, &[], COLLECT_NOW).await.unwrap();
        assert_eq!((report.candidates, report.removed), (1, 0), "{report:?}");
        assert!(collector.exist(&key).await.unwrap());

        read.extend(rest(chunks).await);
        assert_eq!(read, blob, "the whole body");
        assert_eq!(pins.streaming(), 0, "the body ended");
        let report = collect(&pool, &collector, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 0, "the last row is still live: {report:?}");
        tokio::time::sleep(QUICK.lifetime + QUICK.margin).await;
        let report = collect(&pool, &collector, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 1, "{report:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A ranged body is pinned like a whole one, and a body the client drops stops being
    /// renewed: its row expires and the collector takes the file.
    #[tokio::test]
    async fn a_dropped_body_lets_its_pin_expire() {
        let Some((pool, storage, key, blob, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let pins = HandoffPins::with_stream_timing(QUICK);
        let end = blob.len() as u64 - 2;
        let mut first = stream(&pins, &pool, &storage, &key, Some((1, end))).await;
        let second = stream(&pins, &pool, &storage, &key, Some((1, end))).await;
        assert_eq!(first.next().await.unwrap().unwrap()[0], blob[1]);
        assert_eq!(pins.streaming(), 2);
        assert_eq!(rows(&pool, &key).await, 1, "one row for both bodies");
        drop(first);
        assert_eq!(pins.streaming(), 1);

        tokio::time::sleep(QUICK.lifetime + QUICK.interval * 2).await;
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 0, "the other body holds it: {report:?}");
        assert_eq!(rest(second).await, blob[1..blob.len() - 1]);
        assert_eq!(pins.streaming(), 0);

        tokio::time::sleep(QUICK.lifetime + QUICK.margin).await;
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 1, "{report:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A reader that died mid-body (its runtime gone, its body never dropped) holds the file
    /// only until the row it last renewed expires.
    #[tokio::test]
    async fn a_dead_readers_pin_expires() {
        let Some((pool, storage, key, _, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let options = (*pool.connect_options()).clone();
        let (reader_dir, reader_key) = (dir.clone(), key.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let pool = sqlx::postgres::PgPoolOptions::new()
                    .max_connections(2)
                    .connect_with(options)
                    .await
                    .unwrap();
                let storage = Storage::from_config(&reader_dir).await.unwrap();
                let pins = HandoffPins::with_stream_timing(QUICK);
                let mut chunks = stream(&pins, &pool, &storage, &reader_key, None).await;
                chunks.next().await.unwrap().unwrap();
                tokio::time::sleep(QUICK.interval * 2).await;
                std::mem::forget(chunks);
            });
        })
        .join()
        .unwrap();

        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 0, "its last row is live: {report:?}");
        tokio::time::sleep(QUICK.lifetime + QUICK.margin).await;
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 1, "{report:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The window of a file handed to the gateway follows its size: 20 minutes into the
    /// transfer of 100 MiB the collector still keeps it, and past the row's life it does not.
    #[tokio::test]
    async fn a_large_handoff_is_pinned_for_its_transfer() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        let window = handoff_window(100 * 1024 * 1024).unwrap();
        assert_eq!(window, Duration::from_secs(60 + 1600));
        let pins = HandoffPins::default();
        assert!(
            pins.pin(&pool, &storage, &key, window, false)
                .await
                .unwrap()
        );
        elapse(&pool, &key, 1200.0).await;
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 0, "{report:?}");
        elapse(&pool, &key, window.as_secs_f64() * 2.0 - 1200.0).await;
        let report = collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap();
        assert_eq!(report.removed, 1, "{report:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Without the database a body within the inline limit is served from memory and a larger
    /// one is refused: nothing is streamed without a pin.
    #[tokio::test]
    async fn without_a_pin_only_a_body_read_whole_is_served() {
        let Some((pool, storage, key, blob, dir)) = rig_of(INLINE + 1).await else {
            return;
        };
        let small = Bytes::from(blob[..INLINE].to_vec());
        let small_key = dcl_auth::hash_bytes_v1(&small);
        storage.store(&small_key, small.clone()).await.unwrap();
        let pins = HandoffPins::default();
        let chunks = stream(&pins, &pool, &storage, &small_key, None).await;
        assert_eq!(rest(chunks).await, small);
        let chunks = stream(&pins, &pool, &storage, &key, Some((1, INLINE_LIMIT))).await;
        assert_eq!(rest(chunks).await, blob[1..]);
        assert_eq!(pins.streaming(), 0);
        assert_eq!(rows(&pool, &small_key).await + rows(&pool, &key).await, 0);

        let down = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://127.0.0.1:1/none")
            .unwrap();
        let opened = storage.open(&small_key).await.unwrap().unwrap();
        let served = pins
            .body(&down, &storage, &small_key, opened, Bytes::new(), None)
            .await;
        assert!(matches!(served, Ok(Served::Body(_))));
        let opened = storage.open(&key).await.unwrap().unwrap();
        let refused = pins
            .body(&down, &storage, &key, opened, Bytes::new(), None)
            .await;
        assert!(refused.is_err(), "no pin, no stream");
        assert_eq!(pins.streaming(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A small body whose read an unlink cut is a miss, and a larger one whose file is gone by
    /// its pin is too.
    #[tokio::test]
    async fn a_body_whose_file_is_gone_is_a_miss() {
        let Some((pool, storage, key, _, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let pins = HandoffPins::default();
        let opened = storage.open(&key).await.unwrap().unwrap();
        storage.delete_strict(&key).await.unwrap();
        let served = pins
            .body(&pool, &storage, &key, opened, Bytes::new(), None)
            .await;
        assert!(matches!(served, Ok(Served::Gone)));
        assert_eq!(rows(&pool, &key).await, 0);

        let cut = OpenedContent::from_reader(Stale, 100);
        let served = pins
            .body(&pool, &storage, &key, cut, Bytes::new(), None)
            .await;
        assert!(matches!(served, Ok(Served::Gone)));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A descriptor whose file another host unlinked.
    struct Stale;

    impl tokio::io::AsyncRead for Stale {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Err(std::io::Error::from_raw_os_error(libc::ESTALE)))
        }
    }

    impl tokio::io::AsyncSeek for Stale {
        fn start_seek(self: Pin<&mut Self>, _: std::io::SeekFrom) -> std::io::Result<()> {
            Ok(())
        }

        fn poll_complete(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<u64>> {
            Poll::Ready(Ok(0))
        }
    }

    /// The body of `opened` as [`HandoffPins::body`] streams it, without a pin.
    async fn watched(
        opened: OpenedContent,
    ) -> Pinned<impl Stream<Item = std::io::Result<Bytes>> + Unpin> {
        let size = opened.size;
        let stream = opened.into_range_stream(0, size - 1).await.unwrap();
        Pinned::new(stream, None, (Namespace::Content, "cid".to_string()), size)
    }

    fn recorder() -> dcl_metrics::PrometheusRecorder {
        dcl_metrics::Registry::new(&[crate::FAMILIES])
            .and_then(|registry| registry.build_recorder(dcl_metrics::PrometheusBuilder::new()))
            .unwrap()
    }

    /// A body whose read fails after some bytes is one cut of its read error's reason, however
    /// often it is polled after; a file ending early is one too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_body_cut_mid_stream_is_counted_once_by_its_reason() {
        let recorder = recorder();
        let _metrics = dcl_metrics::set_default_local_recorder(&recorder);
        let blob = vec![7u8; 200 * 1024];
        let mut body = watched(crate::content::tests::failing(&blob, 70 * 1024)).await;
        let mut sent = 0;
        let error = loop {
            match body.next().await.unwrap() {
                Ok(chunk) => sent += chunk.len(),
                Err(error) => break error,
            }
        };
        assert_eq!(sent, 70 * 1024);
        assert_eq!(error.raw_os_error(), Some(libc::ESTALE));
        assert_eq!((body.sent, body.expected), (70 * 1024, 200 * 1024));
        while body.next().await.is_some() {}

        let short = OpenedContent::from_reader(std::io::Cursor::new(vec![1u8; 10]), 100);
        let mut body = watched(short).await;
        while body.next().await.is_some() {}

        let text = recorder.handle().render();
        assert!(
            text.contains(r#"storage_body_cuts_total{reason="estale"} 1"#),
            "{text}"
        );
        assert!(
            text.contains(r#"storage_body_cuts_total{reason="other"} 1"#),
            "{text}"
        );
    }

    /// A body the client drops, or one read to its end, is no cut.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_or_whole_body_is_not_a_cut() {
        let recorder = recorder();
        let _metrics = dcl_metrics::set_default_local_recorder(&recorder);
        let blob = vec![7u8; 200 * 1024];
        let mut body = watched(crate::content::tests::failing(&blob, 100 * 1024)).await;
        assert!(body.next().await.unwrap().is_ok());
        drop(body);

        let whole = OpenedContent::from_reader(std::io::Cursor::new(blob.clone()), 200 * 1024);
        let mut body = watched(whole).await;
        let mut read = 0;
        while let Some(chunk) = body.next().await {
            read += chunk.unwrap().len();
        }
        assert_eq!(read, blob.len());

        let text = recorder.handle().render();
        assert!(!text.contains("storage_body_cuts_total{"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn a_cut_is_labelled_by_its_read_error() {
        assert_eq!(
            cut_reason(&std::io::Error::from_raw_os_error(libc::ESTALE)),
            "estale"
        );
        assert_eq!(
            cut_reason(&std::io::Error::from_raw_os_error(libc::ENOENT)),
            "not_found"
        );
        assert_eq!(cut_reason(&std::io::Error::other("eio")), "other");
    }

    /// A stream pin waits for an unlink batch to finish, where a pin with another answer does
    /// not.
    #[tokio::test]
    async fn a_stream_pin_waits_behind_an_unlink_batch() {
        let Some((pool, storage, key, blob, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let pins = HandoffPins::default();
        let batch = lock_store_exclusive(&pool).await.unwrap();
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            batch.commit().await.unwrap();
        });
        let started = Instant::now();
        let chunks = stream(&pins, &pool, &storage, &key, None).await;
        assert!(started.elapsed() >= Duration::from_millis(400));
        release.await.unwrap();
        assert_eq!(rest(chunks).await, blob);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A pass that failed lapses no key whose row is still live; a key a renewal found short of
    /// its margin is counted once per lapse and answered for a write by every pass until a write
    /// counts, and so is one whose row ran out during an outage.
    #[tokio::test]
    async fn a_lapse_is_counted_once_and_written_until_a_write_counts() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://127.0.0.1:1/none")
            .unwrap();
        let pins = HandoffPins::default();
        let entry: Entry = (Namespace::Content, "key".to_string());
        let now = Instant::now();
        pins.inner.remember(entry.clone(), now + STREAM_LIFETIME);
        let _body = pins.streaming_pin(&pool, entry.clone());
        let keys = [entry.clone()];
        let none = HashSet::new();
        let all = HashSet::from([entry.clone()]);
        let lapse = |new| Lapse {
            keys: keys.to_vec(),
            new,
        };
        let clear = Lapse {
            keys: Vec::new(),
            new: 0,
        };

        assert_eq!(pins.inner.settle(&keys, None, now), clear);
        assert_eq!(pins.inner.settle(&keys, Some(&none), now), lapse(1));
        // Its write failed: answered again, not counted again.
        assert_eq!(pins.inner.settle(&keys, Some(&none), now), lapse(0));
        assert_eq!(pins.inner.settle(&keys, Some(&all), now), clear);
        assert_eq!(pins.inner.settle(&keys, Some(&none), now), lapse(1));
        pins.inner.cover(&keys, now);
        assert_eq!(pins.inner.settle(&keys, None, now), clear);

        // No renewal counted before the row ran out.
        pins.inner
            .streams
            .lock()
            .active
            .get_mut(&entry)
            .unwrap()
            .covered = now;
        assert_eq!(pins.inner.settle(&keys, None, now), lapse(1));
        assert_eq!(pins.inner.settle(&keys, None, now), lapse(0));
        // The first pass that reaches the database writes it.
        assert_eq!(pins.inner.settle(&keys, Some(&none), now), lapse(0));
    }

    /// Whether `key` has a live pin row.
    async fn live(pool: &PgPool, key: &str) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ops.blob_handoff_pins \
             WHERE cid = $1 AND expires_at > timezone('UTC', clock_timestamp()))",
        )
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// Polls until `key` has a live row again, failing after `within`.
    async fn written_again(pool: &PgPool, key: &str, within: Duration) {
        let deadline = Instant::now() + within;
        while !live(pool, key).await {
            assert!(
                Instant::now() < deadline,
                "the lapsed row was not written again"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// No renewal succeeds until the row has expired (its row locked, so every pass fails): the
    /// first good pass after it writes the row again.
    #[tokio::test]
    async fn a_key_lapsed_in_an_outage_is_written_again_by_the_next_good_pass() {
        let Some((pool, storage, key, _, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let pins = HandoffPins::with_stream_timing(QUICK);
        let mut chunks = stream(&pins, &pool, &storage, &key, None).await;
        chunks.next().await.unwrap().unwrap();
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM ops.blob_handoff_pins WHERE cid = $1 FOR UPDATE")
            .bind(&key)
            .execute(&mut *blocker)
            .await
            .unwrap();
        tokio::time::sleep(QUICK.lifetime + QUICK.interval).await;
        assert!(
            !live(&pool, &key).await,
            "the row ran out during the outage"
        );
        blocker.rollback().await.unwrap();
        written_again(&pool, &key, RENEWAL_DEADLINE).await;
        drop(chunks);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The rewrites of lapsed rows seen waiting on a lock, by their backend and start.
    async fn blocked_rewrites(pool: &PgPool) -> Vec<(i32, String)> {
        sqlx::query_as(
            "SELECT pid, query_start::text FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock' \
               AND query LIKE 'INSERT INTO ops.blob_handoff_pins%unnest%'",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// A lapsed key whose rewrite fails (an uncommitted insert of its row holds it) is written
    /// on the next pass that can.
    #[tokio::test]
    async fn a_failed_rewrite_of_a_lapsed_key_is_tried_again() {
        let Some((pool, storage, key, _, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let pins = HandoffPins::with_stream_timing(QUICK);
        let mut chunks = stream(&pins, &pool, &storage, &key, None).await;
        chunks.next().await.unwrap().unwrap();
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("DELETE FROM ops.blob_handoff_pins WHERE cid = $1")
            .bind(&key)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
             VALUES ($1, $2, timezone('UTC', now()) - interval '1 second')",
        )
        .bind(Namespace::Content.name())
        .bind(&key)
        .execute(&mut *blocker)
        .await
        .unwrap();
        // Two rewrites seen waiting: the first was cut and tried again.
        let mut seen = HashSet::new();
        let deadline = Instant::now() + RENEWAL_DEADLINE;
        while seen.len() < 2 {
            assert!(Instant::now() < deadline, "no rewrite was tried again");
            seen.extend(blocked_rewrites(&pool).await);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!live(&pool, &key).await, "no rewrite got through");
        blocker.rollback().await.unwrap();
        written_again(&pool, &key, RENEWAL_DEADLINE).await;
        drop(chunks);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An exclusive taker trying for the store lock while a writer holds the shared side does
    /// not queue ahead of a stream pin: the pin is taken at once, and the taker gets the lock
    /// once the writer commits.
    #[tokio::test]
    async fn a_stream_pin_is_not_held_up_by_an_exclusive_taker_waiting_on_a_writer() {
        let Some((pool, storage, key, blob, dir)) = rig_of(1024 * 1024).await else {
            return;
        };
        let mut writer = pool.begin().await.unwrap();
        super::super::lock_store_shared(&mut writer).await.unwrap();
        let taker = tokio::spawn({
            let pool = pool.clone();
            async move { lock_store_exclusive(&pool).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!taker.is_finished(), "the writer holds the shared side");
        let pins = HandoffPins::default();
        let asked = Instant::now();
        let chunks = stream(&pins, &pool, &storage, &key, None).await;
        // Queued behind the taker it would wait out its budget and fail.
        assert!(
            asked.elapsed() < BODY_PIN_WAIT,
            "waited {:?}",
            asked.elapsed()
        );
        writer.commit().await.unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(5), taker)
            .await
            .expect("the taker gets the lock once the writer commits")
            .unwrap()
            .unwrap();
        batch.rollback().await.unwrap();
        assert_eq!(rest(chunks).await, blob);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A renewal held up past its cut by a lock on its row is ended by the server, not only
    /// abandoned by the caller: nothing of it runs on, holding the row, to commit later.
    #[tokio::test]
    async fn a_renewal_held_past_its_cut_ends_in_the_server() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
             VALUES ('content', 'held', timezone('UTC', clock_timestamp()) + interval '1 minute')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM ops.blob_handoff_pins FOR UPDATE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let keys = [(Namespace::Content, "held".to_string())];
        let cut = renew(&pool, &keys, QUICK).await;
        let Err(sqlx::Error::Database(error)) = cut else {
            panic!("{cut:?}");
        };
        assert_eq!(error.code().as_deref(), Some("57014"), "statement_timeout");
        let cut = write(&pool, &keys, QUICK.lifetime, QUICK.statement()).await;
        assert!(matches!(cut, Err(sqlx::Error::Database(_))), "{cut:?}");
        let running: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND state = 'active' \
               AND query LIKE '%ops.blob_handoff_pins%' AND pid <> pg_backend_pid()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(running, 0);
        blocker.rollback().await.unwrap();
        assert_eq!(renew(&pool, &keys, QUICK).await.unwrap().len(), 1);

        // A commit that does not follow within the cut is not waited for either.
        let mut stalled = cut_after(&pool, QUICK.statement()).await.unwrap();
        sqlx::query("UPDATE ops.blob_handoff_pins SET expires_at = expires_at")
            .execute(&mut *stalled)
            .await
            .unwrap();
        tokio::time::sleep(QUICK.statement() * 4).await;
        assert!(stalled.commit().await.is_err(), "the server ended it");
    }

    /// A pin that waits for the shared lock behind a held unlink batch and runs out of its wait
    /// answers `LockTimeout`.
    #[tokio::test]
    async fn a_queued_pin_past_its_lock_wait_is_a_lock_timeout() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        let batch = lock_store_exclusive(&pool).await.unwrap();
        let waited = take(
            &pool,
            &storage,
            &key,
            WINDOW,
            Some(Duration::from_millis(200)),
        )
        .await;
        assert!(matches!(waited, Err(GcError::LockTimeout)), "{waited:?}");
        batch.rollback().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A pin whose upsert waits on its row past the pin's budget releases the shared store lock
    /// in the server too, so no unlink batch queues behind a request already answered 503.
    #[tokio::test]
    async fn a_pin_given_up_holds_no_store_lock() {
        let Some((pool, storage, key, dir)) = rig().await else {
            return;
        };
        assert!(
            HandoffPins::default()
                .pin(&pool, &storage, &key, WINDOW, true)
                .await
                .unwrap()
        );
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM ops.blob_handoff_pins FOR UPDATE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let refused = HandoffPins::default()
            .pin(&pool, &storage, &key, WINDOW, true)
            .await;
        assert!(refused.is_err(), "{refused:?}");
        let deadline = Instant::now() + PIN_WAIT * 10;
        loop {
            let held: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted \
                   AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if held == 0 {
                break;
            }
            assert!(Instant::now() < deadline, "the store lock is still held");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        blocker.rollback().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A renewal extends a row that has its margin left and leaves one that does not, which
    /// counts as lapsed.
    #[tokio::test]
    async fn a_renewal_extends_only_a_row_with_its_margin_left() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) VALUES \
             ('content', 'live', timezone('UTC', clock_timestamp()) + interval '10 seconds'), \
             ('content', 'late', timezone('UTC', clock_timestamp()) + interval '1 second'), \
             ('item-files', 'live', timezone('UTC', clock_timestamp()) - interval '1 second')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let timing = StreamTiming {
            lifetime: Duration::from_secs(600),
            interval: Duration::from_secs(60),
            margin: Duration::from_secs(5),
        };
        let keys: Vec<Entry> = [
            (Namespace::Content, "live"),
            (Namespace::Content, "late"),
            (Namespace::ItemFiles, "live"),
            (Namespace::Content, "absent"),
        ]
        .map(|(namespace, key)| (namespace, key.to_string()))
        .into();
        let renewed = renew(&pool, &keys, timing).await.unwrap();
        assert_eq!(renewed, HashSet::from([keys[0].clone()]));
        let extended: Vec<String> = sqlx::query_scalar(
            "SELECT namespace || '/' || cid FROM ops.blob_handoff_pins \
             WHERE expires_at > timezone('UTC', clock_timestamp()) + interval '5 minutes'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(extended, ["content/live"]);

        write(&pool, &keys[1..], timing.lifetime, timing.statement())
            .await
            .unwrap();
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ops.blob_handoff_pins \
             WHERE expires_at > timezone('UTC', clock_timestamp()) + interval '5 minutes'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(live, 4, "lapsed rows are written again");
    }
}
