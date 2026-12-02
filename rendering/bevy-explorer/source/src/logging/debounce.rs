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
use tracing_log::NormalizeEvent;

/// How long the same message stays hidden after it was shown.
pub(super) const DEFAULT_WINDOW: Duration = Duration::from_secs(5);

/// The most messages remembered. Past it, those outside the window are forgotten at most once a
/// window, and all of them while the map is still full.
const REMEMBERED_MESSAGES: usize = 1024;

/// Targets shown on every repeat: a reader counts them. The web page's GPU-fault flood detector
/// (`deploy/web/engine/boot.js`, `FATAL_SIGNALS`) counts bevy's uncaptured wgpu error, and a crash
/// report needs every panic (`log_panics`).
const UNDEBOUNCED_TARGETS: &[&str] = &["bevy_render::web_worker", perf_output::layer::PANIC_TARGET];

/// The longest debounce window.
pub(super) const MAX_WINDOW: Duration = Duration::from_secs(60);

/// The window and what it hid, shared by the output filter and the console commands.
pub(super) struct Debounce {
    window_ms: AtomicU64,
    suppressed: AtomicU64,
    shown: Mutex<Shown>,
}

#[derive(Default)]
struct Shown {
    /// when each message, by callsite and field values, was last shown
    at: HashMap<u64, Instant>,
    pruned_at: Option<Instant>,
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

    /// A zero window shows every message. Whole milliseconds, up to [`MAX_WINDOW`].
    pub(super) fn set_window(&self, window: Duration) {
        let window = window.min(MAX_WINDOW);
        self.window_ms
            .store(window.as_millis() as u64, Ordering::Relaxed);
        *self.shown.lock_ignore_poison() = Shown::default();
    }

    /// Messages hidden since startup.
    pub(super) fn suppressed(&self) -> u64 {
        self.suppressed.load(Ordering::Relaxed)
    }

    /// Whether to show the message keyed `key` at `now`; showing it restarts its window. A
    /// message logged while another thread holds the map is shown, so logging never waits.
    fn admit(&self, key: u64, now: Instant) -> bool {
        let window = self.window();
        if window.is_zero() {
            return true;
        }
        let Some(mut shown) = self.shown.try_lock_ignore_poison() else {
            return true;
        };
        let shown = &mut *shown;
        if shown.at.len() >= REMEMBERED_MESSAGES {
            if shown
                .pruned_at
                .is_none_or(|pruned| now.duration_since(pruned) >= window)
            {
                shown.at.retain(|_, at| now.duration_since(*at) < window);
                shown.pruned_at = Some(now);
            }
            if shown.at.len() >= REMEMBERED_MESSAGES {
                shown.at.clear();
            }
        }
        match shown.at.entry(key) {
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
        if !is_shown(metadata) {
            Interest::never()
        } else if metadata.is_span() || !is_debounced(metadata) {
            Interest::always()
        } else {
            // `sometimes`: `event_enabled` can reject, and the per-layer filter state expects
            // `enabled` to have run for the event first
            Interest::sometimes()
        }
    }

    fn event_enabled(&self, event: &Event<'_>, _: &Context<'_, S>) -> bool {
        if self.0.window().is_zero() {
            return true;
        }
        // a `log` crate record carries its own target in a field
        let normalized = event.normalized_metadata();
        if !is_debounced(normalized.as_ref().unwrap_or_else(|| event.metadata())) {
            return true;
        }
        // keyed before locking: formatting a field value may log
        let key = message_key(event);
        self.0.admit(key, Instant::now())
    }
}

fn is_debounced(metadata: &Metadata<'_>) -> bool {
    !UNDEBOUNCED_TARGETS.contains(&metadata.target())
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
    fn the_remembered_messages_stay_bounded() {
        let debounce = Debounce::new(Duration::from_secs(5));
        let start = Instant::now();
        for key in 0..(REMEMBERED_MESSAGES as u64 * 3) {
            assert!(debounce.admit(key, start));
        }
        assert!(debounce.shown.lock_ignore_poison().at.len() <= REMEMBERED_MESSAGES);
    }

    #[test]
    fn the_window_is_capped() {
        let debounce = Debounce::new(Duration::from_secs(5));
        debounce.set_window(Duration::from_secs(u64::MAX));
        assert_eq!(debounce.window(), MAX_WINDOW);
    }

    #[test]
    fn repeats_through_the_subscriber_are_hidden() {
        use bevy::log::tracing_subscriber::{layer::SubscriberExt, Layer, Registry};

        let debounce = Arc::new(Debounce::new(Duration::from_secs(5)));
        let subscriber = Registry::default().with(
            bevy::log::tracing_subscriber::fmt::layer()
                .with_writer(std::io::sink)
                .with_filter(DebounceFilter(debounce.clone())),
        );
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..3 {
                tracing::warn!("the same line");
            }
        });
        assert_eq!(debounce.suppressed(), 2);
    }

    #[test]
    fn repeats_of_a_counted_target_are_shown() {
        use bevy::log::tracing_subscriber::{layer::SubscriberExt, Layer, Registry};

        let debounce = Arc::new(Debounce::new(Duration::from_secs(5)));
        let subscriber = Registry::default().with(
            bevy::log::tracing_subscriber::fmt::layer()
                .with_writer(std::io::sink)
                .with_filter(DebounceFilter(debounce.clone())),
        );
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..3 {
                tracing::error!(target: "bevy_render::web_worker", "uncaptured wgpu error");
            }
        });
        assert_eq!(debounce.suppressed(), 0);
    }

    #[test]
    fn repeats_of_a_panic_through_the_log_bridge_are_shown() {
        use bevy::log::tracing_subscriber::{layer::SubscriberExt, Layer, Registry};

        // `log_panics` logs through the `log` crate
        let _ = tracing_log::LogTracer::init();
        let debounce = Arc::new(Debounce::new(Duration::from_secs(5)));
        let subscriber = Registry::default().with(
            bevy::log::tracing_subscriber::fmt::layer()
                .with_writer(std::io::sink)
                .with_filter(DebounceFilter(debounce.clone())),
        );
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..3 {
                tracing_log::log::error!(target: "panic", "thread 'main' panicked");
            }
            for _ in 0..3 {
                tracing_log::log::error!(target: "ipfs", "the same line");
            }
        });
        assert_eq!(debounce.suppressed(), 2);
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
