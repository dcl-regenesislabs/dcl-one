//! The hosting controller's strict scene room reads, signed by the authoritative key:
//! `GET /v1/scene-rooms` (the occupied scene rooms) and `GET /v1/scene-rooms/{realm}/{scene_id}`
//! (one room's wallets). A LiveKit failure is a 503, never an empty room.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{OriginalUri, Path, State};
use axum::http::HeaderMap;
use serde::Serialize;

use crate::gatekeeper::SharedState;
use crate::gatekeeper::errors::{ApiError, unauthorized};
use crate::gatekeeper::livekit::address_from_identity;
use crate::rooms::{
    ParsedRoom, decode_world_scene_room, gatekeeper_scene_room, parse_room,
    worlds_service_scene_room,
};
use crate::shared::signed_fetch::SignedPath;
use crate::world_identity::{RealmId, SceneId, WorldName, is_world_realm_name};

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

/// The realm (a world key, or a Genesis realm as named) and scene of a canonical scene room.
pub fn scene_room_identity(room: &str) -> Option<(String, String)> {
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

/// The canonical scene room of `scene_id` in `realm`, and its identity read back from it.
pub fn scene_room(realm: &str, scene_id: &str) -> Option<(String, String, String)> {
    let room = if is_world_realm_name(realm) {
        let world = WorldName::parse(realm).ok()?;
        worlds_service_scene_room(&world, &SceneId::parse(scene_id).ok()?)
    } else {
        gatekeeper_scene_room(realm, scene_id)
    };
    let (realm, scene) = scene_room_identity(&room)?;
    Some((room, realm, scene))
}

async fn authorize(
    state: &SharedState,
    uri: &axum::http::Uri,
    local: &str,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let sf = crate::gatekeeper::auth::verify_server_signed_fetch(
        headers,
        "get",
        &SignedPath::at(uri, local),
        state.eip1654(),
    )
    .await
    .map_err(|_| unauthorized("Access denied, invalid signed-fetch request"))?;
    match state.settings.authoritative_server_address.as_ref() {
        Some(expected) if sf.signer == *expected => Ok(()),
        _ => Err(unauthorized("Access denied, invalid server public key")),
    }
}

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

/// GET /v1/scene-rooms: every canonical scene room LiveKit counts at least one participant in,
/// from one complete room list.
pub async fn list(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<OccupiedRooms>, ApiError> {
    authorize(&state, &uri, LIST_PATH, &headers).await?;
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
            let (realm, scene_id) = scene_room_identity(&room)?;
            Some(OccupiedRoom {
                room,
                realm,
                scene_id,
                num_participants,
            })
        })
        .collect();
    rooms.sort_by(|a, b| a.room.cmp(&b.room));
    Ok(Json(OccupiedRooms { rooms }))
}

/// GET /v1/scene-rooms/{realm}/{scene_id}: the wallets in that scene's room; a room LiveKit
/// does not have is empty.
pub async fn get(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    Path((realm, scene_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<SceneRoom>, ApiError> {
    let local = format!("/v1/scene-rooms/{realm}/{scene_id}");
    authorize(&state, &uri, &local, &headers).await?;
    let (room, realm, scene_id) =
        scene_room(&realm, &scene_id).ok_or_else(|| ApiError::bad_request("Not a scene room"))?;
    require_livekit(&state)?;
    let identities = state
        .room_service()
        .strict_identities(&room)
        .await
        .map_err(livekit_unavailable)?;
    let participants: BTreeSet<String> = identities
        .iter()
        .filter_map(|id| address_from_identity(id))
        .collect();
    Ok(Json(SceneRoom {
        room,
        realm,
        scene_id,
        participants: participants.into_iter().collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genesis_and_world_scene_rooms_round_trip() {
        let (room, realm, scene) = scene_room("main", "bafkreiscene").unwrap();
        assert_eq!(
            (room.as_str(), realm.as_str(), scene.as_str()),
            ("scene:main:bafkreiscene", "main", "bafkreiscene")
        );
        let (room, realm, scene) = scene_room("Boedo.dcl.eth", "bafkreiscene").unwrap();
        assert!(room.starts_with("w1:"), "{room}");
        assert_eq!(
            (realm.as_str(), scene.as_str()),
            ("boedo.dcl.eth", "bafkreiscene")
        );
        assert_eq!(
            scene_room_identity(&room),
            Some(("boedo.dcl.eth".into(), "bafkreiscene".into()))
        );
    }

    #[test]
    fn non_scene_rooms_have_no_identity() {
        for room in [
            "world-boedo.dcl.eth",
            "island-I1",
            "voice-chat-private-6f1b4f8a-6a1e-4c2f-9b3d-0d9a2c7b1e55",
            "private-messages",
            "scene:main",
            "scene:a:b:c",
        ] {
            assert_eq!(scene_room_identity(room), None, "{room}");
        }
        assert!(scene_room("main", "a:b").is_none());
        assert!(scene_room("", "bafkreiscene").is_none());
    }
}
