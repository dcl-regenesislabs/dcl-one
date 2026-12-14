//! The global level filter, replaced while the client runs. Readers never wait: the web page's
//! main thread logs through the same dispatcher, and blocking there traps
//! (`memory.atomic.wait32`).
//!
//! A replacement starts with no span state: span and field directives (`target[span]=level`)
//! don't apply inside spans already open when it is swapped in.

use std::sync::{Arc, RwLock};

use bevy::log::tracing_subscriber::{layer::Context, EnvFilter, Layer};
use tracing::{
    level_filters::LevelFilter,
    span::{Attributes, Id, Record},
    subscriber::Interest,
    Metadata, Subscriber,
};

/// The current filter. While a replacement holds the lock, an event is let through and a
/// callsite asks again later.
#[derive(Clone)]
pub(super) struct RuntimeFilter(Arc<RwLock<EnvFilter>>);

impl RuntimeFilter {
    pub(super) fn new(filter: EnvFilter) -> Self {
        Self(Arc::new(RwLock::new(filter)))
    }

    /// Swaps in `filter`, then recomputes every callsite's interest and the `tracing` and `log`
    /// max levels. Takes the write lock: never call it on the web page's main thread.
    pub(super) fn replace(&self, filter: EnvFilter) {
        let previous = {
            let mut current = self
                .0
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::replace(&mut *current, filter)
        };
        // dropped outside the lock, so readers find the filter busy only for the swap
        drop(previous);
        tracing::callsite::rebuild_interest_cache();
        tracing_log::log::set_max_level(tracing_log::AsLog::as_log(&LevelFilter::current()));
    }
}

impl<S: Subscriber> Layer<S> for RuntimeFilter {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        match self.0.try_read() {
            Ok(filter) => <EnvFilter as Layer<S>>::register_callsite(&filter, metadata),
            Err(_) => Interest::sometimes(),
        }
    }

    fn enabled(&self, metadata: &Metadata<'_>, ctx: Context<'_, S>) -> bool {
        match self.0.try_read() {
            Ok(filter) => <EnvFilter as Layer<S>>::enabled(&filter, metadata, ctx),
            Err(_) => true,
        }
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        match self.0.try_read() {
            Ok(filter) => <EnvFilter as Layer<S>>::max_level_hint(&filter),
            Err(_) => Some(LevelFilter::TRACE),
        }
    }

    // span bookkeeping for span and field directives; skipped while the lock is busy
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        if let Ok(filter) = self.0.try_read() {
            <EnvFilter as Layer<S>>::on_new_span(&filter, attrs, id, ctx);
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        if let Ok(filter) = self.0.try_read() {
            <EnvFilter as Layer<S>>::on_record(&filter, id, values, ctx);
        }
    }

    fn on_enter(&self, id: &Id, ctx: Context<'_, S>) {
        if let Ok(filter) = self.0.try_read() {
            <EnvFilter as Layer<S>>::on_enter(&filter, id, ctx);
        }
    }

    fn on_exit(&self, id: &Id, ctx: Context<'_, S>) {
        if let Ok(filter) = self.0.try_read() {
            <EnvFilter as Layer<S>>::on_exit(&filter, id, ctx);
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        if let Ok(filter) = self.0.try_read() {
            <EnvFilter as Layer<S>>::on_close(&filter, id, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::log::tracing_subscriber::{layer::SubscriberExt, Registry};

    use super::*;

    #[test]
    fn a_replacement_reaches_cached_callsites() {
        let filter = RuntimeFilter::new(EnvFilter::new("error"));
        let subscriber = Registry::default().with(filter.clone());
        tracing::subscriber::with_default(subscriber, || {
            let enabled = || tracing::enabled!(target: "runtime_filter_test", tracing::Level::INFO);
            assert!(!enabled());
            filter.replace(EnvFilter::new("runtime_filter_test=info"));
            assert!(enabled());
        });
    }

    #[test]
    fn a_busy_filter_asks_again_later() {
        let filter = RuntimeFilter::new(EnvFilter::new("off"));
        let metadata: &'static Metadata<'static> = Box::leak(Box::new(Metadata::new(
            "event",
            "runtime_filter_test",
            tracing::Level::INFO,
            None,
            None,
            None,
            tracing::field::FieldSet::new(&[], tracing::callsite::Identifier(&BUSY_CALLSITE)),
            tracing::metadata::Kind::EVENT,
        )));
        let register = |filter: &RuntimeFilter| {
            <RuntimeFilter as Layer<Registry>>::register_callsite(filter, metadata)
        };
        assert!(register(&filter).is_never());
        let _replacing = filter.0.write().unwrap();
        assert!(register(&filter).is_sometimes());
        assert_eq!(
            <RuntimeFilter as Layer<Registry>>::max_level_hint(&filter),
            Some(LevelFilter::TRACE)
        );
    }

    struct BusyCallsite;

    static BUSY_CALLSITE: BusyCallsite = BusyCallsite;

    impl tracing::callsite::Callsite for BusyCallsite {
        fn set_interest(&self, _: Interest) {}

        fn metadata(&self) -> &Metadata<'_> {
            unreachable!("the test asks the filter directly")
        }
    }
}
