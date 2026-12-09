use crate::{serde_parse, serde_result, WasmError, WorkerContext};
use js_sys;
use serde::Serialize;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub async fn op_check_for_update(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_check_for_update(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_motd(state: &WorkerContext) -> Result<String, WasmError> {
    dcl_js::system_api::op_motd(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub fn op_get_current_login(state: &WorkerContext) -> Option<String> {
    dcl_js::system_api::op_get_current_login(&*state.state.borrow())
}

#[wasm_bindgen]
pub async fn op_get_previous_login(state: &WorkerContext) -> Result<Option<String>, WasmError> {
    dcl_js::system_api::op_get_previous_login(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_login_previous(state: &WorkerContext) -> Result<(), WasmError> {
    dcl_js::system_api::op_login_previous(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_login_new_code(state: &WorkerContext) -> Result<Option<String>, WasmError> {
    dcl_js::system_api::op_login_new_code(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_login_new_success(state: &WorkerContext) -> Result<(), WasmError> {
    dcl_js::system_api::op_login_new_success(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub fn op_login_guest(state: &WorkerContext) {
    dcl_js::system_api::op_login_guest(&mut *state.state.borrow_mut())
}

#[wasm_bindgen]
pub fn op_login_cancel(state: &WorkerContext) {
    dcl_js::system_api::op_login_cancel(&mut *state.state.borrow_mut())
}

#[wasm_bindgen]
pub fn op_logout(state: &WorkerContext) {
    dcl_js::system_api::op_logout(&mut *state.state.borrow_mut())
}

#[wasm_bindgen]
pub async fn op_settings(state: &WorkerContext) -> Result<js_sys::Array, WasmError> {
    dcl_js::system_api::op_settings(state.rc())
        .await
        .map(|r| {
            r.into_iter()
                .map(|v| serde_wasm_bindgen::to_value(&v).unwrap())
                .collect()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_set_setting(
    state: &WorkerContext,
    name: String,
    val: f32,
) -> Result<(), WasmError> {
    dcl_js::system_api::op_set_setting(state.rc(), name, val)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_settings_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_settings_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_settings_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_settings_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_kernel_fetch_headers(
    state: &WorkerContext,
    uri: String,
    method: Option<String>,
    meta: Option<String>,
) -> Result<js_sys::Array, WasmError> {
    dcl_js::system_api::op_kernel_fetch_headers(state.rc(), uri, method, meta)
        .await
        .map(|r| {
            r.into_iter()
                .map(|v| serde_wasm_bindgen::to_value(&v).unwrap())
                .collect()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_set_avatar(
    state: &WorkerContext,
    owner: String,
    avatar: JsValue,
) -> Result<JsValue, WasmError> {
    // map_err rather than serde_parse!'s unwrap: with deny_unknown_fields a caller mistake
    // must surface as a catchable JS error, not a worker panic.
    let avatar = serde_wasm_bindgen::from_value(avatar)
        .map_err(|e| WasmError::from(anyhow::anyhow!("setAvatar: {e}")))?;
    let result = dcl_js::system_api::op_set_avatar(state.rc(), owner, avatar).await?;
    result
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| WasmError::from(anyhow::anyhow!("setAvatar: {e}")))
}

#[wasm_bindgen]
pub async fn op_native_input(state: &WorkerContext) -> Result<String, WasmError> {
    dcl_js::system_api::op_native_input(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_bindings(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_bindings(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_set_bindings(state: &WorkerContext, bindings: JsValue) -> Result<(), WasmError> {
    serde_parse!(bindings);
    dcl_js::system_api::op_set_bindings(state.rc(), bindings)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub fn op_set_ui_focus(
    state: &WorkerContext,
    ui: bool,
    text: bool,
    scroll: bool,
    covered: bool,
    menu: JsValue,
) -> Result<(), WasmError> {
    serde_parse!(menu);
    dcl_js::system_api::op_set_ui_focus(state.rc(), ui, text, scroll, covered, menu)
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_console_command(
    state: &WorkerContext,
    cmd: String,
    args: Vec<String>,
) -> Result<String, WasmError> {
    dcl_js::system_api::op_console_command(state.rc(), cmd, args)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_live_scene_info(state: &WorkerContext) -> Result<js_sys::Array, WasmError> {
    dcl_js::system_api::op_live_scene_info(state.rc())
        .await
        .map(|r| {
            r.into_iter()
                .map(|v| serde_wasm_bindgen::to_value(&v).unwrap())
                .collect()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_home_scene(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_home_scene(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_self_preview(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_self_preview(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_set_preview_collection(
    state: &WorkerContext,
    collection: JsValue,
) -> Result<(), WasmError> {
    // map_err rather than serde_parse!'s unwrap: a malformed collection must surface as a
    // catchable JS error, not a worker panic.
    let collection = serde_wasm_bindgen::from_value(collection)
        .map_err(|e| WasmError::from(anyhow::anyhow!("setPreviewCollection: {e}")))?;
    dcl_js::system_api::op_set_preview_collection(state.rc(), collection)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_self_preview_event_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_self_preview_event_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_self_preview_event_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_self_preview_event_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_get_service_urls(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_service_urls(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_official_wallets(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_official_wallets(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_feature_flags(
    state: &WorkerContext,
    names: Vec<String>,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_feature_flags(state.rc(), names).await)
}

#[wasm_bindgen]
pub async fn op_get_welcome(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_welcome(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_accept_terms(state: &WorkerContext) -> Result<(), WasmError> {
    dcl_js::system_api::op_accept_terms(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_world_access(
    state: &WorkerContext,
    world: String,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_world_access(state.rc(), world).await)
}

#[wasm_bindgen]
pub async fn op_get_satellite_tile(
    state: &WorkerContext,
    path: String,
) -> Result<String, WasmError> {
    Ok(dcl_js::system_api::op_get_satellite_tile(state.rc(), path).await?)
}

#[wasm_bindgen]
pub async fn op_get_satellite_view(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_satellite_view(state.rc()).await)
}

#[wasm_bindgen]
pub fn op_set_lobby_stage(state: &WorkerContext, stage: JsValue) -> Result<(), WasmError> {
    // map_err rather than serde_parse!'s unwrap: a malformed stage throws in JS, as on Deno.
    let stage = serde_wasm_bindgen::from_value(stage)
        .map_err(|e| WasmError::from(anyhow::anyhow!("setLobbyStage: {e}")))?;
    dcl_js::system_api::op_set_lobby_stage(state.rc(), stage);
    Ok(())
}

#[wasm_bindgen]
pub fn op_set_home_scene(state: &WorkerContext, realm: String, parcel: JsValue) {
    serde_parse!(parcel);
    dcl_js::system_api::op_set_home_scene(state.rc(), realm, parcel);
}

#[wasm_bindgen]
pub fn op_clear_home_scene(state: &WorkerContext) {
    dcl_js::system_api::op_clear_home_scene(state.rc());
}

#[wasm_bindgen]
pub async fn op_get_system_action_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_system_action_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_system_action_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_system_action_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_get_chat_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_chat_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_chat_stream(state: &WorkerContext, rid: u32) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_chat_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_send_chat(state: &WorkerContext, message: String, channel: String) {
    dcl_js::system_api::op_send_chat(state.rc(), message, channel)
}

#[wasm_bindgen]
pub fn op_set_chat_bubble_text(state: &WorkerContext, message_id: String, message: String) {
    dcl_js::system_api::op_set_chat_bubble_text(state.rc(), message_id, message)
}

#[wasm_bindgen]
pub fn op_set_avatar_shape_nametag(
    state: &WorkerContext,
    entity: u32,
    nametag: JsValue,
) -> Result<(), WasmError> {
    // map_err rather than serde_parse!'s unwrap: with deny_unknown_fields a caller mistake
    // must surface as a catchable JS error, not a worker panic.
    let nametag = serde_wasm_bindgen::from_value(nametag)
        .map_err(|e| WasmError::from(anyhow::anyhow!("setAvatarShapeNametag: {e}")))?;
    dcl_js::system_api::op_set_avatar_shape_nametag(state.rc(), entity, nametag);
    Ok(())
}

#[wasm_bindgen]
pub async fn op_get_chat_reaction_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_chat_reaction_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_chat_reaction_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_chat_reaction_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_send_chat_reaction(
    state: &WorkerContext,
    channel: String,
    message_id: String,
    emoji: String,
    remove: bool,
    participation: i32,
) {
    dcl_js::system_api::op_send_chat_reaction(
        state.rc(),
        channel,
        message_id,
        emoji,
        remove,
        participation,
    )
}

#[wasm_bindgen]
pub async fn op_get_reaction_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_reaction_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_reaction_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_reaction_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_send_reaction(state: &WorkerContext, emoji: String) {
    dcl_js::system_api::op_send_reaction(state.rc(), emoji)
}

#[wasm_bindgen]
pub async fn op_get_user_profile(
    state: &WorkerContext,
    address: String,
) -> Result<JsValue, WasmError> {
    let profile = dcl_js::system_api::op_get_user_profile(state.rc(), address).await;
    // use a specific serializer to convert to object here, as wasm_bindgen's conversion otherwise produces a Map
    profile
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_compact_profiles(
    state: &WorkerContext,
    addresses: JsValue,
) -> Result<JsValue, WasmError> {
    let addresses = serde_wasm_bindgen::from_value(addresses)
        .map_err(|e| WasmError::from(anyhow::anyhow!("getCompactProfiles: {e}")))?;
    let profiles = dcl_js::system_api::op_get_compact_profiles(state.rc(), addresses).await;
    profiles
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub fn op_quit(state: &WorkerContext) {
    dcl_js::system_api::op_quit(state.rc());
}

#[wasm_bindgen]
pub async fn op_get_permission_request_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_permission_request_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_permission_request_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_permission_request_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_get_permission_used_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_permission_used_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_permission_used_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_permission_used_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_get_item_purchase_request_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_item_purchase_request_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_item_purchase_request_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_item_purchase_request_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_set_item_purchase_state(
    state: &WorkerContext,
    id: u32,
    purchase_state: JsValue,
) -> Result<(), WasmError> {
    // map_err rather than serde_parse!'s unwrap: an unknown state throws in JS, as on Deno.
    let purchase_state = serde_wasm_bindgen::from_value(purchase_state)
        .map_err(|e| WasmError::from(anyhow::anyhow!("setItemPurchaseState: {e}")))?;
    dcl_js::system_api::op_set_item_purchase_state(state.rc(), id, purchase_state);
    Ok(())
}

#[wasm_bindgen]
pub async fn op_get_shop_request_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_shop_request_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_shop_request_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_shop_request_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_set_shop_request_refused(
    state: &WorkerContext,
    id: u32,
    reason: JsValue,
) -> Result<(), WasmError> {
    // map_err rather than serde_parse!'s unwrap: an unknown reason throws in JS, as on Deno.
    let reason = serde_wasm_bindgen::from_value(reason)
        .map_err(|e| WasmError::from(anyhow::anyhow!("setShopRequestRefused: {e}")))?;
    dcl_js::system_api::op_set_shop_request_refused(state.rc(), id, reason);
    Ok(())
}

#[wasm_bindgen]
pub fn op_set_single_permission(state: &WorkerContext, id: usize, allow: bool) {
    dcl_js::system_api::op_set_single_permission(state.rc(), id, allow);
}

#[wasm_bindgen]
pub fn op_set_permanent_permission(
    state: &WorkerContext,
    level: &str,
    value: Option<String>,
    permission_type: JsValue,
    allow: JsValue,
) -> Result<(), WasmError> {
    serde_parse!(permission_type);
    serde_parse!(allow);
    dcl_js::system_api::op_set_permanent_permission(
        state.rc(),
        level,
        value,
        permission_type,
        allow,
    )
    .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_permanent_permissions(
    state: &WorkerContext,
    level: &str,
    value: Option<String>,
) -> Result<js_sys::Array, WasmError> {
    dcl_js::system_api::op_get_permanent_permissions(state.rc(), level, value)
        .await
        .map(|r| {
            r.into_iter()
                .map(|v| serde_wasm_bindgen::to_value(&v).unwrap())
                .collect()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub fn op_get_permission_types(_: &WorkerContext) -> js_sys::Array {
    dcl_js::system_api::op_get_permission_types()
        .into_iter()
        .map(|v| serde_wasm_bindgen::to_value(&v).unwrap())
        .collect()
}

#[wasm_bindgen]
pub fn op_set_interactable_area(
    state: &WorkerContext,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) {
    dcl_js::system_api::op_set_interactable_area(state.rc(), left, top, right, bottom);
}

#[wasm_bindgen]
pub async fn op_get_mic_state(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_mic_state(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_set_mic_enabled(state: &WorkerContext, enabled: bool) {
    dcl_js::system_api::op_set_mic_enabled(state.rc(), enabled).await;
}

#[wasm_bindgen]
pub async fn op_get_voice_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_voice_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_voice_stream(state: &WorkerContext, rid: u32) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_voice_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_set_nearby_muted(
    state: &WorkerContext,
    address: String,
    muted: bool,
) -> Result<(), WasmError> {
    dcl_js::system_api::op_set_nearby_muted(state.rc(), address, muted)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_nearby_mute_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_nearby_mute_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_nearby_mute_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_nearby_mute_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_get_hover_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_hover_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_hover_stream(state: &WorkerContext, rid: u32) -> Result<JsValue, WasmError> {
    let hover_event = dcl_js::system_api::op_read_hover_stream(state.rc(), rid).await;
    // use a specific serializer to convert to object here, as wasm_bindgen's conversion otherwise produces a Map
    hover_event
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_world_access_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_world_access_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_world_access_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    dcl_js::system_api::op_read_world_access_stream(state.rc(), rid)
        .await
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_platform_ban_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_platform_ban_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_platform_ban_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_platform_ban_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_check_platform_ban(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_check_platform_ban(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_scene_ban_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_scene_ban_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_scene_ban_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_scene_ban_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_set_world_password(state: &WorkerContext, password: Option<String>) {
    dcl_js::system_api::op_set_world_password(state.rc(), password);
}

#[wasm_bindgen]
pub async fn op_get_proximity_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_proximity_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_get_connectivity_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_connectivity_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_connectivity_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    dcl_js::system_api::op_read_connectivity_stream(state.rc(), rid)
        .await
        .map(|value| {
            value
                .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub fn op_close_connectivity_stream(state: &WorkerContext, rid: u32) {
    dcl_js::system_api::op_close_connectivity_stream(state.rc(), rid)
}

#[wasm_bindgen]
pub fn op_retry_connectivity(state: &WorkerContext) {
    dcl_js::system_api::op_retry_connectivity(state.rc())
}

#[wasm_bindgen]
pub async fn op_read_proximity_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    let proximity_event = dcl_js::system_api::op_read_proximity_stream(state.rc(), rid).await;
    proximity_event
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_photo_mode_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_photo_mode_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_photo_mode_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    let photo_mode = dcl_js::system_api::op_read_photo_mode_stream(state.rc(), rid).await;
    photo_mode
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_profile_changed_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_profile_changed_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_profile_changed_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    let event = dcl_js::system_api::op_read_profile_changed_stream(state.rc(), rid).await;
    event
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_scene_loading_ui_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_scene_loading_ui_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_scene_loading_ui_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    // json_compatible: a closed stream must end as null, not undefined, for the scene's loop
    dcl_js::system_api::op_read_scene_loading_ui_stream(state.rc(), rid)
        .await
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_analytics_event_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_analytics_event_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_analytics_event_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    // json_compatible: `properties` is a json object, which the default serializer would hand the
    // scene as a Map, and a closed stream must end as null, not undefined
    dcl_js::system_api::op_read_analytics_event_stream(state.rc(), rid)
        .await
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_texture_optimization_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_texture_optimization_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_texture_optimization_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    // json_compatible: a closed stream must end as null, not undefined, for the scene's loop
    dcl_js::system_api::op_read_texture_optimization_stream(state.rc(), rid)
        .await
        .map(|v| {
            v.serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                .unwrap()
        })
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_avatar_modifiers(state: &WorkerContext) -> Result<js_sys::Array, WasmError> {
    dcl_js::system_api::op_get_avatar_modifiers(state.rc())
        .await
        .map(|r| {
            r.into_iter()
                .map(|v| serde_wasm_bindgen::to_value(&v).unwrap())
                .collect()
        })
        .map_err(WasmError::from)
}

// Social / Friends

#[wasm_bindgen]
pub async fn op_get_friendship_event_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_friendship_event_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_friendship_event_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_friendship_event_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_get_friends(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_friends(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_mutual_friends(
    state: &WorkerContext,
    address: String,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_mutual_friends(state.rc(), address).await)
}

#[wasm_bindgen]
pub async fn op_get_sent_friend_requests(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_sent_friend_requests(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_received_friend_requests(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_received_friend_requests(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_social_initialized(state: &WorkerContext) -> Result<bool, WasmError> {
    dcl_js::system_api::op_get_social_initialized(state.rc())
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_online_friends(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_online_friends(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_friend_connectivity_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_friend_connectivity_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_friend_connectivity_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_friend_connectivity_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_send_friend_request(
    state: &WorkerContext,
    address: String,
    message: Option<String>,
) -> Result<(), WasmError> {
    dcl_js::system_api::op_send_friend_request(state.rc(), address, message)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_accept_friend_request(
    state: &WorkerContext,
    address: String,
) -> Result<(), WasmError> {
    dcl_js::system_api::op_accept_friend_request(state.rc(), address)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_reject_friend_request(
    state: &WorkerContext,
    address: String,
) -> Result<(), WasmError> {
    dcl_js::system_api::op_reject_friend_request(state.rc(), address)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_cancel_friend_request(
    state: &WorkerContext,
    address: String,
) -> Result<(), WasmError> {
    dcl_js::system_api::op_cancel_friend_request(state.rc(), address)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_delete_friend(state: &WorkerContext, address: String) -> Result<(), WasmError> {
    dcl_js::system_api::op_delete_friend(state.rc(), address)
        .await
        .map_err(WasmError::from)
}

// Social / Blocking

#[wasm_bindgen]
pub async fn op_block_user(state: &WorkerContext, address: String) -> Result<(), WasmError> {
    dcl_js::system_api::op_block_user(state.rc(), address)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_unblock_user(state: &WorkerContext, address: String) -> Result<(), WasmError> {
    dcl_js::system_api::op_unblock_user(state.rc(), address)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_blocked_users(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_blocked_users(state.rc()).await)
}

#[wasm_bindgen]
pub async fn op_get_blocking_status(state: &WorkerContext) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_blocking_status(state.rc()).await)
}

#[wasm_bindgen]
pub fn op_get_dm_user_state_stream(state: &WorkerContext, address: String) -> u32 {
    dcl_js::system_api::op_get_dm_user_state_stream(state.rc(), address)
}

#[wasm_bindgen]
pub async fn op_read_dm_user_state_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_dm_user_state_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_close_dm_user_state_stream(state: &WorkerContext, rid: u32) {
    dcl_js::system_api::op_close_dm_user_state_stream(state.rc(), rid)
}

#[wasm_bindgen]
pub fn op_get_voice_chat_state_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_voice_chat_state_stream(state.rc())
}

#[wasm_bindgen]
pub async fn op_read_voice_chat_state_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_voice_chat_state_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_close_voice_chat_state_stream(state: &WorkerContext, rid: u32) {
    dcl_js::system_api::op_close_voice_chat_state_stream(state.rc(), rid)
}

#[wasm_bindgen]
pub fn op_get_community_voice_update_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_community_voice_update_stream(state.rc())
}

#[wasm_bindgen]
pub async fn op_read_community_voice_update_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_community_voice_update_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_close_community_voice_update_stream(state: &WorkerContext, rid: u32) {
    dcl_js::system_api::op_close_community_voice_update_stream(state.rc(), rid)
}

#[wasm_bindgen]
pub fn op_voice_chat_action(state: &WorkerContext, action: JsValue) -> Result<(), WasmError> {
    // map_err rather than serde_parse!'s unwrap: an action this engine does not know (a newer
    // HUD) is a catchable JS error, not a worker panic
    let action = serde_wasm_bindgen::from_value(action)
        .map_err(|e| WasmError::from(anyhow::anyhow!("voiceChatAction: {e}")))?;
    dcl_js::system_api::op_voice_chat_action(state.rc(), action).map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_dm_history(
    state: &WorkerContext,
    address: String,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_get_dm_history(state.rc(), address).await)
}

#[wasm_bindgen]
pub fn op_delete_dm_history(state: &WorkerContext, address: String) {
    dcl_js::system_api::op_delete_dm_history(state.rc(), address)
}

#[wasm_bindgen]
pub async fn op_get_community_connectivity_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_community_connectivity_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_community_connectivity_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_community_connectivity_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub fn op_set_community_channels(
    state: &WorkerContext,
    communities: JsValue,
) -> Result<(), WasmError> {
    // an error the caller can catch, not a worker panic
    let communities = serde_wasm_bindgen::from_value(communities)
        .map_err(|e| WasmError::from(anyhow::anyhow!("setCommunityChannels: {e}")))?;
    dcl_js::system_api::op_set_community_channels(state.rc(), communities);
    Ok(())
}

#[wasm_bindgen]
pub async fn op_get_block_update_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_block_update_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_block_update_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_block_update_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_deploy_outfits(
    state: &WorkerContext,
    address: String,
    outfits: JsValue,
) -> Result<(), WasmError> {
    let outfits = serde_wasm_bindgen::from_value(outfits)
        .map_err(|e| WasmError::from(anyhow::anyhow!("deployOutfits: {e}")))?;
    dcl_js::system_api::op_deploy_outfits(state.rc(), address, outfits)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_get_portables_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_portables_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_portables_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_portables_stream(state.rc(), rid).await)
}

#[wasm_bindgen]
pub async fn op_get_map_pins_stream(state: &WorkerContext) -> u32 {
    dcl_js::system_api::op_get_map_pins_stream(state.rc()).await
}

#[wasm_bindgen]
pub async fn op_read_map_pins_stream(
    state: &WorkerContext,
    rid: u32,
) -> Result<JsValue, WasmError> {
    serde_result!(dcl_js::system_api::op_read_map_pins_stream(state.rc(), rid).await)
}
