//! The Pulse scene-listener grant (channels contract "Pulse scene-listener grant"): the realm,
//! scene, parcel rects and engine session address a listener may observe, signed EIP-191 by the
//! authoritative key. Pulse refuses an `Expiration` past 60 min + 30 s, so grants live 55 min to
//! absorb clock skew, and a payload over [`MAX_PAYLOAD_BYTES`].

use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, SecondsFormat, Utc};

use crate::assignment::Parcel;

pub const HEADER: &str = "Decentraland scene listener grant";
pub const LIFETIME: chrono::Duration = chrono::Duration::minutes(55);
/// Pulse's `MAX_GRANT_PAYLOAD_BYTES`.
pub const MAX_PAYLOAD_BYTES: usize = 1536;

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
    #[error("the grant is over Pulse's payload limit")]
    TooLarge,
    #[error("a parcel is outside Pulse's map")]
    OffGrid,
}

/// Whether Pulse's parcel encoder (its default map and padding) can hold `(x, y)`: Pulse refuses
/// a grant or an announcement with a rect outside it.
pub fn on_pulse_grid(x: i32, y: i32) -> bool {
    use crate::comms::pulse::interest::{ParcelEncoder, ParcelEncoderOptions};
    ParcelEncoder::new(ParcelEncoderOptions::default()).is_valid_coordinate(x, y)
}

/// An inclusive parcel rect: `(x1, y1, x2, y2)`.
pub type Rect = (i32, i32, i32, i32);

/// `0x` and 40 hex digits, lowercased.
pub fn session_address(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let hex = lower.strip_prefix("0x")?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(lower)
}

/// The grant's `Rects` encoding (`docs/comms/multiplayer-channels.md`): inclusive,
/// non-overlapping rects sorted by `(x1, y1)`. From each parcel not yet covered, in `(x, y)`
/// order, grow along y while parcels remain, then along x a whole column at a time. The engine
/// splits a scene's parcels the same way, so its AoI is the grant's rects.
pub fn decompose(parcels: &BTreeSet<(i32, i32)>) -> Vec<Rect> {
    let mut remaining: HashSet<(i32, i32)> = parcels.iter().copied().collect();
    let mut rects = Vec::new();
    for &(x, y) in parcels {
        if !remaining.remove(&(x, y)) {
            continue;
        }
        let mut max_y = y;
        while max_y < i32::MAX && remaining.remove(&(x, max_y + 1)) {
            max_y += 1;
        }
        let mut max_x = x;
        while max_x < i32::MAX && (y..=max_y).all(|yy| remaining.contains(&(max_x + 1, yy))) {
            for yy in y..=max_y {
                remaining.remove(&(max_x + 1, yy));
            }
            max_x += 1;
        }
        rects.push((x, y, max_x, max_y));
    }
    rects
}

/// The scene's parcels as Pulse's coordinates; `None` when one is outside `i32`.
fn parcel_set(parcels: &[Parcel]) -> Option<BTreeSet<(i32, i32)>> {
    parcels
        .iter()
        .map(|p| Some((i32::try_from(p.x).ok()?, i32::try_from(p.y).ok()?)))
        .collect()
}

/// The payload: seven `\n`-separated lines, no trailing newline; the realm as given; the session
/// lowercased; `Rects` from [`decompose`]; `Expiration` as RFC 3339 UTC to the second with `Z`.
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
    let set = parcel_set(parcels).ok_or(GrantError::Field)?;
    if set.is_empty() {
        return Err(GrantError::Field);
    }
    if !set.iter().all(|&(x, y)| on_pulse_grid(x, y)) {
        return Err(GrantError::OffGrid);
    }
    let rects = decompose(&set)
        .iter()
        .map(|(x1, y1, x2, y2)| format!("{x1},{y1},{x2},{y2}"))
        .collect::<Vec<_>>()
        .join(";");
    let payload = format!(
        "{HEADER}\nVersion: 1\nRealm: {realm}\nSceneId: {scene_id}\nSession: {session}\nRects: {rects}\nExpiration: {}",
        expiration.to_rfc3339_opts(SecondsFormat::Secs, true)
    );
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(GrantError::TooLarge);
    }
    Ok(payload)
}

/// Whether Pulse would take a grant for this scene: on its map and within its payload limit (the
/// session and expiration are fixed-width, so any well-formed value stands in for them).
pub fn fits(realm: &str, scene_id: &str, parcels: &[Parcel]) -> bool {
    payload(
        realm,
        scene_id,
        "0x0000000000000000000000000000000000000000",
        parcels,
        DateTime::<Utc>::UNIX_EPOCH,
    )
    .is_ok()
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

    const KEY: &str = "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-28T12:00:00.250Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn p(x: i64, y: i64) -> Parcel {
        Parcel { x, y }
    }

    /// The golden vector Pulse verifies against.
    #[test]
    fn payload_is_pinned() {
        // An L: the column x=0 from y=0..2, then x=1 at y=0, plus a lone parcel.
        let parcels = [p(0, 0), p(0, 1), p(0, 2), p(1, 0), p(-3, 5), p(0, 1)];
        assert_eq!(
            payload(
                "Boedo.DCL.eth",
                "bafkreiScene",
                "0xAbCdEf0123456789aBcDeF0123456789ABCDEF01",
                &parcels,
                at() + LIFETIME
            )
            .unwrap(),
            "Decentraland scene listener grant\nVersion: 1\nRealm: Boedo.DCL.eth\nSceneId: bafkreiScene\nSession: 0xabcdef0123456789abcdef0123456789abcdef01\nRects: -3,5,-3,5;0,0,0,2;1,0,1,0\nExpiration: 2026-11-28T12:55:00Z"
        );
    }

    /// Pulse's own decomposition test shapes: a full square is one rect, a column-then-row
    /// shape grows along y first.
    #[test]
    fn decompose_matches_pulse() {
        let square: BTreeSet<_> = (0..3).flat_map(|x| (0..3).map(move |y| (x, y))).collect();
        assert_eq!(decompose(&square), [(0, 0, 2, 2)]);
        let shape: BTreeSet<_> = [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0)].into();
        assert_eq!(decompose(&shape), [(0, 0, 1, 1), (2, 0, 2, 0)]);
    }

    #[test]
    fn refuses_a_bad_session_a_line_break_or_a_parcel_past_i32() {
        let parcels = [p(0, 0)];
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
        assert_eq!(
            payload("main", "s", address, &[p(1 << 40, 0)], at()),
            Err(GrantError::Field)
        );
    }

    /// Pulse's map is x -152..=165, y -152..=160 (its default bounds plus padding).
    #[test]
    fn a_parcel_off_pulse_s_map_is_refused() {
        let address = "0x0000000000000000000000000000000000000001";
        for (x, y) in [(-152, -152), (165, 160)] {
            assert!(fits("main", "s", &[p(x, y)]), "({x},{y})");
        }
        for (x, y) in [(-153, 0), (166, 0), (0, -153), (0, 161)] {
            assert!(!fits("main", "s", &[p(0, 0), p(x, y)]), "({x},{y})");
            assert_eq!(
                payload("main", "s", address, &[p(x, y)], at()),
                Err(GrantError::OffGrid)
            );
        }
    }

    /// A checkerboard has no two parcels to merge: one rect each, so the payload outgrows
    /// Pulse's limit quickly.
    #[test]
    fn a_scene_whose_rects_do_not_fit_is_refused() {
        let board: Vec<Parcel> = (0..20)
            .flat_map(|x| {
                (0..20)
                    .filter(move |y| (x + y) % 2 == 0)
                    .map(move |y| p(x, y))
            })
            .collect();
        assert!(!fits("main", "bafkreiscene", &board));
        assert_eq!(
            payload(
                "main",
                "bafkreiscene",
                "0x0000000000000000000000000000000000000001",
                &board,
                at()
            ),
            Err(GrantError::TooLarge)
        );
        let field: Vec<Parcel> = (0..60)
            .flat_map(|x| (0..60).map(move |y| p(x, y)))
            .collect();
        assert!(
            fits("main", "bafkreiscene", &field),
            "a large square is one rect"
        );
    }

    #[test]
    fn the_signature_recovers_to_the_authoritative_key() {
        let key = dcl_auth::Wallet::from_hex(KEY).unwrap();
        let grant = sign(
            &key,
            "main",
            "bafkreiscene",
            "0x0000000000000000000000000000000000000001",
            &[p(0, 0)],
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

    /// A copy of Pulse's verifier (`comms::pulse::listener_grant::{verify, parse, parse_rects}`),
    /// kept in step with it: the payload limit, the signer, the
    /// seven lines in order, the realm compared exactly, a lowercase session, rects strictly
    /// ascending and non-overlapping (their area is not priced), and an expiration within the
    /// lifetime plus skew. It leaves out the map bounds of Pulse's `ParcelEncoder`. Answers
    /// the realm, scene and parcel count.
    fn pulse_verify(
        payload: &str,
        signature: &str,
        signer: &str,
        session: &str,
        now_ms: i64,
    ) -> Result<(String, String, usize), &'static str> {
        const SKEW_MS: i64 = 30_000;
        const MAX_LIFETIME_MS: i64 = 60 * 60 * 1000;
        if payload.len() > MAX_PAYLOAD_BYTES || !signature.starts_with("0x") {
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
        let rects = field("Rects")?;
        let expiration = field("Expiration")?;
        let address = granted.strip_prefix("0x").is_some_and(|h| {
            h.len() == 40 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        if lines.next().is_some() || realm.is_empty() || scene_id.is_empty() || !address {
            return Err("malformed");
        }
        let expires = DateTime::parse_from_rfc3339(&expiration)
            .map_err(|_| "malformed")?
            .timestamp_millis();
        let mut last: Option<(i32, i32)> = None;
        let mut covered = HashSet::new();
        for item in rects.split(';') {
            let n: Vec<i32> = item
                .split(',')
                .map(|v| v.parse::<i32>().map_err(|_| "malformed"))
                .collect::<Result<_, _>>()?;
            let [x1, y1, x2, y2] = n[..] else {
                return Err("malformed");
            };
            if x1 > x2 || y1 > y2 || last.is_some_and(|l| l >= (x1, y1)) {
                return Err("malformed");
            }
            last = Some((x1, y1));
            for x in x1..=x2 {
                for y in y1..=y2 {
                    if !covered.insert((x, y)) {
                        return Err("malformed");
                    }
                }
            }
        }
        if now_ms > expires + SKEW_MS || expires > now_ms + MAX_LIFETIME_MS + SKEW_MS {
            return Err("expired");
        }
        if granted != session {
            return Err("session");
        }
        Ok((realm, scene_id, covered.len()))
    }

    #[test]
    fn pulse_s_verifier_accepts_the_grant() {
        let key = dcl_auth::Wallet::from_hex(KEY).unwrap();
        let session = "0xAbCdEf0123456789aBcDeF0123456789ABCDEF01";
        let parcels = [p(1, 0), p(0, 0), p(1, 0)];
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
        let check = |now_ms, session: &str| {
            pulse_verify(
                &grant.payload,
                &grant.signature,
                &key.address(),
                session,
                now_ms,
            )
        };
        assert_eq!(
            check(now_ms, &lower),
            Ok(("Boedo.dcl.eth".into(), "bafkreiscene".into(), 2))
        );
        // Pulse's clock up to 5 minutes behind the controller's still accepts the grant.
        let behind = |minutes: i64| now_ms - minutes * 60 * 1000;
        assert!(check(behind(5), &lower).is_ok());
        assert_eq!(check(behind(6), &lower), Err("expired"));
        assert_eq!(
            check(now_ms, "0x0000000000000000000000000000000000000001"),
            Err("session")
        );
    }

    /// A square scene of 10,000 parcels, over Pulse's default parcel budget, is one rect: its
    /// grant is small, and Pulse reads back every parcel.
    #[test]
    fn pulse_s_verifier_accepts_a_square_over_the_parcel_budget() {
        let key = dcl_auth::Wallet::from_hex(KEY).unwrap();
        let session = "0x0000000000000000000000000000000000000001";
        let parcels: Vec<_> = (-150..-50)
            .flat_map(|x| (-150..-50).map(move |y| p(x, y)))
            .collect();
        assert!(fits("main", "bafkreiscene", &parcels));
        let grant = sign(&key, "main", "bafkreiscene", session, &parcels, at()).unwrap();
        assert!(
            grant.payload.contains("\nRects: -150,-150,-51,-51\n"),
            "{}",
            grant.payload
        );
        assert_eq!(
            pulse_verify(
                &grant.payload,
                &grant.signature,
                &key.address(),
                session,
                at().timestamp_millis(),
            ),
            Ok(("main".into(), "bafkreiscene".into(), 10_000))
        );
    }

    /// An irregular large scene: a staircase edge, a hole and a detached L, over 1000 parcels.
    /// Pulse reads back exactly the scene's parcels.
    #[test]
    fn pulse_s_verifier_accepts_an_irregular_large_scene() {
        let key = dcl_auth::Wallet::from_hex(KEY).unwrap();
        let mut parcels = Vec::new();
        for x in -20_i64..20 {
            for y in -20_i64..20 {
                let below_stairs = y < 20 - (x + 20) / 4;
                let hole = (-5..5).contains(&x) && (-5..5).contains(&y);
                if below_stairs && !hole {
                    parcels.push(p(x, y));
                }
            }
        }
        for i in 0..12 {
            parcels.push(p(30 + i, 30));
            parcels.push(p(30, 31 + i));
        }
        let expected: BTreeSet<_> = parcels.iter().map(|q| (q.x, q.y)).collect();
        assert!(expected.len() > 1000, "{}", expected.len());
        let grant = sign(
            &key,
            "main",
            "bafkreiscene",
            "0x0000000000000000000000000000000000000001",
            &parcels,
            at(),
        )
        .unwrap();
        assert!(grant.payload.len() <= MAX_PAYLOAD_BYTES);
        assert_eq!(
            pulse_verify(
                &grant.payload,
                &grant.signature,
                &key.address(),
                "0x0000000000000000000000000000000000000001",
                at().timestamp_millis(),
            ),
            Ok(("main".into(), "bafkreiscene".into(), expected.len()))
        );
    }
}
