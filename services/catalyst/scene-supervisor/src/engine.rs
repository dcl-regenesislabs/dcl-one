//! The bridge to the engine container's stdin and stdout: two FIFOs on a volume both
//! containers mount. The supervisor creates them; the engine container's entrypoint only
//! redirects its streams to them, so it needs a shell and nothing else:
//!
//! ```sh
//! exec headless --orchestrated ... <"$CONTROL_DIR/ctl.in" >"$CONTROL_DIR/ctl.out"
//! ```
//!
//! Each engine container run opens both FIFOs once: one incarnation. Its stdout reaching EOF
//! ends the incarnation. The supervisor then closes its end of `ctl.in`, so no command
//! written for one incarnation can reach the next, and waits for the next run. Both ends are
//! opened concurrently with blocking opens, so neither side's open order can deadlock.
//!
//! Closing `ctl.in` (supervisor exit) is EOF on the engine's stdin, and the engine exits 0.
//!
//! A FIFO cannot tell two engine runs apart. A next run that opens the FIFOs before the
//! supervisor has read the previous run's EOF shares the old pipes: it may then read EOF on
//! its stdin and exit. That needs a container restart faster than one EOF read, and the
//! controller's `expectedEngineStart` repairs the count it leaves behind. A command queued
//! after EOF is never written, and the bridge waits between runs.
//!
//! A counter file that lives as long as the pod ([`Starts`]) counts the incarnations seen, so a
//! restarted supervisor still sends the engine container's restart count as `engineStart`.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::metrics;
use crate::protocol::{self, Command, Event, Line};

/// Longest stdout line kept; the engine caps a scene log message at 8 KiB.
pub const MAX_LINE_BYTES: usize = 256 * 1024;
/// Commands waiting for the engine to read them.
const COMMAND_QUEUE: usize = 64;
/// Pause between one incarnation's end and listening for the next.
const BETWEEN_INCARNATIONS: Duration = Duration::from_millis(200);

#[derive(Clone, Debug)]
pub struct Paths {
    pub ctl_in: PathBuf,
    pub ctl_out: PathBuf,
    pub starts: PathBuf,
}

impl Paths {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            ctl_in: dir.join("ctl.in"),
            ctl_out: dir.join("ctl.out"),
            starts: dir.join("engine-starts"),
        }
    }

    /// Both paths are still FIFOs.
    pub fn check_fifos(&self) -> std::io::Result<()> {
        use std::os::unix::fs::FileTypeExt;
        for path in [&self.ctl_in, &self.ctl_out] {
            if !std::fs::symlink_metadata(path)?.file_type().is_fifo() {
                return Err(std::io::Error::other(format!(
                    "{} is no longer a FIFO",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    /// Creates both FIFOs unless they exist; a non-FIFO at either path is an error.
    pub fn create_fifos(&self) -> std::io::Result<()> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        for path in [&self.ctl_in, &self.ctl_out] {
            match std::fs::symlink_metadata(path) {
                Ok(meta) if meta.file_type().is_fifo() => {}
                Ok(_) => {
                    return Err(std::io::Error::other(format!(
                        "{} is not a FIFO",
                        path.display()
                    )));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    nix::unistd::mkfifo(path, nix::sys::stat::Mode::from_bits_truncate(0o660))
                        .map_err(std::io::Error::from)?;
                    // the engine shares the pod's UID and fsGroup; nobody else needs them
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// The persisted count of engine incarnations.
#[derive(Clone, Debug)]
pub struct Starts(PathBuf);

impl Starts {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    fn read(&self) -> u64 {
        std::fs::read_to_string(&self.0)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
    }

    /// The new incarnation's index (0 for the first), recorded before it is used.
    pub fn claim(&self) -> std::io::Result<u64> {
        let index = self.read();
        let next = index
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("engine start count overflow"))?;
        self.write(next)?;
        Ok(index)
    }

    /// Rewrites the count unchanged: fails when its directory is not writable.
    pub fn check(&self) -> std::io::Result<()> {
        self.write(self.read())
    }

    fn write(&self, count: u64) -> std::io::Result<()> {
        let temp = self.0.with_extension("tmp");
        std::fs::write(&temp, format!("{count}\n"))?;
        std::fs::rename(&temp, &self.0)
    }

    /// The latest claimed index, read again from the volume.
    pub fn current(&self) -> u64 {
        self.read().saturating_sub(1)
    }

    /// Makes `expected` the latest claimed index when it is ahead of the count; never lowers
    /// it. True when adopted.
    pub fn adopt(&self, expected: u64) -> std::io::Result<bool> {
        let Some(next) = expected.checked_add(1) else {
            return Ok(false);
        };
        if next <= self.read() {
            return Ok(false);
        }
        self.write(next)?;
        Ok(true)
    }
}

/// Where scene telemetry lines go. Called on the bridge thread; must not block.
pub trait TelemetrySink: Send + Sync {
    /// A new engine run, with its `engineStart`.
    fn new_incarnation(&self, engine_start: u64);
    fn scene_log(&self, raw: &str);
    fn scene_stats(&self, raw: &str);
}

pub enum BridgeEvent {
    Connected {
        incarnation: u64,
        engine_start: u64,
        commands: Commands,
    },
    Control {
        incarnation: u64,
        event: Event,
    },
    Disconnected {
        incarnation: u64,
    },
}

pub(crate) struct Outgoing {
    pub(crate) line: String,
    written: Option<tokio::sync::oneshot::Sender<()>>,
}

/// The current incarnation's stdin.
#[derive(Clone)]
pub struct Commands(SyncSender<Outgoing>);

impl Commands {
    #[cfg(test)]
    pub(crate) fn new(tx: SyncSender<Outgoing>) -> Self {
        Self(tx)
    }

    /// Queues a command; false (and counted) when the engine is gone or not reading.
    pub fn send(&self, command: &Command) -> bool {
        self.queue(command, None)
    }

    /// Queues a command and waits until it is written, at most `timeout`.
    pub async fn send_and_wait(&self, command: &Command, timeout: Duration) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if !self.queue(command, Some(tx)) {
            return false;
        }
        matches!(tokio::time::timeout(timeout, rx).await, Ok(Ok(())))
    }

    fn queue(&self, command: &Command, written: Option<tokio::sync::oneshot::Sender<()>>) -> bool {
        let outgoing = Outgoing {
            line: command.line(),
            written,
        };
        match self.0.try_send(outgoing) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                tracing::warn!(
                    command = command.kind(),
                    "engine stdin unavailable; command dropped"
                );
                metrics::command_dropped();
                false
            }
        }
    }
}

/// Runs the bridge on its own threads for the life of the process.
pub fn spawn(paths: Paths, sink: Arc<dyn TelemetrySink>, events: mpsc::Sender<BridgeEvent>) {
    std::thread::Builder::new()
        .name("engine-bridge".into())
        .spawn(move || run(&paths, &*sink, &events))
        .map(|_| ())
        .unwrap_or_else(|e| tracing::error!(error = %e, "starting the engine bridge"));
}

fn run(paths: &Paths, sink: &dyn TelemetrySink, events: &mpsc::Sender<BridgeEvent>) {
    let starts = Starts::new(paths.starts.clone());
    let mut incarnation = 0u64;
    loop {
        // a FIFO replaced by something else ends the bridge, and the supervisor exits 1
        if let Err(e) = paths.check_fifos() {
            tracing::error!(error = %e, "the control FIFOs changed");
            return;
        }
        let (stdout, stdin) = match open_pair(paths) {
            Ok(pair) => pair,
            Err(e) => {
                tracing::error!(error = %e, "opening the engine's control FIFOs; retrying");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        incarnation += 1;
        let engine_start = match starts.claim() {
            Ok(index) => index,
            Err(e) => {
                tracing::error!(error = %e, "recording the engine start; using the last known count");
                starts.read()
            }
        };
        metrics::engine_connected();
        sink.new_incarnation(engine_start);
        let ended = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(COMMAND_QUEUE);
        let writer = {
            let ended = ended.clone();
            std::thread::Builder::new()
                .name("engine-stdin".into())
                .spawn(move || write_commands(stdin, &rx, &ended))
        };
        let connected = BridgeEvent::Connected {
            incarnation,
            engine_start,
            commands: Commands(tx),
        };
        if events.blocking_send(connected).is_err() {
            return;
        }
        let alive = read_lines(stdout, |line| route(line, incarnation, sink, events));
        // drop our end of ctl.in before the next run can open it, so its buffer goes too
        ended.store(true, Ordering::Release);
        if let Ok(writer) = writer {
            let _ = writer.join();
        }
        if !alive
            || events
                .blocking_send(BridgeEvent::Disconnected { incarnation })
                .is_err()
        {
            return;
        }
        std::thread::sleep(BETWEEN_INCARNATIONS);
    }
}

/// Opens `ctl.out` for reading and `ctl.in` for writing at the same time; each blocks until
/// the engine opens the other end. When one open fails, the other is released by opening its
/// counterpart without blocking, so a failure never leaves a thread parked on a FIFO.
fn open_pair(paths: &Paths) -> std::io::Result<(File, File)> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawn_open = |path: PathBuf, write: bool, tx: std::sync::mpsc::Sender<_>| {
        std::thread::spawn(move || {
            let _ = tx.send((write, open_fifo(&path, write, 0)));
        })
    };
    spawn_open(paths.ctl_out.clone(), false, tx.clone());
    spawn_open(paths.ctl_in.clone(), true, tx);
    let mut stdout = None;
    let mut stdin = None;
    let mut failure = None;
    for _ in 0..2 {
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok((write, file)) => {
                    match file {
                        Ok(file) if write => stdin = Some(file),
                        Ok(file) => stdout = Some(file),
                        Err(e) => failure = Some(e),
                    }
                    break;
                }
                Err(RecvTimeoutError::Timeout) if failure.is_some() => {
                    release(paths, stdout.is_none(), stdin.is_none());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(std::io::Error::other("FIFO open thread ended"));
                }
            }
        }
        if failure.is_some() {
            release(paths, stdout.is_none(), stdin.is_none());
        }
    }
    match (stdout, stdin, failure) {
        (Some(stdout), Some(stdin), None) => Ok((stdout, stdin)),
        (_, _, Some(e)) => Err(e),
        _ => Err(std::io::Error::other("FIFO open incomplete")),
    }
}

/// Opens a FIFO without following a symlink and checks what was opened: the engine can
/// rewrite the shared directory, so the path alone proves nothing.
fn open_fifo(path: &Path, write: bool, flags: i32) -> std::io::Result<File> {
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(!write)
        .write(write)
        .custom_flags(flags | nix::fcntl::OFlag::O_NOFOLLOW.bits())
        .open(path)?;
    if !file.metadata()?.file_type().is_fifo() {
        return Err(std::io::Error::other(format!(
            "{} is not a FIFO",
            path.display()
        )));
    }
    Ok(file)
}

/// Opens, without blocking, the far end of whichever FIFO open is still parked, then closes it.
fn release(paths: &Paths, stdout_pending: bool, stdin_pending: bool) {
    let nonblock = nix::fcntl::OFlag::O_NONBLOCK.bits();
    if stdout_pending {
        // a parked reader of ctl.out is released by a writer; fails harmlessly with no reader yet
        let _ = open_fifo(&paths.ctl_out, true, nonblock);
    }
    if stdin_pending {
        let _ = open_fifo(&paths.ctl_in, false, nonblock);
    }
}

fn write_commands(mut stdin: File, rx: &Receiver<Outgoing>, ended: &AtomicBool) {
    let mut broken = false;
    while !ended.load(Ordering::Acquire) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(outgoing) => {
                // the incarnation may have ended while this waited: never reach the next one
                if broken || ended.load(Ordering::Acquire) {
                    metrics::command_dropped();
                    continue;
                }
                match stdin
                    .write_all(outgoing.line.as_bytes())
                    .and_then(|()| stdin.flush())
                {
                    Ok(()) => {
                        if let Some(written) = outgoing.written {
                            let _ = written.send(());
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "writing to the engine's stdin");
                        metrics::command_dropped();
                        broken = true;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Reads lines until EOF; false when the receiver of control events is gone.
pub fn read_lines(stdout: impl Read, mut on_line: impl FnMut(&str) -> bool) -> bool {
    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut line = Vec::with_capacity(1024);
    let mut oversized = false;
    loop {
        let available = match reader.fill_buf() {
            Ok([]) => return true,
            Ok(buf) => buf,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                tracing::warn!(error = %e, "reading the engine's stdout");
                return true;
            }
        };
        let (chunk, complete) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (&available[..i], Some(i + 1)),
            None => (available, None),
        };
        if !oversized {
            if line.len() + chunk.len() > MAX_LINE_BYTES {
                oversized = true;
                line.clear();
            } else {
                line.extend_from_slice(chunk);
            }
        }
        let consumed = complete.unwrap_or(available.len());
        reader.consume(consumed);
        if complete.is_some() {
            if oversized {
                metrics::engine_line_dropped("oversized");
            } else {
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end_matches('\r');
                if !text.trim().is_empty() && !on_line(text) {
                    return false;
                }
            }
            line.clear();
            oversized = false;
        }
    }
}

fn route(
    line: &str,
    incarnation: u64,
    sink: &dyn TelemetrySink,
    events: &mpsc::Sender<BridgeEvent>,
) -> bool {
    match protocol::classify(line) {
        Line::Control(raw) => match Event::parse(raw) {
            Some(event) => events
                .blocking_send(BridgeEvent::Control { incarnation, event })
                .is_ok(),
            None => {
                static GATE: protocol::LogGate = protocol::LogGate::new("unparsable");
                metrics::engine_line_dropped("unparsable");
                if GATE.allow() {
                    tracing::warn!(line = %protocol::sanitize(raw), "unparsable control event");
                }
                true
            }
        },
        Line::SceneLog(raw) => {
            sink.scene_log(raw);
            true
        }
        Line::SceneStats(raw) => {
            sink.scene_stats(raw);
            true
        }
        Line::Other(text) => {
            tracing::debug!(line = %protocol::sanitize(text), "engine");
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_lines_and_drops_oversized_ones() {
        let big = "x".repeat(MAX_LINE_BYTES + 1);
        let input = format!("a\r\n\n{big}\nb\npartial");
        let mut seen = Vec::new();
        assert!(read_lines(input.as_bytes(), |line| {
            seen.push(line.to_owned());
            true
        }));
        assert_eq!(seen, ["a", "b"]);
    }

    #[test]
    fn counts_starts_across_restarts() {
        let dir =
            std::env::temp_dir().join(format!("scene-supervisor-starts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let starts = Starts::new(dir.join("engine-starts"));
        assert_eq!(starts.claim().unwrap(), 0);
        assert_eq!(starts.claim().unwrap(), 1);
        let again = Starts::new(dir.join("engine-starts"));
        assert_eq!(again.current(), 1);
        assert_eq!(again.claim().unwrap(), 2);
        // the controller's count is adopted only when ahead
        assert!(!again.adopt(1).unwrap());
        assert!(!again.adopt(2).unwrap());
        assert!(again.adopt(5).unwrap());
        assert_eq!(again.current(), 5);
        assert_eq!(again.claim().unwrap(), 6);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_open_releases_the_other_end() {
        let dir = std::env::temp_dir().join(format!(
            "ssv-open-{}",
            &uuid::Uuid::new_v4().to_string()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);
        paths.create_fifos().unwrap();
        // ctl.in gone: its open fails at once while ctl.out's reader is parked
        std::fs::remove_file(&paths.ctl_in).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let p = paths.clone();
        std::thread::spawn(move || {
            let _ = tx.send(open_pair(&p).map(|_| ()));
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("open_pair stayed parked");
        assert!(result.is_err());
        assert!(paths.check_fifos().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opens_only_fifos_and_never_follows_symlinks() {
        let dir = std::env::temp_dir().join(format!("ssv-nofollow-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);
        paths.create_fifos().unwrap();
        let nonblock = nix::fcntl::OFlag::O_NONBLOCK.bits();
        assert!(open_fifo(&paths.ctl_in, false, nonblock).is_ok());
        // a FIFO reached through a symlink, and a regular file, are both refused
        let link = dir.join("link");
        std::os::unix::fs::symlink(&paths.ctl_in, &link).unwrap();
        assert!(open_fifo(&link, false, nonblock).is_err());
        let plain = dir.join("plain");
        std::fs::write(&plain, "x").unwrap();
        assert!(open_fifo(&plain, true, nonblock).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn creates_fifos_once_and_refuses_other_files() {
        let dir =
            std::env::temp_dir().join(format!("scene-supervisor-fifo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);
        paths.create_fifos().unwrap();
        paths.create_fifos().unwrap();
        std::fs::remove_file(&paths.ctl_in).unwrap();
        std::fs::write(&paths.ctl_in, "x").unwrap();
        assert!(paths.create_fifos().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
