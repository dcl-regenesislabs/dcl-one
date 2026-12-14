//! The multiplayer controller's strict scene room reads, signed by the authoritative key:
//! `GET /v1/scene-rooms?occupied=true` (the occupied scene rooms) and `GET /v1/scene-rooms/{realm}/{scene_id}`
//! (one room's wallets). A LiveKit failure is a 503, never an empty room. Answers are
//! `no-store`: a cached roster would read a room as it no longer is.
//!
//! Genesis City is `main` on these routes (the `{realm}` segment and the `realm` field), while
//! its rooms are named with this node's `REALM_NAME` (`scene:<REALM_NAME>:<sceneId>`), the realm
//! players sign. No other shared realm's room is ever read or listed.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{OriginalUri, Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::http::header::CACHE_CONTROL;
use serde::Serialize;

use crate::gatekeeper::SharedState;
use crate::gatekeeper::errors::{ApiError, forbidden, unauthorized};
use crate::gatekeeper::livekit::address_from_identity;
use crate::rooms::{
    ParsedRoom, decode_world_scene_room, gatekeeper_scene_room, parse_room,
    worlds_service_scene_room,
};
use crate::shared::signed_fetch::SignedPath;
use crate::world_identity::{GENESIS_CITY_REALM, RealmId, SceneId, WorldName, is_world_realm_name};

pub const LIST_PATH: &str = "/v1/scene-rooms";
pub const MEMBER_PATH: &str = "/v1/scene-rooms/{realm}/{scene_id}";

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OccupiedRoom {
    pub room: String,
    pub realm: String,
    pub scene_id: String,
    pub num_participants: u32,
}

#[derive(Debug, Serialize)]
pub struct OccupiedRooms {
    pub rooms: Vec<OccupiedRoom>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneRoom {
    pub room: String,
    pub realm: String,
    pub scene_id: String,
    pub participants: Vec<String>,
}

/// The realm and scene a scene room's name carries; [`scene_room`] says whether it is canonical.
fn scene_room_identity(room: &str) -> Option<(String, String)> {
    match parse_room(room)? {
        ParsedRoom::WorldScene(_) => decode_world_scene_room(room)
            .map(|(world, scene)| (world.key().to_owned(), scene.as_str().to_owned())),
        ParsedRoom::Local(resolved) => match (resolved.realm, resolved.scene_id) {
            (RealmId::Shared(realm), Some(scene)) => Some((realm, scene.as_str().to_owned())),
            _ => None,
        },
        ParsedRoom::WorldLobby(_) => None,
    }
}

/// The realm Genesis City's scene rooms are named with: `node_realm` (`REALM_NAME`), unless it
/// cannot name one (empty, world-shaped, with a `:`, or changed by parsing), when no Genesis
/// room is hosted.
pub fn genesis_room_realm(node_realm: &str) -> Option<&str> {
    let usable = WorldName::parse(node_realm).is_ok_and(|n| n.display() == node_realm)
        && !node_realm.contains(':')
        && !is_world_realm_name(node_realm);
    usable.then_some(node_realm)
}

/// Whether `scene_id` has an entity hash's shape (`Qm...`, `bafy...`): ASCII letters and digits.
fn is_entity_hash_shaped(scene_id: &str) -> bool {
    !scene_id.is_empty() && scene_id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The scene room of `scene_id` in `realm`, only for input already canonical: Genesis City
/// (`main`, its room named with `node_realm`) or a lowercase world name, and a scene id shaped
/// like an entity hash. The adapter route mints the same room for such an id; ids of any other
/// shape (a preview scene's, a world name) name no room here.
pub fn scene_room(realm: &str, scene_id: &str, node_realm: &str) -> Option<String> {
    let scene = SceneId::parse(scene_id)
        .ok()
        .filter(|s| s.as_str() == scene_id && is_entity_hash_shaped(scene_id))?;
    let room = if realm == GENESIS_CITY_REALM {
        let room_realm = genesis_room_realm(node_realm)?;
        let room = gatekeeper_scene_room(room_realm, scene_id);
        let identity = scene_room_identity(&room)?;
        return (identity.0 == room_realm && identity.1 == scene_id).then_some(room);
    } else if is_world_realm_name(realm) {
        let world = WorldName::parse(realm).ok().filter(|w| w.key() == realm)?;
        worlds_service_scene_room(&world, &scene)
    } else {
        return None;
    };
    let identity = scene_room_identity(&room)?;
    (identity.0 == realm && identity.1 == scene_id).then_some(room)
}

/// The realm (`main` for Genesis City) and scene of a canonical Genesis City or world scene
/// room on a node whose `REALM_NAME` is `node_realm`.
pub fn canonical_scene_room(room: &str, node_realm: &str) -> Option<(String, String)> {
    let (realm, scene) = scene_room_identity(room)?;
    let realm = if is_world_realm_name(&realm) {
        realm
    } else if genesis_room_realm(node_realm) == Some(realm.as_str()) {
        GENESIS_CITY_REALM.to_owned()
    } else {
        return None;
    };
    (scene_room(&realm, &scene, node_realm).as_deref() == Some(room)).then_some((realm, scene))
}

/// 503 while no authoritative address is set, 401 for a bad signature, 403 for another signer.
async fn authorize(
    state: &SharedState,
    uri: &axum::http::Uri,
    local: &str,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let Some(expected) = state.settings.authoritative_server_address.as_ref() else {
        return Err(ApiError::labeled(
            503,
            "authority-not-configured",
            "AUTHORITATIVE_SERVER_ADDRESS is not set",
        ));
    };
    let sf = crate::gatekeeper::auth::verify_server_signed_fetch(
        headers,
        "get",
        &SignedPath::at(uri, local),
        state.eip1654(),
    )
    .await
    .map_err(|_| unauthorized("Access denied, invalid signed-fetch request"))?;
    if sf.signer == *expected {
        Ok(())
    } else {
        Err(forbidden("Access denied, invalid server public key"))
    }
}

/// Whether the query is exactly the explicit `occupied=true` filter.
fn occupied_filter(query: Option<&str>) -> bool {
    let mut pairs = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes());
    matches!(
        (pairs.next(), pairs.next()),
        (Some((key, value)), None) if key == "occupied" && value == "true"
    )
}

type NoStore<T> = ([(axum::http::HeaderName, &'static str); 1], Json<T>);

fn livekit_unavailable(error: impl std::fmt::Debug) -> ApiError {
    tracing::warn!(?error, "scene room read failed");
    ApiError::labeled(503, "livekit-unavailable", "LiveKit could not be read")
}

fn require_livekit(state: &SharedState) -> Result<(), ApiError> {
    if state.livekit.configured {
        Ok(())
    } else {
        Err(livekit_unavailable("LiveKit is not configured"))
    }
}

/// GET /v1/scene-rooms?occupied=true: every canonical Genesis City or world scene room LiveKit counts at least
/// one participant in, from one complete room list; a Genesis room's `realm` is `main`. Other
/// realms' rooms are left out.
pub async fn list(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<NoStore<OccupiedRooms>, ApiError> {
    authorize(&state, &uri, LIST_PATH, &headers).await?;
    if !occupied_filter(query.as_deref()) {
        return Err(ApiError::labeled(
            400,
            "occupied-required",
            "Only the occupied scene rooms are listed: ask for occupied=true",
        ));
    }
    require_livekit(&state)?;
    let counts = state
        .room_service()
        .room_counts()
        .await
        .map_err(livekit_unavailable)?;
    let mut rooms: Vec<OccupiedRoom> = counts
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .filter_map(|(room, num_participants)| {
            let (realm, scene_id) = canonical_scene_room(&room, &state.settings.realm_name)?;
            Some(OccupiedRoom {
                room,
                realm,
                scene_id,
                num_participants,
            })
        })
        .collect();
    rooms.sort_by(|a, b| a.room.cmp(&b.room));
    Ok(([(CACHE_CONTROL, "no-store")], Json(OccupiedRooms { rooms })))
}

/// GET /v1/scene-rooms/{realm}/{scene_id}: the wallets in that scene's room; a room `ListRooms`
/// does not list is empty. Only canonical input is read: the signed path folds case.
pub async fn get(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    Path((realm, scene_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<NoStore<SceneRoom>, ApiError> {
    let local = format!("/v1/scene-rooms/{realm}/{scene_id}");
    authorize(&state, &uri, &local, &headers).await?;
    let node_realm = &state.settings.realm_name;
    let room = match scene_room(&realm, &scene_id, node_realm) {
        Some(room) => room,
        // Canonical input on a node whose REALM_NAME names no Genesis room: the node's fault.
        None if genesis_room_realm(node_realm).is_none()
            && scene_room(&realm, &scene_id, GENESIS_CITY_REALM).is_some() =>
        {
            return Err(ApiError::labeled(
                503,
                "genesis-not-hosted",
                "This node's REALM_NAME cannot name a Genesis City room",
            ));
        }
        None => return Err(ApiError::bad_request("Not a scene room")),
    };
    require_livekit(&state)?;
    let identities = state
        .room_service()
        .listed_identities(&room)
        .await
        .map_err(livekit_unavailable)?;
    let participants: BTreeSet<String> = identities
        .iter()
        .filter_map(|id| address_from_identity(id))
        .collect();
    Ok((
        [(CACHE_CONTROL, "no-store")],
        Json(SceneRoom {
            room,
            realm,
            scene_id,
            participants: participants.into_iter().collect(),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_genesis_and_world_scene_rooms_round_trip() {
        assert_eq!(
            scene_room("main", "bafkreiscene", "main").as_deref(),
            Some("scene:main:bafkreiscene")
        );
        let room = scene_room("boedo.dcl.eth", "bafkreiscene", "main").unwrap();
        assert!(room.starts_with("w1:"), "{room}");
        assert_eq!(
            canonical_scene_room(&room, "main"),
            Some(("boedo.dcl.eth".into(), "bafkreiscene".into()))
        );
        assert_eq!(
            canonical_scene_room("scene:main:QmCaseBearing", "main"),
            Some(("main".into(), "QmCaseBearing".into()))
        );
    }

    #[test]
    fn entity_hashes_of_both_forms_name_a_room() {
        for scene in [
            "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG",
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
            "bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy",
        ] {
            let genesis = scene_room("main", scene, "main").unwrap();
            assert_eq!(genesis, format!("scene:main:{scene}"));
            assert_eq!(
                canonical_scene_room(&genesis, "main"),
                Some(("main".into(), scene.into()))
            );
            let world = scene_room("boedo.dcl.eth", scene, "main").unwrap();
            assert_eq!(
                canonical_scene_room(&world, "main"),
                Some(("boedo.dcl.eth".into(), scene.into()))
            );
        }
    }

    #[test]
    fn a_scene_id_that_is_not_letters_and_digits_names_no_room() {
        for scene in [
            "a?b",
            "a#b",
            "..",
            "%",
            "a%20b",
            "bafkrei_scene",
            "bafkrei.scene",
            "b64-cHJldmlldw",
            "bafkreiscen\u{e9}",
        ] {
            for realm in ["main", "boedo.dcl.eth"] {
                assert_eq!(scene_room(realm, scene, "main"), None, "{realm} {scene:?}");
            }
            // such a room is not listed either
            assert_eq!(
                canonical_scene_room(&format!("scene:main:{scene}"), "main"),
                None,
                "{scene:?}"
            );
        }
    }

    #[test]
    fn genesis_rooms_carry_the_node_realm_name_and_read_as_main() {
        assert_eq!(
            scene_room("main", "bafkreiscene", "other").as_deref(),
            Some("scene:other:bafkreiscene")
        );
        assert_eq!(
            canonical_scene_room("scene:other:bafkreiscene", "other"),
            Some(("main".into(), "bafkreiscene".into()))
        );
        // The node's room realm is not a second name for Genesis City on the routes.
        assert_eq!(scene_room("other", "bafkreiscene", "other"), None);
        for room in [
            "scene:main:bafkreiscene",
            "scene:OTHER:bafkreiscene",
            "scene:any-realm-a-player-signs:bafkreiscene",
        ] {
            assert_eq!(canonical_scene_room(room, "other"), None, "{room}");
        }
        let world = scene_room("boedo.dcl.eth", "bafkreiscene", "other").unwrap();
        assert_eq!(
            canonical_scene_room(&world, "other"),
            Some(("boedo.dcl.eth".into(), "bafkreiscene".into()))
        );
    }

    #[test]
    fn a_node_realm_that_cannot_name_a_genesis_room_hosts_none() {
        for node in ["", " main", "boedo.dcl.eth", "a:b", "a/b"] {
            assert_eq!(genesis_room_realm(node), None, "{node:?}");
            assert_eq!(scene_room("main", "bafkreiscene", node), None, "{node:?}");
            assert_eq!(
                canonical_scene_room(&format!("scene:{node}:bafkreiscene"), node),
                None,
                "{node:?}"
            );
        }
        assert_eq!(genesis_room_realm("e2e-node"), Some("e2e-node"));
    }

    #[test]
    fn non_canonical_input_names_no_room() {
        for (realm, scene) in [
            ("MAIN", "bafkreiscene"),
            ("Boedo.dcl.eth", "bafkreiscene"),
            (" boedo.dcl.eth", "bafkreiscene"),
            ("main", " bafkreiscene"),
            ("main", "bafkreiscene "),
            ("main", "boedo.dcl.eth"),
            ("boedo.dcl.eth", "other.dcl.eth"),
            ("main", "a:b"),
            ("a:b", "bafkreiscene"),
            ("hela", "bafkreiscene"),
            ("LocalPreview", "bafkreiscene"),
            ("", "bafkreiscene"),
        ] {
            assert_eq!(
                scene_room(realm, scene, "main"),
                None,
                "{realm:?} {scene:?}"
            );
        }
    }

    #[test]
    fn only_genesis_city_and_world_scene_rooms_are_listed() {
        for room in [
            "world-boedo.dcl.eth",
            "island-I1",
            "voice-chat-private-6f1b4f8a-6a1e-4c2f-9b3d-0d9a2c7b1e55",
            "private-messages",
            "scene:main",
            "scene:a:b:c",
            "scene:hela:bafkreiscene",
            "scene:anything-a-player-signs:bafkreiscene",
            "scene:MAIN:bafkreiscene",
            "scene:main:boedo.dcl.eth",
        ] {
            assert_eq!(canonical_scene_room(room, "main"), None, "{room}");
        }
    }
}
