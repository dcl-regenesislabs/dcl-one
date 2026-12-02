//! A desktop run's crash marker, beside its log: created with the log, stamped with the session's
//! common fields as JSON while the session changes, and removed on a graceful exit. One left
//! behind names a crashed run's log and the session it crashed in, which the next run reports
//! (`system_ui::crash_report`).

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use bevy::{prelude::*, tasks::IoTaskPool};
use common::sync::MutexExt;
use uuid::Uuid;

use crate::{crash::snapshot_since, data_definition::SegmentEventCommonExplorerFields};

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
pub enum MarkedSession {
    Fields(Box<SegmentEventCommonExplorerFields>),
    Id(String),
}

/// The session a crashed run's marker holds, if it holds one. The marker is consumed either way,
/// with any stamp left staged: one whose log cannot be read must not be found again on every run.
pub fn take_marker(log: &Path) -> Option<MarkedSession> {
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

/// The last stamp failed to reach the file: the next frame writes it again.
static RESTAMP: AtomicBool = AtomicBool::new(false);

/// Names this run's crash marker, which [`stamp_marker`] keeps stamped with the session.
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
/// the last stamp, the newest stamp last. A stamp that fails is written again.
pub(crate) fn stamp_marker(mut seen: Local<u64>, mut marked: Local<(String, u64)>) {
    let restamp = RESTAMP.swap(false, Ordering::Relaxed);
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
        .spawn(async move {
            let mut marker = MARKER.lock_ignore_poison();
            if stamp <= marker.written {
                return;
            }
            let Some(path) = &marker.path else {
                return;
            };
            let staged = staged_of(path);
            match std::fs::write(&staged, json).and_then(|()| std::fs::rename(&staged, path)) {
                Ok(()) => marker.written = stamp,
                Err(e) => {
                    let _ = std::fs::remove_file(&staged);
                    RESTAMP.store(true, Ordering::Relaxed);
                    warn!("failed to stamp the crash marker {}: {e}", path.display());
                }
            }
        })
        .detach();
}
