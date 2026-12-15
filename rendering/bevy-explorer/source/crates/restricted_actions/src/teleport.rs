pub(crate) mod diagnostics;

use bevy::{
    ecs::{schedule::ScheduleConfigs, system::ScheduleSystem},
    prelude::*,
};
use common::{
    partition::vec3_to_parcel,
    rpc::{
        avatar_facing_toward, camera_facing_toward, impose_facing, RpcCall, RpcCallEvent,
        RpcOrigin, RpcResultSender,
    },
    runtime_analytics::{LoadingEvent, LoadingOrigin},
    structs::{
        AvatarDynamicState, EngineMovementControl, Landing, PermissionType, PlayerBounds,
        PrimaryUser, ReturnedToWorld, SpawnPoint,
    },
};
use comms::global_crdt::ForeignPlayer;
use dcl_component::{proto_components::common::Vector3, transform_and_parent::DclTranslation};
use ipfs::{ChangeRealmEvent, RealmInitialLocation};
use rand::{seq::SliceRandom, Rng};
use scene_runner::{
    initialize_scene::{
        LiveScenes, NoParcelScene, SceneHash, SceneLoading, ScenePointers, SuperUserScene,
        PARCEL_SIZE,
    },
    load_timing::scene_has_loaded,
    parcel_to_vec3,
    permissions::Permission,
    renderer_context::RendererSceneContext,
    update_world::mesh_collider::SceneColliderData,
    OutOfWorld,
};
use user_input::avatar_movement::AvatarMovementInfo;
use wallet::Wallet;

/// The parcel, realm, spawn point name, response and whether to report a realm change's outcome.
type TeleportAction = (
    Option<IVec2>,
    Option<String>,
    Option<String>,
    RpcResultSender<Result<(), String>>,
    bool,
);

/// The longest spawn point name a teleport may ask for, in bytes.
const MAX_SPAWN_POINT_NAME: usize = 128;

fn spawn_point_name_too_long() -> String {
    format!("spawn point name is longer than {MAX_SPAWN_POINT_NAME} bytes")
}

/// On the player: the last landing of theirs that looked for a spawn point by name, and whether
/// it landed there: false when its scene had none of that name, and when a run held to its parcels
/// (`--bounds`) gave the spawn point way because it lies off them. The debug panel's Teleport
/// section shows it.
#[derive(Component, Debug, PartialEq)]
pub(crate) struct LastNamedLanding {
    name: String,
    found: bool,
}

/// The teleport and the landing, in the order they need. A landing is placed before a new
/// teleport moves the player: the move is immediate and the new landing's `OutOfWorld` is
/// deferred, so the other order would place the old landing, by its spawn point, at the new
/// position.
pub(crate) fn landing_systems() -> ScheduleConfigs<ScheduleSystem> {
    (
        teleport_player.after(super::change_realm),
        handle_out_of_world.before(teleport_player),
    )
        .into_configs()
}

pub fn teleport_player(
    mut commands: Commands,
    mut events: EventReader<RpcCallEvent>,
    mut player: Query<(Entity, &mut Transform, &mut AvatarDynamicState), With<PrimaryUser>>,
    mut perms: Permission<TeleportAction>,
    mut realm_target: ResMut<RealmInitialLocation>,
    super_user: Query<(), With<SuperUserScene>>,
    mut loading: EventWriter<LoadingEvent>,
    bounds: Option<Res<PlayerBounds>>,
) {
    let mut actions: Vec<TeleportAction> = Vec::new();

    for (scene, to, realm, spawn_point, response) in events.read().filter_map(|ev| match &ev.call {
        RpcCall::TeleportPlayer {
            to,
            realm,
            spawn_point,
            response,
        } => Some((
            ev.origin.scene(),
            *to,
            realm.clone(),
            spawn_point.clone(),
            response.clone(),
        )),
        _ => None,
    }) {
        // the name comes from scenes, and is kept on the landing and logged: it is bounded
        // here, where every request arrives, before anyone is asked for a permission
        if spawn_point
            .as_ref()
            .is_some_and(|name| name.len() > MAX_SPAWN_POINT_NAME)
        {
            response.send(Err(spawn_point_name_too_long()));
            continue;
        }
        // a run held to its parcels (`--bounds`) teleports to none outside them, and to no other
        // realm, whoever asks (the HUD's bridge scene too): its parcels are this realm's
        if let Some(bounds) = bounds.as_deref() {
            let leaves = match (&realm, to) {
                (Some(_), _) => true,
                (None, Some(parcel)) => !bounds.holds(parcel),
                (None, None) => false,
            };
            if leaves {
                response.send(Err(PlayerBounds::HELD.to_owned()));
                continue;
            }
        }
        let parcel = to.map(|to| format!("({},{})", to.x, to.y));
        let (ty, detail) = match (&realm, parcel) {
            (Some(realm), Some(parcel)) => {
                (PermissionType::ChangeRealm, format!("{realm} {parcel}"))
            }
            (Some(realm), None) => (PermissionType::ChangeRealm, realm.clone()),
            (None, Some(parcel)) => (PermissionType::Teleport, parcel),
            (None, None) => {
                response.send(Err("teleport needs a parcel or a realm".to_owned()));
                continue;
            }
        };
        // system requests reply to their requester; a scene is gone once its realm change lands,
        // so its player is told in the console, unless it is the HUD's own bridge scene
        let Some(scene) = scene else {
            actions.push((to, realm, spawn_point, response, false));
            continue;
        };
        let report = !super_user.contains(scene);
        perms.check(
            ty,
            scene,
            (to, realm, spawn_point, response, report),
            Some(detail),
            false,
        );
    }

    actions.extend(perms.drain_success(PermissionType::Teleport));
    actions.extend(perms.drain_success(PermissionType::ChangeRealm));

    for (to, realm, spawn_point, response, report) in actions {
        if let Some(realm) = realm {
            // A realm change (a full reconnect, even to the realm we are in — same as changeRealm),
            // landing on the parcel once it is live, or on the realm's default spawn without one.
            // The parcel can't be applied now: it would resolve against the parcel grid of the
            // realm being left.
            debug!("teleport -> {to:?} in {realm}");
            *realm_target = match to {
                Some(parcel) => RealmInitialLocation::Parcel {
                    parcel,
                    spawn_point,
                },
                None => RealmInitialLocation::Base { spawn_point },
            };
            // answered once the realm is actually set (or failed, keeping the player where they are)
            commands.send_event(ChangeRealmEvent {
                new_realm: realm,
                content_server_override: None,
                response,
                report,
            });
            continue;
        }

        // Neither: already answered above (a system request without a scene is never built that way).
        let Some(to) = to else {
            response.send(Err("teleport needs a parcel or a realm".to_owned()));
            continue;
        };

        let Ok((ent, mut transform, mut dynamic_state)) = player.single_mut() else {
            warn!("player doesn't exist?!");
            response.send(Err("Something went wrong".into()));
            continue;
        };

        loading.write(LoadingEvent::ParcelRequested(LoadingOrigin::now(
            ent,
            transform.translation,
        )));
        transform.translation.x = to.x as f32 * 16.0 + 8.0;
        transform.translation.z = -to.y as f32 * 16.0 - 8.0;
        dynamic_state.velocity = Vec3::ZERO;
        if let Ok(mut commands) = commands.get_entity(ent) {
            commands.try_insert(OutOfWorld::at_spawn_point(spawn_point));
        }

        debug!("teleport -> none");
        *realm_target = RealmInitialLocation::None;

        response.send(Ok(()));
        info!("teleported to {to}");
    }

    for (_, _, _, response, _) in perms.drain_fail(PermissionType::Teleport) {
        response.send(Err("User declined".to_owned()))
    }
    for (_, _, _, response, _) in perms.drain_fail(PermissionType::ChangeRealm) {
        response.send(Err("User declined".to_owned()))
    }
}

/// The scene's first spawn point of this name, both compared in lowercase.
fn named_spawn_point<'a>(spawn_points: &'a [SpawnPoint], name: &str) -> Option<&'a SpawnPoint> {
    let name = name.to_lowercase();
    spawn_points.iter().find(|spawn_point| {
        spawn_point
            .name
            .as_deref()
            .is_some_and(|own| own.to_lowercase() == name)
    })
}

fn default_spawn_points(spawn_points: &[SpawnPoint]) -> Vec<&SpawnPoint> {
    let defaults = spawn_points
        .iter()
        .filter(|spawn_point| spawn_point.default)
        .collect::<Vec<_>>();
    if defaults.is_empty() {
        spawn_points.iter().collect()
    } else {
        defaults
    }
}

/// Lets the player into the world, with avatar physics back from a `Stay` hold. A landing that
/// named a spawn point keeps whether its scene had it.
fn end_landing(
    commands: &mut Commands,
    movement_control: &mut EngineMovementControl,
    player: Entity,
    out_of_world: &OutOfWorld,
    found: bool,
) {
    movement_control
        .suppress_avatar_physics
        .remove(EngineMovementControl::RELOAD_HOLD);
    let mut player = commands.entity(player);
    player.remove::<OutOfWorld>();
    if let Some(name) = out_of_world.spawn_point() {
        player.insert(LastNamedLanding {
            name: name.clone(),
            found,
        });
    }
}

/// The height of the scene's ground under `position`, looking down from 1000 m; 0 without ground.
fn ground_height(colliders: Option<&mut SceneColliderData>, position: Vec3) -> f32 {
    let from = Vec3::new(position.x, 1000.0, position.z);
    1000.0
        - colliders
            .and_then(|cd| cd.get_ground(from))
            .map(|(h, _)| h)
            .unwrap_or(1000.0)
}

/// A free spot on the scene's spawn point named `name` (compared in lowercase), or on its default
/// ones, away from other players, and whether it landed there: false when the scene had none of
/// that name, and when a run held to its parcels (`--bounds`) gave the spawn point way because it
/// lies off them, for the middle of `parcel`, the parcel landed on (one of them). The third is the
/// world point the spawn point taken asks the player to face (its `cameraTarget`), when it has a
/// valid one and was used.
fn spawn_position(
    context: &RendererSceneContext,
    mut collider_data: Option<Mut<SceneColliderData>>,
    foreign_players: &Query<&GlobalTransform, With<ForeignPlayer>>,
    name: Option<&str>,
    bounds: Option<&PlayerBounds>,
    parcel: IVec2,
) -> (Vec3, bool, Option<Vec3>) {
    let other_positions = foreign_players
        .iter()
        .map(|gt| gt.translation())
        .collect::<Vec<_>>();
    let base_position = Vec3::new(context.base.x as f32, 0.0, -context.base.y as f32) * PARCEL_SIZE;

    let rng = &mut rand::thread_rng();
    let mut best_distance = 0.0;
    let mut best_position = Vec3::new(
        rng.gen_range(0.0..PARCEL_SIZE),
        1000.0,
        -rng.gen_range(0.0..PARCEL_SIZE),
    ) + base_position;
    best_position.y = ground_height(collider_data.as_deref_mut(), best_position);
    let mut count = 100;

    // the spawn point this landing names, when the scene has it; without one, spawn
    // points marked `default` take precedence, and a scene without any uses them all
    let named = name.and_then(|name| {
        let found = named_spawn_point(&context.spawn_points, name);
        if found.is_none() {
            debug!(
                "scene {} has no spawn point named {name:?}, using its default",
                context.hash
            );
        }
        found
    });
    let mut spawn_points = match named {
        Some(named) => vec![named],
        None => default_spawn_points(&context.spawn_points),
    };
    // a run held to its parcels (`--bounds`) never draws a fixed spawn point off them (a scene
    // larger than the LAND has spawn points elsewhere), so one on them is found however many
    // are not; a spawn area is drawn from and each spot checked (below)
    let had_spawn_points = !spawn_points.is_empty();
    if let Some(bounds) = bounds {
        spawn_points.retain(|spawn_point| {
            let (lo, hi) = spawn_point.position.bounding_box();
            lo != hi || bounds.holds_point(base_position + Vec3::new(lo.x, lo.y, -lo.z))
        });
    }

    // whether a spawn spot was taken: in a bounded run, none of a scene's spawn points may fit
    let mut took_spawn = false;
    let mut best_target = None;
    if !spawn_points.is_empty() {
        while best_distance < 0.75 && count > 0 {
            let spawn_point = spawn_points.choose(rng).unwrap();
            let aabb = spawn_point.position.bounding_box();
            let position = base_position
                + Vec3::new(
                    rng.gen_range(aabb.0.x..=aabb.1.x),
                    rng.gen_range(aabb.0.y..=aabb.1.y),
                    -rng.gen_range(aabb.0.z..=aabb.1.z),
                );
            count -= 1;
            // a run held to its parcels (`--bounds`) takes only a spot on them
            if bounds.is_some_and(|bounds| !bounds.holds_point(position)) {
                continue;
            }
            let distance = other_positions
                .iter()
                .fold(0.75, |d, other| f32::min(d, (position - *other).length()));
            if distance > best_distance {
                best_distance = distance;
                best_position = position;
                took_spawn = true;
                best_target = spawn_point.camera_target().map(|target| {
                    DclTranslation(target.to_array()).to_bevy_translation() + base_position
                });
            }
        }
    }
    // a run held to its parcels (`--bounds`) lands on them: when no spawn spot is on them (they
    // all lie off them, in a scene larger than the bounded LAND), the landing gives way to the
    // middle of the parcel landed on, which is one of them; a named spawn point given way is not
    // reported as used. A body whose centre is on them touches no wall.
    let mut named_used = named.is_some();
    if let Some(bounds) = bounds {
        // the scene's spawn points all lay outside: not the random spot drawn before them
        let fits = (!had_spawn_points || took_spawn) && bounds.holds_point(best_position);
        if !fits {
            let mut inside = parcel_to_vec3(parcel);
            inside.y = ground_height(collider_data.as_deref_mut(), inside);
            debug!("{best_position} is outside the bounds, landing at {inside}");
            best_position = inside;
            named_used = false;
            best_target = None;
        }
    }

    (best_position, named_used, best_target)
}

/// Keeps a player out of the world until the scene they land in can hold them, then places them.
///
/// During a reload hold ([`Landing::Stay`]) the avatar's physics is suppressed
/// ([`EngineMovementControl::RELOAD_HOLD`]), so the engine does not move it. Each frame the
/// player is also put back at the held position, so a write to their `Transform` from outside
/// the movement systems cannot move them onto another parcel's scene. The controller scene is
/// told the player is still (`AvatarMovementInfo`'s `actual_velocity`).
pub(crate) fn handle_out_of_world(
    mut commands: Commands,
    mut scenes: Query<
        (
            Option<&RendererSceneContext>,
            Option<&SceneLoading>,
            Option<&mut SceneColliderData>,
        ),
        With<SceneHash>,
    >,
    mut player: Query<
        (
            Entity,
            &mut Transform,
            &OutOfWorld,
            Option<&mut AvatarDynamicState>,
        ),
        With<PrimaryUser>,
    >,
    pointers: Res<ScenePointers>,
    live_scenes: Res<LiveScenes>,
    foreign_players: Query<&GlobalTransform, With<ForeignPlayer>>,
    wallet: Res<Wallet>,
    bans: comms::SceneBanGate,
    bounds: Option<Res<PlayerBounds>>,
    mut returned: EventWriter<LoadingEvent>,
    mut movement_control: ResMut<EngineMovementControl>,
    mut movement_info: ResMut<AvatarMovementInfo>,
    time: Res<Time>,
) {
    let Ok((player, mut t, out_of_world, mut dynamics)) = player.single_mut() else {
        return;
    };

    if let Landing::Stay(position) = out_of_world.landing {
        if t.translation != position {
            t.translation = position;
        }
        let still = Some(Vector3::world_vec_from_vec3(&Vec3::ZERO));
        if movement_info.0.actual_velocity != still {
            movement_info.0.actual_velocity = still;
        }
    }

    debug!("out of world!");

    let mut parcel = vec3_to_parcel(t.translation);
    // a run held to its parcels (`--bounds`) lands on them: a landing anywhere else (a `position`
    // outside them, a realm's spawn, a console teleport with a realm) moves to their first parcel
    if let Some(bounds) = bounds.as_deref() {
        if let (false, Some(&first)) = (bounds.holds(parcel), bounds.parcels().first()) {
            debug!("{parcel} is outside the bounds, landing on {first}");
            t.translation = parcel_to_vec3(first).with_y(t.translation.y);
            parcel = first;
        }
    }

    if wallet.address().is_none() {
        debug!("waiting for connection");
        return;
    }

    // the lookup a settling command (`/teleport --wait`) reads too, so both stop on the same parcels
    let hash = match pointers.admitted_hash(parcel, &bans) {
        Ok(hash) => hash,
        Err(NoParcelScene::Refused) => {
            // A refused scene deliberately has no live root. Arrival must not wait for it.
            end_landing(
                &mut commands,
                &mut movement_control,
                player,
                out_of_world,
                false,
            );
            returned.write(LoadingEvent::returned(
                player,
                t.translation,
                ReturnedToWorld::SceneReady,
                false,
            ));
            return;
        }
        Err(NoParcelScene::Empty) => {
            debug!("scene {parcel} doesn't exist, returning to world");
            debug!("everything: {:?}", pointers);
            end_landing(
                &mut commands,
                &mut movement_control,
                player,
                out_of_world,
                false,
            );
            returned.write(LoadingEvent::returned(
                player,
                t.translation,
                ReturnedToWorld::SceneReady,
                false,
            ));
            return;
        }
        Err(NoParcelScene::Unresolved | NoParcelScene::NotSpawned) => {
            // we don't know yet, the scene isn't loaded
            debug!("waiting for scene to resolve");
            return;
        }
    };

    let Some(scene) = live_scenes.scenes.get(hash) else {
        debug!("scene resolved but not spawned");
        return;
    };

    let (maybe_context, maybe_loadstate, maybe_collider_data) = scenes.get_mut(*scene).unwrap();

    // A failed load is terminal, with or without a context: a scene whose main js could not be
    // fetched has one and never ticks past its spawn tick.
    if matches!(maybe_loadstate, Some(SceneLoading::Failed)) {
        debug!("failed, returning to world");
        end_landing(
            &mut commands,
            &mut movement_control,
            player,
            out_of_world,
            false,
        );
        returned.write(LoadingEvent::returned(
            player,
            t.translation,
            ReturnedToWorld::SceneLoadFailed,
            false,
        ));
        return;
    }

    if let Some(context) = maybe_context {
        // A frozen scene (inspector /freeze_scene, or the editor-mode auto-freeze at tick 3) is as
        // loaded as it's going to get — it never advances its tick or clears `blocked` to become
        // "ready" on its own, so don't keep the player out-of-world behind the loading screen. Do
        // still wait for gltfs though: they keep processing renderer-side while the scene is frozen,
        // and releasing early would drop the player in before the ground colliders exist.
        // A broken scene (hung past the not-responding timeout, errored, or unreachable) will
        // never become ready; stop holding the player behind the loading screen and let them
        // into the world. `scene_has_loaded` is that rule, the one the settling commands stop
        // waiting on. An inspected scene never gates the player at all: it's a debugging
        // session, and it may sit at a breakpoint (or paused before its first tick) forever.
        if !scene_has_loaded(context) && !context.inspected {
            debug!("scene not ready");
        } else {
            if context.broken() {
                debug!("scene broken, returning to world");
            }
            debug!(
                "ready, returning to world (set spawn here) tick: {}",
                context.tick_number
            );

            let (position, found, facing_target) = match &out_of_world.landing {
                // the held spot as restored above, moved onto the bounds when a bounded run's hold
                // lay off them (a body may rest a little past the walls, as the backstop allows)
                Landing::Stay(_) => (t.translation, false, None),
                Landing::SpawnPoint(name) => spawn_position(
                    context,
                    maybe_collider_data,
                    &foreign_players,
                    name.as_deref(),
                    bounds.as_deref(),
                    parcel,
                ),
            };
            debug!("chose {position}");
            t.translation = position;
            // A spawn point's `cameraTarget` turns the avatar and the camera, and holds the
            // facing, as a `movePlayerTo` teleport does (`impose_facing`). A target at the landing
            // spot, or straight above or below it for the avatar, has no direction to face: that
            // turn is skipped, not reset.
            if let Some(target) = facing_target {
                let to_target = target - position;
                let min = super::MIN_FACED_TRAVEL.powi(2);
                if to_target.length_squared() > min {
                    let level = to_target * Vec3::new(1.0, 0.0, 1.0);
                    impose_facing(
                        &mut commands,
                        &mut movement_control,
                        &mut t,
                        dynamics.as_deref_mut(),
                        RpcOrigin::Engine,
                        (level.length_squared() > min)
                            .then(|| avatar_facing_toward(position, target)),
                        Some(camera_facing_toward(position, target)),
                        time.elapsed_secs_f64(),
                    );
                }
            }
            end_landing(
                &mut commands,
                &mut movement_control,
                player,
                out_of_world,
                found,
            );
            let outcome = if context.broken() {
                ReturnedToWorld::SceneBroken
            } else {
                ReturnedToWorld::SceneReady
            };
            returned.write(LoadingEvent::returned(
                player,
                t.translation,
                outcome,
                context.inspected,
            ));
        }
        return;
    }

    match maybe_loadstate {
        Some(_) => {
            debug!("scene not loaded");
        }
        None => {
            panic!("no context or loadstate?!");
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::{ecs::event::Events, ecs::system::RunSystemOnce, platform::collections::HashSet};
    use common::{
        rpc::RpcOrigin,
        structs::{
            AppConfig, CurrentRealm, PermissionUsed, PrimaryPlayerRes, StartupScene, StartupScenes,
        },
    };
    use dcl_types::SceneId;
    use scene_runner::{
        initialize_scene::{PointerResult, PortableScenes},
        permissions::PermissionManager,
    };

    use super::*;

    #[test]
    fn arrival_on_a_refused_parcel_does_not_wait_for_a_live_scene() {
        for scenario in [
            "banned",
            "unknown",
            "other_wallet",
            "other_realm",
            "preview",
            "local",
        ] {
            let mut world = World::new();
            let mut wallet = Wallet::default();
            wallet.finalize_as_guest_with_seed([1; 32]);
            let address = wallet.address().unwrap();
            world.insert_resource(wallet);
            let mut realm = common::structs::CurrentRealm {
                about_url: "realm".into(),
                ..default()
            };
            if scenario == "local" {
                realm.config.local_scene_parcels = Some(vec!["0,0".into()]);
            }
            world.insert_resource(realm);
            let preview = common::structs::PreviewMode {
                is_preview: scenario == "preview",
                ..default()
            };
            world.insert_resource(preview);
            world.insert_resource(if scenario == "unknown" {
                comms::SceneAdmission::unknown()
            } else {
                comms::SceneAdmission::from_refusal(
                    403,
                    Some("User is banned from this scene"),
                    false,
                    "scene",
                )
                .for_session(
                    if scenario == "other_realm" {
                        "elsewhere"
                    } else {
                        "realm"
                    },
                    if scenario == "other_wallet" {
                        alloy_core::primitives::Address::ZERO
                    } else {
                        address
                    },
                )
            });
            let mut pointers = ScenePointers::default();
            pointers.insert(
                IVec2::ZERO,
                PointerResult::Exists {
                    hash: "scene".into(),
                    urn: None,
                },
            );
            world.insert_resource(pointers);
            world.init_resource::<LiveScenes>();
            world.init_resource::<Events<LoadingEvent>>();
            world.init_resource::<EngineMovementControl>();
            world.init_resource::<AvatarMovementInfo>();
            world.init_resource::<Time>();
            let player = world
                .spawn((
                    PrimaryUser::default(),
                    OutOfWorld::default(),
                    Transform::from_xyz(8.0, 0.0, -8.0),
                ))
                .id();

            world.run_system_once(handle_out_of_world).unwrap();

            let released = scenario == "banned";
            assert_eq!(
                !world.entity(player).contains::<OutOfWorld>(),
                released,
                "{scenario}"
            );
            assert_eq!(
                world.get::<Transform>(player).unwrap().translation,
                Vec3::new(8.0, 0.0, -8.0)
            );
            assert_eq!(
                returned(&world),
                if released {
                    vec![ReturnedToWorld::SceneReady]
                } else {
                    vec![]
                },
                "{scenario}"
            );
        }
    }

    fn spawn_points(json: serde_json::Value) -> Vec<SpawnPoint> {
        serde_json::from_value(json).unwrap()
    }

    /// A world whose player is out of world on parcel 0,0, looking for `spawn_point`, and what
    /// the parcel holds: nothing (`None`), or a scene in this load state with these spawn points.
    fn landing(
        spawn_point: Option<&str>,
        scene: Option<(Option<SceneLoading>, Vec<SpawnPoint>)>,
    ) -> (World, Entity) {
        landing_on(IVec2::ZERO, &[IVec2::ZERO], spawn_point, scene)
    }

    /// As `landing`, with the player out of world on `parcel` and the scene (based on its first
    /// parcel) covering `scene_parcels`.
    fn landing_on(
        parcel: IVec2,
        scene_parcels: &[IVec2],
        spawn_point: Option<&str>,
        scene: Option<(Option<SceneLoading>, Vec<SpawnPoint>)>,
    ) -> (World, Entity) {
        let mut world = World::new();
        let mut pointers = ScenePointers::default();
        pointers.set_realm(IVec2::splat(-1), IVec2::splat(1));
        let mut live_scenes = LiveScenes::default();
        match scene {
            None => {
                pointers.insert(parcel, PointerResult::Nothing);
            }
            Some((loading, spawn_points)) => {
                for scene_parcel in scene_parcels {
                    pointers.insert(
                        *scene_parcel,
                        PointerResult::Exists {
                            hash: "scene".to_owned(),
                            urn: None,
                        },
                    );
                }
                let mut context = RendererSceneContext::new(
                    SceneId::DUMMY,
                    "scene".to_owned(),
                    String::new(),
                    false,
                    0,
                    String::new(),
                    scene_parcels[0],
                    HashSet::from_iter(scene_parcels.iter().copied()),
                    vec![],
                    Default::default(),
                    spawn_points,
                    Entity::PLACEHOLDER,
                    0.0,
                    false,
                    "",
                    false,
                    false,
                );
                // past its first ticks with nothing loading: ready for the player
                context.tick_number = 6;
                let mut scene = world.spawn((SceneHash("scene".to_owned()), context));
                if let Some(loading) = loading {
                    scene.insert(loading);
                }
                live_scenes.scenes.insert("scene".to_owned(), scene.id());
            }
        }
        world.insert_resource(pointers);
        world.insert_resource(live_scenes);
        let mut wallet = Wallet::default();
        wallet.finalize_as_guest();
        world.insert_resource(wallet);
        world.init_resource::<comms::SceneAdmission>();
        world.init_resource::<common::structs::CurrentRealm>();
        world.init_resource::<common::structs::PreviewMode>();
        world.init_resource::<Events<LoadingEvent>>();
        world.init_resource::<EngineMovementControl>();
        world.init_resource::<AvatarMovementInfo>();
        world.init_resource::<Time>();
        world.init_resource::<Events<RpcCallEvent>>();
        let player = world
            .spawn((
                PrimaryUser::default(),
                OutOfWorld::at_spawn_point(spawn_point.map(str::to_owned)),
                Transform::from_translation(parcel_to_vec3(parcel)),
            ))
            .id();
        (world, player)
    }

    fn returned(world: &World) -> Vec<ReturnedToWorld> {
        world
            .resource::<Events<LoadingEvent>>()
            .iter_current_update_events()
            .filter_map(|event| match event {
                LoadingEvent::Returned { outcome, .. } => Some(*outcome),
                _ => None,
            })
            .collect()
    }

    /// What the player's last landing by name looked for, and whether its scene had it.
    fn last_named(world: &World, player: Entity) -> Option<(&str, bool)> {
        world
            .entity(player)
            .get::<LastNamedLanding>()
            .map(|last| (last.name.as_str(), last.found))
    }

    fn two_spawn_points() -> Vec<SpawnPoint> {
        spawn_points(serde_json::json!([
            { "name": "Lobby", "default": true, "position": { "x": 1, "y": 0, "z": 1 } },
            { "name": "Roof", "position": { "x": 2, "y": 9, "z": 3 } },
        ]))
    }

    /// The camera moves sent while landing, as their facing rotations.
    fn camera_moves(world: &mut World) -> Vec<Quat> {
        world
            .resource_mut::<Events<RpcCallEvent>>()
            .drain()
            .filter_map(|event| match event.call {
                RpcCall::MoveCamera { facing } => Some(facing),
                _ => None,
            })
            .collect()
    }

    /// Lands the player on a scene at parcel 0,0 with these spawn points; returns the player's
    /// position and rotation after landing and the camera moves sent.
    fn land_on(json: serde_json::Value) -> (Vec3, Quat, Vec<Quat>) {
        let (mut world, player) = landing(None, Some((None, spawn_points(json))));
        world.run_system_once(handle_out_of_world).unwrap();
        let t = *world.entity(player).get::<Transform>().unwrap();
        let moves = camera_moves(&mut world);
        (t.translation, t.rotation, moves)
    }

    #[test]
    fn a_spawn_point_camera_target_turns_the_avatar_and_the_camera_to_it() {
        // the spawn at scene (12, 0, 22) looks at (12, 1, 9): toward lower scene z, which is
        // the world's +z, as the world's z is the scene's reversed
        let (position, rotation, moves) = land_on(serde_json::json!([
            {
                "name": "Gate", "default": true,
                "position": { "x": 12, "y": 0, "z": 22 },
                "cameraTarget": { "x": 12, "y": 1, "z": 9 }
            },
        ]));
        assert_eq!(position, Vec3::new(12.0, 0.0, -22.0));
        let target = Vec3::new(12.0, 1.0, -9.0);
        assert!(rotation.abs_diff_eq(avatar_facing_toward(position, target), 1e-5));
        // level with the ground, and toward +z in the world
        assert!((rotation * Vec3::NEG_Z).abs_diff_eq(Vec3::Z, 1e-5));
        assert_eq!(moves.len(), 1);
        assert!(moves[0].abs_diff_eq(camera_facing_toward(position, target), 1e-5));
    }

    #[test]
    fn a_spawn_point_without_a_camera_target_leaves_the_facing_alone() {
        let (_, rotation, moves) = land_on(serde_json::json!([
            { "default": true, "position": { "x": 12, "y": 0, "z": 22 } },
        ]));
        assert_eq!(rotation, Quat::IDENTITY);
        assert!(moves.is_empty());
    }

    #[test]
    fn a_malformed_camera_target_is_ignored_and_does_not_fail_the_spawn_points() {
        for target in [
            serde_json::json!("up"),
            serde_json::json!([1, 2, 3]),
            serde_json::json!({ "x": 1, "y": 2 }),
            serde_json::json!({ "x": "1", "y": 2, "z": 3 }),
            serde_json::json!(null),
        ] {
            let (position, rotation, moves) = land_on(serde_json::json!([
                {
                    "default": true,
                    "position": { "x": 12, "y": 0, "z": 22 },
                    "cameraTarget": target
                },
            ]));
            assert_eq!(position, Vec3::new(12.0, 0.0, -22.0), "{target}");
            assert_eq!(rotation, Quat::IDENTITY, "{target}");
            assert!(moves.is_empty(), "{target}");
        }
    }

    #[test]
    fn a_camera_target_with_no_direction_skips_the_turn() {
        // at the landing spot: nothing to face; straight above it: only the camera turns
        let (_, rotation, moves) = land_on(serde_json::json!([
            {
                "default": true,
                "position": { "x": 12, "y": 0, "z": 22 },
                "cameraTarget": { "x": 12, "y": 0, "z": 22 }
            },
        ]));
        assert_eq!(rotation, Quat::IDENTITY);
        assert!(moves.is_empty());
        let (_, rotation, moves) = land_on(serde_json::json!([
            {
                "default": true,
                "position": { "x": 12, "y": 0, "z": 22 },
                "cameraTarget": { "x": 12, "y": 5, "z": 22 }
            },
        ]));
        assert_eq!(rotation, Quat::IDENTITY);
        assert_eq!(moves.len(), 1);
    }

    #[test]
    fn a_reload_hold_keeps_the_facing_whatever_a_spawn_point_asks() {
        let stood = Vec3::new(5.0, 7.0, -6.0);
        let (mut world, player) = landing(
            None,
            Some((
                None,
                spawn_points(serde_json::json!([
                    {
                        "default": true,
                        "position": { "x": 12, "y": 0, "z": 22 },
                        "cameraTarget": { "x": 12, "y": 1, "z": 9 }
                    },
                ])),
            )),
        );
        world.entity_mut(player).insert((
            OutOfWorld {
                landing: Landing::Stay(stood),
            },
            Transform::from_translation(stood),
        ));
        world.run_system_once(handle_out_of_world).unwrap();
        let t = *world.entity(player).get::<Transform>().unwrap();
        assert_eq!(t.rotation, Quat::IDENTITY);
        assert!(camera_moves(&mut world).is_empty());
    }

    #[test]
    fn a_named_spawn_point_is_found_in_lowercase() {
        let spawn_points = spawn_points(serde_json::json!([
            { "name": "Lobby", "default": true, "position": { "x": 1, "y": 0, "z": 1 } },
            { "name": "roof", "position": { "x": 2, "y": 9, "z": 2 } },
            { "name": "ROOF", "position": { "x": 3, "y": 9, "z": 3 } },
            { "position": { "x": 4, "y": 0, "z": 4 } },
        ]));
        // each one's x tells them apart
        let named = |name| {
            named_spawn_point(&spawn_points, name).map(|found| found.position.bounding_box().0.x)
        };
        assert_eq!(named("lobby"), Some(1.0));
        // the first of two alike
        assert_eq!(named("Roof"), Some(2.0));
        assert_eq!(named("cellar"), None);
        assert_eq!(named(""), None);
        // beyond ASCII too
        let accented = super::tests::spawn_points(serde_json::json!([
            { "name": "Entrée", "position": { "x": 7, "y": 0, "z": 7 } },
        ]));
        assert!(named_spawn_point(&accented, "ENTRÉE").is_some());
        // lowercase, not case folding: a letter whose capital is two letters keeps its own
        let sharp = super::tests::spawn_points(serde_json::json!([
            { "name": "Straße", "position": { "x": 8, "y": 0, "z": 8 } },
        ]));
        assert!(named_spawn_point(&sharp, "STRAßE").is_some());
        assert!(named_spawn_point(&sharp, "STRASSE").is_none());
        // without a name, the scene's default ones
        assert_eq!(default_spawn_points(&spawn_points).len(), 1);
        assert_eq!(default_spawn_points(&spawn_points[1..]).len(), 3);
    }

    #[test]
    fn a_bounded_run_lands_inside_its_parcels_when_the_spawn_point_is_outside_them() {
        // a scene on parcels A (0,0, its base) and B (1,0) whose default spawn point is in A, and
        // a run held to B: the landing asked for B stays on B, at its middle
        let a_and_b = [IVec2::ZERO, IVec2::X];
        let (mut world, player) =
            landing_on(IVec2::X, &a_and_b, None, Some((None, two_spawn_points())));
        world.insert_resource(PlayerBounds::new(vec![IVec2::X]));

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(24.0, 0.0, -8.0)
        );
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneReady]);
    }

    #[test]
    fn a_bounded_run_moves_a_landing_off_its_parcels_to_the_first_of_them() {
        // a boot `position`, a realm's spawn or a console teleport with a realm left the player
        // on -1,1, outside a run held to B (1,0): the landing moves to B, at its middle, as the
        // scene's spawn point is in A
        let a_and_b = [IVec2::ZERO, IVec2::X];
        let (mut world, player) = landing_on(
            IVec2::new(-1, 1),
            &a_and_b,
            None,
            Some((None, two_spawn_points())),
        );
        world.insert_resource(PlayerBounds::new(vec![IVec2::X]));

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(24.0, 0.0, -8.0)
        );
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneReady]);
    }

    #[test]
    fn a_bounded_run_keeps_a_spawn_point_inside_its_parcels() {
        let a_and_b = [IVec2::ZERO, IVec2::X];
        for bounds in [vec![IVec2::ZERO], a_and_b.to_vec()] {
            let (mut world, player) = landing_on(
                IVec2::ZERO,
                &a_and_b,
                None,
                Some((None, two_spawn_points())),
            );
            world.insert_resource(PlayerBounds::new(bounds.clone()));

            world.run_system_once(handle_out_of_world).unwrap();

            assert_eq!(
                world.entity(player).get::<Transform>().unwrap().translation,
                Vec3::new(1.0, 0.0, -1.0),
                "{bounds:?}"
            );
        }
        // and a run asked for B whose spawn point is in A keeps it when A is in the bounds too
        let (mut world, player) =
            landing_on(IVec2::X, &a_and_b, None, Some((None, two_spawn_points())));
        world.insert_resource(PlayerBounds::new(a_and_b.to_vec()));
        world.run_system_once(handle_out_of_world).unwrap();
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(1.0, 0.0, -1.0)
        );
    }

    /// Where a landing on `parcel` puts the player when the scene covers `bounds` (based on its
    /// first parcel), the run is held to them, and the scene's one spawn point is at x, z.
    fn bounded_landing(parcel: IVec2, bounds: &[IVec2], x: f32, z: f32) -> Vec3 {
        let spawn = spawn_points(serde_json::json!([
            { "name": "Spot", "default": true, "position": { "x": x, "y": 0, "z": z } },
        ]));
        let (mut world, player) = landing_on(parcel, bounds, None, Some((None, spawn)));
        world.insert_resource(PlayerBounds::new(bounds.to_vec()));
        world.run_system_once(handle_out_of_world).unwrap();
        world.entity(player).get::<Transform>().unwrap().translation
    }

    #[test]
    fn a_bounded_run_lands_on_a_spawn_point_inside_its_parcels_rather_than_another() {
        // a scene on 0,0 and 1,0 with a default spawn point on each, in a run held to 1,0: the
        // landing takes 1,0's own spawn point every time, not its middle after picking 0,0's
        let spawn = spawn_points(serde_json::json!([
            { "name": "West", "default": true, "position": { "x": 8, "y": 0, "z": 8 } },
            { "name": "East", "default": true, "position": { "x": 20, "y": 0, "z": 4 } },
        ]));
        for _ in 0..16 {
            let (mut world, player) = landing_on(
                IVec2::X,
                &[IVec2::ZERO, IVec2::X],
                None,
                Some((None, spawn.clone())),
            );
            world.insert_resource(PlayerBounds::new(vec![IVec2::X]));
            world.run_system_once(handle_out_of_world).unwrap();
            assert_eq!(
                world.entity(player).get::<Transform>().unwrap().translation,
                Vec3::new(20.0, 0.0, -4.0)
            );
        }
    }

    #[test]
    fn a_bounded_run_finds_the_one_spawn_point_inside_its_parcels_among_many_outside() {
        // 999 default spawn points on 0,0 and one on 1,0, in a run held to 1,0: drawing among all of them, 100
        // draws would miss the one that fits about nine times in ten
        let mut points: Vec<serde_json::Value> = (0..999)
            .map(|n| serde_json::json!({ "name": format!("West{n}"), "default": true, "position": { "x": 8, "y": 0, "z": 8 } }))
            .collect();
        points.push(serde_json::json!({ "name": "East", "default": true, "position": { "x": 20, "y": 0, "z": 4 } }));
        let spawn = spawn_points(serde_json::Value::Array(points));
        for _ in 0..4 {
            let (mut world, player) = landing_on(
                IVec2::X,
                &[IVec2::ZERO, IVec2::X],
                None,
                Some((None, spawn.clone())),
            );
            world.insert_resource(PlayerBounds::new(vec![IVec2::X]));
            world.run_system_once(handle_out_of_world).unwrap();
            assert_eq!(
                world.entity(player).get::<Transform>().unwrap().translation,
                Vec3::new(20.0, 0.0, -4.0)
            );
        }
    }

    #[test]
    fn a_bounded_run_lands_on_its_parcels_when_spawn_areas_off_them_use_up_the_draws() {
        // 999 default spawn areas over 0,0 (a metre of height each) and one fixed point on 1,0, in a run held to
        // 1,0: the 100 draws pick an area about nine times in ten, and every spot in one lies off the set, so the
        // landing takes the fixed point or, when the draws never pick it, the parcel's middle: on the set either way
        let mut points: Vec<serde_json::Value> = (0..999)
            .map(|n| serde_json::json!({ "name": format!("West{n}"), "default": true, "position": { "x": 8, "y": [0, 1], "z": 8 } }))
            .collect();
        points.push(serde_json::json!({ "name": "East", "default": true, "position": { "x": 20, "y": 0, "z": 4 } }));
        let spawn = spawn_points(serde_json::Value::Array(points));
        for _ in 0..4 {
            let (mut world, player) = landing_on(
                IVec2::X,
                &[IVec2::ZERO, IVec2::X],
                None,
                Some((None, spawn.clone())),
            );
            world.insert_resource(PlayerBounds::new(vec![IVec2::X]));
            world.run_system_once(handle_out_of_world).unwrap();
            let landed = world.entity(player).get::<Transform>().unwrap().translation;
            assert!(
                [Vec3::new(20.0, 0.0, -4.0), Vec3::new(24.0, 0.0, -8.0)].contains(&landed),
                "{landed}"
            );
        }
        // with no spawn spot on the set at all, areas included, the landing takes the parcel's middle
        let outside = spawn_points(serde_json::json!([
            { "name": "West", "default": true, "position": { "x": 8, "y": [0, 1], "z": 8 } },
        ]));
        let (mut world, player) = landing_on(
            IVec2::X,
            &[IVec2::ZERO, IVec2::X],
            None,
            Some((None, outside)),
        );
        world.insert_resource(PlayerBounds::new(vec![IVec2::X]));
        world.run_system_once(handle_out_of_world).unwrap();
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(24.0, 0.0, -8.0)
        );
    }

    #[test]
    fn a_named_spawn_point_the_bounds_give_way_is_not_reported_as_used() {
        // "Edge" stands 0.125 m past parcel 0,0's west edge, off the set
        let spawn = spawn_points(serde_json::json!([
            { "name": "Lobby", "default": true, "position": { "x": 8, "y": 0, "z": 8 } },
            { "name": "Edge", "position": { "x": -0.125, "y": 0, "z": 8 } },
        ]));
        let (mut world, player) = landing_on(
            IVec2::ZERO,
            &[IVec2::ZERO],
            Some("Edge"),
            Some((None, spawn.clone())),
        );
        world.insert_resource(PlayerBounds::new(vec![IVec2::ZERO]));
        world.run_system_once(handle_out_of_world).unwrap();
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(8.0, 0.0, -8.0)
        );
        assert_eq!(last_named(&world, player), Some(("Edge", false)));

        // one on the set is used, and reported so
        let (mut world, player) = landing_on(
            IVec2::ZERO,
            &[IVec2::ZERO],
            Some("Lobby"),
            Some((None, spawn)),
        );
        world.insert_resource(PlayerBounds::new(vec![IVec2::ZERO]));
        world.run_system_once(handle_out_of_world).unwrap();
        assert_eq!(last_named(&world, player), Some(("Lobby", true)));
    }

    #[test]
    fn a_bounded_run_keeps_a_spawn_point_by_an_edge_with_no_wall() {
        // parcels 0,0 and 1,0 share the edge at x = 16, which has no wall
        let landed = bounded_landing(IVec2::ZERO, &[IVec2::ZERO, IVec2::X], 15.9, 8.0);
        assert_eq!(landed, Vec3::new(15.9, 0.0, -8.0));
    }

    #[test]
    fn a_bounded_run_keeps_a_spawn_point_by_an_inner_corner() {
        // an L of 0,0, 1,0 and 0,1: by the corner at (16, -16), where 1,1 is missing, the walls of
        // 1,0's north edge and 0,1's east edge cross inside 1,1, clear of this spawn point on 0,0
        let ell = [IVec2::ZERO, IVec2::X, IVec2::Y];
        let landed = bounded_landing(IVec2::ZERO, &ell, 15.8, 15.8);
        assert_eq!(landed, Vec3::new(15.8, 0.0, -15.8));
    }

    #[test]
    fn a_landing_uses_the_spawn_point_it_names() {
        let (mut world, player) = landing(Some("roof"), Some((None, two_spawn_points())));

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(2.0, 9.0, -3.0)
        );
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneReady]);
        assert_eq!(last_named(&world, player), Some(("roof", true)));
    }

    /// A bounded run (parcel 0,0 only) in a scene over 0,0 and 1,0, the player held by a reload at
    /// `stood`; the scene waits, then is ready. Returns where they waited and where they landed.
    fn bounded_reload(stood: Vec3) -> (World, Entity, Vec3, Vec3) {
        let (mut world, player) = landing_on(
            IVec2::ZERO,
            &[IVec2::ZERO, IVec2::X],
            None,
            Some((None, vec![])),
        );
        world.insert_resource(PlayerBounds::new(vec![IVec2::ZERO]));
        world.entity_mut(player).insert((
            OutOfWorld {
                landing: Landing::Stay(stood),
            },
            Transform::from_translation(stood),
        ));
        let scene = world.resource::<LiveScenes>().scenes["scene"];
        world
            .get_mut::<RendererSceneContext>(scene)
            .unwrap()
            .tick_number = 0;
        world.run_system_once(handle_out_of_world).unwrap();
        assert!(world.entity(player).contains::<OutOfWorld>());
        let waited = world.entity(player).get::<Transform>().unwrap().translation;
        world
            .get_mut::<RendererSceneContext>(scene)
            .unwrap()
            .tick_number = 6;
        world.run_system_once(handle_out_of_world).unwrap();
        let landed = world.entity(player).get::<Transform>().unwrap().translation;
        (world, player, waited, landed)
    }

    #[test]
    fn a_bounded_reload_held_at_the_edge_lands_on_the_bounds_once_its_scene_is_ready() {
        // x = 16 is already parcel 1,0: a body resting at the wall, as the backstop allows
        let stood = Vec3::new(16.0, 3.0, -8.0);
        let (world, player, waited, landed) = bounded_reload(stood);
        let bounds = world.resource::<PlayerBounds>();
        assert!(!bounds.holds_point(stood));
        // it waits on the bounds, at the height it was held at
        assert!(bounds.holds_point(waited), "{waited}");
        assert_eq!(waited.y, stood.y);
        // and lands where it waited, not back at the held spot
        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(landed, waited);
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneReady]);
    }

    #[test]
    fn a_bounded_reload_held_inside_the_bounds_lands_where_the_player_stood() {
        // inside 0,0, away from its middle, where the bounded landing would put a player it moves
        let stood = Vec3::new(3.0, 5.0, -12.0);
        let (world, player, waited, landed) = bounded_reload(stood);
        assert_eq!(waited, stood);
        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(landed, stood);
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneReady]);
    }

    #[test]
    fn a_reload_landing_puts_the_player_back_where_they_stood() {
        let (mut world, player) = landing(None, Some((None, two_spawn_points())));
        let stood = Vec3::new(5.0, 7.0, -6.0);
        world.entity_mut(player).insert(OutOfWorld {
            landing: Landing::Stay(stood),
        });

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            stood
        );
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneReady]);
        assert_eq!(last_named(&world, player), None);
    }

    #[test]
    fn a_held_player_who_drifts_off_their_reloading_scene_stays_where_they_stood() {
        let (mut world, player) = landing(None, Some((None, vec![])));
        world
            .resource_mut::<ScenePointers>()
            .insert(IVec2::new(1, 0), PointerResult::Nothing);
        let scene = world.resource::<LiveScenes>().scenes["scene"];
        world
            .get_mut::<RendererSceneContext>(scene)
            .unwrap()
            .tick_number = 0;
        let stood = Vec3::new(8.0, 3.0, -8.0);
        world.entity_mut(player).insert((
            OutOfWorld {
                landing: Landing::Stay(stood),
            },
            Transform::from_xyz(20.0, 0.0, -8.0),
        ));

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(world.entity(player).contains::<OutOfWorld>());
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            stood
        );
        assert_eq!(returned(&world), vec![]);
    }

    #[test]
    fn a_held_player_tells_the_controller_scene_they_are_still() {
        let (mut world, player) = landing(None, Some((None, vec![])));
        let scene = world.resource::<LiveScenes>().scenes["scene"];
        world
            .get_mut::<RendererSceneContext>(scene)
            .unwrap()
            .tick_number = 0;
        world.entity_mut(player).insert(OutOfWorld {
            landing: Landing::Stay(Vec3::new(8.0, 0.0, -8.0)),
        });
        world.resource_mut::<AvatarMovementInfo>().0.actual_velocity =
            Some(Vector3::world_vec_from_vec3(&Vec3::new(4.0, 0.0, 0.0)));

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(world.entity(player).contains::<OutOfWorld>());
        assert_eq!(
            world.resource::<AvatarMovementInfo>().0.actual_velocity,
            Some(Vector3::world_vec_from_vec3(&Vec3::ZERO))
        );
    }

    #[test]
    fn a_held_player_gets_avatar_physics_back_when_they_land() {
        let (mut world, player) = landing(None, Some((None, two_spawn_points())));
        world.entity_mut(player).insert(OutOfWorld {
            landing: Landing::Stay(Vec3::new(5.0, 7.0, -6.0)),
        });
        let mut control = world.resource_mut::<EngineMovementControl>();
        control
            .suppress_avatar_physics
            .insert(EngineMovementControl::RELOAD_HOLD);
        control.suppress_avatar_physics.insert("player_move");

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        let held = &world
            .resource::<EngineMovementControl>()
            .suppress_avatar_physics;
        assert!(!held.contains(EngineMovementControl::RELOAD_HOLD));
        assert!(held.contains("player_move"));
    }

    #[test]
    fn a_release_records_the_final_parcel_once() {
        let (mut world, _) = landing(None, None);

        world.run_system_once(handle_out_of_world).unwrap();
        world.run_system_once(handle_out_of_world).unwrap();

        let events: Vec<_> = world
            .resource_mut::<Events<LoadingEvent>>()
            .drain()
            .collect();
        assert!(matches!(
            &events[..],
            [LoadingEvent::Returned { destination, outcome: ReturnedToWorld::SceneReady, .. }]
                if *destination == IVec2::ZERO
        ));
    }

    #[test]
    fn a_landing_naming_a_spawn_point_the_scene_lacks_uses_its_default() {
        let (mut world, player) = landing(Some("cellar"), Some((None, two_spawn_points())));

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(1.0, 0.0, -1.0)
        );
        assert_eq!(last_named(&world, player), Some(("cellar", false)));
    }

    #[test]
    fn a_landing_naming_no_spawn_point_uses_the_default_ones() {
        let (mut world, player) = landing(None, Some((None, two_spawn_points())));

        world.run_system_once(handle_out_of_world).unwrap();

        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(1.0, 0.0, -1.0)
        );
        assert_eq!(last_named(&world, player), None);
    }

    #[test]
    fn a_scene_still_loading_keeps_the_landing_and_its_spawn_point() {
        let (mut world, player) = landing(Some("roof"), Some((None, two_spawn_points())));
        let scene = world.resource::<LiveScenes>().scenes["scene"];
        world
            .entity_mut(scene)
            .get_mut::<RendererSceneContext>()
            .unwrap()
            .tick_number = 0;

        world.run_system_once(handle_out_of_world).unwrap();

        assert_eq!(
            world
                .entity(player)
                .get::<OutOfWorld>()
                .unwrap()
                .spawn_point()
                .map(String::as_str),
            Some("roof")
        );
        assert_eq!(returned(&world), vec![]);
    }

    #[test]
    fn an_empty_parcel_lets_the_player_in_without_the_named_spawn_point() {
        let (mut world, player) = landing(Some("roof"), None);

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneReady]);
        assert_eq!(last_named(&world, player), Some(("roof", false)));
    }

    // A scene whose main js could not be fetched fails after it has a context, still at its first
    // tick: the player waiting outside it goes in, as for a scene that failed before it had one.
    #[test]
    fn a_scene_that_failed_with_a_context_lets_the_player_in() {
        let (mut world, player) = landing(
            Some("roof"),
            Some((Some(SceneLoading::Failed), two_spawn_points())),
        );
        let scene = world.resource::<LiveScenes>().scenes["scene"];
        world
            .entity_mut(scene)
            .get_mut::<RendererSceneContext>()
            .unwrap()
            .tick_number = 0;

        world.run_system_once(handle_out_of_world).unwrap();

        assert!(!world.entity(player).contains::<OutOfWorld>());
        assert_eq!(returned(&world), vec![ReturnedToWorld::SceneLoadFailed]);
        // not placed on the spawn point of a scene that never ran
        assert_eq!(
            world.entity(player).get::<Transform>().unwrap().translation,
            Vec3::new(8.0, 0.0, -8.0)
        );
        assert_eq!(last_named(&world, player), Some(("roof", false)));
    }

    /// An app running `teleport_player`, with a player in the world.
    fn teleports() -> (App, Entity) {
        let mut app = App::new();
        app.add_event::<RpcCallEvent>()
            .add_event::<PermissionUsed>()
            .add_event::<ChangeRealmEvent>()
            .add_event::<LoadingEvent>()
            .init_resource::<PermissionManager>()
            .init_resource::<AppConfig>()
            .init_resource::<CurrentRealm>()
            .init_resource::<ScenePointers>()
            .init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .insert_resource(RealmInitialLocation::None)
            .add_systems(Update, teleport_player);
        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                Transform::default(),
                GlobalTransform::default(),
                AvatarDynamicState::default(),
            ))
            .id();
        app.insert_resource(PrimaryPlayerRes(player));
        (app, player)
    }

    /// A teleport the engine itself asks for, as the console's `/teleport` does.
    fn teleport(app: &mut App, to: (i32, i32), realm: Option<&str>, spawn_point: Option<&str>) {
        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::TeleportPlayer {
                to: Some(IVec2::new(to.0, to.1)),
                realm: realm.map(str::to_owned),
                spawn_point: spawn_point.map(str::to_owned),
                response: RpcResultSender::default(),
            }));
        app.update();
    }

    fn landing_spawn_point(app: &App, player: Entity) -> Option<Option<String>> {
        app.world()
            .entity(player)
            .get::<OutOfWorld>()
            .map(|out_of_world| out_of_world.spawn_point().cloned())
    }

    fn realm_changes(app: &App) -> usize {
        app.world().resource::<Events<ChangeRealmEvent>>().len()
    }

    #[test]
    fn a_second_teleport_before_the_first_lands_takes_its_own_spawn_point() {
        let (mut app, player) = teleports();

        teleport(&mut app, (1, 1), None, Some("roof"));
        assert_eq!(
            landing_spawn_point(&app, player),
            Some(Some("roof".to_owned()))
        );

        // still out of world: the second landing names none, and lands where it asked
        teleport(&mut app, (2, 2), None, None);
        assert_eq!(landing_spawn_point(&app, player), Some(None));
        let position = app.world().entity(player).get::<Transform>().unwrap();
        assert_eq!(position.translation.xz(), Vec2::new(40.0, -40.0));
    }

    #[test]
    fn accepted_teleports_report_where_the_player_was_before_placement() {
        let (mut app, _) = teleports();
        teleport(&mut app, (1, 1), None, Some("roof"));
        let mut events = app.world_mut().resource_mut::<Events<LoadingEvent>>();
        let before = events.drain().collect::<Vec<_>>();
        teleport(&mut app, (2, 2), None, None);
        let after = app
            .world_mut()
            .resource_mut::<Events<LoadingEvent>>()
            .drain()
            .collect::<Vec<_>>();
        assert!(
            matches!(&before[..], [LoadingEvent::ParcelRequested(origin)] if origin.source == IVec2::ZERO)
        );
        assert!(
            matches!(&after[..], [LoadingEvent::ParcelRequested(origin)] if origin.source == IVec2::ONE)
        );
    }

    #[test]
    fn a_realm_teleport_keeps_its_spawn_point_for_its_own_landing() {
        let (mut app, player) = teleports();

        // a teleport inside the realm, still loading its scene
        teleport(&mut app, (10, 20), None, None);
        // then one to another realm: the name waits with that realm's landing
        teleport(&mut app, (3, 4), Some("mana.dcl.eth"), Some("door"));

        assert_eq!(landing_spawn_point(&app, player), Some(None));
        assert_eq!(
            *app.world().resource::<RealmInitialLocation>(),
            RealmInitialLocation::Parcel {
                parcel: IVec2::new(3, 4),
                spawn_point: Some("door".to_owned()),
            }
        );
        assert_eq!(realm_changes(&app), 1);
    }

    #[test]
    fn a_teleport_inside_the_realm_does_not_share_a_realm_changes_spawn_point() {
        let (mut app, player) = teleports();

        teleport(&mut app, (3, 4), Some("mana.dcl.eth"), Some("door"));
        // the realm change is still in flight
        teleport(&mut app, (1, 2), None, Some("roof"));

        assert_eq!(
            landing_spawn_point(&app, player),
            Some(Some("roof".to_owned()))
        );
        // the realm change's landing is given up with its name, so its failing later has
        // nothing of the local landing to clear
        assert_eq!(
            *app.world().resource::<RealmInitialLocation>(),
            RealmInitialLocation::None
        );
    }

    #[test]
    fn a_realm_change_without_a_parcel_carries_the_spawn_point_to_the_realms_spawn() {
        let (mut app, _) = teleports();
        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::TeleportPlayer {
                to: None,
                realm: Some("mana.dcl.eth".to_owned()),
                spawn_point: Some("door".to_owned()),
                response: RpcResultSender::default(),
            }));
        app.update();

        assert_eq!(
            *app.world().resource::<RealmInitialLocation>(),
            RealmInitialLocation::Base {
                spawn_point: Some("door".to_owned()),
            }
        );
    }

    #[test]
    fn a_spawn_point_name_too_long_is_refused() {
        let (mut app, player) = teleports();
        let (response, mut answer) = RpcResultSender::channel();
        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::TeleportPlayer {
                to: Some(IVec2::new(1, 1)),
                realm: None,
                spawn_point: Some("x".repeat(MAX_SPAWN_POINT_NAME + 1)),
                response,
            }));
        app.update();

        assert!(
            matches!(answer.try_recv(), Ok(Err(reason)) if reason == spawn_point_name_too_long())
        );
        // refused before anything moved
        assert_eq!(landing_spawn_point(&app, player), None);
        let position = app.world().entity(player).get::<Transform>().unwrap();
        assert_eq!(position.translation, Vec3::ZERO);
        // the longest one allowed goes through
        teleport(
            &mut app,
            (1, 1),
            None,
            Some(&"x".repeat(MAX_SPAWN_POINT_NAME)),
        );
        assert!(landing_spawn_point(&app, player).is_some());
    }

    /// A scene running in `app`, as the HUD's bridge scene when `super_user`, and a teleport of
    /// its own naming `spawn_point`. Returns what the scene is answered.
    fn scene_teleport(
        app: &mut App,
        super_user: bool,
        spawn_point: String,
    ) -> common::rpc::RpcResultReceiver<Result<(), String>> {
        scene_teleport_to(app, super_user, IVec2::new(1, 1), None, Some(spawn_point))
    }

    /// A scene running in `app` on 0,0, as the HUD's bridge scene when `super_user`.
    fn running_scene(app: &mut App, super_user: bool) -> Entity {
        let context = RendererSceneContext::new(
            SceneId::DUMMY,
            "scene".to_owned(),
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
        );
        let mut scene = app.world_mut().spawn(context);
        if super_user {
            scene.insert(SuperUserScene);
        }
        let scene = scene.id();
        app.insert_resource(StartupScenes {
            scenes: vec![StartupScene {
                source: String::new(),
                super_user,
                preview: false,
                hot_reload: None,
                hash: Some("scene".to_owned()),
                failed: false,
                flagged: false,
            }],
        });
        scene
    }

    /// As [`scene_teleport`], to `to` in `realm`.
    fn scene_teleport_to(
        app: &mut App,
        super_user: bool,
        to: IVec2,
        realm: Option<&str>,
        spawn_point: Option<String>,
    ) -> common::rpc::RpcResultReceiver<Result<(), String>> {
        let scene = running_scene(app, super_user);
        let (response, answer) = RpcResultSender::channel();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: "scene".into(),
            },
            call: RpcCall::TeleportPlayer {
                to: Some(to),
                realm: realm.map(str::to_owned),
                spawn_point,
                response,
            },
        });
        app.update();
        answer
    }

    /// An engine teleport to `to` in `realm`, as the console's, the map's or a deep link's, and
    /// what it is answered.
    fn engine_teleport(
        app: &mut App,
        to: IVec2,
        realm: Option<&str>,
    ) -> common::rpc::RpcResultReceiver<Result<(), String>> {
        let (response, answer) = RpcResultSender::channel();
        app.world_mut()
            .send_event(RpcCallEvent::engine(RpcCall::TeleportPlayer {
                to: Some(to),
                realm: realm.map(str::to_owned),
                spawn_point: None,
                response,
            }));
        app.update();
        answer
    }

    #[test]
    fn a_bounded_run_refuses_a_teleport_off_its_parcels() {
        let (mut app, player) = teleports();
        app.insert_resource(PlayerBounds::new(vec![IVec2::ZERO, IVec2::X]));

        // the console's, the map's or a deep link's, and a scene's, the HUD's included
        let mut answers = vec![engine_teleport(&mut app, IVec2::new(5, 5), None)];
        for super_user in [false, true] {
            answers.push(scene_teleport_to(
                &mut app,
                super_user,
                IVec2::new(2, 0),
                None,
                None,
            ));
        }
        for mut answer in answers {
            assert!(matches!(answer.try_recv(), Ok(Err(reason)) if reason == PlayerBounds::HELD));
        }
        assert_eq!(landing_spawn_point(&app, player), None);
        assert!(app
            .world()
            .resource::<PermissionManager>()
            .pending
            .is_empty());
        let position = app.world().entity(player).get::<Transform>().unwrap();
        assert_eq!(position.translation, Vec3::ZERO);

        // one of them lands as asked
        let mut answer = engine_teleport(&mut app, IVec2::X, None);
        assert!(matches!(answer.try_recv(), Ok(Ok(()))));
        assert_eq!(landing_spawn_point(&app, player), Some(None));
    }

    #[test]
    fn a_bounded_run_refuses_every_realm_change_a_teleport_asks_for_whoever_asks() {
        let (mut app, _) = teleports();
        app.insert_resource(PlayerBounds::new(vec![IVec2::ZERO]));

        let mut answer =
            scene_teleport_to(&mut app, false, IVec2::ZERO, Some("mana.dcl.eth"), None);
        assert!(matches!(answer.try_recv(), Ok(Err(reason)) if reason == PlayerBounds::HELD));
        assert!(app
            .world()
            .resource::<PermissionManager>()
            .pending
            .is_empty());
        assert_eq!(realm_changes(&app), 0);

        // the HUD's bridge scene, and the engine (a console teleport), too: the bounds' parcels are
        // this realm's
        let mut answer = scene_teleport_to(&mut app, true, IVec2::ZERO, Some("mana.dcl.eth"), None);
        assert!(matches!(answer.try_recv(), Ok(Err(reason)) if reason == PlayerBounds::HELD));
        engine_teleport(&mut app, IVec2::ZERO, Some("mana.dcl.eth"));
        assert_eq!(realm_changes(&app), 0);
    }

    #[test]
    fn a_bounded_run_refuses_every_scenes_change_realm_the_huds_too() {
        let (mut app, _) = teleports();
        app.add_systems(Update, crate::change_realm);
        app.insert_resource(PlayerBounds::new(vec![IVec2::ZERO]));
        let change_realm = |app: &mut App, super_user| {
            let scene = running_scene(app, super_user);
            let (response, answer) = RpcResultSender::channel();
            app.world_mut().send_event(RpcCallEvent {
                origin: RpcOrigin::Scene {
                    entity: scene,
                    hash: "scene".into(),
                },
                call: RpcCall::ChangeRealm {
                    to: "mana.dcl.eth".to_owned(),
                    message: None,
                    response,
                },
            });
            app.update();
            answer
        };

        let mut answer = change_realm(&mut app, false);
        assert!(matches!(answer.try_recv(), Ok(Err(reason)) if reason == PlayerBounds::HELD));
        assert!(app
            .world()
            .resource::<PermissionManager>()
            .pending
            .is_empty());
        assert_eq!(realm_changes(&app), 0);

        let mut answer = change_realm(&mut app, true);
        assert!(matches!(answer.try_recv(), Ok(Err(reason)) if reason == PlayerBounds::HELD));
        assert_eq!(realm_changes(&app), 0);
    }

    // The HUD's bridge scene asks through the scene API: its permission is granted without
    // asking, and the name stays with its request through the permission check.
    #[test]
    fn a_scenes_teleport_carries_the_spawn_point_it_names() {
        let (mut app, player) = teleports();

        let mut answer = scene_teleport(&mut app, true, "roof".to_owned());

        assert!(matches!(answer.try_recv(), Ok(Ok(()))));
        assert_eq!(
            landing_spawn_point(&app, player),
            Some(Some("roof".to_owned()))
        );
    }

    #[test]
    fn a_scenes_spawn_point_name_too_long_is_refused_before_a_permission_is_asked() {
        let (mut app, player) = teleports();

        // a scene whose teleport the player would be asked about
        let mut answer = scene_teleport(&mut app, false, "x".repeat(MAX_SPAWN_POINT_NAME + 1));

        assert!(
            matches!(answer.try_recv(), Ok(Err(reason)) if reason == spawn_point_name_too_long())
        );
        assert!(app
            .world()
            .resource::<PermissionManager>()
            .pending
            .is_empty());
        assert_eq!(landing_spawn_point(&app, player), None);
    }

    // The schedule the plugin runs: a landing whose scene is ready in the frame a new teleport
    // arrives is placed first, by its own spawn point, and the teleport then moves the player.
    #[test]
    fn a_landing_is_placed_before_a_teleport_arriving_in_the_same_frame() {
        let (mut landed, _) = landing(Some("roof"), Some((None, two_spawn_points())));
        // the scene also covers the parcel the teleport goes to: placed after the move, the old
        // landing would find its spawn point there
        let mut pointers = landed.remove_resource::<ScenePointers>().unwrap();
        pointers.insert(
            IVec2::new(1, 1),
            PointerResult::Exists {
                hash: "scene".to_owned(),
                urn: None,
            },
        );
        let live_scenes = landed.remove_resource::<LiveScenes>().unwrap();
        let wallet = landed.remove_resource::<Wallet>().unwrap();
        let scene = live_scenes.scenes["scene"];
        let context = landed
            .entity_mut(scene)
            .take::<RendererSceneContext>()
            .unwrap();

        let mut app = App::new();
        app.add_event::<RpcCallEvent>()
            .add_event::<PermissionUsed>()
            .add_event::<ChangeRealmEvent>()
            .add_event::<LoadingEvent>()
            .init_resource::<PermissionManager>()
            .init_resource::<AppConfig>()
            .init_resource::<CurrentRealm>()
            .init_resource::<comms::SceneAdmission>()
            .init_resource::<common::structs::PreviewMode>()
            .init_resource::<PortableScenes>()
            .init_resource::<EngineMovementControl>()
            .init_resource::<AvatarMovementInfo>()
            .insert_resource(RealmInitialLocation::None)
            .insert_resource(wallet)
            .init_resource::<Time>()
            .add_systems(Update, landing_systems());
        let scene = app
            .world_mut()
            .spawn((SceneHash("scene".to_owned()), context))
            .id();
        let mut live_scenes = LiveScenes::default();
        live_scenes.scenes.insert("scene".to_owned(), scene);
        app.insert_resource(live_scenes).insert_resource(pointers);
        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                OutOfWorld::at_spawn_point(Some("roof".to_owned())),
                Transform::from_xyz(8.0, 0.0, -8.0),
                GlobalTransform::default(),
                AvatarDynamicState::default(),
            ))
            .id();
        app.insert_resource(PrimaryPlayerRes(player));

        teleport(&mut app, (1, 1), None, None);

        // the old landing found its spawn point, and is over
        assert_eq!(last_named(app.world(), player), Some(("roof", true)));
        // the new one names none, and starts from the parcel it asked for
        assert_eq!(landing_spawn_point(&app, player), Some(None));
        let position = app.world().entity(player).get::<Transform>().unwrap();
        assert_eq!(position.translation.xz(), Vec2::new(24.0, -24.0));
    }
}
