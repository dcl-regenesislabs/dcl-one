use super::prelude::*;
use crate::restricted_actions as ops;

pub const METHODS: &[&str] = &[
    "MovePlayerTo",
    "WalkPlayerTo",
    "TeleportTo",
    "TriggerEmote",
    "ChangeRealm",
    "OpenExternalUrl",
    "OpenNftDialog",
    "SetCommunicationsAdapter",
    "TriggerSceneEmote",
    "SetUiFocus",
    "ClearUiFocus",
    "GetUiFocus",
    "CopyToClipboard",
    "StopEmote",
    "OpenExplorerUi",
];
pub const SYNC: &[&str] = &["TriggerEmote", "SetCommunicationsAdapter", "StopEmote"];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "MovePlayerTo" => {
            let request = decode::<proto::MovePlayerToRequest>(request)?;
            let position = request
                .new_relative_position
                .ok_or("movePlayerTo: no newRelativePosition")?;
            let success = ops::op_move_player_to(
                state,
                position,
                request.camera_target,
                request.avatar_target,
                request.duration,
            )
            .await
            .map_err(text)?;
            Ok(proto::MovePlayerToResponse { success }.encode_to_vec())
        }
        "WalkPlayerTo" => {
            let request = decode::<proto::WalkPlayerToRequest>(request)?;
            let position = request
                .new_relative_position
                .ok_or("walkPlayerTo: no newRelativePosition")?;
            let success =
                ops::op_walk_player_to(state, position, request.stop_threshold, request.timeout)
                    .await
                    .map_err(text)?;
            Ok(proto::WalkPlayerToResponse { success }.encode_to_vec())
        }
        "TeleportTo" => {
            let request = decode::<proto::TeleportToRequest>(request)?;
            let parcel = request.world_coordinates;
            ops::op_teleport_to(
                state,
                parcel.map(|parcel| parcel.x as i32),
                parcel.map(|parcel| parcel.y as i32),
                request.realm,
                // the request has no field for a spawn point's name
                None,
            )
            .await
            .map_err(text)?;
            Ok(proto::TeleportToResponse {}.encode_to_vec())
        }
        "TriggerEmote" => {
            let request = decode::<proto::TriggerEmoteRequest>(request)?;
            // `mask`'s only value is 0: presence, not value, is the signal
            ops::op_emote(
                &mut *state.borrow_mut(),
                request.predefined_emote,
                request.mask.is_some(),
            )
            .map_err(text)?;
            Ok(proto::TriggerEmoteResponse {}.encode_to_vec())
        }
        "ChangeRealm" => {
            let request = decode::<proto::ChangeRealmRequest>(request)?;
            let success = ops::op_change_realm(state, request.realm, request.message)
                .await
                .map_err(text)?;
            Ok(proto::SuccessResponse { success }.encode_to_vec())
        }
        "OpenExternalUrl" => {
            let request = decode::<proto::OpenExternalUrlRequest>(request)?;
            let success = ops::op_external_url(state, request.url)
                .await
                .map_err(text)?;
            Ok(proto::SuccessResponse { success }.encode_to_vec())
        }
        "OpenNftDialog" => {
            let request = decode::<proto::OpenNftDialogRequest>(request)?;
            ops::op_open_nft_dialog(state, request.urn)
                .await
                .map_err(text)?;
            Ok(proto::SuccessResponse { success: true }.encode_to_vec())
        }
        "SetCommunicationsAdapter" => {
            crate::op_error(
                state,
                "ERROR \"RestrictedActions::setCommunicationsAdapter not implemented\"".to_owned(),
            );
            Ok(proto::SuccessResponse { success: false }.encode_to_vec())
        }
        "TriggerSceneEmote" => {
            let request = decode::<proto::TriggerSceneEmoteRequest>(request)?;
            // The scene is told it worked whatever happens, and an emote that is not in the
            // scene's content is only an error in its log: the module does not wait for the op.
            if let Err(error) = ops::op_scene_emote(
                state.clone(),
                request.src,
                request.r#loop.unwrap_or_default(),
                request.mask.is_some(),
            )
            .await
            {
                crate::op_error(
                    state,
                    format!("ERROR \"RestrictedActions::triggerSceneEmote\" {error}"),
                );
            }
            Ok(proto::SuccessResponse { success: true }.encode_to_vec())
        }
        "SetUiFocus" | "ClearUiFocus" | "GetUiFocus" => {
            let (apply, element_id) = match method {
                "SetUiFocus" => (
                    true,
                    Some(decode::<proto::SetUiFocusRequest>(request)?.element_id),
                ),
                "ClearUiFocus" => (true, None),
                _ => (false, None),
            };
            let focus = ops::op_ui_focus(state, apply, element_id)
                .await
                .map_err(text)?;
            Ok(proto::UiFocusResponse {
                element_id: focus.element_id,
            }
            .encode_to_vec())
        }
        "CopyToClipboard" => {
            let request = decode::<proto::CopyToClipboardRequest>(request)?;
            ops::op_copy_to_clipboard(state, request.text)
                .await
                .map_err(text)?;
            Ok(proto::EmptyResponse {}.encode_to_vec())
        }
        "StopEmote" => {
            ops::op_stop_emote(&mut *state.borrow_mut()).map_err(text)?;
            Ok(proto::SuccessResponse { success: true }.encode_to_vec())
        }
        "OpenExplorerUi" => {
            let request = decode::<proto::OpenExplorerUiRequest>(request)?;
            let item_urn = match request.params {
                Some(proto::open_explorer_ui_request::Params::ItemPurchase(item)) => Some(item.urn),
                None => None,
            };
            let open_result = ops::op_open_explorer_ui(
                state,
                request.ui,
                request.request_id.unwrap_or(0),
                item_urn,
            )
            .await
            .map_err(text)?;
            Ok(proto::OpenExplorerUiResponse { open_result }.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
