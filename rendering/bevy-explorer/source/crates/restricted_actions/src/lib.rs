#![forbid(unsafe_code)]

pub mod agent_commands;
pub mod explorer_ui;
mod home;
mod hud_streams;
mod item_purchase;
mod map_pins;
pub mod portables;
#[cfg(not(target_arch = "wasm32"))]
mod scene_credits;
pub mod smart_wearables;
pub mod teleport;
pub mod world_access;

use std::{path::PathBuf, sync::Arc};

use alloy_core::primitives::Address;
use anyhow::anyhow;
use bevy::{
    asset::{AsyncReadExt, LoadState},
    ecs::system::SystemParam,
    math::Vec3Swizzles,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    tasks::{IoTaskPool, Task},
};
use bevy_console::{ConsoleCommand, ConsoleResponder, PrintConsoleLine};
use bevy_dui::{DuiEntityCommandsExt, DuiProps, DuiRegistry};
use collectibles::wearables::WearableUrn;
use common::{
    feature_flags::{FeatureFlags, FlagsSource},
    profile::SerializedProfile,
    rpc::{
        EntityDefinitionResponse, PortableLocation, RPCSendableMessage, ReadFileResponse, RpcCall,
        RpcCallEvent, RpcEventSender, RpcOrigin, RpcResultSender, SpawnResponse,
    },
    sets::SceneSets,
    structs::{
        server_mode, AvatarDynamicState, CurrentRealm, EngineMovementControl, PermissionType,
        PlayerAddress, PlayerTeleported, PreviewCommand, PreviewMode, PrimaryCamera, PrimaryUser,
        ResolvedStartupScene, ReturnedToWorld, SceneMeta, StartupAttempt, StartupScene,
        StartupScenes, ZOrder,
    },
    util::{AsH160, TaskCompat, TaskExt, UrlLoopbackExt},
};
use comms::{
    global_crdt::{CrdtContexts, ForeignPlayer},
    preview::handle_preview_socket,
    profile::{CurrentUserProfile, ProfileManager, UserProfile},
    scene_messages::SceneMessageTraffic,
    scene_rooms::SceneRooms,
    scene_topics::is_topic_frame,
    NetworkMessage, NetworkMessageRecipient,
};
use console::DoAddConsoleCommand;
use copypwasmta::{ClipboardContext, ClipboardProvider};
use dcl_component::proto_components::kernel::comms::rfc4;
use explorer_ui::recent_user_gesture;
use http::Uri;
use ipfs::{
    ipfs_path::{IpfsPath, IpfsType},
    ChangeRealmEvent, EntityDefinition, IpfsAssetServer, IpfsIo, RealmInitialLocation, ServerAbout,
};
use nft::asset_source::Nft;
use portables::StopPortable;
use reqwest::StatusCode;
use scene_runner::{
    initialize_scene::{
        LiveScenes, PortableKind, PortableScenes, PortableSource, SceneHash, SceneLoading,
        SuperUserScene, PARCEL_SIZE,
    },
    permissions::Permission,
    realm_base_url_and_name,
    renderer_context::RendererSceneContext,
    update_world::gltf_container::{GltfDefinition, GltfProcessed},
    ContainingScene, OutOfWorld, SceneEntity,
};
use serde::Serialize;
use serde_json::{json, Value};
use system_bridge::SystemApi;
use teleport::handle_out_of_world;
use ui_core::button::DuiButton;
use user_input::avatar_movement::{ActivePlayerComponent, AvatarMovement, AvatarMovementInfo};
use wallet::{browser_auth::remote_send_async, sign_request, Wallet};

pub struct RestrictedActionsPlugin;

impl Plugin for RestrictedActionsPlugin {
    fn build(&self, app: &mut App) {
        app.add_event::<RpcCallEvent>();
        app.add_event::<ReturnedToWorld>();
        app.add_systems(
            Update,
            (
                (
                    handle_player_move_requests,
                    update_player_move.after(handle_player_move_requests),
                    move_camera.after(handle_player_move_requests),
                    change_realm,
                    external_url,
                    spawn_portable,
                    kill_portable,
                    exit_portable,
                    list_portables,
                    get_user_data,
                ),
                (
                    get_connected_players,
                    get_players_in_scene,
                    event_player_connected,
                    event_player_disconnected,
                    event_player_moved_scene,
                    event_scene_ready,
                    send_scene_messages,
                    teleport::landing_systems(),
                    announce_returned_to_world.after(handle_out_of_world),
                    open_nft_dialog,
                ),
                (
                    show_nft_dialog,
                    handle_eth_async,
                    handle_texture_size,
                    handle_generic_perm,
                    handle_spawned_command,
                    handle_copy_to_clipboard,
                    handle_sign_request,
                    handle_entity_definition,
                    handle_read_file,
                ),
            )
                .in_set(SceneSets::RestrictedActions),
        );
        app.add_plugins(SceneCreditsPlugin);
        app.init_resource::<PendingPortableCommands>();
        app.add_plugins(explorer_ui::ExplorerUiPlugin);
        app.add_plugins(teleport::diagnostics::TeleportDiagnosticsPlugin);
        app.add_console_command::<SpawnPortableCommand, _>(spawn_portable_command);
        app.add_console_command::<KillPortableCommand, _>(kill_portable_command);
        app.add_plugins(agent_commands::AgentCommandsPlugin);
        app.add_plugins(smart_wearables::SmartWearablesPlugin);
        app.add_plugins(portables::PortablesPlugin);
        app.add_plugins(world_access::WorldAccessPlugin);
        app.add_plugins(home::HomePlugin);
        app.add_plugins(map_pins::MapPinsPlugin);
        app.add_plugins(item_purchase::ItemPurchasePlugin);
    }
}

/// The kind of active player move, each with its own completion and cancellation semantics.
enum PlayerMoveKind {
    /// Physics-suppressed linear interpolation from `from` to `target` over `duration` seconds.
    Interpolate { from: Vec3, duration: f32 },
    /// Movement-scene-driven walk to `target`; the engine broadcasts the target each frame and
    /// waits for the movement scene to confirm completion via `AvatarMovement::walk_success`.
    Walk {
        stop_threshold: f32,
        timeout: Option<f32>,
    },
}

/// Active engine-driven move request, attached to the player entity until resolved.
/// Any new MovePlayer or WalkPlayer request cancels the existing one (sends false).
#[derive(Component)]
pub struct ActivePlayerMove {
    target: Vec3,
    elapsed: f32,
    response: RpcResultSender<bool>,
    kind: PlayerMoveKind,
}

/// Pending move data queued through the permission system.
pub enum PendingPlayerMove {
    Move {
        origin: RpcOrigin,
        target: Vec3,
        looking_at: Option<Vec3>,
        duration: Option<f32>,
        camera_rotation: Option<Quat>,
        response: Option<RpcResultSender<bool>>,
    },
    Walk {
        origin: RpcOrigin,
        target: Vec3,
        stop_threshold: f32,
        timeout: Option<f32>,
        response: RpcResultSender<bool>,
    },
}

impl PendingPlayerMove {
    fn scene(&self) -> Option<Entity> {
        match self {
            Self::Move { origin, .. } | Self::Walk { origin, .. } => origin.scene(),
        }
    }

    fn send_fail(self) {
        match self {
            Self::Move {
                response: Some(r), ..
            } => r.send(false),
            Self::Walk { response, .. } => response.send(false),
            _ => {}
        }
    }
}

fn cancel_active_move(
    commands: &mut Commands,
    entity: Entity,
    active: &ActivePlayerMove,
    movement_control: &mut EngineMovementControl,
    movement_info: &mut AvatarMovementInfo,
) {
    active.response.send(false);
    if matches!(active.kind, PlayerMoveKind::Interpolate { .. }) {
        movement_control
            .suppress_avatar_physics
            .remove("player_move");
    }
    movement_info.0.walk_target = None;
    movement_info.0.walk_threshold = None;
    commands.entity(entity).remove::<ActivePlayerMove>();
}

pub fn handle_player_move_requests(
    mut commands: Commands,
    mut events: EventReader<RpcCallEvent>,
    scenes: Query<&RendererSceneContext>,
    mut player: Query<
        (
            Entity,
            &mut Transform,
            &mut AvatarDynamicState,
            Option<&ActivePlayerMove>,
        ),
        With<PrimaryUser>,
    >,
    containing_scene: ContainingScene,
    mut perms: Permission<PendingPlayerMove>,
    mut movement_control: ResMut<EngineMovementControl>,
    mut movement_info: ResMut<AvatarMovementInfo>,
    mut teleport_events: EventWriter<PlayerTeleported>,
    time: Res<Time>,
) {
    // Engine dispatch clock, matching RendererSceneContext::last_sent. Constant
    // within a frame, so a same-frame scene dispatch compares equal (and is treated
    // as stale by the strict `>` acceptance test in apply_movement).
    let now = time.elapsed_secs_f64();
    let Ok((player_entity, _, _, _)) = player.single() else {
        return;
    };

    for ev in events.read() {
        let pending = match &ev.call {
            RpcCall::MovePlayer {
                to,
                looking_at,
                duration,
                camera_rotation,
                response,
            } => PendingPlayerMove::Move {
                origin: ev.origin.clone(),
                target: *to,
                looking_at: *looking_at,
                duration: *duration,
                camera_rotation: *camera_rotation,
                response: response.clone(),
            },
            RpcCall::WalkPlayer {
                to,
                stop_threshold,
                timeout,
                response,
            } => PendingPlayerMove::Walk {
                origin: ev.origin.clone(),
                target: *to,
                stop_threshold: *stop_threshold,
                timeout: *timeout,
                response: response.clone(),
            },
            _ => continue,
        };

        match pending.scene() {
            None => {
                // Console-sourced: target is already in world space, bypass all checks.
                let raw_target = match &pending {
                    PendingPlayerMove::Move { target, .. }
                    | PendingPlayerMove::Walk { target, .. } => *target,
                };
                let world_target = raw_target.with_y(raw_target.y.max(0.0));
                apply_player_move(
                    &mut commands,
                    player_entity,
                    pending,
                    world_target,
                    &mut player,
                    &mut movement_control,
                    &mut movement_info,
                    &mut teleport_events,
                    now,
                );
            }
            Some(scene_ent) => {
                if !containing_scene.get(player_entity).contains(&scene_ent) {
                    warn!(
                        "player move request from {:?}: player not in scene",
                        scene_ent
                    );
                    pending.send_fail();
                    continue;
                }
                perms.check(PermissionType::MovePlayer, scene_ent, pending, None, false);
            }
        }
    }

    for pending in perms.drain_success(PermissionType::MovePlayer) {
        // Items that passed through perms always have a real scene entity.
        let scene_entity = pending.scene().unwrap();
        let Ok(scene) = scenes.get(scene_entity) else {
            warn!("player move request from invalid scene {scene_entity:?}");
            pending.send_fail();
            continue;
        };

        let base_offset =
            (scene.base * IVec2::new(1, -1)).as_vec2().extend(0.0).xzy() * PARCEL_SIZE;

        // Compute world-space target and validate bounds before doing anything else.
        // An invalid request must not cancel the currently active move.
        let raw_target = match &pending {
            PendingPlayerMove::Move { target, .. } | PendingPlayerMove::Walk { target, .. } => {
                *target
            }
        };
        let world_target = (raw_target + base_offset).with_y((raw_target + base_offset).y.max(0.0));

        if !containing_scene
            .get_position(world_target)
            .contains(&scene_entity)
        {
            warn!("player move request from {scene_entity:?}: target is outside scene bounds");
            pending.send_fail();
            continue;
        }

        apply_player_move(
            &mut commands,
            player_entity,
            pending,
            world_target,
            &mut player,
            &mut movement_control,
            &mut movement_info,
            &mut teleport_events,
            now,
        );
    }

    for pending in perms.drain_fail(PermissionType::MovePlayer) {
        pending.send_fail();
    }
}

fn apply_player_move(
    commands: &mut Commands,
    player_entity: Entity,
    pending: PendingPlayerMove,
    world_target: Vec3,
    player: &mut Query<
        (
            Entity,
            &mut Transform,
            &mut AvatarDynamicState,
            Option<&ActivePlayerMove>,
        ),
        With<PrimaryUser>,
    >,
    movement_control: &mut EngineMovementControl,
    movement_info: &mut AvatarMovementInfo,
    teleport_events: &mut EventWriter<PlayerTeleported>,
    now: f64,
) {
    #[allow(
        clippy::unwrap_used,
        reason = "PrimaryUser is a mandatory singleton; a missing player is an engine bug"
    )]
    let (_, mut player_transform, mut dynamics, maybe_active) = player.single_mut().unwrap();
    if let Some(active) = maybe_active {
        cancel_active_move(
            commands,
            player_entity,
            active,
            movement_control,
            movement_info,
        );
    }

    match pending {
        PendingPlayerMove::Move {
            target,
            looking_at,
            duration,
            response,
            camera_rotation,
            origin,
        } => {
            if let Some(d) = duration {
                let d = d.max(f32::EPSILON);
                let from = player_transform.translation;
                debug!("player interpolation start: {from} -> {world_target} over {d}s");
                movement_control
                    .suppress_avatar_physics
                    .insert("player_move");
                commands.entity(player_entity).try_insert(ActivePlayerMove {
                    target: world_target,
                    elapsed: 0.0,
                    response: response.unwrap(),
                    kind: PlayerMoveKind::Interpolate { from, duration: d },
                });
            } else {
                player_transform.translation = world_target;
                movement_control.deliberate_penetration = true;
                debug!("player teleported to {world_target}");
                // Instant reposition → announce as a Pulse teleport so peers snap rather than lerp.
                teleport_events.write(PlayerTeleported {
                    position: world_target,
                });
                if let Some(r) = response {
                    r.send(true);
                }
            }

            if let Some(looking_at) = looking_at {
                let rotation = Transform::IDENTITY
                    .looking_at((looking_at - target) * Vec3::new(1.0, 0.0, 1.0), Vec3::Y)
                    .rotation;
                dynamics.velocity =
                    rotation * player_transform.rotation.inverse() * dynamics.velocity;
                player_transform.rotation = rotation;
                // Hold this imposed facing against the scene-driven orientation pipeline:
                // ignore any AvatarMovement initiated up to now, giving the controller
                // scene time to read the new transform and echo the facing back. Without
                // this, the next apply_movement re-applies the scene's stale orientation
                // and the avatar snaps back (e.g. a keeper placed facing the kicker).
                movement_control.accept_movement_after = now;
            }

            if let Some(camera_rotation) = camera_rotation {
                if origin.scene().is_some() {
                    commands.send_event(RpcCallEvent {
                        origin,
                        call: RpcCall::MoveCamera {
                            facing: camera_rotation,
                        },
                    });
                } else {
                    warn!("MoveTo action without scene had camera_rotation");
                }
            }
        }

        PendingPlayerMove::Walk {
            stop_threshold,
            timeout,
            response,
            ..
        } => {
            debug!("walk player started: target={world_target}, threshold={stop_threshold}");
            commands.entity(player_entity).try_insert(ActivePlayerMove {
                target: world_target,
                elapsed: 0.0,
                response,
                kind: PlayerMoveKind::Walk {
                    stop_threshold,
                    timeout,
                },
            });
        }
    }
}

/// A teleport / spawn completes when `OutOfWorld` is removed — the player has just been placed at
/// their final in-world position by `handle_out_of_world`. Announce it so comms sends a Pulse
/// teleport and peers snap to the new position rather than interpolating across the jump. This is the
/// single funnel for every `OutOfWorld`-based reposition (`teleport_player` / `/goto`, the `/teleport`
/// console command, and scene-change spawns); durationless `move_player_to` (which never goes
/// `OutOfWorld`) announces itself directly in `apply_player_move`.
fn announce_returned_to_world(
    mut returned: RemovedComponents<OutOfWorld>,
    players: Query<&Transform, With<PrimaryUser>>,
    mut teleport_events: EventWriter<PlayerTeleported>,
) {
    for entity in returned.read() {
        if let Ok(transform) = players.get(entity) {
            teleport_events.write(PlayerTeleported {
                position: transform.translation,
            });
        }
    }
}

pub fn update_player_move(
    mut commands: Commands,
    mut player: Query<
        (
            Entity,
            &mut Transform,
            &mut ActivePlayerMove,
            Ref<ActivePlayerComponent<AvatarMovement>>,
        ),
        With<PrimaryUser>,
    >,
    time: Res<Time>,
    mut movement_control: ResMut<EngineMovementControl>,
    mut movement_info: ResMut<AvatarMovementInfo>,
) {
    let Ok((entity, mut transform, mut active, movement)) = player.single_mut() else {
        movement_info.0.walk_target = None;
        movement_info.0.walk_threshold = None;
        return;
    };

    active.elapsed += time.delta_secs();

    match &active.kind {
        PlayerMoveKind::Interpolate { from, duration } => {
            // Cancel if the scene movement controller asserts a new non-zero x/z velocity or jump.
            // Skip the first tick (elapsed just became > 0) to avoid cancelling immediately.
            if active.elapsed > time.delta_secs() && movement.is_changed() {
                let v = movement.component.velocity;
                if v.x != 0.0 || v.z != 0.0 || v.y.abs() > 2.0 {
                    debug!("player interpolation cancelled by scene movement controller: {v}");
                    active.response.send(false);
                    movement_control
                        .suppress_avatar_physics
                        .remove("player_move");
                    commands.entity(entity).remove::<ActivePlayerMove>();
                    return;
                }
            }

            let t = (active.elapsed / duration).min(1.0);
            transform.translation = from.lerp(active.target, t);

            if t >= 1.0 {
                debug!("player interpolation complete");
                active.response.send(true);
                movement_control
                    .suppress_avatar_physics
                    .remove("player_move");
                movement_control.deliberate_penetration = true;
                commands.entity(entity).remove::<ActivePlayerMove>();
            }
        }

        PlayerMoveKind::Walk {
            stop_threshold,
            timeout,
        } => {
            // Broadcast walk_target in world space each frame so the movement scene can drive the player.
            // AvatarMovementInfo is sent to all scenes (which have different origins), so world space
            // is the correct coordinate space here.
            movement_info.0.walk_target = Some(
                dcl_component::proto_components::common::Vector3::world_vec_from_vec3(
                    &active.target,
                ),
            );
            movement_info.0.walk_threshold = Some(*stop_threshold);

            // The movement scene signals completion via walk_success on AvatarMovement.
            if movement.is_changed() {
                if let Some(success) = movement.component.walk_success {
                    debug!("walk player completed via walk_success={success}");
                    active.response.send(success);
                    movement_info.0.walk_target = None;
                    movement_info.0.walk_threshold = None;
                    commands.entity(entity).remove::<ActivePlayerMove>();
                    return;
                }
            }

            // Timeout.
            if let Some(t) = timeout {
                if active.elapsed >= *t {
                    debug!("walk player timed out after {}s", active.elapsed);
                    active.response.send(false);
                    movement_info.0.walk_target = None;
                    movement_info.0.walk_threshold = None;
                    commands.entity(entity).remove::<ActivePlayerMove>();
                    return;
                }
            }

            // Fallback proximity check (handles movement scene being absent).
            let xz_dist = (transform.translation - active.target).xz().length();
            if xz_dist <= *stop_threshold {
                debug!("walk player reached target (engine-side check), dist={xz_dist}");
                active.response.send(true);
                movement_info.0.walk_target = None;
                movement_info.0.walk_threshold = None;
                commands.entity(entity).remove::<ActivePlayerMove>();
            }
        }
    }
}

pub fn move_camera(
    mut events: EventReader<RpcCallEvent>,
    mut camera: Query<&mut PrimaryCamera>,
    player: Query<(&Transform, Entity), With<PrimaryUser>>,
    containing_scene: ContainingScene,
) {
    for (root, facing) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::MoveCamera { facing }) => {
            Some((scene, facing))
        }
        _ => None,
    }) {
        if !player
            .single()
            .ok()
            .is_some_and(|(_, e)| containing_scene.get(e).contains(root))
        {
            warn!("invalid camera move request from non-containing scene");
            warn!("request from {root:?}");
            warn!(
                "containing scenes {:?}",
                player.single().map(|(_, p)| containing_scene.get(p))
            );
            return;
        }

        let (yaw, pitch, roll) = facing.to_euler(EulerRot::YXZ);

        #[allow(
            clippy::unwrap_used,
            reason = "PrimaryCamera is a mandatory singleton; a missing camera is an engine bug"
        )]
        let mut camera = camera.single_mut().unwrap();
        camera.yaw = yaw;
        camera.pitch = pitch;
        camera.roll = roll;
    }
}

// (realm, response, report the outcome)
type ChangeRealmAction = (String, RpcResultSender<Result<(), String>>, bool);

fn change_realm(
    mut commands: Commands,
    mut events: EventReader<RpcCallEvent>,
    mut perms: Permission<ChangeRealmAction>,
    mut target: ResMut<RealmInitialLocation>,
    super_user: Query<(), With<SuperUserScene>>,
) {
    for (scene, to, message, response) in
        events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
            (
                RpcOrigin::Scene { entity: scene, .. },
                RpcCall::ChangeRealm {
                    to,
                    message,
                    response,
                },
            ) => Some((scene, to, message, response.clone())),
            _ => None,
        })
    {
        perms.check(
            PermissionType::ChangeRealm,
            *scene,
            // the scene is gone once the change lands, so its player is told in the console,
            // unless it is the HUD's own bridge scene
            (to.clone(), response.clone(), !super_user.contains(*scene)),
            Some(match message {
                Some(message) => format!("{to}: {message}"),
                None => to.clone(),
            }),
            false,
        );
    }

    for (new_realm, response, report) in perms.drain_success(PermissionType::ChangeRealm) {
        debug!("change realm action -> base");
        *target = RealmInitialLocation::BASE;
        // answered once the realm is actually set (or failed, keeping the player where they are)
        commands.send_event(ChangeRealmEvent {
            new_realm,
            content_server_override: None,
            response,
            report,
        });
    }

    for (_, response, _) in perms.drain_fail(PermissionType::ChangeRealm) {
        response.send(Err("Denied".to_owned()));
    }
}

fn external_url(
    mut events: EventReader<RpcCallEvent>,
    mut perms: Permission<(RpcResultSender<Result<(), String>>, String)>,
    _js: common::util::JsThread,
) {
    for (scene, url, response) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::ExternalUrl { url, response }) => {
            Some((scene, url, response))
        }
        _ => None,
    }) {
        perms.check(
            PermissionType::OpenUrl,
            *scene,
            (response.clone(), url.clone()),
            Some(url.clone()),
            false,
        );
    }

    for (response, url) in perms.drain_success(PermissionType::OpenUrl) {
        response.send(open_url(&url));
    }

    for (response, _) in perms.drain_fail(PermissionType::OpenUrl) {
        response.send(Err(String::default()));
    }
}

pub async fn lookup_ens(
    parent_scene: Option<String>,
    ens: String,
    super_user: bool,
    ipfs: Arc<IpfsIo>,
) -> Result<(String, PortableSource), String> {
    #[cfg(not(target_arch = "wasm32"))]
    // parent_scene gates on WHO is asking: only user-initiated lookups (--system-scene / console commands,
    // which pass None) may resolve a local directory — a scene's spawnPortableExperience must
    // not probe or load local paths.
    if parent_scene.is_none() && std::path::Path::new(&ens).join("about").is_file() {
        // file realm: a local directory containing an `about` (sdk-commands export-static
        // layout, e.g. `--system-scene react-web/bridge-scene/static/BevyExplorerUI`). No ens.
        return lookup_local_realm(parent_scene, &ens, super_user, &ipfs);
    }
    if ens.to_ascii_lowercase().starts_with("http") {
        lookup_portable(parent_scene, ens.clone(), super_user, ipfs)
    } else {
        lookup_portable(
            parent_scene,
            common::base_domain::url(
                common::base_domain::Service::WorldsServer,
                &format!("/world/{ens}"),
            ),
            super_user,
            ipfs,
        )
    }
    .await
    .map(|(hash, source)| {
        (
            hash,
            PortableSource {
                ens: Some(ens),
                ..source
            },
        )
    })
}

// file realm: load a scene from a local static export with no server. `path` is the directory
// containing `about` (`sdk-commands export-static` writes `<dest>/<realmName>/about` with the
// content files as `<dest>/<hash>`, so content resolves against the PARENT of the about dir).
// The urn's baked baseUrl is a server path; rewrite it to a `file://` url so content reads go
// straight to disk (see the file-realm branch in IpfsIo::read).
#[cfg(not(target_arch = "wasm32"))]
fn lookup_local_realm(
    parent_scene: Option<String>,
    path: &str,
    super_user: bool,
    ipfs: &IpfsIo,
) -> Result<(String, PortableSource), String> {
    let realm_dir = std::path::Path::new(path)
        .canonicalize()
        .map_err(|e| format!("{path}: {e}"))?;
    let about = std::fs::read(realm_dir.join("about")).map_err(|e| e.to_string())?;
    let about = serde_json::from_slice::<ServerAbout>(&about).map_err(|e| e.to_string())?;

    let urn = about
        .configurations
        .and_then(|config| config.scenes_urn.and_then(|scenes| scenes.first().cloned()))
        .ok_or("no scenesUrn in local about")?;
    let hacked_urn = urn.replace('?', "?=&").replace("?=&=&", "?=&");
    let ipfs_path = IpfsPath::new_from_urn::<EntityDefinition>(&hacked_urn)
        .map_err(|_| "failed to parse urn".to_owned())?;
    let hash = ipfs_path
        .context_free_hash()
        .ok()
        .flatten()
        .ok_or("failed to resolve content hash from urn")?;

    let content_dir = realm_dir.parent().ok_or("realm dir has no parent")?;
    // registered roots bound what file:// urls may read (IpfsIo rejects the rest)
    ipfs.add_allowed_file_root(content_dir.to_path_buf());
    let content_root = content_dir.to_string_lossy().replace('\\', "/");
    // windows canonicalize returns a verbatim path (`\\?\C:\...`); the prefix is
    // meaningless inside the url and the recombined read path is rejected (os error 123)
    let content_root = content_root.trim_start_matches("//?/");
    let file_urn = format!("urn:decentraland:entity:{hash}?=&baseUrl=file://{content_root}/");
    // named by its realm (the export's directory name), never by the path it was read from
    let realm = realm_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());

    Ok((
        hash,
        PortableSource::new(file_urn, parent_scene, realm, super_user),
    ))
}

pub async fn lookup_portable(
    parent_scene: Option<String>,
    url: String,
    super_user: bool,
    ipfs: Arc<IpfsIo>,
) -> Result<(String, PortableSource), String> {
    let about = ipfs
        .client()
        .get(format!("{url}/about"))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if about.status() != StatusCode::OK {
        return Err(format!("status: {}", about.status()));
    }

    let mut about = about
        .json::<ServerAbout>()
        .await
        .map_err(|e| e.to_string())?;
    about.trim_public_urls();
    let Some(config) = about.configurations else {
        return Err("No configurations on server/about".to_owned());
    };

    let mut first_scene = config.scenes_urn.and_then(|scenes| scenes.first().cloned());

    if first_scene.is_none() {
        // try from active entities
        let content_url = about
            .content
            .map(|epc| epc.public_url.clone())
            .unwrap_or_else(|| format!("{url}/content"));
        if let Ok(res) = ipfs
            .active_entities(
                ipfs::ActiveEntitiesRequest::Pointers(vec!["0,0".to_string()]),
                Some(&content_url),
            )
            .await
        {
            if let Some(entity) = res.first() {
                warn!("using active entity 0,0: {}", entity.id);
                first_scene = Some(format!(
                    "urn:decentraland:entity:{}?=&baseUrl={content_url}/contents/",
                    entity.id
                ));
            }
        }
    }

    let Some(urn) = first_scene else {
        return Err("Empty scenesUrn on server/about/configurations".to_owned());
    };
    let (hash, pid) = resolve_portable_urn(&urn, &url)?;
    Ok((
        hash,
        PortableSource::new(pid, parent_scene, None, super_user),
    ))
}

fn resolve_portable_urn(urn: &str, realm_url: &str) -> Result<(String, String), String> {
    let urn = urn.replace('?', "?=&").replace("?=&=&", "?=&");
    let path = IpfsPath::new_from_urn::<EntityDefinition>(&urn)
        .map_err(|_| "failed to parse urn".to_owned())?;
    let hash = path
        .context_free_hash()
        .ok()
        .flatten()
        .ok_or_else(|| "failed to resolve content hash from urn".to_owned())?;
    let pid = match path.base_url() {
        Some(base)
            if matches!(
                url::Url::parse(base),
                Err(url::ParseError::RelativeUrlWithoutBase)
            ) =>
        {
            let base = url::Url::parse(&format!("{}/", realm_url.trim_end_matches('/')))
                .and_then(|url| url.join(base))
                .map_err(|error| error.to_string())?;
            format!("urn:decentraland:entity:{hash}?=&baseUrl={base}")
        }
        _ => urn,
    };
    Ok((hash, pid))
}

type SpawnResponseChannel = Option<RpcResultSender<Result<SpawnResponse, String>>>;

fn spawn_portable(
    mut commands: Commands,
    current_portables: Res<PortableScenes>,
    mut events: EventReader<RpcCallEvent>,
    mut pending_lookups: Local<
        Vec<(
            Task<Result<(String, PortableSource), String>>,
            SpawnResponseChannel,
        )>,
    >,
    mut pending_responses: Local<HashMap<String, SpawnResponseChannel>>,
    live_scenes: Res<LiveScenes>,
    scenes: Query<(Option<&RendererSceneContext>, Option<&SceneLoading>)>,
    mut perms: Permission<(
        Entity,
        PortableLocation,
        RpcResultSender<Result<SpawnResponse, String>>,
    )>,
    ipfas: IpfsAssetServer,
) {
    let mut new_portables = HashMap::new();
    let mut failed_portables = HashSet::new();

    // process incoming events
    for (location, spawner, response) in
        events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
            (
                RpcOrigin::Scene {
                    entity: spawner, ..
                },
                RpcCall::SpawnPortable { location, response },
            ) => Some((location, spawner, response)),
            _ => None,
        })
    {
        // authoritative-server mode: a tenant scene must not spawn arbitrary portables
        // in the shared engine (cross-tenant resource-exhaustion DoS).
        if server_mode() {
            response.send(Err(
                "portable experiences are disabled in server mode".to_owned()
            ));
            continue;
        }
        perms.check(
            PermissionType::SpawnPortable,
            *spawner,
            (*spawner, location.clone(), response.clone()),
            None,
            false,
        );
    }

    for (spawner, location, response) in perms.drain_success(PermissionType::SpawnPortable) {
        let Ok((Some(scene), _)) = scenes.get(spawner) else {
            response.send(Err("Scene entity not found".to_owned()));
            continue;
        };
        let parent_hash = scene.hash.to_string();

        match location {
            PortableLocation::Urn(urn) => {
                let hacked_urn = urn.replace('?', "?=&");

                let Ok(path) = IpfsPath::new_from_urn::<EntityDefinition>(&hacked_urn) else {
                    response.send(Err("failed to parse urn".to_owned()));
                    continue;
                };

                let Ok(Some(hash)) = path.context_free_hash() else {
                    response.send(Err("failed to resolve content hash from urn".to_owned()));
                    continue;
                };

                // don't re-claim an existing portable; just resolve to its current state
                if current_portables.get(&hash).is_none() {
                    new_portables.insert(
                        hash.clone(),
                        PortableSource::new(hacked_urn, Some(parent_hash), None, false),
                    );
                }
                pending_responses.insert(hash, Some(response.clone()));
            }
            PortableLocation::Ens(ens) => {
                let ens = ens.clone();
                pending_lookups.push((
                    IoTaskPool::get().spawn_compat(lookup_ens(
                        Some(parent_hash),
                        ens,
                        false,
                        ipfas.ipfs().clone(),
                    )),
                    Some(response.clone()),
                ));
            }
        }
    }

    for (_, _, response) in perms.drain_fail(PermissionType::SpawnPortable) {
        response.send(Err("permission denied".to_owned()));
    }

    // process pending lookups
    pending_lookups.retain_mut(|(ref mut task, ref mut response)| {
        if let Some(result) = task.complete() {
            match result {
                Ok((hash, source)) => {
                    // don't re-claim an existing portable; just resolve to its current state
                    if current_portables.get(&hash).is_none() {
                        new_portables.insert(hash.clone(), source);
                    }
                    pending_responses.insert(hash, response.take());
                }
                Err(e) => {
                    response
                        .take()
                        .unwrap()
                        .send(Err(format!("failed to lookup ens: {e}")));
                }
            }
            false
        } else {
            true
        }
    });

    pending_responses.retain(|hash, sender| {
        let mut fail = |msg: String| -> bool {
            sender.take().unwrap().send(Err(msg));
            failed_portables.insert(hash.clone());
            false
        };

        let Some(ent) = live_scenes.scenes.get(hash) else {
            debug!("no scene yet");
            return true;
        };

        let Ok((maybe_context, maybe_loading)) = scenes.get(*ent) else {
            // with no context and no load state something went wrong
            return fail("failed to start loading".to_owned());
        };

        if matches!(maybe_loading, Some(SceneLoading::Failed)) {
            return fail("failed to load".to_owned());
        }

        if let Some(context) = maybe_context {
            if let Some(source) = current_portables.get(hash) {
                sender.take().unwrap().send(Ok(SpawnResponse {
                    pid: source.pid.clone(),
                    parent_cid: source.parent_scene.clone().unwrap_or_default(),
                    name: context.title.clone(),
                    ens: source.ens.clone(),
                }));
            } else {
                sender
                    .take()
                    .unwrap()
                    .send(Err("killed before load completed".to_owned()));
            }
            return false;
        }

        debug!("waiting for context, load state is {maybe_loading:?}");
        true
    });

    // deferred write to PortableScenes (we can't take it mutably as it is used in Permissions)
    if !new_portables.is_empty() {
        commands.queue(move |world: &mut World| {
            let mut portables = world.resource_mut::<PortableScenes>();
            portables.extend(new_portables);
        });
    }
    if !failed_portables.is_empty() {
        commands.queue(move |world: &mut World| {
            let mut portables = world.resource_mut::<PortableScenes>();
            for portable in failed_portables {
                portables.remove(&portable);
            }
        });
    }
}

/// The wearable a `kill` urn names, if it names one. Entity urns are excluded up front so they
/// do not log as invalid collectible urns.
fn smart_wearable_urn(urn: &str) -> Option<WearableUrn> {
    if !urn.starts_with("urn:decentraland:") || urn.starts_with("urn:decentraland:entity:") {
        return None;
    }
    WearableUrn::new(urn).ok()
}

fn portable_matches_location(
    hash: &str,
    source: &PortableSource,
    location: &PortableLocation,
) -> bool {
    match location {
        PortableLocation::Urn(urn) => {
            if let Some(wearable) = smart_wearable_urn(urn) {
                return match &source.kind {
                    PortableKind::SmartWearable { .. } => {
                        WearableUrn::new(&source.pid).is_ok_and(|urn| urn == wearable)
                    }
                    _ => false,
                };
            }
            let hacked_urn = urn.replace('?', "?=&");
            IpfsPath::new_from_urn::<EntityDefinition>(&hacked_urn)
                .ok()
                .and_then(|p| p.context_free_hash().ok().flatten())
                .as_deref()
                == Some(hash)
        }
        PortableLocation::Ens(ens) => source.ens.as_deref() == Some(ens.as_str()),
    }
}

/// `PortableExperiences.kill`: a scene stops a portable it spawned, or one it did not spawn
/// while the player stands in it. Refused in server mode, where every hosted scene is a portable
/// the server re-inserts.
fn kill_portable(
    portables: Res<PortableScenes>,
    mut events: EventReader<RpcCallEvent>,
    mut stops: EventWriter<StopPortable>,
    scenes: Query<&RendererSceneContext>,
    player: Query<Entity, With<PrimaryUser>>,
    containing_scene: ContainingScene,
    mut perms: Permission<(PortableLocation, RpcResultSender<bool>)>,
) {
    for (scene, location, response) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::KillPortable { location, response }) => {
            Some((scene, location, response))
        }
        _ => None,
    }) {
        if server_mode() {
            response.send(false);
            continue;
        }
        // requesting scene may kill a portable only if it spawned the portable,
        // or if some other scene spawned it (or it is a smart wearable or a launch portable a
        // link named) and the player is currently within the requesting scene's bounds. the
        // engine's own (pinned) portables are never killable by scenes.
        let is_parent = scenes.get(*scene).is_ok_and(|ctx| {
            portables
                .by_parent(&ctx.hash)
                .any(|(hash, src)| portable_matches_location(hash, src, location))
        });
        let containing_other_owned = !is_parent && {
            let player_in_scene = player
                .single()
                .ok()
                .is_some_and(|p| containing_scene.get(p).contains(scene));
            player_in_scene
                && portables.iter().any(|(hash, src)| {
                    !src.is_pinned() && portable_matches_location(hash, src, location)
                })
        };
        if !is_parent && !containing_other_owned {
            response.send(false);
            continue;
        }

        perms.check(
            PermissionType::KillPortables,
            *scene,
            (location.clone(), response.clone()),
            Some(format!("{location:?}")),
            false,
        );
    }

    for (location, response) in perms.drain_success(PermissionType::KillPortables) {
        match location {
            PortableLocation::Urn(ref urn) => {
                if smart_wearable_urn(urn).is_some() {
                    match portables
                        .iter()
                        .find(|(hash, src)| portable_matches_location(hash, src, &location))
                    {
                        Some((hash, _)) => {
                            response.send(true);
                            stops.write(StopPortable { hash: hash.clone() });
                        }
                        None => response.send(false),
                    }
                    continue;
                }

                let hacked_urn = urn.replace('?', "?=&");

                let Ok(path) = IpfsPath::new_from_urn::<EntityDefinition>(&hacked_urn) else {
                    response.send(false);
                    continue;
                };

                let Ok(Some(hash)) = path.context_free_hash() else {
                    response.send(false);
                    continue;
                };

                if portables.contains_key(&hash) {
                    response.send(true);
                    stops.write(StopPortable { hash });
                } else {
                    response.send(false);
                }
            }
            _ => {
                warn!("unimplemented kill(Ens(..))");
                response.send(false);
            }
        }
    }

    for (_, response) in perms.drain_fail(PermissionType::KillPortables) {
        response.send(false);
    }
}

/// `PortableExperiences.exit`: the calling scene unloads itself if it is a portable. Refused in
/// server mode, where every hosted scene is a portable the server re-inserts.
fn exit_portable(
    portables: Res<PortableScenes>,
    mut events: EventReader<RpcCallEvent>,
    mut stops: EventWriter<StopPortable>,
) {
    for (hash, response) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { hash, .. }, RpcCall::ExitPortable { response }) => {
            Some((hash, response))
        }
        _ => None,
    }) {
        if server_mode() {
            response.send(false);
            continue;
        }
        let is_portable = portables.contains_key(hash);
        if is_portable {
            stops.write(StopPortable {
                hash: hash.to_string(),
            });
        }
        response.send(is_portable);
    }
}

fn list_portables(
    portables: ResMut<PortableScenes>,
    mut events: EventReader<RpcCallEvent>,
    live_scenes: Res<LiveScenes>,
    contexts: Query<&RendererSceneContext>,
) {
    for response in events.read().filter_map(|ev| match &ev.call {
        RpcCall::ListPortables { response } => Some(response),
        _ => None,
    }) {
        debug!("listing portables");
        // hide the engine's own (pinned) portables from scenes
        let portables = portables
            .iter()
            .filter(|(_, source)| !source.is_pinned())
            .map(|(hash, source)| {
                let context = live_scenes
                    .scenes
                    .get(hash)
                    .and_then(|ent| contexts.get(*ent).ok());

                let (parent_cid, ens) = match source.kind {
                    PortableKind::SmartWearable { .. } => ("avatar".to_owned(), None),
                    _ => (
                        source.parent_scene.clone().unwrap_or_default(),
                        source.ens.clone(),
                    ),
                };
                SpawnResponse {
                    pid: source.pid.clone(),
                    name: context.map_or(String::default(), |c| c.title.to_owned()),
                    parent_cid,
                    ens,
                }
            })
            .collect();
        response.send(portables);
    }
}

fn get_user_data(
    mut system_events: EventReader<SystemApi>,
    profile: Res<CurrentUserProfile>,
    others: Query<(&ForeignPlayer, &UserProfile)>,
    me: Res<Wallet>,
    mut events: EventReader<RpcCallEvent>,
    mut pending_primary_requests: Local<
        Vec<(
            Option<Entity>,
            RpcResultSender<Result<SerializedProfile, ()>>,
        )>,
    >,
    mut pending_remote_requests: Local<
        Vec<(Address, RpcResultSender<Result<SerializedProfile, ()>>)>,
    >,
    mut scenes: Query<&mut RendererSceneContext>,
    mut profile_manager: ProfileManager,
    contexts: Res<CrdtContexts>,
) {
    let scene_reads = events.read().filter_map(|event| match &event.call {
        RpcCall::GetUserData { user, response } => {
            Some((user.as_ref(), event.origin.scene(), response))
        }
        _ => None,
    });
    let system_reads = system_events.read().filter_map(|event| {
        let SystemApi::GetUserProfile { address, response } = event else {
            return None;
        };
        if let Some(owner) = me
            .address()
            .filter(|owner| address.as_h160() == Some(*owner))
        {
            let committed = profile
                .peer_profile()
                .filter(|profile| profile.content.eth_address.as_h160() == Some(owner));
            response.send(committed.map(|profile| profile.content.clone()).ok_or(()));
            return None;
        }
        // The system UI runs on clients, where nearby players share one context.
        Some((Some(address), None, response))
    });
    for (user, scene, response) in scene_reads.chain(system_reads) {
        debug!("process get_user_data for {:?}", scene);
        match user {
            None => match profile.profile.as_ref() {
                Some(profile) => response.send(Ok(profile.content.clone())),
                None => {
                    if let Some(mut ctx) = scene.and_then(|scene| scenes.get_mut(scene).ok()) {
                        // Force parcel scenes to wait until user data is available
                        // (existing scenes rely on getUserData resolving before they
                        // proceed). Portables/global scenes must NOT be frozen this
                        // way: a startup portable would otherwise be held out of the
                        // scheduler entirely until the local profile loads (~when the
                        // player lands in-world), so it can't run `main()` — or issue
                        // asset preloads — before login completes. The pending request
                        // is still queued below and answered once the profile arrives.
                        if !ctx.is_portable {
                            ctx.blocked.insert("get_user_data");
                        }
                    }
                    info!("cloning response");
                    pending_primary_requests.push((scene, response.clone()))
                }
            },
            Some(address) => {
                // only serve cached profiles of players in the calling scene's own
                // context — a co-tenant room's players aren't served from cache.
                // resolved inline (not via ScenePresence) as this system already holds a
                // mutable RendererSceneContext query
                let scene_context = scene
                    .and_then(|scene| scenes.get(scene).ok())
                    .map(|ctx| contexts.for_scene_hash(&ctx.hash))
                    .unwrap_or_else(|| contexts.shared());
                if let Some((_, profile)) = others.iter().find(|(fp, _)| {
                    fp.context == scene_context && *address == format!("{:#x}", fp.address)
                }) {
                    response.send(Ok(profile.content.clone()));
                    continue;
                }

                if let Some(my_address) = me.address() {
                    if *address == format!("{my_address:#x}") {
                        match profile.profile.as_ref() {
                            Some(profile) => response.send(Ok(profile.content.clone())),
                            None => response.send(Err(())),
                        }
                        continue;
                    }
                }

                let Some(h160) = address.as_h160() else {
                    response.send(Err(()));
                    continue;
                };

                pending_remote_requests.push((h160, response.clone()));
            }
        }
    }

    if !pending_primary_requests.is_empty() {
        if let Some(profile) = profile.profile.as_ref() {
            for (scene, sender) in pending_primary_requests.drain(..) {
                info!("replying on cloned response");
                if let Some(mut ctx) = scene.and_then(|scene| scenes.get_mut(scene).ok()) {
                    ctx.blocked.remove("get_user_data");
                }
                sender.send(Ok(profile.content.clone()));
            }
        }
    }

    pending_remote_requests.retain_mut(|(address, sender)| {
        match profile_manager.get_data(*address) {
            Ok(None) => true,
            Ok(Some(profile)) => {
                sender.send(Ok(profile.content.clone()));
                false
            }
            Err(_) => {
                sender.send(Err(()));
                false
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
use scene_credits::SceneCreditsPlugin;

/// `~system/SceneCredits` on the web build, which never hosts an authoritative server and so never
/// pays Credits.
#[cfg(target_arch = "wasm32")]
struct SceneCreditsPlugin;

#[cfg(target_arch = "wasm32")]
impl Plugin for SceneCreditsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            refuse_grant_credits.in_set(SceneSets::RestrictedActions),
        );
    }
}

#[cfg(target_arch = "wasm32")]
fn refuse_grant_credits(mut events: EventReader<RpcCallEvent>) {
    for ev in events.read() {
        if let RpcCall::GrantCredits(request) = &ev.call {
            request
                .response
                .send(common::rpc::GrantCreditsAnswer::refused(
                    common::rpc::GrantCreditsError::NotAvailable,
                ));
        }
    }
}

/// Resolves the crdt context (player-presence view) a scene reads. On the client every
/// scene resolves to the shared context, so every player is visible to every scene; on a
/// multi-tenant server each scene resolves to its own room's context. An unresolvable
/// scene falls back to the shared context — which on a server holds no players.
#[derive(SystemParam)]
struct ScenePresence<'w, 's> {
    contexts: Res<'w, CrdtContexts>,
    scenes: Query<'w, 's, &'static RendererSceneContext>,
}

impl ScenePresence<'_, '_> {
    fn context_of(&self, scene: Entity) -> Entity {
        self.scenes
            .get(scene)
            .map(|ctx| self.contexts.for_scene_hash(&ctx.hash))
            .unwrap_or_else(|_| self.contexts.shared())
    }

    /// The foreign players `scene` sees as connected: those in the crdt context it reads. An
    /// engine request (console) has no scene and reads the shared context. `getConnectedPlayers`
    /// lists them, and `grantCredits` reports only them as connected.
    fn connected<'a>(
        &self,
        scene: Option<Entity>,
        players: impl IntoIterator<Item = &'a ForeignPlayer>,
    ) -> impl Iterator<Item = &'a ForeignPlayer> {
        let context = scene.map_or_else(|| self.contexts.shared(), |scene| self.context_of(scene));
        players
            .into_iter()
            .filter(move |player| player.context == context)
    }
}

fn get_connected_players(
    me: Query<&PlayerAddress, With<PrimaryUser>>,
    others: Query<&ForeignPlayer>,
    mut events: EventReader<RpcCallEvent>,
    presence: ScenePresence,
) {
    for (scene, response) in events.read().filter_map(|ev| match &ev.call {
        RpcCall::GetConnectedPlayers { response } => Some((ev.origin.scene(), response)),
        _ => None,
    }) {
        let others = presence
            .connected(scene, &others)
            .map(|f| format!("{:#x}", f.address));
        // a headless server has no real local player — don't report its fake player as
        // a connected peer (it would appear as a ghost to every scene)
        let own = (!server_mode())
            .then(|| me.single().ok().map(|address| format!("{:#x}", address.0)))
            .flatten();
        let results = others.chain(own).collect();
        response.send(results);
    }
}

fn get_players_in_scene(
    me: Query<(Entity, &PlayerAddress), With<PrimaryUser>>,
    others: Query<(Entity, &ForeignPlayer)>,
    mut events: EventReader<RpcCallEvent>,
    containing_scene: ContainingScene,
    presence: ScenePresence,
) {
    for (scene, response) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::GetPlayersInScene { response }) => {
            Some((scene, response))
        }
        _ => None,
    }) {
        let mut results = Vec::default();
        // skip the fake local player in server mode (see get_connected_players)
        if !server_mode() {
            if let Ok((player, &PlayerAddress(address))) = me.single() {
                if containing_scene.get(player).contains(scene) {
                    results.push(format!("{address:#x}"));
                }
            }
        }

        // a scene's players must be in its crdt context (its own room's on a
        // multi-tenant server; the shared context otherwise, where every player
        // qualifies) AND positionally inside the scene (vacuously true for orchestrated
        // server scenes, which host as portables)
        let scene_context = presence.context_of(*scene);
        results.extend(
            others
                .iter()
                .filter(|(e, f)| {
                    f.context == scene_context && containing_scene.get(*e).contains(scene)
                })
                .map(|(_, f)| format!("{:#x}", f.address)),
        );
        response.send(results);
    }
}

// todo: move this to global_crdt to do it all in one place?
fn event_player_connected(
    mut senders: Local<Vec<(Entity, RpcEventSender)>>,
    mut events: EventReader<RpcCallEvent>,
    players: Query<&ForeignPlayer, Added<ForeignPlayer>>,
    presence: ScenePresence,
) {
    for (scene, sender) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::SubscribePlayerConnected { sender }) => {
            Some((scene, sender))
        }
        _ => None,
    }) {
        senders.push((*scene, sender.clone()));
    }

    if players.is_empty() {
        senders.retain(|(_, sender)| !sender.is_closed());
        return;
    }

    senders.retain_mut(|(scene, sender)| {
        let scene_context = presence.context_of(*scene);
        for player in players.iter() {
            if player.context != scene_context {
                continue;
            }
            let data = json!({
                "userId": format!("{:#x}", player.address)
            })
            .to_string();

            let _ = sender.send(data);
        }
        !sender.is_closed()
    });
}

// todo: move this to global_crdt to do it all in one place?
fn event_player_disconnected(
    mut senders: Local<Vec<(Entity, RpcEventSender)>>,
    mut events: EventReader<RpcCallEvent>,
    players: Query<(Entity, &ForeignPlayer), Added<ForeignPlayer>>,
    mut removed: RemovedComponents<ForeignPlayer>,
    // (address, context) recorded while the player still exists — the component is
    // already gone by the time the removal is visible
    mut last_players: Local<HashMap<Entity, (Address, Entity)>>,
    presence: ScenePresence,
) {
    // gather new receivers
    for (scene, sender) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (
            RpcOrigin::Scene { entity: scene, .. },
            RpcCall::SubscribePlayerDisconnected { sender },
        ) => Some((scene, sender)),
        _ => None,
    }) {
        senders.push((*scene, sender.clone()));
    }

    // add new players to our local record
    for (ent, player) in players.iter() {
        last_players.insert(ent, (player.address, player.context));
    }

    // gather removed players
    let removed = removed
        .read()
        .flat_map(|e| last_players.remove(&e))
        .collect::<Vec<_>>();

    if removed.is_empty() {
        senders.retain(|(_, sender)| !sender.is_closed());
        return;
    }

    senders.retain_mut(|(scene, sender)| {
        let scene_context = presence.context_of(*scene);
        for (address, context) in removed.iter() {
            if *context != scene_context {
                continue;
            }
            let data = json!({
                "userId": format!("{:#x}", address)
            })
            .to_string();

            let _ = sender.send(data);
        }
        !sender.is_closed()
    });
}

fn event_player_moved_scene(
    mut enter_senders: Local<HashMap<Entity, RpcEventSender>>,
    mut leave_senders: Local<HashMap<Entity, RpcEventSender>>,
    mut current_scene: Local<HashMap<Address, Entity>>,
    players: Query<
        (Entity, &PlayerAddress, Option<&ForeignPlayer>),
        Or<(With<PrimaryUser>, With<ForeignPlayer>)>,
    >,
    containing_scene: ContainingScene,
    scenes: Query<(Entity, &RendererSceneContext)>,
    contexts: Res<CrdtContexts>,
    mut events: EventReader<RpcCallEvent>,
) {
    // gather new receivers
    for (enter, scene, sender) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (
            RpcOrigin::Scene { entity: scene, .. },
            RpcCall::SubscribePlayerEnteredScene { sender },
        ) => Some((true, scene, sender)),
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::SubscribePlayerLeftScene { sender }) => {
            Some((false, scene, sender))
        }
        _ => None,
    }) {
        if enter {
            enter_senders.insert(*scene, sender.clone());
        } else {
            leave_senders.insert(*scene, sender.clone());
        }
    }

    // room-scoped scenes (multi-tenant server) resolve membership by context: a client
    // holds a scene room only while that scene is its current scene, so room membership
    // relays the client-side positional enter/leave signal — and get_parcel can't
    // resolve them anyway (they host as portables)
    let shared = contexts.shared();
    let scene_of_context: HashMap<Entity, Entity> = scenes
        .iter()
        .filter_map(|(scene_ent, ctx)| {
            let context = contexts.for_scene_hash(&ctx.hash);
            (context != shared).then_some((context, scene_ent))
        })
        .collect();

    // gather current scene (skip the fake local player in server mode — a `None`
    // ForeignPlayer is the PrimaryUser, which is not a real participant on a server)
    let new_scene: HashMap<_, _> = players
        .iter()
        .filter(|(_, _, f)| !(server_mode() && f.is_none()))
        .flat_map(|(p, address, f)| {
            if let Some(scene) = f.and_then(|f| scene_of_context.get(&f.context)) {
                return Some((address.0, *scene));
            }
            containing_scene
                .get_parcel(p)
                .map(|parcel| (address.0, parcel))
        })
        .collect();

    // gather diffs
    let mut left: HashMap<Entity, Vec<Address>> = HashMap::new();
    let mut entered: HashMap<Entity, Vec<Address>> = HashMap::new();

    for (address, scene) in current_scene.iter() {
        if new_scene.get(address) != Some(scene) {
            left.entry(*scene).or_default().push(*address);
        }
    }

    for (address, scene) in new_scene.iter() {
        if current_scene.get(address) != Some(scene) {
            entered.entry(*scene).or_default().push(*address);
        }
    }

    // send events
    for (mut senders, events) in [(leave_senders, left), (enter_senders, entered)] {
        senders.retain(|scene, sender| {
            if let Some(addresses) = events.get(scene) {
                for address in addresses {
                    let data = json!({
                        "userId": format!("{:#x}", address)
                    })
                    .to_string();

                    let _ = sender.send(data);
                }
            }
            !sender.is_closed()
        });
    }

    // update state
    *current_scene = new_scene;
}

// todo: move this to global_crdt to do it all in one place?
fn event_scene_ready(
    mut senders: Local<Vec<(Entity, RpcEventSender)>>,
    mut events: EventReader<RpcCallEvent>,
    unready_gltfs: Query<&SceneEntity, (With<GltfDefinition>, Without<GltfProcessed>)>,
    mut previously_unready: Local<HashSet<Entity>>,
) {
    for (scene, sender) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::SubscribeSceneReady { sender }) => {
            Some((scene, sender))
        }
        _ => None,
    }) {
        senders.push((*scene, sender.clone()));
        // add to the prev_unready set so that the event gets triggered even if
        // it is registered after all gltfs are loaded
        previously_unready.insert(*scene);
    }

    let mut now_unready = HashSet::default();

    for ent in &unready_gltfs {
        now_unready.insert(ent.root);
    }

    let now_ready = previously_unready
        .iter()
        .filter(|&s| !now_unready.contains(s))
        .collect::<HashSet<_>>();

    senders.retain_mut(|(scene, sender)| {
        if now_ready.contains(scene) {
            let _ = sender.send("{}".into());
        }

        !sender.is_closed()
    });

    drop(now_ready);
    *previously_unready = now_unready;
}

fn message_bus_recipient(
    peer: Option<Address>,
    authoritative: bool,
    server: bool,
) -> NetworkMessageRecipient {
    // A client routes authoritative-scene traffic to the auth server. WE are the
    // auth server, so keep the scene's intended recipient (targeted peer or broadcast)
    // — otherwise the server would address messages to itself and clients never receive them.
    if authoritative && !server {
        NetworkMessageRecipient::AuthServer
    } else {
        peer.map(NetworkMessageRecipient::Peer)
            .unwrap_or(NetworkMessageRecipient::All)
    }
}

/// Sends a scene's message bus and topic messages on the room that carries the scene; with no
/// such room they are dropped. Until the room is connected they wait in its channel. A client
/// routes an authoritative scene's message bus to the auth server, so a message bus send whose
/// scene is unknown is dropped, never broadcast. Topic messages are always broadcast: every
/// subscriber is a peer in the room.
fn send_scene_messages(
    mut events: EventReader<RpcCallEvent>,
    scene_rooms: SceneRooms,
    scenes: Query<&RendererSceneContext>,
    mut traffic: ResMut<SceneMessageTraffic>,
    (wallet, realm, admission): (Res<Wallet>, Res<CurrentRealm>, Res<comms::SceneAdmission>),
) {
    for ev in events.read() {
        let RpcOrigin::Scene { entity, hash } = &ev.origin else {
            continue;
        };
        let (data, recipient, topic) = match &ev.call {
            RpcCall::SendMessageBus { data, recipient } => {
                let Ok(ctx) = scenes.get(*entity) else {
                    continue;
                };
                let authoritative = ctx.authoritative_multiplayer;
                debug!("messagebus sent from scene {hash}: {data:?} (auth = {authoritative})");
                let recipient = message_bus_recipient(*recipient, authoritative, server_mode());
                (data, recipient, false)
            }
            RpcCall::PublishSceneTopic { data } => {
                if !is_topic_frame(data) {
                    traffic.record_publish(false);
                    continue;
                }
                (data, NetworkMessageRecipient::All, true)
            }
            _ => continue,
        };

        let denied = wallet.address().is_some_and(|address| {
            admission.is_scene_banned(&realm.about_url, address, hash.as_ref())
                || scene_rooms
                    .moderation(hash)
                    .is_some_and(|state| state.is_banned(address))
        });
        let filtered = comms::scene_messages::outbound(data, denied, &mut traffic);
        let sent = filtered.is_some_and(|filtered| {
            scene_rooms.transport(hash).is_some_and(|transport| {
                let message = rfc4::Packet {
                    message: Some(rfc4::packet::Message::Scene(rfc4::Scene {
                        scene_id: hash.to_string(),
                        data: filtered.into_owned(),
                    })),
                    protocol_version: 100,
                };
                transport
                    .sender
                    .try_send(NetworkMessage::targetted_reliable(&message, recipient))
                    .is_ok()
            })
        });
        if topic {
            traffic.record_publish(sent);
        }
    }
}

fn open_nft_dialog(
    mut commands: Commands,
    mut events: EventReader<RpcCallEvent>,
    containing_scene: ContainingScene,
    primary_user: Query<Entity, With<PrimaryUser>>,
    asset_server: Res<AssetServer>,
) {
    for (scene, urn, response) in events.read().filter_map(|c| match (&c.origin, &c.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::OpenNftDialog { urn, response }) => {
            Some((scene, urn, response))
        }
        _ => None,
    }) {
        // headless server: the "nft" asset source and the DUI template registry are
        // absent, so proceeding would hit apply_template(...).unwrap() and panic the
        // shared engine, taking down every co-tenant scene. Deny cleanly instead.
        if server_mode() {
            response.send(Err(
                "openNftDialog is not supported on a headless server".to_owned()
            ));
            continue;
        }

        let Ok(player) = primary_user.single() else {
            response.send(Err("No player".to_owned()));
            return;
        };

        if !containing_scene.get(player).contains(scene) {
            response.send(Err("Not in scene".to_owned()));
            return;
        }

        let h_nft = asset_server.load(format!("nft://{}.nft", urlencoding::encode(urn)));

        commands.spawn(NftDialogSpawn {
            h_nft,
            response: response.clone(),
        });
    }
}

#[derive(Component)]
pub struct NftDialogSpawn {
    h_nft: Handle<Nft>,
    response: RpcResultSender<Result<(), String>>,
}

fn show_nft_dialog(
    mut commands: Commands,
    q: Query<(Entity, &NftDialogSpawn)>,
    nfts: Res<Assets<Nft>>,
    asset_server: Res<AssetServer>,
    dui: Res<DuiRegistry>,
) {
    for (ent, nft_spawn) in q.iter() {
        if let Some(nft) = nfts.get(nft_spawn.h_nft.id()) {
            commands.entity(ent).remove::<NftDialogSpawn>();

            let url = &nft.image_url;
            let ipfs_path = IpfsPath::new_from_url(url, "image");
            let h_image = asset_server.load::<Image>(PathBuf::from(&ipfs_path));

            let creator = nft.creator.clone().unwrap_or("unknown".to_owned());

            let mut description = nft.description.clone().unwrap_or("???".to_owned());
            if description.len() > 500 {
                description = description
                    .chars()
                    .take(500)
                    .chain(std::iter::repeat_n('.', 3))
                    .collect();
            }

            let link = nft.permalink.clone();

            commands
                .spawn(ZOrder::NftDialog.default())
                .apply_template(
                    &dui,
                    "nft-dialog",
                    DuiProps::new()
                        .with_prop(
                            "title",
                            nft.name.clone().unwrap_or("Unnamed Nft".to_owned()),
                        )
                        .with_prop("img", h_image)
                        .with_prop("creator", creator)
                        .with_prop("description", description)
                        .with_prop(
                            "buttons",
                            vec![
                                DuiButton::new("View on OpenSea.io", link.is_some(), move || {
                                    let _ = open_url(link.as_ref().unwrap());
                                }),
                                DuiButton::close_happy("Close"),
                            ],
                        ),
                )
                .unwrap();

            nft_spawn.response.clone().send(Ok(()));
        } else if let LoadState::Failed(_) = asset_server.load_state(nft_spawn.h_nft.id()) {
            commands.entity(ent).remove::<NftDialogSpawn>();
            commands
                .spawn(ZOrder::NftDialog.default())
                .apply_template(
                    &dui,
                    "text-dialog",
                    DuiProps::new()
                        .with_prop("title", "Failed to load NFT".to_owned())
                        .with_prop("body", "Failed to load NFT".to_owned())
                        .with_prop("buttons", vec![DuiButton::close_sad("Shame")]),
                )
                .unwrap();
        }
    }
}

pub fn handle_eth_async(
    mut events: EventReader<RpcCallEvent>,
    scenes: Query<&RendererSceneContext>,
    wallet: Res<Wallet>,
    time: Res<Time>,
    mut tasks: Local<
        Vec<(
            RpcResultSender<Result<serde_json::Value, String>>,
            Task<Result<serde_json::Value, anyhow::Error>>,
        )>,
    >,
    mut perms: Permission<(RPCSendableMessage, RpcResultSender<Result<Value, String>>)>,
) {
    for (body, scene, response) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::SendAsync { body, response }) => {
            Some((body, scene, response))
        }
        _ => None,
    }) {
        // The engine wallet is AUTHORITATIVE_SERVER_KEY on a server; never sign for a scene.
        if server_mode() {
            response.send(Err(
                "eth signing is not available on the authoritative server".to_owned(),
            ));
            continue;
        }

        if !RPCSendableMessage::SIGNING_METHODS.contains(&body.method.as_str()) {
            response.send(Err(format!("method {} is not available", body.method)));
            continue;
        }

        // A guest account has no wallet to approve with, so don't ask the user to allow it.
        if wallet.is_guest_account() {
            response.send(Err("guest accounts cannot sign transactions".to_owned()));
            continue;
        }

        let context = scenes.get(*scene).ok();
        if !context.is_some_and(|context| recent_user_gesture(context, &time)) {
            response.send(Err(format!(
                "no recent user activity (last action {}, time {}).",
                context
                    .and_then(|context| context.last_action_event)
                    .unwrap_or_default(),
                time.elapsed_secs_f64()
            )));
            continue;
        }

        debug!("[{:?}] handle_eth_async {:?}", scene, body);
        perms.check(
            PermissionType::Web3,
            *scene,
            (body.clone(), response.clone()),
            None,
            false,
        );
    }

    for (body, response) in perms.drain_success(PermissionType::Web3) {
        if wallet.is_guest() || wallet.address().is_none() {
            response.send(Err("wallet not connected".to_owned()));
            continue;
        }

        tasks.push((
            response.clone(),
            IoTaskPool::get()
                .spawn_compat(remote_send_async(body.clone(), wallet.auth_chain().ok())),
        ));
    }

    for (_, response) in perms.drain_fail(PermissionType::Web3) {
        response.send(Err("permission denied".to_owned()));
    }

    tasks.retain_mut(|(response, task)| {
        if let Some(result) = task.complete() {
            response.send(result.map_err(|e| e.to_string()));
            false
        } else {
            true
        }
    })
}

// On the web the engine runs on a worker, which has no `window`: `window.open` only exists on
// the page. The page defines this on its window (deploy/web/engine/engine.js) and the engine
// worker installs a relay under the same name, so the lookup on `self` resolves wherever the
// engine runs.
#[cfg(target_arch = "wasm32")]
#[bevy::web_worker::page_functions]
#[wasm_bindgen::prelude::wasm_bindgen(js_namespace = self)]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = "__openExternalUrl")]
    fn page_open_external_url(url: &str);
}

fn open_url(url: &str) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        opener::open(std::path::Path::new(url)).map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        page_open_external_url(url);
        Ok(())
    }
}

pub fn handle_copy_to_clipboard(
    mut events: EventReader<RpcCallEvent>,
    scenes: Query<&RendererSceneContext>,
    time: Res<Time>,
    mut perms: Permission<(String, RpcResultSender<Result<(), String>>)>,
) {
    for (text, scene, response) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::CopyToClipboard { text, response }) => {
            Some((text, scene, response))
        }
        _ => None,
    }) {
        let context = scenes.get(*scene).ok();
        if !context.is_some_and(|context| recent_user_gesture(context, &time)) {
            response.send(Err(format!(
                "no recent user activity (last action {}, time {}).",
                context
                    .and_then(|context| context.last_action_event)
                    .unwrap_or_default(),
                time.elapsed_secs_f64()
            )));
            continue;
        }

        perms.check(
            PermissionType::CopyToClipboard,
            *scene,
            (text.clone(), response.clone()),
            Some(format!("\"{}\"", text.clone())),
            false,
        );
    }

    for (text, response) in perms.drain_success(PermissionType::CopyToClipboard) {
        IoTaskPool::get()
            .spawn(async move {
                let result = match ClipboardContext::new() {
                    Ok(mut ctx) => ctx
                        .set_contents(text.clone())
                        .await
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                response.send(result);
            })
            .detach();
    }

    for (_, response) in perms.drain_fail(PermissionType::CopyToClipboard) {
        response.send(Err("permission denied".to_owned()));
    }
}

pub fn handle_texture_size(
    mut events: EventReader<RpcCallEvent>,
    ipfas: IpfsAssetServer,
    scenes: Query<&RendererSceneContext>,
    mut pending: Local<Vec<(Handle<Image>, RpcResultSender<Result<Vec2, String>>)>>,
    images: Res<Assets<Image>>,
) {
    for (scene, src, response) in events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
        (RpcOrigin::Scene { entity: scene, .. }, RpcCall::GetTextureSize { src, response }) => {
            Some((scene, src, response))
        }
        _ => None,
    }) {
        let Ok(scene_hash) = scenes.get(*scene).map(|ctx| &ctx.hash) else {
            response.send(Err("Scene not found".to_owned()));
            continue;
        };
        let h_image = ipfas.load_content_file::<Image>(src, scene_hash).unwrap();
        pending.push((h_image, response.clone()));
    }

    pending.retain_mut(|(h_image, response)| {
        if let Some(image) = images.get(h_image.id()) {
            response.send(Ok(image.size_f32()));
            return false;
        }

        if let LoadState::Loading = ipfas.asset_server().load_state(h_image.id()) {
            true
        } else {
            response.send(Err("asset load failed".to_owned()));
            false
        }
    });
}

pub fn handle_generic_perm(
    mut events: EventReader<RpcCallEvent>,
    mut perms: Permission<RpcResultSender<bool>>,
    mut tys: Local<HashSet<PermissionType>>,
) {
    // Dropping a cancelled caller's prompt receiver also dismisses it in the HUD.
    perms
        .pending
        .retain(|(response, ..)| !response.is_cancelled());
    for ev in events.read() {
        if let (
            RpcOrigin::Scene { entity: scene, .. },
            RpcCall::RequestGenericPermission {
                ty,
                message,
                response,
            },
        ) = (&ev.origin, &ev.call)
        {
            if response.is_cancelled() {
                continue;
            }
            let allow_out_of_scene = matches!(
                ty,
                PermissionType::HideAvatarsNametags
                    | PermissionType::Fetch
                    | PermissionType::Websocket
            );

            perms.check(
                *ty,
                *scene,
                response.clone(),
                message.clone(),
                allow_out_of_scene,
            );
            tys.insert(*ty);
        }
    }

    for ty in &tys {
        for response in perms.drain_success(*ty) {
            response.send(true);
        }
        for response in perms.drain_fail(*ty) {
            response.send(false);
        }
    }
}

enum PortableAction {
    Spawn,
    Kill,
}

#[derive(Resource, Default)]
struct PendingPortableCommands(
    Vec<(
        Task<Result<(String, PortableSource), String>>,
        PortableAction,
        Option<ConsoleResponder>,
    )>,
);

/// manually spawn a portable
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/spawn")]
struct SpawnPortableCommand {
    ens: String,
    as_super: Option<bool>,
}

fn spawn_portable_command(
    mut input: ConsoleCommand<SpawnPortableCommand>,
    mut pending: ResMut<PendingPortableCommands>,
    ipfas: IpfsAssetServer,
) {
    if let Some(Ok(command)) = input.take() {
        let responder = input.take_responder();
        pending.0.push((
            IoTaskPool::get().spawn_compat(lookup_ens(
                None,
                command.ens,
                command.as_super.unwrap_or_default(),
                ipfas.ipfs().clone(),
            )),
            PortableAction::Spawn,
            responder,
        ));
    }
}

/// manually kill a portable
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/kill")]
struct KillPortableCommand {
    ens: String,
}

fn kill_portable_command(
    mut input: ConsoleCommand<KillPortableCommand>,
    mut pending: ResMut<PendingPortableCommands>,
    ipfas: IpfsAssetServer,
) {
    if let Some(Ok(command)) = input.take() {
        let responder = input.take_responder();
        pending.0.push((
            IoTaskPool::get().spawn_compat(lookup_ens(
                None,
                command.ens,
                false,
                ipfas.ipfs().clone(),
            )),
            PortableAction::Kill,
            responder,
        ));
    }
}

fn handle_spawned_command(
    mut pending: ResMut<PendingPortableCommands>,
    mut portables: ResMut<PortableScenes>,
    mut reply: EventWriter<PrintConsoleLine>,
) {
    pending.0.retain_mut(|(task, action, responder)| {
        if let Some(result) = task.complete() {
            let outcome: Result<String, String> = match result {
                Ok((hash, source)) => match action {
                    PortableAction::Spawn => {
                        portables.insert(hash.clone(), source);
                        Ok(String::new())
                    }
                    PortableAction::Kill => {
                        if portables.remove(&hash).is_some() {
                            Ok(String::new())
                        } else {
                            Err("portable not running".to_string())
                        }
                    }
                },
                Err(e) => Err(format!("failed to lookup ens: {e}")),
            };

            match responder.take() {
                Some(responder) => responder(outcome),
                None => {
                    let (msg, sentinel) = match outcome {
                        Ok(msg) => (msg, "[ok]"),
                        Err(msg) => (msg, "[failed]"),
                    };
                    if !msg.is_empty() {
                        reply.write(PrintConsoleLine::new(msg));
                    }
                    reply.write(PrintConsoleLine::new(sentinel.into()));
                }
            }
            false
        } else {
            true
        }
    })
}

#[derive(Serialize, Default, Debug)]
#[serde(rename_all = "camelCase")]
struct SignedFetchMetaRealm {
    hostname: String,
    protocol: String,
    server_name: String,
}

#[derive(Serialize, Default, Debug)]
#[serde(rename_all = "camelCase")]
struct SignedFetchMeta {
    origin: Option<String>,
    scene_id: Option<String>,
    parcel: Option<String>,
    tld: Option<String>,
    network: Option<String>,
    is_guest: Option<bool>,
    realm: SignedFetchMetaRealm,
    signer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hash_payload: Option<String>,
}

fn validate_signed_fetch(
    uri: &str,
    body_hash: Option<&str>,
    preview: bool,
) -> Result<(Uri, Option<String>), String> {
    if let Some(hash) = body_hash {
        if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err("expected a 64-character lowercase hexadecimal body hash".to_owned());
        }
    }
    let mut parsed = url::Url::parse(uri).map_err(|e| format!("invalid signed fetch URL: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("signed fetch URLs cannot contain credentials".to_owned());
    }
    if !(preview || ["https", "wss"].contains(&parsed.scheme()) || parsed.is_loopback()) {
        return Err("signed fetch requires HTTPS or WSS outside preview or loopback".to_owned());
    }
    // Fetch applies WHATWG path normalization and strips fragments before transmission.
    parsed.set_fragment(None);
    let uri =
        Uri::try_from(parsed.as_str()).map_err(|e| format!("invalid signed fetch URL: {e}"))?;
    Ok((uri, body_hash.map(str::to_owned)))
}

fn signed_fetch_tld(domain: &str) -> &'static str {
    match domain {
        "decentraland.zone" => "zone",
        "decentraland.today" => "today",
        // Custom domains without an explicit environment mapping use the historical `org` fallback.
        _ => "org",
    }
}

/// `realm.hostname` in the shape unity sends: the bare host for the `main` realm (the
/// rewards server string-compares it against `realm-provider-ea.decentraland.org`),
/// otherwise the realm url's host and path, without scheme or port.
fn signed_fetch_realm_hostname(about_url: &str, realm_name: &str) -> String {
    let realm_url = about_url.strip_suffix("/about").unwrap_or(about_url);
    let Ok(url) = url::Url::parse(realm_url) else {
        return realm_url.to_owned();
    };
    let host = url.host_str().unwrap_or_default();
    if realm_name == "main" {
        return host.to_owned();
    }
    format!("{host}{}", url.path().trim_end_matches('/'))
}

// the server's fake player has no identity (#1102), and the server never signs as a guest
fn signed_fetch_is_guest(server: bool, profile: Option<&UserProfile>) -> Result<bool, String> {
    if server {
        return Ok(false);
    }
    profile
        .map(|profile| !profile.content.has_connected_web3.unwrap_or(false))
        .ok_or_else(|| "no player identity!".to_owned())
}

fn handle_sign_request(
    mut events: EventReader<RpcCallEvent>,
    mut system_events: EventReader<SystemApi>,
    mut tasks: Local<
        Vec<(
            RpcResultSender<Result<Vec<(String, String)>, String>>,
            Task<Result<Vec<(String, String)>, anyhow::Error>>,
        )>,
    >,
    wallet: Res<Wallet>,
    // present only in the headless server binary; None everywhere else
    delegations: Option<Res<wallet::delegation::StorageDelegations>>,
    realm: Res<CurrentRealm>,
    scene_realms: Res<comms::global_crdt::SceneRealms>,
    server_rooms: Res<comms::ServerSceneRooms>,
    preview_mode: Res<PreviewMode>,
    profile: Res<CurrentUserProfile>,
    ipfs: IpfsAssetServer,
) {
    for ev in events.read() {
        // the requesting scene's hash: the engine builds the signed metadata from it, and it
        // selects a per-scene storage delegation in server mode
        if let (
            RpcOrigin::Scene { hash: scene, .. },
            RpcCall::SignRequest(common::rpc::SignRequest {
                method,
                uri,
                body_hash,
                response,
            }),
        ) = (&ev.origin, &ev.call)
        {
            let (uri, hash_payload) =
                match validate_signed_fetch(uri, body_hash.as_deref(), preview_mode.is_preview) {
                    Ok(inputs) => inputs,
                    Err(error) => {
                        response.send(Err(error));
                        continue;
                    }
                };

            // world-storage requests from a delegated scene are signed with the
            // delegation's ephemeral key + scope header instead of the engine wallet
            if let Some(delegation) = delegations
                .as_ref()
                .filter(|_| wallet::delegation::is_storage_request(&uri))
                .and_then(|d| d.get(scene))
                .filter(|d| {
                    !d.is_expired(
                        web_time::SystemTime::now()
                            .duration_since(web_time::UNIX_EPOCH)
                            .unwrap()
                            .as_millis() as i64,
                    )
                })
            {
                let method = method.clone();
                let meta = delegation.meta.clone();
                let scope_header = delegation.scope_header.clone();
                let ephemeral = delegation.wallet.clone();
                let task = IoTaskPool::get().spawn_compat(async move {
                    wallet::delegation::sign_delegated(
                        &method,
                        &uri,
                        &ephemeral,
                        &meta,
                        hash_payload,
                        &scope_header,
                    )
                    .await
                });
                tasks.push((response.clone(), task));
                continue;
            }

            let is_guest = match signed_fetch_is_guest(server_mode(), profile.profile.as_ref()) {
                Ok(is_guest) => is_guest,
                Err(e) => {
                    response.send(Err(e));
                    continue;
                }
            };
            let (base_url, realm_name) = realm_base_url_and_name(&realm);
            // an orchestrated engine is told each scene's realm, as for the scene's realm info
            let realm_name = if server_rooms.0.contains_key(&**scene) {
                scene_realms
                    .for_scene_hash(scene, realm.config.realm_name.as_deref())
                    .unwrap_or_default()
            } else {
                realm_name
            };
            let hostname = signed_fetch_realm_hostname(&realm.about_url, &realm_name);

            let method = method.clone();
            let tld = signed_fetch_tld(common::base_domain::get()).to_owned();
            let scene = scene.to_string();
            let wallet = wallet.clone();
            let ipfs = ipfs.ipfs().clone();
            let task = IoTaskPool::get().spawn_compat(async move {
                let (definition, _) = ipfs
                    .entity_definition(&scene)
                    .await
                    .ok_or_else(|| anyhow!("no entity definition"))?;
                let scene_meta =
                    serde_json::from_str::<SceneMeta>(&definition.metadata.unwrap_or_default())?;

                let meta = SignedFetchMeta {
                    origin: Some(base_url.clone()),
                    scene_id: Some(scene),
                    parcel: Some(scene_meta.scene.base),
                    tld: Some(tld),
                    network: Some("mainnet".to_owned()),
                    is_guest: Some(is_guest),
                    realm: SignedFetchMetaRealm {
                        hostname,
                        protocol: "v3".to_owned(),
                        server_name: realm_name,
                    },
                    signer: "decentraland-kernel-scene".to_owned(),
                    hash_payload,
                };
                debug!("signed fetch meta {:?}", meta);

                sign_request(&method, &uri, &wallet, serde_json::to_string(&meta)?).await
            });
            tasks.push((response.clone(), task));
        }
    }

    for ev in system_events.read() {
        if let SystemApi::SignRequest {
            method,
            uri,
            meta,
            response,
        } = ev
        {
            let uri = uri.clone();
            let method = method.clone();
            let meta = meta.to_owned().unwrap_or_default();
            let wallet = wallet.clone();
            let task = IoTaskPool::get().spawn_compat(async move {
                wallet::sign_service_request(&method, &uri, &wallet, meta).await
            });
            tasks.push((response.clone(), task));
        }
    }

    tasks.retain_mut(|(sx, task)| {
        if let Some(result) = task.complete() {
            sx.send(result.map_err(|e| format!("{e}")));
            false
        } else {
            true
        }
    })
}

/// True when a readFile target parses as an absolute URL of ANY scheme — the form
/// `IpfsType::url_target` can treat as a directly-fetchable URL rather than a scene
/// content file. Used to block that fallthrough on the authoritative server.
///
/// `Url::parse` succeeds only for absolute URLs (a relative content path yields
/// `RelativeUrlWithoutBase`), and it applies WHATWG normalisation, so it catches shapes a
/// raw `://` scan missed: leading whitespace (` http://169.254.169.254`) and the slash-less
/// `http:169.254.169.254` (normalised to `http://169.254.169.254/`).
fn filename_looks_like_url(filename: &str) -> bool {
    url::Url::parse(filename.trim()).is_ok()
}

/// True when a readFile target is an absolute URL on a local realm's own origin. On web that
/// origin is the page's, where the editor keeps every previewed project's unpublished files, and
/// any scene there (a portable, a smart wearable) is told the realm's url.
fn reads_local_realm_origin(filename: &str, realm: &CurrentRealm) -> bool {
    // as the loader will see it: `/https://..` becomes a url there
    let filename = ipfs::ipfs_path::content_file_path(filename);
    realm.is_local()
        && url::Url::parse(filename.trim())
            .ok()
            .zip(url::Url::parse(&realm.about_url).ok())
            .is_some_and(|(target, realm)| target.origin() == realm.origin())
}

fn handle_read_file(
    mut events: EventReader<RpcCallEvent>,
    mut tasks: Local<
        Vec<(
            RpcResultSender<Result<ReadFileResponse, String>>,
            Task<Result<ReadFileResponse, anyhow::Error>>,
        )>,
    >,
    ipfs: IpfsAssetServer,
    realm: Res<CurrentRealm>,
) {
    for ev in events.read() {
        if let (
            RpcOrigin::Scene {
                hash: scene_hash, ..
            },
            RpcCall::ReadFile { filename, response },
        ) = (&ev.origin, &ev.call)
        {
            // SSRF guard — SERVER MODE ONLY. readFile must serve only the scene's own
            // content files. When a filename is missing from the content map,
            // IpfsType::url_target falls through to fetching it as a raw URL with an
            // unguarded, redirect-following client, so a scene could
            // readFile("http://169.254.169.254/…") and read cloud metadata / loopback /
            // RFC1918 on the shared task. Refuse any scheme://-shaped filename on the
            // authoritative server; desktop and web keep their existing behaviour (own
            // machine / browser sandbox).
            if server_mode() && filename_looks_like_url(filename) {
                response.send(Err(format!(
                    "readFile: absolute URLs are not permitted on the authoritative server ({filename})"
                )));
                continue;
            }
            if reads_local_realm_origin(filename, &realm) {
                response.send(Err(format!(
                    "readFile: the local realm's origin is not readable by url ({filename})"
                )));
                continue;
            }
            let ipfs_path = IpfsPath::new(IpfsType::new_content_file(
                scene_hash.to_string(),
                filename.to_owned(),
            ));
            let ipfs_pathbuf = PathBuf::from(&ipfs_path);
            let ipfs = ipfs.ipfs().clone();

            let future = async move {
                let mut reader = ipfs.read(&ipfs_pathbuf).await.map_err(|e| anyhow!(e))?;
                let mut content = Vec::default();
                reader.read_to_end(&mut content).await?;

                let hash = ipfs.ipfs_hash(&ipfs_path).await.unwrap_or_default();

                Ok(ReadFileResponse { content, hash })
            };

            let task = IoTaskPool::get().spawn(future);

            tasks.push((response.clone(), task));
        }
    }

    tasks.retain_mut(|(sx, task)| {
        if let Some(result) = task.complete() {
            sx.send(result.map_err(|e| format!("{e}")));
            false
        } else {
            true
        }
    })
}

fn handle_entity_definition(
    mut events: EventReader<RpcCallEvent>,
    mut tasks: Local<
        Vec<(
            RpcResultSender<Option<EntityDefinitionResponse>>,
            Task<Option<EntityDefinitionResponse>>,
        )>,
    >,
    ipfs: IpfsAssetServer,
) {
    for ev in events.read() {
        if let RpcCall::EntityDefinition { urn, response } = &ev.call {
            let ipfs = ipfs.ipfs().clone();
            let urn = urn.to_owned();

            let future = async move {
                let def = ipfs.entity_definition(&urn).await;
                def.map(|def| EntityDefinitionResponse {
                    collection: def.0.collection.0,
                    metadata: def.0.metadata,
                    base_url: def.1,
                })
            };

            let task = IoTaskPool::get().spawn(future);

            tasks.push((response.clone(), task));
        }
    }

    tasks.retain_mut(|(sx, task)| {
        if let Some(result) = task.complete() {
            sx.send(result);
            false
        } else {
            true
        }
    })
}

/// Attempts at loading a startup portable, from resolving its source to loading its content,
/// before it is given up: a server or CDN that fails once does not leave the session without its
/// movement scene. A super-user scene (the HUD's ui scene) has one, with no lookup limit
/// ([`StartupScene::lookup_timeout`]).
const STARTUP_SCENE_ATTEMPTS: u32 = 3;
/// The pause after a failed attempt, times the attempts made so far.
const STARTUP_SCENE_RETRY_SECS: f64 = 1.0;

/// After a failed attempt `n` at `scene`: the next attempt after a pause, or none after the last.
fn startup_scene_attempt_failed(
    scene: &StartupScene,
    n: u32,
    error: &str,
    now: f64,
) -> StartupAttempt {
    if scene.super_user {
        error!("failed to load startup scene {}: {error}", scene.source);
        return StartupAttempt::Failed;
    }
    if n < STARTUP_SCENE_ATTEMPTS {
        let pause = STARTUP_SCENE_RETRY_SECS * f64::from(n);
        warn!(
            "startup scene {} failed to load (attempt {n} of \
             {STARTUP_SCENE_ATTEMPTS}), retrying in {pause}s: {error}",
            scene.source
        );
        StartupAttempt::Waiting {
            n: n + 1,
            at: now + pause,
        }
    } else {
        error!(
            "failed to load startup scene {} after {STARTUP_SCENE_ATTEMPTS} attempts: {error}",
            scene.source
        );
        StartupAttempt::Failed
    }
}

/// The flag that lists the global portable experiences (the quests' among them) to run at startup.
const GLOBAL_PORTABLES_FLAG: &str = "alfa-global-portable-experiences";
/// The flag's variant whose csv payload lists them: its first row, world names.
const GLOBAL_PORTABLES_VARIANT: &str = "csv-variant";

/// The worlds the global portables flag lists, when it is on: its csv payload's first row. Only
/// world names (`name.dcl.eth`, `name.eth`) are kept, so the flag can't point a startup scene at
/// a url.
fn flagged_portables(flags: &FeatureFlags) -> Vec<String> {
    if !flags.is_on(GLOBAL_PORTABLES_FLAG) {
        return Vec::new();
    }
    flags
        .payload(GLOBAL_PORTABLES_FLAG, GLOBAL_PORTABLES_VARIANT)
        .filter(|payload| payload.kind == "csv")
        .map(|payload| portable_names(&payload.value))
        .unwrap_or_default()
}

/// The world names in a csv payload's first row; anything else (a url, an empty cell) is dropped.
fn portable_names(csv: &str) -> Vec<String> {
    csv.lines()
        .next()
        .unwrap_or("")
        .split(',')
        .map(|name| name.trim().to_lowercase())
        .filter(|name| world_access::is_world_name(name))
        .collect()
}

/// The system that, once the session's flags settle, adds the worlds the global portables flag
/// lists to the startup scenes, `pinned` as the engine's own unless the link chose the services
/// that resolve the flag and its worlds (`LaunchOptions::link_services`). Only a session that
/// names no portables of its own runs it, outside the editor, a preview, tests and the autopilot
/// (`src/lib.rs`).
pub fn add_flagged_portables(
    pinned: bool,
) -> impl FnMut(Res<FeatureFlags>, ResMut<StartupScenes>, Local<bool>) {
    move |flags, mut startup_scenes, mut done| {
        if *done || flags.source() == FlagsSource::Pending {
            return;
        }
        *done = true;
        for source in flagged_portables(&flags) {
            if startup_scenes
                .scenes
                .iter()
                .any(|scene| scene.source == source)
            {
                continue;
            }
            info!("adding the flagged global portable {source}");
            startup_scenes
                .scenes
                .push(flagged_startup_scene(source, pinned));
        }
    }
}

/// A world the global portables flag lists: the engine's pick, so pinned like its own startup
/// scenes when `pinned`, with their lookup limit and retries.
fn flagged_startup_scene(source: String, pinned: bool) -> StartupScene {
    StartupScene {
        pinned,
        flagged: true,
        ..StartupScene::new(source, false, false)
    }
}

pub fn process_startup_scenes(
    mut startup_scenes: ResMut<StartupScenes>,
    mut portables: ResMut<PortableScenes>,
    ipfas: IpfsAssetServer,
    time: Res<Time<Real>>,
    mut channel: Local<
        Option<(
            tokio::sync::mpsc::UnboundedSender<PreviewCommand>,
            tokio::sync::mpsc::UnboundedReceiver<PreviewCommand>,
        )>,
    >,
    mut writer: EventWriter<PreviewCommand>,
    scene_loads: Query<(&SceneHash, Option<&SceneLoading>)>,
) {
    if let Some(command) = channel.as_mut().and_then(|(_, rx)| rx.try_recv().ok()) {
        writer.write(command);
        for scene in &mut startup_scenes.scenes {
            scene.hash = None;
            scene.attempt = default();
        }
        return;
    }

    let now = time.elapsed_secs_f64();
    for scene in &mut startup_scenes.scenes {
        scene.attempt = match std::mem::take(&mut scene.attempt) {
            StartupAttempt::Waiting { n, at } if at <= now => {
                let ipfs = ipfas.ipfs().clone();
                let lookup = lookup_ens(None, scene.source.clone(), scene.super_user, ipfs.clone());
                StartupAttempt::Resolving {
                    n,
                    lookup: IoTaskPool::get().spawn_compat(async move {
                        let (hash, source) = lookup.await?;
                        // a retry, or the first attempt after a preview reload, asks the scene's
                        // server again, rather than the failures an earlier attempt left in memory
                        ipfs.forget_failed_scene(&hash).await;
                        Ok::<_, String>(ResolvedStartupScene {
                            hash,
                            pid: source.pid,
                            ens: source.ens,
                        })
                    }),
                    until: scene
                        .lookup_timeout
                        .map_or(f64::INFINITY, |timeout| now + timeout.as_secs_f64()),
                }
            }
            StartupAttempt::Resolving {
                n,
                mut lookup,
                until,
            } => match lookup.complete() {
                // dropping the task cancels the lookup
                None if now >= until => startup_scene_attempt_failed(
                    scene,
                    n,
                    &format!(
                        "no answer in {:?}",
                        scene.lookup_timeout.unwrap_or_default()
                    ),
                    now,
                ),
                None => StartupAttempt::Resolving { n, lookup, until },
                Some(Ok(ResolvedStartupScene { hash, pid, ens })) => {
                    info!("added startup scene from {pid}");
                    let source = PortableSource {
                        ens,
                        kind: PortableKind::Startup {
                            pinned: scene.pinned,
                        },
                        ..PortableSource::new(pid, None, None, scene.super_user)
                    };
                    portables.extend([(hash.clone(), source)]);
                    scene.hash = Some(hash);

                    // one socket for the session: a scene resolved again keeps it
                    if scene.preview && scene.hot_reload.is_none() {
                        let sx = channel
                            .get_or_insert_with(tokio::sync::mpsc::unbounded_channel)
                            .0
                            .clone();
                        // a startup scene's server reloads it; its texture status has no HUD
                        IoTaskPool::get()
                            .spawn(handle_preview_socket(
                                scene.source.clone(),
                                sx.clone(),
                                None,
                            ))
                            .detach();
                        scene.hot_reload = Some(sx);
                    }
                    StartupAttempt::Loading { n }
                }
                Some(Err(e)) => startup_scene_attempt_failed(scene, n, &e, now),
            },
            StartupAttempt::Loading { n } => {
                let hash = scene.hash.clone().unwrap_or_default();
                let loading = scene_loads
                    .iter()
                    .find(|(scene_hash, _)| scene_hash.0 == hash)
                    .map(|(_, loading)| loading);
                match loading {
                    _ if !portables.contains_key(&hash) => StartupAttempt::Done,
                    // a scene whose content failed to load (its entity, scene json, main crdt or
                    // script) leaves the portables, which despawns its entity, and is resolved
                    // again from the start
                    Some(Some(SceneLoading::Failed)) => {
                        portables.remove(&hash);
                        scene.hash = None;
                        startup_scene_attempt_failed(scene, n, "its content did not load", now)
                    }
                    // a loaded scene has no `SceneLoading`
                    Some(None) => StartupAttempt::Done,
                    // not spawned yet, or loading
                    _ => StartupAttempt::Loading { n },
                }
            }
            attempt => attempt,
        };
    }
}

#[cfg(test)]
#[test]
fn system_and_scene_self_reads_during_an_optimistic_edit() {
    use bevy::asset::io::memory::MemoryAssetReader;
    use bevy_console::{ConsoleCommandEntered, ConsoleConfiguration};
    use common::structs::AppConfig;
    use comms::{global_crdt::ProfileEvent, profile::UserProfilePlugin};
    use ipfs::IpfsResource;

    let owner = Address::repeat_byte(7);
    let address = format!("{owner:#x}");
    let mut wallet = Wallet::default();
    wallet.finalize_remote(
        owner,
        owner,
        vec![common::structs::ChainLink {
            ty: "SIGNER".into(),
            payload: address.clone(),
            signature: String::new(),
        }],
        false,
    );
    let mut current = CurrentUserProfile::default();
    let saved = SerializedProfile {
        eth_address: address.clone(),
        name: "Saved".into(),
        version: 1,
        ..default()
    };
    current.adopt_server_profile(UserProfile {
        version: 1,
        content: saved.clone(),
        ..default()
    });
    // Hold the upload so both reads observe the same pending edit.
    current.deploy_held = true;

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), UserProfilePlugin))
        .insert_resource(wallet)
        .insert_resource(current)
        .init_resource::<AppConfig>()
        .init_resource::<ConsoleConfiguration>()
        .add_event::<ConsoleCommandEntered>()
        .add_event::<PrintConsoleLine>()
        .add_event::<ProfileEvent>()
        .insert_resource(IpfsResource {
            inner: Arc::new(IpfsIo::new(
                false,
                Box::new(MemoryAssetReader { root: default() }),
                None,
                default(),
                1,
                tokio::sync::mpsc::unbounded_channel().0,
            )),
        })
        .add_event::<RpcCallEvent>()
        .add_event::<SystemApi>()
        .add_systems(Update, get_user_data);
    let scene = app.world_mut().spawn_empty().id();
    let shared = app.world_mut().spawn_empty().id();
    let mut contexts = CrdtContexts::default();
    contexts.0.insert(String::new(), shared);
    app.insert_resource(contexts);

    let (reply, mut save) = RpcResultSender::channel();
    app.world_mut().send_event(SystemApi::SetAvatar(
        address.clone(),
        serde_json::from_value(json!({ "profileExtras": { "description": "Edited" } })).unwrap(),
        reply,
    ));
    app.update();
    assert!(save.poll_once().unwrap().is_none());

    let (send, mut system) = RpcResultSender::channel();
    app.world_mut().send_event(SystemApi::GetUserProfile {
        address: address.clone(),
        response: send,
    });
    let scene_reads = [None, Some(address)].map(|user| {
        let (response, recv) = RpcResultSender::channel();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: "parcel".into(),
            },
            call: RpcCall::GetUserData { user, response },
        });
        recv
    });
    app.update();

    assert_eq!(system.try_recv().unwrap(), Ok(saved));
    for mut read in scene_reads {
        let edited = read.try_recv().unwrap().unwrap();
        assert_eq!(edited.version, 2);
        assert_eq!(edited.extra_fields["description"], "Edited");
    }
}

#[cfg(test)]
mod scene_message_tests {
    use super::*;
    use comms::{
        SceneRoom, SceneRoomConnection, ServerSceneRooms, SetCurrentScene, Transport, TransportType,
    };
    use dcl_types::{CommsMessageType, SceneId, MAX_TOPIC_MESSAGE_BYTES};
    use tokio::sync::mpsc;

    const TOPIC_MESSAGE: [u8; 5] = [3, 1, 0, b't', b'x'];
    const BUS_MESSAGE: [u8; 3] = [1, b'h', b'i'];

    fn sending_app() -> App {
        let mut app = App::new();
        app.add_event::<RpcCallEvent>();
        app.init_resource::<SceneRoomConnection>()
            .init_resource::<ServerSceneRooms>()
            .init_resource::<common::structs::CurrentRealm>()
            .init_resource::<SceneMessageTraffic>()
            .init_resource::<comms::SceneAdmission>()
            .init_resource::<Wallet>();
        app.add_systems(Update, send_scene_messages);
        app
    }

    /// A scene room. It is never connected here, so what the system sends waits in its channel.
    fn spawn_room(app: &mut App, hash: &str) -> (Entity, mpsc::Receiver<NetworkMessage>) {
        let (sender, receiver) = mpsc::channel(8);
        let room = app.world_mut().spawn((
            Transport {
                transport_type: TransportType::Livekit,
                sender,
                control: None,
                context: Entity::PLACEHOLDER,
            },
            SceneRoom(hash.to_owned()),
        ));
        (room.id(), receiver)
    }

    /// The room a client holds for the scene the player is in.
    fn client_room(app: &mut App, hash: &str) -> mpsc::Receiver<NetworkMessage> {
        let (room, receiver) = spawn_room(app, hash);
        app.world_mut().resource_mut::<SceneRoomConnection>().0 = Some((
            SetCurrentScene {
                realm_name: "realm".to_owned(),
                realm_about_url: String::new(),
                scene_id: hash.to_owned(),
            },
            "livekit:test".to_owned(),
            room,
        ));
        receiver
    }

    /// One of the rooms a server holds, one per hosted scene.
    fn server_room(app: &mut App, hash: &str) -> mpsc::Receiver<NetworkMessage> {
        let (room, receiver) = spawn_room(app, hash);
        app.world_mut()
            .resource_mut::<ServerSceneRooms>()
            .0
            .insert(hash.to_owned(), ("livekit:test".to_owned(), room));
        receiver
    }

    fn local_preview(app: &mut App) {
        app.world_mut()
            .resource_mut::<common::structs::CurrentRealm>()
            .config
            .local_scene_parcels = Some(vec!["0,0".to_owned()]);
    }

    fn spawn_scene(app: &mut App, hash: &str, authoritative: bool) -> Entity {
        app.world_mut()
            .spawn(RendererSceneContext::new(
                SceneId::DUMMY,
                hash.to_owned(),
                "storage_root".to_owned(),
                false,
                0,
                "title".to_owned(),
                IVec2::ZERO,
                HashSet::from_iter([IVec2::ZERO]),
                vec![],
                Default::default(),
                vec![],
                Entity::PLACEHOLDER,
                0.,
                false,
                "sdk_version",
                false,
                authoritative,
            ))
            .id()
    }

    fn send(app: &mut App, scene: Entity, hash: &str, messages: impl IntoIterator<Item = Vec<u8>>) {
        for data in messages {
            let call = if data.first() == Some(&(CommsMessageType::String as u8)) {
                RpcCall::SendMessageBus {
                    data,
                    recipient: None,
                }
            } else {
                RpcCall::PublishSceneTopic { data }
            };
            app.world_mut().send_event(RpcCallEvent {
                origin: RpcOrigin::Scene {
                    entity: scene,
                    hash: hash.into(),
                },
                call,
            });
        }
        app.update();
    }

    fn sent(room: &mut mpsc::Receiver<NetworkMessage>) -> Vec<NetworkMessageRecipient> {
        std::iter::from_fn(|| room.try_recv().ok())
            .map(|message| message.recipient)
            .collect()
    }

    fn topic_publishes(app: &App) -> (u64, u64) {
        app.world().resource::<SceneMessageTraffic>().publishes()
    }

    fn both() -> [Vec<u8>; 2] {
        [TOPIC_MESSAGE.to_vec(), BUS_MESSAGE.to_vec()]
    }

    #[test]
    fn scene_binary_sends_are_filtered_and_bounded_in_the_engine() {
        let mut app = sending_app();
        let mut room_rx = client_room(&mut app, "bafyscene");
        let scene = spawn_scene(&mut app, "bafyscene", false);
        let mut at_limit = vec![0; dcl_types::MAX_BINARY_MESSAGE_BYTES + 1];
        at_limit[0] = CommsMessageType::Binary as u8;
        let mut oversized = at_limit.clone();
        oversized.push(0);
        let mut local_only = vec![CommsMessageType::Binary as u8, 1];
        for word in [
            24_u32,
            1,
            1,
            dcl_component::SceneComponentId::PHYSICS_COMBINED_FORCE.0,
            1,
            0,
        ] {
            local_only.extend(word.to_le_bytes());
        }
        for data in [at_limit, oversized, local_only, vec![2, 1, 0]] {
            app.world_mut().send_event(RpcCallEvent {
                origin: RpcOrigin::Scene {
                    entity: scene,
                    hash: "bafyscene".into(),
                },
                call: RpcCall::SendMessageBus {
                    data,
                    recipient: None,
                },
            });
        }
        app.update();
        assert_eq!(sent(&mut room_rx).len(), 2);
    }

    #[test]
    fn scene_messages_cannot_be_sent_while_locally_banned() {
        for from_metadata in [false, true] {
            let mut app = sending_app();
            app.world_mut()
                .resource_mut::<Wallet>()
                .finalize_as_guest_with_seed([7; 32]);
            let address = app.world().resource::<Wallet>().address().unwrap();
            let mut room_rx = client_room(&mut app, "bafyscene");
            let scene = spawn_scene(&mut app, "bafyscene", false);
            if from_metadata {
                let room = app
                    .world()
                    .resource::<SceneRoomConnection>()
                    .0
                    .as_ref()
                    .unwrap()
                    .2;
                let mut metadata = comms::SceneRoomModeration::default();
                metadata.banned_addresses.insert(address);
                app.world_mut().entity_mut(room).insert(metadata);
            } else {
                app.insert_resource(
                    comms::SceneAdmission::from_refusal(
                        403,
                        Some("User is banned from this scene"),
                        false,
                        "bafyscene",
                    )
                    .for_session("", address),
                );
            }
            send(&mut app, scene, "bafyscene", both());
            assert!(sent(&mut room_rx).is_empty());
            assert_eq!(topic_publishes(&app), (0, 1));
        }
    }

    #[test]
    fn scene_messages_go_to_the_scene_room_only() {
        let mut app = sending_app();
        let mut own_rx = server_room(&mut app, "bafyscene");
        let mut other_rx = server_room(&mut app, "bafyother");
        let scene = spawn_scene(&mut app, "bafyscene", false);
        send(&mut app, scene, "bafyscene", both());
        assert!(matches!(
            sent(&mut own_rx)[..],
            [NetworkMessageRecipient::All, NetworkMessageRecipient::All]
        ));
        assert!(sent(&mut other_rx).is_empty(), "another scene's room");
        assert_eq!(topic_publishes(&app), (1, 0));
    }

    #[test]
    fn scene_messages_are_dropped_with_no_room_and_wait_in_one_that_is_not_connected() {
        let mut app = sending_app();
        let scene = spawn_scene(&mut app, "bafyscene", false);
        send(&mut app, scene, "bafyscene", both());
        assert_eq!(topic_publishes(&app), (0, 1), "no room");

        let mut room_rx = client_room(&mut app, "bafyscene");
        send(&mut app, scene, "bafyscene", both());
        assert_eq!(sent(&mut room_rx).len(), 2, "dialed, not connected");
        assert_eq!(topic_publishes(&app), (1, 1));
    }

    #[test]
    fn a_shared_room_carries_messages_from_a_scene_it_was_not_dialed_for() {
        let mut app = sending_app();
        let mut room_rx = client_room(&mut app, "bafyroom");
        let scene = spawn_scene(&mut app, "bafyscene", false);
        send(&mut app, scene, "bafyscene", both());
        assert!(
            sent(&mut room_rx).is_empty(),
            "isolated rooms carry only their own scene"
        );

        local_preview(&mut app);
        send(&mut app, scene, "bafyscene", both());
        assert_eq!(sent(&mut room_rx).len(), 2);
        assert_eq!(topic_publishes(&app), (1, 1));
    }

    #[test]
    fn a_publish_that_is_not_a_topic_message_is_dropped() {
        let mut app = sending_app();
        let mut room_rx = client_room(&mut app, "bafyscene");
        let scene = spawn_scene(&mut app, "bafyscene", false);
        let topic = CommsMessageType::CommsData as u8;
        send(
            &mut app,
            scene,
            "bafyscene",
            [
                vec![topic; MAX_TOPIC_MESSAGE_BYTES],
                // a binary bus frame, an oversized frame and an empty one
                vec![CommsMessageType::Binary as u8, b'h', b'i'],
                vec![topic; MAX_TOPIC_MESSAGE_BYTES + 1],
                vec![],
            ],
        );
        assert_eq!(sent(&mut room_rx).len(), 1);
        assert_eq!(topic_publishes(&app), (1, 3));
    }

    #[test]
    fn a_message_bus_send_from_an_unknown_scene_is_dropped() {
        let mut app = sending_app();
        let mut room_rx = client_room(&mut app, "bafyscene");
        // no scene context: whether the scene is authoritative is unknown
        let scene = app.world_mut().spawn_empty().id();
        send(&mut app, scene, "bafyscene", [BUS_MESSAGE.to_vec()]);
        assert!(sent(&mut room_rx).is_empty());
    }

    #[test]
    fn a_clients_authoritative_scene_sends_its_message_bus_to_the_auth_server() {
        let mut app = sending_app();
        let mut room_rx = client_room(&mut app, "bafyscene");
        let scene = spawn_scene(&mut app, "bafyscene", true);
        send(&mut app, scene, "bafyscene", both());
        assert!(matches!(
            sent(&mut room_rx)[..],
            [
                NetworkMessageRecipient::All,
                NetworkMessageRecipient::AuthServer
            ]
        ));
    }

    #[test]
    fn only_a_clients_message_bus_goes_to_the_auth_server() {
        let peer = Address::repeat_byte(0xab);
        assert!(matches!(
            message_bus_recipient(Some(peer), true, false),
            NetworkMessageRecipient::AuthServer
        ));
        assert!(matches!(
            message_bus_recipient(None, true, true),
            NetworkMessageRecipient::All
        ));
        assert!(matches!(
            message_bus_recipient(Some(peer), true, true),
            NetworkMessageRecipient::Peer(to) if to == peer
        ));
        assert!(matches!(
            message_bus_recipient(None, false, false),
            NetworkMessageRecipient::All
        ));
    }
}

#[cfg(test)]
mod portable_urn_tests {
    use super::resolve_portable_urn;

    #[test]
    fn relative_content_urls_follow_the_served_realm_at_any_gateway_path() {
        for realm in [
            "https://play.example/bridge-scene/static/BevyExplorerUI",
            "https://play.example/play/bridge-scene/static/BevyExplorerUI/",
        ] {
            let (hash, urn) = resolve_portable_urn(
                "urn:decentraland:entity:bafkreiexample?=&baseUrl=../",
                realm,
            )
            .unwrap();
            assert_eq!(hash, "bafkreiexample");
            let base = realm
                .trim_end_matches('/')
                .trim_end_matches("BevyExplorerUI");
            assert_eq!(
                urn,
                format!("urn:decentraland:entity:bafkreiexample?=&baseUrl={base}")
            );
        }
    }

    #[test]
    fn absolute_content_urls_and_missing_bases_are_preserved() {
        for suffix in [
            "",
            "?=&baseUrl=https://cdn.example/content/",
            "?=&baseUrl=file:///scene/",
        ] {
            let urn = format!("urn:decentraland:entity:bafkreiexample{suffix}");
            assert_eq!(
                resolve_portable_urn(&urn, "https://play.example/realm")
                    .unwrap()
                    .1,
                urn
            );
        }
    }

    #[test]
    fn invalid_urns_and_relative_bases_without_a_realm_are_rejected() {
        assert!(resolve_portable_urn("invalid", "https://play.example/realm").is_err());
        assert!(resolve_portable_urn(
            "urn:decentraland:entity:bafkreiexample?=&baseUrl=../",
            "invalid",
        )
        .is_err());
    }
}

#[cfg(test)]
mod readfile_url_guard_tests {
    use super::{filename_looks_like_url, reads_local_realm_origin};
    use common::structs::CurrentRealm;

    #[test]
    fn a_local_realms_own_origin_is_not_readable_by_url() {
        let mut realm = CurrentRealm {
            about_url: "https://play.example/bevy-web/preview/my-scene/about".to_owned(),
            ..Default::default()
        };
        realm.config.local_scene_parcels = Some(vec!["0,0".to_owned()]);
        for own in [
            "https://play.example/bevy-web/preview/my-scene/content/contents/b64-x",
            "https://play.example/bevy-web/preview/other/scene.json",
            " https://play.example/bevy-web/editor-scene/bafkrei/about",
            // content paths the loader turns into these urls
            "/https://play.example/bevy-web/preview/my-scene/scene.json",
            "\\https://play.example/bevy-web/preview/my-scene/scene.json",
        ] {
            assert!(reads_local_realm_origin(own, &realm), "{own}");
        }
        for other in ["https://api.example/data.json", "models/scene.glb"] {
            assert!(!reads_local_realm_origin(other, &realm), "{other}");
        }
        realm.config.local_scene_parcels = None;
        assert!(!reads_local_realm_origin(
            "https://play.example/x.json",
            &realm
        ));
    }

    #[test]
    fn absolute_urls_of_any_scheme_are_url_shaped() {
        for s in [
            "http://169.254.169.254/latest/meta-data/",
            "https://evil.example/x",
            "ws://127.0.0.1:9000",
            "file:///etc/passwd",
            "ipfs+http://host/x",
        ] {
            assert!(
                filename_looks_like_url(s),
                "{s} must be refused on a server"
            );
        }
    }

    #[test]
    fn the_shapes_a_substring_scan_missed_are_caught() {
        assert!(filename_looks_like_url(" http://169.254.169.254"));
        assert!(filename_looks_like_url("http:169.254.169.254"));
        assert!(filename_looks_like_url("\thttps://evil.example\n"));
    }

    #[test]
    fn ordinary_scene_content_paths_are_not_url_shaped() {
        for s in [
            "models/scene.glb",
            "a/b://c",
            "://nohost",
            "plain.txt",
            "./nested/thing.json",
            "",
        ] {
            assert!(
                !filename_looks_like_url(s),
                "{s} is scene content and must still be readable"
            );
        }
    }
}

#[cfg(test)]
mod signed_fetch_identity_tests {
    use super::*;

    fn profile(has_connected_web3: Option<bool>) -> UserProfile {
        UserProfile {
            version: 0,
            content: SerializedProfile {
                has_connected_web3,
                ..Default::default()
            },
            base_url: Default::default(),
        }
    }

    #[test]
    fn server_is_not_guest() {
        assert!(!signed_fetch_is_guest(true, None).unwrap());
        assert!(!signed_fetch_is_guest(true, Some(&profile(None))).unwrap());
    }

    #[test]
    fn client_without_identity_errors() {
        assert!(signed_fetch_is_guest(false, None).is_err());
    }

    #[test]
    fn client_is_guest_unless_web3_connected() {
        assert!(signed_fetch_is_guest(false, Some(&profile(None))).unwrap());
        assert!(!signed_fetch_is_guest(false, Some(&profile(Some(true)))).unwrap());
    }

    #[test]
    fn main_realm_hostname_is_bare_host() {
        assert_eq!(
            signed_fetch_realm_hostname(
                "https://realm-provider-ea.decentraland.org/main/about",
                "main"
            ),
            "realm-provider-ea.decentraland.org"
        );
    }

    #[test]
    fn other_realm_hostname_is_host_and_path() {
        assert_eq!(
            signed_fetch_realm_hostname(
                "https://worlds-content-server.decentraland.org/world/robtfm.dcl.eth/about",
                "robtfm.dcl.eth"
            ),
            "worlds-content-server.decentraland.org/world/robtfm.dcl.eth"
        );
        assert_eq!(
            signed_fetch_realm_hostname("http://127.0.0.1:8000/about", "LocalPreview"),
            "127.0.0.1"
        );
    }
}

#[cfg(test)]
mod signed_fetch_body_tests {
    use super::*;
    #[test]
    fn malformed_scene_body_hash_is_rejected() {
        for hash in [
            String::new(),
            "0".repeat(63),
            "0".repeat(65),
            "A".repeat(64),
            format!("{}g", "a".repeat(63)),
            format!("{}é", "a".repeat(62)),
        ] {
            assert!(
                validate_signed_fetch("https://example.org", Some(&hash), false).is_err(),
                "accepted {hash:?}"
            );
        }
    }

    #[test]
    fn ordinary_metadata_distinguishes_an_absent_body_from_an_empty_body() {
        let empty_body = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        for hash in [None, Some(empty_body)] {
            let (_, hash_payload) =
                validate_signed_fetch("https://example.org", hash, false).unwrap();
            let meta = serde_json::to_value(SignedFetchMeta {
                hash_payload,
                ..Default::default()
            })
            .unwrap();
            assert_eq!(meta.get("hashPayload"), hash.map(|s| json!(s)).as_ref());
        }
    }

    #[test]
    fn normalizes_fetch_url_before_signing() {
        let (uri, _) = validate_signed_fetch(
            "https://Example.org/assets/../API/Mixed?Q=Yes#fragment",
            None,
            false,
        )
        .unwrap();
        assert_eq!(uri.path(), "/API/Mixed");
        assert_eq!(uri.query(), Some("Q=Yes"));
        assert_eq!(uri.authority().unwrap().as_str(), "example.org");
    }

    #[test]
    fn rejects_url_credentials_without_disclosing_them() {
        let error = validate_signed_fetch(
            "https://scene-user:scene-password@example.org/",
            None,
            false,
        )
        .unwrap_err();
        assert!(error.contains("credentials"));
        assert!(!error.contains("scene-user"));
        assert!(!error.contains("scene-password"));

        let error = validate_signed_fetch(
            "https://scene-user:scene-password@invalid host/",
            None,
            false,
        )
        .unwrap_err();
        assert!(!error.contains("scene-user"));
        assert!(!error.contains("scene-password"));
    }

    #[test]
    fn signed_fetch_scheme_policy_allows_preview_and_loopback() {
        assert!(validate_signed_fetch("wss://example.org", None, false).is_ok());
        assert!(validate_signed_fetch("http://example.org", None, false).is_err());
        assert!(validate_signed_fetch("http://example.org", None, true).is_ok());
        assert!(validate_signed_fetch("http://localhost", None, false).is_ok());
    }

    #[test]
    fn chooses_environment_from_trusted_base_domain() {
        assert_eq!(signed_fetch_tld("decentraland.org"), "org");
        assert_eq!(signed_fetch_tld("decentraland.zone"), "zone");
        assert_eq!(signed_fetch_tld("decentraland.today"), "today");
        assert_eq!(signed_fetch_tld("custom.example"), "org");
    }
}

#[cfg(test)]
mod kill_portable_tests {
    use super::*;
    use common::structs::{AppConfig, PermissionUsed, PrimaryPlayerRes};
    use dcl_types::SceneId;
    use scene_runner::{
        initialize_scene::{PointerResult, ScenePointers},
        permissions::PermissionManager,
    };

    /// The scene the player stands in asks to kill `portable` by its ENS name. Returns the answer
    /// it gets at once (none while a permission is pending) and whether the portable was stopped.
    pub(super) fn kill_from_the_players_scene(portable: PortableSource) -> (Option<bool>, bool) {
        let mut app = App::new();
        app.add_event::<RpcCallEvent>()
            .add_event::<PermissionUsed>()
            .add_event::<StopPortable>()
            .init_resource::<PermissionManager>()
            .init_resource::<AppConfig>()
            .init_resource::<CurrentRealm>()
            .init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .add_systems(Update, kill_portable);
        let mut pointers = ScenePointers::default();
        pointers.insert(
            IVec2::ZERO,
            PointerResult::Exists {
                hash: "bafyparcel".to_owned(),
                urn: None,
            },
        );
        app.insert_resource(pointers);
        let scene = app
            .world_mut()
            .spawn(RendererSceneContext::new(
                SceneId::DUMMY,
                "bafyparcel".to_owned(),
                String::new(),
                false,
                0,
                String::new(),
                IVec2::ZERO,
                HashSet::from_iter([IVec2::ZERO]),
                vec![],
                Default::default(),
                vec![],
                Entity::PLACEHOLDER,
                0.0,
                false,
                "",
                false,
                false,
            ))
            .id();
        app.world_mut()
            .resource_mut::<LiveScenes>()
            .scenes
            .insert("bafyparcel".to_owned(), scene);
        let ens = portable.ens.clone().unwrap();
        app.world_mut()
            .resource_mut::<PortableScenes>()
            .insert("bafyportable".to_owned(), portable);
        // the middle of parcel (0,0)
        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                GlobalTransform::from_translation(Vec3::new(8.0, 0.0, -8.0)),
            ))
            .id();
        app.insert_resource(PrimaryPlayerRes(player));

        let (response, mut answer) = RpcResultSender::channel();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: "bafyparcel".into(),
            },
            call: RpcCall::KillPortable {
                location: PortableLocation::Ens(ens),
                response,
            },
        });
        app.update();
        let stopped = !app.world().resource::<Events<StopPortable>>().is_empty();
        (answer.try_recv().ok(), stopped)
    }

    pub(super) fn with_ens(ens: &str, source: PortableSource) -> PortableSource {
        PortableSource {
            ens: Some(ens.to_owned()),
            ..source
        }
    }

    /// The movement scene and the engine's other own startup portables outlive a scene's `kill`,
    /// even from the scene the player stands in, which may kill other scenes' portables, and a
    /// launch portable a link names.
    #[test]
    fn a_scene_cannot_kill_the_engines_own_startup_portable() {
        let startup = with_ens(
            "movecontroller.dcl.eth",
            PortableSource::new("startup".to_owned(), None, None, false),
        );
        assert!(startup.is_startup() && startup.is_pinned());
        assert_eq!(kill_from_the_players_scene(startup), (Some(false), false));

        let linked = with_ens(
            "linked.dcl.eth",
            PortableSource {
                kind: PortableKind::Startup { pinned: false },
                ..PortableSource::new("linked".to_owned(), None, None, false)
            },
        );
        assert_ne!(kill_from_the_players_scene(linked).0, Some(false));

        // another scene's portable goes on to the permission check rather than a refusal
        let spawned = with_ens(
            "spawned.dcl.eth",
            PortableSource::new(
                "spawned".to_owned(),
                Some("bafyother".to_owned()),
                None,
                false,
            ),
        );
        assert_ne!(kill_from_the_players_scene(spawned).0, Some(false));
    }
}

#[cfg(test)]
mod startup_scene_tests {
    use super::*;
    use bevy::{
        asset::io::memory::MemoryAssetReader, platform::time::Instant, time::TimeUpdateStrategy,
    };
    use ipfs::IpfsResource;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::atomic::{AtomicU32, Ordering},
        time::Duration,
    };

    /// How a worlds server's `/about` answers.
    #[derive(Clone, Copy)]
    enum About {
        /// 503 the first `n` times, then one scene.
        FailsFirst(u32),
        /// Never: the connection stays open with no response.
        Hangs,
    }

    /// What a worlds server was asked: its `/about`, the scene's entity, and preview sockets.
    #[derive(Default)]
    struct Requests {
        about: AtomicU32,
        entity: AtomicU32,
        sockets: AtomicU32,
    }

    /// The world the global portables flag lists on [`worlds_server`], which also serves the flag.
    const FLAGGED_WORLD: &str = "globalpx.dcl.eth";

    /// A worlds server on loopback, which serves its scene's content too and has no entity for
    /// it, and is a feature flags service whose global portables flag lists [`FLAGGED_WORLD`].
    /// Its `/about` and the world's answer alike. Returns its url and what it was asked.
    fn worlds_server(about: About) -> (String, Arc<Requests>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Requests::default());
        let asked = requests.clone();
        let content = format!("{url}/contents/");
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                if request[..read].starts_with(b"GET /contents/bafymovement ") {
                    asked.entity.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    );
                    continue;
                }
                let get =
                    |path: &str| request[..read].starts_with(format!("GET {path} ").as_bytes());
                if get("/explorer.json") {
                    let flags = format!(
                        r#"{{"flags":{{"explorer-{GLOBAL_PORTABLES_FLAG}":true}},"variants":{{"explorer-{GLOBAL_PORTABLES_FLAG}":{{"name":"{GLOBAL_PORTABLES_VARIANT}","enabled":true,"payload":{{"type":"csv","value":"{FLAGGED_WORLD}"}}}}}}}}"#
                    );
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{flags}",
                            flags.len()
                        )
                        .as_bytes(),
                    );
                    continue;
                }
                if !get("/about") && !get(&format!("/world/{FLAGGED_WORLD}/about")) {
                    // a preview socket's upgrade, refused
                    asked.sockets.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    );
                    continue;
                }
                let n = asked.about.fetch_add(1, Ordering::SeqCst);
                let reply = match about {
                    About::Hangs => {
                        held.push(stream);
                        continue;
                    }
                    About::FailsFirst(failures) if n < failures => {
                        "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            .to_owned()
                    }
                    About::FailsFirst(_) => {
                        let about = format!(
                            r#"{{"configurations":{{"scenesUrn":["urn:decentraland:entity:bafymovement?=&baseUrl={content}"]}}}}"#
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{about}",
                            about.len()
                        )
                    }
                };
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (url, requests)
    }

    /// How many times a startup portable's content fails to load before it loads, and the loads
    /// started.
    #[derive(Resource)]
    struct ContentLoads {
        failures: u32,
        started: u32,
    }

    /// Stands in for the scene lifecycle: it spawns an entity for each portable that has none and
    /// reads its entity from its server, as the scene loader does, its content failing to load the
    /// first `failures` times and loaded at once after (a loaded scene has no `SceneLoading`), and
    /// despawns a scene no longer a portable.
    fn scene_lifecycle(
        mut commands: Commands,
        portables: Res<PortableScenes>,
        scenes: Query<(Entity, &SceneHash)>,
        mut loads: ResMut<ContentLoads>,
        ipfas: IpfsAssetServer,
    ) {
        for (entity, hash) in &scenes {
            if !portables.contains_key(&hash.0) {
                commands.entity(entity).despawn();
            }
        }
        for (hash, source) in portables.iter() {
            if scenes.iter().any(|(_, scene)| &scene.0 == hash) {
                continue;
            }
            // the loader registers the scene's server under its hash, then reads its entity; read
            // here before the frame ends, so a test counts the requests with no wait
            let _ = ipfas.load_urn::<EntityDefinition>(&source.pid);
            let ipfs = ipfas.ipfs().clone();
            let entity =
                PathBuf::from(&IpfsPath::new_from_urn::<EntityDefinition>(&source.pid).unwrap());
            bevy::tasks::block_on(IoTaskPool::get().spawn_compat(async move {
                let _ = ipfs.read(&entity).await;
            }));
            let mut scene = commands.spawn(SceneHash(hash.clone()));
            if loads.started < loads.failures {
                scene.insert(SceneLoading::Failed);
            }
            loads.started += 1;
        }
    }

    /// An app that runs `process_startup_scenes` on `source`, 100 ms of real time a frame (so its
    /// lookups have 600 frames to complete), its content failing to load the first
    /// `content_failures` times.
    fn startup_app(source: String, content_failures: u32, preview: bool) -> App {
        let ipfs = IpfsIo::new(
            false,
            Box::new(MemoryAssetReader { root: default() }),
            None,
            default(),
            1,
            tokio::sync::mpsc::unbounded_channel().0,
        );
        ipfs.set_realm_about(ServerAbout::default());
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<EntityDefinition>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                100,
            )))
            .insert_resource(IpfsResource {
                inner: Arc::new(ipfs),
            })
            .init_resource::<PortableScenes>()
            .add_event::<PreviewCommand>()
            .insert_resource(StartupScenes {
                scenes: vec![StartupScene {
                    lookup_timeout: Some(Duration::from_secs(60)),
                    ..StartupScene::new(source, false, preview)
                }],
            })
            .insert_resource(ContentLoads {
                failures: content_failures,
                started: 0,
            })
            .add_systems(Update, (process_startup_scenes, scene_lifecycle).chain());
        app
    }

    /// Runs `app` until the scene is loaded or given up (or 20 s have passed), and 50 frames more.
    fn settle(app: &mut App) {
        let settled = |app: &mut App| {
            let scene = &app.world().resource::<StartupScenes>().scenes[0];
            let (failed, hash) = (scene.failed(), scene.hash.clone());
            failed
                || hash.is_some_and(|hash| {
                    app.world_mut()
                        .query::<(&SceneHash, Option<&SceneLoading>)>()
                        .iter(app.world())
                        .any(|(scene, loading)| {
                            scene.0 == hash && !matches!(loading, Some(SceneLoading::Failed))
                        })
                })
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !settled(app) && Instant::now() < deadline {
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
        // nothing more is asked once the scene is settled
        for _ in 0..50 {
            app.update();
        }
    }

    /// The scene's hash, whether it was given up, the portables and the content loads started.
    fn outcome(app: &App) -> (Option<String>, bool, Vec<String>, u32) {
        let scene = &app.world().resource::<StartupScenes>().scenes[0];
        let portables = app.world().resource::<PortableScenes>();
        (
            scene.hash.clone(),
            scene.failed(),
            ["bafymovement"]
                .into_iter()
                .filter(|hash| portables.contains_key(hash))
                .map(str::to_owned)
                .collect(),
            app.world().resource::<ContentLoads>().started,
        )
    }

    fn load(source: String, content_failures: u32) -> (Option<String>, bool, Vec<String>, u32) {
        let mut app = startup_app(source, content_failures, false);
        settle(&mut app);
        outcome(&app)
    }

    /// The outcome of a scene loaded after `content_loads` loads.
    fn loaded(content_loads: u32) -> (Option<String>, bool, Vec<String>, u32) {
        (
            Some("bafymovement".to_owned()),
            false,
            vec!["bafymovement".to_owned()],
            content_loads,
        )
    }

    /// The engine pins only its own startup scenes: a portable a link or `--portables` names
    /// (`?portables=`) loads as the player's, listed and stoppable.
    #[test]
    fn only_the_engines_own_startup_scene_is_pinned() {
        let pinned = |engine_picked: bool| {
            let (url, _) = worlds_server(About::FailsFirst(0));
            let mut app = startup_app(url, 0, false);
            app.world_mut().resource_mut::<StartupScenes>().scenes[0].pinned = engine_picked;
            settle(&mut app);
            app.world()
                .resource::<PortableScenes>()
                .get("bafymovement")
                .map(|source| (source.is_startup(), source.is_pinned()))
        };
        assert_eq!(pinned(true), Some((true, true)));
        assert_eq!(pinned(false), Some((true, false)));
    }

    /// A world the global portables flag lists is the engine's pick: the flag, read from its
    /// service, adds it, and it loads pinned, out of the player's list and refused to a scene's
    /// kill, with the lookup limit and retries of the other startup portables. When the link chose
    /// the services that resolve the flag and its worlds, it is added as the player's.
    #[test]
    fn a_flagged_global_portable_is_pinned_unless_the_link_chose_the_services() {
        use super::kill_portable_tests::{kill_from_the_players_scene, with_ens};
        use common::base_domain::Service;

        let (url, requests) = worlds_server(About::FailsFirst(1));
        // the only test in this binary that resolves the services
        common::base_domain::set_services([
            (Service::FeatureFlags, url.as_str()),
            (Service::WorldsServer, url.as_str()),
        ])
        .unwrap();
        let flagged_app = |pinned: bool| {
            let mut app = startup_app(String::new(), 0, false);
            app.world_mut()
                .resource_mut::<StartupScenes>()
                .scenes
                .clear();
            app.insert_resource(common::structs::AppConfig::default())
                .add_plugins(common::feature_flags::FeatureFlagsPlugin::default())
                .add_systems(
                    Update,
                    add_flagged_portables(pinned).before(process_startup_scenes),
                );
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.world().resource::<StartupScenes>().scenes.is_empty()
                && Instant::now() < deadline
            {
                app.update();
                std::thread::sleep(Duration::from_millis(5));
            }
            app
        };

        let mut app = flagged_app(true);
        let mut scenes = app.world_mut().resource_mut::<StartupScenes>();
        let scene = &mut scenes.scenes[0];
        assert_eq!(
            (scene.source.as_str(), scene.pinned, scene.flagged),
            (FLAGGED_WORLD, true, true)
        );
        assert_eq!(
            scene.lookup_timeout,
            StartupScene::new(String::new(), false, false).lookup_timeout
        );
        scene.lookup_timeout = Some(Duration::from_secs(60));
        drop(scenes);
        settle(&mut app);
        assert_eq!(requests.about.load(Ordering::SeqCst), 2);
        let source = app
            .world_mut()
            .resource_mut::<PortableScenes>()
            .remove("bafymovement")
            .unwrap();
        assert_eq!(
            (
                source.is_startup(),
                scene_runner::portables::is_listed(&source, false)
            ),
            (true, false)
        );
        assert_eq!(
            kill_from_the_players_scene(with_ens(FLAGGED_WORLD, source)),
            (Some(false), false)
        );

        let app = flagged_app(false);
        let scene = &app.world().resource::<StartupScenes>().scenes[0];
        assert_eq!(
            (scene.source.as_str(), scene.pinned, scene.flagged),
            (FLAGGED_WORLD, false, true)
        );
    }

    /// A worlds server that fails at start does not cost the session its movement scene.
    #[test]
    fn a_startup_scene_that_fails_to_resolve_is_tried_again() {
        let (url, requests) = worlds_server(About::FailsFirst(2));
        assert_eq!(load(url, 0), loaded(1));
        assert_eq!(requests.about.load(Ordering::SeqCst), 3);
    }

    /// One that keeps failing is given up after three attempts.
    #[test]
    fn a_startup_scene_is_given_up_after_three_attempts() {
        let (url, requests) = worlds_server(About::FailsFirst(u32::MAX));
        assert_eq!(load(url, 0), (None, true, vec![], 0));
        assert_eq!(
            requests.about.load(Ordering::SeqCst),
            STARTUP_SCENE_ATTEMPTS
        );
    }

    /// One that takes the lookup and never answers is given up too, rather than holding the scene,
    /// and the world behind it, for the session.
    #[test]
    fn a_startup_scene_whose_server_never_answers_is_given_up() {
        let (url, _) = worlds_server(About::Hangs);
        let mut app = startup_app(url, 0, false);
        app.world_mut().resource_mut::<StartupScenes>().scenes[0].lookup_timeout =
            Some(Duration::from_secs(1));
        settle(&mut app);
        assert_eq!(outcome(&app), (None, true, vec![], 0));
    }

    /// Nor does a content server that fails at start: the scene is resolved and loaded again.
    #[test]
    fn a_startup_scene_whose_content_fails_to_load_is_tried_again() {
        let (url, requests) = worlds_server(About::FailsFirst(0));
        assert_eq!(load(url, 2), loaded(3));
        assert_eq!(requests.about.load(Ordering::SeqCst), 3);
    }

    /// A retry asks the content server again, rather than taking the failure its last attempt
    /// left in memory for an answer.
    #[test]
    fn a_startup_scene_tried_again_asks_its_content_server_again() {
        let (url, requests) = worlds_server(About::FailsFirst(0));
        assert_eq!(load(url, 1), loaded(2));
        assert_eq!(requests.entity.load(Ordering::SeqCst), 2);
    }

    /// So does the first attempt after a preview reload, which starts the attempts over.
    #[test]
    fn a_startup_scene_reloaded_by_its_preview_asks_its_content_server_again() {
        let (url, requests) = worlds_server(About::FailsFirst(0));
        let mut app = startup_app(url, 0, true);
        settle(&mut app);
        assert_eq!(requests.entity.load(Ordering::SeqCst), 1);
        // the preview server's reload: the scene is resolved again, then its entity goes, to be
        // loaded again (`handle_preview_command`)
        let scene = &app.world().resource::<StartupScenes>().scenes[0];
        let hash = scene.hash.clone().unwrap();
        scene
            .hot_reload
            .as_ref()
            .unwrap()
            .send(PreviewCommand::ReloadScene { hash })
            .unwrap();
        app.update();
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.world().resource::<StartupScenes>().scenes[0]
            .hash
            .is_none()
            && Instant::now() < deadline
        {
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
        let entity = app
            .world_mut()
            .query_filtered::<Entity, With<SceneHash>>()
            .single(app.world())
            .unwrap();
        app.world_mut().despawn(entity);
        settle(&mut app);
        assert_eq!(outcome(&app), loaded(2));
        assert_eq!(requests.entity.load(Ordering::SeqCst), 2);
    }

    /// A startup scene read from a local export is named by its realm, not by the export's path.
    #[test]
    fn a_local_startup_scene_is_named_by_its_realm() {
        let realm = std::env::temp_dir()
            .join(format!("startup_realm_{}", std::process::id()))
            .join("MovementScene");
        std::fs::create_dir_all(&realm).unwrap();
        std::fs::write(
            realm.join("about"),
            r#"{"configurations":{"scenesUrn":["urn:decentraland:entity:bafymovement?=&baseUrl=../"]}}"#,
        )
        .unwrap();
        let mut app = startup_app(realm.to_string_lossy().into_owned(), 0, false);
        settle(&mut app);
        std::fs::remove_dir_all(realm.parent().unwrap()).unwrap();
        let portables = app.world().resource::<PortableScenes>();
        assert_eq!(
            portables
                .get("bafymovement")
                .and_then(|source| source.ens.as_deref()),
            Some("MovementScene")
        );
    }

    /// The ui scene, a super-user scene (the HUD's bridge scene), has one lookup with no limit: a
    /// slow server delays the HUD rather than losing it until a reload.
    #[test]
    fn a_super_user_startup_scene_waits_for_its_one_lookup() {
        let super_user = |url: String| {
            let mut app = startup_app(url.clone(), 0, false);
            app.world_mut().resource_mut::<StartupScenes>().scenes[0] =
                StartupScene::new(url, true, false);
            app
        };
        let (url, requests) = worlds_server(About::Hangs);
        let mut app = super_user(url);
        // 25 s by the engine's clock: past three 5 s lookups and their pauses
        for _ in 0..250 {
            app.update();
            std::thread::sleep(Duration::from_millis(2));
        }
        let scene = &app.world().resource::<StartupScenes>().scenes[0];
        // still on its first lookup, not given up
        assert_eq!(
            (
                matches!(scene.attempt, StartupAttempt::Resolving { n: 1, .. }),
                scene.failed(),
                requests.about.load(Ordering::SeqCst)
            ),
            (true, false, 1)
        );

        // nor is one that fails tried again
        let (url, requests) = worlds_server(About::FailsFirst(1));
        let mut app = super_user(url);
        settle(&mut app);
        assert_eq!(outcome(&app), (None, true, vec![], 0));
        assert_eq!(requests.about.load(Ordering::SeqCst), 1);
    }

    /// Content that keeps failing is given up after three attempts, and leaves the portables.
    #[test]
    fn a_startup_scene_whose_content_keeps_failing_is_given_up_after_three_attempts() {
        let (url, requests) = worlds_server(About::FailsFirst(0));
        assert_eq!(
            load(url, u32::MAX),
            (None, true, vec![], STARTUP_SCENE_ATTEMPTS)
        );
        assert_eq!(
            requests.about.load(Ordering::SeqCst),
            STARTUP_SCENE_ATTEMPTS
        );
    }

    /// A loaded scene is no longer watched: nothing about it is asked or tried again.
    #[test]
    fn a_loaded_startup_scene_is_left_alone() {
        let (url, requests) = worlds_server(About::FailsFirst(0));
        let mut app = startup_app(url, 0, false);
        settle(&mut app);
        assert!(matches!(
            app.world().resource::<StartupScenes>().scenes[0].attempt,
            StartupAttempt::Done
        ));
        // a load state the system would act on while it watched the scene
        let scene = app
            .world_mut()
            .query_filtered::<Entity, With<SceneHash>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(scene)
            .insert(SceneLoading::Failed);
        for _ in 0..50 {
            app.update();
        }
        assert_eq!(outcome(&app), loaded(1));
        assert_eq!(requests.about.load(Ordering::SeqCst), 1);
    }

    /// A previewed startup scene opens one preview socket, however many times it is resolved.
    #[test]
    fn a_previewed_startup_scene_resolved_again_keeps_its_preview_socket() {
        let (url, requests) = worlds_server(About::FailsFirst(0));
        let mut app = startup_app(url, 1, true);
        settle(&mut app);
        assert_eq!(outcome(&app), loaded(2));
        // each socket opens on a task of its own: give a second one the time to arrive
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && requests.sockets.load(Ordering::SeqCst) < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(requests.sockets.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod flagged_portables_tests {
    use super::*;

    #[test]
    fn keeps_the_world_names_of_the_first_row() {
        assert_eq!(portable_names("globalpx.dcl.eth"), ["globalpx.dcl.eth"]);
        assert_eq!(
            portable_names(" GlobalPX.dcl.eth , other.eth\nnext-row.dcl.eth"),
            ["globalpx.dcl.eth", "other.eth"]
        );
    }

    #[test]
    fn drops_urls_and_empty_cells() {
        assert!(portable_names("https://example.com/world.dcl.eth,,  ,x..eth,plain").is_empty());
    }

    #[test]
    fn lists_nothing_while_the_flag_is_off() {
        let mut app = App::new();
        app.insert_resource(common::structs::AppConfig::default())
            .add_plugins(common::feature_flags::FeatureFlagsPlugin {
                overrides: Some("-*".to_owned()),
            });
        app.update();
        let flags = app.world().resource::<FeatureFlags>();
        assert_ne!(flags.source(), FlagsSource::Pending);
        assert!(flagged_portables(flags).is_empty());
    }
}
