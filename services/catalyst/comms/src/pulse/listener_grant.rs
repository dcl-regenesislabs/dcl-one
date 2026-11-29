//! The scene-listener grant: the realm and parcels a scene listener may observe, signed by the
//! authoritative key for one session address. Contract:
//! `docs/comms/multiplayer-hosting-channels.md`, "Pulse scene-listener grant".

use std::collections::{BTreeSet, HashSet};

use crate::protocol::pulse::decentraland::pulse::{
    ParcelRect, SceneListenerAoi, SceneListenerGrant,
};
use crate::pulse::interest::ParcelEncoder;

const HEADER: &str = "Decentraland scene listener grant";
const VERSION: &str = "1";

/// Clock skew allowed on `Expiration`.
pub const GRANT_SKEW_MS: i64 = 30_000;
/// The longest lifetime a grant may claim.
pub const GRANT_MAX_LIFETIME_MS: i64 = 60 * 60 * 1000;
/// Ceiling on the payload, checked before any signature work. Leaves the handshake's auth chain
/// and AoI room inside Pulse's 4096-byte message, so a larger grant is refused here, with
/// reason 20, rather than lost in transport.
pub const MAX_GRANT_PAYLOAD_BYTES: usize = 1536;

/// Why a grant was refused; the metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantError {
    Malformed,
    Signature,
    Signer,
    Expired,
    Session,
}

impl GrantError {
    pub fn label(self) -> &'static str {
        match self {
            Self::Malformed => "grant_malformed",
            Self::Signature => "grant_signature",
            Self::Signer => "grant_signer",
            Self::Expired => "grant_expired",
            Self::Session => "grant_session",
        }
    }
}

/// A verified grant, pinned to the listener's session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerScope {
    pub realm: String,
    pub scene_id: String,
    /// Inclusive, non-overlapping, sorted by `(min_x, min_z)`.
    pub rects: Vec<ParcelRect>,
    /// Encoded parcel indices the rects cover.
    pub parcels: HashSet<i32>,
}

fn area(r: &ParcelRect) -> i64 {
    (i64::from(r.max_x) - i64::from(r.min_x) + 1) * (i64::from(r.max_z) - i64::from(r.min_z) + 1)
}

fn is_ordered(r: &ParcelRect) -> bool {
    r.min_x <= r.max_x && r.min_z <= r.max_z
}

fn intersect(a: &ParcelRect, b: &ParcelRect) -> Option<ParcelRect> {
    let r = ParcelRect {
        min_x: a.min_x.max(b.min_x),
        min_z: a.min_z.max(b.min_z),
        max_x: a.max_x.min(b.max_x),
        max_z: a.max_z.min(b.max_z),
    };
    is_ordered(&r).then_some(r)
}

impl ListenerScope {
    /// Granted parcels inside `r`; the grant's rects never overlap, so this is exact.
    fn covered(&self, r: &ParcelRect) -> i64 {
        self.rects
            .iter()
            .filter_map(|g| intersect(r, g))
            .map(|i| area(&i))
            .sum()
    }

    /// Whether the handshake AoI is exactly this realm with every rect inside the grant.
    pub fn admits(&self, aoi: &[SceneListenerAoi]) -> bool {
        let [only] = aoi else {
            return false;
        };
        only.realm == self.realm
            && only
                .parcel_rects
                .iter()
                .all(|r| is_ordered(r) && self.covered(r) == area(r))
    }

    /// The AoI cut down to this scope, as non-overlapping rects, and whether anything was cut.
    /// Realms other than the grant's are dropped. Work is bounded by the granted area each rect
    /// covers; callers price and cap the AoI first.
    pub fn clip(&self, aoi: &[SceneListenerAoi]) -> (Vec<SceneListenerAoi>, bool) {
        let mut clipped = false;
        let mut kept = BTreeSet::new();
        for realm_aoi in aoi {
            if realm_aoi.realm != self.realm {
                clipped = true;
                continue;
            }
            for r in &realm_aoi.parcel_rects {
                if !is_ordered(r) {
                    clipped = true;
                    continue;
                }
                let mut covered = 0;
                for i in self.rects.iter().filter_map(|g| intersect(r, g)) {
                    covered += area(&i);
                    for x in i.min_x..=i.max_x {
                        for z in i.min_z..=i.max_z {
                            kept.insert((x, z));
                        }
                    }
                }
                clipped |= covered != area(r);
            }
        }
        let rects = decompose(&kept);
        let aoi = if rects.is_empty() {
            Vec::new()
        } else {
            vec![SceneListenerAoi {
                realm: self.realm.clone(),
                parcel_rects: rects,
            }]
        };
        (aoi, clipped)
    }
}

/// `parcels` as inclusive, non-overlapping rects sorted by `(min_x, min_z)`: from each parcel not
/// yet covered, in `(x, z)` order, grow along z while parcels remain, then along x a whole column
/// at a time. The engine's scene-region split gives the same rects.
pub fn decompose(parcels: &BTreeSet<(i32, i32)>) -> Vec<ParcelRect> {
    let mut remaining: HashSet<(i32, i32)> = parcels.iter().copied().collect();
    let mut rects = Vec::new();
    for &(x, z) in parcels {
        if !remaining.remove(&(x, z)) {
            continue;
        }
        let mut max_z = z;
        while max_z < i32::MAX && remaining.remove(&(x, max_z + 1)) {
            max_z += 1;
        }
        let mut max_x = x;
        while max_x < i32::MAX && (z..=max_z).all(|zz| remaining.contains(&(max_x + 1, zz))) {
            for zz in z..=max_z {
                remaining.remove(&(max_x + 1, zz));
            }
            max_x += 1;
        }
        rects.push(ParcelRect {
            min_x: x,
            min_z: z,
            max_x,
            max_z,
        });
    }
    rects
}

/// Checks `grant` against the authoritative signers, the handshake's session address and the
/// clock, and parses its scope. `signers` and `session` are lowercase.
pub fn verify(
    grant: &SceneListenerGrant,
    signers: &HashSet<String>,
    session: &str,
    now_ms: i64,
    encoder: &ParcelEncoder,
    max_parcels: usize,
) -> Result<ListenerScope, GrantError> {
    if grant.payload.len() > MAX_GRANT_PAYLOAD_BYTES || !grant.signature.starts_with("0x") {
        return Err(GrantError::Malformed);
    }
    let recovered = crate::auth::recover_address(grant.payload.as_bytes(), &grant.signature)
        .map_err(|_| GrantError::Signature)?;
    if !signers.contains(&recovered.to_ascii_lowercase()) {
        return Err(GrantError::Signer);
    }
    let parsed = parse(&grant.payload, encoder, max_parcels).ok_or(GrantError::Malformed)?;
    if now_ms > parsed.expires_at_ms.saturating_add(GRANT_SKEW_MS)
        || parsed.expires_at_ms > now_ms.saturating_add(GRANT_MAX_LIFETIME_MS + GRANT_SKEW_MS)
    {
        return Err(GrantError::Expired);
    }
    if parsed.session != session {
        return Err(GrantError::Session);
    }
    Ok(parsed.scope)
}

struct Parsed {
    scope: ListenerScope,
    session: String,
    expires_at_ms: i64,
}

fn parse(payload: &str, encoder: &ParcelEncoder, max_parcels: usize) -> Option<Parsed> {
    let mut lines = payload.split('\n');
    if lines.next()? != HEADER {
        return None;
    }
    let mut field = |name: &str| {
        lines
            .next()?
            .strip_prefix(name)?
            .strip_prefix(": ")
            .map(str::to_owned)
    };
    if field("Version")? != VERSION {
        return None;
    }
    let realm = field("Realm")?;
    let scene_id = field("SceneId")?;
    let session = field("Session")?;
    let rects = field("Rects")?;
    let expiration = field("Expiration")?;
    if lines.next().is_some() {
        return None;
    }
    if realm.is_empty() || scene_id.is_empty() || !is_address(&session) {
        return None;
    }
    let expires_at_ms = chrono::DateTime::parse_from_rfc3339(&expiration)
        .ok()?
        .timestamp_millis();
    let (rects, parcels) = parse_rects(&rects, encoder, max_parcels)?;
    Some(Parsed {
        scope: ListenerScope {
            realm,
            scene_id,
            rects,
            parcels,
        },
        session,
        expires_at_ms,
    })
}

/// `x1,y1,x2,y2;…`: valid inclusive rects, strictly ascending by `(x1, y1)`, non-overlapping,
/// at most `max_parcels` in all.
fn parse_rects(
    line: &str,
    encoder: &ParcelEncoder,
    max_parcels: usize,
) -> Option<(Vec<ParcelRect>, HashSet<i32>)> {
    let budget = crate::casts::len_i64(max_parcels);
    let mut total = 0i64;
    let mut rects: Vec<ParcelRect> = Vec::new();
    for item in line.split(';') {
        let mut n = item.split(',').map(|v| v.parse::<i32>().ok());
        let r = ParcelRect {
            min_x: n.next()??,
            min_z: n.next()??,
            max_x: n.next()??,
            max_z: n.next()??,
        };
        if n.next().is_some()
            || !is_ordered(&r)
            || !encoder.is_valid_coordinate(r.min_x, r.min_z)
            || !encoder.is_valid_coordinate(r.max_x, r.max_z)
            || rects
                .last()
                .is_some_and(|p| (p.min_x, p.min_z) >= (r.min_x, r.min_z))
        {
            return None;
        }
        total += area(&r);
        if total > budget {
            return None;
        }
        rects.push(r);
    }
    let mut parcels = HashSet::new();
    for r in &rects {
        for x in r.min_x..=r.max_x {
            for z in r.min_z..=r.max_z {
                // a repeat is an overlap
                if !parcels.insert(encoder.encode(x, z)) {
                    return None;
                }
            }
        }
    }
    Some((rects, parcels))
}

fn is_address(s: &str) -> bool {
    s.strip_prefix("0x").is_some_and(|hex| {
        hex.len() == 40 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> ParcelRect {
        ParcelRect {
            min_x,
            min_z,
            max_x,
            max_z,
        }
    }

    fn scope(rects: Vec<ParcelRect>) -> ListenerScope {
        let encoder = ParcelEncoder::new(Default::default());
        let line = rects
            .iter()
            .map(|r| format!("{},{},{},{}", r.min_x, r.min_z, r.max_x, r.max_z))
            .collect::<Vec<_>>()
            .join(";");
        let (rects, parcels) = parse_rects(&line, &encoder, 4096).unwrap();
        ListenerScope {
            realm: "r".into(),
            scene_id: "s".into(),
            rects,
            parcels,
        }
    }

    fn aoi(rects: Vec<ParcelRect>) -> Vec<SceneListenerAoi> {
        vec![SceneListenerAoi {
            realm: "r".into(),
            parcel_rects: rects,
        }]
    }

    #[test]
    fn rects_must_be_sorted_disjoint_valid_and_within_the_budget() {
        let encoder = ParcelEncoder::new(Default::default());
        assert!(parse_rects("0,0,1,1;2,0,2,0", &encoder, 5).is_some());
        assert!(
            parse_rects("0,0,1,1;2,0,2,0", &encoder, 4).is_none(),
            "over budget"
        );
        assert!(
            parse_rects("2,0,2,0;0,0,1,1", &encoder, 10).is_none(),
            "unsorted"
        );
        assert!(
            parse_rects("0,0,1,1;1,0,2,0", &encoder, 10).is_none(),
            "overlap"
        );
        assert!(
            parse_rects("0,0,1,1;0,0,1,1", &encoder, 10).is_none(),
            "repeat"
        );
        assert!(parse_rects("1,1,0,0", &encoder, 10).is_none(), "inverted");
        assert!(parse_rects("0,0,1", &encoder, 10).is_none(), "short");
        assert!(parse_rects("0,0,1,1,2", &encoder, 10).is_none(), "long");
        assert!(parse_rects("", &encoder, 10).is_none(), "empty");
        assert!(
            parse_rects("0,0,9999,0", &encoder, 100_000).is_none(),
            "off the map"
        );
    }

    #[test]
    fn decompose_tiles_a_shape_without_overlap() {
        // an L with a hole
        let mut parcels = BTreeSet::new();
        for x in 0..10 {
            for z in 0..3 {
                parcels.insert((x, z));
            }
        }
        for z in 3..10 {
            parcels.insert((0, z));
            parcels.insert((1, z));
        }
        parcels.remove(&(5, 1));
        let rects = decompose(&parcels);
        let covered: i64 = rects.iter().map(area).sum();
        assert_eq!(covered, crate::casts::len_i64(parcels.len()));
        assert!(
            rects
                .windows(2)
                .all(|w| (w[0].min_x, w[0].min_z) < (w[1].min_x, w[1].min_z))
        );
        let scope = scope(rects);
        assert_eq!(scope.parcels.len(), parcels.len());
    }

    #[test]
    fn admits_only_rects_wholly_inside_the_grant() {
        let s = scope(vec![rect(0, 0, 1, 1), rect(2, 0, 3, 0)]);
        assert!(
            s.admits(&aoi(vec![rect(0, 0, 3, 0)])),
            "spans two grant rects"
        );
        assert!(
            !s.admits(&aoi(vec![rect(0, 0, 3, 1)])),
            "(2,1) and (3,1) are not granted"
        );
        assert!(!s.admits(&aoi(vec![rect(1, 1, 0, 0)])), "inverted");
    }

    #[test]
    fn clip_cuts_dedupes_and_reports() {
        let s = scope(vec![rect(0, 0, 1, 1), rect(2, 0, 3, 0)]);
        let (inside, cut) = s.clip(&aoi(vec![rect(0, 0, 1, 1)]));
        assert!(!cut);
        assert_eq!(inside, aoi(vec![rect(0, 0, 1, 1)]));

        // overlapping input comes out once
        let (deduped, cut) = s.clip(&aoi(vec![rect(0, 0, 1, 1), rect(0, 0, 0, 1)]));
        assert!(!cut);
        assert_eq!(deduped, aoi(vec![rect(0, 0, 1, 1)]));

        // a rect across two grant rects and past them
        let (across, cut) = s.clip(&aoi(vec![rect(1, 0, 9, 9)]));
        assert!(cut);
        assert_eq!(across, aoi(vec![rect(1, 0, 1, 1), rect(2, 0, 3, 0)]));

        let (none, cut) = s.clip(&aoi(vec![rect(5, 5, 6, 6)]));
        assert!(cut);
        assert!(none.is_empty());

        let mut other = aoi(vec![rect(0, 0, 0, 0)]);
        other[0].realm = "other".into();
        let (none, cut) = s.clip(&other);
        assert!(cut && none.is_empty());
    }
}
