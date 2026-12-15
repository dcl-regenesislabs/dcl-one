use bevy::{
    diagnostic::FrameCount,
    ecs::{entity::Entities, system::SystemParam},
    input::InputSystem,
    math::FloatOrd,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::{
        mesh::{Indices, VertexAttributeValues},
        primitives::Aabb,
    },
    ui::{CameraCursorPosition, RelativeCursorPosition, UiSystem},
};
use bevy_console::ConsoleCommand;
use comms::{
    global_crdt::{CrdtContexts, ForeignPlayer, GlobalCrdtState},
    BlockedOrBanned,
};
use console::{reply, DoAddConsoleCommand};
use serde::Serialize;
use system_bridge::{HoverAction, HoverEvent, ProximityEvent, SystemApi};

use super::{
    left_drag_pan::LeftDragPan,
    synthetic_pointer::{
        aim_ray, anchor_point, cursor_entries, expire_synthetic_aim, hover_entries, ui_gate_passes,
        HoverEntryReport, LoggedPointerEvent, PointerEventLog, SyntheticPointer,
    },
};
use crate::{
    gltf_resolver::GltfMeshResolver,
    update_world::{
        mesh_collider::{
            ColliderId, CtCollider, MeshCollider, MeshColliderShape, SceneColliderData,
        },
        pointer_events::PointerEvents,
        scene_ui::UiLink,
    },
    ContainerEntity, ContainingScene, PrimaryUser, RendererSceneContext, SceneEntity, SceneSets,
    PARCEL_SIZE,
};
use common::{
    dynamics::{PLAYER_COLLIDER_HEIGHT, PLAYER_COLLIDER_RADIUS},
    inputs::{Action, CommonInputAction, POINTER_SET},
    rpc::RpcStreamSender,
    structs::{CursorLocks, DebugInfo, MonotonicTimestamp, PointerTargetType, PrimaryCamera},
    util::DespawnWith,
};
use dcl_component::{
    proto_components::{
        common::Vector3,
        sdk::components::{
            common::{InputAction, InteractionType, PointerEventType, RaycastHit},
            pb_pointer_events::Entry,
            ColliderLayer, PbPointerEventsResult,
        },
    },
    transform_and_parent::DclTranslation,
    SceneComponentId, SceneEntityId,
};
use dcl_types::interface::CrdtType;
use input_manager::{
    InputManager, InputPriority, InputType, MouseInteractionComponent, ScenePresses, WalkToggle,
};

pub trait IaToDcl {
    fn to_dcl(&self) -> InputAction;
}

impl IaToDcl for CommonInputAction {
    fn to_dcl(&self) -> InputAction {
        match self {
            CommonInputAction::IaPointer => InputAction::IaPointer,
            CommonInputAction::IaPrimary => InputAction::IaPrimary,
            CommonInputAction::IaSecondary => InputAction::IaSecondary,
            CommonInputAction::IaAny => InputAction::IaAny,
            CommonInputAction::IaForward => InputAction::IaForward,
            CommonInputAction::IaBackward => InputAction::IaBackward,
            CommonInputAction::IaRight => InputAction::IaRight,
            CommonInputAction::IaLeft => InputAction::IaLeft,
            CommonInputAction::IaJump => InputAction::IaJump,
            CommonInputAction::IaWalk => InputAction::IaWalk,
            CommonInputAction::IaAction3 => InputAction::IaAction3,
            CommonInputAction::IaAction4 => InputAction::IaAction4,
            CommonInputAction::IaAction5 => InputAction::IaAction5,
            CommonInputAction::IaAction6 => InputAction::IaAction6,
            CommonInputAction::IaModifier => InputAction::IaModifier,
        }
    }
}

pub trait IaToCommon {
    fn to_common(&self) -> CommonInputAction;
}

impl IaToCommon for InputAction {
    fn to_common(&self) -> CommonInputAction {
        match self {
            InputAction::IaPointer => CommonInputAction::IaPointer,
            InputAction::IaPrimary => CommonInputAction::IaPrimary,
            InputAction::IaSecondary => CommonInputAction::IaSecondary,
            InputAction::IaAny => CommonInputAction::IaAny,
            InputAction::IaForward => CommonInputAction::IaForward,
            InputAction::IaBackward => CommonInputAction::IaBackward,
            InputAction::IaRight => CommonInputAction::IaRight,
            InputAction::IaLeft => CommonInputAction::IaLeft,
            InputAction::IaJump => CommonInputAction::IaJump,
            InputAction::IaWalk => CommonInputAction::IaWalk,
            InputAction::IaAction3 => CommonInputAction::IaAction3,
            InputAction::IaAction4 => CommonInputAction::IaAction4,
            InputAction::IaAction5 => CommonInputAction::IaAction5,
            InputAction::IaAction6 => CommonInputAction::IaAction6,
            InputAction::IaModifier => CommonInputAction::IaModifier,
        }
    }
}

pub struct PointerResultPlugin;

impl Plugin for PointerResultPlugin {
    fn build(&self, app: &mut App) {
        // AvatarColliderSet and PointerRay are owned by SceneRunnerPlugin: they are also read
        // by trigger areas and the avatar crate, which must work without this plugin.
        app.init_resource::<PointerTarget>()
            .init_resource::<PointerActionTarget>()
            .init_resource::<UiPointerTarget>()
            .init_resource::<WorldPointerTarget>()
            .init_resource::<PanHoldsPointer>()
            .init_resource::<PointerRayFromScreenCenter>()
            .init_resource::<DebugPointers>()
            .init_resource::<ProximityCandidates>()
            .init_resource::<MonotonicTimestamp<PbPointerEventsResult>>()
            .init_resource::<SyntheticPointer>()
            .init_resource::<PointerEventLog>();

        app.add_systems(
            PreUpdate,
            (
                expire_synthetic_aim,
                update_pointer_target,
                update_manual_cursor,
                collect_proximity_candidates,
            )
                .chain()
                .after(InputSystem)
                .before(UiSystem::Focus),
        );
        app.add_systems(
            Update,
            (
                resolve_pointer_target,
                send_hover_events,
                send_proximity_events,
                send_action_events,
                debug_pointer,
                handle_hover_stream,
                handle_proximity_stream,
            )
                .chain()
                .in_set(SceneSets::Input),
        );
        app.add_preview_console_command::<DebugPointerCommand, _>(debug_pointer_command);
    }
}

#[derive(Debug, Resource, Clone, PartialEq)]
pub struct PointerTargetInfo {
    pub container: Entity,
    pub mesh_name: Option<String>,
    /// Distance from avatar to nearest point on the target's collider.
    /// Compared against `Info::max_distance` (and its deprecated alias `max_player_distance`).
    pub distance: FloatOrd,
    /// Distance from active camera origin to the hit point along the pointer ray.
    /// Compared against `Info::max_camera_distance`. Same value populated into `RaycastHit::length`.
    pub camera_distance: FloatOrd,
    pub in_scene: bool,
    pub position: Option<Vec3>,
    pub normal: Option<Vec3>,
    pub face: Option<usize>,
    pub ty: PointerTargetType,
    /// A scene UI node drawn on the screen, not in the world: `distance`, `camera_distance` and
    /// `in_scene` are placeholders for it.
    pub screen_space: bool,
}

impl PointerTargetInfo {
    /// Whether the cursor reaches `entry` on this target: the target is in a scene and `entry` is
    /// a cursor entry within its distance limits. The hover CRDT, the hover stream's `enabled`
    /// and the hover glow's colour all use this one gate.
    pub fn cursor_reaches(&self, entry: &Entry) -> bool {
        self.in_scene
            && ActionCandidateMode::Cursor.matches_entry(entry)
            && passes_distance_check(
                entry.event_info.as_ref(),
                self.camera_distance.0,
                self.distance.0,
            )
    }
}

/// Returns true if the pointer-event entry's distance restrictions are satisfied.
///
/// Per protocol:
/// - neither field set        → player_distance ≤ 10
/// - only max_distance        → player_distance ≤ max_distance
/// - only max_camera_distance → camera_distance ≤ max_camera_distance
/// - both set                 → either check passes (OR)
///
/// `max_player_distance` is a deprecated alias for `max_distance`; when both are
/// present the larger is used as the player threshold.
pub fn passes_distance_check(
    event_info: Option<&dcl_component::proto_components::sdk::components::pb_pointer_events::Info>,
    camera_distance: f32,
    player_distance: f32,
) -> bool {
    let max_player = event_info.and_then(max_player_distance);
    let max_camera = event_info.and_then(|i| i.max_camera_distance);
    match (max_player, max_camera) {
        (None, None) => player_distance <= 10.0,
        (Some(p), None) => player_distance <= p,
        (None, Some(c)) => camera_distance <= c,
        (Some(p), Some(c)) => player_distance <= p || camera_distance <= c,
    }
}

/// The player-distance threshold of an entry: `max_distance`, or its deprecated
/// alias `max_player_distance`; the larger when both are set; `None` when neither.
pub fn max_player_distance(
    info: &dcl_component::proto_components::sdk::components::pb_pointer_events::Info,
) -> Option<f32> {
    match (info.max_distance, info.max_player_distance) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Default player distance applied to PROXIMITY entries that set neither
/// `max_distance` nor `max_player_distance`. Roughly mirrors unity-explorer's
/// broad-phase cap, but applied here as a per-entry fallback rather than a hard
/// global cap.
pub const PROXIMITY_DEFAULT_MAX_DISTANCE: f32 = 3.0;

/// Full FOV angle of the horizontal proximity cone, in degrees. Matches
/// unity-explorer (`PROXIMITY_FOV_ANGLE_DEGREES`). Entities whose collider
/// nearest-point is outside this cone (in the horizontal plane, relative to the
/// player's body forward direction) are excluded from proximity candidates.
pub const PROXIMITY_FOV_ANGLE_DEGREES: f32 = 120.0;

/// Squared cosine of the proximity cone's half-angle. cos(60°) = 0.5; squared = 0.25.
/// Used in the per-entity FOV gate so we can compare without a sqrt.
const PROXIMITY_FOV_HALF_ANGLE_COS_SQR: f32 = 0.25;

/// Resolve the effective player-distance threshold for a PROXIMITY entry.
///
/// Neither field → fallback to `PROXIMITY_DEFAULT_MAX_DISTANCE`.
/// `0` → never qualifies (an explicit disable, since real distances are > 0).
/// `x` → use x.
pub fn proximity_threshold(
    info: Option<&dcl_component::proto_components::sdk::components::pb_pointer_events::Info>,
) -> f32 {
    info.and_then(max_player_distance)
        .unwrap_or(PROXIMITY_DEFAULT_MAX_DISTANCE)
}

/// Returns true if a PROXIMITY entry's player-distance check passes.
pub fn passes_proximity_distance_check(
    info: Option<&dcl_component::proto_components::sdk::components::pb_pointer_events::Info>,
    player_distance: f32,
) -> bool {
    let threshold = proximity_threshold(info);
    threshold > 0.0 && player_distance <= threshold
}

#[derive(Default, Debug, Resource, Clone, PartialEq)]
pub struct PointerTarget(pub Option<PointerTargetInfo>);

/// Press-lifetime capture. Inserted on `just_down` when the winning press entity
/// listens for `PetDrag` or `PetDragLocked`, removed on `just_up` after emitting
/// `PetDragEnd`. `lock = true` when `PetDragLocked` is present (it overrides
/// `PetDrag` on the same entity).
#[derive(Debug, Clone, PartialEq)]
pub struct PressCapture {
    pub info: PointerTargetInfo,
    pub mode: ActionCandidateMode,
    pub lock: bool,
}

#[derive(Default, Debug, Resource, Clone, PartialEq)]
pub struct PointerActionTarget {
    entities: HashMap<InputAction, PressCapture>,
}

impl PointerActionTarget {
    #[cfg(test)]
    pub(crate) fn capture_for_test(&mut self, action: InputAction, capture: PressCapture) {
        self.entities.insert(action, capture);
    }

    /// The pointer press was captured by a scene entity that listens for `PetDrag` or
    /// `PetDragLocked`.
    pub(crate) fn holds_pointer_drag(&self) -> bool {
        self.entities.contains_key(&InputAction::IaPointer)
    }
}

#[derive(Default, Debug, Resource, Clone, PartialEq, Eq)]
pub struct UiPointerTarget(pub UiPointerTargetValue);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UiPointerTargetValue {
    #[default]
    None,
    Primary(Entity, Option<String>),
    World(Entity, Option<String>),
}

impl UiPointerTargetValue {
    pub fn entity(&self) -> Option<Entity> {
        match self {
            UiPointerTargetValue::None => None,
            UiPointerTargetValue::Primary(entity, _) | UiPointerTargetValue::World(entity, _) => {
                Some(*entity)
            }
        }
    }

    pub fn set_label(&mut self, label: Option<String>) {
        match self {
            UiPointerTargetValue::None => {}
            UiPointerTargetValue::Primary(_, ref mut l)
            | UiPointerTargetValue::World(_, ref mut l) => *l = label,
        }
    }
}

/// The player colliders of a crdt context, on the context's entity: a context allocates its players'
/// scene entity ids, so a scene's trigger areas test only its own context's set. A client has the
/// shared one alone.
#[derive(Component, Default)]
pub struct AvatarColliderSet {
    pub collider_data: SceneColliderData,
    pub lookup: HashMap<ColliderId, Entity>,
}

/// Gives every crdt context, spawned already or later, its [`AvatarColliderSet`]. An observer
/// rather than a required component: the shared context may exist before this builds.
pub struct AvatarColliderSetsPlugin;

impl Plugin for AvatarColliderSetsPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(
            |trigger: Trigger<OnAdd, GlobalCrdtState>, mut commands: Commands| {
                commands
                    .entity(trigger.target())
                    .insert_if_new(AvatarColliderSet::default());
            },
        );
        let world = app.world_mut();
        let contexts = world
            .query_filtered::<Entity, With<GlobalCrdtState>>()
            .iter(world)
            .collect::<Vec<_>>();
        for context in contexts {
            world
                .entity_mut(context)
                .insert_if_new(AvatarColliderSet::default());
        }
    }
}

#[derive(Default, Debug, Resource, Clone, PartialEq)]
pub struct WorldPointerTarget(pub Option<PointerTargetInfo>);

#[derive(Resource, Default)]
pub struct PointerRay(pub Option<Ray3d>);

/// Whether the [`PointerRay`] goes through the screen centre because the camera holds the cursor,
/// written with the ray.
#[derive(Resource, Default)]
struct PointerRayFromScreenCenter(bool);

/// Whether a left-drag pan holds the pointer this frame, recorded in `PreUpdate` before the pan
/// sees the release, so the release frame counts too. While it is set nothing is a pointer
/// target, scene UI included: natively the hidden cursor is only confined and keeps moving, so
/// UI focus can still land on a scene UI button under it.
#[derive(Resource, Default)]
struct PanHoldsPointer(bool);

/// Entities currently within `max_player_distance` of the avatar that carry at
/// least one PROXIMITY pointer-event entry. Distance is the closest-point distance
/// from the avatar's center (transform + half player collider height) to the
/// entity's collider geometry. `nearest_point` is that closest point in world
/// space (used for `RaycastHit.position` on emitted CRDTs). `entity_position`
/// is the AABB centre of the *specific* collider that produced the closest
/// point — for multi-collider entities (e.g. GltfContainers with several
/// hitboxes) this anchors a tooltip on the part of the entity the player is
/// actually nearest, rather than the entity's transform origin which can sit
/// far from any visible geometry. Recomputed each frame in `PreUpdate`.
#[derive(Resource, Default, Debug, Clone)]
pub struct ProximityCandidates(pub Vec<ProximityCandidate>);

#[derive(Debug, Clone, Copy)]
pub struct ProximityCandidate {
    pub entity: Entity,
    pub distance: f32,
    pub nearest_point: Vec3,
    pub entity_position: Vec3,
}

fn update_pointer_target(
    camera: Query<(&Camera, &GlobalTransform), With<PrimaryCamera>>,
    player: Query<(Entity, &GlobalTransform), With<PrimaryUser>>,
    windows: Query<&Window>,
    containing_scenes: ContainingScene,
    mut scenes: Query<(Entity, &mut RendererSceneContext, &mut SceneColliderData)>,
    // `moderated`: hidden by moderation (blocked either way, or banned from the scene); the pointer
    // passes through them, while trigger areas still see their collider.
    (mut avatar_colliders, crdt_contexts, moderated): (
        Query<&mut AvatarColliderSet>,
        Res<CrdtContexts>,
        Query<(), With<BlockedOrBanned>>,
    ),
    mut world_target: ResMut<WorldPointerTarget>,
    mut pointer_ray: ResMut<PointerRay>,
    mut from_screen_center: ResMut<PointerRayFromScreenCenter>,
    synthetic: Res<SyntheticPointer>,
    transforms: Query<&GlobalTransform>,
    meshes: Query<(&Aabb, &GlobalTransform, &InheritedVisibility)>,
    children: Query<&Children>,
    pan: Res<LeftDragPan>,
    mut pan_holds_pointer: ResMut<PanHoldsPointer>,
) {
    pointer_ray.0 = None;
    from_screen_center.0 = false;
    pan_holds_pointer.0 = pan.is_panning();

    let Ok((camera, camera_position)) = camera.single() else {
        // can't do much without a camera
        return;
    };
    let Ok((player, player_transform)) = player.single() else {
        return;
    };
    let player_translation = player_transform.translation();

    // get new 3d hover target: along the synthetic aim when one is active, else the cursor
    let (ray, centred) = if let Some(aim) = synthetic.0.as_ref() {
        // an aimed entity that is gone or not placed yet has no target
        let Some(ray) = anchor_point(aim.target, aim.anchor, &transforms, &meshes, &children)
            .and_then(|point| aim_ray(camera_position.translation(), point))
        else {
            world_target.0 = None;
            return;
        };
        (ray, false)
    } else {
        let Ok(window) = windows.single() else {
            return;
        };
        let centred = window.cursor_options.grab_mode == bevy::window::CursorGrabMode::Locked;
        let cursor_position = if centred {
            // if pointer locked, just middle
            Vec2::new(window.width(), window.height()) / 2.0
        } else {
            let Some(cursor_position) = window.cursor_position() else {
                // outside window
                return;
            };
            cursor_position
        };

        let Ok(ray) = camera.viewport_to_world(camera_position, cursor_position) else {
            error!("no ray, not sure why that would happen");
            return;
        };
        (ray, centred)
    };

    pointer_ray.0 = Some(ray);
    from_screen_center.0 = centred;

    // a drag that turns the camera hovers nothing, up to and including its release frame: this
    // runs before the pan sees the release, and the cursor is still locked at the screen centre,
    // so a target here would send the release to whatever is under the reticle. The ray stays
    // for trigger areas.
    if pan.is_panning() {
        world_target.0 = None;
        return;
    }

    let nearby_scenes = containing_scenes.get_area(player, PARCEL_SIZE);
    let containing_scenes = containing_scenes.get_area(player, PLAYER_COLLIDER_RADIUS);
    let maybe_nearest_hit = scenes
        .iter_mut()
        .filter(|(scene_entity, ..)| nearby_scenes.contains(scene_entity))
        .fold(
            None,
            |maybe_prior_nearest, (scene_entity, _, mut collider_data)| {
                collider_data.update_bvh();
                let maybe_nearest = collider_data.cast_ray_nearest_in_scene_flushed(
                    ray.origin,
                    ray.direction.into(),
                    f32::MAX,
                    ColliderLayer::ClPointer as u32,
                    true,
                    false,
                    None,
                );

                match (maybe_nearest, maybe_prior_nearest) {
                    // no prior result? this'll do
                    (Some(hit), None) => Some((scene_entity, hit)),
                    // new result is better
                    (Some(hit), Some((_, prior_hit))) if hit.toi < prior_hit.toi => {
                        Some((scene_entity, hit))
                    }
                    // prior result was at least as good
                    (_, otherwise) => otherwise,
                }
            },
        );

    // only a client picks players, and all of them are in its shared context;
    // the player's own avatar is no pointer target: it must not hide what is behind it
    let own_avatar = ColliderId::new(SceneEntityId::PLAYER, None, 0);
    let maybe_nearest_avatar = avatar_colliders
        .get_mut(crdt_contexts.shared())
        .ok()
        .and_then(|mut avatars| {
            let avatars = &mut *avatars;
            let avatar_hit = avatars.collider_data.cast_ray_nearest(
                ray.origin,
                ray.direction.into(),
                maybe_nearest_hit
                    .as_ref()
                    .map(|(_, hit)| hit.toi)
                    .unwrap_or(f32::MAX),
                u32::MAX,
                true,
                false,
                std::iter::once(&own_avatar).chain(
                    avatars
                        .lookup
                        .iter()
                        .filter(|(_, entity)| moderated.contains(**entity))
                        .map(|(id, _)| id),
                ),
            )?;
            let nearest_point = avatars
                .collider_data
                .closest_point_to(player_translation, &avatar_hit.id)
                .unwrap_or(player_translation);
            let avatar = *avatars.lookup.get(&avatar_hit.id).unwrap();
            Some((avatar_hit, nearest_point, avatar))
        });

    world_target.0 = None;
    if let Some((avatar_hit, nearest_point, avatar)) = maybe_nearest_avatar {
        let distance = (nearest_point - player_translation).length();

        world_target.0 = Some(PointerTargetInfo {
            container: avatar,
            mesh_name: None,
            distance: FloatOrd(distance),
            camera_distance: FloatOrd(avatar_hit.toi),
            in_scene: true,
            position: Some(ray.origin + ray.direction * avatar_hit.toi),
            normal: Some(avatar_hit.normal.normalize_or_zero()),
            face: avatar_hit.face,
            ty: PointerTargetType::Avatar,
            screen_space: false,
        });
    } else if let Some((scene_entity, hit)) = maybe_nearest_hit {
        let (_, context, collider_data) = scenes.get_mut(scene_entity).unwrap();

        // get player distance
        let nearest_point = collider_data
            .closest_point_to(player_translation, &hit.id)
            .unwrap_or(player_translation);
        let distance = (nearest_point - player_translation).length();

        if let Some(container) = context.bevy_entity(hit.id.entity) {
            let mesh_name = hit.id.name;
            world_target.0 = Some(PointerTargetInfo {
                container,
                mesh_name,
                distance: FloatOrd(distance),
                camera_distance: FloatOrd(hit.toi),
                in_scene: containing_scenes.contains(&scene_entity),
                position: Some(ray.origin + ray.direction * hit.toi),
                normal: Some(hit.normal.normalize_or_zero()),
                face: hit.face,
                ty: PointerTargetType::World,
                screen_space: false,
            });
        } else {
            warn!("hit some dead entity?");
        }
    }
}

#[derive(Component, Debug)]
pub struct ResolveCursor {
    pub camera: Entity,
    pub texture_size: Vec2,
    /// physical-pixel offset of this canvas's slot within the shared atlas, added to the
    /// hit uv so the cursor lands in atlas space
    pub px_offset: Vec2,
}

fn update_manual_cursor(
    world_target: Res<WorldPointerTarget>,
    uis: Query<(
        &GlobalTransform,
        &MeshCollider<CtCollider>,
        &Mesh3d,
        &ResolveCursor,
        &ContainerEntity,
    )>,
    meshes: Res<Assets<Mesh>>,
    mut cursors: Query<&mut CameraCursorPosition>,
    mut gltf_resolver: GltfMeshResolver,
    scenes: Query<&RendererSceneContext>,
) {
    for mut cursor in cursors.iter_mut() {
        cursor.0 = None;
    }

    let Some(world_target) = world_target.0.as_ref() else {
        return;
    };

    let Ok((gt, collider, render_mesh, resolve, container)) = uis.get(world_target.container)
    else {
        return;
    };

    let face_uvs = |h_mesh: &Handle<Mesh>| -> Option<Vec2> {
        let mesh = meshes.get(h_mesh)?;
        let Some(VertexAttributeValues::Float32x3(posns)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            return None;
        };
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            return None;
        };

        let face = world_target.face?;

        let indices: [usize; 3] = match mesh.indices() {
            Some(Indices::U16(ixs)) => [
                *ixs.get(face * 3)? as usize,
                *ixs.get(face * 3 + 1)? as usize,
                *ixs.get(face * 3 + 2)? as usize,
            ],
            Some(Indices::U32(ixs)) => [
                *ixs.get(face * 3)? as usize,
                *ixs.get(face * 3 + 1)? as usize,
                *ixs.get(face * 3 + 2)? as usize,
            ],
            None => [face * 3, face * 3 + 1, face * 3 + 2],
        };

        // a malformed gltf can index past its own position buffer, or carry fewer uvs than
        // positions. clamp rather than drop the hit: this only feeds uv projection for ui
        // rendered onto a mesh, so a wrong uv beats aborting, and the fix is for the creator
        // to clean up the mesh.
        let usable_verts = posns.len().min(uvs.len());
        if usable_verts == 0 {
            return None;
        }
        let indices = indices.map(|ix| ix.min(usable_verts - 1));

        let posns: [Vec3; 3] = [
            gt.transform_point(Vec3::from(posns[indices[0]])),
            gt.transform_point(Vec3::from(posns[indices[1]])),
            gt.transform_point(Vec3::from(posns[indices[2]])),
        ];
        let target = world_target.position.unwrap();
        barycentric_coords(&posns, target).map(|bary_coords| {
            Vec2::from(uvs[indices[0]]) * bary_coords.x
                + Vec2::from(uvs[indices[1]]) * bary_coords.y
                + Vec2::from(uvs[indices[2]]) * bary_coords.z
        })
    };

    let uv = match &collider.shape {
        MeshColliderShape::Shape(_, h_mesh) => face_uvs(h_mesh),
        MeshColliderShape::GltfShape { gltf_src, name } => {
            let Ok(scene) = scenes.get(container.root) else {
                warn!("no scene");
                return;
            };
            let Ok(Some(h_mesh)) = gltf_resolver.resolve_mesh(gltf_src, &scene.hash, name) else {
                warn!("pending gltf mesh");
                return;
            };

            face_uvs(&h_mesh)
        }
        // for primitive colliders we check every face of the rendered mesh
        _ => {
            let Some(mesh) = meshes.get(render_mesh) else {
                return;
            };
            let Some(VertexAttributeValues::Float32x3(posns)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                return;
            };
            let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0)
            else {
                return;
            };

            let faces = match mesh.indices() {
                Some(indices) => 0..indices.len() / 3,
                None => 0..posns.len() / 3,
            };

            // as above: clamp malformed indices rather than aborting
            let usable_verts = posns.len().min(uvs.len());
            if usable_verts == 0 {
                return;
            }

            let mut distances_and_barycoords = faces
                .into_iter()
                .filter_map(|face| {
                    let indices: [usize; 3] = match mesh.indices() {
                        Some(Indices::U16(ixs)) => [
                            *ixs.get(face * 3)? as usize,
                            *ixs.get(face * 3 + 1)? as usize,
                            *ixs.get(face * 3 + 2)? as usize,
                        ],
                        Some(Indices::U32(ixs)) => [
                            *ixs.get(face * 3)? as usize,
                            *ixs.get(face * 3 + 1)? as usize,
                            *ixs.get(face * 3 + 2)? as usize,
                        ],
                        None => [face * 3, face * 3 + 1, face * 3 + 2],
                    };
                    let indices = indices.map(|ix| ix.min(usable_verts - 1));

                    let posns: [Vec3; 3] = [
                        gt.transform_point(Vec3::from(posns[indices[0]])),
                        gt.transform_point(Vec3::from(posns[indices[1]])),
                        gt.transform_point(Vec3::from(posns[indices[2]])),
                    ];
                    let target = world_target.position.unwrap();
                    barycentric_coords(&posns, target).map(|bary_coords| {
                        let uvs = Vec2::from(uvs[indices[0]]) * bary_coords.x
                            + Vec2::from(uvs[indices[1]]) * bary_coords.y
                            + Vec2::from(uvs[indices[2]]) * bary_coords.z;
                        let bary_pos = posns[0] * bary_coords.x
                            + posns[1] * bary_coords.y
                            + posns[2] * bary_coords.z;
                        let distance = bary_pos.distance(target);
                        (distance, uvs)
                    })
                })
                .collect::<Vec<_>>();

            distances_and_barycoords.sort_by_key(|(distance, _)| -FloatOrd(*distance));
            distances_and_barycoords.pop().map(|(_, uvs)| uvs)
        }
    };

    let Some(uv) = uv else {
        return;
    };

    debug!("cursor uv: {}", uv);

    let Ok(mut cursor) = cursors.get_mut(resolve.camera) else {
        return;
    };

    cursor.0 = Some(resolve.px_offset + uv * resolve.texture_size);
}

/// Walks all entities carrying `PointerEvents` with at least one PROXIMITY entry
/// and computes the closest-point distance from each entity's collider geometry
/// to the avatar's center. Entities whose loosest entry threshold is satisfied
/// are pushed into `ProximityCandidates` for downstream priority resolution and
/// enter/leave dispatch.
fn collect_proximity_candidates(
    player: Query<(Entity, &GlobalTransform), With<PrimaryUser>>,
    camera: Query<&GlobalTransform, With<PrimaryCamera>>,
    mut scenes: Query<&mut SceneColliderData>,
    pointer_events: Query<(Entity, &SceneEntity, &PointerEvents)>,
    containing_scenes: ContainingScene,
    mut candidates: ResMut<ProximityCandidates>,
) {
    candidates.0.clear();
    let Ok((player, player_transform)) = player.single() else {
        return;
    };
    let player_center = player_transform.translation() + Vec3::Y * (PLAYER_COLLIDER_HEIGHT * 0.5);
    let player_forward = *player_transform.forward();
    let player_flat_forward =
        Vec3::new(player_forward.x, 0.0, player_forward.z).normalize_or_zero();
    // Camera forward is optional — if no PrimaryCamera, fall back to a body-only
    // cone test. When present, a target also qualifies if it's in front of the
    // body (within 180°) AND within the camera's 120° cone.
    let camera_flat_forward = camera.single().ok().map(|gt| {
        let f = *gt.forward();
        Vec3::new(f.x, 0.0, f.z).normalize_or_zero()
    });
    let nearby_scenes = containing_scenes.get_area(player, PARCEL_SIZE);

    for (entity, scene_entity, pe) in pointer_events.iter() {
        if !nearby_scenes.contains(&scene_entity.root) {
            continue;
        }
        // Loosest player-distance threshold across this entity's PROXIMITY entries.
        // Used as a per-entity broad-phase gate; per-entry checks happen downstream.
        let mut max_threshold: f32 = 0.0;
        for entry in pe.iter() {
            if entry.interaction_type != Some(InteractionType::Proximity as i32) {
                continue;
            }
            let t = proximity_threshold(entry.event_info.as_ref());
            if t > max_threshold {
                max_threshold = t;
            }
        }
        if max_threshold <= 0.0 {
            continue;
        }

        let Ok(mut collider_data) = scenes.get_mut(scene_entity.root) else {
            continue;
        };
        let entity_id = scene_entity.id;
        // Restrict to CL_POINTER colliders. A multi-collider entity (e.g. a
        // GltfContainer with one pointer-aware mesh and several physics-only
        // hitboxes) should only fire proximity events relative to its
        // pointer-aware geometry.
        let Some((nearest_point, hit_collider_id)) = collider_data.closest_point_to_entity(
            player_center,
            entity_id,
            ColliderLayer::ClPointer as u32,
        ) else {
            continue;
        };
        let distance = (nearest_point - player_center).length();
        if distance > max_threshold {
            continue;
        }
        // Anchor on the AABB centre of the specific collider that produced the
        // hit, rather than the entity transform — for a multi-collider entity
        // each part has its own anchor.
        let Some(entity_position) = collider_data.collider_aabb_center(&hit_collider_id) else {
            continue;
        };

        // Horizontal FOV gate: matches unity's closest-point cone test.
        // Accept if the entity's nearest collider point falls within the body
        // forward 120° cone, OR (in front of the body within 180° AND within
        // the camera forward 120° cone). Vertical is unconstrained.
        let to_target = nearest_point - player_center;
        let flat_to_target = Vec3::new(to_target.x, 0.0, to_target.z);
        let flat_sqr_mag = flat_to_target.length_squared();
        if flat_sqr_mag < 1e-6 {
            // Player on top of entity — skip (matches unity).
            continue;
        }
        let body_dot = player_flat_forward.dot(flat_to_target);
        if body_dot <= 0.0 {
            // Behind player body.
            continue;
        }
        let in_body_cone = body_dot * body_dot >= flat_sqr_mag * PROXIMITY_FOV_HALF_ANGLE_COS_SQR;
        if !in_body_cone {
            // Outside body cone — accept only if camera is present and target
            // is also within the camera cone (still in front of the body, since
            // body_dot > 0).
            let in_camera_cone = camera_flat_forward
                .map(|c| {
                    let dot = c.dot(flat_to_target);
                    dot > 0.0 && dot * dot >= flat_sqr_mag * PROXIMITY_FOV_HALF_ANGLE_COS_SQR
                })
                .unwrap_or(false);
            if !in_camera_cone {
                continue;
            }
        }

        // Occlusion gate: accept if a ray from the player's centre to the
        // nearest collider point OR to the AABB centre of the hit collider
        // reaches the entity unobstructed by another scene entity. Either
        // succeeding is enough; this trades a tighter "you can definitely
        // touch it" guarantee for the more useful "you can probably reach
        // it" one (e.g. a recessed door whose nearest point hides behind the
        // wall is still interactable via its AABB centre, which the player
        // can see through the doorway).
        if !ray_reaches_target(&mut collider_data, player_center, nearest_point, entity_id)
            && !ray_reaches_target(
                &mut collider_data,
                player_center,
                entity_position,
                entity_id,
            )
        {
            continue;
        }

        candidates.0.push(ProximityCandidate {
            entity,
            distance,
            nearest_point,
            entity_position,
        });
    }
}

/// Returns true if a ray from `origin` toward `target` reaches an entity with
/// id `target_entity` without first hitting a collider that belongs to a
/// different scene entity. Multi-collider entities (e.g. GltfContainers) are
/// treated as a single target — hitting any of their colliders counts.
fn ray_reaches_target(
    collider_data: &mut SceneColliderData,
    origin: Vec3,
    target: Vec3,
    target_entity: SceneEntityId,
) -> bool {
    let to_target = target - origin;
    let distance = to_target.length();
    if distance < 1e-4 {
        return true;
    }
    let direction = to_target / distance;
    // Physics + pointer mask, mirroring unity's PLAYER_PROXIMITY_MASK. Physics
    // catches walls / floors; pointer catches another interactable entity
    // sitting in front of the target — both intuitively occlude.
    let mask = ColliderLayer::ClPointer as u32 | ColliderLayer::ClPhysics as u32;
    match collider_data.cast_ray_nearest(origin, direction, distance, mask, true, false, None) {
        None => true,
        Some(hit) => hit.id.entity == target_entity,
    }
}

fn barycentric_coords(posns: &[Vec3; 3], target: Vec3) -> Option<Vec3> {
    let v0 = posns[1] - posns[0];
    let v1 = posns[2] - posns[0];
    let v2 = target - posns[0];
    let d00 = v0.dot(v0);
    let d01 = v0.dot(v1);
    let d11 = v1.dot(v1);
    let d20 = v2.dot(v0);
    let d21 = v2.dot(v1);
    let denom = d00 * d11 - d01 * d01;
    let v = (d11 * d20 - d01 * d21) / denom;
    let w = (d00 * d21 - d01 * d20) / denom;
    let u = 1.0 - v - w;
    if u < 0.0 || v < 0.0 || w < 0.0 || u > 1.0 || v > 1.0 || w > 1.0 {
        return None;
    }
    Some(Vec3::new(u, v, w))
}

fn resolve_pointer_target(
    ui_roots: Query<&Interaction, With<MouseInteractionComponent>>,
    entities: &Entities,
    world_target: Res<WorldPointerTarget>,
    mut ui_target: ResMut<UiPointerTarget>,
    mut target: ResMut<PointerTarget>,
    mut prev: Local<Option<Entity>>,
    tick: Res<FrameCount>,
    synthetic: Res<SyntheticPointer>,
    pan_holds_pointer: Res<PanHoldsPointer>,
) {
    let any_root_interacting = ui_roots
        .iter()
        .any(|root| !matches!(root, Interaction::None));
    if pan_holds_pointer.0 || !ui_gate_passes(any_root_interacting, synthetic.0.is_some()) {
        target.0 = None;
        if prev.is_some() {
            debug!("[{}] {prev:?} -> None", tick.0);
        }
        *prev = None;
        return;
    }

    if let UiPointerTargetValue::Primary(entity, _) | UiPointerTargetValue::World(entity, _) =
        &ui_target.0
    {
        if !entities.contains(*entity) {
            ui_target.0 = UiPointerTargetValue::None;
        }
    }

    match &ui_target.0 {
        UiPointerTargetValue::Primary(e, mesh) => {
            target.0 = Some(PointerTargetInfo {
                container: *e,
                distance: FloatOrd(0.0),
                camera_distance: FloatOrd(0.0),
                in_scene: true,
                mesh_name: mesh.clone(),
                position: None,
                normal: None,
                face: None,
                ty: PointerTargetType::Ui,
                screen_space: true,
            });
        }
        UiPointerTargetValue::World(e, mesh) => {
            let (distance, camera_distance, in_scene) = world_target
                .0
                .as_ref()
                .map(|t| (t.distance, t.camera_distance, t.in_scene))
                .unwrap_or((FloatOrd(0.0), FloatOrd(0.0), false));

            target.0 = Some(PointerTargetInfo {
                container: *e,
                distance,
                camera_distance,
                in_scene,
                mesh_name: mesh.clone(),
                position: None,
                normal: None,
                face: None,
                ty: PointerTargetType::Ui,
                screen_space: false,
            });
        }
        UiPointerTargetValue::None => target.0.clone_from(&world_target.0),
    }

    let new = target.0.as_ref().map(|t| t.container);
    if *prev != new {
        debug!("[{}] {prev:?} -> {new:?}", tick.0);
    }
    *prev = new;
}

/// Show or hide the pointer target in the debug overlay (toggle without an argument), and answer,
/// as JSON, with what the pointer targets now: kind (scene_entity, ui, avatar or nothing),
/// container, scene, mesh, inPlayerScene, hitPoint, playerDistance, cameraDistance, entries,
/// rayFromScreenCenter, aimedByCommand and ray
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_pointer")]
struct DebugPointerCommand {
    /// true shows the overlay, false hides it; the reply is the same either way
    show: Option<bool>,
}

#[derive(Resource, Default)]
struct DebugPointers(bool);

fn debug_pointer_command(
    mut input: ConsoleCommand<DebugPointerCommand>,
    mut debug: ResMut<DebugPointers>,
    reading: PointerReading,
) {
    if let Some(Ok(command)) = input.take() {
        let new_state = command.show.unwrap_or(!debug.0);
        debug.0 = new_state;
        input.reply_ok(reading.json().to_string());
    }
}

/// What the pointer targets now, read from the last target and ray the pipeline resolved, as
/// `/debug_pointer` answers it. The ray is cast in `PreUpdate` and the target resolved in
/// `SceneSets::Input`, which the console commands are not ordered against, so the target can
/// trail the ray by a frame; and with the cursor outside the window the ray is `None` while the
/// target keeps the last one.
#[derive(SystemParam)]
struct PointerReading<'w, 's> {
    target: Res<'w, PointerTarget>,
    ray: Res<'w, PointerRay>,
    from_screen_center: Res<'w, PointerRayFromScreenCenter>,
    synthetic: Res<'w, SyntheticPointer>,
    containers: Query<'w, 's, &'static ContainerEntity>,
    scenes: Query<'w, 's, &'static RendererSceneContext>,
    pointer_events: Query<'w, 's, &'static PointerEvents>,
}

/// `/debug_pointer`'s reply.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PointerReport {
    kind: &'static str,
    container: Option<u32>,
    scene: Option<String>,
    mesh: Option<String>,
    in_player_scene: Option<bool>,
    hit_point: Option<ScenePoint>,
    player_distance: Option<f64>,
    camera_distance: Option<f64>,
    entries: Vec<HoverEntryReport>,
    ray_from_screen_center: bool,
    aimed_by_command: bool,
    ray: Option<RayReport>,
}

/// A world point or direction in Decentraland's axes: z flipped from bevy's.
#[derive(Serialize)]
struct ScenePoint {
    x: f64,
    y: f64,
    z: f64,
}

impl ScenePoint {
    /// A point, rounded to the centimetre.
    fn at(v: Vec3) -> Self {
        let [x, y, z] = DclTranslation::from_bevy_translation(v).0;
        Self {
            x: reply::round(x),
            y: reply::round(y),
            z: reply::round(z),
        }
    }

    /// A direction, rounded to ten-thousandths.
    fn towards(v: Vec3) -> Self {
        Self {
            x: reply::round_fine(v.x),
            y: reply::round_fine(v.y),
            z: reply::round_fine(-v.z),
        }
    }
}

#[derive(Serialize)]
struct RayReport {
    origin: ScenePoint,
    direction: ScenePoint,
}

impl PointerReading<'_, '_> {
    /// The reading on one line, as the debug overlay shows it.
    fn summary(&self) -> String {
        let report = self.report();
        if report.kind == "nothing" {
            return "none".to_owned();
        }
        let or_dash = |value: Option<String>| value.unwrap_or_else(|| "-".to_owned());
        format!(
            "{} {}-{} from scene {} [{}]",
            report.kind,
            or_dash(report.container.map(|id| id.to_string())),
            or_dash(report.mesh),
            or_dash(report.scene),
            or_dash(report.player_distance.map(|d| d.to_string())),
        )
    }

    fn json(&self) -> serde_json::Value {
        serde_json::to_value(self.report()).unwrap_or_default()
    }

    fn report(&self) -> PointerReport {
        let info = self.target.0.as_ref();
        // a screen-space UI target has no place in the world: no distances, no scene to stand in
        let placed = info.filter(|info| !info.screen_space);
        let container = info.and_then(|info| self.containers.get(info.container).ok());
        let aimed = self.synthetic.0.is_some();
        PointerReport {
            kind: match info {
                None => "nothing",
                Some(info) => match info.ty {
                    PointerTargetType::Ui => "ui",
                    PointerTargetType::Avatar => "avatar",
                    // every world target is a scene's collider, whether or not the player
                    // stands in that scene: `inPlayerScene` says which
                    PointerTargetType::World => "scene_entity",
                },
            },
            container: container.and_then(|c| c.container_id.as_proto_u32()),
            scene: container
                .and_then(|c| self.scenes.get(c.root).ok())
                .map(|scene| scene.title.clone()),
            mesh: info.and_then(|info| info.mesh_name.clone()),
            // the cursor entries reach only a target in a scene the player stands in
            in_player_scene: placed.map(|info| info.in_scene),
            hit_point: info.and_then(|info| info.position).map(ScenePoint::at),
            player_distance: placed.map(|info| reply::round(info.distance.0)),
            camera_distance: placed.map(|info| reply::round(info.camera_distance.0)),
            entries: info
                .and_then(|info| {
                    let events = self.pointer_events.get(info.container).ok()?;
                    Some(hover_entries(info, events))
                })
                .unwrap_or_default(),
            ray_from_screen_center: self.ray.0.is_some() && self.from_screen_center.0 && !aimed,
            aimed_by_command: aimed,
            ray: self.ray.0.map(|ray| RayReport {
                origin: ScenePoint::at(ray.origin),
                direction: ScenePoint::towards(*ray.direction),
            }),
        }
    }
}

fn debug_pointer(
    debug: Res<DebugPointers>,
    mut debug_info: ResMut<DebugInfo>,
    reading: PointerReading,
) {
    if debug.0 {
        debug_info.info.insert("pointer", reading.summary());
    } else {
        debug_info.info.remove(&"pointer");
    }
}

fn send_hover_events(
    new_target: Res<PointerTarget>,
    pointer_requests: Query<(Option<&SceneEntity>, Option<&ForeignPlayer>, &PointerEvents)>,
    mut scenes: Query<(&mut RendererSceneContext, &GlobalTransform)>,
    timestamp: Res<MonotonicTimestamp<PbPointerEventsResult>>,
    mut input_manager: InputManager,
    mut previously_entered: Local<HashSet<(Entity, Option<String>, PointerTargetType)>>,
    scene_ui_ent: Query<&UiLink>,
    linked: Query<(&ChildOf, &DespawnWith, Option<&RelativeCursorPosition>)>,
    synthetic: Res<SyntheticPointer>,
    mut log: ResMut<PointerEventLog>,
    frame: Res<FrameCount>,
) {
    debug!("hover target : {:?}", new_target);

    let container = new_target
        .0
        .as_ref()
        .map(|t| (t.container, t.mesh_name.clone(), t.ty));
    let mut new_entities = HashSet::from_iter(container.clone());
    if let Some((e, _, ty)) = container.as_ref().filter(|c| c.1.is_some()) {
        new_entities.insert((*e, None, *ty));
    }

    let mut ui_entity = container
        .and_then(|(c, _, _)| scene_ui_ent.get(c).ok())
        .map(|link| link.ui_entity);

    // walk up parent ui nodes
    while let Some((next, scene_ent, maybe_cursor)) =
        ui_entity.and_then(|ui_entity| linked.get(ui_entity).ok())
    {
        if maybe_cursor.is_some_and(|cursor| cursor.mouse_over()) {
            new_entities.insert((scene_ent.0, None, PointerTargetType::Ui));
        }

        ui_entity = Some(next.parent());
    }

    input_manager.priorities().release_all(InputPriority::Scene);
    for (entity, mesh, ty) in previously_entered.difference(&new_entities) {
        send_hover_event(
            &pointer_requests,
            &mut scenes,
            &timestamp,
            &PointerTargetInfo {
                container: *entity,
                mesh_name: mesh.clone(),
                distance: FloatOrd(0.0),
                camera_distance: FloatOrd(0.0),
                in_scene: true,
                position: None,
                normal: None,
                face: None,
                ty: *ty,
                screen_space: false,
            },
            PointerEventType::PetHoverLeave,
            &synthetic,
            &mut log,
            frame.0,
        );
    }

    for (entity, mesh, ty) in new_entities.difference(&previously_entered) {
        if let Some(info) = new_target.0.as_ref() {
            if let Some(action) = send_hover_event(
                &pointer_requests,
                &mut scenes,
                &timestamp,
                &PointerTargetInfo {
                    container: *entity,
                    mesh_name: mesh.clone(),
                    ty: *ty,
                    ..info.clone()
                },
                PointerEventType::PetHoverEnter,
                &synthetic,
                &mut log,
                frame.0,
            ) {
                input_manager.priorities().reserve(
                    InputType::Action(Action::Scene(action.to_common())),
                    InputPriority::Scene,
                );
            }
        }
    }

    debug!("{:?}", new_entities);
    *previously_entered = new_entities;
}

/// Source of an action-event candidate, controlling which distance gate applies
/// and which `interaction_type` entries are eligible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionCandidateMode {
    Cursor,
    Proximity,
}

impl ActionCandidateMode {
    pub fn matches_entry(self, entry: &Entry) -> bool {
        let entry_proximity = entry.interaction_type == Some(InteractionType::Proximity as i32);
        match self {
            ActionCandidateMode::Cursor => !entry_proximity,
            ActionCandidateMode::Proximity => entry_proximity,
        }
    }

    pub fn passes_distance(
        self,
        info: Option<&dcl_component::proto_components::sdk::components::pb_pointer_events::Info>,
        camera_distance: f32,
        player_distance: f32,
    ) -> bool {
        match self {
            ActionCandidateMode::Cursor => {
                passes_distance_check(info, camera_distance, player_distance)
            }
            ActionCandidateMode::Proximity => {
                passes_proximity_distance_check(info, player_distance)
            }
        }
    }

    /// Default `priority` for entries that leave the field unset. Cursor
    /// defaults to `u32::MAX` so cursor interactions win by default — a scene
    /// must explicitly set a cursor entry's priority to demote it below a
    /// competing proximity entry. Proximity defaults to 0 per the proto.
    pub fn default_priority(self) -> u32 {
        match self {
            ActionCandidateMode::Cursor => u32::MAX,
            ActionCandidateMode::Proximity => 0,
        }
    }
}

/// Action-event groupings used for per-(category, button) winner resolution.
///
/// Each press-driven event type belongs to one of these categories. Resolution
/// happens per category so that a single entity wins the entire press half of
/// the lifecycle (and a single — possibly different — entity wins the release
/// half). This prevents one entity with `PetDown` and another with `PetDragLocked`
/// from both being treated as winners on the same press.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionCategory {
    /// `PetDown`, `PetDrag`, `PetDragLocked` — resolved on `just_down`.
    Press,
    /// `PetUp`, `PetDragEnd` — resolved on `just_up`. Kept separate from `Press`
    /// so a `PetUp`-only entity doesn't outbid a `PetDown`-only candidate.
    Release,
}

/// Maps an `event_type` to its [`ActionCategory`], or `None` for non-action
/// event types (hover, proximity enter/leave, unknown values).
pub fn event_category(event_type: i32) -> Option<ActionCategory> {
    let et = action_event_type(event_type)?;
    Some(match et {
        PointerEventType::PetDown | PointerEventType::PetDrag | PointerEventType::PetDragLocked => {
            ActionCategory::Press
        }
        PointerEventType::PetUp | PointerEventType::PetDragEnd => ActionCategory::Release,
        _ => return None,
    })
}

/// Tier-2 (button-driven action) event types that participate in per-bucket
/// priority resolution. Returns the typed enum form when the i32 is one of
/// those, else `None` (e.g. for hover/proximity enter/leave or unknown values).
pub fn action_event_type(event_type: i32) -> Option<PointerEventType> {
    match event_type {
        x if x == PointerEventType::PetDown as i32 => Some(PointerEventType::PetDown),
        x if x == PointerEventType::PetUp as i32 => Some(PointerEventType::PetUp),
        x if x == PointerEventType::PetDrag as i32 => Some(PointerEventType::PetDrag),
        x if x == PointerEventType::PetDragLocked as i32 => Some(PointerEventType::PetDragLocked),
        x if x == PointerEventType::PetDragEnd as i32 => Some(PointerEventType::PetDragEnd),
        _ => None,
    }
}

fn filtered_events<'a>(
    pointer_requests: &'a Query<(Option<&SceneEntity>, Option<&ForeignPlayer>, &PointerEvents)>,
    info: &PointerTargetInfo,
    mode: ActionCandidateMode,
    ev_type: PointerEventType,
    action: InputAction,
) -> impl Iterator<Item = (Entity, &'a Entry)> {
    let pe = pointer_requests
        .get(info.container)
        .ok()
        .map(|(maybe_scene_entity, _, pes)| {
            pes.iter_with_scene(maybe_scene_entity.map(|se| se.root))
        })
        .into_iter()
        .flatten();

    pe.filter(move |(_, f)| {
        if f.event_type != ev_type as i32 {
            return false;
        }
        if !mode.matches_entry(f) {
            return false;
        }
        let event_button = f
            .event_info
            .as_ref()
            .and_then(|info| info.button)
            .unwrap_or(InputAction::IaAny as i32);
        event_button == InputAction::IaAny as i32 || event_button == action as i32
    })
}

/// Build and send a `PbPointerEventsResult` CRDT for a single matched entry.
fn write_pointer_result(
    context: &mut RendererSceneContext,
    scene_transform: &GlobalTransform,
    info: &PointerTargetInfo,
    scene_entity_id: SceneEntityId,
    button: InputAction,
    ev_type: PointerEventType,
    direction: Option<Vec2>,
    timestamp: &MonotonicTimestamp<PbPointerEventsResult>,
    synthetic: &SyntheticPointer,
    log: &mut PointerEventLog,
    frame: u32,
) {
    let tick_number = context.tick_number;
    if synthetic.0.is_some() {
        log.0.push(LoggedPointerEvent {
            container: info.container,
            entity: scene_entity_id,
            event: ev_type,
            button,
            tick: tick_number,
            frame,
        });
    }
    context.update_crdt(
        SceneComponentId::POINTER_RESULT,
        CrdtType::GO_ENT,
        scene_entity_id,
        &PbPointerEventsResult {
            button: button as i32,
            hit: Some(RaycastHit {
                position: info
                    .position
                    .as_ref()
                    .map(|p| Vector3::world_vec_from_vec3(&(*p - scene_transform.translation()))),
                global_origin: None,
                direction: direction.map(|d| Vector3::abs_vec_from_vec3(&d.extend(0.0))),
                normal_hit: info.normal.as_ref().map(Vector3::world_vec_from_vec3),
                length: info.camera_distance.0,
                mesh_name: info.mesh_name.clone(),
                entity_id: scene_entity_id.as_proto_u32(),
            }),
            state: ev_type as i32,
            timestamp: timestamp.next_timestamp(),
            analog: None,
            tick_number,
        },
    );
}

fn resolve_scene_entity_id(
    maybe_scene_entity: Option<&SceneEntity>,
    maybe_foreign_player: Option<&ForeignPlayer>,
) -> SceneEntityId {
    maybe_scene_entity
        .map(|se| se.id)
        .unwrap_or_else(|| maybe_foreign_player.unwrap().scene_id)
}

/// Walks all pointer-event entries on the target. Returns the first in-range
/// configured button (used by the caller to reserve scene input priorities),
/// and emits a hover CRDT for each entry whose `event_type` matches `ev_type`.
fn send_hover_event(
    pointer_requests: &Query<(Option<&SceneEntity>, Option<&ForeignPlayer>, &PointerEvents)>,
    scenes: &mut Query<(&mut RendererSceneContext, &GlobalTransform)>,
    timestamp: &MonotonicTimestamp<PbPointerEventsResult>,
    info: &PointerTargetInfo,
    ev_type: PointerEventType,
    synthetic: &SyntheticPointer,
    log: &mut PointerEventLog,
    frame: u32,
) -> Option<InputAction> {
    let mut action = None;
    let Ok((maybe_scene_entity, maybe_foreign_player, pe)) = pointer_requests.get(info.container)
    else {
        return None;
    };

    for (scene, ev) in pe.iter_with_scene(maybe_scene_entity.map(|se| se.root)) {
        // Hover is cursor-domain: proximity entries never pass.
        if !info.cursor_reaches(ev) {
            continue;
        }
        action = Some(
            ev.event_info
                .as_ref()
                .and_then(|info| info.button.map(|_| info.button()))
                .unwrap_or(InputAction::IaAny),
        );

        if ev.event_type != ev_type as i32 {
            continue;
        }

        let Ok((mut context, scene_transform)) = scenes.get_mut(scene) else {
            continue;
        };

        write_pointer_result(
            &mut context,
            scene_transform,
            info,
            resolve_scene_entity_id(maybe_scene_entity, maybe_foreign_player),
            InputAction::IaPointer,
            ev_type,
            None,
            timestamp,
            synthetic,
            log,
            frame,
        );
    }

    action
}

/// Iterates entries pre-filtered by `(event_type, action)` and `mode`-appropriate
/// `interaction_type`, emitting a CRDT for each whose distance check passes.
/// Returns the last-written scene as the "consuming" scene, which the caller uses
/// to skip duplicate root-entity events.
fn send_action_event(
    pointer_requests: &Query<(Option<&SceneEntity>, Option<&ForeignPlayer>, &PointerEvents)>,
    scenes: &mut Query<(Entity, &mut RendererSceneContext, &GlobalTransform)>,
    timestamp: &MonotonicTimestamp<PbPointerEventsResult>,
    time: &Time,
    info: &PointerTargetInfo,
    mode: ActionCandidateMode,
    ev_type: PointerEventType,
    action: InputAction,
    direction: Option<Vec2>,
    synthetic: &SyntheticPointer,
    log: &mut PointerEventLog,
    frame: u32,
) -> Option<Entity> {
    let Ok((maybe_scene_entity, maybe_foreign_player, _)) = pointer_requests.get(info.container)
    else {
        return None;
    };

    let mut potential_entries =
        filtered_events(pointer_requests, info, mode, ev_type, action).peekable();
    potential_entries.peek()?;

    let mut consumer = None;
    let scene_entity_id = resolve_scene_entity_id(maybe_scene_entity, maybe_foreign_player);
    for (scene, ev) in potential_entries {
        if !info.in_scene {
            continue;
        }
        if !mode.passes_distance(
            ev.event_info.as_ref(),
            info.camera_distance.0,
            info.distance.0,
        ) {
            continue;
        }
        let Ok((_, mut context, scene_transform)) = scenes.get_mut(scene) else {
            return None;
        };

        debug!("({:?} / {action:?}) pointer hit", ev_type);
        write_pointer_result(
            &mut context,
            scene_transform,
            info,
            scene_entity_id,
            action,
            ev_type,
            direction,
            timestamp,
            synthetic,
            log,
            frame,
        );
        context.last_action_event = Some(time.elapsed_secs_f64());
        consumer = Some(scene);
    }
    consumer
}

/// Maximum `priority` across this candidate's entries that match `(category,
/// action)` after distance and interaction-type filtering. `None` means no entry
/// is eligible — the candidate doesn't compete in this bucket.
fn bucket_max_priority(
    pe: &PointerEvents,
    info: &PointerTargetInfo,
    mode: ActionCandidateMode,
    category: ActionCategory,
    action: InputAction,
) -> Option<u32> {
    if !info.in_scene {
        return None;
    }
    pe.iter()
        .filter(|e| {
            if event_category(e.event_type) != Some(category) {
                return false;
            }
            if !mode.matches_entry(e) {
                return false;
            }
            let event_button = e
                .event_info
                .as_ref()
                .and_then(|i| i.button)
                .unwrap_or(InputAction::IaAny as i32);
            if event_button != InputAction::IaAny as i32 && event_button != action as i32 {
                return false;
            }
            mode.passes_distance(
                e.event_info.as_ref(),
                info.camera_distance.0,
                info.distance.0,
            )
        })
        .map(|e| {
            e.event_info
                .as_ref()
                .and_then(|i| i.priority)
                .unwrap_or_else(|| mode.default_priority())
        })
        .max()
}

/// Picks the winning `(info, mode)` for an action bucket across the cursor target
/// and the proximity candidate set. Highest priority wins; on tie, cursor wins
/// over proximity, then nearest player distance wins. Returns `None` if no
/// candidate has an eligible entry.
pub fn resolve_action_winner(
    target: Option<&PointerTargetInfo>,
    proximity: &ProximityCandidates,
    pointer_requests: &Query<(Option<&SceneEntity>, Option<&ForeignPlayer>, &PointerEvents)>,
    category: ActionCategory,
    action: InputAction,
) -> Option<(PointerTargetInfo, ActionCandidateMode)> {
    let mut best: Option<(u32, PointerTargetInfo, ActionCandidateMode)> = None;

    let mut consider = |info: PointerTargetInfo, mode: ActionCandidateMode, prio: u32| {
        let beats = match &best {
            None => true,
            Some((bp, b_info, b_mode)) => match prio.cmp(bp) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => match (mode, *b_mode) {
                    (ActionCandidateMode::Cursor, ActionCandidateMode::Proximity) => true,
                    (ActionCandidateMode::Proximity, ActionCandidateMode::Cursor) => false,
                    _ => info.distance.0 < b_info.distance.0,
                },
            },
        };
        if beats {
            best = Some((prio, info, mode));
        }
    };

    if let Some(info) = target {
        if let Ok((_, _, pe)) = pointer_requests.get(info.container) {
            if let Some(prio) =
                bucket_max_priority(pe, info, ActionCandidateMode::Cursor, category, action)
            {
                consider(info.clone(), ActionCandidateMode::Cursor, prio);
            }
        }
    }

    for cand in &proximity.0 {
        let synthetic = PointerTargetInfo {
            container: cand.entity,
            mesh_name: None,
            distance: FloatOrd(cand.distance),
            camera_distance: FloatOrd(0.0),
            in_scene: true,
            // Proximity-emitted CRDTs report the closest point on the entity's
            // collider to the avatar in `RaycastHit.position`.
            position: Some(cand.nearest_point),
            normal: None,
            face: None,
            ty: PointerTargetType::World,
            screen_space: false,
        };
        if let Ok((_, _, pe)) = pointer_requests.get(cand.entity) {
            if let Some(prio) = bucket_max_priority(
                pe,
                &synthetic,
                ActionCandidateMode::Proximity,
                category,
                action,
            ) {
                consider(synthetic, ActionCandidateMode::Proximity, prio);
            }
        }
    }

    best.map(|(_, info, mode)| (info, mode))
}

/// Tracks per-entity proximity range state across frames and emits
/// `PetProximityEnter` / `PetProximityLeave` CRDTs on transitions. Tier-1 (state)
/// events: not gated by priority or button. An entity is "in range" iff it
/// appears in `ProximityCandidates` (the collection system gates entry by the
/// entity's loosest configured threshold). On enter, every PROXIMITY entry of
/// type `PetProximityEnter` whose own per-entry gate currently passes fires its
/// CRDT. On leave, every `PetProximityLeave` entry fires unconditionally (we are,
/// by definition, outside all per-entry gates).
///
/// Per-entity granularity (rather than per-entry-index) matches `send_hover_events`
/// and is robust to scenes mutating their entry list.
fn send_proximity_events(
    candidates: Res<ProximityCandidates>,
    pointer_events: Query<(&SceneEntity, &PointerEvents)>,
    mut scenes: Query<(&mut RendererSceneContext, &GlobalTransform)>,
    timestamp: Res<MonotonicTimestamp<PbPointerEventsResult>>,
    mut prev_in_range: Local<HashSet<Entity>>,
    synthetic: Res<SyntheticPointer>,
    mut log: ResMut<PointerEventLog>,
    frame: Res<FrameCount>,
) {
    let candidate_by_entity: HashMap<Entity, &ProximityCandidate> =
        candidates.0.iter().map(|c| (c.entity, c)).collect();
    let new_in_range: HashSet<Entity> = candidate_by_entity.keys().copied().collect();

    let mut emit = |entity: Entity,
                    pet: PointerEventType,
                    dist: f32,
                    position: Option<Vec3>,
                    scenes: &mut Query<(&mut RendererSceneContext, &GlobalTransform)>|
     -> Option<()> {
        let (scene_entity, pe) = pointer_events.get(entity).ok()?;
        let pb_pe = pe.msg.get(&None)?;
        for entry in pb_pe.pointer_events.iter() {
            if entry.event_type != pet as i32 {
                continue;
            }
            if entry.interaction_type != Some(InteractionType::Proximity as i32) {
                continue;
            }
            if pet == PointerEventType::PetProximityEnter
                && !passes_proximity_distance_check(entry.event_info.as_ref(), dist)
            {
                continue;
            }
            let Ok((mut context, scene_transform)) = scenes.get_mut(scene_entity.root) else {
                continue;
            };
            // The SDK's per-entity dispatch expands `IA_ANY` to a list of real
            // input actions and matches `command.button` strictly — `IA_ANY`
            // itself is not in that list, so a result with `button=IA_ANY` never
            // dispatches. Default to `IaPointer` when the entry didn't specify
            // a button; honour an explicit one if it did.
            let button = entry
                .event_info
                .as_ref()
                .and_then(|i| i.button.map(|_| i.button()))
                .filter(|&b| b != InputAction::IaAny)
                .unwrap_or(InputAction::IaPointer);
            let info = PointerTargetInfo {
                container: entity,
                mesh_name: None,
                distance: FloatOrd(dist),
                camera_distance: FloatOrd(0.0),
                in_scene: true,
                position,
                normal: None,
                face: None,
                ty: PointerTargetType::World,
                screen_space: false,
            };
            write_pointer_result(
                &mut context,
                scene_transform,
                &info,
                scene_entity.id,
                button,
                pet,
                None,
                &timestamp,
                &synthetic,
                &mut log,
                frame.0,
            );
        }
        Some(())
    };

    for &entity in new_in_range.difference(&prev_in_range) {
        let cand = candidate_by_entity.get(&entity);
        let dist = cand.map(|c| c.distance).unwrap_or(0.0);
        let position = cand.map(|c| c.nearest_point);
        emit(
            entity,
            PointerEventType::PetProximityEnter,
            dist,
            position,
            &mut scenes,
        );
    }
    // LEAVE events fire after the entity has dropped out of every per-entry
    // gate, so we have no current `nearest_point`; emit `position: None`.
    for &entity in prev_in_range.difference(&new_in_range) {
        emit(
            entity,
            PointerEventType::PetProximityLeave,
            0.0,
            None,
            &mut scenes,
        );
    }

    *prev_in_range = new_in_range;
}

fn send_action_events(
    target: Res<PointerTarget>,
    proximity: Res<ProximityCandidates>,
    pointer_requests: Query<(Option<&SceneEntity>, Option<&ForeignPlayer>, &PointerEvents)>,
    mut scenes: Query<(Entity, &mut RendererSceneContext, &GlobalTransform)>,
    input_mgr: InputManager,
    walk: Res<WalkToggle>,
    timestamp: Res<MonotonicTimestamp<PbPointerEventsResult>>,
    time: Res<Time>,
    mut action_target: ResMut<PointerActionTarget>,
    mut locks: ResMut<CursorLocks>,
    player: Query<Entity, With<PrimaryUser>>,
    containing_scenes: ContainingScene,
    synthetic: Res<SyntheticPointer>,
    mut log: ResMut<PointerEventLog>,
    frame: Res<FrameCount>,
    mut presses: Local<ScenePresses>,
) {
    let mut events_and_consumers = Vec::default(); // (event type, button, option<consuming scene>)

    // An entity hears the walk key go down and up with the key, as any button, so a press capture
    // (a drag lock, and the cursor lock with it) ends with the key. The scene roots hear walking
    // start and stop instead (`WalkToggle`: a tap keeps it on until the next one), whatever entity
    // took the key's press.
    let edges = input_mgr.scene_edges(&mut presses);

    for down in edges.down.iter().map(IaToDcl::to_dcl) {
        let consumed_by = match resolve_action_winner(
            target.0.as_ref(),
            &proximity,
            &pointer_requests,
            ActionCategory::Press,
            down,
        ) {
            Some((info, mode)) => {
                // `send_action_event` is a no-op if the winner has no PetDown
                // entry, so calling it unconditionally is safe — and necessary,
                // since the press winner is now resolved per-category and may
                // be capturing the press only for drag.
                let consumed = send_action_event(
                    &pointer_requests,
                    &mut scenes,
                    &timestamp,
                    &time,
                    &info,
                    mode,
                    PointerEventType::PetDown,
                    down,
                    None,
                    &synthetic,
                    &mut log,
                    frame.0,
                );
                // Capture the press winner so subsequent PetDrag/Locked CRDTs
                // fire on the same entity even if cursor / proximity state
                // changes mid-drag. PetDragLocked overrides PetDrag when both
                // are present (HashMap.insert overwrites).
                if filtered_events(
                    &pointer_requests,
                    &info,
                    mode,
                    PointerEventType::PetDrag,
                    down,
                )
                .next()
                .is_some()
                {
                    debug!("added drag");
                    action_target.entities.insert(
                        down,
                        PressCapture {
                            info: info.clone(),
                            mode,
                            lock: false,
                        },
                    );
                }
                if filtered_events(
                    &pointer_requests,
                    &info,
                    mode,
                    PointerEventType::PetDragLocked,
                    down,
                )
                .next()
                .is_some()
                {
                    debug!("added drag lock");
                    action_target.entities.insert(
                        down,
                        PressCapture {
                            info: info.clone(),
                            mode,
                            lock: true,
                        },
                    );
                }
                consumed
            }
            None => None,
        };
        if down != InputAction::IaWalk {
            events_and_consumers.push((PointerEventType::PetDown, down, consumed_by));
        }
    }
    if walk.started() {
        events_and_consumers.push((PointerEventType::PetDown, InputAction::IaWalk, None));
    }

    // Release lifecycle. The Release category covers PetUp and PetDragEnd —
    // resolved independently from the press so a PetUp-only entity doesn't
    // outbid a PetDown-only proximity candidate for the press itself.
    for up in edges.up.iter().map(IaToDcl::to_dcl) {
        let consumed_by = match resolve_action_winner(
            target.0.as_ref(),
            &proximity,
            &pointer_requests,
            ActionCategory::Release,
            up,
        ) {
            Some((info, mode)) => send_action_event(
                &pointer_requests,
                &mut scenes,
                &timestamp,
                &time,
                &info,
                mode,
                PointerEventType::PetUp,
                up,
                None,
                &synthetic,
                &mut log,
                frame.0,
            ),
            None => None,
        };
        if up != InputAction::IaWalk {
            events_and_consumers.push((PointerEventType::PetUp, up, consumed_by));
        }
    }
    if walk.stopped() {
        events_and_consumers.push((PointerEventType::PetUp, InputAction::IaWalk, None));
    }

    // send any drags
    let frame_delta = input_mgr.get_analog(POINTER_SET, InputPriority::Scene);

    let mut any_drag_lock = false;
    for (input, cap) in action_target.entities.iter() {
        if frame_delta != Vec2::ZERO {
            send_action_event(
                &pointer_requests,
                &mut scenes,
                &timestamp,
                &time,
                &cap.info,
                cap.mode,
                if cap.lock {
                    PointerEventType::PetDragLocked
                } else {
                    PointerEventType::PetDrag
                },
                *input,
                Some(frame_delta),
                &synthetic,
                &mut log,
                frame.0,
            );
        }
        any_drag_lock |= cap.lock;
    }

    // send drag ends
    for up in edges.up.iter().map(IaToDcl::to_dcl) {
        if let Some(cap) = action_target.entities.remove(&up) {
            send_action_event(
                &pointer_requests,
                &mut scenes,
                &timestamp,
                &time,
                &cap.info,
                cap.mode,
                PointerEventType::PetDragEnd,
                up,
                None,
                &synthetic,
                &mut log,
                frame.0,
            );
        }
    }

    if any_drag_lock {
        locks.0.insert("pointer");
    } else {
        locks.0.remove("pointer");
    }

    // send events to scene roots
    if events_and_consumers.is_empty() {
        return;
    }

    let Ok(player) = player.single() else {
        return;
    };
    let containing_scenes = containing_scenes.get_area(player, PARCEL_SIZE);

    for (entity, mut context, _) in scenes
        .iter_mut()
        .filter(|(scene, ..)| containing_scenes.contains(scene))
    {
        let tick_number = context.tick_number;

        for &(pet, button, maybe_consumer) in &events_and_consumers {
            if maybe_consumer == Some(entity) {
                continue;
            }

            context.update_crdt(
                SceneComponentId::POINTER_RESULT,
                CrdtType::GO_ENT,
                SceneEntityId::ROOT,
                &PbPointerEventsResult {
                    button: button as i32,
                    hit: None,
                    state: pet as i32,
                    timestamp: timestamp.next_timestamp(),
                    analog: None,
                    tick_number,
                },
            );
        }
    }
}

#[derive(Default, Clone)]
struct PreviousHoverState(Option<HoverEvent>);

fn handle_hover_stream(
    mut events: EventReader<SystemApi>,
    mut senders: Local<Vec<RpcStreamSender<HoverEvent>>>,
    target: Res<PointerTarget>,
    actions: Query<&PointerEvents>,
    mut prev_state: Local<PreviousHoverState>,
) {
    // Collect new senders
    let new_senders = events
        .read()
        .filter_map(|ev| {
            if let SystemApi::GetHoverStream(s) = ev {
                Some(s.clone())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();

    senders.extend(new_senders);
    senders.retain(|s| !s.is_closed());

    if senders.is_empty() {
        return;
    }

    let event = target.0.as_ref().map(|t| HoverEvent {
        entered: true,
        target_type: t.ty,
        actions: actions
            .get(t.container)
            .map(|pe| {
                // The hover stream is the cursor pipeline; proximity entries
                // surface separately on GetProximityStream. Filter so the same
                // entity's proximity tooltips don't double-fire on the cursor
                // stream when the player happens to be aiming at it.
                cursor_entries(t, pe)
                    .map(|(event, reaches)| HoverAction {
                        event: event.clone(),
                        enabled: reaches,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    });

    if event != prev_state.0 {
        if let Some(mut prev) = prev_state.0.take() {
            prev.entered = false;
            for s in &senders {
                let _ = s.send(prev.clone());
            }
        }

        if let Some(ev) = &event {
            for s in &senders {
                let _ = s.send(ev.clone());
            }
        }

        prev_state.0 = event;
    }
}

/// Mirrors `handle_hover_stream` but for proximity. Sends a `ProximityEvent` to
/// subscribers when an entity enters/leaves the candidate set, or when the
/// `enabled` flag on any of its actions flips (per-entry distance gate crossing).
/// Distance and `nearest_point` are sampled at send-time, not streamed
/// per-frame — the system scene is expected to anchor UI rather than smoothly
/// follow it.
fn handle_proximity_stream(
    mut events: EventReader<SystemApi>,
    mut senders: Local<Vec<RpcStreamSender<ProximityEvent>>>,
    target: Res<PointerTarget>,
    candidates: Res<ProximityCandidates>,
    pointer_requests: Query<(Option<&SceneEntity>, Option<&ForeignPlayer>, &PointerEvents)>,
    mut prev_state: Local<HashMap<Entity, ProximityEvent>>,
) {
    let new_senders = events
        .read()
        .filter_map(|ev| {
            if let SystemApi::GetProximityStream(s) = ev {
                Some(s.clone())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    senders.extend(new_senders);
    senders.retain(|s| !s.is_closed());

    if senders.is_empty() {
        prev_state.clear();
        return;
    }

    // Per-frame cache of `(category, button) → winning entity` so we resolve
    // each bucket once even when several candidates share a category.
    let mut winner_cache: HashMap<(ActionCategory, InputAction), Option<Entity>> = HashMap::new();

    // Build current state: one ProximityEvent per in-range entity that wins at
    // least one action bucket. Tier-2 (PetUp/Down/Drag*) entries are filtered
    // to the priority winner; non-action proximity entries (PetProximityEnter
    // /Leave) are dropped from the tooltip stream — they're informational and
    // would otherwise fight for screen space with the actionable tooltip.
    let mut current: HashMap<Entity, ProximityEvent> = HashMap::new();
    for cand in &candidates.0 {
        let Ok((_, _, pe)) = pointer_requests.get(cand.entity) else {
            continue;
        };
        let mut actions: Vec<HoverAction> = Vec::new();
        for entry in pe.iter() {
            if entry.interaction_type != Some(InteractionType::Proximity as i32) {
                continue;
            }
            let Some(category) = event_category(entry.event_type) else {
                continue;
            };
            let button = entry
                .event_info
                .as_ref()
                .and_then(|i| i.button.map(|_| i.button()))
                .unwrap_or(InputAction::IaAny);
            let key = (category, button);
            let winner = *winner_cache.entry(key).or_insert_with(|| {
                resolve_action_winner(
                    target.0.as_ref(),
                    &candidates,
                    &pointer_requests,
                    category,
                    button,
                )
                .map(|(info, _)| info.container)
            });
            if winner != Some(cand.entity) {
                continue;
            }
            actions.push(HoverAction {
                event: entry.clone(),
                enabled: passes_proximity_distance_check(entry.event_info.as_ref(), cand.distance),
            });
        }
        if actions.is_empty() {
            continue;
        }
        current.insert(
            cand.entity,
            ProximityEvent {
                entered: true,
                entity: cand.entity.index(),
                entity_position: Vector3::world_vec_from_vec3(&cand.entity_position),
                actions,
            },
        );
    }

    let actions_match = |a: &[HoverAction], b: &[HoverAction]| -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| x.event == y.event && x.enabled == y.enabled)
    };

    // Emit leaves for entities that dropped out of the candidate set.
    for (entity, prev_ev) in prev_state.iter() {
        if !current.contains_key(entity) {
            let mut leave = prev_ev.clone();
            leave.entered = false;
            for s in &senders {
                let _ = s.send(leave.clone());
            }
        }
    }

    // Emit enters / refreshes for new candidates and any whose actions flipped.
    for (entity, curr_ev) in &current {
        let send = match prev_state.get(entity) {
            None => true,
            Some(prev_ev) => !actions_match(&prev_ev.actions, &curr_ev.actions),
        };
        if send {
            for s in &senders {
                let _ = s.send(curr_ev.clone());
            }
        }
    }

    *prev_state = current;
}

#[cfg(test)]
mod walk_toggle_tests {
    use super::*;
    use crate::initialize_scene::{LiveScenes, PointerResult, PortableScenes, ScenePointers};
    use common::inputs::InputMap;
    use dcl_component::proto_components::sdk::components::PbPointerEvents;
    use dcl_types::SceneId;
    use input_manager::{update_walk_toggle, CumulativeAxisData, InputPriorities, WalkToggle};
    use prost::Message;
    use scene_material::SceneBounds;

    const UNDER_THE_CURSOR: SceneEntityId = SceneEntityId {
        id: 512,
        generation: 0,
    };

    /// A scene the player stands in, with an entity under the cursor that takes any button's down
    /// and up and locks the pointer while that button is held (`PetDown`, `PetUp` and
    /// `PetDragLocked`, no button).
    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<InputMap>()
            .init_resource::<Time>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<CumulativeAxisData>()
            .init_resource::<InputPriorities>()
            .init_resource::<WalkToggle>()
            .init_resource::<ProximityCandidates>()
            .init_resource::<MonotonicTimestamp<PbPointerEventsResult>>()
            .init_resource::<PointerActionTarget>()
            .init_resource::<CursorLocks>()
            .init_resource::<SyntheticPointer>()
            .init_resource::<PointerEventLog>()
            .init_resource::<FrameCount>()
            .init_resource::<PortableScenes>()
            .add_systems(Update, (update_walk_toggle, send_action_events).chain());
        let scene = app
            .world_mut()
            .spawn((
                RendererSceneContext::new(
                    SceneId::DUMMY,
                    "scene".to_owned(),
                    "storage_root".to_owned(),
                    false,
                    0,
                    "title".to_owned(),
                    IVec2::ZERO,
                    HashSet::from_iter([IVec2::ZERO]),
                    vec![],
                    SceneBounds::default(),
                    vec![],
                    Entity::PLACEHOLDER,
                    0.,
                    false,
                    "sdk7",
                    false,
                    false,
                ),
                GlobalTransform::default(),
            ))
            .id();
        let entry = |event_type: PointerEventType| Entry {
            event_type: event_type as i32,
            interaction_type: None,
            event_info: None,
        };
        let container = app
            .world_mut()
            .spawn((
                SceneEntity {
                    root: scene,
                    scene_id: SceneId::DUMMY,
                    id: UNDER_THE_CURSOR,
                },
                PointerEvents::from(PbPointerEvents {
                    pointer_events: vec![
                        entry(PointerEventType::PetDown),
                        entry(PointerEventType::PetUp),
                        entry(PointerEventType::PetDragLocked),
                    ],
                }),
            ))
            .id();
        app.insert_resource(PointerTarget(Some(PointerTargetInfo {
            container,
            mesh_name: None,
            distance: FloatOrd(1.0),
            camera_distance: FloatOrd(1.0),
            in_scene: true,
            position: None,
            normal: None,
            face: None,
            ty: PointerTargetType::World,
            screen_space: false,
        })));
        let mut pointers = ScenePointers::default();
        pointers.insert(
            IVec2::ZERO,
            PointerResult::Exists {
                hash: "scene".to_owned(),
                urn: None,
            },
        );
        let mut live = LiveScenes::default();
        live.scenes.insert("scene".to_owned(), scene);
        app.insert_resource(pointers).insert_resource(live);
        app.world_mut().spawn((
            PrimaryUser::default(),
            GlobalTransform::from_xyz(8.0, 0.0, -8.0),
        ));
        (app, scene)
    }

    /// One frame that took `millis` before it, with the walk key's edges set before it, then the
    /// edges cleared as bevy does.
    fn frame(app: &mut App, millis: u64) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(millis));
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();
    }

    fn press(app: &mut App) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ControlLeft);
    }

    fn release(app: &mut App) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::ControlLeft);
    }

    /// A tap of the walk key within one frame: it toggles walking.
    fn tap(app: &mut App) {
        press(app);
        release(app);
        frame(app, 16);
    }

    fn captured(app: &App) -> bool {
        *app.world().resource::<PointerActionTarget>() != PointerActionTarget::default()
    }

    fn cursor_locked(app: &App) -> bool {
        app.world().resource::<CursorLocks>().0.contains("pointer")
    }

    /// The pointer results the scene got on `entity`.
    fn results(
        app: &App,
        scene: Entity,
        entity: SceneEntityId,
    ) -> Vec<(PointerEventType, InputAction)> {
        let context = app.world().get::<RendererSceneContext>(scene).unwrap();
        context
            .crdt_store
            .go
            .get(&SceneComponentId::POINTER_RESULT)
            .and_then(|results| results.0.get(&entity))
            .into_iter()
            .flatten()
            .map(|entry| {
                let result = PbPointerEventsResult::decode(entry.data.as_slice()).unwrap();
                (result.state(), result.button())
            })
            .collect()
    }

    const DOWN: (PointerEventType, InputAction) = (PointerEventType::PetDown, InputAction::IaWalk);
    const UP: (PointerEventType, InputAction) = (PointerEventType::PetUp, InputAction::IaWalk);

    #[test]
    fn an_entity_hears_the_walk_key_held_and_its_drag_lock_lasts_while_the_key_is_down() {
        let (mut app, scene) = app();
        press(&mut app);
        frame(&mut app, 16);
        assert_eq!(results(&app, scene, UNDER_THE_CURSOR), [DOWN]);
        assert_eq!(
            results(&app, scene, SceneEntityId::ROOT),
            [DOWN],
            "walking started"
        );
        assert!(captured(&app) && cursor_locked(&app), "the drag lock holds");

        frame(&mut app, 300);
        assert!(
            captured(&app) && cursor_locked(&app),
            "while the key is down"
        );

        release(&mut app);
        frame(&mut app, 16);
        assert_eq!(results(&app, scene, UNDER_THE_CURSOR), [DOWN, UP]);
        assert_eq!(
            results(&app, scene, SceneEntityId::ROOT),
            [DOWN, UP],
            "the hold ended: walking stopped"
        );
        assert!(!captured(&app), "the key's up ends the capture");
        frame(&mut app, 16);
        assert!(!cursor_locked(&app));
    }

    #[test]
    fn a_walk_tap_over_a_drag_lock_leaves_the_cursor_free_while_walking_stays_on() {
        let (mut app, scene) = app();
        tap(&mut app);
        assert_eq!(results(&app, scene, UNDER_THE_CURSOR), [DOWN, UP]);
        assert_eq!(
            results(&app, scene, SceneEntityId::ROOT),
            [DOWN],
            "walking toggled on"
        );
        assert!(!captured(&app), "no press capture outlasts the key");
        frame(&mut app, 16);
        assert!(!cursor_locked(&app), "nor the cursor lock");
        assert_eq!(results(&app, scene, SceneEntityId::ROOT), [DOWN]);

        tap(&mut app);
        assert_eq!(results(&app, scene, UNDER_THE_CURSOR), [DOWN, UP, DOWN, UP]);
        assert_eq!(
            results(&app, scene, SceneEntityId::ROOT),
            [DOWN, UP],
            "walking toggled off"
        );
    }
}

#[cfg(test)]
mod distance_tests {
    use super::*;
    use dcl_component::proto_components::sdk::components::pb_pointer_events::Info;

    fn info(max_distance: Option<f32>, max_player: Option<f32>, max_camera: Option<f32>) -> Info {
        Info {
            max_distance,
            max_player_distance: max_player,
            max_camera_distance: max_camera,
            ..Default::default()
        }
    }

    #[test]
    fn cursor_distance_rules() {
        // camera 100 along the ray, player 5 from the collider
        let check = |i: Info| passes_distance_check(Some(&i), 100.0, 5.0);
        // neither → player ≤ 10
        assert!(check(info(None, None, None)));
        assert!(!passes_distance_check(None, 100.0, 11.0));
        // max_distance is player distance; max_player_distance is a same-meaning alias (larger wins)
        assert!(check(info(Some(6.0), None, None)));
        assert!(!check(info(Some(4.0), None, None)));
        assert!(check(info(None, Some(6.0), None)));
        assert!(!check(info(None, Some(4.0), None)));
        assert!(check(info(Some(4.0), Some(6.0), None)));
        assert!(check(info(Some(6.0), Some(4.0), None)));
        assert!(!check(info(Some(3.0), Some(4.0), None)));
        // only max_camera_distance → camera distance
        assert!(check(info(None, None, Some(110.0))));
        assert!(!check(info(None, None, Some(90.0))));
        // both → either passes
        assert!(check(info(Some(4.0), None, Some(110.0))));
        assert!(check(info(Some(6.0), None, Some(90.0))));
        assert!(!check(info(Some(4.0), None, Some(90.0))));
    }

    #[test]
    fn proximity_distance_rules() {
        let check = |i: Info| passes_proximity_distance_check(Some(&i), 2.5);
        // neither → 3 m default
        assert!(check(info(None, None, None)));
        assert!(!passes_proximity_distance_check(None, 3.5));
        // max_distance and its alias both drive the threshold (larger wins); 0 disables
        assert!(check(info(Some(2.6), None, None)));
        assert!(!check(info(Some(2.4), None, None)));
        assert!(check(info(None, Some(2.6), None)));
        assert!(check(info(Some(2.4), Some(2.6), None)));
        assert!(check(info(Some(2.6), Some(2.4), None)));
        assert!(!check(info(Some(0.0), None, None)));
        // camera distance plays no part in proximity
        assert!(!check(info(Some(2.4), None, Some(100.0))));
    }
}

#[cfg(test)]
mod debug_pointer_tests {
    use bevy::ecs::system::SystemState;
    use dcl_component::proto_components::sdk::components::{
        pb_pointer_events::Info, PbPointerEvents,
    };
    use serde_json::{json, Value};

    use super::*;

    fn read(world: &mut World) -> Value {
        world.init_resource::<PointerTarget>();
        world.init_resource::<PointerRay>();
        world.init_resource::<PointerRayFromScreenCenter>();
        world.init_resource::<SyntheticPointer>();
        let mut state = SystemState::<PointerReading>::new(world);
        state.get(world).json()
    }

    #[test]
    fn with_no_target_the_pointer_reads_nothing() {
        let reading = read(&mut World::new());
        assert_eq!(reading["kind"], "nothing");
        assert!(reading["container"].is_null());
        assert!(reading["inPlayerScene"].is_null());
        assert!(reading["playerDistance"].is_null());
        assert!(reading["ray"].is_null());
        assert_eq!(reading["entries"], json!([]));
        assert_eq!(reading["rayFromScreenCenter"], false);
    }

    /// A world with the pointer on entity 512 of a scene, carrying a `PetDown` entry in reach
    /// at 2 m; `in_scene` says whether the player stands in that scene.
    fn pointing_at_a_scene_entity(in_scene: bool) -> World {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let pointer_events = PointerEvents::from(PbPointerEvents {
            pointer_events: vec![Entry {
                event_type: PointerEventType::PetDown as i32,
                interaction_type: None,
                event_info: Some(Info {
                    button: Some(InputAction::IaPrimary as i32),
                    hover_text: Some("Open".to_owned()),
                    max_distance: Some(5.0),
                    ..Default::default()
                }),
            }],
        });
        let container = world.spawn(pointer_events).id();
        world.entity_mut(container).insert(ContainerEntity {
            container,
            root,
            container_id: SceneEntityId::from_proto_u32(512),
        });
        world.insert_resource(PointerTarget(Some(PointerTargetInfo {
            container,
            mesh_name: None,
            distance: FloatOrd(2.0),
            camera_distance: FloatOrd(4.5),
            in_scene,
            position: Some(Vec3::new(1.0, 2.0, -3.0)),
            normal: None,
            face: None,
            ty: PointerTargetType::World,
            screen_space: false,
        })));
        world.insert_resource(PointerRay(Some(Ray3d::new(Vec3::ZERO, Dir3::NEG_Z))));

        world
    }

    #[test]
    fn a_scene_entity_reads_with_its_entries_and_hover_text_in_scene_axes() {
        let mut world = pointing_at_a_scene_entity(true);
        let reading = read(&mut world);
        assert_eq!(reading["kind"], "scene_entity");
        assert_eq!(reading["container"], 512);
        assert_eq!(reading["inPlayerScene"], true);
        // the root carries no scene context here
        assert!(reading["scene"].is_null());
        assert_eq!(reading["hitPoint"], json!({ "x": 1.0, "y": 2.0, "z": 3.0 }));
        assert_eq!(reading["playerDistance"], 2.0);
        assert_eq!(reading["cameraDistance"], 4.5);
        assert_eq!(reading["entries"][0]["button"], "IaPrimary");
        assert_eq!(reading["entries"][0]["hoverText"], "Open");
        assert_eq!(reading["entries"][0]["enabled"], true);
        assert_eq!(reading["ray"]["direction"]["z"], 1.0);
    }

    #[test]
    fn a_neighbouring_scenes_entity_is_still_a_scene_entity_out_of_the_cursors_reach() {
        let reading = read(&mut pointing_at_a_scene_entity(false));
        assert_eq!(reading["kind"], "scene_entity");
        assert_eq!(reading["container"], 512);
        assert_eq!(reading["inPlayerScene"], false);
        assert_eq!(reading["entries"][0]["enabled"], false);
        assert_eq!(reading["entries"][0]["tooFar"], false);
    }

    #[test]
    fn a_screen_ui_target_has_no_distances_and_no_scene_to_stand_in() {
        let mut world = pointing_at_a_scene_entity(true);
        {
            // as resolved for a screen-space node, with the resolver's placeholders; the UI
            // hover may have moved on since (the target can trail it by a frame), which this
            // reading does not consult
            let mut target = world.resource_mut::<PointerTarget>();
            let info = target.0.as_mut().unwrap();
            (info.ty, info.screen_space, info.position) = (PointerTargetType::Ui, true, None);
            (info.distance, info.camera_distance) = (FloatOrd(0.0), FloatOrd(0.0));
        }
        let reading = read(&mut world);
        assert_eq!(reading["kind"], "ui");
        assert_eq!(reading["container"], 512);
        assert!(reading["inPlayerScene"].is_null());
        assert!(reading["hitPoint"].is_null());
        assert!(reading["playerDistance"].is_null());
        assert!(reading["cameraDistance"].is_null());
    }

    #[test]
    fn a_ray_through_the_screen_centre_is_reported_only_while_there_is_a_ray() {
        let mut world = pointing_at_a_scene_entity(true);
        world.insert_resource(PointerRayFromScreenCenter(true));
        assert_eq!(read(&mut world)["rayFromScreenCenter"], true);
        world.resource_mut::<PointerRay>().0 = None;
        assert_eq!(read(&mut world)["rayFromScreenCenter"], false);
    }
}

#[cfg(test)]
mod pan_tests {
    use super::*;

    /// A scene UI button under the hidden cursor, with UI focus on it, as when a native drag
    /// ends over one.
    fn app_over_scene_ui(panning: bool) -> App {
        let mut app = App::new();
        app.init_resource::<WorldPointerTarget>()
            .init_resource::<PointerTarget>()
            .init_resource::<FrameCount>()
            .init_resource::<SyntheticPointer>()
            .insert_resource(PanHoldsPointer(panning))
            .add_systems(Update, resolve_pointer_target);
        let button = app
            .world_mut()
            .spawn((Interaction::Hovered, MouseInteractionComponent))
            .id();
        app.insert_resource(UiPointerTarget(UiPointerTargetValue::Primary(button, None)));
        app
    }

    #[test]
    fn a_pan_holding_the_pointer_targets_no_scene_ui() {
        let mut app = app_over_scene_ui(true);
        app.update();
        assert!(app.world().resource::<PointerTarget>().0.is_none());
    }

    #[test]
    fn without_a_pan_scene_ui_is_the_target() {
        let mut app = app_over_scene_ui(false);
        app.update();
        let target = app.world().resource::<PointerTarget>().0.clone();
        assert_eq!(target.map(|t| t.ty), Some(PointerTargetType::Ui));
    }
}

#[cfg(test)]
mod pointer_target_tests {
    use super::*;
    use crate::{
        initialize_scene::{LiveScenes, PointerResult, PortableScenes, ScenePointers},
        update_scene::synthetic_pointer::{Anchor, Hold, SyntheticAim},
        update_world::mesh_collider::regions_of_parcels,
    };
    use bevy::ecs::system::RunSystemOnce;
    use dcl_types::SceneId;
    use rapier3d_f64::prelude::{ColliderBuilder, Group, InteractionGroups, InteractionTestMode};
    use scene_material::SceneBounds;

    /// A world with the notch scene below and the player aiming along -z at the post behind it.
    fn notch_world() -> (World, Entity) {
        // A scene around a notch: parcels (0, 0) and (2, 0), joined by the row (0, 1), (1, 1),
        // (2, 1). The notch at (1, 0), which is not the scene's, spans world x 16 to 32 and z
        // -16 to 0; the scene's row behind it spans z -32 to -16.
        let parcels = [(0, 0), (2, 0), (0, 1), (1, 1), (2, 1)];
        let regions = regions_of_parcels(&parcels);
        let parcels = parcels.map(|(x, y)| IVec2::new(x, y));

        let mut world = World::new();
        let mut context = RendererSceneContext::new(
            SceneId::DUMMY,
            "scene".to_owned(),
            "storage_root".to_owned(),
            false,
            0,
            "title".to_owned(),
            IVec2::ZERO,
            parcels.into_iter().collect(),
            regions.clone(),
            SceneBounds::default(),
            vec![],
            Entity::PLACEHOLDER,
            0.,
            false,
            "sdk7",
            false,
            false,
        );
        let mut colliders = SceneColliderData::for_regions(&regions, parcels.len());

        // two posts of the scene on the line x = 24: one over the notch, one in the row behind
        let [_in_the_notch, behind_the_notch] = [(1, -8.0), (2, -24.0)].map(|(index, z)| {
            let entity = world.spawn_empty().id();
            let scene_entity = SceneEntityId {
                id: 512 + index,
                generation: 0,
            };
            context.associate_bevy_entity(scene_entity, entity);
            let id = ColliderId::new(scene_entity, None, 0);
            let layers = Group::from_bits_truncate(ColliderLayer::ClPointer as u32);
            let collider = ColliderBuilder::cuboid(0.5, 0.5, 0.5)
                .collision_groups(InteractionGroups::new(
                    layers,
                    layers,
                    InteractionTestMode::And,
                ))
                .build();
            colliders.set_collider(&id, collider, Some(entity));
            colliders.update_collider_transform(
                &id,
                &GlobalTransform::from(
                    Transform::from_xyz(24.0, 2.0, z).with_scale(Vec3::new(1.0, 4.0, 1.0)),
                ),
            );
            entity
        });
        let scene = world.spawn((context, colliders)).id();

        let mut pointers = ScenePointers::default();
        for parcel in parcels {
            pointers.insert(
                parcel,
                PointerResult::Exists {
                    hash: "scene".to_owned(),
                    urn: None,
                },
            );
        }
        let mut live = LiveScenes::default();
        live.scenes.insert("scene".to_owned(), scene);
        world.insert_resource(pointers);
        world.insert_resource(live);
        world.init_resource::<PortableScenes>();
        let shared = world.spawn(AvatarColliderSet::default()).id();
        world.insert_resource(CrdtContexts(
            [(String::new(), shared)].into_iter().collect(),
        ));
        world.init_resource::<WorldPointerTarget>();
        world.init_resource::<PointerRay>();
        world.init_resource::<PointerRayFromScreenCenter>();
        world.init_resource::<LeftDragPan>();
        world.init_resource::<PanHoldsPointer>();

        // the player stands in the notch and aims along -z at the post behind it
        world.spawn((
            PrimaryUser::default(),
            GlobalTransform::from_xyz(24.0, 0.0, -2.0),
        ));
        world.spawn((
            Camera::default(),
            PrimaryCamera::default(),
            GlobalTransform::from_xyz(24.0, 2.0, -2.0),
        ));
        let target = world
            .spawn(GlobalTransform::from_xyz(24.0, 2.0, -24.0))
            .id();
        world.insert_resource(SyntheticPointer(Some(SyntheticAim {
            scene,
            entity: SceneEntityId {
                id: 514,
                generation: 0,
            },
            target,
            anchor: Anchor::Origin,
            hold: Hold::Open,
            started_frame: 0,
        })));

        (world, behind_the_notch)
    }

    #[test]
    fn the_pointer_passes_a_scenes_collider_over_another_scenes_parcel() {
        let (mut world, behind_the_notch) = notch_world();

        world.run_system_once(update_pointer_target).unwrap();

        let hit = world.resource::<WorldPointerTarget>().0.clone().unwrap();
        assert_eq!(hit.container, behind_the_notch);
        assert!((hit.camera_distance.0 - 21.5).abs() < 1e-3);
    }

    #[test]
    fn the_pointer_passes_through_a_player_hidden_by_moderation() {
        let (mut world, behind_the_notch) = notch_world();
        // a remote player standing between the camera and the post
        let player = world.spawn(BlockedOrBanned).id();
        let id = ColliderId::new(
            SceneEntityId {
                id: 600,
                generation: 0,
            },
            None,
            0,
        );
        let shared = world.resource::<CrdtContexts>().shared();
        let mut avatars = world.get_mut::<AvatarColliderSet>(shared).unwrap();
        avatars.collider_data.set_collider(
            &id,
            ColliderBuilder::capsule_y(0.5, 0.4).build(),
            Some(player),
        );
        avatars
            .collider_data
            .update_collider_transform(&id, &GlobalTransform::from_xyz(24.0, 2.0, -12.0));
        avatars.lookup.insert(id, player);

        world.run_system_once(update_pointer_target).unwrap();
        let hit = world.resource::<WorldPointerTarget>().0.clone().unwrap();
        assert_eq!(hit.container, behind_the_notch);
        assert_eq!(hit.ty, PointerTargetType::World);

        world.entity_mut(player).remove::<BlockedOrBanned>();
        world.run_system_once(update_pointer_target).unwrap();
        let hit = world.resource::<WorldPointerTarget>().0.clone().unwrap();
        assert_eq!(hit.container, player);
        assert_eq!(hit.ty, PointerTargetType::Avatar);
    }

    #[test]
    fn the_players_own_avatar_does_not_hide_what_is_behind_it() {
        let (mut world, behind_the_notch) = notch_world();
        // the player's capsule across the ray, in front of the post
        let own_avatar = world.spawn_empty().id();
        let id = ColliderId::new(SceneEntityId::PLAYER, None, 0);
        let capsule = ColliderBuilder::capsule_y(0.5, 0.3).build();
        let shared = world.resource::<CrdtContexts>().shared();
        let mut avatars = world.get_mut::<AvatarColliderSet>(shared).unwrap();
        avatars
            .collider_data
            .set_collider(&id, capsule, Some(own_avatar));
        avatars
            .collider_data
            .update_collider_transform(&id, &GlobalTransform::from_xyz(24.0, 2.0, -8.0));
        avatars.lookup.insert(id, own_avatar);

        world.run_system_once(update_pointer_target).unwrap();

        let hit = world.resource::<WorldPointerTarget>().0.clone().unwrap();
        assert_eq!(hit.container, behind_the_notch);
    }
}
