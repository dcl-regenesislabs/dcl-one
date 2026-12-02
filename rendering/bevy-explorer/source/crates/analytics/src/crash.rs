//! A crash report the host can post once the engine no longer can: the engine keeps what an
//! Explorer Error batch needs in a static snapshot, with the last log lines (`RecentLogLayer`),
//! and [`crash_batch`] builds the request from them. On the web the page thread holds a wasm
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
    tracing::{Event, Subscriber},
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

/// The most log text kept for a crash report; [`crash_batch`] sends the newest lines that fit.
const RECENT_LOG_BYTES: usize = 24 * 1024;

/// The longest line kept, so that one line cannot push out all the others.
const MAX_LINE_BYTES: usize = RECENT_LOG_BYTES / 8;

/// The last log lines, at most [`RECENT_LOG_BYTES`] of them, and their total length.
static RECENT_LOG: Mutex<(VecDeque<String>, usize)> = Mutex::new((VecDeque::new(), 0));

/// Keeps the last log lines for a crash report, credentials removed; the web build installs it
/// (`src/web.rs`). A line logged while another thread holds them is dropped rather than waited
/// for.
pub struct RecentLogLayer;

impl<S: Subscriber> Layer<S> for RecentLogLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let text = event_text(event);
        let line = format!(
            "{} {}: {}",
            event.metadata().level(),
            text.category,
            text.line()
        );
        let mut line = credentials(&line).into_owned();
        truncate(&mut line, MAX_LINE_BYTES);
        if let Some(mut kept) = RECENT_LOG.try_lock_ignore_poison() {
            keep_line(&mut kept, line);
        }
    }
}

fn keep_line((lines, bytes): &mut (VecDeque<String>, usize), line: String) {
    *bytes += line.len() + 1;
    lines.push_back(line);
    while *bytes > RECENT_LOG_BYTES {
        let Some(oldest) = lines.pop_front() else {
            break;
        };
        *bytes -= oldest.len() + 1;
    }
}

/// The kept log lines, oldest first; none while a thread holds them.
fn recent_log() -> Vec<String> {
    RECENT_LOG
        .try_lock_ignore_poison()
        .map(|kept| kept.0.iter().cloned().collect())
        .unwrap_or_default()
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
    let lines = recent_log();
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
fn escaped_len(text: &str) -> usize {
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
        let quoted = format!("ERROR wgpu: \"{}\"\n", "\\\"".repeat(2000));
        {
            let mut kept = RECENT_LOG.lock_ignore_poison();
            for _ in 0..4 {
                keep_line(&mut kept, quoted.clone());
            }
            keep_line(&mut kept, "ERROR wgpu: lost".into());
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
    }

    // The kept lines stay under the budget, dropping the oldest first.
    #[test]
    fn recent_log_keeps_the_newest_lines_within_its_budget() {
        let mut kept = (VecDeque::new(), 0);
        let line = "x".repeat(RECENT_LOG_BYTES / 3);
        for n in 0..5 {
            keep_line(&mut kept, format!("{n}{line}"));
        }
        assert!(kept.1 <= RECENT_LOG_BYTES);
        assert_eq!(kept.1, kept.0.iter().map(|l| l.len() + 1).sum::<usize>());
        let first: Vec<char> = kept.0.iter().filter_map(|l| l.chars().next()).collect();
        assert_eq!(first, ['3', '4']);
    }
}
