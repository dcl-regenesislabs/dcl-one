//! Capture of this thread's warn lines, for tests.
//!
//! `tracing` keeps, for each log line, whether any subscriber wants it,
//! decided when a thread first reaches the line. While only one dispatcher is
//! registered, that decision asks only the default of the thread that got
//! there first, and keeps the answer for every thread: a test without a
//! capture that reached a line first would switch it off for a capture on
//! another thread. [`capture`] keeps a second dispatcher registered beside its
//! subscriber, so the decision asks every registered dispatcher.

use std::sync::{Arc, Mutex};

/// What a [`capture`] has written.
#[derive(Clone, Default)]
pub(crate) struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    /// The lines captured so far.
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// The warn lines this thread logs while the returned guards live.
pub(crate) fn capture() -> (
    Captured,
    (tracing::subscriber::DefaultGuard, tracing::Dispatch),
) {
    let logs = Captured::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .finish();
    // Registered before the subscriber, so the subscriber's registration
    // already sees two.
    let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    (logs, (tracing::subscriber::set_default(subscriber), second))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The only callers of this line are this test and the thread it starts.
    fn warn_once() {
        tracing::warn!("a line only this test logs");
    }

    /// A line that another thread, with no capture, reaches first is still
    /// captured on this one.
    #[test]
    fn a_line_another_thread_reached_first_is_captured() {
        let (logs, _capture) = capture();
        std::thread::spawn(warn_once).join().unwrap();
        warn_once();
        assert!(logs.text().contains("a line only this test logs"));
    }
}
