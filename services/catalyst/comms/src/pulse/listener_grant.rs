//! The scene-listener grant: the realm and parcels a scene listener may observe, signed by the
//! authoritative key for one session address. Contract:
//! `docs/comms/multiplayer-channels.md`, "Pulse scene-listener grant".

#[cfg(test)]
use std::collections::BTreeSet;
use std::collections::HashSet;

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
    /// Inclusive, non-overlapping, sorted by `(min_x, min_z)`.
    pub rects: Vec<ParcelRect>,
    /// The grant's `Expiration`, unix ms; the session ends `GRANT_SKEW_MS` after it.
    pub expires_at_ms: i64,
}

/// Parcels in `r`, which must be ordered; saturates for a rect far off the map.
pub(crate) fn area(r: &ParcelRect) -> i64 {
    (i64::from(r.max_x) - i64::from(r.min_x) + 1)
        .saturating_mul(i64::from(r.max_z) - i64::from(r.min_z) + 1)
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
    /// Parcels the grant names. Its rects are on the map and never overlap, so this is at most
    /// the map's parcels; it is what bounds a granted listener in place of the parcel budget.
    pub fn parcels(&self) -> i64 {
        self.rects.iter().map(area).fold(0, i64::saturating_add)
    }

    /// Granted parcels inside `r`; the grant's rects never overlap, so this is exact.
    fn covered(&self, r: &ParcelRect) -> i64 {
        self.rects
            .iter()
            .filter_map(|g| intersect(r, g))
            .map(|i| area(&i))
            .sum()
    }

    /// Granted parcels `aoi` covers, a parcel counted once per rect holding it: what clipping
    /// it costs. Disjoint rects never cover more than [`Self::parcels`].
    pub fn overlap(&self, aoi: &[SceneListenerAoi]) -> i64 {
        aoi.iter()
            .filter(|realm_aoi| realm_aoi.realm == self.realm)
            .flat_map(|realm_aoi| &realm_aoi.parcel_rects)
            .filter(|r| is_ordered(r))
            .map(|r| self.covered(r))
            .fold(0, i64::saturating_add)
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

    /// The AoI cut down to this scope, and whether anything was cut. Realms other than the
    /// grant's are dropped, and each of its ordered rects is replaced by its intersections with
    /// the grant's rects. Pieces of one AoI rect are disjoint, but AoI rects that overlap each
    /// other still do, so the result is neither sorted nor disjoint; the listener's parcel and
    /// cell sets dedupe. Work is bounded by [`Self::overlap`], which also bounds the total area
    /// returned; callers cap it first.
    pub fn clip(&self, aoi: &[SceneListenerAoi]) -> (Vec<SceneListenerAoi>, bool) {
        let mut clipped = false;
        let mut kept = Vec::new();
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
                    kept.push(i);
                }
                clipped |= covered != area(r);
            }
        }
        let aoi = if kept.is_empty() {
            Vec::new()
        } else {
            vec![SceneListenerAoi {
                realm: self.realm.clone(),
                parcel_rects: kept,
            }]
        };
        (aoi, clipped)
    }
}

/// `parcels` as inclusive, non-overlapping rects sorted by `(min_x, min_z)`: from each parcel not
/// yet covered, in `(x, z)` order, grow along z while parcels remain, then along x a whole column
/// at a time. The engine's scene-region split gives the same rects.
/// Test-only: a granted AoI is clipped by rect, never re-tiled.
#[cfg(test)]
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
) -> Result<ListenerScope, GrantError> {
    if grant.payload.len() > MAX_GRANT_PAYLOAD_BYTES || !grant.signature.starts_with("0x") {
        return Err(GrantError::Malformed);
    }
    let recovered = crate::auth::recover_address(grant.payload.as_bytes(), &grant.signature)
        .map_err(|_| GrantError::Signature)?;
    if !signers.contains(&recovered.to_ascii_lowercase()) {
        return Err(GrantError::Signer);
    }
    let parsed = parse(&grant.payload, encoder).ok_or(GrantError::Malformed)?;
    let expires_at_ms = parsed.scope.expires_at_ms;
    if now_ms > expires_at_ms.saturating_add(GRANT_SKEW_MS)
        || expires_at_ms > now_ms.saturating_add(GRANT_MAX_LIFETIME_MS + GRANT_SKEW_MS)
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
}

fn parse(payload: &str, encoder: &ParcelEncoder) -> Option<Parsed> {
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
    let rects = parse_rects(&rects, encoder)?;
    Some(Parsed {
        scope: ListenerScope {
            realm,
            rects,
            expires_at_ms,
        },
        session,
    })
}

/// `x1,y1,x2,y2;…`: valid inclusive rects on the map, strictly ascending by `(x1, y1)` and
/// non-overlapping. Their area is not priced against the parcel budget: the signer decides it,
/// and the map bounds it.
fn parse_rects(line: &str, encoder: &ParcelEncoder) -> Option<Vec<ParcelRect>> {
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
        if rects.iter().any(|p| intersect(p, &r).is_some()) {
            return None;
        }
        rects.push(r);
    }
    Some(rects)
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
        ListenerScope {
            realm: "r".into(),
            rects: parse_rects(&line, &encoder).unwrap(),
            expires_at_ms: 0,
        }
    }

    fn aoi(rects: Vec<ParcelRect>) -> Vec<SceneListenerAoi> {
        vec![SceneListenerAoi {
            realm: "r".into(),
            parcel_rects: rects,
        }]
    }

    #[test]
    fn rects_must_be_sorted_disjoint_and_on_the_map() {
        let encoder = ParcelEncoder::new(Default::default());
        assert!(parse_rects("0,0,1,1;2,0,2,0", &encoder).is_some());
        assert!(
            parse_rects("2,0,2,0;0,0,1,1", &encoder).is_none(),
            "unsorted"
        );
        assert!(
            parse_rects("0,0,1,1;1,0,2,0", &encoder).is_none(),
            "overlap"
        );
        assert!(parse_rects("0,0,1,1;0,0,1,1", &encoder).is_none(), "repeat");
        assert!(parse_rects("1,1,0,0", &encoder).is_none(), "inverted");
        assert!(parse_rects("0,0,1", &encoder).is_none(), "short");
        assert!(parse_rects("0,0,1,1,2", &encoder).is_none(), "long");
        assert!(parse_rects("", &encoder).is_none(), "empty");
        assert!(parse_rects("0,0,9999,0", &encoder).is_none(), "off the map");
        assert!(
            parse_rects("-152,-152,165,161", &encoder).is_none(),
            "one row past the map"
        );
    }

    #[test]
    fn a_grant_names_at_most_the_map() {
        let encoder = ParcelEncoder::new(Default::default());
        let rects = parse_rects("-152,-152,165,160", &encoder).unwrap();
        let whole = ListenerScope {
            realm: "r".into(),
            rects,
            expires_at_ms: 0,
        };
        assert_eq!(whole.parcels(), i64::from(encoder.max_index_exclusive()));
        assert_eq!(whole.parcels(), 99_534);
        assert_eq!(scope(vec![rect(0, 0, 99, 99)]).parcels(), 10_000);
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
        assert_eq!(scope(rects).rects.iter().map(area).sum::<i64>(), covered);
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
        assert!(
            !s.admits(&aoi(vec![rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX)])),
            "unvalidated and far off the map"
        );
    }

    #[test]
    fn overlap_counts_granted_parcels_once_per_rect() {
        let s = scope(vec![rect(0, 0, 1, 1), rect(2, 0, 3, 0)]);
        let mut sent = aoi(vec![rect(0, 0, 3, 1), rect(0, 0, 0, 0), rect(9, 9, 9, 9)]);
        sent.push(SceneListenerAoi {
            realm: "other".into(),
            parcel_rects: vec![rect(0, 0, 1, 1)],
        });
        assert_eq!(s.overlap(&sent), 7);
    }

    #[test]
    fn clip_cuts_and_reports() {
        let s = scope(vec![rect(0, 0, 1, 1), rect(2, 0, 3, 0)]);
        let (inside, cut) = s.clip(&aoi(vec![rect(0, 0, 1, 1)]));
        assert!(!cut);
        assert_eq!(inside, aoi(vec![rect(0, 0, 1, 1)]));

        // overlapping input is not cut and stays within the grant; the listener dedupes it
        let (overlapping, cut) = s.clip(&aoi(vec![rect(0, 0, 1, 1), rect(0, 0, 0, 1)]));
        assert!(!cut);
        assert_eq!(overlapping, aoi(vec![rect(0, 0, 1, 1), rect(0, 0, 0, 1)]));
        assert_eq!(
            parcels_of(&overlapping),
            parcels_of(&aoi(vec![rect(0, 0, 1, 1)]))
        );
        assert_eq!(s.overlap(&aoi(vec![rect(0, 0, 1, 1), rect(0, 0, 0, 1)])), 6);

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

    fn parcels_of(aoi: &[SceneListenerAoi]) -> BTreeSet<(i32, i32)> {
        aoi.iter()
            .flat_map(|a| &a.parcel_rects)
            .flat_map(|r| {
                (r.min_x..=r.max_x).flat_map(move |x| (r.min_z..=r.max_z).map(move |z| (x, z)))
            })
            .collect()
    }

    #[test]
    fn clip_keeps_exactly_the_granted_parcels_the_aoi_names() {
        // an L of two grant rects and a far one
        let s = scope(vec![
            rect(0, 0, 4, 1),
            rect(0, 2, 1, 6),
            rect(10, 10, 12, 12),
        ]);
        let sent = aoi(vec![
            rect(-3, -3, 20, 20), // spans every grant rect
            rect(1, 1, 3, 4),     // overlaps the first two and the previous rect
            rect(11, 11, 11, 11),
            rect(2, 5, 3, 9), // misses every grant rect
        ]);
        let (clipped, cut) = s.clip(&sent);
        assert!(cut);
        let granted: BTreeSet<(i32, i32)> = parcels_of(&aoi(s.rects.clone()));
        assert_eq!(parcels_of(&clipped), granted);
        // area returned is what overlap priced, so the caller's bound holds
        let returned: i64 = clipped[0].parcel_rects.iter().map(area).sum();
        assert_eq!(returned, s.overlap(&sent));
        assert!(clipped[0].parcel_rects.iter().all(is_ordered));

        // inside one grant rect: returned as sent, not cut
        let (inside, cut) = s.clip(&aoi(vec![rect(1, 3, 1, 5)]));
        assert!(!cut);
        assert_eq!(inside, aoi(vec![rect(1, 3, 1, 5)]));
    }

    #[test]
    fn clip_of_rows_across_columns_stays_within_the_grant_area() {
        // the most pieces a grant and an unpriced AoI allow: as many full-height one-parcel
        // columns as the payload holds, crossed by one row per map row
        let encoder = ParcelEncoder::new(Default::default());
        let payload = |columns: &[ParcelRect]| {
            let rects = columns
                .iter()
                .map(|r| format!("{},{},{},{}", r.min_x, r.min_z, r.max_x, r.max_z))
                .collect::<Vec<_>>()
                .join(";");
            format!(
                "{HEADER}\nVersion: {VERSION}\nRealm: r\nSceneId: bafkrei{}\nSession: 0x{}\nRects: {rects}\nExpiration: 2026-01-01T00:00:00Z",
                "a".repeat(52),
                "a".repeat(40),
            )
        };
        let mut columns = Vec::new();
        for x in -9.. {
            columns.push(rect(x, -152, x, 160));
            if payload(&columns).len() > MAX_GRANT_PAYLOAD_BYTES {
                columns.pop();
                break;
            }
        }
        let s = parse(&payload(&columns), &encoder).unwrap().scope;
        let (min_x, max_x) = (columns[0].min_x, columns[columns.len() - 1].max_x);
        let sent = aoi((-152..=160).map(|z| rect(min_x, z, max_x, z)).collect());
        let encoded: usize = sent.iter().map(prost::Message::encoded_len).sum();
        assert!(encoded <= crate::pulse::hardening::SCENE_LISTENER_EXEMPT_MAX_AOI_BYTES);

        // admitted as an update: what it covers is exactly the grant
        assert_eq!(s.overlap(&sent), s.parcels());
        let (clipped, cut) = s.clip(&sent);
        assert!(!cut);
        let pieces = &clipped[0].parcel_rects;
        assert_eq!(pieces.len(), columns.len() * 313);
        assert!(pieces.iter().all(|p| area(p) == 1));
        assert_eq!(crate::casts::len_i64(pieces.len()), s.parcels());
        assert_eq!(parcels_of(&clipped), parcels_of(&aoi(s.rects.clone())));
    }
}
