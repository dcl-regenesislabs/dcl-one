//! The Pulse scene-listener grant (channels contract "Pulse scene-listener grant"): the realm,
//! scene, parcels and engine session address a listener may observe, signed EIP-191 by the
//! authoritative key, for 60 minutes.

use chrono::{DateTime, SecondsFormat, Utc};

use crate::assignment::Parcel;

pub const HEADER: &str = "Decentraland scene listener grant";
pub const LIFETIME: chrono::Duration = chrono::Duration::minutes(60);

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Grant {
    pub payload: String,
    pub signature: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GrantError {
    #[error("the session is not an address")]
    Session,
    #[error("a grant field would break a line")]
    Field,
}

/// `0x` and 40 hex digits, lowercased.
pub fn session_address(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let hex = lower.strip_prefix("0x")?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(lower)
}

/// The payload: seven `\n`-separated lines, no trailing newline; parcels sorted by x then y;
/// `Expiration` as RFC 3339 UTC to the second with `Z`.
pub fn payload(
    realm: &str,
    scene_id: &str,
    session: &str,
    parcels: &[Parcel],
    expiration: DateTime<Utc>,
) -> Result<String, GrantError> {
    let session = session_address(session).ok_or(GrantError::Session)?;
    let realm = realm.to_lowercase();
    if [realm.as_str(), scene_id]
        .iter()
        .any(|f| f.is_empty() || f.chars().any(char::is_control))
    {
        return Err(GrantError::Field);
    }
    let mut sorted = parcels.to_vec();
    sorted.sort();
    sorted.dedup();
    if sorted.is_empty() {
        return Err(GrantError::Field);
    }
    Ok(format!(
        "{HEADER}\nVersion: 1\nRealm: {realm}\nSceneId: {scene_id}\nSession: {session}\nParcels: {}\nExpiration: {}",
        crate::assignment::join_parcels(&sorted),
        expiration.to_rfc3339_opts(SecondsFormat::Secs, true)
    ))
}

pub fn sign(
    key: &dcl_auth::Wallet,
    realm: &str,
    scene_id: &str,
    session: &str,
    parcels: &[Parcel],
    now: DateTime<Utc>,
) -> Result<Grant, GrantError> {
    let payload = payload(realm, scene_id, session, parcels, now + LIFETIME)?;
    let signature = key
        .sign_message(payload.as_bytes())
        .map_err(|_| GrantError::Field)?;
    Ok(Grant { payload, signature })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-28T12:00:00.250Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    /// The golden vector Pulse verifies against.
    #[test]
    fn payload_is_pinned() {
        let parcels = [
            Parcel { x: 1, y: 0 },
            Parcel { x: -1, y: 5 },
            Parcel { x: 1, y: -2 },
            Parcel { x: -1, y: 5 },
        ];
        assert_eq!(
            payload(
                "Boedo.DCL.eth",
                "bafkreiScene",
                "0xAbCdEf0123456789aBcDeF0123456789ABCDEF01",
                &parcels,
                at() + LIFETIME
            )
            .unwrap(),
            "Decentraland scene listener grant\nVersion: 1\nRealm: boedo.dcl.eth\nSceneId: bafkreiScene\nSession: 0xabcdef0123456789abcdef0123456789abcdef01\nParcels: -1,5;1,-2;1,0\nExpiration: 2026-11-28T13:00:00Z"
        );
    }

    #[test]
    fn refuses_a_bad_session_or_a_line_break() {
        let parcels = [Parcel { x: 0, y: 0 }];
        assert_eq!(
            payload("main", "s", "0x12", &parcels, at()),
            Err(GrantError::Session)
        );
        let address = "0x0000000000000000000000000000000000000001";
        assert_eq!(
            payload("main\nRealm: x", "s", address, &parcels, at()),
            Err(GrantError::Field)
        );
        assert_eq!(
            payload("main", "", address, &parcels, at()),
            Err(GrantError::Field)
        );
        assert_eq!(
            payload("main", "s", address, &[], at()),
            Err(GrantError::Field)
        );
    }

    #[test]
    fn the_signature_recovers_to_the_authoritative_key() {
        let key = dcl_auth::Wallet::from_hex(
            "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d",
        )
        .unwrap();
        let grant = sign(
            &key,
            "main",
            "bafkreiscene",
            "0x0000000000000000000000000000000000000001",
            &[Parcel { x: 0, y: 0 }],
            at(),
        )
        .unwrap();
        assert_eq!(grant.signature.len(), 2 + 130);
        assert_eq!(
            dcl_auth::recover_address(grant.payload.as_bytes(), &grant.signature).unwrap(),
            key.address()
        );
        assert!(!grant.payload.ends_with('\n'));
    }
}
