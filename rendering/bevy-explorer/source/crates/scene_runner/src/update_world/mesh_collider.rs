use std::{
    f64::consts::FRAC_1_SQRT_2,
    marker::PhantomData,
    sync::atomic::{AtomicU64, Ordering},
};

use bevy::{
    diagnostic::FrameCount,
    math::{DVec3, Vec3},
    pbr::{wireframe::Wireframe, NotShadowCaster, NotShadowReceiver},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::mesh::VertexAttributeValues,
};
use bevy_console::ConsoleCommand;
use rapier3d_f64::{
    parry::{
        self,
        query::{DefaultQueryDispatcher, Ray, ShapeCastHit, ShapeCastOptions},
        shape::{Ball, Capsule},
    },
    prelude::*,
};

use crate::{
    gltf_resolver::GltfMeshResolver,
    update_world::{
        gltf_container::{mesh_to_parry_shape, GltfProcessing},
        mesh_renderer::truncated_cone::TruncatedCone,
    },
    ContainerEntity, PrimaryUser, RendererSceneContext, SceneSets,
};
use common::{
    dynamics::{walkable, PLAYER_COLLIDER_HEIGHT, PLAYER_COLLIDER_OVERLAP, PLAYER_COLLIDER_RADIUS},
    sets::PostUpdateSets,
    structs::ShowOutOfBounds,
};
use console::DoAddConsoleCommand;
use dcl_component::{
    proto_components::sdk::components::{pb_mesh_collider, ColliderLayer, PbMeshCollider},
    SceneComponentId, SceneEntityId,
};
use dcl_types::interface::ComponentPosition;
use scene_material::BoundRegion;

use super::AddCrdtInterfaceExt;

mod bounds;
use bounds::ColliderBounds;
mod camera;
pub use camera::{BallHit, BallSweep};
mod volume;
pub(crate) use volume::parcel_answer_distance;
use volume::SceneVolume;

pub struct MeshColliderPlugin;

pub trait ColliderType: Clone + 'static {
    fn is_trigger() -> bool;
    fn primitive_debug_color() -> Color;
    fn gltf_debug_color() -> Color;
}

#[derive(Clone, Debug)]
pub struct CtCollider;
impl ColliderType for CtCollider {
    fn is_trigger() -> bool {
        false
    }

    fn primitive_debug_color() -> Color {
        Color::srgba(1.0, 0.0, 0.0, 0.2)
    }

    fn gltf_debug_color() -> Color {
        Color::srgba(0.0, 1.0, 0.0, 0.2)
    }
}

#[derive(Component, Clone, Debug)]
pub struct MeshCollider<T: ColliderType> {
    pub shape: MeshColliderShape,
    pub collision_mask: u32,
    pub mesh_name: Option<String>,
    pub index: u32,
    pub _p: PhantomData<fn() -> T>,
}

impl Default for MeshCollider<CtCollider> {
    fn default() -> Self {
        Self {
            shape: MeshColliderShape::Box,
            collision_mask: ColliderLayer::ClPointer as u32 | ColliderLayer::ClPhysics as u32,
            mesh_name: Default::default(),
            index: Default::default(),
            _p: Default::default(),
        }
    }
}

#[derive(Component)]
pub struct DisableCollisions;

#[derive(Clone, Debug, Default)]
pub enum MeshColliderShape {
    #[default]
    Box,
    Cylinder {
        radius_top: f32,
        radius_bottom: f32,
    },
    Plane,
    Sphere,
    Shape(SharedShape, Handle<Mesh>),
    GltfShape {
        gltf_src: String,
        name: String,
    },
}

impl From<PbMeshCollider> for MeshCollider<CtCollider> {
    fn from(value: PbMeshCollider) -> Self {
        let shape = match value.mesh {
            Some(pb_mesh_collider::Mesh::Box(_)) => MeshColliderShape::Box,
            Some(pb_mesh_collider::Mesh::Plane(_)) => MeshColliderShape::Plane,
            Some(pb_mesh_collider::Mesh::Sphere(_)) => MeshColliderShape::Sphere,
            Some(pb_mesh_collider::Mesh::Cylinder(pb_mesh_collider::CylinderMesh {
                radius_bottom,
                radius_top,
            })) => MeshColliderShape::Cylinder {
                radius_top: radius_top.unwrap_or(0.5),
                radius_bottom: radius_bottom.unwrap_or(0.5),
            },
            Some(pb_mesh_collider::Mesh::Gltf(pb_mesh_collider::GltfMesh { gltf_src, name })) => {
                MeshColliderShape::GltfShape { gltf_src, name }
            }
            _ => MeshColliderShape::Box,
        };

        Self {
            shape,
            // TODO update to u32
            collision_mask: value
                .collision_mask
                .unwrap_or(ColliderLayer::ClPointer as u32 | ColliderLayer::ClPhysics as u32),
            ..Default::default()
        }
    }
}

pub fn add_collider_systems<T: ColliderType>(app: &mut App) {
    // Collider components are created in RunLoop (by scene messages) and in the SpawnScene
    // schedule (by glTF processing). PostUpdate propagates their global transforms before
    // the next Init registers and positions them for Input raycasts and triggers.
    app.add_systems(Update, update_colliders::<T>.in_set(SceneSets::Init));

    // update collider transforms before queries and scenes are run, but after global transforms are updated (at end of prior frame)
    app.add_systems(
        PostUpdate,
        update_collider_transforms::<T>.in_set(PostUpdateSets::ColliderUpdate),
    );

    // clean up colliders from SceneColliderData whenever HasCollider is removed (including entity despawn)
    app.add_observer(on_collider_removed::<T>);

    // show debugs whenever (skip entirely unless debug is enabled or was just disabled)
    app.init_resource::<DebugColliders>();
    app.add_systems(
        Update,
        render_debug_colliders::<T>
            .run_if(|debug: Res<DebugColliders>| debug.0 != 0 || debug.is_changed()),
    );
}

impl Plugin for MeshColliderPlugin {
    fn build(&self, app: &mut App) {
        app.add_crdt_lww_component::<PbMeshCollider, MeshCollider<CtCollider>>(
            SceneComponentId::MESH_COLLIDER,
            ComponentPosition::EntityOnly,
        );

        app.add_event::<PlayerCollisionToggled>();
        app.add_systems(
            Update,
            propagate_disabled::<CtCollider>.in_set(SceneSets::Init),
        );

        app.init_resource::<ShowOutOfBounds>();
        app.add_systems(
            Update,
            update_scene_collider_data.in_set(SceneSets::PostInit),
        );

        // in postinit - update collider transforms
        add_collider_systems::<CtCollider>(app);

        app.add_preview_console_command::<DebugColliderCommand, _>(debug_colliders);
    }
}

#[derive(Debug, Hash, PartialEq, Eq, PartialOrd, Ord, Clone, Default)]
pub struct ColliderId {
    pub entity: SceneEntityId,
    pub name: Option<String>,
    pub index: u32,
}

impl ColliderId {
    pub fn new(entity: SceneEntityId, name: Option<String>, index: u32) -> Self {
        Self {
            entity,
            name,
            index,
        }
    }
}

#[derive(Debug)]
pub struct RaycastResult {
    pub id: ColliderId,
    pub toi: f32,
    pub normal: Vec3,
    pub face: Option<usize>,
    pub position: Vec3,
}

/// The colliders a query meets, by layer. A bare mask meets a collider on any of its layers.
#[derive(Clone, Copy, Debug)]
pub struct ColliderLayers {
    any: u32,
    /// a collider on every one of these is met too
    all: u32,
    skip_disabled: bool,
}

impl From<u32> for ColliderLayers {
    fn from(mask: u32) -> Self {
        Self {
            any: mask,
            all: 0,
            skip_disabled: false,
        }
    }
}

impl ColliderLayers {
    /// What stops the third-person camera: SDK colliders on both `CL_PHYSICS` and `CL_POINTER`
    /// (the `MeshCollider` and invisible-mesh default) and the terrain ground. Physics-only,
    /// pointer-only and custom-layer colliders, so a scene can keep one out of the camera's way,
    /// border walls, landscape solids and colliders that are off for the player don't.
    pub const CAMERA: Self = Self {
        any: GROUND_COLLISION_MASK,
        all: ColliderLayer::ClPhysics as u32 | ColliderLayer::ClPointer as u32,
        skip_disabled: true,
    };

    fn groups(self) -> InteractionGroups {
        let layers = Group::from_bits_truncate(self.any | self.all);
        InteractionGroups::new(layers, layers, InteractionTestMode::And)
    }

    fn admits(self, collider: &Collider) -> bool {
        let memberships = collider.collision_groups().memberships.bits();
        memberships & self.any != 0 || (self.all != 0 && memberships & self.all == self.all)
    }
}

struct ColliderState {
    entity: Option<Entity>,
    base_collider: Collider,
    translation: Vec3,
    rotation: Quat,
    scale: Vec3,
    /// its scaled size was at least `COLLIDER_DISABLE_SIZE` at its last rescale
    large_enough: bool,
    /// it lies within the scene's bounds
    in_bounds: bool,
}

#[derive(Component, Default)]
pub struct SceneColliderData {
    /// Every change a query can see (a collider added, removed, moved, reshaped, or switched on
    /// or off) is recorded in `changes`, which both feeds the bvh and stamps the collider's layers
    /// for [`Self::layers_version`]. A new way of changing a collider goes through
    /// [`ColliderChanges`]; one that skips it leaves the bvh stale and trigger areas showing old
    /// overlaps.
    collider_set: ColliderSet,
    scaled_collider: bimap::BiMap<ColliderId, ColliderHandle>,
    collider_state: HashMap<ColliderId, ColliderState>,
    bvh: BroadPhaseBvh,
    changes: ColliderChanges,
    dummy_rapier_structs: (IslandManager, RigidBodySet),
    disabled: HashSet<ColliderHandle>,
    bounds: ColliderBounds,
    volume: SceneVolume,
}

/// Collider changes the bvh has not taken in yet, and the stamp of the last change on each
/// collision layer. Each method records both, so neither can be done without the other.
#[derive(Default)]
struct ColliderChanges {
    changed: HashSet<ColliderHandle>,
    removed: HashSet<ColliderHandle>,
    /// per collision layer bit, the stamp of the last change to a collider on that layer
    layer_stamps: [u64; 32],
}

impl ColliderChanges {
    /// A collider in `groups` was added, moved or reshaped.
    fn changed(&mut self, handle: ColliderHandle, groups: InteractionGroups) {
        stamp_layers(&mut self.layer_stamps, groups);
        self.changed.insert(handle);
    }

    /// A collider in `groups` was switched back on, so it returns to the bvh.
    fn enabled(&mut self, handle: ColliderHandle, groups: InteractionGroups) {
        self.removed.remove(&handle);
        self.changed(handle, groups);
    }

    /// A collider in `groups` was removed or switched off, so it leaves the bvh.
    fn removed(&mut self, handle: ColliderHandle, groups: InteractionGroups) {
        stamp_layers(&mut self.layer_stamps, groups);
        self.removed.insert(handle);
    }

    fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty()
    }
}

/// Stamps for [`SceneColliderData::layers_version`], shared by every collider set so a stamp is
/// never reused and each new one is larger than any before it.
static NEXT_LAYER_STAMP: AtomicU64 = AtomicU64::new(1);

/// Records a change to a collider in `groups` on each layer it belongs to or filters on.
fn stamp_layers(layer_stamps: &mut [u64; 32], groups: InteractionGroups) {
    let bits = groups.memberships.bits() | groups.filter.bits();
    if bits == 0 {
        return;
    }
    let stamp = NEXT_LAYER_STAMP.fetch_add(1, Ordering::Relaxed);
    for (bit, layer_stamp) in layer_stamps.iter_mut().enumerate() {
        if bits & (1 << bit) != 0 {
            *layer_stamp = stamp;
        }
    }
}

impl SceneColliderData {
    pub(crate) fn collider_count(&self) -> usize {
        self.collider_set.len()
    }

    /// Collider data of a scene of `parcels` parcels in `regions`. A collider placed with
    /// [`Self::update_collider_transform`] is on only while it lies within the rectangle around
    /// them and under their height limit; triggers are exempt. The `in_scene` casts and
    /// [`Self::reaches_avatar`] answer only in the space over the regions. No regions: no limit.
    pub fn for_regions(regions: &[BoundRegion], parcels: usize) -> Self {
        Self {
            bounds: ColliderBounds::new(regions, parcels),
            volume: SceneVolume::new(regions),
            ..Default::default()
        }
    }

    /// The height above which the scene's colliders are off; none when they have no limit.
    pub(crate) fn height_limit(&self) -> Option<f64> {
        self.bounds.height()
    }

    /// Changes whenever a collider on any layer in `mask` is added, removed, moved, reshaped or
    /// switched on or off, so a query filtered to `mask` returns what it returned while this
    /// value holds.
    pub(crate) fn layers_version(&self, mask: u32) -> u64 {
        self.changes
            .layer_stamps
            .iter()
            .enumerate()
            .filter(|(bit, _)| mask & (1 << bit) != 0)
            .map(|(_, stamp)| *stamp)
            .max()
            .unwrap_or_default()
    }

    /// Colliders that are off because they reach outside the scene's bounds.
    pub(crate) fn out_of_bounds_count(&self) -> usize {
        self.collider_state
            .values()
            .filter(|state| !state.in_bounds)
            .count()
    }
}

/// A scene flushes its bvh by itself once this many removed colliders wait for it. Queries
/// flush, but nothing may query a scene the player is far from, and one that keeps replacing its
/// colliders would gather their handles without limit.
const PENDING_REMOVALS_BEFORE_FLUSH: usize = 1024;
// max world-space size change (metres) before we rebuild the scaled shape
const COLLIDER_RESCALE_SIZE: f32 = 0.01;
// disable colliders whose largest scaled extent falls below this (metres)
const COLLIDER_DISABLE_SIZE: f32 = 0.01;
pub(crate) const RAYCAST_EPSILON: f64 = 0.0001;

pub trait ScaleShapeExt {
    fn scale_ext(&self, req_scale: Vec3) -> SharedShape;
}

impl ScaleShapeExt for dyn Shape {
    fn scale_ext(&self, req_scale_glam: Vec3) -> SharedShape {
        let req_scale = req_scale_glam.as_dvec3().into();
        match self.as_typed_shape() {
            TypedShape::Ball(b) => match b.scaled(&req_scale, 5).unwrap() {
                itertools::Either::Left(ball) => SharedShape::new(ball),
                itertools::Either::Right(convex) => SharedShape::new(convex),
            },
            TypedShape::Cuboid(c) => SharedShape::new(c.scaled(&req_scale)),
            TypedShape::ConvexPolyhedron(p) => {
                SharedShape::new(p.clone().scaled(&req_scale).unwrap())
            }
            TypedShape::Compound(c) => {
                let scaled_items = c
                    .shapes()
                    .iter()
                    .map(|(iso, shape)| {
                        let mut vector = iso.translation.vector;
                        // TODO gotta be a clean way to do this
                        vector[0] *= req_scale.x;
                        vector[1] *= req_scale.y;
                        vector[2] *= req_scale.z;
                        (
                            Isometry {
                                rotation: iso.rotation,
                                translation: Translation { vector },
                            },
                            shape.0.scale_ext(req_scale_glam),
                        )
                    })
                    .collect();
                SharedShape::compound(scaled_items)
            }
            TypedShape::TriMesh(trimesh) => SharedShape::new(trimesh.clone().scaled(&req_scale)),
            _ => panic!(),
        }
    }
}

impl SceneColliderData {
    pub fn set_collider(
        &mut self,
        id: &ColliderId,
        new_collider: Collider,
        entity: Option<Entity>,
    ) {
        self.remove_collider(id);

        self.collider_state.insert(
            id.to_owned(),
            ColliderState {
                entity,
                base_collider: new_collider.clone(),
                translation: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
                large_enough: true,
                in_bounds: true,
            },
        );

        let groups = new_collider.collision_groups();
        let handle = self.collider_set.insert(new_collider);
        self.changes.changed(handle, groups);
        self.scaled_collider.insert(id.to_owned(), handle);
        debug!("set {id:?} collider");
    }

    /// Ground heightfield over a regular grid centred on `centre`. `heights` is row-major with
    /// rows along +z and columns along +x. Parry splits each cell from (x0, z1) to (x1, z0),
    /// which is unity-explorer's terrain collider triangulation after the z flip. It is physical
    /// ground, so scene `CL_PHYSICS` casts hit it as well as the avatar.
    pub fn set_ground_heightfield(
        &mut self,
        id: &ColliderId,
        rows: usize,
        cols: usize,
        heights: &[f32],
        size: Vec2,
        centre: Vec3,
    ) {
        let heights = rapier3d_f64::na::DMatrix::from_fn(rows, cols, |row, col| {
            f64::from(heights[row * cols + col])
        });
        let collider = ColliderBuilder::heightfield(
            heights,
            Vector::new(f64::from(size.x), 1.0, f64::from(size.y)),
        )
        .translation(centre.as_dvec3().into())
        .collision_groups(InteractionGroups::new(
            Group::from_bits_truncate(ColliderLayer::ClPhysics as u32 | GROUND_COLLISION_MASK),
            Group::from_bits_truncate(ColliderLayer::ClPhysics as u32 | GROUND_COLLISION_MASK),
            InteractionTestMode::And,
        ))
        .build();
        self.set_collider(id, collider, None);
    }

    /// Invisible box on the physics layer only (unity-explorer's border colliders): it blocks the
    /// avatar like a scene wall, and isn't hit by raycasts unless the entity is included in them.
    pub fn set_wall(&mut self, id: &ColliderId, centre: Vec3, half_extents: Vec3, rotation: Quat) {
        let half_extents = half_extents.as_dvec3();
        let collider = ColliderBuilder::cuboid(half_extents.x, half_extents.y, half_extents.z)
            .position(Isometry::from_parts(
                centre.as_dvec3().into(),
                rotation.as_dquat().into(),
            ))
            .collision_groups(InteractionGroups::new(
                Group::from_bits_truncate(ColliderLayer::ClPhysics as u32),
                Group::from_bits_truncate(ColliderLayer::ClPhysics as u32),
                InteractionTestMode::And,
            ))
            .build();
        self.set_collider(id, collider, None);
    }

    /// Capsule outside any scene (landscape tree trunks) on the physics layer: it blocks the
    /// avatar and physics raycasts.
    pub fn set_physics_capsule(&mut self, id: &ColliderId, a: Vec3, b: Vec3, radius: f32) {
        let collider = ColliderBuilder::capsule_from_endpoints(
            DVec3::from(a).into(),
            DVec3::from(b).into(),
            f64::from(radius),
        );
        self.set_physics_collider(id, collider);
    }

    /// Shared shape outside any scene (landscape rocks), placed without scaling, like
    /// `set_physics_capsule`.
    pub fn set_physics_shape(
        &mut self,
        id: &ColliderId,
        shape: SharedShape,
        translation: Vec3,
        rotation: Quat,
    ) {
        let collider = ColliderBuilder::new(shape).position(Isometry::from_parts(
            Translation::from(Vector::from(DVec3::from(translation))),
            rotation.as_dquat().into(),
        ));
        self.set_physics_collider(id, collider);
    }

    fn set_physics_collider(&mut self, id: &ColliderId, collider: ColliderBuilder) {
        let collider = collider
            .collision_groups(InteractionGroups::new(
                Group::from_bits_truncate(ColliderLayer::ClPhysics as u32),
                Group::from_bits_truncate(ColliderLayer::ClPhysics as u32),
                InteractionTestMode::And,
            ))
            .build();
        self.set_collider(id, collider, None);
    }

    pub fn update_collider_transform(
        &mut self,
        id: &ColliderId,
        transform: &GlobalTransform,
    ) -> Option<Transform> {
        if let Some(handle) = self.get_collider_handle(id) {
            if let Some(collider) = self.collider_set.get_mut(handle) {
                let (req_scale, req_rotation, req_translation) =
                    transform.to_scale_rotation_translation();
                let ColliderState {
                    base_collider,
                    translation: init_translation,
                    scale: init_scale,
                    rotation: init_rotation,
                    large_enough,
                    ..
                } = self.collider_state.get(id).unwrap();
                let mut large_enough = *large_enough;

                let initial_transform = if (&req_scale, &req_rotation, &req_translation)
                    != (init_scale, init_rotation, init_translation)
                {
                    self.changes.changed(handle, collider.collision_groups());

                    let initial_transform = Transform {
                        translation: *init_translation,
                        rotation: *init_rotation,
                        scale: *init_scale,
                    };

                    let mut new_scale = *init_scale;
                    if req_scale != *init_scale {
                        // gate both rescale-tolerance and disable on the final world-space
                        // size, not the raw scale factor — so large meshes with small
                        // scales (and vice versa) are handled correctly.
                        let extents = base_collider.shape().compute_local_aabb().extents();
                        let extents =
                            Vec3::new(extents.x as f32, extents.y as f32, extents.z as f32);
                        let size_change = (extents * (req_scale - *init_scale).abs()).max_element();
                        if size_change > COLLIDER_RESCALE_SIZE {
                            let scaled_max = (extents * req_scale.abs()).max_element();
                            large_enough = scaled_max >= COLLIDER_DISABLE_SIZE;
                            new_scale = req_scale;
                            // colliders don't have a scale, we have to modify the shape directly when scale changes (significantly)
                            collider.set_shape(base_collider.shape().scale_ext(req_scale));
                        }
                    }

                    let state_mut = self.collider_state.get_mut(id).unwrap();
                    state_mut.translation = req_translation;
                    state_mut.rotation = req_rotation;
                    state_mut.scale = new_scale;

                    collider.set_position(Isometry::from_parts(
                        req_translation.as_dvec3().into(),
                        req_rotation.as_dquat().into(),
                    ));
                    Some(initial_transform)
                } else {
                    None
                };

                let state_mut = self.collider_state.get_mut(id).unwrap();
                state_mut.large_enough = large_enough;
                state_mut.in_bounds = collider.is_sensor() || self.bounds.contains(collider);
                let enabled = state_mut.large_enough && state_mut.in_bounds;
                if enabled != collider.is_enabled() {
                    collider.set_enabled(enabled);
                    // the bvh skips a collider that is off, so one turned off has to leave it
                    if enabled {
                        self.changes.enabled(handle, collider.collision_groups());
                    } else {
                        self.changes.removed(handle, collider.collision_groups());
                    }
                }
                return initial_transform;
            }
        }

        None
    }

    /// Must run after collider changes and before the `_flushed` queries.
    pub fn update_bvh(&mut self) {
        if !self.changes.is_empty() {
            let changed = self.changes.changed.drain().collect::<Vec<_>>();
            let removed = self.changes.removed.drain().collect::<Vec<_>>();
            self.bvh.update(
                &Default::default(),
                &self.collider_set,
                &self.dummy_rapier_structs.1,
                &changed,
                &removed,
                &mut Default::default(),
            );
        }
    }

    fn meets(&self, layers: ColliderLayers, handle: ColliderHandle, collider: &Collider) -> bool {
        layers.admits(collider) && !(layers.skip_disabled && self.disabled.contains(&handle))
    }

    fn query_pipeline<'a>(&'a self, filter: QueryFilter<'a>) -> QueryPipeline<'a> {
        if !self.changes.is_empty() {
            panic!();
        }

        self.bvh.as_query_pipeline(
            &DefaultQueryDispatcher,
            &self.dummy_rapier_structs.1,
            &self.collider_set,
            filter,
        )
    }

    pub fn cast_ray_nearest(
        &mut self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        collision_mask: impl Into<ColliderLayers>,
        skip_inside: bool,
        include_sensors: bool,
        specific_collider: Option<&ColliderId>,
    ) -> Option<RaycastResult> {
        self.update_bvh();
        self.cast_ray_nearest_flushed(
            origin,
            direction,
            distance,
            collision_mask,
            skip_inside,
            include_sensors,
            specific_collider,
        )
    }

    /// [`Self::cast_ray_nearest`] without the lazy flush, so it can share the data across threads.
    /// Panics unless [`Self::update_bvh`] ran since the last collider change.
    pub(crate) fn cast_ray_nearest_flushed(
        &self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        collision_mask: impl Into<ColliderLayers>,
        skip_inside: bool,
        include_sensors: bool,
        specific_collider: Option<&ColliderId>,
    ) -> Option<RaycastResult> {
        let layers = collision_mask.into();
        let ray = Ray {
            origin: origin.as_dvec3().into(),
            dir: direction.as_dvec3().into(),
        };

        // collect colliders we started inside of, we must omit these from the query
        let mut skip = HashSet::new();
        if skip_inside {
            skip.extend(
                self.query_pipeline(QueryFilter::default().groups(layers.groups()))
                    .intersect_shape(origin.as_dvec3().into(), &Ball::new(0.001))
                    .map(|(h, _)| h),
            );
        }
        skip.extend(specific_collider.and_then(|id| self.get_collider_handle(id)));

        let predicate =
            move |h: ColliderHandle, c: &Collider| !skip.contains(&h) && self.meets(layers, h, c);
        let filter = QueryFilter::default()
            .groups(layers.groups())
            .predicate(&predicate);
        let filter = if include_sensors {
            filter
        } else {
            filter.exclude_sensors()
        };

        let mut closest: Option<(&ColliderId, RayIntersection)> = None;

        for (handle, _, intersection) in
            self.query_pipeline(filter)
                .intersect_ray(ray, distance as f64, true)
        {
            if closest.is_some_and(|(_, prev_intersection)| {
                intersection.time_of_impact > prev_intersection.time_of_impact + RAYCAST_EPSILON
            }) {
                // too far to consider
                continue;
            }

            let id = self.get_id(handle).unwrap();

            if closest.is_none_or(|(prev_id, prev_intersection)| {
                // prev is too far to consider
                intersection.time_of_impact < prev_intersection.time_of_impact - RAYCAST_EPSILON
                        // or entity is lower
                        || id.entity.id < prev_id.entity.id
            }) {
                closest = Some((id, intersection));
            }
        }

        closest.map(|(id, intersection)| RaycastResult {
            id: id.clone(),
            toi: intersection.time_of_impact as f32,
            normal: DVec3::from(intersection.normal).as_vec3(),
            face: if let FeatureId::Face(fix) = intersection.feature {
                Some(fix as usize)
            } else {
                None
            },
            position: origin + direction * intersection.time_of_impact as f32,
        })
    }

    /// The height of the feet at `origin` above the first collider that a ball of the avatar's
    /// radius touches as it drops, and that collider. The contact can be too steep to stand on.
    pub fn get_ground(&mut self, origin: Vec3) -> Option<(f32, ColliderId)> {
        self.update_bvh();

        let predicate = |h, _: &Collider| !self.disabled.contains(&h);
        let contact = self.cast_ground_ball(
            (origin + Vec3::Y * PLAYER_COLLIDER_RADIUS).as_dvec3(),
            &predicate,
        );

        contact.map(|(handle, toi)| {
            (
                toi.time_of_impact as f32,
                self.get_id(handle).unwrap().clone(),
            )
        })
    }

    /// As [`Self::get_ground`], but only a [`walkable`] contact is ground. After a steep first
    /// contact (a wall, an edge, a steep slope), the height is the nearer of the walkable contact
    /// past the steep colliders and the ground under the avatar's centre.
    pub fn get_standing_ground(&mut self, origin: Vec3) -> Option<(f32, ColliderId)> {
        self.update_bvh();

        let centre = (origin + Vec3::Y * PLAYER_COLLIDER_RADIUS).as_dvec3();
        let mut steep = [ColliderHandle::invalid(); GROUND_STEEP_EXCLUSIONS + 1];
        let mut first_steep = None;
        let mut ground = None;
        for skipped in 0..steep.len() {
            let predicate =
                |h, _: &Collider| !self.disabled.contains(&h) && !steep[..skipped].contains(&h);
            let Some((handle, hit)) = self.cast_ground_ball(centre, &predicate) else {
                break;
            };
            if walkable(DVec3::from(hit.normal1)) {
                ground = Some((hit.time_of_impact, handle));
                break;
            }
            first_steep.get_or_insert(hit.time_of_impact);
            steep[skipped] = handle;
        }

        if let Some(toi) = first_steep {
            // the ray keeps the steep colliders, because one mesh can be both a wall and a floor
            let predicate = |h, _: &Collider| !self.disabled.contains(&h);
            let ray = Ray {
                origin: centre.into(),
                dir: (-DVec3::Y).into(),
            };
            let below = self
                .query_pipeline(Self::ground_filter(&predicate))
                .cast_ray(
                    &ray,
                    GROUND_CAST_DISTANCE + PLAYER_COLLIDER_RADIUS as f64,
                    true,
                )
                .map(|(h, ray_toi)| ((ray_toi - PLAYER_COLLIDER_RADIUS as f64).max(toi), h));
            ground = match (ground, below) {
                (Some(a), Some(b)) => Some(if b.0 < a.0 { b } else { a }),
                (a, b) => a.or(b),
            };
        }

        ground.map(|(toi, handle)| (toi as f32, self.get_id(handle).unwrap().clone()))
    }

    /// The first collider `predicate` admits that a ball of the avatar's radius at `centre` touches
    /// as it drops, and the hit.
    fn cast_ground_ball(
        &self,
        centre: DVec3,
        predicate: &impl Fn(ColliderHandle, &Collider) -> bool,
    ) -> Option<(ColliderHandle, ShapeCastHit)> {
        self.query_pipeline(Self::ground_filter(predicate))
            .cast_shape(
                &centre.into(),
                &(-DVec3::Y).into(),
                &Ball::new(PLAYER_COLLIDER_RADIUS as f64),
                ShapeCastOptions {
                    max_time_of_impact: GROUND_CAST_DISTANCE,
                    target_distance: 0.0,
                    stop_at_penetration: true,
                    compute_impact_geometry_on_penetration: true,
                },
            )
    }

    fn ground_filter<'a>(
        predicate: &'a impl Fn(ColliderHandle, &Collider) -> bool,
    ) -> QueryFilter<'a> {
        QueryFilter::default()
            .groups(InteractionGroups::new(
                Group::from_bits_truncate(ColliderLayer::ClPhysics as u32 | GROUND_COLLISION_MASK),
                Group::from_bits_truncate(ColliderLayer::ClPhysics as u32 | GROUND_COLLISION_MASK),
                InteractionTestMode::And,
            ))
            .exclude_sensors()
            .predicate(predicate)
    }

    pub fn get_collider_entity(&self, id: &ColliderId) -> Option<Entity> {
        self.collider_state.get(id).and_then(|state| state.entity)
    }

    pub fn cast_ray_all(
        &mut self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        collision_mask: u32,
        skip_inside: bool,
    ) -> Vec<RaycastResult> {
        self.update_bvh();
        self.cast_ray_all_flushed(origin, direction, distance, collision_mask, skip_inside)
    }

    /// [`Self::cast_ray_all`] without the lazy flush, so it can share the data across threads.
    /// Panics unless [`Self::update_bvh`] ran since the last collider change.
    pub(crate) fn cast_ray_all_flushed(
        &self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        collision_mask: u32,
        skip_inside: bool,
    ) -> Vec<RaycastResult> {
        let ray = Ray {
            origin: origin.as_dvec3().into(),
            dir: direction.as_dvec3().into(),
        };

        // collect colliders we started inside of, we must omit these from the query
        let mut skip = HashSet::new();
        if skip_inside {
            skip.extend(
                self.query_pipeline(QueryFilter::default().groups(InteractionGroups::new(
                    Group::from_bits_truncate(collision_mask),
                    Group::from_bits_truncate(collision_mask),
                    InteractionTestMode::And,
                )))
                .intersect_shape(origin.as_dvec3().into(), &Ball::new(0.001))
                .map(|(h, _)| h),
            );
        }

        let predicate = move |h: ColliderHandle, _: &Collider| !skip.contains(&h);
        let filter = QueryFilter::default()
            .groups(InteractionGroups::new(
                Group::from_bits_truncate(collision_mask),
                Group::from_bits_truncate(collision_mask),
                InteractionTestMode::And,
            ))
            .predicate(&predicate)
            .exclude_sensors();

        self.query_pipeline(filter)
            .intersect_ray(ray, distance as f64, true)
            .map(|(handle, _, intersection)| RaycastResult {
                id: self.get_id(handle).unwrap().clone(),
                toi: intersection.time_of_impact as f32,
                normal: DVec3::from(intersection.normal).as_vec3(),
                face: if let FeatureId::Face(fix) = intersection.feature {
                    Some(fix as usize)
                } else {
                    None
                },
                position: origin + direction * intersection.time_of_impact as f32,
            })
            .collect()
    }

    pub fn cast_avatar_all(
        &mut self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        collision_mask: u32,
        skip_inside: bool,
        include_sensors: bool,
        size_adjust: f32,
    ) -> Vec<RaycastResult> {
        self.update_bvh();
        self.cast_avatar_all_flushed(
            origin,
            direction,
            distance,
            collision_mask,
            skip_inside,
            include_sensors,
            size_adjust,
        )
    }

    /// [`Self::cast_avatar_all`] without the lazy flush, so it can share the data across threads.
    /// Panics unless [`Self::update_bvh`] ran since the last collider change.
    pub(crate) fn cast_avatar_all_flushed(
        &self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        collision_mask: u32,
        skip_inside: bool,
        include_sensors: bool,
        size_adjust: f32,
    ) -> Vec<RaycastResult> {
        each_nearest(|ignore| {
            self.cast_avatar_nearest_flushed(
                origin,
                direction,
                distance,
                collision_mask,
                skip_inside,
                include_sensors,
                ignore,
                size_adjust,
            )
        })
    }

    pub fn cast_avatar_nearest(
        &mut self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        collision_mask: u32,
        skip_inside: bool,
        include_sensors: bool,
        exclude_colliders: HashSet<&ColliderId>,
        size_adjust: f32,
    ) -> Option<RaycastResult> {
        self.update_bvh();
        self.cast_avatar_nearest_flushed(
            origin,
            direction,
            distance,
            collision_mask,
            skip_inside,
            include_sensors,
            exclude_colliders,
            size_adjust,
        )
    }

    /// [`Self::cast_avatar_nearest`] without the lazy flush, so it can share the data across
    /// threads. Panics unless [`Self::update_bvh`] ran since the last collider change.
    pub(crate) fn cast_avatar_nearest_flushed(
        &self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        collision_mask: u32,
        skip_inside: bool,
        include_sensors: bool,
        exclude_colliders: HashSet<&ColliderId>,
        size_adjust: f32,
    ) -> Option<RaycastResult> {
        if !direction.is_finite() {
            return None;
        }

        let avatar_shape = Capsule::new_y(
            (PLAYER_COLLIDER_HEIGHT * 0.5 - PLAYER_COLLIDER_RADIUS) as f64,
            (PLAYER_COLLIDER_RADIUS + size_adjust) as f64,
        );

        // collect attached colliders
        let mut skip = self.disabled.clone();
        // collect colliders we started inside of, we must omit these from the query
        if skip_inside {
            skip.extend(
                self.query_pipeline(QueryFilter::default().groups(InteractionGroups::new(
                    Group::from_bits_truncate(collision_mask),
                    Group::from_bits_truncate(collision_mask),
                    InteractionTestMode::And,
                )))
                .intersect_shape(
                    (origin + DVec3::Y * PLAYER_COLLIDER_HEIGHT as f64 * 0.5).into(),
                    &avatar_shape,
                )
                .map(|(h, _)| h),
            )
        }

        skip.extend(
            exclude_colliders
                .into_iter()
                .flat_map(|id| self.get_collider_handle(id)),
        );
        let predicate = |h, _: &_| !skip.contains(&h);
        let filter = QueryFilter::default()
            .groups(InteractionGroups::new(
                Group::from_bits_truncate(collision_mask),
                Group::from_bits_truncate(collision_mask),
                InteractionTestMode::And,
            ))
            .predicate(&predicate);

        let filter = if include_sensors {
            filter
        } else {
            filter.exclude_sensors()
        };

        let result = self.query_pipeline(filter).cast_shape(
            &(origin + DVec3::Y * PLAYER_COLLIDER_HEIGHT as f64 * 0.5).into(),
            &direction.into(),
            &avatar_shape,
            ShapeCastOptions {
                max_time_of_impact: distance,
                target_distance: 0.0,
                stop_at_penetration: true,
                compute_impact_geometry_on_penetration: true,
            },
        );

        result.map(|(handle, intersection)| {
            let id = self.get_id(handle).unwrap().clone();
            let position = self
                .collider_set
                .get(handle)
                .unwrap()
                .position()
                .transform_point(&intersection.witness1);
            RaycastResult {
                id,
                toi: intersection.time_of_impact as f32,
                normal: DVec3::from(intersection.normal1).as_vec3(),
                face: None,
                position: DVec3::from(position).as_vec3(),
            }
        })
    }

    /// The nearest hit of a ball of `radius` swept from `origin` along `direction` for up to
    /// `distance`, as a time of impact. Colliders the ball starts inside do not count, so it can
    /// leave one it was placed in.
    pub fn cast_ball_nearest(
        &mut self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        radius: f64,
        collision_mask: u32,
    ) -> Option<f64> {
        self.update_bvh();

        if !direction.is_finite() {
            return None;
        }

        self.sweep_ball(
            origin,
            direction,
            distance,
            &Ball::new(radius),
            collision_mask.into(),
        )
        .1
        .map(|(_, toi)| toi)
    }

    /// The colliders the ball starts in, and the nearest one it reaches that it did not start
    /// in with the time of impact. Colliders that are off for the player never count.
    fn sweep_ball(
        &self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        ball: &Ball,
        layers: ColliderLayers,
    ) -> (Vec<ColliderHandle>, Option<(ColliderHandle, f64)>) {
        let met = |h, c: &Collider| !self.disabled.contains(&h) && layers.admits(c);
        let started_in = self
            .query_pipeline(
                QueryFilter::default()
                    .groups(layers.groups())
                    .exclude_sensors()
                    .predicate(&met),
            )
            .intersect_shape(origin.into(), ball)
            .map(|(h, _)| h)
            .collect::<Vec<_>>();
        if distance <= 0.0 {
            return (started_in, None);
        }

        let predicate = |h, c: &Collider| met(h, c) && !started_in.contains(&h);
        let nearest = self
            .query_pipeline(
                QueryFilter::default()
                    .groups(layers.groups())
                    .exclude_sensors()
                    .predicate(&predicate),
            )
            .cast_shape(
                &origin.into(),
                &direction.into(),
                ball,
                ShapeCastOptions {
                    max_time_of_impact: distance,
                    target_distance: 0.0,
                    stop_at_penetration: true,
                    compute_impact_geometry_on_penetration: false,
                },
            )
            .map(|(handle, hit)| (handle, hit.time_of_impact));
        (started_in, nearest)
    }

    fn avatar_intersections(
        &mut self,
        translation: DVec3,
        size: f32,
        mut cb: impl FnMut(&Self, ColliderHandle),
    ) {
        self.update_bvh();

        let avatar_shape: &dyn parry::shape::Shape = if size == 0.0 {
            &parry::shape::Segment::new(
                (Vec3::NEG_Y * (PLAYER_COLLIDER_HEIGHT * 0.5 - PLAYER_COLLIDER_RADIUS))
                    .as_dvec3()
                    .into(),
                (Vec3::Y * (PLAYER_COLLIDER_HEIGHT * 0.5 - PLAYER_COLLIDER_RADIUS))
                    .as_dvec3()
                    .into(),
            )
        } else {
            &Capsule::new_y(
                (PLAYER_COLLIDER_HEIGHT * 0.5 - PLAYER_COLLIDER_RADIUS) as f64,
                size as f64,
            )
        };

        let predicate = |h, _: &Collider| !self.disabled.contains(&h);

        for (h, _) in self
            .query_pipeline(
                QueryFilter::default()
                    .groups(InteractionGroups::new(
                        Group::from_bits_truncate(
                            ColliderLayer::ClPhysics as u32 | GROUND_COLLISION_MASK,
                        ),
                        Group::from_bits_truncate(
                            ColliderLayer::ClPhysics as u32 | GROUND_COLLISION_MASK,
                        ),
                        InteractionTestMode::And,
                    ))
                    .exclude_sensors()
                    .predicate(&predicate),
            )
            .intersect_shape(
                (translation + DVec3::Y * PLAYER_COLLIDER_HEIGHT as f64 * 0.5).into(),
                avatar_shape,
            )
        {
            cb(self, h);
        }
    }

    pub fn avatar_central_collisions(&mut self, translation: DVec3) -> HashSet<ColliderId> {
        let mut results = HashSet::new();
        self.avatar_intersections(translation, 0.0, |slf, h| {
            results.insert(slf.get_id(h).unwrap().clone());
        });

        results
    }

    pub fn avatar_constraints(&mut self, translation: DVec3) -> (DVec3, DVec3) {
        self.update_bvh();

        let avatar_inner_segment = avatar_centre_line();

        let mut constraint_min = DVec3::NEG_INFINITY;
        let mut constraint_max = DVec3::INFINITY;

        self.avatar_intersections(
            translation,
            PLAYER_COLLIDER_RADIUS + PLAYER_COLLIDER_OVERLAP,
            |slf, h| {
                let collided = slf.collider_set.get(h).unwrap();
                let result = parry::query::closest_points(
                    &Isometry::from(Vector::from(translation)),
                    &avatar_inner_segment,
                    collided.position(),
                    collided.shape(),
                    PLAYER_COLLIDER_RADIUS as f64,
                );

                let Ok(result) = result else {
                    panic!("{result:?}");
                };

                match result {
                    parry::query::ClosestPoints::Intersecting => (),
                    parry::query::ClosestPoints::WithinMargin(opoint, opoint1) => {
                        let offset = DVec3::from(opoint1 - opoint);
                        if offset != DVec3::ZERO {
                            let required_offset =
                                offset.normalize() * PLAYER_COLLIDER_RADIUS as f64;
                            let correction = offset - required_offset;

                            let mask_pos = correction.cmpgt(DVec3::ZERO);
                            let active_pos =
                                DVec3::select(mask_pos, correction, DVec3::NEG_INFINITY);
                            constraint_min = constraint_min.max(active_pos);

                            let mask_neg = correction.cmplt(DVec3::ZERO);
                            let active_neg = DVec3::select(mask_neg, correction, DVec3::INFINITY);
                            constraint_max = constraint_max.min(active_neg);
                        }
                    }
                    parry::query::ClosestPoints::Disjoint => (),
                }
            },
        );

        (constraint_min, constraint_max)
    }

    /// Project `origin` onto a specific collider's shape and return the
    /// world-space nearest point, or `None` if the collider isn't registered.
    pub fn closest_point_to(&self, origin: Vec3, id: &ColliderId) -> Option<Vec3> {
        let collider = self.get_collider(id)?;
        let proj =
            collider
                .shape()
                .project_point(collider.position(), &origin.as_dvec3().into(), true);
        Some(DVec3::from(proj.point).as_vec3())
    }

    /// Like [`closest_point_to`] but operates across all colliders attached to
    /// `entity` whose collision groups intersect `collision_mask`, and returns
    /// the specific [`ColliderId`] that produced the nearest point.
    pub fn closest_point_to_entity(
        &self,
        origin: Vec3,
        entity: SceneEntityId,
        collision_mask: u32,
    ) -> Option<(Vec3, ColliderId)> {
        let mask = Group::from_bits_truncate(collision_mask);
        let groups = InteractionGroups::new(mask, mask, InteractionTestMode::And);
        let origin_pt = origin.as_dvec3().into();
        let mut best: Option<(f64, Vec3, ColliderId)> = None;
        for (cid, handle) in self.scaled_collider.iter() {
            if cid.entity != entity {
                continue;
            }
            let Some(collider) = self.collider_set.get(*handle) else {
                continue;
            };
            if !collider.is_enabled() || !collider.collision_groups().test(groups) {
                continue;
            }
            let proj = collider
                .shape()
                .project_point(collider.position(), &origin_pt, true);
            let d2 = (proj.point - origin_pt).norm_squared();
            if best.as_ref().is_none_or(|(prev_d2, _, _)| d2 < *prev_d2) {
                best = Some((d2, DVec3::from(proj.point).as_vec3(), cid.clone()));
            }
        }
        best.map(|(_, p, id)| (p, id))
    }

    /// Centre of a collider's axis-aligned bounding box in world space.
    pub fn collider_aabb_center(&self, id: &ColliderId) -> Option<Vec3> {
        let collider = self.get_collider(id)?;
        let aabb = collider.compute_aabb();
        let c = aabb.center();
        Some(Vec3::new(c.x as f32, c.y as f32, c.z as f32))
    }

    /// Removes `id`'s collider if `entity` still holds it. Another entity may have taken the id
    /// over since: a glTF's replacement registers its colliders under the same ids while the old
    /// model is still shown.
    pub fn remove_collider_of(&mut self, id: &ColliderId, entity: Entity) {
        if self
            .collider_state
            .get(id)
            .is_some_and(|state| state.entity == Some(entity))
        {
            self.remove_collider(id);
        }
    }

    pub fn remove_collider(&mut self, id: &ColliderId) {
        if let Some(handle) = self.scaled_collider.get_by_left(id) {
            let groups = self
                .collider_set
                .remove(
                    *handle,
                    &mut self.dummy_rapier_structs.0,
                    &mut self.dummy_rapier_structs.1,
                    false,
                )
                .map_or(InteractionGroups::none(), |removed| {
                    removed.collision_groups()
                });
            self.changes.removed(*handle, groups);
        }

        self.scaled_collider.remove_by_left(id);
        self.collider_state.remove(id);

        if self.changes.removed.len() >= PENDING_REMOVALS_BEFORE_FLUSH {
            self.update_bvh();
        }
    }

    pub fn get_collider_handle(&self, id: &ColliderId) -> Option<ColliderHandle> {
        self.scaled_collider.get_by_left(id).copied()
    }

    pub fn get_collider(&self, id: &ColliderId) -> Option<&Collider> {
        self.get_collider_handle(id)
            .and_then(|h| self.collider_set.get(h))
    }

    pub fn get_id(&self, handle: ColliderHandle) -> Option<&ColliderId> {
        self.scaled_collider.get_by_right(&handle)
    }

    pub fn iter(&self) -> impl Iterator<Item = &ColliderId> {
        self.scaled_collider.left_values()
    }

    fn intersect_trigger_internal(&self, collider: &Collider, mask: u32) -> Vec<ColliderId> {
        let filter = QueryFilter::default()
            .groups(InteractionGroups::new(
                Group::from_bits_truncate(mask),
                Group::from_bits_truncate(mask),
                InteractionTestMode::And,
            ))
            .exclude_sensors();

        self.query_pipeline(filter)
            .intersect_shape(*collider.position(), collider.shape())
            .flat_map(|(h, _)| self.get_id(h).cloned())
            .collect()
    }

    pub fn intersect_id(&mut self, id: &ColliderId, mask: u32) -> Vec<ColliderId> {
        self.update_bvh();
        let Some(collider) = self.get_collider(id) else {
            return Vec::default();
        };

        self.intersect_trigger_internal(collider, mask)
    }

    pub fn intersect_collider(&mut self, collider: &Collider, mask: u32) -> Vec<ColliderId> {
        self.update_bvh();
        self.intersect_trigger_internal(collider, mask)
    }
}

/// The centre line of the avatar's capsule, from its feet.
fn avatar_centre_line() -> parry::shape::Segment {
    parry::shape::Segment::new(
        (DVec3::Y * PLAYER_COLLIDER_RADIUS as f64).into(),
        (DVec3::Y * (PLAYER_COLLIDER_HEIGHT - PLAYER_COLLIDER_RADIUS) as f64).into(),
    )
}

/// Every hit of a cast that returns its nearest hit outside the colliders it is given: the
/// nearest, then the nearest of the rest.
fn each_nearest(
    mut nearest: impl FnMut(HashSet<&ColliderId>) -> Option<RaycastResult>,
) -> Vec<RaycastResult> {
    let mut results = Vec::new();
    let mut ignore = HashSet::new();

    while let Some(result) = nearest(ignore.iter().collect()) {
        ignore.insert(result.id.clone());
        results.push(result);
    }

    results
}

/// A sweep stopped at the edge of a scene stops this far from it, in metres: more than the
/// rounding of the player's position, so the next frame finds the scene out of the player's
/// reach. One let into the scene goes this far on along its path.
const SCENE_EDGE_MARGIN: f64 = 0.001;

/// [`SCENE_EDGE_MARGIN`] from the edge of a scene with the outward normal `edge`, in units of a
/// sweep's `direction`: how far before it touches the scene a sweep stopped at that edge stops.
fn edge_margin(direction: DVec3, edge: DVec3) -> f64 {
    SCENE_EDGE_MARGIN / direction.dot(edge).abs()
}

impl SceneColliderData {
    /// Whether the scene's colliders apply to an avatar that stands at `translation`: its
    /// capsule touches the space the scene is drawn in. Always, for collider data without
    /// regions.
    pub fn reaches_avatar(&self, translation: DVec3) -> bool {
        self.volume
            .reaches(translation, f64::from(PLAYER_COLLIDER_RADIUS))
    }

    /// Whether the scene's colliders can be the ground under an avatar that stands at
    /// `translation`: [`Self::reaches_avatar`], or the avatar rests on the top of the space the
    /// scene is drawn in, where [`Self::cast_avatar_nearest_in_scene`] stops one that comes down
    /// onto a collider.
    pub fn grounds_avatar(&self, translation: DVec3) -> bool {
        // it rests one margin above the top; the rounding of its position adds less than another
        self.reaches_avatar(translation - DVec3::Y * (2.0 * SCENE_EDGE_MARGIN))
    }

    /// [`Self::cast_ray_nearest_flushed`] over the stretches of the ray inside the space the
    /// scene is drawn in. A stretch does not hit a collider it starts inside, as the ray does
    /// not at its origin.
    pub fn cast_ray_nearest_in_scene_flushed(
        &self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        collision_mask: impl Into<ColliderLayers>,
        skip_inside: bool,
        include_sensors: bool,
        specific_collider: Option<&ColliderId>,
    ) -> Option<RaycastResult> {
        let collision_mask = collision_mask.into();
        self.volume
            .stretches(
                origin.as_dvec3(),
                direction.as_dvec3(),
                f64::from(distance),
                0.0,
            )
            .find_map(|stretch| {
                let start = stretch.start as f32;
                let mut hit = self.cast_ray_nearest_flushed(
                    origin + direction * start,
                    direction,
                    (stretch.end - stretch.start) as f32,
                    collision_mask,
                    skip_inside,
                    include_sensors,
                    specific_collider,
                )?;
                hit.toi += start;
                Some(hit)
            })
    }

    /// [`Self::cast_ray_all_flushed`] over the stretches of the ray inside the space the scene is
    /// drawn in. A collider the ray meets in two stretches is hit where it meets it first.
    pub(crate) fn cast_ray_all_in_scene_flushed(
        &self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        collision_mask: u32,
        skip_inside: bool,
    ) -> Vec<RaycastResult> {
        let mut hits: Vec<RaycastResult> = Vec::new();
        for stretch in self.volume.stretches(
            origin.as_dvec3(),
            direction.as_dvec3(),
            f64::from(distance),
            0.0,
        ) {
            let start = stretch.start as f32;
            let earlier = hits.len();
            for mut hit in self.cast_ray_all_flushed(
                origin + direction * start,
                direction,
                (stretch.end - stretch.start) as f32,
                collision_mask,
                skip_inside,
            ) {
                if hits[..earlier].iter().all(|prior| prior.id != hit.id) {
                    hit.toi += start;
                    hits.push(hit);
                }
            }
        }
        hits
    }

    pub fn cast_avatar_nearest_in_scene(
        &mut self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        collision_mask: u32,
        skip_inside: bool,
        include_sensors: bool,
        exclude_colliders: HashSet<&ColliderId>,
        size_adjust: f32,
    ) -> Option<RaycastResult> {
        // a scene the sweep does not touch is not flushed for it
        if !self.volume.touches(
            origin,
            direction,
            distance,
            f64::from(PLAYER_COLLIDER_RADIUS),
        ) {
            return None;
        }

        self.update_bvh();
        self.cast_avatar_nearest_in_scene_flushed(
            origin,
            direction,
            distance,
            collision_mask,
            skip_inside,
            include_sensors,
            exclude_colliders,
            size_adjust,
        )
    }

    /// [`Self::cast_avatar_nearest_flushed`] over the stretches of the sweep during which the
    /// capsule touches the space the scene is drawn in.
    ///
    /// A capsule that comes into the scene already overlapping a collider is stopped at the
    /// scene's edge, with the edge as the contact, when its centre line is inside the collider or
    /// the overlap pushes it back out of the scene: the part of a collider inside its scene is
    /// solid from every side. Any other overlap lets it just into the scene, where the push-out
    /// resolves it: ground a little higher than the ground it comes from, or a wall met side-on.
    ///
    /// `skip_inside` covers what the sweep starts inside, not what the capsule overlaps where it
    /// comes into the scene.
    pub(crate) fn cast_avatar_nearest_in_scene_flushed(
        &self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        collision_mask: u32,
        skip_inside: bool,
        include_sensors: bool,
        exclude_colliders: HashSet<&ColliderId>,
        size_adjust: f32,
    ) -> Option<RaycastResult> {
        if !direction.is_finite() {
            return None;
        }

        for stretch in self.volume.stretches(
            origin,
            direction,
            distance,
            f64::from(PLAYER_COLLIDER_RADIUS),
        ) {
            let start = origin + direction * stretch.start;
            let Some(mut hit) = self.cast_avatar_nearest_flushed(
                start,
                direction,
                stretch.end - stretch.start,
                collision_mask,
                skip_inside && stretch.entered.is_none(),
                include_sensors,
                exclude_colliders.clone(),
                size_adjust,
            ) else {
                continue;
            };

            match stretch.entered {
                Some(edge) if hit.toi == 0.0 => {
                    // the contact faces back out of the scene more than along its edge
                    let pushed_back = hit.normal.as_dvec3().dot(edge) > FRAC_1_SQRT_2;
                    if pushed_back
                        || self.avatar_centre_is_inside(
                            start,
                            collision_mask,
                            include_sensors,
                            &exclude_colliders,
                        )
                    {
                        // the margin is kept from the edge itself, however shallow the path
                        let margin = edge_margin(direction, edge);
                        hit.toi = (stretch.start - margin).max(0.0) as f32;
                        hit.normal = edge.as_vec3();
                    } else {
                        let margin = SCENE_EDGE_MARGIN / direction.length();
                        hit.toi = (stretch.start + margin).min(stretch.end) as f32;
                    }
                }
                _ => hit.toi += stretch.start as f32,
            }
            return Some(hit);
        }

        None
    }

    /// Whether the centre line of an avatar that stands at `translation` crosses a collider.
    fn avatar_centre_is_inside(
        &self,
        translation: DVec3,
        collision_mask: u32,
        include_sensors: bool,
        exclude_colliders: &HashSet<&ColliderId>,
    ) -> bool {
        let centre_line = avatar_centre_line();
        let predicate = |handle, _: &Collider| {
            !self.disabled.contains(&handle)
                && self
                    .get_id(handle)
                    .is_none_or(|id| !exclude_colliders.contains(id))
        };
        let filter = QueryFilter::default()
            .groups(InteractionGroups::new(
                Group::from_bits_truncate(collision_mask),
                Group::from_bits_truncate(collision_mask),
                InteractionTestMode::And,
            ))
            .predicate(&predicate);
        let filter = if include_sensors {
            filter
        } else {
            filter.exclude_sensors()
        };

        let pipeline = self.query_pipeline(filter);
        let mut crossed = pipeline.intersect_shape(translation.into(), &centre_line);
        crossed.next().is_some()
    }

    /// [`Self::cast_avatar_all_flushed`] with each hit cast as
    /// [`Self::cast_avatar_nearest_in_scene_flushed`] casts it.
    pub(crate) fn cast_avatar_all_in_scene_flushed(
        &self,
        origin: DVec3,
        direction: DVec3,
        distance: f64,
        collision_mask: u32,
        skip_inside: bool,
        include_sensors: bool,
        size_adjust: f32,
    ) -> Vec<RaycastResult> {
        each_nearest(|ignore| {
            self.cast_avatar_nearest_in_scene_flushed(
                origin,
                direction,
                distance,
                collision_mask,
                skip_inside,
                include_sensors,
                ignore,
                size_adjust,
            )
        })
    }
}

pub const GROUND_COLLISION_MASK: u32 = 1 << 31;

/// How far below the feet the ground queries look (m).
const GROUND_CAST_DISTANCE: f64 = 10.0;
/// Steep colliders that [`SceneColliderData::get_standing_ground`] skips before it uses only the
/// ground under the avatar's centre.
const GROUND_STEEP_EXCLUSIONS: usize = 3;

/// Collision shapes, e.g. from `mesh_to_parry_shape`, for `set_physics_shape`.
pub use rapier3d_f64::prelude::SharedShape;

/// Ground colliders outside any scene (the empty-parcel terrain). World raycasts include them.
#[derive(Component)]
pub struct GlobalGroundCollider;

fn update_scene_collider_data(
    mut commands: Commands,
    scenes: Query<(Entity, &RendererSceneContext), Without<SceneColliderData>>,
    show_out_of_bounds: Res<ShowOutOfBounds>,
) {
    for (scene_ent, ctx) in scenes.iter() {
        // a run that draws what reaches out of bounds keeps it solid and selectable too
        let mut scene_data = if show_out_of_bounds.0 {
            SceneColliderData::default()
        } else {
            SceneColliderData::for_regions(&ctx.bounds, ctx.parcels.len())
        };
        for (index, parcel) in ctx.parcels.iter().enumerate() {
            let floor_panel = ColliderBuilder::cuboid(8.0, 8.0, 8.0)
                .translation(
                    ((parcel.as_vec2() + Vec2::splat(0.5)) * Vec2::new(16.0, -16.0))
                        .extend(-8.0)
                        .xzy()
                        .as_dvec3()
                        .into(),
                )
                .collision_groups(InteractionGroups::new(
                    Group::from_bits_truncate(GROUND_COLLISION_MASK),
                    Group::from_bits_truncate(GROUND_COLLISION_MASK),
                    InteractionTestMode::And,
                ))
                .build();
            scene_data.set_collider(
                &ColliderId {
                    entity: SceneEntityId::ROOT,
                    name: Some(format!("{parcel}")),
                    index: index as u32,
                },
                floor_panel,
                None,
            );
        }
        commands.entity(scene_ent).try_insert(scene_data);
    }
}

// collider state component
#[derive(Component)]
pub struct HasCollider<T: ColliderType>(pub ColliderId, PhantomData<fn() -> T>);

// collider state component
#[derive(Component)]
pub struct HasTrigger(pub ColliderId);

pub(crate) fn update_colliders<T: ColliderType>(
    mut commands: Commands,
    // add colliders
    // any entity with a mesh collider that we're not already using, or where the mesh collider has changed
    new_colliders: Query<
        (
            Entity,
            &MeshCollider<T>,
            &ContainerEntity,
            &GlobalTransform,
            Has<HasCollider<T>>,
        ),
        Or<(Changed<MeshCollider<T>>, Without<HasCollider<T>>)>,
    >,
    // remove colliders
    // any entities with a live collider handle that don't have a mesh collider
    colliders_without_source: Query<
        (Entity, &ContainerEntity, &HasCollider<T>),
        Without<MeshCollider<T>>,
    >,
    // a scene's stand-in (`scene_lod`) has collider data and no context: its colliders are its
    // glTF nodes', which need none
    mut scene_data: Query<(Option<&RendererSceneContext>, &mut SceneColliderData)>,
    mut gltf_mesh_resolver: GltfMeshResolver,
    meshes: Res<Assets<Mesh>>,
    gltfs_in_progress: Query<(), With<GltfProcessing>>,
) {
    gltf_mesh_resolver.begin_frame();

    // add colliders
    // any entity with a mesh collider that we're not using, or where the mesh collider has changed
    for (ent, collider_def, container, global_transform, has_collider) in new_colliders.iter() {
        // still unmatched by `Without<HasCollider>`, so it comes back next frame
        if waits_for_reveal(
            ent,
            container,
            has_collider,
            gltfs_in_progress.contains(container.container),
        ) {
            continue;
        }
        let collider = match &collider_def.shape {
            MeshColliderShape::Box => ColliderBuilder::cuboid(0.5, 0.5, 0.5),
            MeshColliderShape::Cylinder {
                radius_top,
                radius_bottom,
            } => {
                // TODO we could use explicit support points to make queries faster
                let mesh: Mesh = TruncatedCone {
                    base_radius: *radius_bottom,
                    tip_radius: *radius_top,
                    ..Default::default()
                }
                .into();
                let Some(VertexAttributeValues::Float32x3(positions)) =
                    mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                else {
                    warn!("cylinder collider mesh has no positions; skipping");
                    continue;
                };
                // scene-set radii can be degenerate (e.g. both zero → collinear points);
                // parry returns None rather than a hull. Skip instead of panicking the
                // whole engine (which would take down every co-tenant scene).
                let Some(builder) = ColliderBuilder::convex_hull(
                    &positions
                        .iter()
                        .map(|p| Point::from([p[0] as f64, p[1] as f64, p[2] as f64]))
                        .collect::<Vec<_>>(),
                ) else {
                    warn!("degenerate cylinder collider (convex hull failed); skipping");
                    continue;
                };
                builder
            }
            MeshColliderShape::Plane => ColliderBuilder::cuboid(0.5, 0.5, 0.005),
            MeshColliderShape::Sphere => ColliderBuilder::ball(0.5),
            MeshColliderShape::Shape(shape, _) => ColliderBuilder::new(shape.clone()),
            MeshColliderShape::GltfShape { gltf_src, name } => {
                let Ok((Some(scene), _)) = scene_data.get(container.root) else {
                    continue;
                };
                let Ok(Some(h_mesh)) = gltf_mesh_resolver.resolve_mesh(gltf_src, &scene.hash, name)
                else {
                    continue;
                };
                let Some(mesh) = meshes.get(&h_mesh) else {
                    continue;
                };
                let Some(shape) = mesh_to_parry_shape(mesh) else {
                    warn!("gltf collider mesh has no usable positions; skipping");
                    continue;
                };
                ColliderBuilder::new(shape)
            }
        }
        .collision_groups(InteractionGroups {
            memberships: Group::from_bits_truncate(collider_def.collision_mask),
            filter: Group::from_bits_truncate(collider_def.collision_mask),
            test_mode: InteractionTestMode::And,
        })
        .sensor(T::is_trigger())
        .build();

        let collider_id = ColliderId::new(
            container.container_id,
            collider_def.mesh_name.to_owned(),
            collider_def.index,
        );
        debug!("{:?} adding collider", collider_id);
        let Ok((_, mut scene_data)) = scene_data.get_mut(container.root) else {
            warn!("missing scene root for {collider_id:?}");
            continue;
        };

        scene_data.set_collider(&collider_id, collider, Some(ent));
        // Input runs before the next PostUpdate transform sync. Publishing a new
        // or replaced shape at identity would cause spurious intersections there.
        let _ = scene_data.update_collider_transform(&collider_id, global_transform);
        commands
            .entity(ent)
            .try_insert(HasCollider::<T>(collider_id, Default::default()));
    }

    // remove colliders
    // any entities with a live collider handle that don't have a mesh collider or a mesh definition
    for (ent, container, collider) in colliders_without_source.iter() {
        let Ok((_, mut scene_data)) = scene_data.get_mut(container.root) else {
            warn!("missing scene root for {container:?}");
            continue;
        };

        scene_data.remove_collider_of(&collider.0, ent);

        commands.entity(ent).remove::<HasCollider<T>>();
    }
}

fn on_collider_removed<T: ColliderType>(
    trigger: Trigger<OnRemove, HasCollider<T>>,
    collider_query: Query<(&HasCollider<T>, &ContainerEntity)>,
    mut scene_data: Query<&mut SceneColliderData>,
) {
    let entity = trigger.target();
    if let Ok((has_collider, container)) = collider_query.get(entity) {
        if let Ok(mut scene_data) = scene_data.get_mut(container.root) {
            scene_data.remove_collider_of(&has_collider.0, entity);
        }
    }
}

/// The entity of a collider whose collisions with the player turned on or off.
#[derive(Event)]
pub struct PlayerCollisionToggled(pub Entity);

fn propagate_disabled<T: ColliderType>(
    mut scene_datas: Query<(Entity, &mut SceneColliderData)>,
    mut toggled: EventWriter<PlayerCollisionToggled>,
    q: Query<
        (&ContainerEntity, Option<&HasCollider<T>>, Option<&Children>),
        With<DisableCollisions>,
    >,
    r: Query<
        (Option<&HasCollider<T>>, Option<&Children>),
        Or<(With<Children>, With<HasCollider<T>>)>,
    >,
) {
    let mut disable: HashMap<Entity, HashSet<&ColliderId>> = HashMap::new();
    for (container, maybe_collider, maybe_children) in q.iter() {
        let set = disable.entry(container.root).or_default();
        if let Some(collider) = maybe_collider {
            set.insert(&collider.0);
        }

        if let Some(children) = maybe_children {
            let mut list = children.iter().collect::<Vec<_>>();

            while let Some(child) = list.pop() {
                let Ok((maybe_id, maybe_children)) = r.get(child) else {
                    continue;
                };

                if let Some(id) = maybe_id {
                    set.insert(&id.0);
                }

                if let Some(children) = maybe_children {
                    list.extend(children.iter());
                }
            }
        }
    }

    for (ent, mut scene_data) in scene_datas.iter_mut() {
        let disabled: HashSet<ColliderHandle> = disable
            .get(&ent)
            .into_iter()
            .flatten()
            .filter_map(|id| scene_data.get_collider_handle(id))
            .collect();
        if disabled == scene_data.disabled {
            continue;
        }
        for handle in disabled.symmetric_difference(&scene_data.disabled) {
            let entity = scene_data
                .get_id(*handle)
                .and_then(|id| scene_data.get_collider_entity(id));
            if let Some(entity) = entity {
                toggled.write(PlayerCollisionToggled(entity));
            }
        }
        scene_data.disabled = disabled;
    }
}

#[derive(Component)]
pub struct PreviousColliderTransform {
    pub prev_transform: GlobalTransform,
    pub updated: u32,
}

pub fn update_collider_transforms<T: ColliderType>(
    mut commands: Commands,
    changed_colliders: Query<
        (Entity, &ContainerEntity, &HasCollider<T>, &GlobalTransform),
        (
            Or<(Changed<GlobalTransform>, Changed<HasCollider<T>>)>, // needs updating
        ),
    >,
    mut scene_data: Query<&mut SceneColliderData>,
    frame: Res<FrameCount>,
) {
    for (entity, container, collider, global_transform) in changed_colliders.iter() {
        let Ok(mut scene_data) = scene_data.get_mut(container.root) else {
            warn!("missing scene root for {container:?}");
            continue;
        };

        let maybe_original_transform =
            scene_data.update_collider_transform(&collider.0, global_transform);

        if let Some(original_transform) = maybe_original_transform {
            commands
                .entity(entity)
                .try_insert(PreviousColliderTransform {
                    prev_transform: GlobalTransform::from(original_transform),
                    updated: frame.0,
                });
        } else {
            commands
                .entity(entity)
                .try_remove::<PreviousColliderTransform>();
        }
    }
}

#[derive(Resource, Default)]
struct DebugColliders(u32);

/// Display debug colliders
/// show: u32 to specify collider masks to show. if omitted, toggles between `all` and `none`
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_colliders")]
struct DebugColliderCommand {
    show: Option<u32>,
}

fn debug_colliders(
    mut input: ConsoleCommand<DebugColliderCommand>,
    mut debug: ResMut<DebugColliders>,
) {
    if let Some(Ok(command)) = input.take() {
        let new_state = command
            .show
            .unwrap_or(if debug.0 == 0 { u32::MAX } else { 0 });
        debug.0 = new_state;
        input.reply_ok(format!(
            "showing debug colliders with mask matching: {new_state:#x}"
        ));
    }
}

fn render_debug_colliders<T: ColliderType>(
    mut commands: Commands,
    debug: Res<DebugColliders>,
    mut debug_entities: Local<HashMap<Entity, Entity>>,
    with_collider: Query<
        (Entity, &MeshCollider<T>, &ContainerEntity),
        Or<(With<HasCollider<T>>, With<HasTrigger>)>,
    >,
    changed_collider: Query<Entity, Changed<MeshCollider<T>>>,
    player: Query<Entity, With<PrimaryUser>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut debug_materials: Local<Option<(Handle<StandardMaterial>, Handle<StandardMaterial>)>>,
    mut gltf_resolver: GltfMeshResolver,
    scenes: Query<&RendererSceneContext>,
) {
    gltf_resolver.begin_frame();

    if debug.0 == 0 || debug.is_changed() {
        for (_, debug_ent) in debug_entities.drain() {
            if let Ok(mut commands) = commands.get_entity(debug_ent) {
                commands.despawn();
            };
        }
        return;
    }

    if debug_materials.is_none() {
        *debug_materials = Some((
            materials.add(StandardMaterial {
                base_color: T::primitive_debug_color(),
                alpha_mode: AlphaMode::Blend,
                unlit: true,
                depth_bias: 1000.0,
                double_sided: true,
                cull_mode: None,
                ..Default::default()
            }),
            materials.add(StandardMaterial {
                base_color: T::gltf_debug_color(),
                alpha_mode: AlphaMode::Blend,
                unlit: true,
                depth_bias: 1000.0,
                double_sided: true,
                cull_mode: None,
                ..Default::default()
            }),
        ));
    }

    for collider in changed_collider.iter() {
        if let Some(debug_ent) = debug_entities.remove(&collider) {
            if let Ok(mut commands) = commands.get_entity(debug_ent) {
                commands.despawn();
            }
        }
    }

    if let Ok(player) = player.single() {
        if !debug_entities.contains_key(&player) {
            let h_mesh = meshes.add(
                Capsule3d::new(
                    PLAYER_COLLIDER_RADIUS,
                    PLAYER_COLLIDER_HEIGHT - PLAYER_COLLIDER_RADIUS * 2.0,
                )
                .mesh(),
            );
            let debug_ent = commands
                .spawn((
                    Mesh3d(h_mesh),
                    MeshMaterial3d(debug_materials.as_ref().unwrap().0.clone()),
                    Transform::from_translation(Vec3::Y),
                    Wireframe,
                    NotShadowCaster,
                    NotShadowReceiver,
                ))
                .id();

            commands.entity(player).add_child(debug_ent);

            debug_entities.insert(player, debug_ent);
        }
    }

    for (collider_ent, collider, container) in with_collider.iter() {
        if !debug_entities.contains_key(&collider_ent) && collider.collision_mask & debug.0 != 0 {
            let h_mesh = match &collider.shape {
                MeshColliderShape::Box => {
                    meshes.add(bevy::math::primitives::Cuboid::default().mesh())
                }
                MeshColliderShape::Cylinder {
                    radius_top,
                    radius_bottom,
                } => meshes.add(Mesh::from(TruncatedCone {
                    base_radius: *radius_bottom,
                    tip_radius: *radius_top,
                    ..Default::default()
                })),
                MeshColliderShape::Plane => meshes.add(Rectangle::default().mesh()),
                MeshColliderShape::Sphere => meshes.add(Sphere::default().mesh().uv(36, 18)),
                MeshColliderShape::Shape(_, h_mesh) => h_mesh.clone(),
                MeshColliderShape::GltfShape { gltf_src, name } => {
                    let Ok(scene) = scenes.get(container.root) else {
                        continue;
                    };
                    let Ok(Some(h_mesh)) = gltf_resolver.resolve_mesh(gltf_src, &scene.hash, name)
                    else {
                        continue;
                    };
                    h_mesh
                }
            };

            let debug_ent = if let MeshColliderShape::Shape(..) = &collider.shape {
                commands
                    .spawn((
                        Mesh3d(h_mesh),
                        MeshMaterial3d(debug_materials.as_ref().unwrap().1.clone()),
                        Wireframe,
                        NotShadowCaster,
                        NotShadowReceiver,
                    ))
                    .id()
            } else {
                commands
                    .spawn((
                        Mesh3d(h_mesh),
                        MeshMaterial3d(debug_materials.as_ref().unwrap().0.clone()),
                        Wireframe,
                        NotShadowCaster,
                        NotShadowReceiver,
                    ))
                    .id()
            };
            commands.entity(collider_ent).add_child(debug_ent);

            debug_entities.insert(collider_ent, debug_ent);
        }
    }
}

/// Whether a collider waits for its glTF to be revealed: a new one on a node of a model still
/// being processed, which is hidden. A change to a collider already registered, such as one of
/// the old model shown meanwhile, and the container entity's own collider apply at once: a
/// `Changed` skipped here would be lost.
fn waits_for_reveal(
    entity: Entity,
    container: &ContainerEntity,
    has_collider: bool,
    model_in_progress: bool,
) -> bool {
    model_in_progress && !has_collider && entity != container.container
}

#[cfg(test)]
mod bounds_tests;
#[cfg(test)]
pub(crate) use bounds_tests::regions as regions_of_parcels;
#[cfg(test)]
mod camera_tests;
#[cfg(test)]
mod initial_transform_tests;
#[cfg(test)]
mod ownership_tests;
#[cfg(test)]
mod reveal_tests;
#[cfg(test)]
mod scene_cut_tests;
#[cfg(test)]
mod trigger_area_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn wall(colliders: &mut SceneColliderData, index: u32, centre: Vec3, half_extents: Vec3) {
        colliders.set_wall(
            &ColliderId::new(SceneEntityId::ROOT, None, index),
            centre,
            half_extents,
            Quat::IDENTITY,
        );
    }

    #[test]
    fn a_scene_that_nothing_queries_does_not_gather_replaced_colliders_without_limit() {
        let mut colliders = SceneColliderData::default();
        for index in 0..10 * PENDING_REMOVALS_BEFORE_FLUSH as u32 {
            wall(&mut colliders, index, Vec3::ZERO, Vec3::ONE);
            colliders.remove_collider(&ColliderId::new(SceneEntityId::ROOT, None, index));
        }
        assert!(colliders.changes.removed.len() < PENDING_REMOVALS_BEFORE_FLUSH);
        assert!(colliders.changes.changed.len() < PENDING_REMOVALS_BEFORE_FLUSH);
    }

    #[test]
    fn a_ball_sweep_stops_at_a_thin_wall_it_would_cross_in_one_step() {
        let mut colliders = SceneColliderData::default();
        wall(
            &mut colliders,
            0,
            Vec3::new(0.0, 1.0, -2.0),
            Vec3::new(4.0, 2.0, 0.01),
        );
        let mask = ColliderLayer::ClPhysics as u32;
        // the destination is clear of the wall; only the path crosses it
        let toi = colliders.cast_ball_nearest(DVec3::new(0.0, 1.0, 0.0), -DVec3::Z, 4.0, 0.1, mask);
        assert!(toi.is_some_and(|toi| (toi - 1.89).abs() < 1e-3), "{toi:?}");
        assert!(colliders
            .cast_ball_nearest(DVec3::new(0.0, 1.0, 0.0), DVec3::Z, 4.0, 0.1, mask)
            .is_none());
    }

    #[test]
    fn a_ball_that_starts_inside_a_collider_can_leave_it_but_still_hits_the_next() {
        let mut colliders = SceneColliderData::default();
        wall(
            &mut colliders,
            0,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.0, 1.0, 1.0),
        );
        wall(
            &mut colliders,
            1,
            Vec3::new(0.0, 1.0, -4.0),
            Vec3::new(1.0, 1.0, 0.1),
        );
        let mask = ColliderLayer::ClPhysics as u32;
        let toi =
            colliders.cast_ball_nearest(DVec3::new(0.0, 1.0, 0.0), -DVec3::Z, 10.0, 0.1, mask);
        assert!(toi.is_some_and(|toi| toi > 3.0 && toi < 4.0), "{toi:?}");
        assert!(colliders
            .cast_ball_nearest(DVec3::new(0.0, 1.0, 0.0), DVec3::Z, 10.0, 0.1, mask)
            .is_none());
    }

    use common::dynamics::PLAYER_GROUND_THRESHOLD;

    /// True for feet resting on the ground: within [`PLAYER_GROUND_THRESHOLD`], tighter than landed.
    fn grounded(ground_height: f32) -> bool {
        ground_height <= PLAYER_GROUND_THRESHOLD
    }

    /// A floor whose top is y = 0.
    fn floor(colliders: &mut SceneColliderData) {
        wall(
            colliders,
            0,
            Vec3::new(0.0, -0.5, 0.0),
            Vec3::new(20.0, 0.5, 20.0),
        );
    }

    /// A ramp `degrees` steep, rising towards -x, with its surface through the origin. Returns the
    /// feet `lift` above where the avatar's ball rests on the ramp at x = 0.
    fn ramp(colliders: &mut SceneColliderData, degrees: f32, lift: f32) -> Vec3 {
        let rotation = Quat::from_rotation_z(-degrees.to_radians());
        let normal = rotation * Vec3::Y;
        colliders.set_wall(
            &ColliderId::new(SceneEntityId::ROOT, None, 1),
            -normal * 0.5,
            Vec3::new(20.0, 0.5, 20.0),
            rotation,
        );
        // the ball's centre a radius off the surface, the feet a radius below it
        normal * PLAYER_COLLIDER_RADIUS - Vec3::Y * PLAYER_COLLIDER_RADIUS + Vec3::Y * lift
    }

    fn height(colliders: &mut SceneColliderData, feet: Vec3) -> f32 {
        colliders
            .get_standing_ground(feet)
            .map(|(h, _)| h)
            .unwrap_or(f32::INFINITY)
    }

    #[test]
    fn standing_on_a_floor_is_grounded() {
        let mut colliders = SceneColliderData::default();
        floor(&mut colliders);
        assert!(grounded(height(&mut colliders, Vec3::ZERO)));
        let h = height(&mut colliders, Vec3::new(0.0, 0.02, 0.0));
        assert!((h - 0.02).abs() < 1e-4, "{h}");
        let h = height(&mut colliders, Vec3::new(0.0, 2.0, 0.0));
        assert!((h - 2.0).abs() < 1e-4, "{h}");
    }

    #[test]
    fn a_wall_touched_in_the_air_is_not_ground() {
        // the face at x = 0.3 touches the ball of an avatar at x = 0. The second face overlaps
        // the ball by a hair, as collide-and-slide leaves it
        for (index, face) in [(2, 0.3), (3, 0.3 - 1e-6)] {
            let mut colliders = SceneColliderData::default();
            floor(&mut colliders);
            wall(
                &mut colliders,
                index,
                Vec3::new(face + 0.5, 2.0, 0.0),
                Vec3::new(0.5, 2.0, 20.0),
            );
            let h = height(&mut colliders, Vec3::new(0.0, 1.5, 0.0));
            assert!((h - 1.5).abs() < 1e-3, "face {face}: {h}");
            assert!(grounded(height(&mut colliders, Vec3::ZERO)), "face {face}");
        }
    }

    #[test]
    fn a_walkable_slope_is_ground_and_a_steeper_one_is_not() {
        for (degrees, standing) in [
            (40.0, true),
            (46.0, true),
            (47.0, false),
            (50.0, false),
            (55.0, false),
            (60.0, false),
        ] {
            let mut colliders = SceneColliderData::default();
            let feet = ramp(&mut colliders, degrees, 0.01);
            let h = height(&mut colliders, feet);
            assert_eq!(grounded(h), standing, "{degrees} degrees: {h}");
            // another player's avatar stands on the first surface its ball touches
            let first = colliders.get_ground(feet).map_or(f32::INFINITY, |(h, _)| h);
            assert!(grounded(first), "{degrees} degrees: {first}");
            if !standing {
                // the slope under the avatar's centre
                let r = PLAYER_COLLIDER_RADIUS;
                let below = r / degrees.to_radians().cos() - r + 0.01;
                assert!(
                    (h - below).abs() < 1e-3,
                    "{degrees} degrees: {h} vs {below}"
                );
            }
        }
    }

    #[test]
    fn a_walkable_slope_against_a_wall_is_ground() {
        let mut colliders = SceneColliderData::default();
        let feet = ramp(&mut colliders, 40.0, 0.0);
        // a wall the ball touches beside it, along the slope
        wall(
            &mut colliders,
            2,
            Vec3::new(0.0, 0.0, feet.z - PLAYER_COLLIDER_RADIUS - 0.5),
            Vec3::new(20.0, 5.0, 0.5),
        );
        assert!(grounded(height(&mut colliders, feet)));
    }

    #[test]
    fn an_edge_under_the_ball_but_not_the_centre_is_not_ground() {
        // a 0.3 m step with its edge at x = 0. From 0.22 m out, the ball touches the edge too
        // steeply to stand on it
        for (x, standing) in [(-0.1, true), (0.2, true), (0.25, false)] {
            let mut colliders = SceneColliderData::default();
            floor(&mut colliders);
            wall(
                &mut colliders,
                2,
                Vec3::new(-1.0, 0.15, 0.0),
                Vec3::new(1.0, 0.15, 20.0),
            );
            let r = PLAYER_COLLIDER_RADIUS;
            // the feet where the ball rests on the edge (x, 0.3)
            let y = if x <= 0.0 {
                0.3
            } else {
                0.3 + (r * r - x * x).sqrt() - r
            };
            let h = height(&mut colliders, Vec3::new(x, y, 0.0));
            assert_eq!(grounded(h), standing, "x {x}: {h}");
            if !standing {
                assert!((h - y).abs() < 1e-3, "x {x}: {h} vs the floor {y}");
            }
        }
    }
}
