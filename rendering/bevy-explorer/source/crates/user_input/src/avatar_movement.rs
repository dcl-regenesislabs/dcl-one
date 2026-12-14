use std::f32::consts::TAU;

use bevy::{
    diagnostic::FrameCount,
    math::{DVec2, DVec3},
    platform::collections::{HashMap, HashSet},
    prelude::*,
};
use common::{
    dynamics::{landed, PLAYER_COLLIDER_OVERLAP, PLAYER_COLLIDER_RADIUS, PLAYER_GROUND_THRESHOLD},
    inputs::MOVE_SET,
    sets::{PostUpdateSets, SceneSets},
    structs::{
        avatar_tilt_quat, AppConfig, AvatarDynamicState, EngineMovementControl, GroundCarry,
        LocomotionSpeeds, PlayerModifiers, PlayerTeleported, PrimaryPlayerRes, PrimaryUser,
        SceneDrivenAnim, SceneDrivenAnimationFeedback, SceneDrivenAnimationRequest,
        EMOTE_TRANSITION_SECONDS,
    },
};
use dcl_component::{
    proto_components::{
        common::Vector3,
        sdk::components::{
            AvatarAnimationState, ColliderLayer, MovementAnimation, PbAvatarLocomotionSettings,
            PbAvatarMovement, PbAvatarMovementInfo, PbPhysicsCombinedForce,
            PbPhysicsCombinedImpulse,
        },
    },
    DclReader, DclWriter, SceneComponentId, SceneEntityId,
};
use dcl_types::interface::{ComponentPosition, CrdtType};
use input_manager::{InputManager, InputPriority};
use ipfs::{
    ipfs_path::{IpfsPath, IpfsType},
    IpfsAssetServer,
};

use scene_runner::{
    initialize_scene::{PortableScenes, PARCEL_SIZE},
    renderer_context::RendererSceneContext,
    update_world::{
        avatar_modifier_area::InputModifier,
        mesh_collider::{
            ColliderId, PreviousColliderTransform, SceneColliderData, GROUND_COLLISION_MASK,
        },
        AddCrdtInterfaceExt,
    },
    ContainerEntity, ContainingScene, SceneEntity, SceneUpdates,
};

pub struct AvatarMovementPlugin;

impl Plugin for AvatarMovementPlugin {
    fn build(&self, app: &mut App) {
        app.add_crdt_lww_component::<PbAvatarMovement, AvatarMovement>(
            SceneComponentId::AVATAR_MOVEMENT,
            ComponentPosition::EntityOnly,
        );
        app.add_crdt_lww_component::<PbAvatarLocomotionSettings, AvatarLocomotionSettings>(
            SceneComponentId::AVATAR_LOCOMOTION_SETTINGS,
            ComponentPosition::EntityOnly,
        );
        app.add_crdt_lww_component::<PbPhysicsCombinedImpulse, PhysicsCombinedImpulse>(
            SceneComponentId::PHYSICS_COMBINED_IMPULSE,
            ComponentPosition::EntityOnly,
        );
        app.add_crdt_lww_component::<PbPhysicsCombinedForce, PhysicsCombinedForce>(
            SceneComponentId::PHYSICS_COMBINED_FORCE,
            ComponentPosition::EntityOnly,
        );

        app.init_resource::<AvatarMovementInfo>();
        app.init_resource::<GroundCarry>();
        app.add_event::<PlayerTeleported>();
        app.init_resource::<LastMovementStep>();
        app.register_required_components::<PrimaryUser, LocomotionSpeeds>();
        app.register_required_components::<RendererSceneContext, MovementPeriod>();
        app.init_resource::<CollisionPush>();
        app.init_resource::<CentralCollisions>();
        app.init_resource::<PenetrationBounds>();
        app.init_resource::<SceneDrivenAnimationFeedback>();

        app.add_systems(Update, broadcast_movement_info.in_set(SceneSets::Init));

        app.add_systems(
            Update,
            (
                ActivePlayerComponent::<AvatarMovement>::pick_latest_frame_only_by_priority,
                ActivePlayerComponent::<AvatarLocomotionSettings>::pick_by_priority,
                ActivePlayerComponent::<InputModifier>::pick_by_priority,
                update_locomotion_speeds
                    .after(ActivePlayerComponent::<AvatarLocomotionSettings>::pick_by_priority),
                update_priority_scene.after(
                    ActivePlayerComponent::<AvatarMovement>::pick_latest_frame_only_by_priority,
                ),
                update_scene_driven_animation
                    .after(
                        ActivePlayerComponent::<AvatarMovement>::pick_latest_frame_only_by_priority,
                    )
                    .before(avatar::animate::animate)
                    .before(avatar::animate::play_scene_driven_sounds),
                start_movement_periods,
            )
                .in_set(SceneSets::PostLoop),
        );

        app.add_systems(
            PostUpdate,
            (
                apply_rotation,
                apply_ground_collider_movement,
                resolve_collisions,
                apply_impulses,
                apply_movement,
                record_own_movement,
                accumulate_movement_periods,
            )
                .chain()
                .in_set(PostUpdateSets::PlayerUpdate),
        );
    }
}

/// The speeds the active locomotion settings give; a speed they leave unset is the player's own
/// (configured speed with area modifiers).
fn locomotion_speeds(
    base: &PrimaryUser,
    settings: Option<&PbAvatarLocomotionSettings>,
) -> LocomotionSpeeds {
    LocomotionSpeeds {
        walk: settings
            .and_then(|s| s.walk_speed)
            .unwrap_or(base.walk_speed),
        jog: settings.and_then(|s| s.jog_speed).unwrap_or(base.jog_speed),
        run: settings.and_then(|s| s.run_speed).unwrap_or(base.run_speed),
    }
}

/// Keeps the player's [`LocomotionSpeeds`] in step with the active locomotion settings.
fn update_locomotion_speeds(
    mut player: Query<(
        &PrimaryUser,
        Option<&PlayerModifiers>,
        Option<&ActivePlayerComponent<AvatarLocomotionSettings>>,
        &mut LocomotionSpeeds,
    )>,
) {
    for (user, modifiers, active, mut speeds) in player.iter_mut() {
        let base = modifiers.map_or_else(|| user.clone(), |m| m.combine(user));
        let settings = active.map(|a| &a.component.0);
        speeds.set_if_neq(locomotion_speeds(&base, settings));
    }
}

fn update_priority_scene(
    player: Query<&ActivePlayerComponent<AvatarMovement>, With<PrimaryUser>>,
    mut updates: ResMut<SceneUpdates>,
) {
    let scene = player
        .single()
        .ok()
        .map(|active| active.scene())
        .filter(|&e| e != Entity::PLACEHOLDER);

    match scene {
        Some(scene) => {
            updates.priority_scenes.insert("movement_controller", scene);
        }
        None => {
            updates.priority_scenes.remove("movement_controller");
        }
    }
}

// Resolves the active scene's `MovementAnimation.src` against the scene content map
// (path -> content hash) and writes a ready-to-play request onto the primary player's
// `SceneDrivenAnim` component for the avatar animation system to consume.
//
// A held physics suppression does not stop it: the engine moves the avatar itself then and reports
// that velocity (`AvatarMovementInfo::actual_velocity`), and the scene still animates the avatar.
fn update_scene_driven_animation(
    mut commands: Commands,
    player: Query<(Entity, &ActivePlayerComponent<AvatarMovement>), With<PrimaryUser>>,
    scenes: Query<&RendererSceneContext>,
    portables: Res<PortableScenes>,
    ipfas: IpfsAssetServer,
    mut logged_failures: Local<HashSet<String>>,
) {
    let Ok((primary, active)) = player.single() else {
        return;
    };
    let request = (|| {
        let anim = active.component.animation.as_ref()?;
        let scene_ent = active.scene();
        if scene_ent == Entity::PLACEHOLDER {
            return None;
        }
        let ctx = scenes.get(scene_ent).ok()?;
        let ipfs_path = IpfsPath::new(IpfsType::new_content_file(
            ctx.hash.to_string(),
            anim.src.to_lowercase(),
        ));
        let ipfs_ctx = ipfas.ipfs().context.blocking_read();
        let Some(content_hash) = ipfs_path.hash(&ipfs_ctx) else {
            if logged_failures.insert(anim.src.clone()) {
                warn!(
                    "scene-driven movement animation path not found in scene content map: {}",
                    anim.src
                );
            }
            return None;
        };

        // Resolve each scene-relative audio path to a content hash against the same
        // scene content map. Drop (and warn once per src) any path that doesn't resolve.
        let sounds = anim
            .sounds
            .iter()
            .filter_map(|sound_src| {
                let sound_path = IpfsPath::new(IpfsType::new_content_file(
                    ctx.hash.to_string(),
                    sound_src.to_lowercase(),
                ));
                match sound_path.hash(&ipfs_ctx) {
                    Some(h) => Some(h),
                    None => {
                        if logged_failures.insert(sound_src.clone()) {
                            warn!(
                                "scene-driven movement sound path not found in scene content map: {sound_src}"
                            );
                        }
                        None
                    }
                }
            })
            .collect();

        // The `-false` suffix is a fixed part of the scene-emote URN format here;
        // loop behavior is carried separately in SceneDrivenAnimationRequest.r#loop.
        let urn = format!(
            "urn:decentraland:off-chain:scene-emote:{}-{}-false",
            ctx.hash, content_hash
        );
        Some(SceneDrivenAnimationRequest {
            src: anim.src.clone(),
            urn,
            scene_hash: ctx.hash.to_string(),
            content_hash,
            r#loop: anim.r#loop,
            speed: anim.speed,
            idle: anim.idle,
            transition_seconds: anim.transition_seconds.unwrap_or(EMOTE_TRANSITION_SECONDS),
            seek: anim.playback_time,
            sounds,
            movement_scene: is_startup_portable(ctx, &portables),
        })
    })();

    commands
        .entity(primary)
        .try_insert(SceneDrivenAnim { active: request });
}

#[derive(Component, Clone, Debug)]
pub struct AvatarMovement {
    pub velocity: Vec3,
    pub orientation: f32,
    pub ground_direction: Vec3,
    /// set for one frame when a walk_target ends: true = reached target, false = failed
    pub walk_success: Option<bool>,
    /// scene-driven movement animation request; if absent, engine falls back to velocity-based selection
    pub animation: Option<MovementAnimation>,
    /// render-only lean (degrees) composed on top of `orientation`; does not affect physics
    /// or the yaw broadcast to other clients. 0 = upright.
    pub tilt_pitch: f32,
    pub tilt_roll: f32,
}

/// m/s, the fastest a scene's velocity moves the player horizontally, and separately vertically.
/// The movement scene caps the velocity it sends at the same 50 m/s (`MAX_SPEED` in
/// `movement-scene/src/constants.ts`). A timed `movePlayerTo` reports at most this speed too.
pub const MAX_SCENE_SPEED: f32 = 50.0;

impl AvatarMovement {
    /// The velocity a movement step applies: the scene's, with its horizontal part at most
    /// `MAX_SCENE_SPEED` in the same direction and its vertical part at most `MAX_SCENE_SPEED`, or
    /// zero when it is not finite.
    fn requested_velocity(&self) -> Vec3 {
        let Some(velocity) = Some(self.velocity).filter(|velocity| velocity.is_finite()) else {
            return Vec3::ZERO;
        };
        // in f64: an f32 length overflows above about 1.8e19 m/s, and the clamp then gives zero
        let horizontal = DVec2::new(velocity.x.into(), velocity.z.into())
            .clamp_length_max(MAX_SCENE_SPEED.into())
            .as_vec2();
        let vertical = velocity.y.clamp(-MAX_SCENE_SPEED, MAX_SCENE_SPEED);
        Vec3::new(horizontal.x, vertical, horizontal.y)
    }
}

impl Default for AvatarMovement {
    fn default() -> Self {
        Self {
            velocity: Vec3::ZERO,
            orientation: 0.0,
            ground_direction: Vec3::NEG_Y,
            walk_success: None,
            animation: None,
            tilt_pitch: 0.0,
            tilt_roll: 0.0,
        }
    }
}

#[derive(Component, Clone, Debug)]
pub struct AvatarLocomotionSettings(pub(crate) PbAvatarLocomotionSettings);

impl From<PbAvatarLocomotionSettings> for AvatarLocomotionSettings {
    fn from(value: PbAvatarLocomotionSettings) -> Self {
        Self(value)
    }
}

impl FromConfig for AvatarLocomotionSettings {
    fn from_config(config: &AppConfig) -> Self {
        Self(PbAvatarLocomotionSettings {
            walk_speed: Some(config.player_settings.walk_speed),
            jog_speed: Some(config.player_settings.jog_speed),
            run_speed: Some(config.player_settings.run_speed),
            jump_height: Some(config.player_settings.jump_height),
            run_jump_height: Some(config.player_settings.run_jump_height),
            // unset, so that the movement scene keeps its own landing stun. 0 removes the stun
            hard_landing_cooldown: None,
            double_jump_height: None,
            gliding_speed: None,
            gliding_falling_speed: None,
        })
    }
}

impl From<PbAvatarMovement> for AvatarMovement {
    fn from(value: PbAvatarMovement) -> Self {
        Self {
            velocity: value.velocity.unwrap_or_default().world_vec_to_vec3(),
            orientation: value.orientation,
            ground_direction: value
                .ground_direction
                .as_ref()
                .map(Vector3::world_vec_to_vec3)
                .map(Vec3::normalize_or_zero)
                .unwrap_or(Vec3::NEG_Y),
            walk_success: value.walk_success,
            animation: value.animation,
            tilt_pitch: value.tilt_pitch.unwrap_or_default(),
            tilt_roll: value.tilt_roll.unwrap_or_default(),
        }
    }
}

// generic wrapper component that tracks the active provider of singleton player components
// e.g. AvatarMovement, by picking from the highest priority scene or falling back to default
// if none is found.
#[derive(Component)]
pub struct ActivePlayerComponent<C: Component> {
    scene: Entity,
    entity: Entity,
    scene_last_update: u32,
    scene_start_tick: u32,
    scene_is_portable: bool,
    /// Engine dispatch time (`RendererSceneContext::last_sent`) of the scene tick
    /// that produced `component`. Used to reject AvatarMovement that was initiated
    /// before a `movePlayerTo`-imposed facing (and so read a stale transform).
    initiated_at: f64,
    pub component: C,
}

impl<C: Component> ActivePlayerComponent<C> {
    pub fn scene(&self) -> Entity {
        self.scene
    }
}

/// The velocities of the last completed movement step, in SDK world axes. The broadcast to the
/// scenes clears [`AvatarMovementInfo`] before `Update` systems and console commands can read it.
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct LastMovementStep {
    pub requested_velocity: Option<Vector3>,
    /// After collisions. Zero when the step did not move.
    pub actual_velocity: Option<Vector3>,
    /// From SDK forces and impulses.
    pub external_velocity: Option<Vector3>,
}

impl<C: Component + FromConfig> FromConfig for ActivePlayerComponent<C> {
    fn from_config(config: &AppConfig) -> Self {
        Self {
            scene: Entity::PLACEHOLDER,
            entity: Entity::PLACEHOLDER,
            scene_last_update: 0,
            scene_start_tick: 0,
            scene_is_portable: true,
            initiated_at: 0.0,
            component: C::from_config(config),
        }
    }
}

pub trait FromConfig {
    fn from_config(config: &AppConfig) -> Self;
}

impl<T: Default> FromConfig for T {
    fn from_config(_: &AppConfig) -> Self {
        Self::default()
    }
}

#[derive(Component)]
pub struct PhysicsCombinedForce(pub PbPhysicsCombinedForce);

impl From<PbPhysicsCombinedForce> for PhysicsCombinedForce {
    fn from(value: PbPhysicsCombinedForce) -> Self {
        Self(value)
    }
}

#[derive(Component)]
pub struct PhysicsCombinedImpulse(pub PbPhysicsCombinedImpulse);

impl From<PbPhysicsCombinedImpulse> for PhysicsCombinedImpulse {
    fn from(value: PbPhysicsCombinedImpulse) -> Self {
        Self(value)
    }
}

#[derive(Resource, Default)]
pub struct AvatarMovementInfo(pub PbAvatarMovementInfo);

// What was applied to the player since a scene was last sent an update. A scene can miss
// engine frames (its reply lands after the frame's scene-loop deadline), so each scene is
// told about the whole period since it last looked rather than the last frame only.
#[derive(Component, Default)]
pub(crate) struct MovementPeriod {
    time: f64,
    // requested and actual velocity are the latest frame's, not a total: scenes use them to
    // tell whether their own output is what was applied
    requested_velocity: Option<Vector3>,
    actual_velocity: Option<Vector3>,
    external_velocity: Option<Vector3>,
    // how far collision resolution pushed the player, and over how much time. Reported as the
    // mean push velocity, not a total: the engine holds a scene's velocity over the frames the
    // scene misses, so a collider pushing at a steady speed pushes again each frame and a total
    // would report a multiple of that speed
    collision_push: Vec3,
    collision_push_time: f64,
}

// How far this frame's collision resolution pushed the player out of colliders.
#[derive(Resource, Default)]
struct CollisionPush(Vec3);

impl<C: Component + Clone + FromConfig> ActivePlayerComponent<C> {
    // pick from available of any write-time, based on priority
    fn pick_by_priority(
        mut commands: Commands,
        q: Query<(Entity, Ref<C>, &SceneEntity)>,
        mut removed_components: RemovedComponents<C>,
        scenes: Query<&RendererSceneContext>,
        containing_scenes: ContainingScene,
        mut player: Query<&mut ActivePlayerComponent<C>, With<PrimaryUser>>,
        player_res: Res<PrimaryPlayerRes>,
        config: Res<AppConfig>,
    ) {
        let containing_scenes = containing_scenes.get(player_res.0);

        let Ok(mut current_choice) = player.single_mut() else {
            commands
                .entity(player_res.0)
                .try_insert(ActivePlayerComponent::<C>::from_config(&config));
            return;
        };

        // clear current choice if we left the scene or the component was removed
        let current_choice_valid = containing_scenes.contains(&current_choice.scene)
            && !removed_components
                .read()
                .any(|e| e == current_choice.entity);

        if !current_choice_valid {
            *current_choice = FromConfig::from_config(&config);
        }

        // find best choice: parcel first, then portables by most-recently spawned
        for (entity, update, scene_ent) in q.iter().filter(|(_, _, scene_ent)| {
            scene_ent.id == SceneEntityId::PLAYER && containing_scenes.contains(&scene_ent.root)
        }) {
            // skip unchanged
            if current_choice.entity == entity && !update.is_changed() {
                continue;
            }

            let Ok(ctx) = scenes.get(scene_ent.root) else {
                continue;
            };

            // prioritise parcel scenes
            if !current_choice.scene_is_portable && ctx.is_portable {
                continue;
            }

            // prioritise newer portables
            if ctx.is_portable && ctx.start_tick < current_choice.scene_start_tick {
                continue;
            }

            *current_choice = ActivePlayerComponent {
                scene: scene_ent.root,
                entity,
                scene_last_update: ctx.last_update_frame,
                scene_start_tick: ctx.start_tick,
                scene_is_portable: ctx.is_portable,
                initiated_at: ctx.last_sent,
                component: update.clone(),
            };

            debug!("{} chose {}", std::any::type_name::<C>(), ctx.title);
        }
    }

    // pick based on priority, only from scenes that updated the component
    // in the last available scene-tick response
    fn pick_latest_frame_only_by_priority(
        mut commands: Commands,
        q: Query<(Entity, &C, &SceneEntity), Changed<C>>,
        scenes: Query<&RendererSceneContext>,
        containing_scenes: ContainingScene,
        mut player: Query<&mut ActivePlayerComponent<C>, With<PrimaryUser>>,
        player_res: Res<PrimaryPlayerRes>,
        config: Res<AppConfig>,
    ) {
        let containing_scenes = containing_scenes.get(player_res.0);

        let Ok(mut current_choice) = player.single_mut() else {
            commands
                .entity(player_res.0)
                .try_insert(ActivePlayerComponent::<C>::from_config(&config));
            return;
        };

        // clear current choice if we left the scene or it has updated
        let current_choice_valid = containing_scenes.contains(&current_choice.scene)
            && scenes
                .get(current_choice.scene)
                .is_ok_and(|ctx| ctx.last_update_frame == current_choice.scene_last_update);

        if !current_choice_valid {
            *current_choice = FromConfig::from_config(&config);
        }

        // find best choice: parcel first, then portables by most-recently spawned
        for (entity, update, scene_ent) in q.iter().filter(|(_, _, scene_ent)| {
            scene_ent.id == SceneEntityId::PLAYER && containing_scenes.contains(&scene_ent.root)
        }) {
            // prioritise parcel scenes
            if !current_choice.scene_is_portable {
                continue;
            }

            let Ok(ctx) = scenes.get(scene_ent.root) else {
                continue;
            };

            // prioritise newer portables
            if ctx.is_portable && ctx.start_tick <= current_choice.scene_start_tick {
                continue;
            }

            *current_choice = ActivePlayerComponent {
                scene: scene_ent.root,
                entity,
                scene_last_update: ctx.last_update_frame,
                scene_start_tick: ctx.start_tick,
                scene_is_portable: ctx.is_portable,
                initiated_at: ctx.last_sent,
                component: update.clone(),
            };

            debug!("{} chose {}", std::any::type_name::<C>(), ctx.title);
        }
    }
}

pub fn apply_impulses(
    impulses: Query<(&PhysicsCombinedImpulse, &SceneEntity), Changed<PhysicsCombinedImpulse>>,
    forces: Query<(Ref<PhysicsCombinedForce>, &SceneEntity)>,
    player: Res<PrimaryPlayerRes>,
    containing_scenes: ContainingScene,
    mut info: ResMut<AvatarMovementInfo>,
    time: Res<Time>,
) {
    let containing_scenes = containing_scenes.get(player.0);

    for (impulse, entity) in impulses {
        if !containing_scenes.contains(&entity.root) {
            continue;
        }

        info.0.external_velocity =
            Some(info.0.external_velocity.unwrap_or_default() + finite_push(impulse.0.vector));
    }

    for (force, entity) in forces {
        if !containing_scenes.contains(&entity.root) {
            continue;
        }

        info.0.external_velocity = Some(
            info.0.external_velocity.unwrap_or_default()
                + finite_push(force.0.vector) * time.delta_secs(),
        );
    }
}

/// The most one component of a scene's impulse (m/s) or force (m/s²) adds, far past any real push:
/// summed over a scene's entities and the frames between its updates, bounded pushes can't
/// overflow to infinity.
const MAX_PUSH_COMPONENT: f32 = 1e6;

/// A scene's impulse or force, bounded by `MAX_PUSH_COMPONENT`, or none when it is not finite:
/// summed into `external_velocity`, an infinity or NaN would reach every scene's movement info and
/// stay in a movement scene's push speed.
fn finite_push(vector: Option<Vector3>) -> Vector3 {
    let bound = |v: f32| v.clamp(-MAX_PUSH_COMPONENT, MAX_PUSH_COMPONENT);
    vector
        .filter(|v| v.x.is_finite() && v.y.is_finite() && v.z.is_finite())
        .map(|v| Vector3 {
            x: bound(v.x),
            y: bound(v.y),
            z: bound(v.z),
        })
        .unwrap_or_default()
}

// Whether scene-driven movement should be suppressed this frame: either an explicit
// suppression is held (e.g. movePlayerTo interpolation), OR the active AvatarMovement
// was initiated before the most recent movePlayerTo-imposed facing — such a tick read a
// pre-teleport transform, so applying its orientation would clobber the imposed facing.
// Strict `>` (here as `<=` to suppress) treats a same-frame dispatch as stale, since
// `last_sent` is captured before the restricted-action runs and shares the frame's timestamp.
fn movement_suppressed(
    movement_control: &EngineMovementControl,
    movement: &ActivePlayerComponent<AvatarMovement>,
) -> bool {
    movement_control.avatar_physics_suppressed()
        || movement.initiated_at <= movement_control.accept_movement_after
}

// Movement pipeline step 1 (see the PBAvatarMovement proto comment): set the avatar
// orientation from the scene-driven movement info. Kept separate from velocity
// application (`apply_movement`) and ordered ahead of `apply_ground_collider_movement`
// so a rotating ground platform's rotation delta composes onto this orientation rather
// than being overwritten by it.
pub fn apply_rotation(
    mut player: Query<(&mut Transform, &ActivePlayerComponent<AvatarMovement>), With<PrimaryUser>>,
    movement_control: Res<EngineMovementControl>,
) {
    let Ok((mut transform, movement)) = player.single_mut() else {
        return;
    };

    if !movement_suppressed(&movement_control, movement) {
        // Yaw is authoritative (broadcast to other clients, used by physics); tilt is a
        // render-only lean composed on top. `to_euler(YXZ).0` still recovers the yaw.
        transform.rotation = Quat::from_rotation_y(movement.component.orientation / 360.0 * TAU)
            * avatar_tilt_quat(movement.component.tilt_pitch, movement.component.tilt_roll);
    }
}

pub(crate) fn apply_movement(
    mut player: Query<
        (
            Entity,
            &mut Transform,
            &mut AvatarDynamicState,
            &ActivePlayerComponent<AvatarMovement>,
            &mut GroundCollider,
        ),
        With<PrimaryUser>,
    >,
    mut scenes: Query<(Entity, &mut SceneColliderData)>,
    containing_scenes: ContainingScene,
    time_res: Res<Time>,
    mut info: ResMut<AvatarMovementInfo>,
    mut last_step: ResMut<LastMovementStep>,
    movement_control: Res<EngineMovementControl>,
    central: Res<CentralCollisions>,
    penetration_bounds: Res<PenetrationBounds>,
) {
    let Ok((player, mut transform, mut dynamic_state, movement, mut ground)) = player.single_mut()
    else {
        return;
    };
    let around = (movement.component.ground_direction != Vec3::ZERO)
        .then(|| containing_scenes.get_area(player, PLAYER_COLLIDER_RADIUS));
    let moves_with_ground = |scene: Entity| around.as_ref().is_some_and(|a| a.contains(&scene));
    let rose = dynamic_state.velocity.y > 0.0;
    let requested = movement.component.requested_velocity();

    info.0.step_time = time_res.delta_secs();

    // Orientation was already set this frame by `apply_rotation` (pipeline step 1);
    // here we only apply velocity. The same suppression gate still governs velocity.
    let suppress = movement_suppressed(&movement_control, movement);

    if suppress || requested == Vec3::ZERO {
        // Whoever holds the physics suppression moves the avatar and reports its velocity.
        if !movement_control.avatar_physics_suppressed() {
            dynamic_state.velocity = Vec3::ZERO;
        }
        (dynamic_state.ground_height, *ground) =
            find_ground(&mut scenes, transform.translation, moves_with_ground);
        start_jump_on_take_off(&mut dynamic_state, rose, time_res.elapsed_secs_f64());
        end_jump_on_landing(&mut dynamic_state);
        *last_step = LastMovementStep {
            requested_velocity: Some(Vector3::world_vec_from_vec3(&requested)),
            // the velocity the suppression's holder applied this frame, when it reported one
            actual_velocity: info
                .0
                .actual_velocity
                .or(Some(Vector3::world_vec_from_vec3(&Vec3::ZERO))),
            external_velocity: info.0.external_velocity,
        };
        return;
    };

    let disabled = &central.0;

    if !disabled.is_empty() {
        warn!("move disabling {} colliders", disabled.len());
    }

    let mut position = transform.translation.as_dvec3();
    let mut time = time_res.delta_secs_f64();
    let mut velocity = requested.as_dvec3();
    let mut steps = 0;

    // deliberately penetrating (placed here by movePlayerTo, or a collider appeared around
    // us): don't move deeper into whatever we're inside, but otherwise let the scene walk us out
    let PenetrationBounds(eject_min, eject_max) = *penetration_bounds;
    let floor = eject_min.cmpgt(DVec3::ZERO);
    let cap = eject_max.cmplt(DVec3::ZERO);
    velocity = DVec3::select(floor, velocity.max(DVec3::ZERO), velocity);
    velocity = DVec3::select(cap, velocity.min(DVec3::ZERO), velocity);

    // the sweep leaves out what the player is deliberately inside
    let inside: HashMap<Entity, HashSet<ColliderId>> = scenes
        .iter()
        .filter(|(_, collider_data)| !collider_data.avatar_inside().is_empty())
        .map(|(e, collider_data)| (e, collider_data.avatar_inside().clone()))
        .collect();

    while steps < 60 && time > 1e-10 {
        steps += 1;
        let mut step_time = time;
        let mut contact_normal = DVec3::ZERO;
        if movement_control.suppress_clipping.is_empty() {
            for (e, mut collider_data) in scenes.iter_mut() {
                if let Some(hit) = collider_data.cast_avatar_nearest_in_scene(
                    position,
                    velocity,
                    step_time,
                    ColliderLayer::ClPhysics as u32 | GROUND_COLLISION_MASK,
                    false,
                    false,
                    disabled
                        .get(&e)
                        .into_iter()
                        .chain(inside.get(&e))
                        .flatten()
                        .collect(),
                    -PLAYER_COLLIDER_OVERLAP,
                ) {
                    step_time = hit.toi as f64;
                    contact_normal = hit.normal.as_dvec3();
                }
            }
        }

        position += velocity * step_time + contact_normal * PLAYER_COLLIDER_OVERLAP as f64;
        velocity = velocity - (velocity.dot(contact_normal).min(0.0) * contact_normal);
        time -= step_time;
    }

    debug!(
        "move {:.7} + {:.7} = {:.7} ({steps} iterations)",
        transform.translation, requested, position
    );

    info.0.requested_velocity = Some(Vector3::world_vec_from_vec3(&requested));
    info.0.actual_velocity = Some(Vector3::world_vec_from_vec3(
        &actual_velocity(
            transform.translation.as_dvec3(),
            position,
            time_res.delta_secs_f64(),
        )
        .as_vec3(),
    ));
    *last_step = LastMovementStep {
        requested_velocity: info.0.requested_velocity,
        actual_velocity: info.0.actual_velocity,
        external_velocity: info.0.external_velocity,
    };

    let position = position.as_vec3();
    let velocity = velocity.as_vec3();

    transform.translation = position.with_y(position.y.max(0.0));

    // for now we hack in the old dynamic state values for animations
    dynamic_state.velocity = velocity;
    (dynamic_state.ground_height, *ground) =
        find_ground(&mut scenes, transform.translation, moves_with_ground);
    start_jump_on_take_off(&mut dynamic_state, rose, time_res.elapsed_secs_f64());
    end_jump_on_landing(&mut dynamic_state);
}

/// Zero for a step with no elapsed time, such as the first frame.
fn actual_velocity(from: DVec3, to: DVec3, delta: f64) -> DVec3 {
    if delta > 0.0 {
        (to - from) / delta
    } else {
        DVec3::ZERO
    }
}

/// The ground under the player's `feet`, asked of each scene once: the height of the feet above
/// the ground in every scene that can ground the player, and the collider it stands on, the lowest
/// within [`PLAYER_GROUND_THRESHOLD`] in a scene for which `moves_with_ground` holds.
fn find_ground(
    scenes: &mut Query<(Entity, &mut SceneColliderData)>,
    feet: Vec3,
    moves_with_ground: impl Fn(Entity) -> bool,
) -> (f32, GroundCollider) {
    let mut height = feet.y;
    let mut collider = GroundCollider::default();
    let mut collider_height = PLAYER_GROUND_THRESHOLD;
    for (scene, mut collider_data) in scenes.iter_mut() {
        if !collider_data.grounds_avatar(feet.as_dvec3()) {
            continue;
        }
        let Some((above, id)) = collider_data.get_standing_ground(feet) else {
            continue;
        };
        height = height.min(above);
        if above < collider_height && moves_with_ground(scene) {
            if let Some(entity) = collider_data.get_collider_entity(&id) {
                collider_height = above;
                collider = GroundCollider(Some((entity, id, default())));
            }
        }
    }
    (height, collider)
}

/// Record the take-off time when the player rises off the ground, or starts rising again in the
/// air (an air jump): off the ground is not [`landed`], where [`end_jump_on_landing`] stops. `rose`
/// is whether the player rose on the previous step. The engine's ground and the player's vertical
/// speed mark the jump under every scene, whatever clip it plays, so a rise that ends within the
/// landed height, such as walking up a low step, is no jump.
fn start_jump_on_take_off(dynamic_state: &mut AvatarDynamicState, rose: bool, now: f64) {
    let rising = dynamic_state.velocity.y > 0.0;
    let airborne = !landed(dynamic_state.ground_height);
    if rising && airborne && (dynamic_state.jump_time <= 0.0 || !rose) {
        dynamic_state.jump_time = now;
    }
}

/// Forget the take-off time once the player is back on the ground and no longer rising, so that
/// `jump_time` marks a jump in flight (`<= 0.0` for none): the animation's take-off window and the
/// `jump_count` this client broadcasts both read it.
fn end_jump_on_landing(dynamic_state: &mut AvatarDynamicState) {
    if landed(dynamic_state.ground_height) && dynamic_state.velocity.y <= 0.0 {
        dynamic_state.jump_time = -1.0;
    }
}

// Below this an impulse or force sum is no push: a zero `PhysicsCombinedForce` still sets
// `external_velocity`.
const NO_EXTERNAL_VELOCITY: f32 = 1e-3;

// The player's own walking, for analytics: the controller's displacement after collisions, so
// lifts, platforms and walls add nothing. Only a startup portable counts (launch-time, console or
// server-hosted, which includes the default controller); a parcel scene's override, a smart
// wearable or scene-spawned portable, a suppression, an impulse or force this frame, or no
// movement input held leaves none.
fn record_own_movement(
    mut player: Query<
        (
            &mut AvatarDynamicState,
            &ActivePlayerComponent<AvatarMovement>,
        ),
        With<PrimaryUser>,
    >,
    scenes: Query<&RendererSceneContext>,
    portables: Res<PortableScenes>,
    info: Res<AvatarMovementInfo>,
    movement_control: Res<EngineMovementControl>,
    input_manager: InputManager,
) {
    let Ok((mut dynamic_state, movement)) = player.single_mut() else {
        return;
    };
    let startup_controller = scenes
        .get(movement.scene())
        .is_ok_and(|ctx| is_startup_portable(ctx, &portables));
    let pushed = info
        .0
        .external_velocity
        .is_some_and(|v| v.world_vec_to_vec3().length() > NO_EXTERNAL_VELOCITY);
    // a zero request skips `apply_movement`'s solve, leaving `actual_velocity` stale
    let own = startup_controller
        && movement.component.requested_velocity() != Vec3::ZERO
        && !movement_suppressed(&movement_control, movement)
        && !pushed
        && input_manager.get_analog(MOVE_SET, InputPriority::Scene) != Vec2::ZERO;
    let velocity = info
        .0
        .actual_velocity
        .filter(|_| own)
        .map_or(Vec3::ZERO, |v| v.world_vec_to_vec3());
    // `step_time` is this frame's delta, the one `actual_velocity` was divided by
    dynamic_state.own_displacement = velocity * info.0.step_time;
}

/// Whether the scene is a startup portable (launch-time, console or server-hosted), as the default
/// movement scene is.
fn is_startup_portable(scene: &RendererSceneContext, portables: &PortableScenes) -> bool {
    scene.is_portable
        && portables
            .get(&scene.hash)
            .is_some_and(|source| source.is_startup())
}

// (scene entity, collider id) of collider player is standing on
#[derive(Component, Default)]
pub struct GroundCollider(pub Option<(Entity, ColliderId, GlobalTransform)>);

fn apply_ground_collider_movement(
    ground_transforms: Query<(
        &GlobalTransform,
        &PreviousColliderTransform,
        &ContainerEntity,
    )>,
    scenes: Query<&RendererSceneContext>,
    mut player: Query<(&mut Transform, &GroundCollider), With<PrimaryUser>>,
    frame: Res<FrameCount>,
    // mut info: ResMut<AvatarMovementInfo>,
    // time: Res<Time>,
    movement_control: Res<EngineMovementControl>,
    mut carry: ResMut<GroundCarry>,
    // How far the ground has moved the player since the last tick of the ground's scene.
    mut moved_since_tick: Local<Vec3>,
    mut teleports: EventReader<PlayerTeleported>,
) {
    // A teleport leaves the ground the player stood on: what that ground carried it at is not
    // sent from the new place.
    if teleports.read().last().is_some() {
        carry.velocity = Vec3::ZERO;
        *moved_since_tick = Vec3::ZERO;
    }

    if movement_control.avatar_physics_suppressed() {
        carry.velocity = Vec3::ZERO;
        *moved_since_tick = Vec3::ZERO;
        return;
    }

    let Ok((mut transform, GroundCollider(Some((ground_entity, _, _))))) = player.single_mut()
    else {
        carry.velocity = Vec3::ZERO;
        *moved_since_tick = Vec3::ZERO;
        return;
    };

    let Ok((
        new_global_transform,
        PreviousColliderTransform {
            prev_transform,
            updated,
        },
        container,
    )) = ground_transforms.get(*ground_entity)
    else {
        carry.velocity = Vec3::ZERO;
        *moved_since_tick = Vec3::ZERO;
        return;
    };

    if *updated == frame.0 {
        // update rotation
        let rotation_change = new_global_transform.to_scale_rotation_translation().1
            * prev_transform.to_scale_rotation_translation().1.inverse();
        // clamp to x/z plane to avoid twisting around
        let new_facing =
            ((rotation_change * Vec3::from(transform.forward())) * (Vec3::X + Vec3::Z)).normalize();
        transform.look_to(new_facing, Vec3::Y);

        // calculate updated translation
        let player_global_transform = GlobalTransform::from(*transform);
        let relative_position = player_global_transform.reparented_to(prev_transform);
        let new_transform = new_global_transform.mul_transform(relative_position);
        let new_translation = new_transform.translation();

        debug!(
            "ground collider {} + ? = {}",
            transform.translation, new_translation
        );

        let moved = new_translation - transform.translation;
        if moved.length() < 5.0 {
            // don't add ground collider movement to external_velocity, else we bounce/slide off everything
            transform.translation = new_translation;
            *moved_since_tick += moved;
        } else {
            debug!("skipped");
        }
    }

    // On a frame the ground's scene ticked, the carry becomes the ground's move over that tick,
    // over the tick's length; on any other frame it stays as it was.
    if let Ok(scene) = scenes.get(container.root) {
        if scene.last_update_frame == frame.0 && scene.last_update_dt > 0.0 {
            carry.velocity = *moved_since_tick / scene.last_update_dt as f32;
            *moved_since_tick = Vec3::ZERO;
        }
    }
}

/// The per-axis push-out bounds (min, max) that the colliders the player is deliberately inside
/// ([`SceneColliderData::avatar_inside`]: the ones `movePlayerTo` placed it in and the ones that
/// appeared around it) would give at the player's position, refreshed each frame by
/// `resolve_collisions`. `min.axis > 0` means the way out is +axis; `apply_movement` stops the
/// velocity that would take the player further in. A collider across the capsule's centre line
/// gives none.
#[derive(Resource, Clone, Copy)]
pub(crate) struct PenetrationBounds(DVec3, DVec3);

impl Default for PenetrationBounds {
    fn default() -> Self {
        Self(DVec3::NEG_INFINITY, DVec3::INFINITY)
    }
}

/// On the player: a scene put it where it stands (`movePlayerTo`), or a scene's move of it was
/// cut short. It is deliberately inside every collider it overlaps enough to need correcting;
/// `resolve_collisions` takes them in, once the colliders the scene moved in the same tick are
/// where their entities are, and removes this.
#[derive(Component)]
pub struct PlacedByScene;

// (scene entity -> collider ids) intersecting the avatar's central segment, at the
// post-depenetration position, that the player is not deliberately inside
// (`SceneColliderData::avatar_inside`): a collider that came to be there some other way, such as
// one that moved onto the player. Computed once in `resolve_collisions`; `apply_movement`
// excludes them from the sweep since they can't be resolved by pushing out. Unlike the ones the
// player is deliberately inside, they push again as soon as they no longer cross the centre
// line, and that push is reported.
#[derive(Resource, Default)]
pub struct CentralCollisions(HashMap<Entity, HashSet<ColliderId>>);

fn resolve_collisions(
    mut commands: Commands,
    mut player: Query<
        (
            Entity,
            &mut Transform,
            &ActivePlayerComponent<AvatarMovement>,
            Has<PlacedByScene>,
        ),
        With<PrimaryUser>,
    >,
    mut scenes: Query<(Entity, &mut SceneColliderData)>,
    mut push: ResMut<CollisionPush>,
    time: Res<Time>,
    movement_control: Res<EngineMovementControl>,
    mut central: ResMut<CentralCollisions>,
    mut penetration_bounds: ResMut<PenetrationBounds>,
) {
    if !movement_control.suppress_clipping.is_empty()
        || movement_control.avatar_physics_suppressed()
    {
        // `movePlayerTo` marks the player as placed when an interpolated move ends or is
        // cancelled, and the mark waits for the next frame that is not suppressed
        for (_, mut collider_data) in scenes.iter_mut() {
            collider_data.forget_appeared();
        }
        *penetration_bounds = default();
        return;
    }

    let Ok((player, mut transform, movement, placed)) = player.single_mut() else {
        return;
    };
    if placed {
        commands.entity(player).remove::<PlacedByScene>();
    }

    // What the player is deliberately inside: a collider leaves once the player no longer
    // overlaps it enough to need correcting, and one that appeared around the player, or any
    // when a scene has just placed the player, joins. One
    // that goes for a frame (a gltf reload drops its colliders before it registers the
    // replacements under the same ids) leaves and comes back as one that appeared.
    let mut translation = transform.translation.as_dvec3();
    let mut bounds = PenetrationBounds::default();
    for (_, mut collider_data) in scenes.iter_mut() {
        if !collider_data.reaches_avatar(translation) {
            collider_data.clear_avatar_inside();
            continue;
        }
        let (scene_min, scene_max) = collider_data.update_avatar_inside(translation, placed);
        bounds = PenetrationBounds(bounds.0.max(scene_min), bounds.1.min(scene_max));
    }
    *penetration_bounds = bounds;

    // Of the way out of those colliders, only the way up is taken, and only once the scene
    // starts moving us: a floor sink self-heals on the first step, a shallow seat pops us up when
    // we stand. It is the player's own movement, not a collider's push, so it is not reported.
    let v = movement.component.velocity;
    let moving = v.x != 0.0 || v.z != 0.0 || v.y > 0.0;
    if moving && bounds.0.y > 0.0 {
        debug!("deliberate penetration: lifted {:.4}", bounds.0.y);
        transform.translation.y += bounds.0.y as f32;
        translation = transform.translation.as_dvec3();
    }

    let mut constraint_min = DVec3::NEG_INFINITY;
    let mut constraint_max = DVec3::INFINITY;

    let mut prev = DVec3::INFINITY;
    let mut current_offset = DVec3::ZERO;
    let mut iteration = 0;
    while (prev - current_offset).length() > PLAYER_COLLIDER_OVERLAP as f64 * 0.01 && iteration < 60
    {
        prev = current_offset;

        let position = translation + current_offset;
        for (_, mut collider_data) in scenes.iter_mut() {
            if !collider_data.reaches_avatar(position) {
                continue;
            }
            // Note: collisions that intersect the avatar central segment are automatically excluded here
            let (scene_min, scene_max) = collider_data.avatar_constraints(position);

            constraint_min = constraint_min.max(scene_min + current_offset);
            constraint_max = constraint_max.min(scene_max + current_offset);
        }

        // vertical: satisfy floor over ceiling
        current_offset.y = current_offset.y.min(constraint_max.y).max(constraint_min.y);

        // x/z: average if squashed
        if constraint_min.x > constraint_max.x {
            current_offset.x = (constraint_min.x + constraint_max.x) * 0.5;
        } else {
            current_offset.x = current_offset.x.clamp(constraint_min.x, constraint_max.x);
        }

        if constraint_min.z > constraint_max.z {
            current_offset.z = (constraint_min.z + constraint_max.z) * 0.5;
        } else {
            current_offset.z = current_offset.z.clamp(constraint_min.z, constraint_max.z);
        }

        iteration += 1;
    }

    if (constraint_min, constraint_max) != (DVec3::NEG_INFINITY, DVec3::INFINITY) {
        debug!(
            "constraining {:.7} to ({:.7}, {:.7}) -> {:.7} ({iteration} iterations)",
            transform.translation,
            constraint_min,
            constraint_max,
            transform.translation + current_offset.as_vec3()
        );
    }

    let current_offset = current_offset.as_vec3();

    if current_offset != Vec3::ZERO {
        push.0 = current_offset;
        debug!(
            "depenetration external velocity {:.4}",
            current_offset / time.delta_secs()
        );

        transform.translation += current_offset;
    }

    central.0 = scenes
        .iter_mut()
        .filter(|(_, collider_data)| collider_data.reaches_avatar(transform.translation.as_dvec3()))
        .flat_map(|(scene, mut collider_data)| {
            let mut results =
                collider_data.avatar_central_collisions(transform.translation.as_dvec3());
            let inside = collider_data.avatar_inside();
            results.retain(|id| !inside.contains(id));
            if results.is_empty() {
                None
            } else {
                Some((scene, results))
            }
        })
        .collect();
}

fn broadcast_movement_info(
    mut info: ResMut<AvatarMovementInfo>,
    active_components: Query<
        (
            Option<&ActivePlayerComponent<AvatarLocomotionSettings>>,
            Option<&ActivePlayerComponent<InputModifier>>,
        ),
        With<PrimaryUser>,
    >,
    feedback: Res<SceneDrivenAnimationFeedback>,
    mut scenes: Query<(&mut RendererSceneContext, &MovementPeriod)>,
    time: Res<Time>,
    mut buf: Local<Vec<u8>>,
) {
    let (maybe_locomotion, maybe_modifier) = active_components.single().unwrap_or_default();

    info.0.active_avatar_locomotion_settings = maybe_locomotion.map(|l| l.component.0.clone());
    info.0.active_input_modifier = maybe_modifier.and_then(|l| l.component.0.clone());
    info.0.active_animation_state = feedback.state.as_ref().map(|s| AvatarAnimationState {
        src: s.src.clone(),
        r#loop: s.r#loop,
        speed: s.speed,
        idle: s.idle,
        playback_time: s.playback_time,
        duration: s.duration,
        loop_count: s.loop_count,
    });

    // the velocity a scene writes this tick is applied over this frame's delta
    info.0.step_time = time.delta_secs();

    debug!("broadcast {:?}", info.0);

    for (mut context, period) in scenes.iter_mut() {
        let mut scene_info = info.0.clone();
        scene_info.previous_step_time = period.time as f32;
        scene_info.requested_velocity = period.requested_velocity;
        scene_info.actual_velocity = period.actual_velocity;
        scene_info.external_velocity = if period.collision_push_time > 0.0 {
            let push = period.collision_push / period.collision_push_time as f32;
            Some(period.external_velocity.unwrap_or_default() + Vector3::world_vec_from_vec3(&push))
        } else {
            period.external_velocity
        };
        // walk_target is a world-space position, scenes read it relative to their origin
        if let Some(target) = scene_info.walk_target.as_mut() {
            target.x -= context.base.x as f32 * PARCEL_SIZE;
            target.z -= context.base.y as f32 * PARCEL_SIZE;
        }

        buf.clear();
        DclWriter::new(&mut buf).write(&scene_info);
        context.crdt_store.force_update(
            SceneComponentId::AVATAR_MOVEMENT_INFO,
            CrdtType::LWW_ANY,
            SceneEntityId::PLAYER,
            Some(&mut DclReader::new(&buf)),
        );
    }

    info.0 = PbAvatarMovementInfo {
        step_time: time.delta_secs(),
        previous_step_time: 0.0,
        requested_velocity: None,
        actual_velocity: None,
        external_velocity: None,
        active_avatar_locomotion_settings: None,
        active_input_modifier: None,
        walk_target: None,
        walk_threshold: None,
        active_animation_state: None,
    }
}

// A scene that was sent an update this frame has seen everything applied so far, so its
// period starts again.
fn start_movement_periods(
    mut scenes: Query<(&RendererSceneContext, &mut MovementPeriod)>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    for (context, mut period) in scenes.iter_mut() {
        if context.last_sent == now {
            *period = default();
        }
    }
}

fn accumulate_movement_periods(
    mut periods: Query<&mut MovementPeriod>,
    info: Res<AvatarMovementInfo>,
    mut push: ResMut<CollisionPush>,
    time: Res<Time>,
) {
    let dt = time.delta_secs_f64();
    let push = std::mem::take(&mut push.0);
    for mut period in periods.iter_mut() {
        period.time += dt;
        period.requested_velocity = info.0.requested_velocity;
        period.actual_velocity = info.0.actual_velocity;
        if let Some(external) = info.0.external_velocity.as_ref() {
            period.external_velocity =
                Some(period.external_velocity.unwrap_or_default() + *external);
        }
        if push != Vec3::ZERO {
            period.collision_push += push;
            period.collision_push_time += dt;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::{TimePlugin, TimeUpdateStrategy};
    use common::structs::EngineMovementControl;
    use scene_runner::update_world::mesh_collider::ColliderId;

    fn set_velocity(app: &mut App, player: Entity, velocity: Vec3) {
        app.world_mut()
            .get_mut::<ActivePlayerComponent<AvatarMovement>>(player)
            .unwrap()
            .component
            .velocity = velocity;
    }

    /// `apply_movement` over a floor with its top at y 0, with the player still at `start`. The
    /// steps last 20 ms, except the first, which has no elapsed time.
    fn movement_app(start: Vec3) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(20),
            ))
            .init_resource::<AvatarMovementInfo>()
            .init_resource::<LastMovementStep>()
            .init_resource::<CentralCollisions>()
            .init_resource::<PenetrationBounds>()
            .insert_resource(EngineMovementControl {
                accept_movement_after: -1.0,
                ..default()
            })
            .add_systems(PostUpdate, apply_movement);
        add_scene_resources(&mut app);
        let mut colliders = SceneColliderData::default();
        let id = ColliderId::new(SceneEntityId::ROOT, None, 0);
        colliders.set_wall(
            &id,
            Vec3::new(start.x, -0.5, start.z),
            Vec3::new(50.0, 0.5, 50.0),
            Quat::IDENTITY,
        );
        app.world_mut().spawn(colliders);
        let movement = ActivePlayerComponent::<AvatarMovement>::from_config(&default());
        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                movement,
                AvatarDynamicState::default(),
                GroundCollider::default(),
                Transform::from_translation(start),
            ))
            .id();
        (app, player)
    }

    fn add_scene_resources(app: &mut App) {
        use scene_runner::initialize_scene::{LiveScenes, PortableScenes, ScenePointers};

        app.init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .init_resource::<ScenePointers>();
    }

    fn run_for(app: &mut App, player: Entity, velocity: Vec3, frames: usize) -> Vec3 {
        set_velocity(app, player, velocity);
        for _ in 0..frames {
            app.update();
        }
        app.world().get::<Transform>(player).unwrap().translation
    }

    #[test]
    fn a_scene_velocity_that_is_not_finite_moves_nothing() {
        for velocity in [
            Vec3::NAN,
            Vec3::new(f32::INFINITY, 0.0, 0.0),
            Vec3::new(0.0, 0.0, f32::NEG_INFINITY),
        ] {
            // `record_own_movement` counts no own movement either
            let movement = AvatarMovement {
                velocity,
                ..default()
            };
            assert_eq!(movement.requested_velocity(), Vec3::ZERO, "{velocity}");
            let start = Vec3::new(8.0, 0.0, -8.0);
            let (mut app, player) = movement_app(start);
            app.update();
            let end = run_for(&mut app, player, velocity, 3);
            assert_eq!(end, start, "{velocity}");
        }
    }

    #[test]
    fn a_scene_velocity_over_the_cap_moves_the_player_at_the_cap() {
        let requested = |velocity: Vec3| {
            AvatarMovement {
                velocity,
                ..default()
            }
            .requested_velocity()
        };
        let fast = Vec3::new(300.0, 0.0, 400.0);
        let capped = requested(fast);
        assert!((capped.length() - MAX_SCENE_SPEED).abs() < 1e-4, "{capped}");
        assert!(
            capped.normalize().abs_diff_eq(fast.normalize(), 1e-6),
            "{capped}"
        );
        // horizontal and vertical are capped apart: a vertical cap leaves the horizontal part alone
        let falling = requested(Vec3::new(30.0, -500.0, 40.0));
        assert_eq!(falling, Vec3::new(30.0, -MAX_SCENE_SPEED, 40.0));
        assert_eq!(
            requested(Vec3::new(0.0, 500.0, 0.0)),
            Vec3::Y * MAX_SCENE_SPEED
        );
        let both = requested(Vec3::new(300.0, -500.0, 400.0));
        assert!(
            both.abs_diff_eq(capped.with_y(-MAX_SCENE_SPEED), 1e-4),
            "{both}"
        );
        // a length that overflows f32 still keeps the horizontal direction
        let huge = requested(Vec3::new(3e30, 1e30, 4e30));
        assert!(
            huge.abs_diff_eq(capped.with_y(MAX_SCENE_SPEED), 1e-4),
            "{huge}"
        );
        let slow = Vec3::new(3.0, 1.0, -4.0);
        assert_eq!(requested(slow), slow);

        let start = Vec3::new(8.0, 0.0, -8.0);
        let moved = |velocity: Vec3| {
            let (mut app, player) = movement_app(start);
            app.update();
            run_for(&mut app, player, velocity, 3) - start
        };
        let at_cap = moved(fast.normalize() * MAX_SCENE_SPEED);
        assert!(at_cap.length() > 0.0);
        assert!(moved(fast).abs_diff_eq(at_cap, 1e-4), "{at_cap}");
    }

    #[test]
    fn a_scene_push_that_is_not_finite_adds_nothing() {
        let finite = Vector3 {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        };
        assert_eq!(finite_push(Some(finite)), finite);
        assert_eq!(finite_push(None), Vector3::default());
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for push in [
                Vector3 { x: bad, ..finite },
                Vector3 { y: bad, ..finite },
                Vector3 { z: bad, ..finite },
            ] {
                assert_eq!(finite_push(Some(push)), Vector3::default(), "{push:?}");
            }
        }
    }

    #[test]
    fn huge_scene_pushes_add_up_to_a_finite_velocity() {
        let huge = Vector3 {
            x: 3e38,
            y: -3e38,
            z: 1.0,
        };
        let bounded = finite_push(Some(huge));
        assert_eq!(
            bounded,
            Vector3 {
                x: MAX_PUSH_COMPONENT,
                y: -MAX_PUSH_COMPONENT,
                z: 1.0,
            }
        );
        // two such impulses in one frame, as `apply_impulses` sums them, stay finite
        let sum = bounded + finite_push(Some(huge));
        assert!(sum.x.is_finite() && sum.y.is_finite(), "{sum:?}");
    }

    #[test]
    fn without_a_scene_setting_the_hard_landing_cooldown_reaches_scenes_unset() {
        let settings = AvatarLocomotionSettings::from_config(&default()).0;
        assert_eq!(settings.hard_landing_cooldown, None);
        assert!(settings.walk_speed.is_some() && settings.jump_height.is_some());
    }

    #[test]
    fn unset_locomotion_speeds_use_the_players_own() {
        let base = PrimaryUser {
            walk_speed: 3.0,
            jog_speed: 7.0,
            run_speed: 9.0,
            ..Default::default()
        };
        assert_eq!(
            locomotion_speeds(&base, None),
            LocomotionSpeeds {
                walk: 3.0,
                jog: 7.0,
                run: 9.0
            }
        );
        let settings = PbAvatarLocomotionSettings {
            walk_speed: Some(1.0),
            run_speed: Some(20.0),
            ..Default::default()
        };
        assert_eq!(
            locomotion_speeds(&base, Some(&settings)),
            LocomotionSpeeds {
                walk: 1.0,
                jog: 7.0,
                run: 20.0
            }
        );
    }

    fn velocity_of(app: &App, player: Entity) -> Vec3 {
        app.world()
            .get::<AvatarDynamicState>(player)
            .unwrap()
            .velocity
    }

    fn hold_physics(app: &mut App, held: bool) {
        let mut control = app.world_mut().resource_mut::<EngineMovementControl>();
        if held {
            control.suppress_avatar_physics.insert("test");
        } else {
            control.suppress_avatar_physics.remove("test");
        }
    }

    #[test]
    fn a_held_physics_suppression_leaves_the_velocity_to_its_holder() {
        let start = Vec3::new(8.0, 0.0, -8.0);
        let moved_at = Vec3::new(3.0, 0.0, 0.0);
        let (mut app, player) = movement_app(start);
        app.update();
        hold_physics(&mut app, true);
        app.world_mut()
            .get_mut::<AvatarDynamicState>(player)
            .unwrap()
            .velocity = moved_at;

        // the holder also reports the velocity it applied, as a timed `movePlayerTo` does
        let reported = Some(Vector3::world_vec_from_vec3(&moved_at));
        app.world_mut()
            .resource_mut::<AvatarMovementInfo>()
            .0
            .actual_velocity = reported;

        // the scene's own velocity is applied to neither the position nor the reported velocity
        let end = run_for(&mut app, player, Vec3::new(0.0, 0.0, 5.0), 3);
        assert_eq!(end, start);
        assert_eq!(velocity_of(&app, player), moved_at);
        // and the step leaves the holder's report as it is, with no requested velocity beside
        // it; the debug panel's last step shows the same applied velocity
        let info = &app.world().resource::<AvatarMovementInfo>().0;
        assert_eq!(info.actual_velocity, reported);
        assert_eq!(info.requested_velocity, None);
        assert_eq!(
            app.world().resource::<LastMovementStep>().actual_velocity,
            reported
        );

        // nor does a scene that asks for no movement clear it
        run_for(&mut app, player, Vec3::ZERO, 1);
        assert_eq!(velocity_of(&app, player), moved_at);

        // once released, the step reports its own again
        hold_physics(&mut app, false);
        run_for(&mut app, player, Vec3::ZERO, 1);
        assert_eq!(velocity_of(&app, player), Vec3::ZERO);
    }

    /// The ground's carry stays as it was between ticks of the ground's scene, and a teleport
    /// clears it.
    #[test]
    fn a_teleport_clears_what_the_ground_carried_the_player_at() {
        let mut app = App::new();
        app.init_resource::<FrameCount>()
            .init_resource::<EngineMovementControl>()
            .add_event::<PlayerTeleported>()
            .insert_resource(GroundCarry { velocity: Vec3::X })
            .add_systems(PostUpdate, apply_ground_collider_movement);
        let root = app.world_mut().spawn_empty().id();
        let ground = app
            .world_mut()
            .spawn((
                GlobalTransform::IDENTITY,
                PreviousColliderTransform {
                    prev_transform: GlobalTransform::IDENTITY,
                    updated: u32::MAX,
                },
                ContainerEntity {
                    container: root,
                    root,
                    container_id: SceneEntityId::ROOT,
                },
            ))
            .id();
        let id = ColliderId::new(SceneEntityId::ROOT, None, 0);
        app.world_mut().spawn((
            PrimaryUser::default(),
            Transform::default(),
            GroundCollider(Some((ground, id, GlobalTransform::IDENTITY))),
        ));
        let carry = |app: &App| app.world().resource::<GroundCarry>().velocity;

        app.update();
        assert_eq!(carry(&app), Vec3::X);

        app.world_mut().send_event(PlayerTeleported {
            position: Vec3::ZERO,
        });
        app.update();
        assert_eq!(carry(&app), Vec3::ZERO);
    }

    #[test]
    fn a_tick_from_before_an_imposed_facing_stops_the_avatar() {
        let start = Vec3::new(8.0, 0.0, -8.0);
        let (mut app, player) = movement_app(start);
        app.update();
        run_for(&mut app, player, Vec3::new(2.0, 0.0, 0.0), 2);
        assert_ne!(velocity_of(&app, player), Vec3::ZERO);

        // the scene's tick was sent at 0: one sent no later than this is stale
        app.world_mut()
            .resource_mut::<EngineMovementControl>()
            .accept_movement_after = 0.0;
        let held = app.world().get::<Transform>(player).unwrap().translation;
        let end = run_for(&mut app, player, Vec3::new(2.0, 0.0, 0.0), 1);
        assert_eq!(end, held);
        assert_eq!(velocity_of(&app, player), Vec3::ZERO);
    }

    /// `update_scene_driven_animation` for a player whose controller scene asks for `Walk.glb`,
    /// which the scene's content holds.
    fn scene_animation_app() -> (App, Entity) {
        use bevy::asset::io::memory::{Dir, MemoryAssetReader};
        use ipfs::{ContentMap, IpfsIo, IpfsResource};

        let mut app = App::new();
        let ipfs = IpfsIo::new(
            false,
            Box::new(MemoryAssetReader {
                root: Dir::default(),
            }),
            None,
            Default::default(),
            1,
            tokio::sync::mpsc::unbounded_channel().0,
        );
        ipfs.add_collection(
            "scene".to_owned(),
            ContentMap::from_content([("Walk.glb".to_owned(), "bafywalk".to_owned())]),
            None,
            None,
        );
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .insert_resource(IpfsResource {
                inner: std::sync::Arc::new(ipfs),
            })
            .init_resource::<PortableScenes>()
            .init_resource::<EngineMovementControl>()
            .add_systems(Update, update_scene_driven_animation);

        let scene = app.world_mut().spawn_empty().id();
        let context = RendererSceneContext::new(
            dcl_types::SceneId(scene),
            "scene".to_owned(),
            String::new(),
            true,
            0,
            String::new(),
            IVec2::ZERO,
            default(),
            Vec::new(),
            default(),
            Vec::new(),
            scene,
            0.0,
            false,
            "",
            false,
            false,
        );
        app.world_mut().entity_mut(scene).insert(context);

        let mut movement = ActivePlayerComponent::<AvatarMovement>::from_config(&default());
        movement.scene = scene;
        movement.component.animation = Some(MovementAnimation {
            src: "Walk.glb".to_owned(),
            r#loop: true,
            speed: 1.0,
            ..default()
        });
        let player = app
            .world_mut()
            .spawn((PrimaryUser::default(), movement))
            .id();
        (app, player)
    }

    fn requested_animation(app: &App, player: Entity) -> Option<String> {
        app.world()
            .get::<SceneDrivenAnim>(player)
            .unwrap()
            .active
            .as_ref()
            .map(|request| request.src.clone())
    }

    #[test]
    fn a_held_physics_suppression_still_requests_the_scene_animation() {
        let (mut app, player) = scene_animation_app();
        app.update();
        assert_eq!(
            requested_animation(&app, player).as_deref(),
            Some("Walk.glb")
        );

        hold_physics(&mut app, true);
        app.update();
        assert_eq!(
            requested_animation(&app, player).as_deref(),
            Some("Walk.glb")
        );

        hold_physics(&mut app, false);
        app.update();
        assert_eq!(
            requested_animation(&app, player).as_deref(),
            Some("Walk.glb")
        );
    }
}

#[cfg(test)]
mod scene_reach_tests;

#[cfg(test)]
mod jump_tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;
    /// The movement scene's deceleration of a jump's rise (`JUMP_RISE_DECEL`).
    const RISE_DECEL: f32 = 40.0;

    fn state(ground_height: f32, vertical_velocity: f32) -> AvatarDynamicState {
        AvatarDynamicState {
            velocity: Vec3::new(0.0, vertical_velocity, 0.0),
            ground_height,
            jump_time: 5.0,
            ..default()
        }
    }

    /// Movement steps at 60 frames a second, with the jump rules as `apply_movement` applies them.
    #[derive(Default)]
    struct Steps {
        state: AvatarDynamicState,
        frame: u32,
    }

    impl Steps {
        /// One step at `vertical_velocity`, ending `ground_height` over the ground. Returns the
        /// jump time after the step.
        fn step(&mut self, vertical_velocity: f32, ground_height: f32) -> f64 {
            self.frame += 1;
            let rose = self.state.velocity.y > 0.0;
            self.state.velocity.y = vertical_velocity;
            self.state.ground_height = ground_height;
            start_jump_on_take_off(&mut self.state, rose, f64::from(self.frame) * f64::from(DT));
            end_jump_on_landing(&mut self.state);
            self.state.jump_time
        }

        /// The rise of a jump of `height` from the ground, as the movement scene launches it.
        /// Returns the jump time after each step.
        fn rise(&mut self, height: f32) -> Vec<f64> {
            let mut vertical_velocity = (2.0 * height * RISE_DECEL).sqrt();
            let mut ground_height = 0.0;
            let mut jump_times = vec![];
            while vertical_velocity > 0.0 {
                ground_height += vertical_velocity * DT;
                jump_times.push(self.step(vertical_velocity, ground_height));
                vertical_velocity -= RISE_DECEL * DT;
            }
            jump_times
        }
    }

    #[test]
    fn landing_ends_the_jump_in_flight() {
        let mut landed = state(0.0, 0.0);
        end_jump_on_landing(&mut landed);
        assert!(landed.jump_time <= 0.0);
    }

    #[test]
    fn the_take_off_frame_and_the_flight_keep_the_jump() {
        // still within the grounded height on the frame the jump starts, but rising
        let mut taking_off = state(0.1, 11.0);
        end_jump_on_landing(&mut taking_off);
        assert_eq!(taking_off.jump_time, 5.0);

        let mut airborne = state(1.5, -3.0);
        end_jump_on_landing(&mut airborne);
        assert_eq!(airborne.jump_time, 5.0);
    }

    /// The take-off time a jump of `height` records, and checks that the rise keeps it.
    fn take_off_of_a_jump(height: f32) -> f64 {
        let jump_times = Steps::default().rise(height);
        let take_off = jump_times
            .iter()
            .copied()
            .find(|&time| time > 0.0)
            .expect("the jump records its take-off");
        assert!(
            jump_times
                .iter()
                .skip_while(|&&time| time <= 0.0)
                .all(|&time| time == take_off),
            "{jump_times:?}"
        );
        take_off
    }

    #[test]
    fn a_jump_records_its_take_off_whatever_its_height() {
        // the default jump, and a lower one a scene's locomotion settings may ask for
        assert!(take_off_of_a_jump(1.0) < 0.1);
        assert!(take_off_of_a_jump(0.5) < 0.1);
    }

    #[test]
    fn rising_on_the_ground_is_no_jump() {
        // following the ground up a slope or a step
        let mut walking = state(0.0, 3.0);
        walking.jump_time = -1.0;
        start_jump_on_take_off(&mut walking, true, 9.0);
        assert!(walking.jump_time <= 0.0);
    }

    #[test]
    fn walking_up_a_step_within_the_landed_height_is_no_jump() {
        // the feet measure to the floor below until they are over the step
        let mut steps = Steps::default();
        for n in 1..=3 {
            let jump_time = steps.step(3.0, 0.05 * n as f32);
            assert!(jump_time <= 0.0, "{n}: {jump_time}");
        }
        assert!(steps.step(0.0, 0.0) <= 0.0);
    }

    #[test]
    fn an_air_jump_records_a_new_take_off() {
        // the air jump holds the height, then launches
        let mut hovering = state(1.5, 0.0);
        start_jump_on_take_off(&mut hovering, false, 6.0);
        assert_eq!(hovering.jump_time, 5.0);

        let mut launched = state(1.5, 8.0);
        start_jump_on_take_off(&mut launched, false, 6.2);
        assert_eq!(launched.jump_time, 6.2);

        let mut rising = state(2.0, 6.0);
        rising.jump_time = 6.2;
        start_jump_on_take_off(&mut rising, true, 6.3);
        assert_eq!(rising.jump_time, 6.2);
    }

    #[test]
    fn a_jump_and_its_air_jump_record_their_take_offs_until_the_landing() {
        let mut steps = Steps::default();
        let first = steps.rise(1.0);
        let take_off = first[first.len() - 1];
        assert!(take_off > 0.0);
        assert_eq!(steps.step(-2.0, 1.2), take_off);
        // the air jump holds the height, then launches
        assert_eq!(steps.step(0.0, 1.2), take_off);
        let air_jump = steps.step(8.0, 1.4);
        assert!(air_jump > take_off);
        assert_eq!(steps.step(-3.0, 1.0), air_jump);
        assert!(steps.step(-3.0, 0.0) <= 0.0);
    }
}
