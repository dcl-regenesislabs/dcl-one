//! A desktop run's crash marker, beside its log: created with the log, stamped with the session's
//! common fields as JSON while the session changes, and removed on a graceful exit. One left
//! behind names a crashed run's log and the session it crashed in, which the next run reports to
//! Segment as an Explorer Error at startup ([`CrashMarkerPlugin`]), so a run that crashes while
//! loading still reports the one before it.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        Mutex,
    },
};

use bevy::{prelude::*, tasks::IoTaskPool};
use common::sync::MutexExt;
use uuid::Uuid;

use crate::{
    crash::{escaped_len, snapshot_since},
    data_definition::{SegmentEvent, SegmentEventCommonExplorerFields, SegmentEventExplorerError},
    private_text::log_tail,
    segment_system::{
        SegmentConfig, SegmentMetricTimer, SegmentMetricsEvents, SEGMENT_EVENT_SIZE_LIMIT_BYTES,
    },
};

/// Keeps this run's crash marker stamped, and reports a crashed run's log, when there is one.
pub struct CrashMarkerPlugin {
    pub crashed_log: Option<PathBuf>,
}

impl Plugin for CrashMarkerPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, stamp_marker);
        if let Some(log) = &self.crashed_log {
            app.insert_resource(CrashedLog(log.clone()))
                .add_systems(Startup, report_crash);
        }
    }
}

#[derive(Resource)]
struct CrashedLog(PathBuf);

/// The most of the item a crashed run's log can take, leaving room for the common fields.
const REPORT_LOG_BYTES: usize = SEGMENT_EVENT_SIZE_LIMIT_BYTES - 6 * 1024;

fn report_crash(
    log: Res<CrashedLog>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    mut timer: ResMut<SegmentMetricTimer>,
    config: Res<SegmentConfig>,
) {
    let Some((error, common)) = crash_report(&log.0, config.common()) else {
        return;
    };
    metrics.add_event(SegmentEvent::ExplorerError(error), &common);
    // the marker is gone: send now, before this run can crash too
    timer.send_soon();
    info!("crash report queued");
}

/// The report for a crashed run's log: its newest whole lines that fit the item, scrubbed, as the
/// error, under the run's own session when its marker says which, else `common`'s.
fn crash_report(
    log: &Path,
    common: &SegmentEventCommonExplorerFields,
) -> Option<(SegmentEventExplorerError, SegmentEventCommonExplorerFields)> {
    let session = take_marker(log);
    let Some(tail) = log_tail(log, REPORT_LOG_BYTES as u64) else {
        warn!("failed to read log for crash report");
        return None;
    };
    // newest first, while their escaped text fits
    let mut room = REPORT_LOG_BYTES;
    let lines: Vec<&str> = tail.lines().collect();
    let mut first = lines.len();
    while first > 0 {
        let cost = escaped_len(lines[first - 1]) + escaped_len("\n");
        if cost > room {
            break;
        }
        room -= cost;
        first -= 1;
    }
    let mut error_message = String::new();
    for line in &lines[first..] {
        error_message.push_str(line);
        error_message.push('\n');
    }
    let common = match session {
        Some(MarkedSession::Fields(fields)) => *fields,
        Some(MarkedSession::Id(session_id)) => SegmentEventCommonExplorerFields {
            session_id,
            ..common.clone()
        },
        None => common.clone(),
    };
    Some((
        SegmentEventExplorerError {
            error_type: "Crash".to_owned(),
            error_message,
            error_stack: String::default(),
        },
        common,
    ))
}

/// A run's crash marker, beside its log.
pub fn marker_of(log: &Path) -> PathBuf {
    let mut marker = log.as_os_str().to_owned();
    marker.push(".touch");
    PathBuf::from(marker)
}

/// Where a stamp is written whole before it is renamed over the marker.
fn staged_of(marker: &Path) -> PathBuf {
    marker.with_extension("touch.tmp")
}

/// The log of an earlier run that left its marker behind; this run's own marker is not a crash.
pub fn crashed_log(log_dir: &Path, own_log: &Path) -> Option<PathBuf> {
    let own_marker = marker_of(own_log);
    std::fs::read_dir(log_dir)
        .ok()?
        .filter_map(|f| f.ok())
        .map(|f| f.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "touch") && *path != own_marker)
        .map(|marker| marker.with_extension(""))
}

/// What a crashed run's marker says of its session: the session's fields as the run last stamped
/// them, or only its id (main.rs writes it before the session has fields).
enum MarkedSession {
    Fields(Box<SegmentEventCommonExplorerFields>),
    Id(String),
}

/// The session a crashed run's marker holds, if it holds one. The marker is consumed either way,
/// with any stamp left staged: one whose log cannot be read must not be found again on every run.
fn take_marker(log: &Path) -> Option<MarkedSession> {
    let marker = marker_of(log);
    let session = std::fs::read_to_string(&marker)
        .ok()
        .and_then(|text| marked_session(text.trim()));
    for file in [&marker, &staged_of(&marker)] {
        if let Err(e) = std::fs::remove_file(file) {
            if e.kind() != ErrorKind::NotFound {
                warn!("failed to remove the crash marker {}: {e}", file.display());
            }
        }
    }
    session
}

/// A marker's session: its fields, or only their session id when another version wrote fields
/// this one cannot read, or the bare id main.rs writes first.
fn marked_session(text: &str) -> Option<MarkedSession> {
    if let Ok(fields) = serde_json::from_str::<serde_json::Value>(text) {
        let session_id = fields.get("session_id").and_then(|id| id.as_str());
        let session_id = session_id.map(str::to_owned);
        return match serde_json::from_value(fields) {
            Ok(fields) => Some(MarkedSession::Fields(Box::new(fields))),
            Err(_) => session_id.map(MarkedSession::Id),
        };
    }
    Uuid::parse_str(text)
        .is_ok()
        .then(|| MarkedSession::Id(text.to_owned()))
}

/// This run's crash marker, while it may be written: [`close_session_marker`] ends that.
struct Marker {
    path: Option<PathBuf>,
    /// the newest stamp that reached the file; an older one finishing late is dropped
    written: u64,
}

static MARKER: Mutex<Marker> = Mutex::new(Marker {
    path: None,
    written: 0,
});

/// The stamps in a row that failed to reach the file; while under [`MAX_STAMP_FAILURES`] the next
/// frame writes the last one again.
static STAMP_FAILURES: AtomicU32 = AtomicU32::new(0);

/// The failed stamps after which the marker keeps what it holds until the session changes again.
const MAX_STAMP_FAILURES: u32 = 3;

/// Names this run's crash marker, which [`CrashMarkerPlugin`] keeps stamped with the session.
pub fn set_session_marker(marker: PathBuf) {
    MARKER.lock_ignore_poison().path = Some(marker);
}

/// Removes this run's crash marker on a graceful exit; a stamp still in flight finds it closed.
pub fn close_session_marker() {
    let mut marker = MARKER.lock_ignore_poison();
    if let Some(path) = marker.path.take() {
        let _ = std::fs::remove_file(staged_of(&path));
        let _ = std::fs::remove_file(path);
    }
}

/// Stamps the marker with the session's common fields from the crash snapshot when they change,
/// off the frame: written whole beside the marker and renamed over it, so a crash mid-write keeps
/// the last stamp, the newest stamp last. A stamp that fails is written again, a few times.
fn stamp_marker(mut seen: Local<u64>, mut marked: Local<(String, u64)>, mut retried: Local<u32>) {
    // one retry for each failure, until there have been too many
    let failures = STAMP_FAILURES.load(Ordering::Relaxed);
    let restamp = failures > 0
        && failures < MAX_STAMP_FAILURES
        && failures != *retried
        && !marked.0.is_empty();
    *retried = if restamp {
        failures
    } else {
        failures.min(*retried)
    };
    let json = match snapshot_since(*seen) {
        Some((generation, snapshot)) => {
            *seen = generation;
            let Ok(json) = serde_json::to_string(&snapshot.common) else {
                return;
            };
            json
        }
        None if restamp => marked.0.clone(),
        None => return,
    };
    if marked.0 == json && !restamp {
        return;
    }
    marked.1 += 1;
    let stamp = marked.1;
    marked.0 = json.clone();
    IoTaskPool::get()
        .spawn(async move { write_stamp(stamp, &json) })
        .detach();
}

/// Writes stamp number `stamp`, unless a newer one is already written or the marker is closed. A
/// failure is warned once in a row, and leaves the marker as it was.
fn write_stamp(stamp: u64, json: &str) {
    let mut marker = MARKER.lock_ignore_poison();
    if stamp <= marker.written {
        return;
    }
    let Some(path) = &marker.path else {
        return;
    };
    let staged = staged_of(path);
    match std::fs::write(&staged, json).and_then(|()| std::fs::rename(&staged, path)) {
        Ok(()) => {
            marker.written = stamp;
            STAMP_FAILURES.store(0, Ordering::Relaxed);
        }
        Err(e) => {
            let _ = std::fs::remove_file(&staged);
            if STAMP_FAILURES.fetch_add(1, Ordering::Relaxed) == 0 {
                warn!("failed to stamp the crash marker {}: {e}", path.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Run A crashed, its marker still there with its session id; this run B has its own marker and
    // no crash: A's log is reported under A's session and A's marker consumed, while B's marker is
    // never taken for a crash. Run D's marker holds its stamped fields, and its report carries
    // them, not B's; run E's, written by a version with other fields, still gives its session id.
    // A marker that holds no session, or whose log cannot be read, is consumed too, so it is not
    // found again on every run. A long log is cut to whole lines that fit, scrubbed.
    #[test]
    fn an_earlier_crash_is_reported_under_its_own_session_and_its_marker_consumed() {
        let dir = std::env::temp_dir().join(format!("crash_report_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.log");
        let session_a = Uuid::new_v4().to_string();
        std::fs::write(&a, "a panicked").unwrap();
        std::fs::write(marker_of(&a), format!("{session_a}\n")).unwrap();
        let b = dir.join("b.log");
        std::fs::write(&b, "").unwrap();
        std::fs::write(marker_of(&b), "").unwrap();

        assert_eq!(crashed_log(&dir, &b), Some(a.clone()));
        let common = SegmentEventCommonExplorerFields::new("session-b".into(), "1.0".into(), None);
        let (error, under) = crash_report(&a, &common).unwrap();
        assert_eq!(under.session_id, session_a);
        assert_eq!(error.error_type, "Crash");
        assert_eq!(error.error_message, "a panicked\n");
        assert_eq!(crashed_log(&dir, &b), None);

        let c = dir.join("c.log");
        std::fs::write(&c, "c panicked").unwrap();
        std::fs::write(marker_of(&c), "not a session").unwrap();
        let (_, under) = crash_report(&c, &common).unwrap();
        assert_eq!(under.session_id, "session-b");
        assert_eq!(crashed_log(&dir, &b), None);

        let d = dir.join("d.log");
        std::fs::write(&d, "d panicked").unwrap();
        let mut crashed =
            SegmentEventCommonExplorerFields::new("session-d".into(), "0.9".into(), None);
        crashed.dcl_eth_address = "0xd".into();
        crashed.realm = "realm-d".into();
        crashed.position = "1,2".into();
        std::fs::write(marker_of(&d), serde_json::to_string(&crashed).unwrap()).unwrap();
        let (_, under) = crash_report(&d, &common).unwrap();
        assert_eq!(under.session_id, "session-d");
        assert_eq!(under.dcl_eth_address, "0xd");
        assert_eq!(under.realm, "realm-d");
        assert_eq!(under.position, "1,2");
        assert_eq!(under.renderer_version, "0.9");
        assert_eq!(crashed_log(&dir, &b), None);

        let e = dir.join("e.log");
        std::fs::write(&e, "e panicked").unwrap();
        std::fs::write(marker_of(&e), r#"{"session_id":"session-e","realm":"r"}"#).unwrap();
        let (_, under) = crash_report(&e, &common).unwrap();
        assert_eq!(under.session_id, "session-e");
        assert_eq!(under.realm, common.realm);
        assert_eq!(crashed_log(&dir, &b), None);

        let f = dir.join("f.log");
        let quoted = format!("{}\n", "\"".repeat(1000));
        std::fs::write(
            &f,
            format!("{}signature=\"0xsig\" last\n", quoted.repeat(40)),
        )
        .unwrap();
        let (error, _) = crash_report(&f, &common).unwrap();
        assert!(escaped_len(&error.error_message) <= REPORT_LOG_BYTES);
        assert!(error
            .error_message
            .ends_with("signature=\"REDACTED\" last\n"));

        let gone = dir.join("gone.log");
        std::fs::write(marker_of(&gone), "").unwrap();
        assert!(crash_report(&gone, &common).is_none());
        assert_eq!(crashed_log(&dir, &b), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // One static for the whole test binary: this is the only test that touches it. A newer stamp
    // wins over an older one that finishes late; a stamp that cannot be written leaves the marker
    // as it was and counts a failure; after close no stamp creates the marker again, and nothing
    // staged is left.
    #[test]
    fn stamps_keep_the_newest_and_stop_at_close() {
        let dir = std::env::temp_dir().join(format!("crash_marker_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let marker = marker_of(&dir.join("run.log"));
        set_session_marker(marker.clone());

        write_stamp(2, "two");
        write_stamp(1, "one");
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "two");

        let gone = dir.join("missing").join("run.log.touch");
        MARKER.lock_ignore_poison().path = Some(gone.clone());
        write_stamp(3, "three");
        assert!(!gone.exists());
        assert_eq!(STAMP_FAILURES.load(Ordering::Relaxed), 1);
        assert_eq!(MARKER.lock_ignore_poison().written, 2);

        MARKER.lock_ignore_poison().path = Some(marker.clone());
        write_stamp(3, "three");
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "three");
        assert_eq!(STAMP_FAILURES.load(Ordering::Relaxed), 0);

        std::fs::write(staged_of(&marker), "left").unwrap();
        close_session_marker();
        write_stamp(4, "four");
        assert!(!marker.exists());
        assert!(!staged_of(&marker).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
