#![forbid(unsafe_code)]

pub mod asset_cache;
pub mod autopilot;
pub mod base_domain;
pub mod bounds_calc;
pub mod dynamics;
pub mod feature_flags;
pub mod frame;
pub mod gateway;
pub mod gpu_time;
pub mod inputs;
pub mod log_fields;
pub mod memory;
#[cfg(test)]
mod memory_tests;
pub mod movement_clip;
pub mod partition;
pub mod perf;
pub mod platform_ban;
pub mod profile;
pub mod rpc;
pub mod runtime_analytics;
#[cfg(not(target_arch = "wasm32"))]
pub mod scene_http;
pub mod scrub;
pub mod sets;
pub mod sky_preset;
pub mod structs;
pub mod sync;
pub mod terrain;
pub mod token_bucket;
pub mod trusted_realm;
pub mod util;

/// Panics on debug builds but only logs an error on release builds
#[macro_export]
macro_rules! debug_panic {
    ($($content:expr),+) => {
        debug_panic!(keyword: return, $($content),+);
    };
    (keyword: $branch:tt, $($content:expr),+) => {
        #[cfg(debug_assertions)]
        panic!($($content),+);
        #[cfg(not(debug_assertions))]
        {
            error!($($content),+);
            $branch;
        }
    };
}

pub mod client_login;
