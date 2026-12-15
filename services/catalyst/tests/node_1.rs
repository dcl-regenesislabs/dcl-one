//! Node integration tests that need no socket budget, one binary for several files so a
//! build links few test executables. Each file stays a module named after it.
#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "test support"
)]
#![recursion_limit = "256"]

#[path = "support/db.rs"]
mod db;
#[path = "support/serve.rs"]
mod serve;

#[path = "builder_conformance.rs"]
mod builder_conformance;
#[path = "content_live.rs"]
mod content_live;
#[path = "explore_mirrors.rs"]
mod explore_mirrors;
#[path = "explore_node_origin.rs"]
mod explore_node_origin;
#[path = "explore_parity.rs"]
mod explore_parity;
#[path = "fleet_lease_takeover.rs"]
mod fleet_lease_takeover;
#[path = "fleet_limits_two_serve.rs"]
mod fleet_limits_two_serve;
#[path = "gatekeeper_policy.rs"]
mod gatekeeper_policy;
#[path = "index_process.rs"]
mod index_process;
#[path = "node_readiness.rs"]
mod node_readiness;
#[path = "notifier_parity.rs"]
mod notifier_parity;
#[path = "serve_routes_startup.rs"]
mod serve_routes_startup;
#[path = "social_live.rs"]
mod social_live;
#[path = "worlds_mirror.rs"]
mod worlds_mirror;
#[path = "worlds_name_publish.rs"]
mod worlds_name_publish;
