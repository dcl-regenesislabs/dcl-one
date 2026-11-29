//! The hosting controller's strict scene room reads, signed by the authoritative key:
//! `GET /v1/scene-rooms` (the occupied scene rooms) and `GET /v1/scene-rooms/{realm}/{scene_id}`
//! (one room's wallets). A LiveKit failure is a 503, never an empty room. Answers are
//! `no-store`: a cached roster would read a room as it no longer is.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{OriginalUri, Path, State};
use axum::http::HeaderMap;
use axum::http::header::CACHE_CONTROL;
use serde::Serialize;

use crate::gatekeeper::SharedState;
use crate::gatekeeper::errors::{ApiError, unauthorized};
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

/// The scene room of `scene_id` in `realm`, only for input already canonical: Genesis City
/// (`main`) or a lowercase world name, and a scene id parsing leaves unchanged.
pub fn scene_room(realm: &str, scene_id: &str) -> Option<String> {
    let scene = SceneId::parse(scene_id)
        .ok()
        .filter(|s| s.as_str() == scene_id && !s.is_world_shaped() && !scene_id.contains(':'))?;
    let room = if realm == GENESIS_CITY_REALM {
        gatekeeper_scene_room(realm, scene_id)
    } else if is_world_realm_name(realm) {
        let world = WorldName::parse(realm).ok().filter(|w| w.key() == realm)?;
        worlds_service_scene_room(&world, &scene)
    } else {
        return None;
    };
    let identity = scene_room_identity(&room)?;
    (identity.0 == realm && identity.1 == scene_id).then_some(room)
}

/// The realm and scene of a canonical Genesis City or world scene room.
pub fn canonical_scene_room(room: &str) -> Option<(String, String)> {
    let (realm, scene) = scene_room_identity(room)?;
    (scene_room(&realm, &scene).as_deref() == Some(room)).then_some((realm, scene))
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

/// GET /v1/scene-rooms: every canonical Genesis City or world scene room LiveKit counts at least
/// one participant in, from one complete room list. Other realms' rooms are left out.
pub async fn list(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<NoStore<OccupiedRooms>, ApiError> {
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
            let (realm, scene_id) = canonical_scene_room(&room)?;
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

/// GET /v1/scene-rooms/{realm}/{scene_id}: the wallets in that scene's room; a room LiveKit
/// does not have is empty. Only canonical input is read: the signed path folds case.
pub async fn get(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    Path((realm, scene_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<NoStore<SceneRoom>, ApiError> {
    let local = format!("/v1/scene-rooms/{realm}/{scene_id}");
    authorize(&state, &uri, &local, &headers).await?;
    let room =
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
            scene_room("main", "bafkreiscene").as_deref(),
            Some("scene:main:bafkreiscene")
        );
        let room = scene_room("boedo.dcl.eth", "bafkreiscene").unwrap();
        assert!(room.starts_with("w1:"), "{room}");
        assert_eq!(
            canonical_scene_room(&room),
            Some(("boedo.dcl.eth".into(), "bafkreiscene".into()))
        );
        assert_eq!(
            canonical_scene_room("scene:main:QmCaseBearing"),
            Some(("main".into(), "QmCaseBearing".into()))
        );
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
            assert_eq!(scene_room(realm, scene), None, "{realm:?} {scene:?}");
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
            assert_eq!(canonical_scene_room(room), None, "{room}");
        }
    }
}
