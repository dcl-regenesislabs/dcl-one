//! Moderation: bans, warnings, scene admins. The routes
//! (`handlers`) over the moderation relations of `social`
//! (`store`), and what a scene's admins put on its screens (`screens`).

pub mod handlers;
pub(in crate::gatekeeper) mod lobby;
pub mod maintenance;
pub mod screens;
pub mod store;

mod ban;
pub(super) mod context;
#[cfg(any(test, feature = "test-support"))]
pub use ban::test_support;
pub use ban::{BanStatus, admission_ban};
pub use store::Moderation;
