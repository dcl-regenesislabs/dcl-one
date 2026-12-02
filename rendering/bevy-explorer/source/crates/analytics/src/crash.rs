//! A crash report the host can post once the engine no longer can: the engine keeps what an
//! Explorer Error batch needs in a static snapshot, with the last log lines ([`RecentLogLayer`]),
//! and [`crash_batch`] builds the request from them. On the web the page thread holds a wasm
//! instance on the shared memory, so `src/web.rs` exposes it to boot.js's crash watchdog there.
//! The trapped engine worker may hold any lock, so both are only ever `try_lock`ed on that path.
//!
//! On desktop the same snapshot stamps the session onto the run's crash marker, which the next
//! run reports from (`system_ui::crash_report`), and onto its Sentry reports
//! ([`crate::crash_sentry`]).

use common::sync::MutexExt;
use std::{collections::VecDeque, fmt::Write as _, sync::Mutex};

use bevy::log::{
    tracing::{
        field::{Field, Visit},
        Event, Subscriber,
    },
    tracing_subscriber::{layer::Context, Layer},
};
use perf_output::scrub::credentials;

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
    segment_system::{batch_body, SegmentConfig, SEGMENT_BATCH_URL},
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

/// This run's crash marker (desktop): it holds the session's common fields as JSON, so a crash
/// is reported with the session it happened in.
#[cfg(not(target_arch = "wasm32"))]
static SESSION_MARKER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Names this run's crash marker, which [`refresh_crash_snapshot`] keeps stamped with the session.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_session_marker(marker: std::path::PathBuf) {
    let _ = SESSION_MARKER.set(marker);
}

pub fn refresh_crash_snapshot(
    config: Res<SegmentConfig>,
    app_config: Res<AppConfig>,
    flags: Res<FeatureFlags>,
    settings: Res<Settings>,
    #[cfg(not(target_arch = "wasm32"))] mut marked: Local<String>,
) {
    if !config.is_changed()
        && !app_config.is_changed()
        && !flags.is_changed()
        && !settings.is_changed()
    {
        return;
    }
    let snapshot = Snapshot {
        user_id: config.user_id().to_owned(),
        write_key: config.write_key().to_owned(),
        consent: app_config.terms_accepted(),
        common: config.common().clone(),
        feature_flags: (flags.source() != FlagsSource::Pending)
            .then(|| (flags.report(), flags.overrides_report())),
        settings: snapshot(&settings),
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::crash_sentry::stamp_session(
            &snapshot.common,
            snapshot.feature_flags.as_ref(),
            &snapshot.settings,
        );
        stamp_marker(&snapshot.common, &mut marked);
    }
    *SNAPSHOT.lock_ignore_poison() = Some(snapshot);
}

/// Writes the session's common fields to the crash marker when they differ from what it holds.
#[cfg(not(target_arch = "wasm32"))]
fn stamp_marker(common: &SegmentEventCommonExplorerFields, marked: &mut String) {
    let Some(marker) = SESSION_MARKER.get() else {
        return;
    };
    let Ok(json) = serde_json::to_string(common) else {
        return;
    };
    if *marked == json {
        return;
    }
    match std::fs::write(marker, &json) {
        Ok(()) => *marked = json,
        Err(e) => warn!("failed to stamp the crash marker {}: {e}", marker.display()),
    }
}

/// The most log text a web crash report carries: the batch item stays under Segment's 32 KB.
const RECENT_LOG_BYTES: usize = 24 * 1024;

/// The last log lines, at most [`RECENT_LOG_BYTES`] of them, and their total length.
static RECENT_LOG: Mutex<(VecDeque<String>, usize)> = Mutex::new((VecDeque::new(), 0));

/// Keeps the last log lines for a web crash report, credentials removed.
pub struct RecentLogLayer;

impl<S: Subscriber> Layer<S> for RecentLogLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        let mut line = format!("{} {}: ", metadata.level(), metadata.target());
        event.record(&mut LineVisitor(&mut line));
        let line = credentials(&line).into_owned();
        keep_line(&mut RECENT_LOG.lock_ignore_poison(), line);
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

/// An event's message, then its other fields as `name=value`.
struct LineVisitor<'a>(&'a mut String);

impl Visit for LineVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.0, " {}={value}", field.name());
        }
    }
}

/// The message, then the log lines after a blank line when there are any.
fn with_log(message: String, log: &str) -> String {
    if log.is_empty() {
        message
    } else {
        format!("{message}\n\n{log}")
    }
}

/// The kept log lines, oldest first; empty while a thread holds them.
fn recent_log() -> String {
    let Some(guard) = RECENT_LOG.try_lock_ignore_poison() else {
        return String::new();
    };
    guard.0.iter().fold(String::new(), |mut log, line| {
        log.push_str(line);
        log.push('\n');
        log
    })
}

/// The Segment request for an Explorer Error, `(url, body)`, with the common fields as the engine
/// last knew them and the last log lines after the message. None before the terms are accepted,
/// or while the engine holds the snapshot.
pub fn crash_batch(message: &str, source: &str) -> Option<(String, String)> {
    let guard = SNAPSHOT.try_lock_ignore_poison()?;
    let snapshot = guard.as_ref().filter(|s| s.consent)?;
    let item = build_segment_event_batch_item(
        snapshot.user_id.clone(),
        &snapshot.common,
        &SegmentEvent::ExplorerError(SegmentEventExplorerError {
            error_type: "Crash".to_owned(),
            error_message: with_log(format!("[{source}] {message}"), &recent_log()),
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
    let item = item.to_string();
    Some((
        SEGMENT_BATCH_URL.to_owned(),
        batch_body(&snapshot.write_key, &[item]),
    ))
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

        keep_line(
            &mut RECENT_LOG.lock_ignore_poison(),
            "ERROR wgpu: lost".into(),
        );
        let (_, body) = crash_batch("panicked at x", "panic").unwrap();
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            body["batch"][0]["properties"]["error_message"],
            "[panic] panicked at x\n\nERROR wgpu: lost\n"
        );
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
