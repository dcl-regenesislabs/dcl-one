#![forbid(unsafe_code)]

pub mod agent_commands;
mod bounds;
pub mod explorer_ui;
mod home;
mod hud_streams;
mod item_purchase;
mod map_pins;
pub mod portables;
#[cfg(not(target_arch = "wasm32"))]
mod scene_credits;
pub mod scene_storage;
#[cfg(not(target_arch = "wasm32"))]
mod signed_service;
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
    runtime_analytics::LoadingEvent,
    sets::SceneSets,
    structs::{
        server_mode, AvatarDynamicState, CurrentRealm, EngineMovementControl, Landing,
        PermissionType, PlayerAddress, PlayerBounds, PlayerTeleported, PreviewCommand, PreviewMode,
        PrimaryCamera, PrimaryUser, SceneMeta, StartupScene, StartupScenes, ZOrder,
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
        LiveScenes, PortableKind, PortableScenes, PortableSource, SceneLoading, SuperUserScene,
        PARCEL_SIZE,
    },
    permissions::Permission,
    realm_base_url_and_name,
    renderer_context::RendererSceneContext,
    update_world::{
        gltf_container::{GltfDefinition, GltfProcessed},
        material::texture_image_settings,
    },
    ContainingScene, OutOfWorld, SceneEntity,
};
use serde::Serialize;
use serde_json::{json, Value};
use system_bridge::SystemApi;
use teleport::handle_out_of_world;
use ui_core::button::DuiButton;
use user_input::avatar_movement::{
    ActivePlayerComponent, AvatarMovement, AvatarMovementInfo, PlacedByScene, MAX_SCENE_SPEED,
};
use wallet::{browser_auth::remote_send_async, sign_request, Wallet};

pub struct RestrictedActionsPlugin;

impl Plugin for RestrictedActionsPlugin {
    fn build(&self, app: &mut App) {
        // In the pass that received them, not after the loop: natively the loop ends in the
        // sleep to the frame deadline. The publish is registered here too, chained after the
        // send, so a scene's messages leave in that pass; comms also runs it in `Update` for
        // messages queued outside the loop.
        app.world_mut()
            .resource_mut::<scene_runner::SceneLoopSchedule>()
            .add_systems(
                (send_scene_messages, comms::publish_outgoing_messages)
                    .chain()
                    .in_set(common::sets::SceneLoopSets::Lifecycle),
            );
        app.add_event::<RpcCallEvent>();
        app.add_event::<LoadingEvent>();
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
        app.add_plugins(bounds::BoundsPlugin);
        app.add_plugins(SceneCreditsPlugin);
        app.add_plugins(scene_storage::SceneStoragePlugin);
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

/// Horizontal travel, in metres, below which a timed move keeps the avatar's facing.
const MIN_FACED_TRAVEL: f32 = 1e-3;

/// The kind of active player move, each with its own completion and cancellation semantics.
enum PlayerMoveKind {
    /// Physics-suppressed linear interpolation from `from` to `target` over `duration` seconds.
    /// The avatar faces its travel for the move and turns to `arrival_rotation` when it arrives.
    /// `velocity` is what the move reports while it runs: its travel over its duration, each of
    /// the horizontal and the vertical part at most `MAX_SCENE_SPEED`.
    Interpolate {
        from: Vec3,
        duration: f32,
        velocity: Vec3,
        arrival_rotation: Option<Quat>,
    },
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

/// A timed move ends, however it does: it gives avatar physics back and takes away the velocity
/// it wrote, so nothing reads the move's speed at the place the avatar stopped.
fn release_timed_move(
    dynamics: &mut AvatarDynamicState,
    movement_control: &mut EngineMovementControl,
) {
    movement_control
        .suppress_avatar_physics
        .remove("player_move");
    dynamics.velocity = Vec3::ZERO;
}

/// Whether a reload holds the player where they stand ([`Landing::Stay`]): a move is applied at once
/// and a walk is refused until they land.
fn held_by_reload(out_of_world: Option<&OutOfWorld>) -> bool {
    out_of_world.is_some_and(|out_of_world| matches!(out_of_world.landing, Landing::Stay(_)))
}

fn cancel_active_move(
    commands: &mut Commands,
    entity: Entity,
    active: &ActivePlayerMove,
    dynamics: &mut AvatarDynamicState,
    movement_control: &mut EngineMovementControl,
    movement_info: &mut AvatarMovementInfo,
) {
    active.response.send(false);
    if matches!(active.kind, PlayerMoveKind::Interpolate { .. }) {
        release_timed_move(dynamics, movement_control);
        // the move left the player wherever it had got to
        commands.entity(entity).try_insert(PlacedByScene);
    }
    movement_info.0.walk_target = None;
    movement_info.0.walk_threshold = None;
    commands.entity(entity).remove::<ActivePlayerMove>();
}

/// The world point a scene's move or walk asks for: its target, in the scene's own coordinates,
/// over the scene's base parcel, and never under the ground.
fn scene_move_target(pending: &PendingPlayerMove, base: IVec2) -> Vec3 {
    let base_offset = (base * IVec2::new(1, -1)).as_vec2().extend(0.0).xzy() * PARCEL_SIZE;
    let raw_target = match pending {
        PendingPlayerMove::Move { target, .. } | PendingPlayerMove::Walk { target, .. } => *target,
    };
    let target = raw_target + base_offset;
    target.with_y(target.y.max(0.0))
}

/// Whether a run held to its parcels (`--bounds`) lets a move or walk end at `target`, so a scene
/// larger than them cannot move the player off them: a parcel lookup. The walls stand outside them,
/// so a move that ends on one touches none, and a walk to a part of an estate walled off from the
/// player's stalls at the wall, as any walk into a wall does. A timed move needs no more: while it
/// runs it writes only held positions (`bounded_step`), so wherever it ends or is cut short the
/// player is on the set. No move goes outside the walls' height: under their bottom, or above
/// `PlayerBounds::MOVE_CEILING`, from where a falling body could clear them (nor to a height that is
/// not a number).
fn bounds_allow(bounds: &PlayerBounds, target: Vec3) -> bool {
    (PlayerBounds::WALL_BOTTOM..=PlayerBounds::MOVE_CEILING).contains(&target.y)
        && bounds.holds_point(target)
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
            Option<&mut OutOfWorld>,
        ),
        With<PrimaryUser>,
    >,
    containing_scene: ContainingScene,
    mut perms: Permission<PendingPlayerMove>,
    mut movement_control: ResMut<EngineMovementControl>,
    mut movement_info: ResMut<AvatarMovementInfo>,
    mut teleport_events: EventWriter<PlayerTeleported>,
    time: Res<Time>,
    bounds: Option<Res<PlayerBounds>>,
) {
    // Engine dispatch clock, matching RendererSceneContext::last_sent. Constant
    // within a frame, so a same-frame scene dispatch compares equal (and is treated
    // as stale by the strict `>` acceptance test in apply_movement).
    let now = time.elapsed_secs_f64();
    let Ok((player_entity, ..)) = player.single() else {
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
                // Console-sourced: target is already in world space, bypass all checks but a
                // run's bounds (`--bounds`), which hold the player whoever moves it
                let raw_target = match &pending {
                    PendingPlayerMove::Move { target, .. }
                    | PendingPlayerMove::Walk { target, .. } => *target,
                };
                let world_target = raw_target.with_y(raw_target.y.max(0.0));
                if let Some(bounds) = bounds.as_deref() {
                    if !bounds_allow(bounds, world_target) {
                        warn!(
                            "player move request from the engine: {}",
                            PlayerBounds::HELD
                        );
                        pending.send_fail();
                        continue;
                    }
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
            Some(scene_ent) => {
                if !containing_scene.get(player_entity).contains(&scene_ent) {
                    warn!(
                        "player move request from {:?}: player not in scene",
                        scene_ent
                    );
                    pending.send_fail();
                    continue;
                }
                // a move off the bounds is refused before the player is asked to allow it, as a
                // teleport or a realm change is: the only bounds check on this path, so a scene
                // that can't be found is refused too. Its target and the bounds can't change while
                // the prompt is open
                if let Some(bounds) = bounds.as_deref() {
                    let held = scenes.get(scene_ent).is_ok_and(|scene| {
                        bounds_allow(bounds, scene_move_target(&pending, scene.base))
                    });
                    if !held {
                        warn!(
                            "player move request from {scene_ent:?}: {}",
                            PlayerBounds::HELD
                        );
                        pending.send_fail();
                        continue;
                    }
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

        // Compute world-space target and validate bounds before doing anything else.
        // An invalid request must not cancel the currently active move.
        let world_target = scene_move_target(&pending, scene.base);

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
            Option<&mut OutOfWorld>,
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
    let (_, mut player_transform, mut dynamics, maybe_active, maybe_out_of_world) =
        player.single_mut().unwrap();
    let held = held_by_reload(maybe_out_of_world.as_deref());
    let pending = match pending {
        PendingPlayerMove::Walk { response, .. } if held => {
            response.send(false);
            return;
        }
        pending => pending,
    };
    if let Some(active) = maybe_active {
        cancel_active_move(
            commands,
            player_entity,
            active,
            &mut dynamics,
            movement_control,
            movement_info,
        );
    }

    if let Some(mut out_of_world) = maybe_out_of_world.filter(|_| held) {
        out_of_world.landing = Landing::Stay(world_target);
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
            let duration = duration.filter(|_| !held);
            // The facing the request asks for: applied at once by a teleport, on arrival by a
            // timed move.
            let requested_rotation = looking_at.map(|looking_at| {
                Transform::IDENTITY
                    .looking_at((looking_at - target) * Vec3::new(1.0, 0.0, 1.0), Vec3::Y)
                    .rotation
            });

            if let Some(d) = duration {
                let d = d.max(f32::EPSILON);
                let from = player_transform.translation;
                debug!("player interpolation start: {from} -> {world_target} over {d}s");
                movement_control
                    .suppress_avatar_physics
                    .insert("player_move");
                // A move with no horizontal travel has no direction to face.
                let travel = (world_target - from) * Vec3::new(1.0, 0.0, 1.0);
                if travel.length_squared() > MIN_FACED_TRAVEL * MIN_FACED_TRAVEL {
                    player_transform.look_to(travel, Vec3::Y);
                }
                // A move faster than a scene's own velocity may move the player still arrives on
                // time, and reports that cap. The speed is capped before it scales the direction,
                // so the shortest duration cannot overflow it.
                let rise = ((world_target.y - from.y) / d).clamp(-MAX_SCENE_SPEED, MAX_SCENE_SPEED);
                let velocity = travel.normalize_or_zero()
                    * (travel.length() / d).min(MAX_SCENE_SPEED)
                    + Vec3::Y * rise;
                // `update_player_move` reports the move's own velocity from its first step.
                dynamics.velocity = Vec3::ZERO;
                commands.entity(player_entity).try_insert(ActivePlayerMove {
                    target: world_target,
                    elapsed: 0.0,
                    response: response.unwrap(),
                    kind: PlayerMoveKind::Interpolate {
                        from,
                        duration: d,
                        velocity,
                        arrival_rotation: requested_rotation,
                    },
                });
            } else {
                player_transform.translation = world_target;
                commands.entity(player_entity).try_insert(PlacedByScene);
                debug!("player teleported to {world_target}");
                // Instant reposition → announce as a Pulse teleport so peers snap rather than lerp.
                teleport_events.write(PlayerTeleported {
                    position: world_target,
                });
                if let Some(r) = response {
                    r.send(true);
                }

                if let Some(rotation) = requested_rotation {
                    dynamics.velocity =
                        rotation * player_transform.rotation.inverse() * dynamics.velocity;
                    player_transform.rotation = rotation;
                }
                // Hold the placement against the scene-driven movement pipeline: ignore any
                // AvatarMovement initiated up to now, giving the controller scene time to read
                // the new transform. Its velocity was for where the player was, and an imposed
                // facing is held until the scene echoes it back. Without this, the next
                // apply_movement re-applies the scene's stale orientation and the avatar
                // snaps back (e.g. a keeper placed facing the kicker).
                movement_control.accept_movement_after = now;
            }

            if let Some(camera_rotation) = camera_rotation {
                // from the move's own origin: a scene's is checked again in `move_camera`
                commands.send_event(RpcCallEvent {
                    origin,
                    call: RpcCall::MoveCamera {
                        facing: camera_rotation,
                    },
                });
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
/// console command, scene-change spawns, and reloads of the player's scene: `/reload`,
/// `/clear_store`, the editor's and the preview server's hot-reload); durationless
/// `move_player_to` announces itself directly in `apply_player_move`.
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

/// Where a timed move from `from` to `target` puts the player at `t` in a run held to its parcels
/// (`--bounds`), or None to leave the player where it is. The move's target was checked
/// (`bounds_allow`); each position it writes is held too, whatever the f32 rounding: interpolated so
/// an axis that doesn't change stays exact, ending on the target itself, and a position off the set
/// is not written (the player waits on the last held one), so a move cut short at any tick leaves
/// the player on the set.
fn bounded_step(bounds: &PlayerBounds, from: Vec3, target: Vec3, t: f32) -> Option<Vec3> {
    let at = if t >= 1.0 {
        target
    } else {
        from + (target - from) * t
    };
    bounds.holds_point(at).then_some(at)
}

pub fn update_player_move(
    mut commands: Commands,
    mut player: Query<
        (
            Entity,
            &mut Transform,
            &mut AvatarDynamicState,
            &mut ActivePlayerMove,
            Ref<ActivePlayerComponent<AvatarMovement>>,
            Option<&OutOfWorld>,
        ),
        With<PrimaryUser>,
    >,
    time: Res<Time>,
    mut movement_control: ResMut<EngineMovementControl>,
    mut movement_info: ResMut<AvatarMovementInfo>,
    bounds: Option<Res<PlayerBounds>>,
) {
    let Ok((entity, mut transform, mut dynamics, mut active, movement, out_of_world)) =
        player.single_mut()
    else {
        movement_info.0.walk_target = None;
        movement_info.0.walk_threshold = None;
        return;
    };

    if held_by_reload(out_of_world) {
        cancel_active_move(
            &mut commands,
            entity,
            &active,
            &mut dynamics,
            &mut movement_control,
            &mut movement_info,
        );
        return;
    }

    active.elapsed += time.delta_secs();

    match &active.kind {
        PlayerMoveKind::Interpolate {
            from,
            duration,
            velocity,
            arrival_rotation,
        } => {
            // Cancel if the scene movement controller asserts a new non-zero x/z velocity or jump.
            // Skip the first tick (elapsed just became > 0) to avoid cancelling immediately.
            if active.elapsed > time.delta_secs() && movement.is_changed() {
                let v = movement.component.velocity;
                if v.x != 0.0 || v.z != 0.0 || v.y.abs() > 2.0 {
                    debug!("player interpolation cancelled by scene movement controller: {v}");
                    active.response.send(false);
                    release_timed_move(&mut dynamics, &mut movement_control);
                    // the move left the player wherever it had got to
                    commands
                        .entity(entity)
                        .try_insert(PlacedByScene)
                        .remove::<ActivePlayerMove>();
                    return;
                }
            }

            let t = (active.elapsed / duration).min(1.0);
            match bounds.as_deref() {
                None => transform.translation = from.lerp(active.target, t),
                Some(bounds) => match bounded_step(bounds, *from, active.target, t) {
                    Some(at) => transform.translation = at,
                    // the target itself can't be written: the move fails where the player
                    // stands, rather than report an arrival it never made. A guard: a target
                    // that passed `bounds_allow` is always written
                    None if t >= 1.0 => {
                        active.response.send(false);
                        release_timed_move(&mut dynamics, &mut movement_control);
                        commands
                            .entity(entity)
                            .try_insert(PlacedByScene)
                            .remove::<ActivePlayerMove>();
                        return;
                    }
                    None => {}
                },
            }

            if t >= 1.0 {
                debug!("player interpolation complete");
                active.response.send(true);
                release_timed_move(&mut dynamics, &mut movement_control);
                if let Some(rotation) = arrival_rotation {
                    transform.rotation = *rotation;
                }
                // Hold the facing the move leaves against the controller's ticks sent before
                // now, as a teleport's facing is held: one of them may predate the move.
                movement_control.accept_movement_after = time.elapsed_secs_f64();
                commands
                    .entity(entity)
                    .try_insert(PlacedByScene)
                    .remove::<ActivePlayerMove>();
            } else {
                // The suppression leaves the avatar's velocity to this move: its horizontal
                // travel, which is what other clients are sent. A rise is no jump, so it adds
                // nothing there.
                dynamics.velocity = *velocity * Vec3::new(1.0, 0.0, 1.0);
                // The controller scene is told the velocity applied, the rise included, with no
                // requested velocity beside it: it animates the move and publishes none of it.
                movement_info.0.actual_velocity = Some(
                    dcl_component::proto_components::common::Vector3::world_vec_from_vec3(velocity),
                );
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

/// Turns the player camera as a `MoveCamera` asks: from a scene the player stands in, or from the
/// engine (the console's `/move_player_to --camera-target`).
pub fn move_camera(
    mut events: EventReader<RpcCallEvent>,
    mut camera: Query<&mut PrimaryCamera>,
    player: Query<(&Transform, Entity), With<PrimaryUser>>,
    containing_scene: ContainingScene,
) {
    for (origin, facing) in events.read().filter_map(|ev| match &ev.call {
        RpcCall::MoveCamera { facing } => Some((&ev.origin, facing)),
        _ => None,
    }) {
        if let Some(root) = origin.scene() {
            if !player
                .single()
                .ok()
                .is_some_and(|(_, e)| containing_scene.get(e).contains(&root))
            {
                warn!("invalid camera move request from non-containing scene");
                warn!("request from {root:?}");
                warn!(
                    "containing scenes {:?}",
                    player.single().map(|(_, p)| containing_scene.get(p))
                );
                continue;
            }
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
    bounds: Option<Res<PlayerBounds>>,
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
        // a run held to its parcels (`--bounds`) stays in its realm, whoever asks (the HUD's bridge
        // scene too); the realm change itself refuses any other origin (ipfs)
        if bounds.is_some() {
            response.send(Err(PlayerBounds::HELD.to_owned()));
            continue;
        }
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

    let config = about.configurations.unwrap_or_default();
    let realm_name = config.realm_name;
    let urn = config
        .scenes_urn
        .and_then(|scenes| scenes.first().cloned())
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

    Ok((
        hash,
        PortableSource {
            realm_name,
            ..PortableSource::new(file_urn, parent_scene, None, super_user)
        },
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

    let realm_name = config.realm_name;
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
        PortableSource {
            realm_name,
            ..PortableSource::new(pid, parent_scene, None, super_user)
        },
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
        // or if some other scene spawned it (or it is a smart wearable) and the player
        // is currently within the requesting scene's bounds. startup / system portables
        // are never killable by scenes.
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
                    !src.is_startup() && portable_matches_location(hash, src, location)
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
        // hide startup / system portables from scenes
        let portables = portables
            .iter()
            .filter(|(_, source)| !source.is_startup())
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
        // as a material with the default texture settings loads it, to share that image
        let h_image = ipfas
            .load_image_variant(src, scene_hash, texture_image_settings(None, None, true))
            .unwrap();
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

/// Who waits for a signature: a scene's signing request or the system scene's.
enum SignatureReply {
    Scene(RpcResultSender<Result<common::rpc::SignReply, String>>),
    System(RpcResultSender<Result<Vec<(String, String)>, String>>),
}

impl SignatureReply {
    fn send(&self, result: Result<Vec<(String, String)>, String>) {
        match self {
            SignatureReply::Scene(sender) => {
                sender.send(result.map(common::rpc::SignReply::Headers))
            }
            SignatureReply::System(sender) => sender.send(result),
        }
    }
}

/// A scene's request to sign: its method, URI, body hash and who waits for the headers. One
/// `scene_storage` sends itself (`scene_storage::diverts`) is not one.
fn signature_request(
    call: &RpcCall,
    server: bool,
) -> Option<(&String, &String, &Option<String>, SignatureReply)> {
    match call {
        RpcCall::SignRequest(request) if !scene_storage::diverts(request, server) => Some((
            &request.method,
            &request.uri,
            &request.body_hash,
            SignatureReply::Scene(request.response.clone()),
        )),
        _ => None,
    }
}

fn handle_sign_request(
    mut events: EventReader<RpcCallEvent>,
    mut system_events: EventReader<SystemApi>,
    mut tasks: Local<
        Vec<(
            SignatureReply,
            Task<Result<Vec<(String, String)>, anyhow::Error>>,
        )>,
    >,
    wallet: Res<Wallet>,
    // present only in the headless server binary, whose signed fetches to the hardcoded storage
    // hosts `scene_storage` sends; never used to sign here
    delegations: Option<Res<wallet::delegation::StorageDelegations>>,
    realm: Res<CurrentRealm>,
    scene_realms: Res<comms::global_crdt::SceneRealms>,
    server_rooms: Res<comms::ServerSceneRooms>,
    preview_mode: Res<PreviewMode>,
    profile: Res<CurrentUserProfile>,
    ipfs: IpfsAssetServer,
) {
    for ev in events.read() {
        // the requesting scene's hash: the engine builds the signed metadata from it
        if let (RpcOrigin::Scene { hash: scene, .. }, Some((method, uri, body_hash, response))) = (
            &ev.origin,
            signature_request(&ev.call, scene_storage::serves(delegations.as_deref())),
        ) {
            let (uri, hash_payload) =
                match validate_signed_fetch(uri, body_hash.as_deref(), preview_mode.is_preview) {
                    Ok(inputs) => inputs,
                    Err(error) => {
                        response.send(Err(error));
                        continue;
                    }
                };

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
            tasks.push((response, task));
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
            tasks.push((SignatureReply::System(response.clone()), task));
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

/// Once the session's flags settle, adds the worlds the global portables flag lists to the startup
/// scenes. Only a session that names no portables of its own runs it, outside the editor, a
/// preview, tests and the autopilot (`src/lib.rs`).
pub fn add_flagged_portables(
    flags: Res<FeatureFlags>,
    mut startup_scenes: ResMut<StartupScenes>,
    mut done: Local<bool>,
) {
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
        startup_scenes.scenes.push(StartupScene {
            source,
            super_user: false,
            preview: false,
            hot_reload: None,
            hash: None,
            failed: false,
            flagged: true,
        });
    }
}

pub fn process_startup_scenes(
    mut startup_scenes: ResMut<StartupScenes>,
    mut tasks: Local<Vec<(usize, Task<Result<(String, PortableSource), String>>)>>,
    // how many of the scenes have been asked for: scenes added later (the flagged global
    // portables) are asked for once the earlier ones answer
    mut started: Local<usize>,
    mut portables: ResMut<PortableScenes>,
    ipfas: IpfsAssetServer,
    mut channel: Local<
        Option<(
            tokio::sync::mpsc::UnboundedSender<PreviewCommand>,
            tokio::sync::mpsc::UnboundedReceiver<PreviewCommand>,
        )>,
    >,
    mut writer: EventWriter<PreviewCommand>,
) {
    if let Some(command) = channel.as_mut().and_then(|(_, rx)| rx.try_recv().ok()) {
        writer.write(command);
        *started = 0;
        for scene in &mut startup_scenes.scenes {
            scene.hash = None;
            scene.failed = false;
        }
        return;
    }

    if *started >= startup_scenes.scenes.len() && tasks.is_empty() {
        return;
    }

    if tasks.is_empty() {
        for (ix, scene) in startup_scenes.scenes.iter().enumerate().skip(*started) {
            tasks.push((
                ix,
                IoTaskPool::get().spawn_compat(lookup_ens(
                    None,
                    scene.source.clone(),
                    scene.super_user,
                    ipfas.ipfs().clone(),
                )),
            ));
        }
        *started = startup_scenes.scenes.len();
    }

    tasks.retain_mut(|(ix, t)| match t.complete() {
        Some(Ok((hash, source))) => {
            let scene = startup_scenes.scenes.get_mut(*ix).unwrap();

            info!("added startup scene from {}", source.pid);
            scene.hash = Some(hash.clone());
            portables.extend([(hash, source)]);

            if scene.preview {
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
            false
        }
        Some(Err(e)) => {
            let scene = startup_scenes.scenes.get_mut(*ix).unwrap();
            error!("failed to load startup scene {}: {e}", scene.source);
            scene.failed = true;
            false
        }
        None => true,
    });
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_local_realm_carries_its_name_to_the_portable() {
        let export = std::env::temp_dir().join(format!(
            "dcl-local-realm-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let lookup = |realm: &str, configurations: serde_json::Value| {
            let dir = export.join(realm);
            std::fs::create_dir_all(&dir).unwrap();
            let about = serde_json::json!({ "configurations": configurations });
            std::fs::write(dir.join("about"), about.to_string()).unwrap();
            let ipfs = ipfs::IpfsIo::new(
                false,
                Box::new(bevy::asset::io::memory::MemoryAssetReader {
                    root: Default::default(),
                }),
                None,
                Default::default(),
                1,
                tokio::sync::mpsc::unbounded_channel().0,
            );
            super::lookup_local_realm(None, dir.to_str().unwrap(), true, &ipfs).unwrap()
        };
        let scenes = ["urn:decentraland:entity:bafkreiexample?=&baseUrl=../"];

        let (hash, named) = lookup(
            "BevyExplorerUI",
            serde_json::json!({ "scenesUrn": scenes, "realmName": "BevyExplorerUI" }),
        );
        assert_eq!(hash, "bafkreiexample");
        assert_eq!(named.realm_name.as_deref(), Some("BevyExplorerUI"));
        assert!(named.super_user);

        let (_, unnamed) = lookup("unnamed", serde_json::json!({ "scenesUrn": scenes }));
        assert_eq!(unnamed.realm_name, None);

        std::fs::remove_dir_all(&export).unwrap();
    }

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
    fn a_servers_signed_fetch_to_a_hardcoded_storage_host_is_sent_not_signed() {
        let storage = "https://storage.decentraland.org/values/k";
        let request = |uri: &str, takes_performed: bool| {
            RpcCall::SignRequest(common::rpc::SignRequest {
                method: "GET".into(),
                uri: uri.into(),
                body_hash: None,
                body: None,
                content_type: None,
                takes_performed,
                response: RpcResultSender::channel().0,
            })
        };
        let signed_fetch = |uri: &str| request(uri, true);
        let get_headers = |uri: &str| request(uri, false);
        assert!(signature_request(&signed_fetch(storage), true).is_none());
        // a client's, and any other host's, are signed as before
        assert!(signature_request(&signed_fetch(storage), false).is_some());
        assert!(signature_request(&signed_fetch("https://api.example/values/k"), true).is_some());
        // getHeaders is signed, never sent
        assert!(signature_request(&get_headers(storage), true).is_some());
        assert!(scene_storage::storage_request(&get_headers(storage), true).is_none());
        // every request is taken by exactly one of the signing and the sending systems
        for uri in [
            storage,
            "https://STORAGE.decentraland.zone/env",
            "https://storage.decentraland.org:8443/values/k",
            "https://api.example/values/k",
        ] {
            for server in [true, false] {
                for takes_performed in [true, false] {
                    let call = request(uri, takes_performed);
                    let signed = signature_request(&call, server).is_some();
                    let sent = scene_storage::storage_request(&call, server).is_some();
                    assert!(signed != sent, "{uri} server={server} {takes_performed}");
                    // only a signed fetch is ever sent
                    assert!(takes_performed || signed, "{uri} server={server}");
                }
            }
        }
    }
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
mod player_move_tests {
    use std::{f32::consts::FRAC_PI_2, time::Duration};

    use bevy::platform::collections::HashSet;
    use bevy::time::{TimePlugin, TimeUpdateStrategy};
    use common::structs::{AppConfig, PermissionUsed, PermissionValue, PrimaryPlayerRes};
    use common::structs::{StartupScene, StartupScenes};
    use dcl_component::transform_and_parent::DclTranslation;
    use dcl_types::SceneId;
    use scene_runner::{
        initialize_scene::{LiveScenes, PointerResult, PortableScenes, ScenePointers},
        permissions::PermissionManager,
    };
    use user_input::avatar_movement::FromConfig;

    use super::*;

    mod timed;

    /// The length of a frame, in seconds.
    const FRAME: f32 = 0.02;

    /// The move, its steps and the camera turn it asks for, in the plugin's order, with a player
    /// at the origin and its camera. Frames last [`FRAME`]; the first has no elapsed time.
    fn app() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
                FRAME,
            )))
            .add_event::<RpcCallEvent>()
            .add_event::<PlayerTeleported>()
            .add_event::<PermissionUsed>()
            .init_resource::<AppConfig>()
            .init_resource::<CurrentRealm>()
            .init_resource::<PermissionManager>()
            .init_resource::<ScenePointers>()
            .init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .init_resource::<EngineMovementControl>()
            .init_resource::<AvatarMovementInfo>()
            .add_systems(
                Update,
                (
                    handle_player_move_requests,
                    update_player_move.after(handle_player_move_requests),
                    move_camera.after(handle_player_move_requests),
                ),
            );
        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                Transform::default(),
                GlobalTransform::default(),
                AvatarDynamicState::default(),
                ActivePlayerComponent::<AvatarMovement>::from_config(&default()),
            ))
            .id();
        app.insert_resource(PrimaryPlayerRes(player));
        let camera = app.world_mut().spawn(PrimaryCamera::default()).id();
        (app, player, camera)
    }

    /// A camera turn from a scene the player is not in.
    fn turn_from_elsewhere(app: &mut App) {
        let elsewhere = app.world_mut().spawn_empty().id();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: elsewhere,
                hash: "elsewhere".into(),
            },
            call: RpcCall::MoveCamera {
                facing: Quat::from_rotation_y(1.0),
            },
        });
    }

    #[test]
    fn the_engine_moves_the_player_and_turns_its_camera_as_a_scene_does() {
        let (mut app, player, camera) = app();
        // a scene the player is not in may not turn the camera; the engine's turn still lands
        turn_from_elsewhere(&mut app);
        let (response, mut moved) = RpcResultSender::<bool>::channel();
        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::move_player(
                [8.0, 0.0, 8.0],
                Some([18.0, 0.0, 8.0]),
                Some([8.0, 0.0, 18.0]),
                None,
                Some(response),
            )));
        app.update();

        assert_eq!(moved.poll_once(), Ok(Some(true)));
        let transform = app.world().get::<Transform>(player).unwrap();
        assert_eq!(transform.translation, Vec3::new(8.0, 0.0, -8.0));
        // the avatar faces its own target, north
        let facing = transform.forward().as_vec3();
        assert!(facing.distance(Vec3::NEG_Z) < 1e-5, "{facing}");
        // the camera looks east, level
        let primary = app.world().get::<PrimaryCamera>(camera).unwrap();
        assert!((primary.yaw + FRAC_PI_2).abs() < 1e-5, "{}", primary.yaw);
        assert!(primary.pitch.abs() < 1e-5, "{}", primary.pitch);

        // alone in its frame, the refused turn leaves the camera as it is
        turn_from_elsewhere(&mut app);
        app.update();
        let primary = app.world().get::<PrimaryCamera>(camera).unwrap();
        assert!((primary.yaw + FRAC_PI_2).abs() < 1e-5, "{}", primary.yaw);
        assert!(primary.pitch.abs() < 1e-5, "{}", primary.pitch);
    }

    /// [`app`] with a system scene on parcels 0,0 to 2,0 (based on 0,0), the player standing on
    /// 0,0's middle, and a run held to `bounds`. Returns the app, the player and the scene.
    fn held_scene(bounds: &[IVec2]) -> (App, Entity, Entity) {
        let (mut app, player, _camera) = app();
        let parcels = [IVec2::ZERO, IVec2::X, IVec2::new(2, 0)];
        let context = RendererSceneContext::new(
            SceneId::DUMMY,
            "scene".to_owned(),
            String::new(),
            false,
            0,
            String::new(),
            IVec2::ZERO,
            HashSet::from_iter(parcels),
            vec![],
            Default::default(),
            vec![],
            Entity::PLACEHOLDER,
            0.0,
            false,
            "",
            false,
            false,
        );
        let scene = app.world_mut().spawn(context).id();
        let mut pointers = ScenePointers::default();
        pointers.set_realm(IVec2::splat(-1), IVec2::new(3, 1));
        for parcel in parcels {
            pointers.insert(
                parcel,
                PointerResult::Exists {
                    hash: "scene".to_owned(),
                    urn: None,
                },
            );
        }
        app.insert_resource(pointers);
        app.world_mut()
            .resource_mut::<LiveScenes>()
            .scenes
            .insert("scene".to_owned(), scene);
        // a system scene's moves need no permission
        app.insert_resource(StartupScenes {
            scenes: vec![StartupScene {
                source: String::new(),
                super_user: true,
                preview: false,
                hot_reload: None,
                hash: Some("scene".to_owned()),
                failed: false,
                flagged: false,
            }],
        });
        app.insert_resource(PlayerBounds::new(bounds.to_vec()));
        let middle = Vec3::new(8.0, 0.0, -8.0);
        *app.world_mut().get_mut::<Transform>(player).unwrap() =
            Transform::from_translation(middle);
        *app.world_mut().get_mut::<GlobalTransform>(player).unwrap() =
            GlobalTransform::from_translation(middle);
        app.update();
        (app, player, scene)
    }

    /// The scene's request, in its own coordinates, and the frame that handles it.
    fn scene_request(app: &mut App, scene: Entity, call: RpcCall) {
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: "scene".into(),
            },
            call,
        });
        app.update();
    }

    fn scene_move(
        app: &mut App,
        scene: Entity,
        to: [f32; 3],
        duration: Option<f32>,
    ) -> Option<bool> {
        let (response, mut answer) = RpcResultSender::<bool>::channel();
        scene_request(
            app,
            scene,
            RpcCall::move_player(to, None, None, duration, Some(response)),
        );
        answer.poll_once().unwrap()
    }

    fn scene_walk(app: &mut App, scene: Entity, to: [f32; 3]) -> Option<bool> {
        let (response, mut answer) = RpcResultSender::<bool>::channel();
        scene_request(
            app,
            scene,
            RpcCall::WalkPlayer {
                to: DclTranslation(to).to_bevy_translation(),
                stop_threshold: 1.0,
                timeout: None,
                response,
            },
        );
        answer.poll_once().unwrap()
    }

    #[test]
    fn a_scene_larger_than_the_bounds_cannot_move_the_player_off_them() {
        // held to 0,0 and 2,0: the scene's 1,0 lies between them
        let (mut app, player, scene) = held_scene(&[IVec2::ZERO, IVec2::new(2, 0)]);
        let start = Vec3::new(8.0, 0.0, -8.0);
        let position = |app: &App| app.world().get::<Transform>(player).unwrap().translation;

        // onto 1,0, at once or over time
        assert_eq!(
            scene_move(&mut app, scene, [24.0, 0.0, 8.0], None),
            Some(false)
        );
        assert_eq!(
            scene_move(&mut app, scene, [24.0, 0.0, 8.0], Some(1.0)),
            Some(false)
        );
        // just past 0,0's south edge, at once or walking: off the set, whatever the scene covers
        assert_eq!(
            scene_move(&mut app, scene, [8.0, 0.0, -0.2], None),
            Some(false)
        );
        assert_eq!(scene_walk(&mut app, scene, [8.0, 0.0, -0.2]), Some(false));
        // walking to 1,0
        assert_eq!(scene_walk(&mut app, scene, [24.0, 0.0, 8.0]), Some(false));
        assert_eq!(position(&app), start);
        assert!(app.world().get::<ActivePlayerMove>(player).is_none());

        // right by the south edge, on 0,0: the walls stand outside it, so a move there goes
        assert_eq!(
            scene_move(&mut app, scene, [8.0, 0.0, 0.2], None),
            Some(true)
        );
        *app.world_mut().get_mut::<Transform>(player).unwrap() = Transform::from_translation(start);
        *app.world_mut().get_mut::<GlobalTransform>(player).unwrap() =
            GlobalTransform::from_translation(start);

        // walking within 0,0 heads off, and a move at once to 2,0 lands there
        assert_eq!(scene_walk(&mut app, scene, [4.0, 0.0, 4.0]), None);
        assert!(app.world().get::<ActivePlayerMove>(player).is_some());
        assert_eq!(
            scene_move(&mut app, scene, [40.0, 0.0, 8.0], None),
            Some(true)
        );
        assert_eq!(position(&app), Vec3::new(40.0, 0.0, -8.0));
    }

    #[test]
    fn a_bounded_timed_move_writes_only_held_positions_at_every_tick() {
        // only parcel 3,0 held, a move along its west edge: the weighted f32 lerp puts x at 47.999996
        // at 2/60, on 2,0; the bounded step keeps the unchanged x exact, and holds every tick
        let bounds = PlayerBounds::new(vec![IVec2::new(3, 0)]);
        let (from, target) = (Vec3::new(48.0, 0.0, -4.0), Vec3::new(48.0, 0.0, -12.0));
        assert!(!bounds.holds_point(from.lerp(target, 2.0 / 60.0)));
        for k in 0..=60 {
            let at = bounded_step(&bounds, from, target, k as f32 / 60.0).expect("held");
            assert_eq!(at.x, 48.0, "{k}/60");
            assert!(bounds.holds_point(at), "{k}/60: {at}");
        }
        assert_eq!(bounded_step(&bounds, from, target, 1.0), Some(target));
        // a position off the set is not written: the player waits on the last held one
        let off = Vec3::new(40.0, 0.0, -8.0);
        assert_eq!(bounded_step(&bounds, from, off, 1.0), None);
    }

    /// An engine-origin (console) timed move of one second to `to` in world space, run to its answer.
    fn engine_timed_move(app: &mut App, to: Vec3) -> Option<bool> {
        let (response, mut answer) = RpcResultSender::<bool>::channel();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Engine,
            call: RpcCall::MovePlayer {
                to,
                looking_at: None,
                camera_rotation: None,
                duration: Some(1.0),
                response: Some(response),
            },
        });
        for _ in 0..(2.0 / FRAME) as usize {
            app.update();
            if let Some(result) = answer.poll_once().unwrap() {
                return Some(result);
            }
        }
        None
    }

    #[test]
    fn a_bounded_engine_timed_move_answers_as_the_player_ends() {
        // only 0,0 held: a console move off it is refused before it starts, the player unmoved
        let (mut app, player, _scene) = held_scene(&[IVec2::ZERO]);
        let position = |app: &App| app.world().get::<Transform>(player).unwrap().translation;
        assert_eq!(
            engine_timed_move(&mut app, Vec3::new(24.0, 0.0, -8.0)),
            Some(false)
        );
        assert_eq!(position(&app), Vec3::new(8.0, 0.0, -8.0));
        // one to its west edge arrives, and says so
        let edge = Vec3::new(0.0, 0.0, -8.0);
        assert_eq!(engine_timed_move(&mut app, edge), Some(true));
        assert_eq!(position(&app), edge);
    }

    #[test]
    fn a_bounded_timed_move_whose_target_cant_be_written_fails_where_the_player_stands() {
        // a move already under way toward a target off the set (as one started before the bounds
        // could judge it): it stops on the last held position and answers false
        let (mut app, player, _scene) = held_scene(&[IVec2::ZERO]);
        let (response, mut answer) = RpcResultSender::<bool>::channel();
        let from = Vec3::new(8.0, 0.0, -8.0);
        app.world_mut().entity_mut(player).insert(ActivePlayerMove {
            target: Vec3::new(24.0, 0.0, -8.0),
            elapsed: 0.0,
            response,
            kind: PlayerMoveKind::Interpolate {
                from,
                duration: 1.0,
                velocity: Vec3::new(16.0, 0.0, 0.0),
                arrival_rotation: None,
            },
        });
        let mut result = None;
        for _ in 0..(2.0 / FRAME) as usize {
            app.update();
            if let Some(r) = answer.poll_once().unwrap() {
                result = Some(r);
                break;
            }
        }
        assert_eq!(result, Some(false));
        let at = app.world().get::<Transform>(player).unwrap().translation;
        assert!(PlayerBounds::new(vec![IVec2::ZERO]).holds_point(at), "{at}");
        assert!(app.world().get::<ActivePlayerMove>(player).is_none());
    }

    #[test]
    fn a_bounded_move_or_walk_needs_only_its_target_parcel() {
        // held to 0,0 and 2,0, walled apart. A timed move to 2,0 goes: while it runs it writes only
        // held positions (`bounded_step`), so it ends on the set as a teleport to a held parcel does
        let (mut app, player, scene) = held_scene(&[IVec2::ZERO, IVec2::new(2, 0)]);
        assert_ne!(
            scene_move(&mut app, scene, [40.0, 0.0, 8.0], Some(1.0)),
            Some(false)
        );
        assert!(app.world().get::<ActivePlayerMove>(player).is_some());
        // a timed move to 1,0, off the set, is refused
        let (mut app, player, scene) = held_scene(&[IVec2::ZERO, IVec2::new(2, 0)]);
        assert_eq!(
            scene_move(&mut app, scene, [24.0, 0.0, 8.0], Some(1.0)),
            Some(false)
        );
        assert!(app.world().get::<ActivePlayerMove>(player).is_none());
        // a walk to 2,0 heads off and stalls at the wall, as any walk into a wall does
        let (mut app, player, scene) = held_scene(&[IVec2::ZERO, IVec2::new(2, 0)]);
        assert_eq!(scene_walk(&mut app, scene, [40.0, 0.0, 8.0]), None);
        assert!(app.world().get::<ActivePlayerMove>(player).is_some());
    }

    #[test]
    fn a_bounded_move_outside_the_walls_height_is_refused() {
        // over the set, but high enough that a falling body would clear the walls and steer off it
        for duration in [None, Some(1.0)] {
            let (mut app, player, scene) = held_scene(&[IVec2::ZERO]);
            assert_eq!(
                scene_move(&mut app, scene, [8.0, 20_000.0, 8.0], duration),
                Some(false),
                "{duration:?}"
            );
            assert!(app.world().get::<ActivePlayerMove>(player).is_none());
            // high, and still under the walls' top: allowed
            assert_ne!(
                scene_move(
                    &mut app,
                    scene,
                    [8.0, PlayerBounds::MOVE_CEILING, 8.0],
                    duration
                ),
                Some(false),
                "{duration:?}"
            );
            // a scene's height under the ground, or none at all, is the ground: still over the set
            let (mut app, _player, scene) = held_scene(&[IVec2::ZERO]);
            assert_ne!(
                scene_move(&mut app, scene, [8.0, f32::NEG_INFINITY, 8.0], duration),
                Some(false),
                "{duration:?}"
            );
        }
        // whoever asks, a move is held to the walls' height: none under their bottom, above the
        // ceiling, or to a height that is not a number, on any kind of move
        let bounds = PlayerBounds::new(vec![IVec2::ZERO]);
        let at = Vec3::new(8.0, 0.0, -8.0);
        for y in [
            f32::NEG_INFINITY,
            PlayerBounds::WALL_BOTTOM - 0.01,
            PlayerBounds::MOVE_CEILING + 0.01,
            f32::INFINITY,
            f32::NAN,
        ] {
            assert!(!bounds_allow(&bounds, at.with_y(y)), "{y}");
        }
        for y in [PlayerBounds::WALL_BOTTOM, 0.0, PlayerBounds::MOVE_CEILING] {
            assert!(bounds_allow(&bounds, at.with_y(y)), "{y}");
        }
    }

    #[test]
    fn a_move_off_the_bounds_is_refused_before_the_player_is_asked_to_allow_it() {
        let (mut app, _player, scene) = held_scene(&[IVec2::ZERO, IVec2::new(2, 0)]);
        // a scene, not a system one, whose moves the player is asked about
        app.insert_resource(StartupScenes { scenes: vec![] });
        app.world_mut()
            .resource_mut::<AppConfig>()
            .default_permissions
            .insert(PermissionType::MovePlayer, PermissionValue::Ask);
        let asked = |app: &App| app.world().resource::<PermissionManager>().pending.len();

        // onto 1,0: refused at once, and nothing is asked
        assert_eq!(
            scene_move(&mut app, scene, [24.0, 0.0, 8.0], None),
            Some(false)
        );
        assert_eq!(scene_walk(&mut app, scene, [24.0, 0.0, 8.0]), Some(false));
        assert_eq!(asked(&app), 0);

        // within 0,0: the player is asked
        assert_eq!(scene_move(&mut app, scene, [4.0, 0.0, 4.0], None), None);
        assert_eq!(asked(&app), 1);
    }

    #[test]
    fn a_move_while_a_reload_holds_the_player_is_where_they_land() {
        let (mut app, player, _) = app();
        app.world_mut().entity_mut(player).insert(OutOfWorld {
            landing: Landing::Stay(Vec3::new(3.0, 5.0, -3.0)),
        });

        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::move_player(
                [8.0, 0.0, 8.0],
                None,
                None,
                None,
                None,
            )));
        app.update();

        let moved_to = app.world().get::<Transform>(player).unwrap().translation;
        let landing = &app.world().get::<OutOfWorld>(player).unwrap().landing;
        assert_eq!(landing, &Landing::Stay(moved_to));
    }

    #[test]
    fn a_timed_move_while_a_reload_holds_the_player_takes_them_there_at_once() {
        let (mut app, player, _) = app();
        app.world_mut().entity_mut(player).insert(OutOfWorld {
            landing: Landing::Stay(Vec3::new(3.0, 5.0, -3.0)),
        });
        let (response, mut moved) = RpcResultSender::<bool>::channel();

        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::move_player(
                [8.0, 0.0, 8.0],
                None,
                None,
                Some(2.0),
                Some(response),
            )));
        app.update();

        let target = Vec3::new(8.0, 0.0, -8.0);
        assert_eq!(moved.poll_once(), Ok(Some(true)));
        assert!(!app.world().entity(player).contains::<ActivePlayerMove>());
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().translation,
            target
        );
        let landing = &app.world().get::<OutOfWorld>(player).unwrap().landing;
        assert_eq!(landing, &Landing::Stay(target));
        assert!(!app
            .world()
            .resource::<EngineMovementControl>()
            .suppress_avatar_physics
            .contains("player_move"));
    }

    #[test]
    fn a_walk_while_a_reload_holds_the_player_is_refused() {
        let (mut app, player, _) = app();
        let held = Vec3::new(3.0, 5.0, -3.0);
        app.world_mut().entity_mut(player).insert(OutOfWorld {
            landing: Landing::Stay(held),
        });
        let (response, mut walked) = RpcResultSender::<bool>::channel();

        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::WalkPlayer {
                to: Vec3::new(8.0, 0.0, -8.0),
                stop_threshold: 0.5,
                timeout: None,
                response,
            }));
        app.update();

        assert_eq!(walked.poll_once(), Ok(Some(false)));
        assert!(!app.world().entity(player).contains::<ActivePlayerMove>());
        let landing = &app.world().get::<OutOfWorld>(player).unwrap().landing;
        assert_eq!(landing, &Landing::Stay(held));
    }

    /// A reload starts holding the player where they stand, as `hold_in_place` does.
    fn hold(app: &mut App, player: Entity) -> Vec3 {
        let stood = app.world().get::<Transform>(player).unwrap().translation;
        app.world_mut().entity_mut(player).insert(OutOfWorld {
            landing: Landing::Stay(stood),
        });
        app.world_mut()
            .resource_mut::<EngineMovementControl>()
            .suppress_avatar_physics
            .insert(EngineMovementControl::RELOAD_HOLD);
        stood
    }

    #[test]
    fn a_timed_move_under_way_when_a_reload_holds_the_player_stops_where_they_stood() {
        let (mut app, player, _) = app();
        let (response, mut moved) = RpcResultSender::<bool>::channel();
        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::move_player(
                [8.0, 0.0, 8.0],
                None,
                None,
                Some(2.0),
                Some(response),
            )));
        for _ in 0..3 {
            app.update();
        }

        let stood = hold(&mut app, player);
        assert_ne!(stood, Vec3::ZERO);
        app.update();
        app.update();

        assert_eq!(moved.poll_once(), Ok(Some(false)));
        assert!(!app.world().entity(player).contains::<ActivePlayerMove>());
        assert_eq!(
            app.world().get::<Transform>(player).unwrap().translation,
            stood
        );
        let landing = &app.world().get::<OutOfWorld>(player).unwrap().landing;
        assert_eq!(landing, &Landing::Stay(stood));
        let suppressed = &app
            .world()
            .resource::<EngineMovementControl>()
            .suppress_avatar_physics;
        assert!(!suppressed.contains("player_move"));
        assert!(suppressed.contains(EngineMovementControl::RELOAD_HOLD));
    }

    #[test]
    fn a_walk_under_way_when_a_reload_holds_the_player_is_refused() {
        let (mut app, player, _) = app();
        let (response, mut walked) = RpcResultSender::<bool>::channel();
        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::WalkPlayer {
                to: Vec3::new(8.0, 0.0, -8.0),
                stop_threshold: 0.5,
                timeout: None,
                response,
            }));
        app.update();
        assert!(app
            .world()
            .resource::<AvatarMovementInfo>()
            .0
            .walk_target
            .is_some());

        hold(&mut app, player);
        app.update();

        assert_eq!(walked.poll_once(), Ok(Some(false)));
        assert!(!app.world().entity(player).contains::<ActivePlayerMove>());
        assert!(app
            .world()
            .resource::<AvatarMovementInfo>()
            .0
            .walk_target
            .is_none());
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
