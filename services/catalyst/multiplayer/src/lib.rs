//! The `multiplayer-hosting` controller: one headless engine pod per `authoritativeMultiplayer`
//! scene, created and deleted from room joins and leaves, and the mint endpoint that hands a
//! scene pod its room adapter, delegations and Pulse grant. It holds the authoritative key and no
//! state of its own: every fact about a hosted scene is on its pod. Design:
//! `docs/adr/2026-11-28-multiplayer-hosting-pod-per-scene.md`; contracts:
//! `docs/comms/multiplayer-hosting-channels.md`.
//!
//! - [`assignment`]: the scene a pod hosts, its deterministic name, labels and annotations;
//! - [`content`]: the entity and whether it is still active, from the content servers;
//! - [`gatekeeper`]: the signed `POST /get-server-scene-adapter`, strict room rosters and the
//!   occupied scene rooms;
//! - [`guards`]: start caps (a share for retries), the scene pod cap, failure cooldown, allowed
//!   and denied realms, the verdict cache;
//! - [`pods`]: the pod spec and the cluster calls;
//! - [`controller`]: room events and reconciliation;
//! - [`mint`]: `POST /internal/multiplayer-hosting/v1/credentials`;
//! - [`grant`]: the Pulse scene-listener grant;
//! - [`config`], [`metrics`].

// A silently truncated, wrapped or rounded cast is a bug.
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss
)]

pub(crate) use catalyst_comms as comms;
pub(crate) use catalyst_shared as shared;

pub mod assignment;
pub mod config;
pub mod content;
pub mod controller;
pub mod gatekeeper;
pub mod grant;
pub mod guards;
pub mod metrics;
pub mod mint;
pub mod pods;

pub use comms::protocol::bus::room_events::SUBJECT as ROOM_EVENTS_SUBJECT;

/// The fixed message for an authoritative key that does not parse: never the parser's text.
pub const INVALID_KEY: &str = "the authoritative key is not a 32-byte hex secp256k1 key";

/// Parses the authoritative key once; the error never carries key material.
pub fn parse_authoritative_key(raw: &str) -> anyhow::Result<dcl_auth::Wallet> {
    dcl_auth::Wallet::from_hex(raw).map_err(|_| anyhow::anyhow!(INVALID_KEY))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_bad_key_error_names_no_key_material() {
        let raw = "zz11223344556677";
        let error = super::parse_authoritative_key(raw).unwrap_err().to_string();
        assert_eq!(error, super::INVALID_KEY);
        assert!(!error.contains("zz"));
    }
}
