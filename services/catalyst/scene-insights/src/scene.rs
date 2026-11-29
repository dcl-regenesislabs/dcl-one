//! The scene a request targets, read only from the signed `x-identity-metadata`, and the
//! deployed scene it resolves to. The scene key is the telemetry scope the hosting controller
//! writes on each scene pod (`hosting.decentraland.org/scene-key`) and the collector stamps on
//! every record (`dcl.scene.key`): `world:<lowercase world>:<base parcel>` or
//! `genesis:<base parcel>`, the base parcel of the deployed entity, never the parcel asked for.

use std::fmt;

use serde_json::{Map, Value};

use crate::error::ApiError;

/// The realm name of Genesis City in the signed metadata.
pub const GENESIS_REALM: &str = "main";

/// The longest World name accepted (an ENS name).
const MAX_WORLD_NAME: usize = 255;

/// A parcel, `x,y`, read as deployers write it (spaces around the numbers, leading zeros) and
/// written canonically, as the hosting controller does.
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

/// What the signed metadata names: a World by name (and one of its scenes' parcels when it has
/// several), or a Genesis City scene by any of its parcels.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SceneTarget {
    World {
        name: String,
        parcel: Option<Parcel>,
    },
    Genesis {
        parcel: Parcel,
    },
}

/// A World name as the CLI normalizes it: lowercase, `[a-z0-9][a-z0-9.-]*`, an ENS name
/// (`.eth`); a bare name is a DCL name (`<name>.dcl.eth`).
pub fn normalize_world_name(raw: &str) -> Option<String> {
    let name = raw.trim().to_lowercase();
    let first = name.bytes().next()?;
    if !first.is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
    {
        return None;
    }
    let name = if name.ends_with(".eth") {
        name
    } else {
        format!("{name}.dcl.eth")
    };
    (name.len() <= MAX_WORLD_NAME && !name.contains("..")).then_some(name)
}

impl SceneTarget {
    /// World `{sceneId, realmName, parcel?}` (`sceneId` and `realmName` the same name) or
    /// Genesis `{parcel, realmName: "main"}`. Other fields are ignored.
    pub fn from_metadata(metadata: &Map<String, Value>) -> Result<Self, ApiError> {
        let text = |key: &str| -> Result<Option<&str>, ApiError> {
            match metadata.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.as_str())),
                Some(_) => Err(ApiError::bad_request(format!(
                    "The signed metadata's {key} must be a string"
                ))),
            }
        };
        let parcel = text("parcel")?
            .map(|raw| {
                Parcel::parse(raw).ok_or_else(|| {
                    ApiError::bad_request("The signed metadata's parcel must be \"x,y\"")
                })
            })
            .transpose()?;
        let realm = text("realmName")?;
        match (text("sceneId")?, realm) {
            (None, Some(GENESIS_REALM)) => match parcel {
                Some(parcel) => Ok(Self::Genesis { parcel }),
                None => Err(ApiError::bad_request(
                    "A Genesis City scene needs a parcel in the signed metadata",
                )),
            },
            (Some(_), Some(GENESIS_REALM)) => Err(ApiError::bad_request(
                "The signed metadata names a sceneId in Genesis City; send only the parcel",
            )),
            (Some(scene), Some(realm)) => {
                let name = normalize_world_name(scene).ok_or_else(|| {
                    ApiError::bad_request("The signed metadata's sceneId is not a World name")
                })?;
                if normalize_world_name(realm).as_deref() != Some(name.as_str()) {
                    return Err(ApiError::bad_request(
                        "The signed metadata's sceneId and realmName name different Worlds",
                    ));
                }
                Ok(Self::World { name, parcel })
            }
            _ => Err(ApiError::bad_request(
                "The signed metadata names no scene: send {sceneId, realmName, parcel?} for a World or {parcel, realmName: \"main\"} for Genesis City",
            )),
        }
    }
}

/// A deployed scene, as the content or worlds server has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scene {
    /// The World, lowercase; `None` in Genesis City.
    pub world: Option<String>,
    pub entity_id: String,
    pub base: Parcel,
    pub parcels: Vec<Parcel>,
    /// `metadata.logsPermissions`, the valid addresses lowercased.
    pub logs_permissions: Vec<String>,
}

impl Scene {
    /// The telemetry scope: `world:<world>:<base>` or `genesis:<base>`.
    pub fn key(&self) -> String {
        match &self.world {
            Some(world) => format!("world:{world}:{}", self.base),
            None => format!("genesis:{}", self.base),
        }
    }

    /// The entity's base and `logsPermissions` over `footprint`, the parcels the server holds
    /// it at (Genesis City: its `pointers`; a World: its scene entry's `parcels`), never the
    /// metadata's own list. The base is `scene.base`, else the first metadata parcel, as the
    /// hosting controller reads it; a base outside the footprint, or no footprint, reads as
    /// nothing, so a scene can never name another scene's key.
    pub fn from_entity(world: Option<&str>, entity: &Value, footprint: &[Parcel]) -> Option<Self> {
        let metadata = entity.get("metadata")?;
        let scene = metadata.get("scene");
        let base = scene
            .and_then(|s| s.get("base"))
            .and_then(Value::as_str)
            .and_then(Parcel::parse)
            .or_else(|| {
                scene
                    .and_then(|s| s.get("parcels"))
                    .and_then(Value::as_array)
                    .and_then(|list| list.first())
                    .and_then(Value::as_str)
                    .and_then(Parcel::parse)
            })?;
        if !footprint.contains(&base) {
            return None;
        }
        let logs_permissions = metadata
            .get("logsPermissions")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .filter_map(normalize_address)
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            world: world.map(str::to_owned),
            entity_id: entity
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            base,
            parcels: footprint.to_vec(),
            logs_permissions,
        })
    }
}

/// The parcels of a server-side list (`pointers`, a scene entry's `parcels`); anything else in
/// it is skipped.
pub fn parcels_of(list: Option<&Value>) -> Vec<Parcel> {
    list.and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|p| p.as_str().and_then(Parcel::parse))
                .collect()
        })
        .unwrap_or_default()
}

/// `0x` and 40 hex digits, lowercased.
pub fn normalize_address(raw: &str) -> Option<String> {
    let lower = raw.trim().to_lowercase();
    let hex = lower.strip_prefix("0x")?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(lower)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target(metadata: Value) -> Result<SceneTarget, ApiError> {
        SceneTarget::from_metadata(metadata.as_object().unwrap())
    }

    #[test]
    fn world_and_genesis_targets_come_from_the_metadata_the_cli_signs() {
        assert_eq!(
            target(json!({"sceneId": "boedo.dcl.eth", "realmName": "boedo.dcl.eth"})).unwrap(),
            SceneTarget::World {
                name: "boedo.dcl.eth".into(),
                parcel: None
            }
        );
        assert_eq!(
            target(json!({"sceneId": "Boedo.eth", "realmName": "boedo.eth", "parcel": "10,-2"}))
                .unwrap(),
            SceneTarget::World {
                name: "boedo.eth".into(),
                parcel: Some(Parcel { x: 10, y: -2 })
            }
        );
        assert_eq!(
            target(json!({"parcel": "-125,-96", "realmName": "main"})).unwrap(),
            SceneTarget::Genesis {
                parcel: Parcel { x: -125, y: -96 }
            }
        );
    }

    #[test]
    fn malformed_or_inconsistent_metadata_is_refused() {
        for bad in [
            json!({}),
            json!({"realmName": "main"}),
            json!({"parcel": "1,1"}),
            json!({"sceneId": "a.dcl.eth", "realmName": "b.dcl.eth"}),
            json!({"sceneId": "a.dcl.eth"}),
            json!({"sceneId": "a:b", "realmName": "a:b"}),
            json!({"sceneId": "../x", "realmName": "../x"}),
            json!({"sceneId": "a.dcl.eth", "realmName": "a.dcl.eth", "parcel": "1;1"}),
            json!({"parcel": 3, "realmName": "main"}),
            json!({"sceneId": "main", "realmName": "main", "parcel": "1,1"}),
        ] {
            assert_eq!(
                target(bad.clone()).unwrap_err().status,
                axum::http::StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }
    }

    #[test]
    fn the_key_uses_the_deployed_base_parcel_as_the_controller_does() {
        let entity = json!({
            "id": "bafyscene",
            "metadata": {
                "scene": { "base": " 0, 01", "parcels": ["0,1", "0,0", "junk"] },
                "logsPermissions": ["0xAbCdEf0123456789abcdef0123456789ABCDEF01", "nope", 7]
            }
        });
        let footprint = parcels_of(Some(&json!(["0,1", "0,0"])));
        let scene = Scene::from_entity(Some("boedo.dcl.eth"), &entity, &footprint).unwrap();
        assert_eq!(scene.key(), "world:boedo.dcl.eth:0,1");
        assert_eq!(scene.parcels, footprint);
        assert_eq!(
            scene.logs_permissions,
            vec!["0xabcdef0123456789abcdef0123456789abcdef01".to_string()]
        );
        let genesis = Scene::from_entity(
            None,
            &json!({"metadata": {"scene": {"parcels": ["-12,80"]}}}),
            &[Parcel { x: -12, y: 80 }],
        )
        .unwrap();
        assert_eq!(genesis.key(), "genesis:-12,80");
        assert_eq!(
            Scene::from_entity(None, &json!({"metadata": {}}), &footprint),
            None
        );
    }

    #[test]
    fn a_base_outside_the_served_footprint_names_no_scene() {
        // Metadata naming another parcel as its base, or listing parcels the server does not
        // hold it at, never reaches that parcel's key.
        let entity = json!({
            "metadata": { "scene": { "base": "5,5", "parcels": ["5,5", "0,0"] } }
        });
        assert_eq!(
            Scene::from_entity(None, &entity, &[Parcel { x: 0, y: 0 }]),
            None
        );
        assert_eq!(Scene::from_entity(None, &entity, &[]), None);
    }
}
