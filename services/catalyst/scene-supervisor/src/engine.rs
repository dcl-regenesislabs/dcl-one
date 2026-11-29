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

    /// Creates both FIFOs unless they exist; a non-FIFO at either path is an error.
    pub fn create_fifos(&self) -> std::io::Result<()> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        for path in [&self.ctl_in, &self.ctl_out] {
            match std::fs::metadata(path) {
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
                    // the engine runs as another user of the pod's group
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
        let temp = self.0.with_extension("tmp");
        let next = index
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("engine start count overflow"))?;
        std::fs::write(&temp, format!("{next}\n"))?;
        std::fs::rename(&temp, &self.0)?;
        Ok(index)
    }

    /// The latest claimed index, read again from the volume.
    pub fn current(&self) -> u64 {
        self.read().saturating_sub(1)
    }
}

/// Where scene telemetry lines go. Called on the bridge thread; must not block.
pub trait TelemetrySink: Send + Sync {
    fn new_incarnation(&self);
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

struct Outgoing {
    line: String,
    written: Option<tokio::sync::oneshot::Sender<()>>,
}

/// The current incarnation's stdin.
#[derive(Clone)]
pub struct Commands(SyncSender<Outgoing>);

impl Commands {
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
        sink.new_incarnation();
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
    }
}

/// Opens `ctl.out` for reading and `ctl.in` for writing at the same time; each blocks until
/// the engine opens the other end.
fn open_pair(paths: &Paths) -> std::io::Result<(File, File)> {
    let out_path = paths.ctl_out.clone();
    let reader = std::thread::spawn(move || File::open(out_path));
    let stdin = std::fs::OpenOptions::new().write(true).open(&paths.ctl_in);
    let stdout = reader
        .join()
        .map_err(|_| std::io::Error::other("FIFO open thread panicked"))?;
    Ok((stdout?, stdin?))
}

fn write_commands(mut stdin: File, rx: &Receiver<Outgoing>, ended: &AtomicBool) {
    let mut broken = false;
    while !ended.load(Ordering::Acquire) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(outgoing) => {
                if broken {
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
                metrics::engine_line_dropped("unparsable");
                tracing::warn!(line = %protocol::sanitize(raw), "unparsable control event");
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
