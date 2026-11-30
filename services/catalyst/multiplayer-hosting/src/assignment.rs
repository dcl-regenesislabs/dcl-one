//! The scene a pod hosts, written on the pod when it is created and read back from it by either
//! replica (channels contract "Scene pod metadata"). The pod name is derived from the canonical
//! room and the entity hash, so two replicas starting the same scene name the same pod.

use std::collections::BTreeMap;
use std::fmt;

use sha2::{Digest, Sha256};

pub const NAME_PREFIX: &str = "scene-";
pub const MANAGED_BY: &str = "multiplayer-hosting";
pub const APP_NAME: &str = "scene-pod";
pub const SCHEMA: &str = "1";

pub const LABEL_NAME: &str = "app.kubernetes.io/name";
pub const LABEL_MANAGED_BY: &str = "app.kubernetes.io/managed-by";
pub const LABEL_ENTITY_HASH: &str = "hosting.decentraland.org/entity-hash";
pub const LABEL_SCHEMA: &str = "hosting.decentraland.org/schema";

pub const ANNOTATION_ROOM: &str = "hosting.decentraland.org/room";
pub const ANNOTATION_REALM: &str = "hosting.decentraland.org/realm";
pub const ANNOTATION_SCENE_KEY: &str = "hosting.decentraland.org/scene-key";
pub const ANNOTATION_ENTITY_HASH: &str = "hosting.decentraland.org/entity-hash";
pub const ANNOTATION_URN: &str = "hosting.decentraland.org/urn";
pub const ANNOTATION_BASE_PARCEL: &str = "hosting.decentraland.org/base-parcel";
pub const ANNOTATION_PARCELS: &str = "hosting.decentraland.org/parcels";
pub const ANNOTATION_EXECUTION_ID: &str = "hosting.decentraland.org/execution-id";
/// The network the scene comes from, stamped on its telemetry beside the scene key.
pub const ANNOTATION_SOURCE: &str = "hosting.decentraland.org/source";
/// Every scene this controller hosts comes from its own network.
pub const SOURCE_DCL_ONE: &str = "dcl-one";
pub const ANNOTATION_ROOM_EMPTY_SINCE: &str = "hosting.decentraland.org/room-empty-since";
/// The images the pod was created with; the mint accepts a pod whose spec still names them.
pub const ANNOTATION_ENGINE_IMAGE: &str = "hosting.decentraland.org/engine-image";
pub const ANNOTATION_SUPERVISOR_IMAGE: &str = "hosting.decentraland.org/supervisor-image";
/// When the controller found the pod failed; the pod is kept, and minting refused, until the
/// failure cooldown ends. Added once, never changed.
pub const ANNOTATION_FAILED_AT: &str = "hosting.decentraland.org/failed-at";

/// Genesis City's id: its realm on the gatekeeper routes, in the allow list, in storage and in
/// the scene key. Its rooms are named with the node's realm instead ([`GenesisRoomRealm`]).
pub const GENESIS_REALM: &str = "main";

/// The realm Genesis City's scene rooms are named with, `scene:<realm>:<hash>`: the node's
/// `REALM_NAME`, which players read from its `/about` and sign. The only shared realm hosted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenesisRoomRealm(String);

#[derive(Debug, thiserror::Error)]
#[error(
    "the node's realm name {0:?} cannot name a Genesis City scene room (empty, a world name, a `:`, or not as parsed)"
)]
pub struct InvalidRoomRealm(pub String);

impl GenesisRoomRealm {
    /// Refuses a name the gatekeeper would not name a Genesis room with: empty, world-shaped
    /// (`*.eth`), with a `:`, or changed by parsing (whitespace, `/`, control characters).
    pub fn new(name: &str) -> Result<Self, InvalidRoomRealm> {
        use crate::comms::world_identity::{WorldName, is_world_realm_name};
        let usable = WorldName::parse(name).is_ok_and(|n| n.display() == name)
            && !name.contains(':')
            && !is_world_realm_name(name);
        if usable {
            Ok(Self(name.to_owned()))
        } else {
            Err(InvalidRoomRealm(name.chars().take(64).collect()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for GenesisRoomRealm {
    fn default() -> Self {
        Self(GENESIS_REALM.to_owned())
    }
}

/// The selector of every pod this controller manages.
pub fn selector() -> String {
    format!("{LABEL_NAME}={APP_NAME},{LABEL_MANAGED_BY}={MANAGED_BY}")
}

/// `scene-` and the first 40 hex digits of `sha256(room + "\n" + entity hash)`.
pub fn pod_name(room: &str, entity_hash: &str) -> String {
    let digest = Sha256::digest(format!("{room}\n{entity_hash}").as_bytes());
    format!("{NAME_PREFIX}{}", &hex::encode(digest)[..40])
}

/// An entity hash usable as a label value and in a claim: 1 to 63 of `[A-Za-z0-9-]`, starting
/// and ending alphanumeric.
pub fn is_entity_hash(hash: &str) -> bool {
    let bytes = hash.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
}

/// A parcel, `x,y`, read as deployers write it (spaces around the numbers, leading zeros) and
/// written canonically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Parcel {
    pub x: i64,
    pub y: i64,
}

impl Parcel {
    pub fn parse(raw: &str) -> Option<Self> {
        let (x, y) = raw.split_once(',')?;
        let number = |s: &str| {
            let s = s.trim();
            let digits = s.strip_prefix('-').unwrap_or(s);
            if !(1..=10).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse::<i64>().ok()
        };
        Some(Self {
            x: number(x)?,
            y: number(y)?,
        })
    }
}

impl fmt::Display for Parcel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{}", self.x, self.y)
    }
}

/// `x,y;x,y` in the given order.
pub fn join_parcels(parcels: &[Parcel]) -> String {
    parcels
        .iter()
        .map(Parcel::to_string)
        .collect::<Vec<_>>()
        .join(";")
}

pub fn parse_parcels(raw: &str) -> Option<Vec<Parcel>> {
    let parcels = raw
        .split(';')
        .map(Parcel::parse)
        .collect::<Option<Vec<_>>>()?;
    (!parcels.is_empty()).then_some(parcels)
}

/// What a pod hosts. Everything a credential decision reads comes from here, built by the
/// controller from the content server and read back from the pod's own annotations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// The canonical LiveKit room.
    pub room: String,
    /// The realm name exactly as the realm's `/about` reports it (`configurations.realmName`):
    /// what players announce to Pulse, so the grant and `add-scene` carry it unchanged.
    pub realm: String,
    pub entity_hash: String,
    pub base_parcel: Parcel,
    pub parcels: Vec<Parcel>,
    /// The content base the engine loads the scene from: `<content>/contents/` follows it.
    pub content_url: String,
    pub execution_id: String,
}

impl Assignment {
    /// The world of a world scene's room, lowercase.
    pub fn world(&self) -> Option<String> {
        crate::comms::rooms::decode_world_scene_room(&self.room).map(|(w, _)| w.key().to_owned())
    }

    pub fn is_world(&self) -> bool {
        self.world().is_some()
    }

    /// Where the scene lives for the gatekeeper, the content servers and storage: its world's
    /// name (lowercase), or [`GENESIS_REALM`].
    pub fn location(&self) -> String {
        self.world().unwrap_or_else(|| GENESIS_REALM.to_owned())
    }

    pub fn pod_name(&self) -> String {
        pod_name(&self.room, &self.entity_hash)
    }

    /// The legacy telemetry scope: `world:<world>:<base>` or `genesis:<base>`.
    pub fn scene_key(&self) -> String {
        if let Some(world) = self.world() {
            format!("world:{world}:{}", self.base_parcel)
        } else {
            format!("genesis:{}", self.base_parcel)
        }
    }

    pub fn urn(&self) -> String {
        format!(
            "urn:decentraland:entity:{}?=&baseUrl={}/contents/",
            self.entity_hash,
            self.content_url.trim_end_matches('/')
        )
    }

    pub fn labels(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            (LABEL_NAME.into(), APP_NAME.into()),
            (LABEL_MANAGED_BY.into(), MANAGED_BY.into()),
            (LABEL_ENTITY_HASH.into(), self.entity_hash.clone()),
            (LABEL_SCHEMA.into(), SCHEMA.into()),
        ])
    }

    pub fn annotations(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            (ANNOTATION_ROOM.into(), self.room.clone()),
            (ANNOTATION_REALM.into(), self.realm.clone()),
            (ANNOTATION_SCENE_KEY.into(), self.scene_key()),
            (ANNOTATION_ENTITY_HASH.into(), self.entity_hash.clone()),
            (ANNOTATION_URN.into(), self.urn()),
            (ANNOTATION_BASE_PARCEL.into(), self.base_parcel.to_string()),
            (ANNOTATION_PARCELS.into(), join_parcels(&self.parcels)),
            (ANNOTATION_EXECUTION_ID.into(), self.execution_id.clone()),
            (ANNOTATION_SOURCE.into(), SOURCE_DCL_ONE.into()),
        ])
    }

    /// Reads an assignment back from a pod's labels and annotations; `None` unless every field
    /// is present and consistent (the name, the label and the annotation agree).
    pub fn from_pod_metadata(
        name: &str,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
    ) -> Option<Self> {
        let get = |key: &str| annotations.get(key).map(String::as_str);
        let entity_hash = get(ANNOTATION_ENTITY_HASH)?;
        if labels.get(LABEL_ENTITY_HASH).map(String::as_str) != Some(entity_hash)
            || labels.get(LABEL_MANAGED_BY).map(String::as_str) != Some(MANAGED_BY)
            || !is_entity_hash(entity_hash)
        {
            return None;
        }
        let urn = get(ANNOTATION_URN)?;
        let content_url = urn
            .strip_prefix(&format!("urn:decentraland:entity:{entity_hash}?=&baseUrl="))?
            .strip_suffix("/contents/")?;
        let assignment = Self {
            room: get(ANNOTATION_ROOM)?.to_owned(),
            realm: get(ANNOTATION_REALM)?.to_owned(),
            entity_hash: entity_hash.to_owned(),
            base_parcel: Parcel::parse(get(ANNOTATION_BASE_PARCEL)?)?,
            parcels: parse_parcels(get(ANNOTATION_PARCELS)?)?,
            content_url: content_url.to_owned(),
            execution_id: get(ANNOTATION_EXECUTION_ID)?.to_owned(),
        };
        (assignment.pod_name() == name).then_some(assignment)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn world_assignment() -> Assignment {
        Assignment {
            room: crate::comms::rooms::worlds_service_scene_room(
                &crate::comms::world_identity::WorldName::parse("boedo.dcl.eth").unwrap(),
                &crate::comms::world_identity::SceneId::parse("bafkreiscene").unwrap(),
            ),
            realm: "Boedo.dcl.eth".into(),
            entity_hash: "bafkreiscene".into(),
            base_parcel: Parcel { x: 0, y: 0 },
            parcels: vec![Parcel { x: 0, y: 0 }, Parcel { x: 0, y: 1 }],
            content_url: "https://node.example.org/worlds-content-server".into(),
            execution_id: "6d1f7d58-0f4e-4bd0-9d8e-3c1f5f0d6b9a".into(),
        }
    }

    /// The contract's derivation, pinned: `sha256("w1:…\nbafkreiscene")`.
    #[test]
    fn pod_name_is_the_first_40_hex_of_the_room_and_hash_digest() {
        let digest = hex::encode(Sha256::digest(b"scene:main:bafkreiscene\nbafkreiscene"));
        let name = pod_name("scene:main:bafkreiscene", "bafkreiscene");
        assert_eq!(name, format!("scene-{}", &digest[..40]));
        assert_eq!(name.len(), 46);
        assert_ne!(name, pod_name("scene:main:bafkreiscene", "bafkreiother"));
        assert_ne!(
            pod_name("ab", "c"),
            pod_name("a", "bc"),
            "the newline separates the room from the hash"
        );
    }

    #[test]
    fn metadata_round_trips_and_carries_the_contract_keys() {
        let a = world_assignment();
        let labels = a.labels();
        let annotations = a.annotations();
        assert_eq!(labels[LABEL_NAME], "scene-pod");
        assert_eq!(labels[LABEL_MANAGED_BY], "multiplayer-hosting");
        assert_eq!(labels[LABEL_SCHEMA], "1");
        assert_eq!(annotations[ANNOTATION_SCENE_KEY], "world:boedo.dcl.eth:0,0");
        assert_eq!(
            annotations[ANNOTATION_URN],
            "urn:decentraland:entity:bafkreiscene?=&baseUrl=https://node.example.org/worlds-content-server/contents/"
        );
        assert_eq!(annotations[ANNOTATION_PARCELS], "0,0;0,1");
        assert_eq!(annotations[ANNOTATION_SOURCE], "dcl-one");
        assert!(!annotations.contains_key(ANNOTATION_ROOM_EMPTY_SINCE));
        assert_eq!(
            Assignment::from_pod_metadata(&a.pod_name(), &labels, &annotations),
            Some(a.clone())
        );
        // A name that is not this scene's, or a label that disagrees, reads as nothing.
        assert_eq!(
            Assignment::from_pod_metadata("scene-other", &labels, &annotations),
            None
        );
        let mut forged = labels.clone();
        forged.insert(LABEL_ENTITY_HASH.into(), "bafkreiother".into());
        assert_eq!(
            Assignment::from_pod_metadata(&a.pod_name(), &forged, &annotations),
            None
        );
    }

    #[test]
    fn genesis_scene_key_has_no_realm() {
        let a = Assignment {
            room: "scene:main:bafkreiscene".into(),
            realm: GENESIS_REALM.into(),
            base_parcel: Parcel { x: -12, y: 80 },
            ..world_assignment()
        };
        assert_eq!(a.scene_key(), "genesis:-12,80");
        assert!(!a.is_world());
    }

    #[test]
    fn parcels_parse_as_deployers_write_them() {
        assert_eq!(Parcel::parse(" 01, -2 "), Some(Parcel { x: 1, y: -2 }));
        for bad in ["1", "1,2,3", "a,1", "1,", "12345678901,0", "1 2,3"] {
            assert_eq!(Parcel::parse(bad), None, "{bad}");
        }
        assert_eq!(parse_parcels(""), None);
    }

    #[test]
    fn entity_hashes_fit_a_label_value() {
        assert!(is_entity_hash(
            "bafkreigx3qmvxsdcwphxuyhsfx6k5zthgzs3qfbjjv4yx5uh7spmnlzd6e"
        ));
        assert!(is_entity_hash(
            "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG"
        ));
        for bad in ["", "-a", "a-", "a_b", "a.b", &"a".repeat(64), "a\nb"] {
            assert!(!is_entity_hash(bad), "{bad:?}");
        }
    }
}
