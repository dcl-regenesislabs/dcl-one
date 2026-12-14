use bevy::log::{info, warn};
use common::{sync::MutexExt, token_bucket::TokenBucket};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

const LINE_BYTES: usize = 4096;
const LINES_PER_STREAM: f64 = 200.0;

#[derive(Clone, Copy, Debug)]
pub(super) enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone)]
pub(super) struct StartupExcerpt(Arc<Mutex<Option<Vec<u8>>>>);

impl Default for StartupExcerpt {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Some(Vec::new()))))
    }
}

impl StartupExcerpt {
    // Capture only the first bounded bytes of stderr, even if ordinary logs
    // are filtered or the engine has not installed its log subscriber yet.
    fn append(&self, chunk: &[u8]) -> bool {
        let mut bytes = self.0.lock_ignore_poison();
        let Some(bytes) = bytes.as_mut() else {
            return false;
        };
        let room = LINE_BYTES - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
        bytes.len() < LINE_BYTES
    }

    pub(super) fn finish(&self) -> String {
        self.0
            .lock_ignore_poison()
            .take()
            .map_or_else(String::new, |bytes| sanitize(&bytes))
    }
}

pub(super) async fn forward(
    output: impl AsyncRead + Unpin,
    pid: u32,
    stream: Stream,
    mut startup: Option<StartupExcerpt>,
) {
    let mut output = BufReader::new(output);
    let mut line = Vec::with_capacity(256);
    let mut budget = StreamBudget {
        start: Instant::now(),
        lines: TokenBucket::new(LINES_PER_STREAM, LINES_PER_STREAM),
        dropped: 0,
    };
    let period = Duration::from_secs(1);
    let mut report = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    report.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        let next = tokio::select! {
            biased;
            _ = report.tick() => {
                budget.report_dropped(pid, stream);
                continue;
            }
            next = output.fill_buf() => next,
        };
        let (consumed, complete) = match next {
            Ok([]) | Err(_) => (0, false),
            Ok(buffer) => {
                let end = buffer.iter().position(|&byte| byte == b'\n');
                let chunk = &buffer[..end.unwrap_or(buffer.len())];
                let room = LINE_BYTES - line.len();
                line.extend_from_slice(&chunk[..chunk.len().min(room)]);
                let consumed = end.map_or(buffer.len(), |end| end + 1);
                if let Some(excerpt) = &startup {
                    if !excerpt.append(&buffer[..consumed]) {
                        startup = None;
                    }
                }
                (consumed, end.is_some())
            }
        };
        if consumed == 0 {
            if !line.is_empty() {
                budget.emit(pid, stream, &line);
            }
            budget.report_dropped(pid, stream);
            return;
        }
        output.consume(consumed);
        if complete {
            budget.emit(pid, stream, &line);
            line.clear();
        }
    }
}

struct StreamBudget {
    start: Instant,
    lines: TokenBucket,
    dropped: u64,
}

impl StreamBudget {
    fn emit(&mut self, pid: u32, stream: Stream, line: &[u8]) {
        if !self.lines.try_spend(self.start.elapsed().as_secs_f64()) {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        let text = sanitize(line);
        match stream {
            Stream::Stdout => info!(target: "scene_host", "[scene host {pid}] {text}"),
            Stream::Stderr => warn!(target: "scene_host", "[scene host {pid}] {text}"),
        }
    }

    fn report_dropped(&mut self, pid: u32, stream: Stream) {
        let dropped = std::mem::take(&mut self.dropped);
        if dropped != 0 {
            warn!(target: "scene_host", "[scene host {pid}] {dropped} {stream:?} lines dropped");
        }
    }
}

fn sanitize(line: &[u8]) -> String {
    let mut text = String::with_capacity(line.len());
    for c in String::from_utf8_lossy(line).chars() {
        let c = if c.is_control() && c != '\t' {
            '\u{fffd}'
        } else {
            c
        };
        if text.len() + c.len_utf8() > LINE_BYTES {
            break;
        }
        text.push(c);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{sanitize, LINE_BYTES};

    #[test]
    fn removes_controls_and_decodes_invalid_utf8() {
        assert_eq!(
            sanitize(b"\tfoo\r\x1b\xff"),
            "\tfoo\u{fffd}\u{fffd}\u{fffd}"
        );
    }

    #[test]
    fn bounds_the_output_even_when_replacements_expand() {
        let text = sanitize(&[0x1b; LINE_BYTES]);
        assert_eq!(text.len(), LINE_BYTES / 3 * 3);
    }
}
