//! What `/scene_logs` reads: one scene's lines (or all loaded scenes' lines with `--all-scenes`)
//! from each scene's log ring (`RendererSceneContext::logs`) and, on request, the client's logs
//! from the rings here, fed by [`LogRingLayer`].
//!
//! Every line of any kind takes its `seq` from one process counter ([`next_seq`]), so a reader
//! passes the `latestSeq` of its last read as `since` and gets only newer lines; a reloaded
//! scene's lines take later seqs.
//!
//! Client warnings/errors and client info lines live in separate mutexes so `INFO` traffic never
//! competes with `WARN`/`ERROR` on web `try_lock`, and no line is duplicated across rings. Raw
//! truncated lines are stored on write; credential scrubbing and control-character sanitization
//! run only on the bounded subset selected at read time.

use std::{
    borrow::Cow,
    collections::VecDeque,
    fmt::Write,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc, LazyLock, Mutex,
    },
};

use bevy::{
    log::{
        tracing::{Event, Level, Subscriber},
        tracing_subscriber::{layer::Context, Layer},
    },
    platform::time::Instant,
};
use common::{log_fields::Fields, scrub, sync::MutexExt};

/// Client warning/error lines kept for `/scene_logs --client`.
const CAPACITY: usize = 1000;

/// Client info lines kept for `/scene_logs --all-scenes --client`.
const INFO_CAPACITY: usize = 1000;

/// Bytes of a line kept before scrubbing; the rest is cut.
pub const MAX_LINE_BYTES: usize = 4096;

/// Maximum bytes kept for a scene label in `--all-scenes`.
const MAX_LABEL_BYTES: usize = 64;

/// The target a scene's own lines are echoed to stdout under (`RendererSceneContext::log` names
/// it on each echo); the layer leaves them out, since the scene's ring holds them. It is that
/// module's own path, which its other `warn!`/`error!` calls default to as well: give any such
/// call another target, or it is left out of the client ring too.
pub const SCENE_ECHO_TARGET: &str = "scene_runner::renderer_context";

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Skipped-line counters for a single client ring.
struct SkipCounters {
    skipped: AtomicU64,
    newest: AtomicU64,
    skipping: AtomicU64,
}

impl SkipCounters {
    const fn new() -> Self {
        Self {
            skipped: AtomicU64::new(0),
            newest: AtomicU64::new(0),
            skipping: AtomicU64::new(0),
        }
    }

    /// Counts a line the layer could not record. It takes a seq all the same, so a read's cursor
    /// bounds how many of these came after it.
    fn record_skip(&self) {
        self.skipping.fetch_add(1, SeqCst);
        self.newest.fetch_max(next_seq(), SeqCst);
        self.skipped.fetch_add(1, SeqCst);
        self.skipping.fetch_sub(1, SeqCst);
    }

    /// The most skipped lines that can have come after `since`, read after `SEQ` gave `latest`.
    fn after(&self, since: u64, latest: u64) -> u64 {
        let skipping = self.skipping.load(SeqCst);
        let newest = self.newest.load(SeqCst);
        skips_after(since, latest, skipping, newest, self.skipped.load(SeqCst))
    }
}

static WARN_SKIPS: SkipCounters = SkipCounters::new();
static INFO_SKIPS: SkipCounters = SkipCounters::new();

// Const initialisers: a lazy one would run a `Once`, which the web's page thread could wait on.
// Separate mutexes keep INFO writes from competing with WARN/ERROR on wasm `try_lock`.
static CLIENT: Mutex<ClientRing> = Mutex::new(ClientRing::new());
static CLIENT_INFO: Mutex<ClientRing> = Mutex::new(ClientRing::new());

/// The client clock: [`LogRingLayer::new`] starts it as the log is set up, at launch.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// The seq of a new line, of a scene or of the client: one more than the last.
pub fn next_seq() -> u64 {
    SEQ.fetch_add(1, SeqCst) + 1
}

/// A bounded, credential-scrubbed, single-line scene label shared across lines via `Arc<str>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneLabel(Arc<str>);

impl SceneLabel {
    pub fn new(raw: &str) -> Self {
        let mut collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let was_cut = cut_to(&mut collapsed, MAX_LABEL_BYTES);
        let mut scrubbed = scrub::credentials(&collapsed).into_owned();
        let cut_after = cut_to(&mut scrubbed, MAX_LABEL_BYTES);
        let mut clean = String::with_capacity(scrubbed.len());
        for c in scrubbed.chars() {
            match c {
                '[' | ']' => {
                    clean.push('\\');
                    clean.push(c);
                }
                c if is_escaped_format_char(c) => {
                    let _ = write!(clean, "\\u{{{:x}}}", c as u32);
                }
                _ => clean.push(c),
            }
        }
        if (was_cut || cut_after) && !clean.ends_with('…') {
            clean.push('…');
        }
        Self(Arc::from(clean))
    }
}

impl std::fmt::Display for SceneLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a line comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A scene: `None` for single-scene `/scene_logs`, `Some(label)` for `--all-scenes`.
    Scene(Option<SceneLabel>),
    /// The client, by the event's tracing target.
    Client(Cow<'static, str>),
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub seq: u64,
    /// Scene lines are `INFO` (`console.log`) or `ERROR` (`console.error`/uncaught/system);
    /// client lines are `WARN`/`ERROR` (in `CLIENT`) or `INFO` (in `CLIENT_INFO`).
    pub level: Level,
    pub source: Source,
    /// In seconds: a scene line's scene time, a client line's time since launch.
    pub time: f64,
    pub text: String,
}

/// The lines a scene's ring holds, oldest first, and how many older ones it evicted.
#[derive(Debug, Default)]
pub struct SceneLines {
    pub evicted: u64,
    /// Optional seq of the oldest line in the scene ring when `lines` was pre-trimmed by `count`.
    pub oldest: Option<u64>,
    /// Matching lines omitted before handing `lines` to [`read_many`].
    pub omitted: usize,
    pub lines: Vec<LogLine>,
}

/// What a read selects.
#[derive(Clone, Debug)]
pub struct LogQuery {
    /// The client's warnings and errors too.
    pub client: bool,
    /// Also include the client's `INFO` ring (used by `--all-scenes --client`).
    pub client_info: bool,
    /// Only lines after this seq.
    pub since: Option<u64>,
    /// The least severe level read (tracing orders levels by verbosity, so a line is read when
    /// its level is at most this one).
    pub min: Level,
    /// At most this many lines, the newest.
    pub count: Option<usize>,
    /// Optional exact rendered byte budget; keeps the newest lines that fit and counts the rest
    /// in `omitted`.
    pub max_bytes: Option<usize>,
}

/// A read: the lines, oldest first, and what the header reports.
#[derive(Debug)]
pub struct LogPage {
    /// The newest seq given out, to any source; 0 before the first line.
    latest_seq: u64,
    /// Lines after `since` that the rings read evicted, and client lines the layer could not
    /// record. Exact without `since`; with it, the most it can be: a ring counts its evictions,
    /// not which of them came after a seq.
    dropped: u64,
    /// Lines the query selected that `count` or `max_bytes` left out (the oldest).
    omitted: usize,
    client: bool,
    lines: Vec<LogLine>,
}

#[derive(Default)]
struct ClientRing {
    lines: VecDeque<LogLine>,
    evicted: u64,
}

/// What a read takes from a client ring while it holds the lock.
#[derive(Default)]
struct ClientRead {
    evicted: u64,
    /// The seq of the oldest line the ring holds.
    oldest: Option<u64>,
    /// Lines the layer could not record that can have come after the query's `since`.
    skipped: u64,
    /// The lines after the query's `since` of at least its severity.
    matched: usize,
    /// The newest of them, at most the query's `count`, oldest first: a page keeps no more than
    /// `count` lines, so no older client line can be among them.
    lines: Vec<LogLine>,
}

/// Cuts `text` to `limit` bytes on a character boundary; whether it cut anything.
fn cut_to(text: &mut String, limit: usize) -> bool {
    let was_long = text.len() > limit;
    text.truncate(text.floor_char_boundary(limit));
    was_long
}

/// Cuts raw text on write so the ring stays bounded without spending write-path time scrubbing.
fn cut_for_ring(mut text: String) -> String {
    if cut_to(&mut text, MAX_LINE_BYTES) {
        text.push('…');
    }
    text
}

/// Copies a raw line while cutting it to [`MAX_LINE_BYTES`] on a UTF-8 character boundary so
/// scene-ring readers never clone oversized messages before `page()` scrubs and budgets them.
pub fn copy_line_text(text: &str) -> String {
    if text.len() <= MAX_LINE_BYTES {
        return text.to_owned();
    }
    let end = text.floor_char_boundary(MAX_LINE_BYTES);
    let mut out = String::with_capacity(end + '…'.len_utf8());
    out.push_str(&text[..end]);
    out.push('…');
    out
}

/// Scrubs credentials and enforces [`MAX_LINE_BYTES`] on a line selected for output.
/// Cutting happens before scrubbing so an untrusted scene message never scans megabytes.
fn scrub_line_text(mut text: String) -> String {
    let mut was_cut = cut_to(&mut text, MAX_LINE_BYTES);
    let mut text = scrub::credentials(&text).into_owned();
    // a replacement can be longer than what it replaces
    was_cut |= cut_to(&mut text, MAX_LINE_BYTES);
    if was_cut && !text.ends_with('…') {
        text.push('…');
    }
    text
}

fn is_escaped_format_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{061C}'
        )
}

/// Escapes control, line-separator and bidi characters so no scene log can forge unindented lines
/// or reorder text when pasted, while preserving `\n` as four-space continuations.
fn sanitize_for_render(text: &str) -> String {
    let trimmed = text.trim_end();
    let mut out = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    out.push_str("\n    ");
                } else {
                    out.push_str("\\r");
                }
            }
            '\n' => out.push_str("\n    "),
            '\t' => out.push('\t'),
            c if is_escaped_format_char(c) => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            _ => out.push(c),
        }
    }
    out
}

fn sanitize_target(target: Cow<'static, str>) -> Cow<'static, str> {
    let scrubbed = match scrub::credentials(&target) {
        Cow::Borrowed(_) => target,
        Cow::Owned(clean) => Cow::Owned(clean),
    };
    if !scrubbed
        .chars()
        .any(|c| matches!(c, '[' | ']') || is_escaped_format_char(c))
    {
        return scrubbed;
    }
    let mut clean = String::with_capacity(scrubbed.len());
    for c in scrubbed.chars() {
        match c {
            '[' | ']' => {
                clean.push('\\');
                clean.push(c);
            }
            c if is_escaped_format_char(c) => {
                let _ = write!(clean, "\\u{{{:x}}}", c as u32);
            }
            _ => clean.push(c),
        }
    }
    Cow::Owned(clean)
}

fn sanitize_source(source: Source) -> Source {
    match source {
        Source::Scene(label) => Source::Scene(label),
        Source::Client(target) => Source::Client(sanitize_target(target)),
    }
}

fn write_rendered_line(out: &mut String, line: &LogLine) {
    let text = sanitize_for_render(&line.text);
    let (seq, time) = (line.seq, line.time);
    let level = line.level.as_str().to_ascii_lowercase();
    let _ = match &line.source {
        Source::Scene(None) => write!(out, "\n{seq} [{time:.2}] [scene] {level} {text}"),
        Source::Scene(Some(label)) => {
            write!(out, "\n{seq} [{time:.2}] [scene:{label}] {level} {text}")
        }
        Source::Client(target) => {
            write!(out, "\n{seq} [{time:.2}] [client:{target}] {level} {text}")
        }
    };
}

fn header_string(latest_seq: u64, dropped: u64, client: bool, omitted: usize) -> String {
    let mut out = format!(
        "latestSeq={} dropped={} source={}",
        latest_seq,
        dropped,
        if client { "scene+client" } else { "scene" }
    );
    if omitted > 0 {
        let _ = write!(out, " omitted={}", omitted);
    }
    out
}

impl ClientRing {
    const fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            evicted: 0,
        }
    }

    /// Adds a raw line with capacity enforcement; `text` is already cut to [`MAX_LINE_BYTES`].
    fn push(&mut self, level: Level, target: Cow<'static, str>, text: String, capacity: usize) {
        if self.lines.len() == capacity {
            self.lines.pop_front();
            self.evicted += 1;
        }
        // the seq is taken under the lock, so the ring stays in seq order
        self.lines.push_back(LogLine {
            seq: next_seq(),
            level,
            source: Source::Client(target),
            time: START.elapsed().as_secs_f64(),
            text,
        });
    }

    /// What `query` reads of the ring. The ring is in seq order, so the lines after `since` are
    /// its tail. All of them are counted, and only the newest `count` (within `query.max_bytes`)
    /// are copied, since the copy is made under the lock.
    fn read(&self, query: &LogQuery) -> ClientRead {
        let since = query.since.unwrap_or(0);
        let start = self.lines.partition_point(|line| line.seq <= since);
        let keep = query.count.unwrap_or(usize::MAX);
        let mut matched = 0;
        let mut copied_bytes = 0usize;
        let mut lines = Vec::new();
        for line in self.lines.range(start..).rev() {
            if line.level <= query.min {
                matched += 1;
                if lines.len() < keep && query.max_bytes.is_none_or(|limit| copied_bytes <= limit) {
                    copied_bytes = copied_bytes.saturating_add(line.text.len());
                    lines.push(line.clone());
                }
            }
        }
        lines.reverse();
        ClientRead {
            evicted: self.evicted,
            oldest: self.lines.front().map(|line| line.seq),
            skipped: 0,
            matched,
            lines,
        }
    }
}

/// The most lines after `since` a ring can have evicted: no more than it evicted in all, and no
/// more than the seqs between `since` and the oldest line it still holds.
fn dropped_after(since: u64, evicted: u64, oldest: Option<u64>, latest: u64) -> u64 {
    evicted.min(
        oldest
            .unwrap_or(latest + 1)
            .saturating_sub(since.saturating_add(1)),
    )
}

fn skips_after(since: u64, latest: u64, skipping: u64, newest: u64, skipped: u64) -> u64 {
    if skipping == 0 && newest <= since {
        return 0;
    }
    // a skipped line took a seq, so no more of them came after `since` than seqs did
    (skipped + skipping).min(latest.saturating_sub(since))
}

fn page(
    scenes: Vec<SceneLines>,
    clients: Vec<ClientRead>,
    latest_seq: u64,
    query: &LogQuery,
) -> LogPage {
    let since = query.since.unwrap_or(0);
    let mut dropped = 0u64;
    let mut uncopied = 0usize;
    let mut lines = Vec::new();
    for scene in scenes {
        let oldest = scene
            .oldest
            .or_else(|| scene.lines.first().map(|line| line.seq));
        dropped += dropped_after(since, scene.evicted, oldest, latest_seq);
        uncopied += scene.omitted;
        lines.extend(scene.lines);
    }
    for client in clients {
        dropped += dropped_after(since, client.evicted, client.oldest, latest_seq);
        dropped += client.skipped;
        uncopied += client.matched - client.lines.len();
        lines.extend(client.lines);
    }
    lines.sort_by_key(|line| line.seq);
    lines.retain(|line| line.seq > since && line.level <= query.min);
    let cut_count = lines.len() - query.count.unwrap_or(usize::MAX).min(lines.len());
    let mut lines = lines.split_off(cut_count);

    // Scrub and enforce exact rendered byte budget newest-first so omitted lines are neither
    // scrubbed nor allowed to blow past `max_bytes` after escaping.
    let mut cut_bytes = 0usize;
    if let Some(max_bytes) = query.max_bytes {
        let total = lines.len();
        let max_omitted = cut_count + uncopied + total;
        let header_len = header_string(latest_seq, dropped, query.client, max_omitted).len();
        let mut used = header_len;
        let mut kept = Vec::new();
        let mut scratch = String::new();
        for mut line in lines.into_iter().rev() {
            line.source = sanitize_source(line.source);
            line.text = scrub_line_text(line.text);
            scratch.clear();
            write_rendered_line(&mut scratch, &line);
            if used.saturating_add(scratch.len()) > max_bytes {
                break;
            }
            used = used.saturating_add(scratch.len());
            kept.push(line);
        }
        cut_bytes = total - kept.len();
        kept.reverse();
        lines = kept;
    } else {
        for line in &mut lines {
            line.source = sanitize_source(std::mem::replace(&mut line.source, Source::Scene(None)));
            line.text = scrub_line_text(std::mem::take(&mut line.text));
        }
    }

    let omitted = cut_count + cut_bytes + uncopied;
    LogPage {
        latest_seq,
        dropped,
        omitted,
        client: query.client,
        lines,
    }
}

/// Reads `CLIENT` (and optionally `CLIENT_INFO`) atomically with respect to `SEQ` by holding both
/// locks in a fixed order (`CLIENT` then `CLIENT_INFO`) before reading `SEQ`. Writers only ever
/// lock one ring, so this cannot deadlock and eliminates any `--since` cursor gap between rings.
fn read_client_rings(
    warn_ring: &Mutex<ClientRing>,
    warn_skips: &SkipCounters,
    info_ring: Option<(&Mutex<ClientRing>, &SkipCounters)>,
    query: &LogQuery,
) -> (Vec<ClientRead>, u64) {
    let since = query.since.unwrap_or(0);
    let warn_guard = warn_ring.lock_ignore_poison();
    let info_guard = info_ring.map(|(ring, _)| ring.lock_ignore_poison());
    // Both locks are held (when reading both), so no line recorded in either ring can take a seq
    // past `latest_seq` meanwhile, and any concurrent line with seq <= latest_seq is already in
    // its ring or accounted for in its SkipCounters.
    let latest_seq = SEQ.load(SeqCst);
    let mut reads = Vec::with_capacity(if info_guard.is_some() { 2 } else { 1 });
    reads.push(ClientRead {
        skipped: warn_skips.after(since, latest_seq),
        ..warn_guard.read(query)
    });
    if let (Some(info_guard), Some((_, info_skips))) = (info_guard, info_ring) {
        reads.push(ClientRead {
            skipped: info_skips.after(since, latest_seq),
            ..info_guard.read(query)
        });
    }
    (reads, latest_seq)
}

/// Reads one scene's lines and, with `query.client`, the client's.
pub fn read(scene: SceneLines, query: &LogQuery) -> LogPage {
    read_many(vec![scene], query)
}

/// Reads multiple scenes' lines and, with `query.client`, the client's (`CLIENT`, plus
/// `CLIENT_INFO` when `query.client_info` is true and `query.min >= Level::INFO`).
pub fn read_many(scenes: Vec<SceneLines>, query: &LogQuery) -> LogPage {
    if !query.client {
        return page(scenes, Vec::new(), SEQ.load(SeqCst), query);
    }
    let info =
        (query.client_info && query.min >= Level::INFO).then_some((&CLIENT_INFO, &INFO_SKIPS));
    let (clients, latest_seq) = read_client_rings(&CLIENT, &WARN_SKIPS, info, query);
    page(scenes, clients, latest_seq, query)
}

impl LogPage {
    /// The reply: a header line `latestSeq=N dropped=N source=scene|scene+client` (and
    /// ` omitted=N` when `count` or `max_bytes` cut lines), then one line per entry,
    /// `<seq> [<time>] [scene]|[scene:<label>]|[client:<target>] <severity> <text>`.
    /// A line's text continues on lines indented four spaces, so no text can pass for an entry or
    /// a header.
    pub fn render(&self) -> String {
        let mut out = header_string(self.latest_seq, self.dropped, self.client, self.omitted);
        for line in &self.lines {
            write_rendered_line(&mut out, line);
        }
        out
    }
}

/// The tracing layer that records the client's warnings/errors (in `CLIENT`) and info lines (in
/// `CLIENT_INFO`).
///
/// It never waits on the web: each ring uses `try_lock_ignore_poison()` on wasm, and `INFO` lives
/// in its own mutex so it never competes with `WARN`/`ERROR`. Lines are stored raw (truncated to
/// [`MAX_LINE_BYTES`]) and scrubbed only when read.
pub struct LogRingLayer;

impl LogRingLayer {
    /// The layer, with the client clock started.
    pub fn new() -> Self {
        LazyLock::force(&START);
        Self
    }
}

impl Default for LogRingLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Subscriber> Layer<S> for LogRingLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        let level = *metadata.level();
        // tracing orders levels by verbosity: INFO > WARN > ERROR
        if level > Level::INFO || metadata.target() == SCENE_ECHO_TARGET {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        let target: Cow<'static, str> = match fields.log_target() {
            Some(override_target) => Cow::Owned(override_target.to_owned()),
            None => Cow::Borrowed(metadata.target()),
        };
        let text = cut_for_ring(fields.message());
        let (ring_mutex, skips, capacity) = if level <= Level::WARN {
            (&CLIENT, &WARN_SKIPS, CAPACITY)
        } else {
            (&CLIENT_INFO, &INFO_SKIPS, INFO_CAPACITY)
        };
        // the page's thread may not wait on the web
        let ring = if cfg!(target_arch = "wasm32") {
            ring_mutex.try_lock_ignore_poison()
        } else {
            Some(ring_mutex.lock_ignore_poison())
        };
        match ring {
            Some(mut ring) => ring.push(level, target, text, capacity),
            None => skips.record_skip(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene_line(seq: u64, level: Level, text: &str) -> LogLine {
        LogLine {
            seq,
            level,
            source: Source::Scene(None),
            time: seq as f64,
            text: text.to_owned(),
        }
    }

    fn client_line(seq: u64, level: Level, text: &str) -> LogLine {
        LogLine {
            seq,
            level,
            source: Source::Client(Cow::Borrowed("comms")),
            time: 0.5,
            text: text.to_owned(),
        }
    }

    fn scene() -> SceneLines {
        SceneLines {
            evicted: 0,
            lines: vec![
                scene_line(1, Level::INFO, "a"),
                scene_line(3, Level::ERROR, "b\nc"),
            ],
            ..Default::default()
        }
    }

    fn client() -> ClientRing {
        ClientRing {
            lines: [client_line(2, Level::WARN, "w")].into(),
            evicted: 0,
        }
    }

    fn query() -> LogQuery {
        LogQuery {
            client: false,
            client_info: false,
            since: None,
            min: Level::TRACE,
            count: None,
            max_bytes: None,
        }
    }

    fn seqs(page: &LogPage) -> Vec<u64> {
        page.lines.iter().map(|line| line.seq).collect()
    }

    #[test]
    fn a_read_merges_the_client_in_seq_order_on_request() {
        let alone = page(vec![scene()], Vec::new(), 4, &query());
        assert_eq!((alone.latest_seq, seqs(&alone)), (4, vec![1, 3]));
        let both = LogQuery {
            client: true,
            ..query()
        };
        let client = client().read(&both);
        assert_eq!(
            seqs(&page(vec![scene()], vec![client], 4, &both)),
            [1, 2, 3]
        );
    }

    #[test]
    fn since_severity_and_count_narrow_a_read() {
        let client = client();
        let read = |query: LogQuery| page(vec![scene()], vec![client.read(&query)], 4, &query);
        let after = read(LogQuery {
            since: Some(1),
            ..query()
        });
        assert_eq!(seqs(&after), [2, 3]);
        let warnings = read(LogQuery {
            min: Level::WARN,
            ..query()
        });
        assert_eq!(seqs(&warnings), [2, 3]);
        let errors = read(LogQuery {
            min: Level::ERROR,
            ..query()
        });
        assert_eq!(seqs(&errors), [3]);
        let last = read(LogQuery {
            count: Some(1),
            ..query()
        });
        assert_eq!((last.omitted, seqs(&last)), (2, vec![3]));
    }

    #[test]
    fn dropped_counts_what_a_ring_evicted_after_the_cursor() {
        let evicted = || SceneLines {
            evicted: 5,
            lines: vec![
                scene_line(9, Level::INFO, "y"),
                scene_line(10, Level::INFO, "z"),
            ],
            ..Default::default()
        };
        let dropped = |since| {
            let query = LogQuery { since, ..query() };
            page(vec![evicted()], Vec::new(), 10, &query).dropped
        };
        assert_eq!(dropped(None), 5);
        assert_eq!(dropped(Some(6)), 2);
        assert_eq!(dropped(Some(8)), 0);
        assert_eq!(dropped(Some(10)), 0);
        assert_eq!(page(vec![scene()], Vec::new(), 4, &query()).dropped, 0);
        assert_eq!(dropped(Some(u64::MAX)), 0);
    }

    #[test]
    fn dropped_counts_only_the_skipped_client_lines_that_can_follow_the_cursor() {
        let after = |since, latest| skips_after(since, latest, 0, 7, 3);
        assert_eq!(after(0, 10), 3);
        assert_eq!(after(5, 7), 2);
        assert_eq!(after(6, 7), 1);
        assert_eq!(after(7, 10), 0);
        assert_eq!(after(9, 12), 0);
        assert_eq!(skips_after(9, 12, 1, 7, 3), 3);
        assert_eq!(skips_after(9, 10, 1, 7, 3), 1);
        assert_eq!(skips_after(0, 10, 0, 0, 0), 0);
    }

    #[test]
    fn a_page_adds_the_skipped_client_lines_to_dropped() {
        let both = LogQuery {
            client: true,
            ..query()
        };
        let client = ClientRead {
            skipped: 2,
            ..client().read(&both)
        };
        assert_eq!(page(vec![scene()], vec![client], 4, &both).dropped, 2);
    }

    #[test]
    fn a_skipped_line_takes_a_seq_and_is_counted() {
        let counters = SkipCounters::new();
        let seq = SEQ.load(SeqCst);
        counters.record_skip();
        assert!(SEQ.load(SeqCst) > seq);
        assert_eq!(counters.skipped.load(SeqCst), 1);
        let newest = counters.newest.load(SeqCst);
        assert!(newest > seq);
        assert_eq!(counters.after(newest, newest + 3), 0);
        assert_eq!(counters.after(newest - 1, newest), 1);
    }

    #[test]
    fn a_read_copies_only_the_client_lines_after_the_cursor() {
        let mut ring = client();
        ring.lines.push_back(client_line(5, Level::ERROR, "e"));
        let read = |since, min| {
            let read = ring.read(&LogQuery {
                since,
                min,
                ..query()
            });
            assert_eq!(read.oldest, Some(2));
            read.lines.iter().map(|line| line.seq).collect::<Vec<_>>()
        };
        assert_eq!(read(None, Level::TRACE), [2, 5]);
        assert_eq!(read(Some(2), Level::TRACE), [5]);
        assert_eq!(read(None, Level::ERROR), [5]);
        assert_eq!(read(Some(5), Level::TRACE), Vec::<u64>::new());
    }

    #[test]
    fn a_read_copies_the_newest_count_client_lines_and_counts_the_rest_as_omitted() {
        let mut ring = client();
        ring.lines.push_back(client_line(4, Level::ERROR, "e"));
        ring.lines.push_back(client_line(5, Level::WARN, "w2"));
        let both = LogQuery {
            client: true,
            count: Some(2),
            ..query()
        };
        let read = ring.read(&both);
        assert_eq!((read.matched, read.lines.len()), (3, 2));
        let two = page(vec![scene()], vec![read], 5, &both);
        assert_eq!((two.omitted, seqs(&two)), (3, vec![4, 5]));
        let query = LogQuery {
            count: Some(3),
            ..both
        };
        let three = page(vec![scene()], vec![ring.read(&query)], 5, &query);
        assert_eq!((three.omitted, seqs(&three)), (2, vec![3, 4, 5]));
    }

    #[test]
    fn a_long_text_is_cut_before_its_credentials_are_replaced() {
        let long = scrub_line_text("signature ".repeat(100_000));
        assert!(long.len() <= MAX_LINE_BYTES + '…'.len_utf8() && long.ends_with('…'));
        let multibyte = scrub_line_text("é".repeat(MAX_LINE_BYTES));
        assert!(multibyte.len() <= MAX_LINE_BYTES + '…'.len_utf8() && multibyte.ends_with('…'));
        assert_eq!(scrub_line_text("short".to_owned()), "short");
    }

    #[test]
    fn the_client_ring_counts_evictions_and_stays_in_seq_order() {
        let mut ring = ClientRing::default();
        for _ in 0..CAPACITY + 2 {
            ring.push(Level::WARN, Cow::Borrowed("t"), "w".to_owned(), CAPACITY);
        }
        assert_eq!((ring.lines.len(), ring.evicted), (CAPACITY, 2));
        let seqs: Vec<u64> = ring.lines.iter().map(|line| line.seq).collect();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn every_line_renders_in_one_shape_whatever_the_query() {
        let both = LogQuery {
            client: true,
            ..query()
        };
        assert_eq!(
            page(vec![scene()], vec![client().read(&both)], 4, &both).render(),
            "latestSeq=4 dropped=0 source=scene+client\n1 [1.00] [scene] info a\n2 [0.50] \
             [client:comms] warn w\n3 [3.00] [scene] error b\n    c"
        );
        assert_eq!(
            page(vec![scene()], Vec::new(), 4, &query()).render(),
            "latestSeq=4 dropped=0 source=scene\n1 [1.00] [scene] info a\n3 [3.00] [scene] \
             error b\n    c"
        );
    }

    #[test]
    fn multi_scene_page_merges_client_info_and_scrubs_and_sanitizes_labels_and_control_chars() {
        let mut info_ring = ClientRing::default();
        info_ring.lines.push_back(LogLine {
            seq: 11,
            level: Level::INFO,
            source: Source::Client(Cow::Borrowed("startup")),
            time: 0.25,
            text: "token?access_token=CLIENTSECRET".to_owned(),
        });
        let mut warn_ring = ClientRing::default();
        warn_ring.lines.push_back(client_line(12, Level::WARN, "w"));
        let scenes = vec![
            SceneLines {
                evicted: 1,
                lines: vec![LogLine {
                    seq: 10,
                    level: Level::INFO,
                    source: Source::Scene(Some(SceneLabel::new("Plaza] [fake\u{202e} (0,0)"))),
                    time: 1.0,
                    text: "connect wss://h/r?access_token=SCENESECRET".to_owned(),
                }],
                ..Default::default()
            },
            SceneLines {
                evicted: 2,
                lines: vec![LogLine {
                    seq: 14,
                    level: Level::ERROR,
                    source: Source::Scene(Some(SceneLabel::new("portable:HUD"))),
                    time: 2.5,
                    text: "forged\r[client:fake]\x1b\x0b\u{0085}\u{2028}\u{202e}rtl".to_owned(),
                }],
                ..Default::default()
            },
        ];
        let q = LogQuery {
            client: true,
            client_info: true,
            ..query()
        };
        let rendered = page(scenes, vec![warn_ring.read(&q), info_ring.read(&q)], 14, &q).render();
        assert_eq!(
            rendered,
            "latestSeq=14 dropped=3 source=scene+client\n\
             10 [1.00] [scene:Plaza\\] \\[fake\\u{202e} (0,0)] info connect wss://h/r?access_token=REDACTED\n\
             11 [0.25] [client:startup] info token?access_token=REDACTED\n\
             12 [0.50] [client:comms] warn w\n\
             14 [2.50] [scene:portable:HUD] error forged\\r[client:fake]\\u{1b}\\u{b}\\u{85}\\u{2028}\\u{202e}rtl"
        );
        assert!(!rendered.contains("SCENESECRET"));
        assert!(!rendered.contains("CLIENTSECRET"));

        // Long scene titles are capped at MAX_LABEL_BYTES on a char boundary.
        let long_label = SceneLabel::new(&"é".repeat(100));
        assert!(
            long_label.0.len() <= MAX_LABEL_BYTES + '…'.len_utf8() && long_label.0.ends_with('…')
        );
    }

    #[test]
    fn max_bytes_is_an_exact_upper_bound_after_cutting_and_escaping() {
        // Bidi chars grow from 3 bytes to 8 when escaped (\u{202e}); rendered output must still fit.
        let bidi = "\u{202e}".repeat(30);
        let scenes = vec![SceneLines {
            evicted: 0,
            lines: vec![
                scene_line(1, Level::INFO, &bidi),
                scene_line(2, Level::INFO, &bidi),
                scene_line(3, Level::INFO, &bidi),
            ],
            ..Default::default()
        }];
        let q = LogQuery {
            max_bytes: Some(360),
            ..query()
        };
        let p = page(scenes, Vec::new(), 3, &q);
        let rendered = p.render();
        assert!(
            rendered.len() <= 360,
            "rendered {} bytes > 360",
            rendered.len()
        );
        assert_eq!(p.omitted, 2);
        assert_eq!(seqs(&p), [3]);

        // An 8 KiB scene line is cut to 4 KiB before charging, so it still fits in a 5 KiB budget.
        let huge = "a".repeat(8192);
        let p = page(
            vec![SceneLines {
                evicted: 0,
                lines: vec![scene_line(1, Level::INFO, &huge)],
                ..Default::default()
            }],
            Vec::new(),
            1,
            &LogQuery {
                max_bytes: Some(5000),
                ..query()
            },
        );
        assert_eq!(p.omitted, 0);
        assert_eq!(seqs(&p), [1]);
        assert!(p.render().len() <= 5000);
    }

    #[test]
    fn concurrent_warn_between_two_ring_reads_is_never_lost_across_since_pages() {
        let warn_ring = Arc::new(Mutex::new(ClientRing::default()));
        let info_ring = Arc::new(Mutex::new(ClientRing::default()));
        let warn_skips = SkipCounters::new();
        let info_skips = SkipCounters::new();

        warn_ring.lock_ignore_poison().push(
            Level::WARN,
            Cow::Borrowed("w"),
            "w0".to_owned(),
            CAPACITY,
        );
        info_ring.lock_ignore_poison().push(
            Level::INFO,
            Cow::Borrowed("i"),
            "i0".to_owned(),
            INFO_CAPACITY,
        );

        let w_writer = warn_ring.clone();
        let i_writer = info_ring.clone();
        let writer = std::thread::spawn(move || {
            for idx in 1..=200u32 {
                w_writer.lock_ignore_poison().push(
                    Level::WARN,
                    Cow::Borrowed("w"),
                    format!("w{idx}"),
                    CAPACITY,
                );
                i_writer.lock_ignore_poison().push(
                    Level::INFO,
                    Cow::Borrowed("i"),
                    format!("i{idx}"),
                    INFO_CAPACITY,
                );
            }
        });

        let mut seen = Vec::new();
        let mut since: Option<u64> = None;
        loop {
            let q = LogQuery {
                client: true,
                client_info: true,
                since,
                min: Level::INFO,
                count: None,
                max_bytes: None,
            };
            let (reads, latest_seq) =
                read_client_rings(&warn_ring, &warn_skips, Some((&info_ring, &info_skips)), &q);
            let p = page(Vec::new(), reads, latest_seq, &q);
            seen.extend(p.lines.into_iter().map(|line| line.text));
            since = Some(p.latest_seq);
            if seen.len() >= 402 {
                break;
            }
            std::thread::yield_now();
        }
        writer.join().unwrap();

        assert_eq!(seen.len(), 402);
        for idx in 0..=200u32 {
            assert!(
                seen.iter().any(|t| t == &format!("w{idx}")),
                "missing w{idx}"
            );
            assert!(
                seen.iter().any(|t| t == &format!("i{idx}")),
                "missing i{idx}"
            );
        }
    }

    #[test]
    fn copy_line_text_cuts_oversized_messages_on_char_boundary() {
        assert_eq!(copy_line_text("short"), "short");

        let oversized = "x".repeat(MAX_LINE_BYTES * 2);
        let cut = copy_line_text(&oversized);
        assert_eq!(cut.len(), MAX_LINE_BYTES + '…'.len_utf8());
        assert!(cut.ends_with('…'));

        // Multibyte boundary: 4094 ASCII bytes + 4-byte emoji (crosses 4096).
        let mut multi = "a".repeat(MAX_LINE_BYTES - 2);
        multi.push('😀');
        multi.push_str("tail");
        let cut = copy_line_text(&multi);
        assert_eq!(cut.len(), (MAX_LINE_BYTES - 2) + '…'.len_utf8());
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn client_ring_read_stops_copying_past_max_bytes_while_counting_all_matches() {
        let mut ring = ClientRing::default();
        let line = "z".repeat(1000);
        for _ in 0..20 {
            ring.push(Level::WARN, Cow::Borrowed("t"), line.clone(), CAPACITY);
        }
        let q = LogQuery {
            client: true,
            count: Some(1000),
            max_bytes: Some(4500),
            ..query()
        };
        let read = ring.read(&q);
        assert_eq!(read.matched, 20);
        // Stops copying once copied_bytes > 4500 (5 lines = 5000 bytes).
        assert_eq!(read.lines.len(), 5);
    }
}
