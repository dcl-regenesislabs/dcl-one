//! The delegations the authoritative key signs for a hosted scene: a fresh ephemeral key bound
//! by a signed claim to one `(world, scene id, parcel)` until an expiration. The envelope is
//! base64 JSON `{v: 1, ephemeral: {privateKey, publicKey, address}, scope: {payload, signature}}`.
//!
//! - Storage: `Decentraland Authoritative Storage Delegation`, the claim world-storage verifies
//!   (`worlds::storage::delegation`), minted by `worlds::scene_state` and `multiplayer-hosting`.
//! - Credits: `Decentraland Authoritative Delegation` with `Audience: credits`, the claim
//!   credits-server verifies (sdk-multiplayer-server `src/logic/authoritative-delegation.ts`).
//!   The prefixes differ, so neither claim parses as the other.

use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, SecondsFormat, Utc};

use crate::auth::wallet::Wallet;

pub const STORAGE_DELEGATION_PREFIX: &str = "Decentraland Authoritative Storage Delegation";

pub const DELEGATION_PREFIX: &str = "Decentraland Authoritative Delegation";

pub const CREDITS_AUDIENCE: &str = "credits";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationScope {
    /// The storage realm, lowercase: the world name, or `main` for Genesis City.
    pub world: String,
    pub scene_id: String,
    pub parcel: String,
}

/// The storage claim text the authoritative signer signs.
pub fn claim_payload(
    ephemeral_address: &str,
    world: &str,
    scene_id: &str,
    parcel: &str,
    expiration: DateTime<Utc>,
) -> String {
    format!(
        "{STORAGE_DELEGATION_PREFIX}\nEphemeral: {ephemeral_address}\nWorld: {world}\nSceneId: {scene_id}\nParcel: {parcel}\nExpiration: {}",
        expiration.to_rfc3339()
    )
}

/// The credits claim, as the legacy service builds it: each value checked against its format,
/// so none can inject a claim line, and the expiration as JavaScript's `toISOString`.
pub fn audience_claim_payload(
    audience: &str,
    ephemeral_address: &str,
    scope: &DelegationScope,
    expiration: DateTime<Utc>,
) -> Result<String> {
    let world = scope.world.to_lowercase();
    let ephemeral = ephemeral_address.to_lowercase();
    anyhow::ensure!(
        !audience.is_empty()
            && audience
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "invalid delegation claim audience"
    );
    anyhow::ensure!(
        ephemeral.len() == 42
            && ephemeral.starts_with("0x")
            && ephemeral[2..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "invalid delegation claim ephemeral address"
    );
    anyhow::ensure!(
        is_claim_world(&world),
        "invalid delegation claim world name"
    );
    anyhow::ensure!(
        is_claim_scene_id(&scope.scene_id),
        "invalid delegation claim sceneId"
    );
    anyhow::ensure!(
        is_claim_parcel(&scope.parcel),
        "invalid delegation claim parcel"
    );
    Ok(format!(
        "{DELEGATION_PREFIX}\nAudience: {audience}\nEphemeral: {ephemeral}\nWorld: {world}\nSceneId: {}\nParcel: {}\nExpiration: {}",
        scope.scene_id,
        scope.parcel,
        expiration.to_rfc3339_opts(SecondsFormat::Millis, true)
    ))
}

/// `^[a-z0-9][a-z0-9._-]*$`, lowercase.
pub fn is_claim_world(world: &str) -> bool {
    let mut bytes = world.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

/// `^[A-Za-z0-9-]+$`.
pub fn is_claim_scene_id(scene_id: &str) -> bool {
    !scene_id.is_empty()
        && scene_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `^-?\d{1,10},-?\d{1,10}$`.
pub fn is_claim_parcel(parcel: &str) -> bool {
    let coordinate = |s: &str| {
        let digits = s.strip_prefix('-').unwrap_or(s);
        (1..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    };
    parcel
        .split_once(',')
        .is_some_and(|(x, y)| coordinate(x) && coordinate(y))
}

/// A storage delegation for `scope`, signed by `authoritative`, valid for `ttl` from `now`.
pub fn mint_envelope(
    authoritative: &Wallet,
    scope: &DelegationScope,
    ttl: std::time::Duration,
    now: DateTime<Utc>,
) -> Result<String> {
    let ephemeral = Wallet::random().context("generating the ephemeral key")?;
    let payload = claim_payload(
        &ephemeral.address(),
        &scope.world,
        &scope.scene_id,
        &scope.parcel,
        expires(now, ttl),
    );
    envelope(authoritative, &ephemeral, payload)
}

/// A credits delegation for `scope`: its own ephemeral, never the storage one, since a signed
/// fetch does not cover the host.
pub fn mint_credits_envelope(
    authoritative: &Wallet,
    scope: &DelegationScope,
    ttl: std::time::Duration,
    now: DateTime<Utc>,
) -> Result<String> {
    let ephemeral = Wallet::random().context("generating the ephemeral key")?;
    let payload = audience_claim_payload(
        CREDITS_AUDIENCE,
        &ephemeral.address(),
        scope,
        expires(now, ttl),
    )?;
    envelope(authoritative, &ephemeral, payload)
}

fn expires(now: DateTime<Utc>, ttl: std::time::Duration) -> DateTime<Utc> {
    now + chrono::Duration::seconds(crate::casts::saturating_i64(ttl.as_secs()))
}

fn envelope(authoritative: &Wallet, ephemeral: &Wallet, payload: String) -> Result<String> {
    let signature = authoritative
        .sign_message(payload.as_bytes())
        .context("signing the delegation claim")?;
    let envelope = serde_json::json!({
        "v": 1,
        "ephemeral": {
            "privateKey": ephemeral.private_key_hex(),
            "publicKey": ephemeral.public_key_hex(),
            "address": ephemeral.address(),
        },
        "scope": { "payload": payload, "signature": signature },
    });
    Ok(BASE64.encode(envelope.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0000000000000000000000000000000000000000000000000000000000000001";

    fn scope() -> DelegationScope {
        DelegationScope {
            world: "Boedo.dcl.eth".into(),
            scene_id: "bafkreiscene".into(),
            parcel: "-3,4".into(),
        }
    }

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-28T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    /// The legacy service's claim, byte for byte.
    #[test]
    fn credits_claim_is_the_legacy_text() {
        let payload = audience_claim_payload(
            "credits",
            "0x7E5F4552091A69125D5DFCB7B8C2659029395BDF",
            &scope(),
            at() + chrono::Duration::minutes(15),
        )
        .unwrap();
        assert_eq!(
            payload,
            "Decentraland Authoritative Delegation\nAudience: credits\nEphemeral: 0x7e5f4552091a69125d5dfcb7b8c2659029395bdf\nWorld: boedo.dcl.eth\nSceneId: bafkreiscene\nParcel: -3,4\nExpiration: 2026-11-28T12:15:00.000Z"
        );
    }

    #[test]
    fn a_value_that_could_inject_a_line_is_refused() {
        let address = "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf";
        for bad in [
            DelegationScope {
                world: "a\nWorld: b".into(),
                ..scope()
            },
            DelegationScope {
                scene_id: "x\ny".into(),
                ..scope()
            },
            DelegationScope {
                parcel: "1, 2".into(),
                ..scope()
            },
            DelegationScope {
                world: "".into(),
                ..scope()
            },
        ] {
            assert!(audience_claim_payload("credits", address, &bad, at()).is_err());
        }
        assert!(audience_claim_payload("Credits", address, &scope(), at()).is_err());
        assert!(audience_claim_payload("credits", "0x12", &scope(), at()).is_err());
    }

    #[test]
    fn credits_envelope_carries_a_signed_claim_for_its_own_ephemeral() {
        let root = Wallet::from_hex(KEY).unwrap();
        let encoded =
            mint_credits_envelope(&root, &scope(), std::time::Duration::from_secs(900), at())
                .unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&BASE64.decode(encoded).unwrap()).unwrap();
        assert_eq!(json["v"], 1);
        let payload = json["scope"]["payload"].as_str().unwrap();
        assert!(payload.starts_with("Decentraland Authoritative Delegation\nAudience: credits\n"));
        assert!(payload.contains(&format!(
            "Ephemeral: {}",
            json["ephemeral"]["address"].as_str().unwrap()
        )));
        let signer = crate::auth::recover_address(
            payload.as_bytes(),
            json["scope"]["signature"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(signer, root.address());
    }

    #[test]
    fn storage_claim_keeps_its_prefix_and_rfc3339_expiration() {
        let payload = claim_payload("0xabc", "main", "bafkreiscene", "0,0", at());
        assert_eq!(
            payload,
            "Decentraland Authoritative Storage Delegation\nEphemeral: 0xabc\nWorld: main\nSceneId: bafkreiscene\nParcel: 0,0\nExpiration: 2026-11-28T12:00:00+00:00"
        );
    }
}
