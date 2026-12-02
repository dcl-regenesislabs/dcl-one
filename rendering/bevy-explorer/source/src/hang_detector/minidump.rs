//! Minidumps of the whole process, written on Windows only into `hang-dumps` beside the session
//! logs. A run removes the dumps older than [`KEPT_FOR`] when it starts, so an earlier run's
//! dumps outlive its crash report and a second instance's dumps are kept.
//! The dump keeps every thread's stack, handles and unloaded modules, and no heap memory.
//! `MiniDumpWriteDump` runs in this process, so it can deadlock on a loader lock that a suspended
//! thread holds.

use std::{path::PathBuf, time::Duration};

/// Whether this platform writes minidumps.
pub const SUPPORTED: bool = cfg!(windows);

/// How long a dump is kept.
#[cfg_attr(not(windows), allow(dead_code))]
const KEPT_FOR: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// Removes the dumps older than [`KEPT_FOR`].
pub fn remove_old() {
    #[cfg(windows)]
    windows_dumps::remove_old();
}

/// Writes a dump for a stall that reached `threshold`: its path, or why there is none; `None`
/// where minidumps are not written.
#[cfg(windows)]
pub fn write(threshold: Duration) -> Option<Result<PathBuf, String>> {
    Some(windows_dumps::write(threshold))
}

#[cfg(not(windows))]
pub fn write(_threshold: Duration) -> Option<Result<PathBuf, String>> {
    None
}

#[cfg(windows)]
mod windows_dumps {
    use std::{os::windows::io::AsRawHandle, path::PathBuf, time::Duration};

    use bevy::log::warn;
    use windows::Win32::{
        Foundation::HANDLE,
        System::{
            Diagnostics::Debug::{
                MiniDumpWithHandleData, MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules,
                MiniDumpWriteDump, MINIDUMP_TYPE,
            },
            Threading::{GetCurrentProcess, GetCurrentProcessId},
        },
    };

    fn dir() -> Option<PathBuf> {
        platform::project_directories().map(|dirs| dirs.data_local_dir().join("hang-dumps"))
    }

    pub fn remove_old() {
        let Some(dir) = dir() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for path in entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
        {
            let old = std::fs::metadata(&path)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > super::KEPT_FOR);
            if old && path.extension().is_some_and(|ext| ext == "dmp") {
                if let Err(e) = std::fs::remove_file(&path) {
                    warn!("failed to remove an old hang minidump: {e}");
                }
            }
        }
    }

    /// The dump's file is named by the process, the time and the stall's threshold. Errors name
    /// no path: they reach the hang report.
    pub fn write(threshold: Duration) -> Result<PathBuf, String> {
        let dir = dir().ok_or("no local data directory")?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("the dump folder: {e}"))?;
        let pid = std::process::id();
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let path = dir.join(format!("hang-{pid}-{at}-{}ms.dmp", threshold.as_millis()));
        let file = std::fs::File::create(&path).map_err(|e| format!("the dump file: {e}"))?;
        let dump_type = MINIDUMP_TYPE(
            MiniDumpWithThreadInfo.0 | MiniDumpWithHandleData.0 | MiniDumpWithUnloadedModules.0,
        );
        // SAFETY: the process pseudo-handle and the open file's handle outlive the call.
        let written = unsafe {
            MiniDumpWriteDump(
                GetCurrentProcess(),
                GetCurrentProcessId(),
                HANDLE(file.as_raw_handle()),
                dump_type,
                None,
                None,
                None,
            )
        };
        match written {
            Ok(()) => Ok(path),
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&path);
                Err(format!("MiniDumpWriteDump: {e}"))
            }
        }
    }
}
