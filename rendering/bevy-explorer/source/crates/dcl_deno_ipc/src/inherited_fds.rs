use std::io;
use tokio::process::Command;

/// Call from the dedicated IPC thread and keep it alive to serve the host.
/// Linux sends SIGKILL to the host when its spawning thread exits.
pub(super) fn restrict(command: &mut Command) {
    let engine_pid = std::process::id();
    // SAFETY: The hook uses only system calls and stack storage. It never
    // acquires a lock, allocates, or runs a destructor that does so between
    // fork and exec.
    unsafe {
        command.pre_exec(move || {
            let signal = libc::SIGKILL as libc::c_ulong;
            let unused: libc::c_ulong = 0;
            if libc::prctl(libc::PR_SET_PDEATHSIG, signal, unused, unused, unused) != 0 {
                return Err(io::Error::last_os_error());
            }
            // The engine may have died before the signal was registered.
            if libc::getppid() as u32 != engine_pid {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            mark_close_on_exec()
        });
    }
}

fn mark_close_on_exec() -> io::Result<()> {
    // Leave the three streams installed by Command in place. Mark rather than
    // close descriptors so Command's exec-error reporting still works.
    if unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3 as libc::c_uint,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    } == 0
    {
        return Ok(());
    }

    // Older kernels and some seccomp policies do not support close_range.
    // Read the child's actual descriptors because its current resource limit
    // can be lower than an already-open descriptor number.
    let directory = unsafe {
        libc::open(
            c"/proc/self/fd".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if directory < 0 {
        return Err(io::Error::last_os_error());
    }
    let result = mark_proc_descriptors(directory);
    unsafe { libc::close(directory) };
    result
}

fn mark_proc_descriptors(directory: libc::c_int) -> io::Result<()> {
    let mut buffer = [0u8; 4096];
    loop {
        let bytes = unsafe {
            libc::syscall(
                libc::SYS_getdents64,
                directory,
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        if bytes < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if bytes == 0 {
            return Ok(());
        }
        let mut entries = &buffer[..bytes as usize];
        while !entries.is_empty() {
            let (fd, remaining) =
                next_descriptor(entries).ok_or_else(|| io::Error::from_raw_os_error(libc::EIO))?;
            entries = remaining;
            if fd <= 2 || fd == directory {
                continue;
            }
            // Set FD_CLOEXEC on every inherited descriptor. No other fd flags
            // are defined on Linux.
            while unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
}

fn next_descriptor(entries: &[u8]) -> Option<(libc::c_int, &[u8])> {
    // linux_dirent64 contains two 64-bit fields, a 16-bit record length,
    // a one-byte type, then the NUL-terminated name and alignment padding.
    let len = u16::from_ne_bytes(entries.get(16..18)?.try_into().ok()?) as usize;
    let entry = entries.get(19..len)?;
    let name = &entry[..entry.iter().position(|&byte| byte == 0)?];
    let fd = match name {
        b"." | b".." => 0,
        _ if name.is_empty() => return None,
        _ => name.iter().try_fold(0i32, |fd, &byte| {
            if !byte.is_ascii_digit() {
                return None;
            }
            fd.checked_mul(10)?.checked_add(i32::from(byte - b'0'))
        })?,
    };
    Some((fd, entries.get(len..)?))
}

#[cfg(test)]
mod tests {
    use super::{next_descriptor, restrict};
    use std::{os::unix::process::ExitStatusExt, process::Stdio, time::Duration};

    #[tokio::test]
    async fn sidecar_dies_when_its_spawning_thread_exits() {
        let runtime = tokio::runtime::Handle::current();
        let mut child = std::thread::spawn(move || {
            let _context = runtime.enter();
            let mut command = tokio::process::Command::new("/bin/sh");
            command
                .args(["-c", "read -r line"])
                .stdin(Stdio::piped())
                .kill_on_drop(true);
            restrict(&mut command);
            command.spawn().expect("spawn test sidecar")
        })
        .join()
        .expect("join test sidecar's spawning thread");
        // Keep the shell blocked in read even while wait() is pending.
        let _stdin = child.stdin.take().expect("keep the test sidecar's stdin");

        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("the sidecar should exit with its spawning thread")
            .expect("reap test sidecar");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn parses_descriptors_above_u16_range() {
        let mut entries = [0; 40];
        entries[16..18].copy_from_slice(&32u16.to_ne_bytes());
        entries[19..25].copy_from_slice(b"131072");
        let (fd, remaining) = next_descriptor(&entries).unwrap();
        assert_eq!(fd, 131072);
        assert_eq!(remaining.len(), 8);
        assert!(next_descriptor(&entries[..24]).is_none());
    }
}
