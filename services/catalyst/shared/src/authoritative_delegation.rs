//! The delegations the authoritative key signs for a hosted scene: a fresh ephemeral key bound
//! by a signed claim to one `(world, scene id, parcel)` until an expiration. The envelope is
//! base64 JSON `{v: 1, ephemeral: {privateKey, publicKey, address}, scope: {payload, signature}}`.
//!
//! - Storage: `Decentraland Authoritative Storage Delegation`, the claim world-storage verifies
//!   (`worlds::storage::delegation`), minted by `worlds::scene_state` and `multiplayer`.
//! - Credits: `Decentraland Authoritative Delegation` with `Audience: credits`, the claim
//!   Shop verifies before paying a scene reward.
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
/// so none can inject a claim line, and the expiration as JavaScript's `toISOString`. With an
/// `assignment`, a last `Assignment:` line binds the claim to that one run of the scene.
pub fn audience_claim_payload(
    audience: &str,
    ephemeral_address: &str,
    scope: &DelegationScope,
    assignment: Option<&str>,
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
    let mut payload = format!(
        "{DELEGATION_PREFIX}\nAudience: {audience}\nEphemeral: {ephemeral}\nWorld: {world}\nSceneId: {}\nParcel: {}\nExpiration: {}",
        scope.scene_id,
        scope.parcel,
        expiration.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    if let Some(assignment) = assignment {
        anyhow::ensure!(
            is_claim_assignment(assignment),
            "invalid delegation claim assignment"
        );
        payload.push_str("\nAssignment: ");
        payload.push_str(assignment);
    }
    Ok(payload)
}

/// An assignment id a claim can carry: 1 to 128 ASCII letters, digits, `:`, `_` or `-`.
pub fn is_claim_assignment(assignment: &str) -> bool {
    (1..=128).contains(&assignment.len())
        && assignment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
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

/// A credits delegation for `scope` and one `assignment`: its own ephemeral, never the storage
/// one, since a signed fetch does not cover the host.
pub fn mint_credits_envelope(
    authoritative: &Wallet,
    scope: &DelegationScope,
    assignment: &str,
    ttl: std::time::Duration,
    now: DateTime<Utc>,
) -> Result<String> {
    let ephemeral = Wallet::random().context("generating the ephemeral key")?;
    let payload = audience_claim_payload(
        CREDITS_AUDIENCE,
        &ephemeral.address(),
        scope,
        Some(assignment),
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

/// The longest `x-authoritative-scope` header a verifier reads.
pub const MAX_SCOPE_HEADER_BYTES: usize = 4096;

/// A verified audience claim: the scene it lets its ephemeral key act for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedClaim {
    pub scope: DelegationScope,
    pub assignment: Option<String>,
    pub expiration: DateTime<Utc>,
}

/// Verifies an `x-authoritative-scope` header (base64 JSON `{payload, signature}`) carrying an
/// [`audience_claim_payload`] claim: the prefix line, then each field once and no other line, the
/// `audience`, an `Ephemeral` that is the request's `signer`, values in their claim formats, an
/// expiration after `now` and at most `max_ttl` past it, and an EIP-191 signature by one of
/// `trusted`. The reason never echoes the header.
pub fn verify_audience_claim(
    header: &str,
    audience: &str,
    signer: &str,
    trusted: &[String],
    max_ttl: chrono::Duration,
    now: DateTime<Utc>,
) -> std::result::Result<VerifiedClaim, &'static str> {
    if trusted.is_empty() {
        return Err("no trusted root is configured");
    }
    if header.len() > MAX_SCOPE_HEADER_BYTES {
        return Err("scope header too large");
    }
    let decoded = BASE64
        .decode(header.trim())
        .map_err(|_| "scope header is not base64")?;
    let scope: serde_json::Value =
        serde_json::from_slice(&decoded).map_err(|_| "scope header is not json")?;
    let (Some(payload), Some(signature)) = (
        scope.get("payload").and_then(|v| v.as_str()),
        scope.get("signature").and_then(|v| v.as_str()),
    ) else {
        return Err("scope missing payload or signature");
    };

    const FIELDS: [&str; 7] = [
        "Audience: ",
        "Ephemeral: ",
        "World: ",
        "SceneId: ",
        "Parcel: ",
        "Expiration: ",
        "Assignment: ",
    ];
    let mut lines = payload.split('\n');
    if lines.next() != Some(DELEGATION_PREFIX) {
        return Err("claim has the wrong prefix");
    }
    let mut values: [Option<&str>; FIELDS.len()] = [None; FIELDS.len()];
    for line in lines {
        let index = FIELDS
            .iter()
            .position(|field| line.starts_with(field))
            .ok_or("claim has an unknown line")?;
        if values[index]
            .replace(&line[FIELDS[index].len()..])
            .is_some()
        {
            return Err("claim repeats a field");
        }
    }
    let [
        Some(claimed_audience),
        Some(ephemeral),
        Some(world),
        Some(scene_id),
        Some(parcel),
        Some(expiration),
        assignment,
    ] = values
    else {
        return Err("claim is missing a field");
    };
    if claimed_audience != audience {
        return Err("claim is for another audience");
    }
    if !ephemeral.eq_ignore_ascii_case(signer) {
        return Err("claim does not name the request signer");
    }
    if !(is_claim_world(world) && is_claim_scene_id(scene_id) && is_claim_parcel(parcel)) {
        return Err("claim location is malformed");
    }
    if assignment.is_some_and(|a| !is_claim_assignment(a)) {
        return Err("claim assignment is malformed");
    }
    let expiration = DateTime::parse_from_rfc3339(expiration)
        .map_err(|_| "claim expiration is unreadable")?
        .with_timezone(&Utc);
    if expiration <= now {
        return Err("claim expired");
    }
    if expiration > now + max_ttl {
        return Err("claim expires too far ahead");
    }
    let recovered = recover_personal_signer(payload.as_bytes(), signature)
        .ok_or("claim signature is unreadable")?;
    if !trusted.iter().any(|t| t.eq_ignore_ascii_case(&recovered)) {
        return Err("claim not signed by a trusted root");
    }
    Ok(VerifiedClaim {
        scope: DelegationScope {
            world: world.to_string(),
            scene_id: scene_id.to_string(),
            parcel: parcel.to_string(),
        },
        assignment: assignment.map(str::to_string),
        expiration,
    })
}

/// The EIP-191 signer of `message`: 65 hex bytes with `v` in {0, 1, 27, 28}.
fn recover_personal_signer(message: &[u8], signature: &str) -> Option<String> {
    let bytes = hex::decode(signature.strip_prefix("0x").unwrap_or(signature)).ok()?;
    if bytes.len() != 65 {
        return None;
    }
    let parity = match bytes[64] {
        0 | 27 => false,
        1 | 28 => true,
        _ => return None,
    };
    alloy_primitives::Signature::from_bytes_and_parity(&bytes[..64], parity)
        .recover_address_from_msg(message)
        .ok()
        .map(|address| format!("{address:#x}"))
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
            None,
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
            assert!(audience_claim_payload("credits", address, &bad, None, at()).is_err());
        }
        assert!(audience_claim_payload("Credits", address, &scope(), None, at()).is_err());
        assert!(audience_claim_payload("credits", "0x12", &scope(), None, at()).is_err());
        for bad in ["", "a\nWorld: b", "a b", &"a".repeat(129)] {
            assert!(
                audience_claim_payload("credits", address, &scope(), Some(bad), at()).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn an_assignment_is_the_claim_last_line() {
        let payload = audience_claim_payload(
            "credits",
            "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf",
            &scope(),
            Some("6d1f7d58-0f4e-4bd0-9d8e-3c1f5f0d6b9a:1795000000000"),
            at(),
        )
        .unwrap();
        assert!(
            payload.ends_with(
                "\nExpiration: 2026-11-28T12:00:00.000Z\nAssignment: 6d1f7d58-0f4e-4bd0-9d8e-3c1f5f0d6b9a:1795000000000"
            ),
            "{payload}"
        );
    }

    #[test]
    fn credits_envelope_carries_a_signed_claim_for_its_own_ephemeral() {
        let root = Wallet::from_hex(KEY).unwrap();
        let encoded = mint_credits_envelope(
            &root,
            &scope(),
            "run:1",
            std::time::Duration::from_secs(900),
            at(),
        )
        .unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&BASE64.decode(encoded).unwrap()).unwrap();
        assert_eq!(json["v"], 1);
        let payload = json["scope"]["payload"].as_str().unwrap();
        assert!(payload.starts_with("Decentraland Authoritative Delegation\nAudience: credits\n"));
        assert!(payload.ends_with("\nAssignment: run:1"));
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

    fn verify(
        header: &str,
        signer: &str,
        trusted: &str,
    ) -> std::result::Result<VerifiedClaim, &'static str> {
        verify_audience_claim(
            header,
            CREDITS_AUDIENCE,
            signer,
            &[trusted.to_string()],
            chrono::Duration::minutes(16),
            at(),
        )
    }

    #[test]
    fn a_minted_credits_claim_verifies_for_its_own_ephemeral_only() {
        let root = Wallet::from_hex(KEY).unwrap();
        let encoded = mint_credits_envelope(
            &root,
            &scope(),
            "assignment-1",
            std::time::Duration::from_secs(900),
            at(),
        )
        .unwrap();
        let envelope: serde_json::Value =
            serde_json::from_slice(&BASE64.decode(&encoded).unwrap()).unwrap();
        let ephemeral = envelope["ephemeral"]["address"].as_str().unwrap();
        let header = BASE64.encode(envelope["scope"].to_string());

        let claim = verify(&header, ephemeral, &root.address()).unwrap();
        assert_eq!(claim.scope.world, "boedo.dcl.eth");
        assert_eq!(claim.scope.scene_id, "bafkreiscene");
        assert_eq!(claim.scope.parcel, "-3,4");
        assert_eq!(claim.assignment.as_deref(), Some("assignment-1"));

        let other = "0x00000000000000000000000000000000000000aa";
        assert_eq!(
            verify(&header, other, &root.address()),
            Err("claim does not name the request signer")
        );
        assert_eq!(
            verify(&header, ephemeral, other),
            Err("claim not signed by a trusted root")
        );
        assert!(
            verify_audience_claim(
                &header,
                "storage",
                ephemeral,
                &[root.address()],
                chrono::Duration::minutes(16),
                at()
            )
            .is_err()
        );
        let later = at() + chrono::Duration::minutes(15);
        assert_eq!(
            verify_audience_claim(
                &header,
                CREDITS_AUDIENCE,
                ephemeral,
                &[root.address()],
                chrono::Duration::minutes(16),
                later
            ),
            Err("claim expired")
        );
        assert_eq!(
            verify_audience_claim(
                &header,
                CREDITS_AUDIENCE,
                ephemeral,
                &[root.address()],
                chrono::Duration::minutes(5),
                at()
            ),
            Err("claim expires too far ahead")
        );
        assert_eq!(
            verify_audience_claim(
                &header,
                CREDITS_AUDIENCE,
                ephemeral,
                &[],
                chrono::Duration::minutes(16),
                at()
            ),
            Err("no trusted root is configured")
        );
    }

    #[test]
    fn a_tampered_or_storage_claim_is_refused() {
        let root = Wallet::from_hex(KEY).unwrap();
        let encoded = mint_credits_envelope(
            &root,
            &scope(),
            "a",
            std::time::Duration::from_secs(900),
            at(),
        )
        .unwrap();
        let envelope: serde_json::Value =
            serde_json::from_slice(&BASE64.decode(&encoded).unwrap()).unwrap();
        let ephemeral = envelope["ephemeral"]["address"].as_str().unwrap();
        let mut scope_json = envelope["scope"].clone();
        let moved = scope_json["payload"]
            .as_str()
            .unwrap()
            .replace("Parcel: -3,4", "Parcel: 0,0");
        scope_json["payload"] = moved.into();
        let header = BASE64.encode(scope_json.to_string());
        assert_eq!(
            verify(&header, ephemeral, &root.address()),
            Err("claim not signed by a trusted root")
        );

        let storage =
            mint_envelope(&root, &scope(), std::time::Duration::from_secs(900), at()).unwrap();
        let storage: serde_json::Value =
            serde_json::from_slice(&BASE64.decode(&storage).unwrap()).unwrap();
        let header = BASE64.encode(storage["scope"].to_string());
        let ephemeral = storage["ephemeral"]["address"].as_str().unwrap();
        assert_eq!(
            verify(&header, ephemeral, &root.address()),
            Err("claim has the wrong prefix")
        );
        assert_eq!(
            verify("not base64!", ephemeral, &root.address()),
            Err("scope header is not base64")
        );
    }
}
