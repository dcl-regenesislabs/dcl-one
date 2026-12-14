//! The engine's tracing subscriber, in place of Bevy's `LogPlugin`: its level filter is
//! replaced while the client runs ([`runtime_filter`], `/log_filter`).

mod debug_panel;
mod runtime_filter;

#[cfg(not(target_arch = "wasm32"))]
use bevy::log::tracing_subscriber::{fmt::writer::BoxMakeWriter, Layer};
use bevy::{
    log::{
        tracing_subscriber::{layer::SubscriberExt, EnvFilter, Registry},
        BoxedLayer,
    },
    prelude::*,
};

pub(crate) use debug_panel::LogLevelsDebugPanelPlugin;
use runtime_filter::RuntimeFilter;

/// How the client logs from its first line.
pub struct Logging {
    /// The startup filter, in `EnvFilter` syntax: `/log_filter startup` restores it.
    pub filter: String,
    /// Layers beside the outputs that take every event the level filter passes: the benchmark
    /// log and the profiler.
    pub record_layer: Option<BoxedLayer>,
    /// The session log, written beside stderr without colours.
    #[cfg(not(target_arch = "wasm32"))]
    pub session_log: Option<BoxMakeWriter>,
}

impl Logging {
    /// Installs the global subscriber and the `log` bridge, and inserts [`LogFilter`].
    pub(crate) fn install(self, app: &mut App) {
        #[cfg(feature = "performance-profiler")]
        {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                eprintln!("{}", tracing_error::SpanTrace::capture());
                previous(info);
            }));
        }

        let startup = EnvFilter::builder().parse_lossy(&self.filter);
        let startup_directives = startup.to_string();
        let filter = RuntimeFilter::new(startup);

        let subscriber = Registry::default()
            .with(self.record_layer)
            .with(filter.clone());
        #[cfg(feature = "performance-profiler")]
        let subscriber = subscriber.with(tracing_error::ErrorLayer::default());

        #[cfg(not(target_arch = "wasm32"))]
        {
            let stderr = bevy::log::tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
            let session_log = self.session_log.map(|writer| {
                bevy::log::tracing_subscriber::fmt::layer()
                    .with_writer(writer)
                    .with_ansi(false)
            });
            // Bevy's renderer marks each frame for Tracy with an info event the outputs omit
            let subscriber = subscriber.with(stderr.and_then(session_log).with_filter(
                bevy::log::tracing_subscriber::filter::filter_fn(|metadata| {
                    metadata.fields().field("tracy.frame_mark").is_none()
                }),
            ));
            #[cfg(feature = "tracy")]
            let subscriber = subscriber.with(tracing_tracy::TracyLayer::default());
            set_global(subscriber);
        }
        #[cfg(target_arch = "wasm32")]
        set_global(subscriber.with(tracing_wasm::WASMLayer::new(
            tracing_wasm::WASMLayerConfig::default(),
        )));

        app.insert_resource(LogFilter {
            current: startup_directives.clone(),
            startup: startup_directives,
            filter,
        });
    }
}

fn set_global(subscriber: impl tracing::Subscriber + Send + Sync + 'static) {
    let logger_already_set = tracing_log::LogTracer::init().is_err();
    let subscriber_already_set = tracing::subscriber::set_global_default(subscriber).is_err();
    if logger_already_set {
        error!("Could not set the global logger: it is already set");
    }
    if subscriber_already_set {
        error!("Could not set the global tracing subscriber: it is already set");
    }
}

/// The level filter, replaced while the client runs.
#[derive(Resource)]
pub(crate) struct LogFilter {
    /// the startup filter's directives, as parsed
    startup: String,
    /// the current filter's directives, as parsed
    current: String,
    filter: RuntimeFilter,
}

impl LogFilter {
    pub(crate) fn startup(&self) -> &str {
        &self.startup
    }

    pub(crate) fn current(&self) -> &str {
        &self.current
    }

    /// Replaces the filter with `directives` (`RUST_LOG` syntax). Rejects the whole string on
    /// any invalid directive and keeps the current filter. Runs on the engine's own thread, which
    /// may wait for the filter's lock.
    pub(crate) fn set(&mut self, directives: &str) -> Result<(), String> {
        let filter = EnvFilter::builder()
            .parse(directives)
            .map_err(|e| format!("invalid filter `{directives}`: {e}"))?;
        self.apply(filter);
        Ok(())
    }

    /// Restores the startup filter.
    pub(crate) fn reset(&mut self) {
        self.apply(EnvFilter::builder().parse_lossy(&self.startup));
    }

    fn apply(&mut self, filter: EnvFilter) {
        self.current = filter.to_string();
        self.filter.replace(filter);
    }
}

#[cfg(test)]
mod tests {
    use bevy::log::tracing_subscriber::layer::SubscriberExt;

    use super::*;

    fn log_filter(startup: &str) -> LogFilter {
        let filter = EnvFilter::builder().parse_lossy(startup);
        LogFilter {
            startup: filter.to_string(),
            current: filter.to_string(),
            filter: RuntimeFilter::new(filter),
        }
    }

    /// Runs `test` under a subscriber filtered by `filter`'s live level filter.
    fn with_subscriber(filter: RuntimeFilter, test: impl FnOnce()) {
        let subscriber = Registry::default().with(filter);
        tracing::subscriber::with_default(subscriber, test);
    }

    fn comms_debug() -> bool {
        tracing::enabled!(target: "comms", tracing::Level::DEBUG)
    }

    fn scene_runner_info() -> bool {
        tracing::enabled!(target: "scene_runner", tracing::Level::INFO)
    }

    #[test]
    fn directives_replace_the_filter_and_startup_restores_it() {
        let mut filter = log_filter("info");
        with_subscriber(filter.filter.clone(), || {
            assert!(!comms_debug());
            filter.set("warn,comms=debug").unwrap();
            assert!(comms_debug());
            assert!(!scene_runner_info());
            filter.reset();
            assert!(!comms_debug());
            assert!(scene_runner_info());
            assert_eq!(filter.current(), filter.startup());
        });
    }

    #[test]
    fn an_invalid_directive_keeps_the_current_filter() {
        let mut filter = log_filter("info");
        with_subscriber(filter.filter.clone(), || {
            filter.set("comms=debug").unwrap();
            let current = filter.current().to_owned();
            assert!(filter.set("comms=loud").is_err());
            assert!(comms_debug());
            assert_eq!(filter.current(), current);
        });
    }
}
