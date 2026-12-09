//! The system scene's API, for a guest: the ops behind
//! `~system/BevyExplorerApi` (`modules/SystemApi.js`), each called by its name with its
//! arguments as JSON and answered with its result as JSON. The guest runs that module as it
//! is, over these, so what the module does around its ops is not written twice.
//!
//! Only the system scene is answered: any other is refused here, before an op is reached.

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use super::prelude::*;
use crate::{system_api, SuperUserScene};

pub const METHODS: &[&str] = &["Describe", "Op"];
// `Op` is asked for an answer before it returns only for an op in `ANSWERED_AT_ONCE`
pub const SYNC: &[&str] = &["Describe", "Op"];

/// The ops that answer before they return. A guest calls these, and no others, in the
/// synchronous form.
const ANSWERED_AT_ONCE: &[&str] = &[
    "op_get_current_login",
    "op_login_guest",
    "op_login_cancel",
    "op_logout",
    "op_set_ui_focus",
    "op_set_home_scene",
    "op_clear_home_scene",
    "op_set_lobby_stage",
    "op_set_item_purchase_state",
    "op_send_chat",
    "op_send_chat_reaction",
    "op_set_chat_bubble_text",
    "op_set_avatar_shape_nametag",
    "op_send_reaction",
    "op_set_shop_request_refused",
    "op_bridge_to_page",
    "op_quit",
    "op_set_single_permission",
    "op_set_permanent_permission",
    "op_get_permission_types",
    "op_set_interactable_area",
    "op_set_world_password",
    "op_get_dm_user_state_stream",
    "op_close_dm_user_state_stream",
    "op_delete_dm_history",
    "op_set_community_channels",
    "op_close_connectivity_stream",
    "op_retry_connectivity",
    "op_get_voice_chat_state_stream",
    "op_close_voice_chat_state_stream",
    "op_get_community_voice_update_stream",
    "op_close_community_voice_update_stream",
    "op_voice_chat_action",
];

/// The ops that answer later.
const ANSWERED_LATER: &[&str] = &[
    "op_check_for_update",
    "op_motd",
    "op_get_previous_login",
    "op_login_previous",
    "op_login_new_code",
    "op_login_new_success",
    "op_settings",
    "op_set_setting",
    "op_get_settings_stream",
    "op_read_settings_stream",
    "op_kernel_fetch_headers",
    "op_set_avatar",
    "op_deploy_outfits",
    "op_native_input",
    "op_get_bindings",
    "op_set_bindings",
    "op_console_command",
    "op_live_scene_info",
    "op_get_home_scene",
    "op_get_self_preview",
    "op_set_preview_collection",
    "op_get_self_preview_event_stream",
    "op_read_self_preview_event_stream",
    "op_get_service_urls",
    "op_get_welcome",
    "op_accept_terms",
    "op_get_official_wallets",
    "op_get_feature_flags",
    "op_get_satellite_view",
    "op_get_satellite_tile",
    "op_get_world_access",
    "op_get_system_action_stream",
    "op_read_system_action_stream",
    "op_get_chat_stream",
    "op_read_chat_stream",
    "op_get_chat_reaction_stream",
    "op_read_chat_reaction_stream",
    "op_get_reaction_stream",
    "op_read_reaction_stream",
    "op_get_bridge_stream",
    "op_read_bridge_stream",
    "op_get_user_profile",
    "op_get_compact_profiles",
    "op_get_permission_request_stream",
    "op_read_permission_request_stream",
    "op_get_permission_used_stream",
    "op_read_permission_used_stream",
    "op_get_permanent_permissions",
    "op_get_mic_state",
    "op_set_mic_enabled",
    "op_get_voice_stream",
    "op_read_voice_stream",
    "op_get_hover_stream",
    "op_read_hover_stream",
    "op_get_proximity_stream",
    "op_read_proximity_stream",
    "op_get_photo_mode_stream",
    "op_read_photo_mode_stream",
    "op_get_world_access_stream",
    "op_read_world_access_stream",
    "op_get_profile_changed_stream",
    "op_read_profile_changed_stream",
    "op_get_scene_loading_ui_stream",
    "op_read_scene_loading_ui_stream",
    "op_get_analytics_event_stream",
    "op_read_analytics_event_stream",
    "op_get_avatar_modifiers",
    "op_get_friendship_event_stream",
    "op_read_friendship_event_stream",
    "op_get_friends",
    "op_get_mutual_friends",
    "op_get_sent_friend_requests",
    "op_get_received_friend_requests",
    "op_get_social_initialized",
    "op_get_online_friends",
    "op_get_friend_connectivity_stream",
    "op_read_friend_connectivity_stream",
    "op_send_friend_request",
    "op_accept_friend_request",
    "op_reject_friend_request",
    "op_cancel_friend_request",
    "op_delete_friend",
    "op_block_user",
    "op_unblock_user",
    "op_get_blocked_users",
    "op_get_blocking_status",
    "op_read_dm_user_state_stream",
    "op_get_dm_history",
    "op_get_community_connectivity_stream",
    "op_read_community_connectivity_stream",
    "op_get_block_update_stream",
    "op_read_block_update_stream",
    "op_set_nearby_muted",
    "op_get_nearby_mute_stream",
    "op_read_nearby_mute_stream",
    "op_get_connectivity_stream",
    "op_read_connectivity_stream",
    "op_get_portables_stream",
    "op_read_portables_stream",
    "op_read_voice_chat_state_stream",
    "op_read_community_voice_update_stream",
    "op_get_texture_optimization_stream",
    "op_read_texture_optimization_stream",
    "op_get_map_pins_stream",
    "op_read_map_pins_stream",
    "op_get_item_purchase_request_stream",
    "op_read_item_purchase_request_stream",
    "op_get_shop_request_stream",
    "op_read_shop_request_stream",
    "op_get_platform_ban_stream",
    "op_read_platform_ban_stream",
    "op_check_platform_ban",
    "op_get_scene_ban_stream",
    "op_read_scene_ban_stream",
];

#[derive(Serialize)]
struct Described {
    sync: &'static [&'static str],
    r#async: &'static [&'static str],
    module: &'static str,
}

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    if state.borrow().try_borrow::<SuperUserScene>().is_none() {
        return Err(String::from("BevyExplorerApi is the system scene's alone"));
    }
    match method {
        "Describe" => answer(Described {
            sync: ANSWERED_AT_ONCE,
            r#async: ANSWERED_LATER,
            module: include_str!("../modules/SystemApi.js"),
        }),
        "Op" => {
            let (name, args): (String, Vec<Value>) =
                serde_json::from_slice(request).map_err(text)?;
            op(state, &name, args).await
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

/// An op's arguments, as the tuple it takes them in. One left off the end is null, as an
/// argument a JavaScript caller leaves out is undefined; any past the last are dropped.
fn given<T: DeserializeOwned>(mut args: Vec<Value>, count: usize) -> Result<T, String> {
    args.resize(count, Value::Null);
    serde_json::from_value(Value::Array(args)).map_err(text)
}

fn answer(value: impl Serialize) -> Reply {
    serde_json::to_vec(&value).map_err(text)
}

/// The answer of an op that answers with nothing.
fn done() -> Reply {
    answer(())
}

fn answered<T: Serialize, E: ToString>(result: Result<T, E>) -> Reply {
    answer(result.map_err(text)?)
}

// One arm per op, in the order `SystemApi.js` and the two other sets of wrappers list them.
async fn op(state: Rc<RefCell<impl State>>, name: &str, args: Vec<Value>) -> Reply {
    match name {
        "op_check_for_update" => answered(system_api::op_check_for_update(state).await),
        "op_motd" => answered(system_api::op_motd(state).await),
        "op_get_current_login" => answer(system_api::op_get_current_login(&*state.borrow())),
        "op_get_previous_login" => answered(system_api::op_get_previous_login(state).await),
        "op_login_previous" => answered(system_api::op_login_previous(state).await),
        "op_login_new_code" => answered(system_api::op_login_new_code(state).await),
        "op_login_new_success" => answered(system_api::op_login_new_success(state).await),
        "op_login_guest" => {
            system_api::op_login_guest(&mut *state.borrow_mut());
            done()
        }
        "op_login_cancel" => {
            system_api::op_login_cancel(&mut *state.borrow_mut());
            done()
        }
        "op_logout" => {
            system_api::op_logout(&mut *state.borrow_mut());
            done()
        }
        "op_settings" => answered(system_api::op_settings(state).await),
        "op_set_setting" => {
            let (name, val) = given(args, 2)?;
            answered(system_api::op_set_setting(state, name, val).await)
        }
        "op_get_settings_stream" => answer(system_api::op_get_settings_stream(state).await),
        "op_read_settings_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_settings_stream(state, rid).await)
        }
        "op_kernel_fetch_headers" => {
            let (uri, method, meta) = given(args, 3)?;
            answered(system_api::op_kernel_fetch_headers(state, uri, method, meta).await)
        }
        "op_set_avatar" => {
            let (owner, avatar) = given(args, 2)?;
            answered(system_api::op_set_avatar(state, owner, avatar).await)
        }
        "op_deploy_outfits" => {
            let (address, outfits) = given(args, 2)?;
            answered(system_api::op_deploy_outfits(state, address, outfits).await)
        }
        "op_native_input" => answered(system_api::op_native_input(state).await),
        "op_get_bindings" => answered(system_api::op_get_bindings(state).await),
        "op_set_bindings" => {
            let (bindings,) = given(args, 1)?;
            answered(system_api::op_set_bindings(state, bindings).await)
        }
        "op_set_ui_focus" => {
            let (ui, text, scroll, covered, menu) = given(args, 5)?;
            answered(system_api::op_set_ui_focus(
                state, ui, text, scroll, covered, menu,
            ))
        }
        "op_console_command" => {
            let (cmd, args) = given(args, 2)?;
            answered(system_api::op_console_command(state, cmd, args).await)
        }
        "op_live_scene_info" => answered(system_api::op_live_scene_info(state).await),
        "op_get_home_scene" => answered(system_api::op_get_home_scene(state).await),
        "op_get_self_preview" => answered(system_api::op_get_self_preview(state).await),
        "op_set_preview_collection" => {
            let (collection,) = given(args, 1)?;
            answered(system_api::op_set_preview_collection(state, collection).await)
        }
        "op_get_self_preview_event_stream" => {
            answer(system_api::op_get_self_preview_event_stream(state).await)
        }
        "op_read_self_preview_event_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_self_preview_event_stream(state, rid).await)
        }
        "op_get_service_urls" => answered(system_api::op_get_service_urls(state).await),
        "op_get_welcome" => answered(system_api::op_get_welcome(state).await),
        "op_accept_terms" => answered(system_api::op_accept_terms(state).await),
        "op_get_official_wallets" => answered(system_api::op_get_official_wallets(state).await),
        "op_get_feature_flags" => {
            let (names,) = given(args, 1)?;
            answered(system_api::op_get_feature_flags(state, names).await)
        }
        "op_get_satellite_view" => answered(system_api::op_get_satellite_view(state).await),
        "op_get_satellite_tile" => {
            let (path,) = given(args, 1)?;
            answered(system_api::op_get_satellite_tile(state, path).await)
        }
        "op_get_world_access" => {
            let (world,) = given(args, 1)?;
            answered(system_api::op_get_world_access(state, world).await)
        }
        "op_set_home_scene" => {
            let (realm, parcel) = given(args, 2)?;
            {
                system_api::op_set_home_scene(state, realm, parcel);
                done()
            }
        }
        "op_clear_home_scene" => {
            system_api::op_clear_home_scene(state);
            done()
        }
        "op_set_lobby_stage" => {
            let (stage,) = given(args, 1)?;
            system_api::op_set_lobby_stage(state, stage);
            done()
        }
        "op_set_item_purchase_state" => {
            let (id, purchase_state) = given(args, 2)?;
            system_api::op_set_item_purchase_state(state, id, purchase_state);
            done()
        }
        "op_get_system_action_stream" => {
            answer(system_api::op_get_system_action_stream(state).await)
        }
        "op_read_system_action_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_system_action_stream(state, rid).await)
        }
        "op_get_chat_stream" => answer(system_api::op_get_chat_stream(state).await),
        "op_read_chat_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_chat_stream(state, rid).await)
        }
        "op_send_chat" => {
            let (message, channel) = given(args, 2)?;
            {
                system_api::op_send_chat(state, message, channel);
                done()
            }
        }
        "op_get_chat_reaction_stream" => {
            answer(system_api::op_get_chat_reaction_stream(state).await)
        }
        "op_read_chat_reaction_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_chat_reaction_stream(state, rid).await)
        }
        "op_send_chat_reaction" => {
            let (channel, message_id, emoji, remove, participation) = given(args, 5)?;
            {
                system_api::op_send_chat_reaction(
                    state,
                    channel,
                    message_id,
                    emoji,
                    remove,
                    participation,
                );
                done()
            }
        }
        "op_set_chat_bubble_text" => {
            let (message_id, message) = given(args, 2)?;
            {
                system_api::op_set_chat_bubble_text(state, message_id, message);
                done()
            }
        }
        "op_set_avatar_shape_nametag" => {
            let (entity, nametag) = given(args, 2)?;
            system_api::op_set_avatar_shape_nametag(state, entity, nametag);
            done()
        }
        "op_get_reaction_stream" => answer(system_api::op_get_reaction_stream(state).await),
        "op_read_reaction_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_reaction_stream(state, rid).await)
        }
        "op_send_reaction" => {
            let (emoji,) = given(args, 1)?;
            system_api::op_send_reaction(state, emoji);
            done()
        }
        "op_bridge_to_page" => {
            let (msg,) = given(args, 1)?;
            {
                system_api::op_bridge_to_page(state, msg);
                done()
            }
        }
        "op_get_bridge_stream" => answer(system_api::op_get_bridge_stream(state).await),
        "op_read_bridge_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_bridge_stream(state, rid).await)
        }
        "op_get_user_profile" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_get_user_profile(state, address).await)
        }
        "op_get_compact_profiles" => {
            let (addresses,) = given(args, 1)?;
            answered(system_api::op_get_compact_profiles(state, addresses).await)
        }
        "op_quit" => {
            system_api::op_quit(state);
            done()
        }
        "op_get_permission_request_stream" => {
            answer(system_api::op_get_permission_request_stream(state).await)
        }
        "op_read_permission_request_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_permission_request_stream(state, rid).await)
        }
        "op_get_permission_used_stream" => {
            answer(system_api::op_get_permission_used_stream(state).await)
        }
        "op_read_permission_used_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_permission_used_stream(state, rid).await)
        }
        "op_set_single_permission" => {
            let (id, allow) = given(args, 2)?;
            {
                system_api::op_set_single_permission(state, id, allow);
                done()
            }
        }
        "op_set_permanent_permission" => {
            let (level, value, permission_type, allow): (String, _, _, _) = given(args, 4)?;
            answered(system_api::op_set_permanent_permission(
                state,
                &level,
                value,
                permission_type,
                allow,
            ))
        }
        "op_get_permanent_permissions" => {
            let (level, value): (String, _) = given(args, 2)?;
            answered(system_api::op_get_permanent_permissions(state, &level, value).await)
        }
        "op_get_permission_types" => answer(system_api::op_get_permission_types()),
        "op_set_interactable_area" => {
            let (left, top, right, bottom) = given(args, 4)?;
            {
                system_api::op_set_interactable_area(state, left, top, right, bottom);
                done()
            }
        }
        "op_get_mic_state" => answered(system_api::op_get_mic_state(state).await),
        "op_set_mic_enabled" => {
            let (enabled,) = given(args, 1)?;
            {
                system_api::op_set_mic_enabled(state, enabled).await;
                done()
            }
        }
        "op_get_voice_stream" => answer(system_api::op_get_voice_stream(state).await),
        "op_read_voice_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_voice_stream(state, rid).await)
        }
        "op_get_hover_stream" => answer(system_api::op_get_hover_stream(state).await),
        "op_read_hover_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_hover_stream(state, rid).await)
        }
        "op_get_proximity_stream" => answer(system_api::op_get_proximity_stream(state).await),
        "op_read_proximity_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_proximity_stream(state, rid).await)
        }
        "op_get_photo_mode_stream" => answer(system_api::op_get_photo_mode_stream(state).await),
        "op_read_photo_mode_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_photo_mode_stream(state, rid).await)
        }
        "op_get_world_access_stream" => answer(system_api::op_get_world_access_stream(state).await),
        "op_read_world_access_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_world_access_stream(state, rid).await)
        }
        "op_set_world_password" => {
            let (password,) = given(args, 1)?;
            {
                system_api::op_set_world_password(state, password);
                done()
            }
        }
        "op_get_profile_changed_stream" => {
            answer(system_api::op_get_profile_changed_stream(state).await)
        }
        "op_read_profile_changed_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_profile_changed_stream(state, rid).await)
        }
        "op_get_scene_loading_ui_stream" => {
            answer(system_api::op_get_scene_loading_ui_stream(state).await)
        }
        "op_read_scene_loading_ui_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_scene_loading_ui_stream(state, rid).await)
        }
        "op_get_analytics_event_stream" => {
            answer(system_api::op_get_analytics_event_stream(state).await)
        }
        "op_read_analytics_event_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_analytics_event_stream(state, rid).await)
        }
        "op_get_avatar_modifiers" => answered(system_api::op_get_avatar_modifiers(state).await),
        "op_get_friendship_event_stream" => {
            answer(system_api::op_get_friendship_event_stream(state).await)
        }
        "op_read_friendship_event_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_friendship_event_stream(state, rid).await)
        }
        "op_get_friends" => answered(system_api::op_get_friends(state).await),
        "op_get_mutual_friends" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_get_mutual_friends(state, address).await)
        }
        "op_get_sent_friend_requests" => {
            answered(system_api::op_get_sent_friend_requests(state).await)
        }
        "op_get_received_friend_requests" => {
            answered(system_api::op_get_received_friend_requests(state).await)
        }
        "op_get_social_initialized" => answered(system_api::op_get_social_initialized(state).await),
        "op_get_online_friends" => answered(system_api::op_get_online_friends(state).await),
        "op_get_friend_connectivity_stream" => {
            answer(system_api::op_get_friend_connectivity_stream(state).await)
        }
        "op_read_friend_connectivity_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_friend_connectivity_stream(state, rid).await)
        }
        "op_send_friend_request" => {
            let (address, message) = given(args, 2)?;
            answered(system_api::op_send_friend_request(state, address, message).await)
        }
        "op_accept_friend_request" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_accept_friend_request(state, address).await)
        }
        "op_reject_friend_request" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_reject_friend_request(state, address).await)
        }
        "op_cancel_friend_request" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_cancel_friend_request(state, address).await)
        }
        "op_delete_friend" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_delete_friend(state, address).await)
        }
        "op_block_user" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_block_user(state, address).await)
        }
        "op_unblock_user" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_unblock_user(state, address).await)
        }
        "op_get_blocked_users" => answered(system_api::op_get_blocked_users(state).await),
        "op_get_blocking_status" => answered(system_api::op_get_blocking_status(state).await),
        "op_get_dm_user_state_stream" => {
            let (address,) = given(args, 1)?;
            answer(system_api::op_get_dm_user_state_stream(state, address))
        }
        "op_read_dm_user_state_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_dm_user_state_stream(state, rid).await)
        }
        "op_close_dm_user_state_stream" => {
            let (rid,) = given(args, 1)?;
            {
                system_api::op_close_dm_user_state_stream(state, rid);
                done()
            }
        }
        "op_get_dm_history" => {
            let (address,) = given(args, 1)?;
            answered(system_api::op_get_dm_history(state, address).await)
        }
        "op_delete_dm_history" => {
            let (address,) = given(args, 1)?;
            {
                system_api::op_delete_dm_history(state, address);
                done()
            }
        }
        "op_get_community_connectivity_stream" => {
            answer(system_api::op_get_community_connectivity_stream(state).await)
        }
        "op_read_community_connectivity_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_community_connectivity_stream(state, rid).await)
        }
        "op_set_community_channels" => {
            let (communities,) = given(args, 1)?;
            {
                system_api::op_set_community_channels(state, communities);
                done()
            }
        }
        "op_get_block_update_stream" => answer(system_api::op_get_block_update_stream(state).await),
        "op_read_block_update_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_block_update_stream(state, rid).await)
        }
        "op_set_nearby_muted" => {
            let (address, muted) = given(args, 2)?;
            answered(system_api::op_set_nearby_muted(state, address, muted).await)
        }
        "op_get_nearby_mute_stream" => answer(system_api::op_get_nearby_mute_stream(state).await),
        "op_read_nearby_mute_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_nearby_mute_stream(state, rid).await)
        }
        "op_get_connectivity_stream" => answer(system_api::op_get_connectivity_stream(state).await),
        "op_read_connectivity_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_connectivity_stream(state, rid).await)
        }
        "op_close_connectivity_stream" => {
            let (rid,) = given(args, 1)?;
            system_api::op_close_connectivity_stream(state, rid);
            done()
        }
        "op_retry_connectivity" => {
            system_api::op_retry_connectivity(state);
            done()
        }
        "op_get_portables_stream" => answer(system_api::op_get_portables_stream(state).await),
        "op_read_portables_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_portables_stream(state, rid).await)
        }
        "op_get_voice_chat_state_stream" => {
            answer(system_api::op_get_voice_chat_state_stream(state))
        }
        "op_read_voice_chat_state_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_voice_chat_state_stream(state, rid).await)
        }
        "op_close_voice_chat_state_stream" => {
            let (rid,) = given(args, 1)?;
            system_api::op_close_voice_chat_state_stream(state, rid);
            done()
        }
        "op_get_community_voice_update_stream" => {
            answer(system_api::op_get_community_voice_update_stream(state))
        }
        "op_read_community_voice_update_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_community_voice_update_stream(state, rid).await)
        }
        "op_close_community_voice_update_stream" => {
            let (rid,) = given(args, 1)?;
            system_api::op_close_community_voice_update_stream(state, rid);
            done()
        }
        "op_voice_chat_action" => {
            let (action,) = given(args, 1)?;
            answered(system_api::op_voice_chat_action(state, action))
        }
        "op_get_texture_optimization_stream" => {
            answer(system_api::op_get_texture_optimization_stream(state).await)
        }
        "op_read_texture_optimization_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_texture_optimization_stream(state, rid).await)
        }
        "op_get_map_pins_stream" => answer(system_api::op_get_map_pins_stream(state).await),
        "op_read_map_pins_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_map_pins_stream(state, rid).await)
        }
        "op_get_item_purchase_request_stream" => {
            answer(system_api::op_get_item_purchase_request_stream(state).await)
        }
        "op_read_item_purchase_request_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_item_purchase_request_stream(state, rid).await)
        }
        "op_get_shop_request_stream" => {
            answer(system_api::op_get_shop_request_stream(state).await)
        }
        "op_read_shop_request_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_shop_request_stream(state, rid).await)
        }
        "op_set_shop_request_refused" => {
            let (id, reason) = given(args, 2)?;
            system_api::op_set_shop_request_refused(state, id, reason);
            done()
        }
        "op_get_platform_ban_stream" => {
            answer(system_api::op_get_platform_ban_stream(state).await)
        }
        "op_read_platform_ban_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_platform_ban_stream(state, rid).await)
        }
        "op_check_platform_ban" => answered(system_api::op_check_platform_ban(state).await),
        "op_get_scene_ban_stream" => answer(system_api::op_get_scene_ban_stream(state).await),
        "op_read_scene_ban_stream" => {
            let (rid,) = given(args, 1)?;
            answered(system_api::op_read_scene_ban_stream(state, rid).await)
        }
        _ => Err(format!("{name} is not an op of BevyExplorerApi")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{ANSWERED_AT_ONCE, ANSWERED_LATER};

    // The guest runs `SystemApi.js` over the ops listed here, and an op the module calls that
    // is not listed is one the system scene does not have in a guest.
    #[test]
    fn every_op_the_module_calls_is_listed_and_answered() {
        let module = include_str!("../modules/SystemApi.js");
        let called: BTreeSet<&str> = module
            .split("Deno.core.ops.")
            .skip(1)
            .map(|rest| {
                let end = rest
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(rest.len());
                &rest[..end]
            })
            .collect();
        let at_once: BTreeSet<&str> = ANSWERED_AT_ONCE.iter().copied().collect();
        let later: BTreeSet<&str> = ANSWERED_LATER.iter().copied().collect();
        assert_eq!(
            at_once.intersection(&later).collect::<Vec<_>>(),
            Vec::<&&str>::new(),
            "listed twice"
        );
        let listed: BTreeSet<&str> = at_once.union(&later).copied().collect();
        assert_eq!(
            called.difference(&listed).collect::<Vec<_>>(),
            Vec::<&&str>::new(),
            "called by the module and not listed"
        );
        let dispatcher = include_str!("bevy_explorer_api.rs");
        let unanswered: Vec<&&str> = listed
            .iter()
            .filter(|name| !dispatcher.contains(&format!("\"{name}\" =>")))
            .collect();
        assert_eq!(unanswered, Vec::<&&str>::new(), "listed with no arm in `op`");
    }
}
