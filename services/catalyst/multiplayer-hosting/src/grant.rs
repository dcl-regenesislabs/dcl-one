//! The Pulse scene-listener grant (channels contract "Pulse scene-listener grant"): the realm,
//! scene, parcels and engine session address a listener may observe, signed EIP-191 by the
//! authoritative key. Pulse refuses an `Expiration` past 60 min + 30 s, so grants live 55 min to
//! absorb clock skew.

use chrono::{DateTime, SecondsFormat, Utc};

use crate::assignment::Parcel;

pub const HEADER: &str = "Decentraland scene listener grant";
pub const LIFETIME: chrono::Duration = chrono::Duration::minutes(55);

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

/// The payload: seven `\n`-separated lines, no trailing newline; the realm as given;
/// the session lowercased; parcels sorted by x then y;
/// `Expiration` as RFC 3339 UTC to the second with `Z`.
pub fn payload(
    realm: &str,
    scene_id: &str,
    session: &str,
    parcels: &[Parcel],
    expiration: DateTime<Utc>,
) -> Result<String, GrantError> {
    let session = session_address(session).ok_or(GrantError::Session)?;
    // The realm as players announce it to Pulse, compared exactly: never re-cased.
    if [realm, scene_id]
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
            "Decentraland scene listener grant\nVersion: 1\nRealm: Boedo.DCL.eth\nSceneId: bafkreiScene\nSession: 0xabcdef0123456789abcdef0123456789abcdef01\nParcels: -1,5;1,-2;1,0\nExpiration: 2026-11-28T12:55:00Z"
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

    /// Pulse's verifier (`comms::pulse::listener_grant::{verify, parse}` at #2797, commit
    /// c013830ed8576b31a22d4fbc91e42e74348b690e), copied here until it is on main: the signer,
    /// the seven lines in order, a lowercase session, unique parcels within the limit, and an
    /// expiration within the lifetime plus skew. The realm is compared exactly, as the #2797
    /// review changes it.
    fn pulse_verify(
        payload: &str,
        signature: &str,
        signer: &str,
        session: &str,
        now_ms: i64,
        max_parcels: usize,
    ) -> Result<(String, String, usize), &'static str> {
        const SKEW_MS: i64 = 30_000;
        const MAX_LIFETIME_MS: i64 = 60 * 60 * 1000;
        if !signature.starts_with("0x") {
            return Err("malformed");
        }
        let recovered =
            dcl_auth::recover_address(payload.as_bytes(), signature).map_err(|_| "signature")?;
        if recovered.to_ascii_lowercase() != signer {
            return Err("signer");
        }
        let mut lines = payload.split('\n');
        if lines.next() != Some(HEADER) {
            return Err("malformed");
        }
        let mut field = |name: &str| {
            lines
                .next()
                .and_then(|l| l.strip_prefix(name))
                .and_then(|l| l.strip_prefix(": "))
                .map(str::to_owned)
                .ok_or("malformed")
        };
        if field("Version")? != "1" {
            return Err("malformed");
        }
        let realm = field("Realm")?;
        let scene_id = field("SceneId")?;
        let granted = field("Session")?;
        let parcels = field("Parcels")?;
        let expiration = field("Expiration")?;
        if lines.next().is_some() || realm.is_empty() || scene_id.is_empty() {
            return Err("malformed");
        }
        let address = granted.strip_prefix("0x").is_some_and(|h| {
            h.len() == 40 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        if !address {
            return Err("malformed");
        }
        let expires = DateTime::parse_from_rfc3339(&expiration)
            .map_err(|_| "malformed")?
            .timestamp_millis();
        let mut set = std::collections::HashSet::new();
        for parcel in parcels.split(';') {
            let (x, z) = parcel.split_once(',').ok_or("malformed")?;
            let xz: (i32, i32) = (
                x.parse().map_err(|_| "malformed")?,
                z.parse().map_err(|_| "malformed")?,
            );
            if !set.insert(xz) || set.len() > max_parcels {
                return Err("malformed");
            }
        }
        if now_ms > expires + SKEW_MS || expires > now_ms + MAX_LIFETIME_MS + SKEW_MS {
            return Err("expired");
        }
        if granted != session {
            return Err("session");
        }
        Ok((realm, scene_id, set.len()))
    }

    #[test]
    fn pulse_s_verifier_accepts_the_grant() {
        let key = dcl_auth::Wallet::from_hex(
            "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d",
        )
        .unwrap();
        let session = "0xAbCdEf0123456789aBcDeF0123456789ABCDEF01";
        let parcels = [
            Parcel { x: 1, y: 0 },
            Parcel { x: 0, y: 0 },
            Parcel { x: 1, y: 0 },
        ];
        let now = at();
        let grant = sign(
            &key,
            "Boedo.dcl.eth",
            "bafkreiscene",
            session,
            &parcels,
            now,
        )
        .unwrap();
        let now_ms = now.timestamp_millis();
        let lower = session.to_lowercase();
        assert_eq!(
            pulse_verify(
                &grant.payload,
                &grant.signature,
                &key.address(),
                &lower,
                now_ms,
                300
            ),
            Ok(("Boedo.dcl.eth".into(), "bafkreiscene".into(), 2))
        );
        // Pulse's clock up to 5 minutes behind the controller's still accepts the grant.
        let behind = |minutes: i64| now_ms - minutes * 60 * 1000;
        let check = |now_ms| {
            pulse_verify(
                &grant.payload,
                &grant.signature,
                &key.address(),
                &lower,
                now_ms,
                300,
            )
        };
        assert!(check(behind(5)).is_ok());
        assert_eq!(check(behind(6)), Err("expired"));
        assert_eq!(
            pulse_verify(
                &grant.payload,
                &grant.signature,
                &key.address(),
                "0x0000000000000000000000000000000000000001",
                now_ms,
                300
            ),
            Err("session")
        );
        assert_eq!(
            pulse_verify(
                &grant.payload,
                &grant.signature,
                &key.address(),
                &lower,
                now_ms,
                1
            ),
            Err("malformed"),
            "over PULSE_SCENE_LISTENER_MAX_PARCELS"
        );
    }
}
