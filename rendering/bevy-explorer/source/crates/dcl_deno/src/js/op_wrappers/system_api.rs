use crate::js::errors::OpError;
use crate::js::plain::JsPlain;
use common::{
    inputs::{HudPanel, SystemActionEvent},
    profile::{CompactProfile, SerializedProfile},
    structs::{MicState, PermissionType, PermissionUsed, PermissionValue},
};
use dcl_component::proto_components::common::Vector2;
use dcl_js::system_api::{JsBindingsData, PermissionTypeDetail};
use deno_core::{op2, OpDecl, OpState};
use std::{cell::RefCell, rc::Rc};
use system_bridge::{
    settings::SettingInfo, AnalyticsEvent, AvatarModifierState, AvatarShapeNametag,
    BlockUpdateData, BlockedUserData, BlockingStatusData, ChatMessage, ChatReactionData,
    CommunityMemberConnectivityData, CommunityVoiceUpdate, ConnectivitySnapshot,
    DmHistoryEntryData, DmUserStateData, FeatureFlag, FriendConnectivityEvent, FriendData,
    FriendRequestData, FriendStatusData, FriendshipEventUpdate, HomeScene, HoverEvent,
    ItemPurchaseRequest, ItemPurchaseState, ListenedCommunity, LiveSceneInfo, LobbyStage,
    MapPinInfo, OutfitsData, PermanentPermissionItem, PermissionRequestEvent, PhotoModeState,
    PlatformBanNotice, PortableInfo, PreviewCollection, ProfileChangedEvent, ProximityEvent,
    ReactionData, SatelliteView, SceneBanNotice, SceneLoadingUi, SelfPreviewEvent,
    SelfPreviewOptions, SetAvatarData, SetAvatarResult, ShopRefusal, ShopRequest,
    TextureOptimizationStatus, VoiceChatAction, VoiceChatState, VoiceMessage, WelcomeState,
    WorldAccessEvent, WorldAccessVerdict,
};

// list of op declarations
pub fn ops(super_user: bool) -> Vec<OpDecl> {
    if super_user {
        vec![
            op_check_for_update(),
            op_motd(),
            op_get_current_login(),
            op_get_previous_login(),
            op_login_previous(),
            op_login_new_code(),
            op_login_new_success(),
            op_login_cancel(),
            op_login_guest(),
            op_logout(),
            op_settings(),
            op_set_setting(),
            op_get_settings_stream(),
            op_read_settings_stream(),
            op_kernel_fetch_headers(),
            op_set_avatar(),
            op_deploy_outfits(),
            op_native_input(),
            op_get_bindings(),
            op_set_bindings(),
            op_set_ui_focus(),
            op_console_command(),
            op_live_scene_info(),
            op_get_home_scene(),
            op_get_self_preview(),
            op_set_preview_collection(),
            op_get_self_preview_event_stream(),
            op_read_self_preview_event_stream(),
            op_set_home_scene(),
            op_clear_home_scene(),
            op_set_lobby_stage(),
            op_get_service_urls(),
            op_get_official_wallets(),
            op_get_feature_flags(),
            op_get_welcome(),
            op_accept_terms(),
            op_get_satellite_view(),
            op_get_satellite_tile(),
            op_get_world_access(),
            op_get_system_action_stream(),
            op_read_system_action_stream(),
            op_get_chat_stream(),
            op_read_chat_stream(),
            op_send_chat(),
            op_set_chat_bubble_text(),
            op_set_avatar_shape_nametag(),
            op_get_chat_reaction_stream(),
            op_read_chat_reaction_stream(),
            op_send_chat_reaction(),
            op_get_reaction_stream(),
            op_read_reaction_stream(),
            op_send_reaction(),
            op_bridge_to_page(),
            op_get_bridge_stream(),
            op_read_bridge_stream(),
            op_get_user_profile(),
            op_get_compact_profiles(),
            op_quit(),
            op_get_permission_request_stream(),
            op_read_permission_request_stream(),
            op_get_permission_used_stream(),
            op_read_permission_used_stream(),
            op_set_single_permission(),
            op_get_item_purchase_request_stream(),
            op_read_item_purchase_request_stream(),
            op_set_item_purchase_state(),
            op_get_shop_request_stream(),
            op_read_shop_request_stream(),
            op_set_shop_request_refused(),
            op_set_permanent_permission(),
            op_get_permanent_permissions(),
            op_get_permission_types(),
            op_set_interactable_area(),
            op_get_mic_state(),
            op_set_mic_enabled(),
            op_get_voice_stream(),
            op_read_voice_stream(),
            op_set_nearby_muted(),
            op_get_nearby_mute_stream(),
            op_read_nearby_mute_stream(),
            op_get_hover_stream(),
            op_read_hover_stream(),
            op_get_proximity_stream(),
            op_read_proximity_stream(),
            op_get_connectivity_stream(),
            op_read_connectivity_stream(),
            op_close_connectivity_stream(),
            op_retry_connectivity(),
            op_get_photo_mode_stream(),
            op_read_photo_mode_stream(),
            op_get_world_access_stream(),
            op_read_world_access_stream(),
            op_get_platform_ban_stream(),
            op_read_platform_ban_stream(),
            op_check_platform_ban(),
            op_get_scene_ban_stream(),
            op_read_scene_ban_stream(),
            op_set_world_password(),
            op_get_portables_stream(),
            op_read_portables_stream(),
            op_get_map_pins_stream(),
            op_read_map_pins_stream(),
            op_get_profile_changed_stream(),
            op_read_profile_changed_stream(),
            op_get_scene_loading_ui_stream(),
            op_read_scene_loading_ui_stream(),
            op_get_analytics_event_stream(),
            op_read_analytics_event_stream(),
            op_get_texture_optimization_stream(),
            op_read_texture_optimization_stream(),
            op_get_avatar_modifiers(),
            // Social / Friends
            op_get_friendship_event_stream(),
            op_read_friendship_event_stream(),
            op_get_friends(),
            op_get_mutual_friends(),
            op_get_sent_friend_requests(),
            op_get_received_friend_requests(),
            op_get_social_initialized(),
            op_get_online_friends(),
            op_get_friend_connectivity_stream(),
            op_read_friend_connectivity_stream(),
            op_send_friend_request(),
            op_accept_friend_request(),
            op_reject_friend_request(),
            op_cancel_friend_request(),
            op_delete_friend(),
            // Social / Blocking
            op_block_user(),
            op_unblock_user(),
            op_get_blocked_users(),
            op_get_blocking_status(),
            op_get_block_update_stream(),
            op_read_block_update_stream(),
            op_get_dm_user_state_stream(),
            op_read_dm_user_state_stream(),
            op_close_dm_user_state_stream(),
            op_get_dm_history(),
            op_delete_dm_history(),
            // Social / Communities
            op_get_community_connectivity_stream(),
            op_read_community_connectivity_stream(),
            op_set_community_channels(),
            // Voice chat
            op_get_voice_chat_state_stream(),
            op_read_voice_chat_state_stream(),
            op_close_voice_chat_state_stream(),
            op_get_community_voice_update_stream(),
            op_read_community_voice_update_stream(),
            op_close_community_voice_update_stream(),
            op_voice_chat_action(),
        ]
    } else {
        Vec::default()
    }
}

#[op2]
#[serde]
async fn op_check_for_update(state: Rc<RefCell<OpState>>) -> Result<(String, String), OpError> {
    Ok(dcl_js::system_api::op_check_for_update(state).await?)
}

#[op2]
#[string]
async fn op_motd(state: Rc<RefCell<OpState>>) -> Result<String, OpError> {
    Ok(dcl_js::system_api::op_motd(state).await?)
}

#[op2]
#[string]
fn op_get_current_login(state: &mut OpState) -> Option<String> {
    dcl_js::system_api::op_get_current_login(state)
}

#[op2]
#[string]
async fn op_get_previous_login(state: Rc<RefCell<OpState>>) -> Result<Option<String>, OpError> {
    Ok(dcl_js::system_api::op_get_previous_login(state).await?)
}

#[op2]
#[serde]
async fn op_login_previous(state: Rc<RefCell<OpState>>) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_login_previous(state).await?)
}

#[op2]
#[string]
async fn op_login_new_code(state: Rc<RefCell<OpState>>) -> Result<Option<String>, OpError> {
    Ok(dcl_js::system_api::op_login_new_code(state).await?)
}

#[op2]
#[string]
async fn op_login_new_success(state: Rc<RefCell<OpState>>) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_login_new_success(state).await?)
}

#[op2(fast)]
fn op_login_guest(state: &mut OpState) {
    dcl_js::system_api::op_login_guest(state)
}

#[op2(fast)]
fn op_login_cancel(state: &mut OpState) {
    dcl_js::system_api::op_login_cancel(state)
}

#[op2(fast)]
fn op_logout(state: &mut OpState) {
    dcl_js::system_api::op_logout(state)
}

#[op2]
async fn op_settings(state: Rc<RefCell<OpState>>) -> Result<JsPlain<Vec<SettingInfo>>, OpError> {
    Ok(JsPlain(dcl_js::system_api::op_settings(state).await?))
}

#[op2]
#[serde]
async fn op_set_setting(
    state: Rc<RefCell<OpState>>,
    #[string] name: String,
    val: f32,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_set_setting(state, name, val).await?)
}

#[op2]
async fn op_get_settings_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_settings_stream(state).await
}

#[op2]
async fn op_read_settings_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<Vec<SettingInfo>>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_settings_stream(state, rid).await?,
    ))
}

#[op2]
#[serde]
pub async fn op_kernel_fetch_headers(
    state: Rc<RefCell<OpState>>,
    #[string] uri: String,
    #[string] method: Option<String>,
    #[string] meta: Option<String>,
) -> Result<Vec<(String, String)>, OpError> {
    Ok(dcl_js::system_api::op_kernel_fetch_headers(state, uri, method, meta).await?)
}

#[op2]
pub async fn op_set_avatar(
    state: Rc<RefCell<OpState>>,
    #[string] owner: String,
    #[serde] avatar: SetAvatarData,
) -> Result<JsPlain<SetAvatarResult>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_set_avatar(state, owner, avatar).await?,
    ))
}

#[op2]
#[string]
pub async fn op_native_input(state: Rc<RefCell<OpState>>) -> Result<String, OpError> {
    Ok(dcl_js::system_api::op_native_input(state).await?)
}

#[op2]
pub async fn op_get_bindings(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<JsBindingsData>, OpError> {
    Ok(JsPlain(dcl_js::system_api::op_get_bindings(state).await?))
}

#[op2]
#[serde]
pub async fn op_set_bindings(
    state: Rc<RefCell<OpState>>,
    #[serde] bindings: JsBindingsData,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_set_bindings(state, bindings).await?)
}

#[op2]
pub fn op_set_ui_focus(
    state: Rc<RefCell<OpState>>,
    ui: bool,
    text: bool,
    scroll: bool,
    covered: bool,
    #[serde] menu: Option<HudPanel>,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_set_ui_focus(
        state, ui, text, scroll, covered, menu,
    )?)
}

#[op2]
#[string]
pub async fn op_console_command(
    state: Rc<RefCell<OpState>>,
    #[string] cmd: String,
    #[serde] args: Vec<String>,
) -> Result<String, OpError> {
    Ok(dcl_js::system_api::op_console_command(state, cmd, args).await?)
}

#[op2]
pub async fn op_live_scene_info(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Vec<LiveSceneInfo>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_live_scene_info(state).await?,
    ))
}

#[op2]
pub async fn op_get_home_scene(state: Rc<RefCell<OpState>>) -> Result<JsPlain<HomeScene>, OpError> {
    Ok(JsPlain(dcl_js::system_api::op_get_home_scene(state).await?))
}

#[op2]
pub async fn op_get_self_preview(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<SelfPreviewOptions>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_self_preview(state).await?,
    ))
}

#[op2]
#[serde]
pub async fn op_set_preview_collection(
    state: Rc<RefCell<OpState>>,
    #[serde] collection: PreviewCollection,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_set_preview_collection(state, collection).await?)
}

#[op2]
pub async fn op_get_self_preview_event_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_self_preview_event_stream(state).await
}

#[op2]
pub async fn op_read_self_preview_event_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<SelfPreviewEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_self_preview_event_stream(state, rid).await?,
    ))
}

#[op2]
#[serde]
pub async fn op_get_service_urls(
    state: Rc<RefCell<OpState>>,
) -> Result<Vec<(String, String)>, OpError> {
    Ok(dcl_js::system_api::op_get_service_urls(state).await?)
}

#[op2]
#[serde]
pub async fn op_get_official_wallets(state: Rc<RefCell<OpState>>) -> Result<Vec<String>, OpError> {
    Ok(dcl_js::system_api::op_get_official_wallets(state).await?)
}

#[op2]
pub async fn op_get_feature_flags(
    state: Rc<RefCell<OpState>>,
    #[serde] names: Vec<String>,
) -> Result<JsPlain<Vec<FeatureFlag>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_feature_flags(state, names).await?,
    ))
}

#[op2]
pub async fn op_get_welcome(state: Rc<RefCell<OpState>>) -> Result<JsPlain<WelcomeState>, OpError> {
    Ok(JsPlain(dcl_js::system_api::op_get_welcome(state).await?))
}

#[op2]
pub async fn op_accept_terms(state: Rc<RefCell<OpState>>) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_accept_terms(state).await?)
}

#[op2]
pub async fn op_get_world_access(
    state: Rc<RefCell<OpState>>,
    #[string] world: String,
) -> Result<JsPlain<WorldAccessVerdict>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_world_access(state, world).await?,
    ))
}

#[op2]
#[string]
pub async fn op_get_satellite_tile(
    state: Rc<RefCell<OpState>>,
    #[string] path: String,
) -> Result<String, OpError> {
    Ok(dcl_js::system_api::op_get_satellite_tile(state, path).await?)
}

#[op2]
pub async fn op_get_satellite_view(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Option<SatelliteView>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_satellite_view(state).await?,
    ))
}

#[op2]
pub fn op_set_lobby_stage(state: Rc<RefCell<OpState>>, #[serde] stage: Option<LobbyStage>) {
    dcl_js::system_api::op_set_lobby_stage(state, stage);
}

#[op2]
pub fn op_set_home_scene(
    state: Rc<RefCell<OpState>>,
    #[string] realm: String,
    #[serde] parcel: Vector2,
) {
    dcl_js::system_api::op_set_home_scene(state, realm, parcel);
}

#[op2(fast)]
pub fn op_clear_home_scene(state: Rc<RefCell<OpState>>) {
    dcl_js::system_api::op_clear_home_scene(state);
}

#[op2]
pub async fn op_get_system_action_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_system_action_stream(state).await
}

#[op2]
pub async fn op_read_system_action_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<SystemActionEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_system_action_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_chat_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_chat_stream(state).await
}

#[op2]
pub async fn op_read_chat_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ChatMessage>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_chat_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_send_chat(
    state: Rc<RefCell<OpState>>,
    #[string] message: String,
    #[string] channel: String,
) {
    dcl_js::system_api::op_send_chat(state, message, channel)
}

#[op2(fast)]
pub fn op_set_chat_bubble_text(
    state: Rc<RefCell<OpState>>,
    #[string] message_id: String,
    #[string] message: String,
) {
    dcl_js::system_api::op_set_chat_bubble_text(state, message_id, message)
}

#[op2]
pub fn op_set_avatar_shape_nametag(
    state: Rc<RefCell<OpState>>,
    entity: u32,
    #[serde] nametag: Option<AvatarShapeNametag>,
) {
    dcl_js::system_api::op_set_avatar_shape_nametag(state, entity, nametag)
}

#[op2]
pub async fn op_get_chat_reaction_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_chat_reaction_stream(state).await
}

#[op2]
pub async fn op_read_chat_reaction_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ChatReactionData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_chat_reaction_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_send_chat_reaction(
    state: Rc<RefCell<OpState>>,
    #[string] channel: String,
    #[string] message_id: String,
    #[string] emoji: String,
    remove: bool,
    participation: i32,
) {
    dcl_js::system_api::op_send_chat_reaction(
        state,
        channel,
        message_id,
        emoji,
        remove,
        participation,
    )
}

#[op2]
pub async fn op_get_reaction_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_reaction_stream(state).await
}

#[op2]
pub async fn op_read_reaction_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ReactionData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_reaction_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_send_reaction(state: Rc<RefCell<OpState>>, #[string] emoji: String) {
    dcl_js::system_api::op_send_reaction(state, emoji)
}

#[op2(fast)]
pub fn op_bridge_to_page(state: Rc<RefCell<OpState>>, #[string] msg: String) {
    dcl_js::system_api::op_bridge_to_page(state, msg)
}

#[op2]
pub async fn op_get_bridge_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_bridge_stream(state).await
}

#[op2]
#[string]
pub async fn op_read_bridge_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<String, OpError> {
    Ok(dcl_js::system_api::op_read_bridge_stream(state, rid).await?)
}

#[op2]
pub async fn op_get_user_profile(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<JsPlain<SerializedProfile>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_user_profile(state, address).await?,
    ))
}

#[op2]
pub async fn op_get_compact_profiles(
    state: Rc<RefCell<OpState>>,
    #[serde] addresses: Vec<String>,
) -> Result<JsPlain<Vec<CompactProfile>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_compact_profiles(state, addresses).await?,
    ))
}

#[op2(fast)]
pub fn op_quit(state: Rc<RefCell<OpState>>) {
    dcl_js::system_api::op_quit(state);
}

#[op2]
pub async fn op_get_permission_request_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_permission_request_stream(state).await
}

#[op2]
pub async fn op_read_permission_request_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<PermissionRequestEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_permission_request_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_permission_used_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_permission_used_stream(state).await
}

#[op2]
pub async fn op_read_permission_used_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<PermissionUsed>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_permission_used_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_set_single_permission(state: Rc<RefCell<OpState>>, #[bigint] id: usize, allow: bool) {
    dcl_js::system_api::op_set_single_permission(state, id, allow);
}

#[op2]
pub async fn op_get_item_purchase_request_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_item_purchase_request_stream(state).await
}

#[op2]
pub async fn op_read_item_purchase_request_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ItemPurchaseRequest>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_item_purchase_request_stream(state, rid).await?,
    ))
}

#[op2]
pub fn op_set_item_purchase_state(
    state: Rc<RefCell<OpState>>,
    id: u32,
    #[serde] purchase_state: ItemPurchaseState,
) {
    dcl_js::system_api::op_set_item_purchase_state(state, id, purchase_state);
}

#[op2]
pub async fn op_get_shop_request_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_shop_request_stream(state).await
}

#[op2]
pub async fn op_read_shop_request_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ShopRequest>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_shop_request_stream(state, rid).await?,
    ))
}

#[op2]
pub fn op_set_shop_request_refused(
    state: Rc<RefCell<OpState>>,
    id: u32,
    #[serde] reason: ShopRefusal,
) {
    dcl_js::system_api::op_set_shop_request_refused(state, id, reason);
}

#[op2]
#[serde]
pub fn op_set_permanent_permission(
    state: Rc<RefCell<OpState>>,
    #[string] level: &str,
    #[string] value: Option<String>,
    #[serde] permission_type: PermissionType,
    #[serde] allow: Option<PermissionValue>,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_set_permanent_permission(
        state,
        level,
        value,
        permission_type,
        allow,
    )?)
}

#[op2]
pub async fn op_get_permanent_permissions(
    state: Rc<RefCell<OpState>>,
    #[string] level: String,
    #[string] value: Option<String>,
) -> Result<JsPlain<Vec<PermanentPermissionItem>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_permanent_permissions(state, &level, value).await?,
    ))
}

#[op2]
pub fn op_get_permission_types() -> JsPlain<Vec<PermissionTypeDetail>> {
    JsPlain(dcl_js::system_api::op_get_permission_types())
}

#[op2(fast)]
pub fn op_set_interactable_area(
    state: Rc<RefCell<OpState>>,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) {
    dcl_js::system_api::op_set_interactable_area(state, left, top, right, bottom);
}

#[op2]
pub async fn op_get_mic_state(state: Rc<RefCell<OpState>>) -> Result<JsPlain<MicState>, OpError> {
    Ok(JsPlain(dcl_js::system_api::op_get_mic_state(state).await?))
}

#[op2]
pub async fn op_set_mic_enabled(state: Rc<RefCell<OpState>>, enabled: bool) {
    dcl_js::system_api::op_set_mic_enabled(state, enabled).await;
}

#[op2]
pub async fn op_get_voice_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_voice_stream(state).await
}

#[op2]
pub async fn op_read_voice_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<VoiceMessage>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_voice_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_set_nearby_muted(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
    muted: bool,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_set_nearby_muted(state, address, muted).await?)
}

#[op2]
pub async fn op_get_nearby_mute_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_nearby_mute_stream(state).await
}

#[op2]
pub async fn op_read_nearby_mute_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<Vec<String>>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_nearby_mute_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_hover_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_hover_stream(state).await
}

#[op2]
pub async fn op_read_hover_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<HoverEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_hover_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_proximity_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_proximity_stream(state).await
}

#[op2]
pub async fn op_get_connectivity_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_connectivity_stream(state).await
}

#[op2]
pub async fn op_read_connectivity_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ConnectivitySnapshot>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_connectivity_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_close_connectivity_stream(state: Rc<RefCell<OpState>>, #[smi] rid: u32) {
    dcl_js::system_api::op_close_connectivity_stream(state, rid)
}

#[op2(fast)]
pub fn op_retry_connectivity(state: Rc<RefCell<OpState>>) {
    dcl_js::system_api::op_retry_connectivity(state)
}

#[op2]
pub async fn op_read_proximity_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ProximityEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_proximity_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_photo_mode_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_photo_mode_stream(state).await
}

#[op2]
pub async fn op_read_photo_mode_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<PhotoModeState>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_photo_mode_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_world_access_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_world_access_stream(state).await
}

#[op2]
pub async fn op_read_world_access_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<WorldAccessEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_world_access_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_platform_ban_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_platform_ban_stream(state).await
}

#[op2]
pub async fn op_read_platform_ban_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<PlatformBanNotice>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_platform_ban_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_check_platform_ban(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<PlatformBanNotice>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_check_platform_ban(state).await?,
    ))
}

#[op2]
pub async fn op_get_scene_ban_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_scene_ban_stream(state).await
}

#[op2]
pub async fn op_read_scene_ban_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<SceneBanNotice>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_scene_ban_stream(state, rid).await?,
    ))
}

#[op2]
pub fn op_set_world_password(state: Rc<RefCell<OpState>>, #[string] password: Option<String>) {
    dcl_js::system_api::op_set_world_password(state, password);
}

#[op2]
pub async fn op_get_profile_changed_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_profile_changed_stream(state).await
}

#[op2]
pub async fn op_read_profile_changed_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<ProfileChangedEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_profile_changed_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_scene_loading_ui_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_scene_loading_ui_stream(state).await
}

#[op2]
pub async fn op_read_scene_loading_ui_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<SceneLoadingUi>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_scene_loading_ui_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_analytics_event_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_analytics_event_stream(state).await
}

#[op2]
pub async fn op_read_analytics_event_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<AnalyticsEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_analytics_event_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_texture_optimization_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_texture_optimization_stream(state).await
}

#[op2]
pub async fn op_read_texture_optimization_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<TextureOptimizationStatus>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_texture_optimization_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_avatar_modifiers(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Vec<AvatarModifierState>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_avatar_modifiers(state).await?,
    ))
}

// Social / Friends

#[op2]
pub async fn op_get_friendship_event_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_friendship_event_stream(state).await
}

#[op2]
pub async fn op_read_friendship_event_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<FriendshipEventUpdate>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_friendship_event_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_friends(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Vec<FriendData>>, OpError> {
    Ok(JsPlain(dcl_js::system_api::op_get_friends(state).await?))
}

#[op2]
pub async fn op_get_mutual_friends(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<JsPlain<Vec<FriendData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_mutual_friends(state, address).await?,
    ))
}

#[op2]
pub async fn op_get_sent_friend_requests(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Vec<FriendRequestData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_sent_friend_requests(state).await?,
    ))
}

#[op2]
pub async fn op_get_received_friend_requests(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Vec<FriendRequestData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_received_friend_requests(state).await?,
    ))
}

#[op2]
pub async fn op_get_social_initialized(state: Rc<RefCell<OpState>>) -> Result<bool, OpError> {
    Ok(dcl_js::system_api::op_get_social_initialized(state).await?)
}

#[op2]
pub async fn op_get_online_friends(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Vec<FriendStatusData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_online_friends(state).await?,
    ))
}

#[op2]
pub async fn op_get_friend_connectivity_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_friend_connectivity_stream(state).await
}

#[op2]
pub async fn op_read_friend_connectivity_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<FriendConnectivityEvent>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_friend_connectivity_stream(state, rid).await?,
    ))
}

#[op2]
#[serde]
pub async fn op_send_friend_request(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
    #[string] message: Option<String>,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_send_friend_request(state, address, message).await?)
}

#[op2]
#[serde]
pub async fn op_accept_friend_request(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_accept_friend_request(state, address).await?)
}

#[op2]
#[serde]
pub async fn op_reject_friend_request(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_reject_friend_request(state, address).await?)
}

#[op2]
#[serde]
pub async fn op_cancel_friend_request(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_cancel_friend_request(state, address).await?)
}

#[op2]
#[serde]
pub async fn op_delete_friend(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_delete_friend(state, address).await?)
}

// Social / Blocking

#[op2]
#[serde]
pub async fn op_block_user(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_block_user(state, address).await?)
}

#[op2]
#[serde]
pub async fn op_unblock_user(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_unblock_user(state, address).await?)
}

#[op2]
pub async fn op_get_blocked_users(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<Vec<BlockedUserData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_blocked_users(state).await?,
    ))
}

#[op2]
pub async fn op_get_blocking_status(
    state: Rc<RefCell<OpState>>,
) -> Result<JsPlain<BlockingStatusData>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_blocking_status(state).await?,
    ))
}

#[op2(fast)]
pub fn op_get_dm_user_state_stream(state: Rc<RefCell<OpState>>, #[string] address: String) -> u32 {
    dcl_js::system_api::op_get_dm_user_state_stream(state, address)
}

#[op2]
pub async fn op_read_dm_user_state_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<DmUserStateData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_dm_user_state_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_close_dm_user_state_stream(state: Rc<RefCell<OpState>>, #[smi] rid: u32) {
    dcl_js::system_api::op_close_dm_user_state_stream(state, rid)
}

#[op2(fast)]
pub fn op_get_voice_chat_state_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_voice_chat_state_stream(state)
}

#[op2]
pub async fn op_read_voice_chat_state_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<VoiceChatState>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_voice_chat_state_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_close_voice_chat_state_stream(state: Rc<RefCell<OpState>>, #[smi] rid: u32) {
    dcl_js::system_api::op_close_voice_chat_state_stream(state, rid)
}

#[op2(fast)]
pub fn op_get_community_voice_update_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_community_voice_update_stream(state)
}

#[op2]
pub async fn op_read_community_voice_update_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<CommunityVoiceUpdate>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_community_voice_update_stream(state, rid).await?,
    ))
}

#[op2(fast)]
pub fn op_close_community_voice_update_stream(state: Rc<RefCell<OpState>>, #[smi] rid: u32) {
    dcl_js::system_api::op_close_community_voice_update_stream(state, rid)
}

#[op2]
pub fn op_voice_chat_action(
    state: Rc<RefCell<OpState>>,
    #[serde] action: VoiceChatAction,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_voice_chat_action(state, action)?)
}

#[op2]
pub async fn op_get_dm_history(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
) -> Result<JsPlain<Vec<DmHistoryEntryData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_get_dm_history(state, address).await?,
    ))
}

#[op2(fast)]
pub fn op_delete_dm_history(state: Rc<RefCell<OpState>>, #[string] address: String) {
    dcl_js::system_api::op_delete_dm_history(state, address)
}

#[op2]
pub async fn op_get_community_connectivity_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_community_connectivity_stream(state).await
}

#[op2]
pub async fn op_read_community_connectivity_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<CommunityMemberConnectivityData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_community_connectivity_stream(state, rid).await?,
    ))
}

#[op2]
pub fn op_set_community_channels(
    state: Rc<RefCell<OpState>>,
    #[serde] communities: Vec<ListenedCommunity>,
) {
    dcl_js::system_api::op_set_community_channels(state, communities)
}

#[op2]
pub async fn op_get_block_update_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_block_update_stream(state).await
}

#[op2]
pub async fn op_read_block_update_stream(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: u32,
) -> Result<JsPlain<Option<BlockUpdateData>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_block_update_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_deploy_outfits(
    state: Rc<RefCell<OpState>>,
    #[string] address: String,
    #[serde] outfits: OutfitsData,
) -> Result<(), OpError> {
    Ok(dcl_js::system_api::op_deploy_outfits(state, address, outfits).await?)
}

#[op2]
pub async fn op_get_portables_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_portables_stream(state).await
}

#[op2]
pub async fn op_read_portables_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<Vec<PortableInfo>>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_portables_stream(state, rid).await?,
    ))
}

#[op2]
pub async fn op_get_map_pins_stream(state: Rc<RefCell<OpState>>) -> u32 {
    dcl_js::system_api::op_get_map_pins_stream(state).await
}

#[op2]
pub async fn op_read_map_pins_stream(
    state: Rc<RefCell<OpState>>,
    rid: u32,
) -> Result<JsPlain<Option<Vec<MapPinInfo>>>, OpError> {
    Ok(JsPlain(
        dcl_js::system_api::op_read_map_pins_stream(state, rid).await?,
    ))
}
