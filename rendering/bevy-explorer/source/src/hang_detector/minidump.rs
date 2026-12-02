//! A minidump of the whole process, with the dump type unity-explorer's watchdog writes.

use std::{
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    time::Duration,
};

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

/// Writes a dump into `dir`, named by the process, the time and the stall's `threshold`.
pub fn write(dir: &Path, threshold: Duration) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let pid = std::process::id();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let path = dir.join(format!("hang-{pid}-{at}-{}ms.dmp", threshold.as_millis()));
    let file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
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
