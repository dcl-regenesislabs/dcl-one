//! Drops a message the console and session log already showed within the debounce window.

use std::{
    collections::{hash_map::Entry, HashMap},
    fmt::{self, Debug, Write},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use bevy::{
    log::tracing_subscriber::layer::{Context, Filter},
    platform::time::Instant,
};
use common::sync::MutexExt;
use tracing::{
    field::{Field, Visit},
    subscriber::Interest,
    Event, Metadata,
};

/// How long the same message stays hidden after it was shown.
pub(super) const DEFAULT_WINDOW: Duration = Duration::from_secs(5);

/// Messages remembered before those outside the window are forgotten.
const REMEMBERED_MESSAGES: usize = 1024;

/// The window and what it hid, shared by the output filter and the console commands.
pub(super) struct Debounce {
    window_ms: AtomicU64,
    suppressed: AtomicU64,
    /// when each message, by callsite and field values, was last shown
    shown: Mutex<HashMap<u64, Instant>>,
}

impl Debounce {
    pub(super) fn new(window: Duration) -> Self {
        Self {
            window_ms: AtomicU64::new(window.as_millis() as u64),
            suppressed: AtomicU64::new(0),
            shown: Mutex::default(),
        }
    }

    pub(super) fn window(&self) -> Duration {
        Duration::from_millis(self.window_ms.load(Ordering::Relaxed))
    }

    /// A zero window shows every message.
    pub(super) fn set_window(&self, window: Duration) {
        self.window_ms
            .store(window.as_millis() as u64, Ordering::Relaxed);
        self.shown.lock_ignore_poison().clear();
    }

    /// Messages hidden since startup.
    pub(super) fn suppressed(&self) -> u64 {
        self.suppressed.load(Ordering::Relaxed)
    }

    /// Whether to show the message keyed `key` at `now`; showing it restarts its window.
    fn admit(&self, key: u64, now: Instant) -> bool {
        let window = self.window();
        if window.is_zero() {
            return true;
        }
        let mut shown = self.shown.lock_ignore_poison();
        if shown.len() >= REMEMBERED_MESSAGES {
            shown.retain(|_, at| now.duration_since(*at) < window);
        }
        match shown.entry(key) {
            Entry::Occupied(at) if now.duration_since(*at.get()) < window => {
                self.suppressed.fetch_add(1, Ordering::Relaxed);
                false
            }
            Entry::Occupied(mut at) => {
                at.insert(now);
                true
            }
            Entry::Vacant(at) => {
                at.insert(now);
                true
            }
        }
    }
}

/// The per-layer filter in front of the human-facing outputs. Spans pass, so lines keep their
/// span context.
pub(super) struct DebounceFilter(pub(super) Arc<Debounce>);

impl<S> Filter<S> for DebounceFilter {
    fn enabled(&self, metadata: &Metadata<'_>, _: &Context<'_, S>) -> bool {
        is_shown(metadata)
    }

    fn callsite_enabled(&self, metadata: &'static Metadata<'static>) -> Interest {
        if is_shown(metadata) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn event_enabled(&self, event: &Event<'_>, _: &Context<'_, S>) -> bool {
        // keyed before locking: formatting a field value may log
        let key = message_key(event);
        self.0.admit(key, Instant::now())
    }
}

/// Bevy's renderer marks each frame for Tracy with an info event the outputs omit.
fn is_shown(metadata: &Metadata<'_>) -> bool {
    metadata.fields().field("tracy.frame_mark").is_none()
}

/// The callsite and every field value: a `log` crate event carries its target, file and line as
/// fields.
fn message_key(event: &Event<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    event.metadata().callsite().hash(&mut hasher);
    event.record(&mut HashFields(&mut hasher));
    hasher.finish()
}

struct HashFields<'a>(&'a mut DefaultHasher);

impl Visit for HashFields<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        field.name().hash(self.0);
        value.hash(self.0);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        field.name().hash(self.0);
        let _ = write!(HashWriter(self.0), "{value:?}");
    }
}

struct HashWriter<'a>(&'a mut DefaultHasher);

impl Write for HashWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_inside_the_window_is_hidden() {
        let debounce = Debounce::new(Duration::from_secs(5));
        let start = Instant::now();
        assert!(debounce.admit(1, start));
        assert!(!debounce.admit(1, start + Duration::from_secs(1)));
        assert!(debounce.admit(2, start + Duration::from_secs(1)));
        assert_eq!(debounce.suppressed(), 1);
    }

    #[test]
    fn a_repeat_after_the_window_is_shown_and_restarts_it() {
        let debounce = Debounce::new(Duration::from_secs(5));
        let start = Instant::now();
        assert!(debounce.admit(1, start));
        assert!(debounce.admit(1, start + Duration::from_secs(6)));
        assert!(!debounce.admit(1, start + Duration::from_secs(10)));
    }

    #[test]
    fn a_zero_window_shows_every_repeat() {
        let debounce = Debounce::new(Duration::from_secs(5));
        debounce.set_window(Duration::ZERO);
        let start = Instant::now();
        assert!(debounce.admit(1, start));
        assert!(debounce.admit(1, start));
        assert_eq!(debounce.suppressed(), 0);
    }
}
