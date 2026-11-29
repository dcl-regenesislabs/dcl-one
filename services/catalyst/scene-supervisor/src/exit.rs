//! The supervisor's exit codes, which the controller's restart budget reads from the
//! container's last termination. The supervisor's exit closes the engine's stdin, and the
//! engine then exits too.

/// SIGTERM, or `409 superseded` after `remove-scene`: not a failure.
pub const DONE: i32 = 0;
/// A setup error before the control channel opens (bad configuration or annotations).
pub const SETUP: i32 = 1;
/// `scene-broken`: the scene failed at runtime; a restart may recover it.
pub const SCENE_BROKEN: i32 = 75;
/// A fatal refusal: the mint endpoint refused this pod (`400`, a second `401`, `403`, a
/// response that breaks the contract or names another scene) or the engine answered
/// `scene-failed`. Retrying in the same pod gets the same answer.
pub const FATAL: i32 = 78;
