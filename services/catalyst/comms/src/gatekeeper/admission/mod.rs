//! Admission: who may join which room. The scene, server-scene, world and
//! island tokens (`handlers`, `world_mint`, `cluster`), the multiplayer controller's strict
//! scene room reads (`scene_rooms`), the participant
//! removal of the `/ws` connector's kicks (`island_kick`), the Pulse room
//! authority (`relay_authority`) and the island refresh (`island_refresh`),
//! over the scene and world identity of `scene`.

pub(crate) mod avatar_policy;
pub mod cluster;
pub mod functions;
pub mod handlers;
pub mod island_kick;
pub mod island_refresh;
pub mod relay_authority;
pub mod scene;
pub mod scene_rooms;
pub(crate) mod world_capacity;
pub mod world_mint;
