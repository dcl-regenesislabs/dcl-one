#![forbid(unsafe_code)]

mod badges;
pub mod crash;
#[cfg(not(target_arch = "wasm32"))]
pub mod crash_marker;
#[cfg(all(not(target_arch = "wasm32"), feature = "crash-reports"))]
pub mod crash_sentry;
pub mod data_definition;
pub mod feature_flags;
pub mod frame;
pub mod in_world;
pub mod loading;
pub mod metrics;
pub mod page_events;
pub mod primary_player_parcel_position;
#[cfg(not(target_arch = "wasm32"))]
mod private_text;
mod reactions;
pub mod segment_system;
mod settings_snapshot;
