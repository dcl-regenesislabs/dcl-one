//! Minidumps of the whole process, written on Windows only into `hang-dumps` beside the session
//! logs. A run removes the dumps of earlier runs when it starts, so the folder holds one run's.
//! The dump keeps every thread's stack, handles and unloaded modules, and no heap memory.
//! `MiniDumpWriteDump` runs in this process, so it can deadlock on a loader lock that a suspended
//! thread holds.

use std::{path::PathBuf, time::Duration};

/// Whether this platform writes minidumps.
pub const SUPPORTED: bool = cfg!(windows);

/// Removes the dumps of earlier runs.
pub fn clear() {
    #[cfg(windows)]
    windows_dumps::clear();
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

    pub fn clear() {
        let Some(dir) = dir() else {
            return;
        };
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!("failed to clear the earlier runs' hang minidumps: {e}");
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
