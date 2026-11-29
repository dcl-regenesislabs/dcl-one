//! The supervisor's exit codes, which the controller reads from the container's last
//! termination. The supervisor's exit closes the engine's stdin, and the engine then exits too.
//!
//! | Code | When |
//! |---|---|
//! | 0 | `409 superseded`, after `remove-scene`: the scene is done |
//! | 1 | a setup error before the control channel opens |
//! | 75 | `scene-broken` |
//! | 78 | a fatal refusal from the mint endpoint, or `scene-failed` |
//! | 143 | SIGTERM or SIGINT |
//!
//! The controller counts every code but 0 and 78 as a restart.

/// `409 superseded`, after `remove-scene`. The only clean completion.
pub const SUPERSEDED: i32 = 0;
/// A setup error before the control channel opens (bad configuration or annotations).
pub const SETUP: i32 = 1;
/// `scene-broken`: the scene failed at runtime; a restart may recover it.
pub const SCENE_BROKEN: i32 = 75;
/// A fatal refusal: the mint endpoint refused this pod (`400`, a second `401`, `403`, a
/// `stale-engine` that outlasts its retries, a response that breaks the contract or names
/// another scene) or the engine answered `scene-failed`.
pub const FATAL: i32 = 78;
/// SIGTERM or SIGINT (128 + 15), so a probe kill never reads as a completion.
pub const TERMINATED: i32 = 143;
