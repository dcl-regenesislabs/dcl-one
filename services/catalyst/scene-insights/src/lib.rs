//! Scene insights: the creator read API over the multiplayer scene telemetry store
//! ([decision](../../../../docs/adr/2026-11-29-scene-insights-server.md)). Its own deployment,
//! never linked by `serve`, holding only the store's reader password.
//!
//! - [`api`]: the signed routes (`/v1/logs`, `/v1/logs/tail`, `/v1/executions`, `/v1/metrics`,
//!   `/v1/metrics/{metric}/series`), answering errors as `{"error": reason}`, and `/health/*`
//!   on a listener of their own.
//! - [`auth`]: signed fetch with the `insights` scoped login; the scene comes from the signed
//!   `x-identity-metadata` only ([`scene::SceneTarget`]).
//! - [`access`]: who may read a scene (its `logsPermissions`, the World owner or a deployment
//!   collaborator covering it, the Genesis base parcel's LAND rights), read from the node's
//!   public content, worlds and LAND routes ([`upstream`]) and cached.
//! - [`store`] and [`queries`]: parameterised ClickHouse HTTP queries, every one bound to the
//!   deployment's scene source, the authorized scene key and a time range inside retention.
//! - [`tail`]: the live tail as server-sent events, polled from the store by insertion order, so
//!   any replica serves any stream and resumes from any other's event id.

pub mod access;
pub mod api;
pub mod auth;
pub mod config;
pub mod cursor;
pub mod error;
pub mod queries;
pub mod range;
pub mod scene;
pub mod store;
pub mod tail;
pub mod upstream;
