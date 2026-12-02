//! A crash report the host can post once the engine no longer can: the engine keeps what an
//! Explorer Error batch needs in a static snapshot, with the last log lines ([`RecentLogLayer`]),
//! and [`crash_batch`] builds the request from them, scrubbing the lines as it does. On the web the page thread holds a wasm
//! instance on the shared memory, so `src/web.rs` exposes it to boot.js's crash watchdog there.
//! The trapped engine worker may hold any lock, and a blocking wait traps on the page thread, so
//! both are only ever `try_lock`ed.

use common::sync::MutexExt;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use bevy::log::{
    tracing::{Event, Level, Subscriber},
    tracing_subscriber::{layer::Context, Layer},
};
use perf_output::{layer::event_text, scrub::credentials};

use bevy::prelude::*;
use chrono::Utc;
use common::{
    feature_flags::{FeatureFlags, FlagsSource},
    structs::AppConfig,
};

use system_bridge::settings::Settings;

use crate::{
    data_definition::{
        build_segment_event_batch_item, SegmentEvent, SegmentEventCommonExplorerFields,
        SegmentEventExplorerError,
    },
    segment_system::{
        batch_body, SegmentConfig, SEGMENT_BATCH_URL, SEGMENT_EVENT_SIZE_LIMIT_BYTES,
    },
    settings_snapshot::snapshot,
};

struct Snapshot {
    user_id: String,
    write_key: String,
    /// the terms are accepted: nothing goes out otherwise, a crash included
    consent: bool,
    common: SegmentEventCommonExplorerFields,
    /// The session's flags and the launch option's overrides (`common::feature_flags`), so the
    /// session can be run again with them; None until the read settles
    feature_flags: Option<(String, String)>,
    /// The settings that differ from their defaults, as `Settings Snapshot` reports them
    settings: serde_json::Map<String, serde_json::Value>,
}

static SNAPSHOT: Mutex<Option<Snapshot>> = Mutex::new(None);

/// Counts the snapshot's refreshes, so a reader can tell it changed.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The session as the snapshot holds it, for the desktop's crash marker and Sentry reports.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct SessionSnapshot {
    pub common: SegmentEventCommonExplorerFields,
    pub feature_flags: Option<(String, String)>,
    pub settings: serde_json::Map<String, serde_json::Value>,
}

/// The session and the snapshot's generation, when it has changed since generation `seen`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn snapshot_since(seen: u64) -> Option<(u64, SessionSnapshot)> {
    let generation = GENERATION.load(Ordering::Acquire);
    if generation == seen {
        return None;
    }
    let guard = SNAPSHOT.lock_ignore_poison();
    let snapshot = guard.as_ref()?;
    Some((
        generation,
        SessionSnapshot {
            common: snapshot.common.clone(),
            feature_flags: snapshot.feature_flags.clone(),
            settings: snapshot.settings.clone(),
        },
    ))
}

pub fn refresh_crash_snapshot(
    config: Res<SegmentConfig>,
    app_config: Res<AppConfig>,
    flags: Res<FeatureFlags>,
    settings: Res<Settings>,
) {
    if !config.is_changed()
        && !app_config.is_changed()
        && !flags.is_changed()
        && !settings.is_changed()
    {
        return;
    }
    *SNAPSHOT.lock_ignore_poison() = Some(Snapshot {
        user_id: config.user_id().to_owned(),
        write_key: config.write_key().to_owned(),
        consent: app_config.terms_accepted(),
        common: config.common().clone(),
        feature_flags: (flags.source() != FlagsSource::Pending)
            .then(|| (flags.report(), flags.overrides_report())),
        settings: snapshot(&settings),
    });
    GENERATION.fetch_add(1, Ordering::Release);
}

/// The most log text kept for crash reports; [`crash_batch`] sends the newest lines that fit.
const RECENT_LOG_BYTES: usize = 64 * 1024;

/// The longest message or field kept, so that one line cannot push out all the others.
const MAX_LINE_BYTES: usize = 8 * 1024;

/// A log line at info and above, as it was logged: nothing is formatted or scrubbed until a report
/// is built from it.
#[derive(Clone)]
pub(crate) struct LoggedLine {
    /// counts the lines of the run, so a reader can take only the new ones
    pub seq: u64,
    pub level: Level,
    pub category: String,
    pub message: String,
    pub fields: Vec<(&'static str, String)>,
    pub at: chrono::DateTime<Utc>,
}

impl LoggedLine {
    fn len(&self) -> usize {
        self.category.len()
            + self.message.len()
            + self
                .fields
                .iter()
                .map(|(name, value)| name.len() + value.len())
                .sum::<usize>()
    }

    /// The line as the log prints it, credentials not yet removed.
    fn text(&self) -> String {
        let mut line = format!(
            "{} {} {}: {}",
            self.at.format("%H:%M:%S%.3f"),
            self.level,
            self.category,
            self.message
        );
        for (name, value) in &self.fields {
            line.push_str(&format!(" {name}={value}"));
        }
        line
    }
}

/// The last log lines, at most [`RECENT_LOG_BYTES`] of them.
struct Ring {
    lines: VecDeque<LoggedLine>,
    bytes: usize,
    next_seq: u64,
}

static RECENT_LOG: Mutex<Ring> = Mutex::new(Ring {
    lines: VecDeque::new(),
    bytes: 0,
    next_seq: 0,
});

/// Keeps the last log lines at info and above for crash reports: the web build's watchdog report
/// and, on desktop, the breadcrumbs of Sentry's. A line logged while another thread holds them is
/// dropped rather than waited for.
pub struct RecentLogLayer;

impl<S: Subscriber> Layer<S> for RecentLogLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let level = *event.metadata().level();
        if level > Level::INFO {
            return;
        }
        let text = event_text(event);
        let mut message = text.message;
        truncate(&mut message, MAX_LINE_BYTES);
        let fields = text
            .fields
            .into_iter()
            .map(|(name, mut value)| {
                truncate(&mut value, MAX_LINE_BYTES);
                (name, value)
            })
            .collect();
        let line = LoggedLine {
            seq: 0,
            level,
            category: text.category,
            message,
            fields,
            at: Utc::now(),
        };
        if let Some(mut ring) = RECENT_LOG.try_lock_ignore_poison() {
            keep_line(&mut ring, line);
        }
    }
}

fn keep_line(ring: &mut Ring, mut line: LoggedLine) {
    line.seq = ring.next_seq;
    ring.next_seq += 1;
    ring.bytes += line.len();
    ring.lines.push_back(line);
    while ring.bytes > RECENT_LOG_BYTES {
        let Some(oldest) = ring.lines.pop_front() else {
            break;
        };
        ring.bytes -= oldest.len();
    }
}

/// The kept lines after line `after` (all of them for `None`), oldest first; none while a thread
/// holds them.
pub(crate) fn recent_lines(after: Option<u64>) -> Vec<LoggedLine> {
    let Some(ring) = RECENT_LOG.try_lock_ignore_poison() else {
        return Vec::new();
    };
    ring.lines
        .iter()
        .filter(|line| after.is_none_or(|after| line.seq > after))
        .cloned()
        .collect()
}

/// The Segment request for an Explorer Error, `(url, body)`, with the common fields as the engine
/// last knew them and, after the message (cut to [`MAX_MESSAGE_BYTES`]), the newest log lines that
/// keep the item within Segment's size limit. None before the terms are accepted, or while the engine holds the
/// snapshot.
pub fn crash_batch(message: &str, source: &str) -> Option<(String, String)> {
    let guard = SNAPSHOT.try_lock_ignore_poison()?;
    let snapshot = guard.as_ref().filter(|s| s.consent)?;
    let mut message = format!("[{source}] {message}");
    truncate(&mut message, MAX_MESSAGE_BYTES);
    // what the item has room for once it carries the message alone: the newest lines whose
    // escaped text fits there; an item over the limit is refused whole
    let bare = crash_item(snapshot, &message)?;
    let mut room = SEGMENT_EVENT_SIZE_LIMIT_BYTES.saturating_sub(bare.len() + escaped_len("\n\n"));
    let lines: Vec<String> = recent_lines(None)
        .iter()
        .map(|line| credentials(&line.text()).into_owned())
        .collect();
    let mut first = lines.len();
    while first > 0 {
        let cost = escaped_len(&lines[first - 1]) + escaped_len("\n");
        if cost > room {
            break;
        }
        room -= cost;
        first -= 1;
    }
    let item = if first < lines.len() {
        crash_item(snapshot, &with_log(&message, &lines[first..]))
            .filter(|item| item.len() <= SEGMENT_EVENT_SIZE_LIMIT_BYTES)
            .unwrap_or(bare)
    } else {
        bare
    };
    Some((
        SEGMENT_BATCH_URL.to_owned(),
        batch_body(&snapshot.write_key, &[item]),
    ))
}

/// The most of the watchdog's message a crash report carries: its stack has no bound of its own.
const MAX_MESSAGE_BYTES: usize = 8 * 1024;

/// `text` cut to at most `max` bytes, at a character boundary.
fn truncate(text: &mut String, max: usize) {
    if text.len() > max {
        let end = (0..=max)
            .rev()
            .find(|&i| text.is_char_boundary(i))
            .unwrap_or(0);
        text.truncate(end);
    }
}

/// The length of `text` inside a JSON string.
pub(crate) fn escaped_len(text: &str) -> usize {
    serde_json::to_string(text).map_or(text.len(), |json| json.len() - 2)
}

/// The message, then the log lines after a blank line when there are any.
fn with_log(message: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        return message.to_owned();
    }
    let mut text = format!("{message}\n\n");
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// The batch item, as JSON, of an Explorer Error with this message.
fn crash_item(snapshot: &Snapshot, error_message: &str) -> Option<String> {
    let item = build_segment_event_batch_item(
        snapshot.user_id.clone(),
        &snapshot.common,
        &SegmentEvent::ExplorerError(SegmentEventExplorerError {
            error_type: "Crash".to_owned(),
            error_message: error_message.to_owned(),
            error_stack: String::new(),
        }),
        Utc::now(),
        uuid::Uuid::new_v4().to_string(),
    )
    .ok()?;
    let mut item = serde_json::to_value(&item).ok()?;
    if let Some(properties) = item
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        if let Some((flags, overridden)) = &snapshot.feature_flags {
            properties.insert("feature_flags".to_owned(), flags.clone().into());
            properties.insert(
                "feature_flags_override".to_owned(),
                overridden.clone().into(),
            );
        }
        properties.insert(
            "settings_changed".to_owned(),
            snapshot.settings.clone().into(),
        );
    }
    Some(item.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // One static for the whole test binary: this is the only test that touches it, or the log's.
    #[test]
    fn crash_batch_needs_consent_and_carries_the_snapshot() {
        let common = SegmentEventCommonExplorerFields::new("s".into(), "1.0".into(), None);
        let set = |consent, feature_flags, settings| {
            *SNAPSHOT.lock_ignore_poison() = Some(Snapshot {
                user_id: "u".into(),
                write_key: "k".into(),
                consent,
                common: common.clone(),
                feature_flags,
                settings,
            })
        };
        assert!(crash_batch("panicked at x", "panic").is_none());
        set(false, None, Default::default());
        assert!(crash_batch("panicked at x", "panic").is_none());
        set(true, None, Default::default());
        let (url, body) = crash_batch("panicked at x", "panic").unwrap();
        assert_eq!(url, SEGMENT_BATCH_URL);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["writeKey"], "k");
        let item = &body["batch"][0];
        assert_eq!(item["event"], "Explorer Error");
        assert_eq!(item["userId"], "u");
        assert_eq!(item["properties"]["session_id"], "s");
        assert_eq!(item["properties"]["error_type"], "Crash");
        assert_eq!(item["properties"]["error_message"], "[panic] panicked at x");
        assert!(item["timestamp"].is_string());
        assert!(item["properties"].get("feature_flags").is_none());
        assert_eq!(
            item["properties"]["settings_changed"],
            serde_json::json!({})
        );

        let settings = serde_json::json!({ "Fog": "Off" })
            .as_object()
            .unwrap()
            .clone();
        set(
            true,
            Some(("-*,bevy-test".into(), "bevy-test".into())),
            settings,
        );
        let (_, body) = crash_batch("panicked at x", "panic").unwrap();
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        let properties = &body["batch"][0]["properties"];
        assert_eq!(properties["feature_flags"], "-*,bevy-test");
        assert_eq!(properties["feature_flags_override"], "bevy-test");
        assert_eq!(
            properties["settings_changed"],
            serde_json::json!({ "Fog": "Off" })
        );
        assert_eq!(properties["session_id"], "s");

        // the newest lines that fit, though escaping makes their JSON longer than their text
        let quoted = format!("\"{}\"", "\\\"".repeat(2000));
        {
            let mut ring = RECENT_LOG.lock_ignore_poison();
            for _ in 0..4 {
                keep_line(&mut ring, logged(&quoted));
            }
            keep_line(&mut ring, logged("lost"));
        }
        let (_, body) = crash_batch("panicked at x", "panic").unwrap();
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        let item = &body["batch"][0];
        assert!(item.to_string().len() <= SEGMENT_EVENT_SIZE_LIMIT_BYTES);
        let message = item["properties"]["error_message"].as_str().unwrap();
        assert!(message.starts_with("[panic] panicked at x\n\n"));
        assert!(message.ends_with("ERROR wgpu: lost\n"));
        assert!(message.len() < 4 * quoted.len());

        // a message with no bound of its own is cut, and still leaves room for the newest line
        let (_, body) = crash_batch(&"\"".repeat(40_000), "panic").unwrap();
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        let item = &body["batch"][0];
        assert!(item.to_string().len() <= SEGMENT_EVENT_SIZE_LIMIT_BYTES);
        let message = item["properties"]["error_message"].as_str().unwrap();
        assert!(message.ends_with("ERROR wgpu: lost\n"));

        // scrubbed as the report is built
        keep_line(
            &mut RECENT_LOG.lock_ignore_poison(),
            logged(r#"login {"privateKey":"0xkey"}"#),
        );
        let (_, body) = crash_batch("panicked at x", "panic").unwrap();
        assert!(!body.contains("0xkey"));
    }

    fn logged(message: &str) -> LoggedLine {
        LoggedLine {
            seq: 0,
            level: Level::ERROR,
            category: "wgpu".to_owned(),
            message: message.to_owned(),
            fields: Vec::new(),
            at: Utc::now(),
        }
    }

    // The kept lines stay under the budget, dropping the oldest first, and a reader can take only
    // the lines after one it has.
    #[test]
    fn recent_log_keeps_the_newest_lines_within_its_budget() {
        let mut ring = Ring {
            lines: VecDeque::new(),
            bytes: 0,
            next_seq: 0,
        };
        let line = "x".repeat(RECENT_LOG_BYTES / 3);
        for n in 0..5 {
            keep_line(&mut ring, logged(&format!("{n}{line}")));
        }
        assert!(ring.bytes <= RECENT_LOG_BYTES);
        assert_eq!(
            ring.bytes,
            ring.lines.iter().map(LoggedLine::len).sum::<usize>()
        );
        let first: Vec<char> = ring
            .lines
            .iter()
            .filter_map(|l| l.message.chars().next())
            .collect();
        assert_eq!(first, ['3', '4']);
        assert_eq!(ring.lines.back().map(|l| l.seq), Some(4));
    }
}
