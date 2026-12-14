//! The supervisor's exit codes, which the controller reads from the container's last
//! termination. The supervisor's exit closes the engine's stdin, and the engine then exits too.
//!
//! | Code | When | Then |
//! |---|---|---|
//! | 0 | `409 superseded`, after `remove-scene` | the scene is done |
//! | 1 | a setup error, or the engine bridge or the health listener stopping | the kubelet restarts the supervisor |
//! | 75 | `scene-broken` | the kubelet restarts the supervisor |
//! | 78 | a fatal refusal from the mint endpoint, or `scene-failed` | the controller stamps `multiplayer.decentraland.org/failed-at` and keeps the pod for the failure cooldown, then deletes it and replaces it while the room has players |
//! | 143 | SIGTERM or SIGINT | the kubelet restarts the supervisor |
//!
//! A kubelet restart never fails the pod. After a 78 the kubelet still restarts the supervisor:
//! once the pod is stamped, its next mint is refused `409 terminating` and it exits 78 again,
//! under the kubelet's back-off, until the controller deletes the pod. A restart that mints
//! before the stamp lands runs the scene until that refusal.

/// `409 superseded`, after `remove-scene`. The only clean completion.
pub const SUPERSEDED: i32 = 0;
/// A setup error (bad configuration or annotations), or the engine bridge or the health
/// listener stopping.
pub const SETUP: i32 = 1;
/// `scene-broken`: the scene failed at runtime; a restart may recover it.
pub const SCENE_BROKEN: i32 = 75;
/// A fatal refusal: the mint endpoint refused this pod (`400`, a second `401`, `403`
/// `not-assigned` or `image-not-pinned`, `409 terminating`, a `409 stale-engine` that outlasts its
/// retries, a response that breaks the contract or names another scene) or the engine answered
/// `scene-failed`.
pub const FATAL: i32 = 78;
/// SIGTERM or SIGINT (128 + 15), so a probe kill never reads as a completion.
pub const TERMINATED: i32 = 143;
