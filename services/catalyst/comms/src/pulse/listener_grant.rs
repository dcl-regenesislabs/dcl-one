//! The scene-listener grant: the realm and parcels a scene listener may observe, signed by the
//! authoritative key for one session address. Contract:
//! `docs/comms/multiplayer-hosting-channels.md`, "Pulse scene-listener grant".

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
/// Ceiling on the payload, checked before any signature work.
pub const MAX_GRANT_PAYLOAD_BYTES: usize = 64 * 1024;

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
    /// Encoded parcel indices.
    pub parcels: HashSet<i32>,
}

impl ListenerScope {
    fn contains(&self, encoder: &ParcelEncoder, x: i32, z: i32) -> bool {
        encoder.is_valid_coordinate(x, z) && self.parcels.contains(&encoder.encode(x, z))
    }

    /// Whether the handshake AoI is exactly this realm with every rect inside the parcels.
    pub fn admits(&self, encoder: &ParcelEncoder, aoi: &[SceneListenerAoi]) -> bool {
        let [only] = aoi else {
            return false;
        };
        only.realm == self.realm && only.parcel_rects.iter().all(|r| self.covers(encoder, r))
    }

    fn covers(&self, encoder: &ParcelEncoder, r: &ParcelRect) -> bool {
        if r.min_x > r.max_x || r.min_z > r.max_z {
            return false;
        }
        let width = i64::from(r.max_x) - i64::from(r.min_x) + 1;
        let depth = i64::from(r.max_z) - i64::from(r.min_z) + 1;
        // bounds the walk below by the grant's size
        if width.saturating_mul(depth) > crate::casts::len_i64(self.parcels.len()) {
            return false;
        }
        (r.min_z..=r.max_z).all(|z| (r.min_x..=r.max_x).all(|x| self.contains(encoder, x, z)))
    }

    /// The AoI cut down to this scope, and whether anything was cut. Realms other than the
    /// grant's are dropped; a rect not wholly inside becomes the unit rects of its granted parcels.
    pub fn clip(
        &self,
        encoder: &ParcelEncoder,
        aoi: &[SceneListenerAoi],
    ) -> (Vec<SceneListenerAoi>, bool) {
        let mut clipped = false;
        let mut rects = Vec::new();
        let mut seen = HashSet::new();
        let mut granted: Vec<i32> = self.parcels.iter().copied().collect();
        granted.sort_unstable();
        for realm_aoi in aoi {
            if realm_aoi.realm != self.realm {
                clipped = true;
                continue;
            }
            for r in &realm_aoi.parcel_rects {
                if self.covers(encoder, r) {
                    rects.push(*r);
                    continue;
                }
                clipped = true;
                if r.min_x > r.max_x || r.min_z > r.max_z {
                    continue;
                }
                for &index in &granted {
                    let (x, z) = encoder.decode(index);
                    if (r.min_x..=r.max_x).contains(&x)
                        && (r.min_z..=r.max_z).contains(&z)
                        && seen.insert(index)
                    {
                        rects.push(ParcelRect {
                            min_x: x,
                            min_z: z,
                            max_x: x,
                            max_z: z,
                        });
                    }
                }
            }
        }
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
    let parcels = field("Parcels")?;
    let expiration = field("Expiration")?;
    if lines.next().is_some() {
        return None;
    }
    if realm.is_empty() || realm != realm.to_lowercase() || scene_id.is_empty() {
        return None;
    }
    if !is_address(&session) {
        return None;
    }
    let expires_at_ms = chrono::DateTime::parse_from_rfc3339(&expiration)
        .ok()?
        .timestamp_millis();
    let mut set = HashSet::new();
    for parcel in parcels.split(';') {
        let (x, z) = parcel.split_once(',')?;
        let (x, z): (i32, i32) = (x.parse().ok()?, z.parse().ok()?);
        if !encoder.is_valid_coordinate(x, z) || !set.insert(encoder.encode(x, z)) {
            return None;
        }
        if set.len() > max_parcels {
            return None;
        }
    }
    Some(Parsed {
        scope: ListenerScope {
            realm,
            scene_id,
            parcels: set,
        },
        session,
        expires_at_ms,
    })
}

fn is_address(s: &str) -> bool {
    s.strip_prefix("0x").is_some_and(|hex| {
        hex.len() == 40 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}
