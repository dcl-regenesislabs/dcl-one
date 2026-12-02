//! The engine's tracing subscriber, in place of Bevy's `LogPlugin`: its level filter is
//! reloaded while the client runs, one level per category ([`matrix`]), and the human-facing
//! outputs drop repeated messages ([`debounce`]).

mod debounce;
mod debug_panel;
mod matrix;

use std::{sync::Arc, time::Duration};

#[cfg(not(target_arch = "wasm32"))]
use bevy::log::tracing_subscriber::fmt::writer::BoxMakeWriter;
use bevy::{
    log::{
        tracing_subscriber::{
            layer::{Layered, SubscriberExt},
            reload, EnvFilter, Layer, Registry,
        },
        BoxedLayer,
    },
    prelude::*,
};
use tracing::level_filters::LevelFilter;

use debounce::{Debounce, DebounceFilter};
pub(crate) use debug_panel::LogLevelsDebugPanelPlugin;
use matrix::LevelMatrix;

type FilterHandle = reload::Handle<EnvFilter, Layered<Option<BoxedLayer>, Registry>>;

/// How the client logs from its first line.
pub struct Logging {
    /// The startup filter, in `EnvFilter` syntax. Each category's level starts here.
    pub filter: String,
    /// Layers that take every event the level filter passes, repeats included: the benchmark
    /// log and the profiler.
    pub record_layer: fn(&mut App) -> Option<BoxedLayer>,
    /// The session log, written beside stderr without colours and debounced like it.
    #[cfg(not(target_arch = "wasm32"))]
    pub session_log: Option<BoxMakeWriter>,
}

impl Logging {
    /// Installs the global subscriber and the `log` bridge, and inserts [`LogLevels`].
    pub(crate) fn install(self, app: &mut App) {
        #[cfg(feature = "performance-profiler")]
        {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                eprintln!("{}", tracing_error::SpanTrace::capture());
                previous(info);
            }));
        }

        let matrix = LevelMatrix::new(&self.filter);
        let (filter, handle) =
            reload::Layer::new(EnvFilter::builder().parse_lossy(matrix.filter()));
        let debounce = Arc::new(Debounce::new(debounce::DEFAULT_WINDOW));

        let subscriber = Registry::default()
            .with((self.record_layer)(app))
            .with(filter);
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
            let subscriber = subscriber.with(
                stderr
                    .and_then(session_log)
                    .with_filter(DebounceFilter(debounce.clone())),
            );
            #[cfg(feature = "tracy")]
            let subscriber = subscriber.with(tracing_tracy::TracyLayer::default());
            set_global(subscriber);
        }
        #[cfg(target_arch = "wasm32")]
        set_global(
            subscriber.with(
                tracing_wasm::WASMLayer::new(tracing_wasm::WASMLayerConfig::default())
                    .with_filter(DebounceFilter(debounce.clone())),
            ),
        );

        app.insert_resource(LogLevels {
            matrix,
            handle,
            debounce,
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

/// The level of each category and the debounce window, changed while the client runs.
#[derive(Resource)]
pub(crate) struct LogLevels {
    matrix: LevelMatrix,
    handle: FilterHandle,
    debounce: Arc<Debounce>,
}

impl LogLevels {
    /// Sets a category's level (`None`: the startup filter's) and reloads the filter. The level
    /// is kept only once the reloaded filter is in effect.
    pub(crate) fn set(&mut self, category: &str, level: Option<LevelFilter>) -> Result<(), String> {
        let mut matrix = self.matrix.clone();
        matrix.set(category, level)?;
        self.handle
            .reload(EnvFilter::builder().parse_lossy(matrix.filter()))
            .map_err(|e| format!("could not reload the log filter: {e}"))?;
        self.matrix = matrix;
        Ok(())
    }

    pub(crate) fn set_debounce_window(&self, window: Duration) {
        self.debounce.set_window(window);
    }
}
