//! What each instance in range draws: its model near the camera, its baked impostor further out,
//! nothing beyond, at the reference's screen heights.
//!
//! An instance that draws something is one entity carrying its place and its colliders, with its
//! model, its impostor or, around the distance where one takes over from the other, both as
//! children. Each child carries the range of distances it shows over, both measured from the
//! instance's origin: over the last tenth of the model's range the model dithers out while the
//! impostor dithers in, pixel for pixel, and the impostor dithers out the same way at the end of
//! its own. A culled instance has no entity at
//! all, so the far landscape costs nothing but its entry in the list. What is spawned is worked
//! out again only when the camera has moved a step, the instances in range have changed, or
//! impostors are switched. As in the reference, the switches do not follow the camera's zoom:
//! screen heights are measured under the player camera's default field of view.

use bevy::{
    pbr::{NotShadowCaster, NotShadowReceiver},
    platform::collections::HashMap,
    prelude::*,
    render::view::VisibilityRange,
};
use common::structs::{PrimaryCamera, PLAYER_CAMERA_FOV};

use super::{
    impostor::{box_centre, TreeImpostor},
    prototypes::PROTOTYPES,
    LandscapeTreeAssets, Tree, SPAWN_BUDGET,
};
use crate::{solids::prototype_solid, terrain::TerrainSurface};

/// What an instance shows at a screen height, its fades aside.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lod {
    Mesh,
    Impostor,
    Culled,
}

/// The reference's quality bias at its middle preset (its three are 0.75, 1 and 1.25): the screen
/// heights apply as they are.
pub(crate) const LOD_BIAS: f32 = 1.0;

/// How far the camera moves, in metres, before what is spawned is worked out again. At the
/// nearest switch (a small bush, about 30 m out) a step moves the switch by about 3%.
pub(crate) const LOD_STEP: f32 = 1.0;

/// The share of a range, at its far end, over which what shows there dithers out and what
/// follows dithers in: the reference's cross-fade width.
pub(crate) const FADE: f32 = 0.1;

/// How far past the range it shows over a child stays spawned, as a share of the range's end: a
/// range is measured from the instance's origin and what is spawned from the level-of-detail
/// group's reference point, and an instance is worked out again only once the camera has moved
/// [`LOD_TOLERANCE`] of its distance.
const KEPT: f32 = 0.05;

/// How much nearer than the model's fade the impostor's starts, as a share of the model's range:
/// where the two fades round apart a pixel shows both rather than neither.
const LEAD: f32 = 0.02;

/// What a prototype's instance shows when it covers `screen_height` of the view.
#[cfg(test)]
pub(crate) fn lod_for(prototype: usize, screen_height: f32) -> Lod {
    let lod = &PROTOTYPES[prototype].lod;
    if screen_height >= lod.mesh {
        Lod::Mesh
    } else if lod
        .impostor
        .is_some_and(|impostor| screen_height >= impostor)
    {
        Lod::Impostor
    } else {
        Lod::Culled
    }
}

/// The vertical field of view screen heights are measured under, whatever the camera's zoom: the
/// reference scales its bias by the zoom so that it cancels out.
pub(crate) const REFERENCE_FOV: f32 = PLAYER_CAMERA_FOV;

/// The share of the view's height that a prototype's group covers at `scale`, `distance` metres
/// from the camera, as the reference measures it.
#[cfg(test)]
pub(crate) fn screen_height(prototype: usize, scale: f32, distance: f32) -> f32 {
    let size = PROTOTYPES[prototype].lod.size * scale;
    size * 0.5 / (distance.max(1e-3) * (REFERENCE_FOV * 0.5).tan()) * LOD_BIAS
}

/// The distance at which a prototype at scale 1 covers `height` of the view.
pub(crate) fn switch_distance(prototype: usize, height: f32) -> f32 {
    PROTOTYPES[prototype].lod.size * 0.5 * LOD_BIAS / (height * (REFERENCE_FOV * 0.5).tan())
}

/// The distances at which an instance at `scale` leaves its model, and at which it draws nothing:
/// the same when it has no impostor or `impostors` are off.
pub(crate) fn range_ends(prototype: usize, scale: f32, impostors: bool) -> (f32, f32) {
    let lod = &PROTOTYPES[prototype].lod;
    let mesh = switch_distance(prototype, lod.mesh) * scale;
    let far = match lod.impostor {
        Some(impostor) if impostors => switch_distance(prototype, impostor) * scale,
        _ => mesh,
    };
    (mesh, far)
}

/// The distances an instance's model shows over: it dithers out over the end of its range.
pub(crate) fn model_range(prototype: usize, scale: f32) -> VisibilityRange {
    let (mesh, _) = range_ends(prototype, scale, false);
    VisibilityRange {
        start_margin: 0.0..0.0,
        end_margin: mesh * (1.0 - FADE)..mesh,
        use_aabb: false,
    }
}

/// The distances an instance's impostor shows over: it dithers in as its model dithers out, a
/// little ahead of it, and out over the end of its own range.
pub(crate) fn impostor_range(prototype: usize, scale: f32) -> VisibilityRange {
    let (mesh, far) = range_ends(prototype, scale, true);
    let near = mesh * (1.0 - LEAD);
    VisibilityRange {
        start_margin: near - mesh * FADE..near,
        end_margin: far * (1.0 - FADE)..far,
        use_aabb: false,
    }
}

/// The transform under an instance that sizes the box its impostor draws on to the model's
/// bounds. The box stays at the instance's origin, where the model's meshes stand: a child's
/// range is measured from its origin, so the model's fade and the impostor's are measured from
/// one point wherever the camera is, a tall tree seen from above included.
pub(crate) fn impostor_transform(prototype: usize) -> Transform {
    Transform::from_scale(PROTOTYPES[prototype].size())
}

/// The box a prototype's impostor draws on, under [`impostor_transform`]: a unit cube about the
/// centre of the model's bounds.
pub(crate) fn impostor_box(prototype: usize) -> Mesh {
    let mut mesh = Mesh::from(Cuboid::from_length(1.0)).translated_by(box_centre(prototype));
    // The engine's bevy works out a mesh's bounds as its positions are inserted, not as they are
    // moved in place: put them in again, or the box would be culled as if it stood about the
    // instance's origin.
    if let Some(positions) = mesh.remove_attribute(Mesh::ATTRIBUTE_POSITION) {
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    }
    mesh
}

/// Whether instances past their model's range draw their impostor; without, they are culled.
#[derive(Resource)]
pub(crate) struct ImpostorsEnabled(pub bool);

impl Default for ImpostorsEnabled {
    fn default() -> Self {
        Self(true)
    }
}

/// What impostors draw with: per prototype its box and its material (none for a prototype
/// without an impostor), and the materials' atlases.
#[derive(Resource, Default)]
pub(crate) struct ImpostorDraw {
    pub boxes: [Option<Handle<Mesh>>; 8],
    pub materials: [Option<Handle<TreeImpostor>>; 8],
    pub atlases: Vec<Handle<Image>>,
}

/// The range a model's meshes show over, on the model's root: `dress_trees` hands it to each
/// mesh as the scene spawns it.
#[derive(Component, Clone)]
pub(crate) struct ModelRange(pub VisibilityRange);

/// What an instance has spawned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Spawned {
    pub model: bool,
    pub impostor: bool,
}

impl Spawned {
    fn any(self) -> bool {
        self.model || self.impostor
    }
}

/// What an instance `distance` metres away has spawned: its model while it shows, its impostor
/// from where it starts to dither in to where it has dithered out, each kept a little longer
/// ([`KEPT`]).
pub(crate) fn spawned_at(prototype: usize, scale: f32, distance: f32, impostors: bool) -> Spawned {
    let (mesh, far) = range_ends(prototype, scale, impostors);
    let (model, impostor) = spawn_bounds(mesh, far);
    Spawned {
        model: distance < model,
        impostor: far > mesh && distance >= impostor.0 && distance < impostor.1,
    }
}

/// Where the model stops being spawned, and where the impostor starts and stops.
fn spawn_bounds(mesh: f32, far: f32) -> (f32, (f32, f32)) {
    let kept = |end: f32| end * KEPT + LOD_STEP;
    (
        mesh + kept(mesh),
        (mesh * (1.0 - LEAD - FADE) - kept(mesh), far + kept(far)),
    )
}

/// An instance of the layout in range on empty land.
struct Instance {
    parcel: IVec2,
    index: u32,
    prototype: usize,
    /// On the terrain as it was when the instance was listed or last started to draw, and kept on
    /// it while it draws.
    transform: Transform,
    spawned: Spawned,
    entity: Option<Entity>,
    /// The children of `entity` that draw.
    model: Option<Entity>,
    impostor: Option<Entity>,
}

/// Parcels along a side of the square of land whose instances are worked out together.
const CELL_PARCELS: i32 = 8;

/// The instances of a square of land, and how far the camera may move from where they were last
/// worked out before one of them could change what it has spawned (none: at the next pass).
#[derive(Default)]
struct Cell {
    instances: Vec<Instance>,
    checked: Option<(Vec3, f32)>,
}

/// The instances in range, whatever they draw, by square of land.
#[derive(Resource, Default)]
pub(crate) struct TreeInstances {
    cells: HashMap<IVec2, Cell>,
    /// Something changed that the instances have not followed yet.
    changed: bool,
    /// Passes over the cells so far.
    passes: u64,
}

impl TreeInstances {
    fn instances(&self) -> impl Iterator<Item = &Instance> {
        self.cells.values().flat_map(|cell| &cell.instances)
    }

    /// Instances by what they have spawned: a model (with or without its impostor), an impostor
    /// alone, nothing.
    pub(crate) fn counts(&self) -> [usize; 3] {
        let mut counts = [0; 3];
        for instance in self.instances() {
            let class = match instance.spawned {
                Spawned { model: true, .. } => 0,
                Spawned { impostor: true, .. } => 1,
                _ => 2,
            };
            counts[class] += 1;
        }
        counts
    }

    /// Drop every instance and its entity.
    pub(crate) fn clear(&mut self, commands: &mut Commands) {
        for instance in self.cells.drain().flat_map(|(_, cell)| cell.instances) {
            if let Some(entity) = instance.entity {
                commands.entity(entity).despawn();
            }
        }
        self.changed = true;
    }

    #[cfg(test)]
    pub(crate) fn passes(&self) -> u64 {
        self.passes
    }

    /// Whether instances still wait to start drawing.
    #[cfg(test)]
    pub(crate) fn pending(&self) -> bool {
        self.changed
    }

    /// What the drawn instances batch into: the distinct (mesh, material) pairs of the models,
    /// the distinct impostor materials, and the impostors.
    #[cfg(test)]
    pub(crate) fn batches(&self) -> (usize, usize, usize) {
        let mut models = bevy::platform::collections::HashSet::new();
        let mut materials = bevy::platform::collections::HashSet::new();
        let mut impostors = 0;
        for instance in self.instances() {
            if instance.spawned.model {
                models.insert(instance.prototype);
            }
            if instance.spawned.impostor {
                impostors += 1;
                materials.insert(instance.prototype);
            }
        }
        let model_batches = models
            .iter()
            .map(|prototype| PROTOTYPES[*prototype].surfaces.len())
            .sum();
        (model_batches, materials.len(), impostors)
    }

    /// Keep the instances `keep` takes, which it removes from its set, drop the others with their
    /// entities, and add what is left in `keep` as culled instances, on the terrain.
    pub(crate) fn replace(
        &mut self,
        commands: &mut Commands,
        surface: &TerrainSurface,
        mut keep: HashMap<(IVec2, u32), (usize, Transform)>,
    ) {
        self.cells.retain(|_, cell| {
            cell.instances.retain(|instance| {
                let kept = keep.remove(&(instance.parcel, instance.index)).is_some();
                if !kept {
                    if let Some(entity) = instance.entity {
                        commands.entity(entity).despawn();
                    }
                }
                kept
            });
            !cell.instances.is_empty()
        });
        for ((parcel, index), (prototype, mut transform)) in keep {
            let translation = &mut transform.translation;
            translation.y = surface.height(translation.x, -translation.z);
            let cell = self
                .cells
                .entry(parcel.div_euclid(IVec2::splat(CELL_PARCELS)))
                .or_default();
            cell.instances.push(Instance {
                parcel,
                index,
                prototype,
                transform,
                spawned: Spawned::default(),
                entity: None,
                model: None,
                impostor: None,
            });
            cell.checked = None;
        }
        self.changed = true;
    }

    /// Set the height of the drawn instances `resnap` picks by their parcel.
    pub(crate) fn resnap(
        &mut self,
        surface: &TerrainSurface,
        resnap: impl Fn(IVec2) -> bool,
        mut place: impl FnMut(Entity, f32),
    ) {
        let instances = self.cells.values_mut().flat_map(|cell| &mut cell.instances);
        for instance in instances {
            let Some(entity) = instance.entity else {
                continue;
            };
            if !resnap(instance.parcel) {
                continue;
            }
            let translation = &mut instance.transform.translation;
            let y = surface.height(translation.x, -translation.z);
            if translation.y != y {
                translation.y = y;
                place(entity, y);
            }
        }
    }
}

/// How far past a bound, as a share of its distance, an instance may be before what it has
/// spawned follows: a far instance is worked out again only once the camera has moved this share
/// of its distance, or as far as its nearest bound.
pub(crate) const LOD_TOLERANCE: f32 = 0.01;

#[derive(Default)]
pub(crate) struct LodState {
    camera: Option<Vec3>,
    enabled: bool,
}

/// Work out what the instances have spawned whose distance may have crossed a bound, when
/// something they depend on has changed, and spawn or drop their children to match. At most
/// `SPAWN_BUDGET` instances that drew nothing start to draw in one pass, the nearest to the
/// camera first; the others wait for the next frame's pass.
pub(crate) fn update_lods(
    mut commands: Commands,
    mut instances: ResMut<TreeInstances>,
    camera: Query<&GlobalTransform, With<PrimaryCamera>>,
    (enabled, draw, assets, surface): (
        Res<ImpostorsEnabled>,
        Res<ImpostorDraw>,
        Res<LandscapeTreeAssets>,
        Res<TerrainSurface>,
    ),
    mut state: Local<LodState>,
) {
    let Ok(camera) = camera.single() else {
        return;
    };
    let position = camera.translation();
    if !position.is_finite() {
        return;
    }
    let moved = state
        .camera
        .is_none_or(|last| last.distance_squared(position) >= LOD_STEP * LOD_STEP);
    let switches_moved = enabled.0 != state.enabled;
    if !(moved || instances.changed || switches_moved) {
        return;
    }
    *state = LodState {
        camera: Some(position),
        enabled: enabled.0,
    };
    instances.changed = false;
    instances.passes += 1;
    let TreeInstances { cells, changed, .. } = &mut *instances;

    // instances that drew nothing and now draw: their horizontal distance, cell, index and what
    // they spawn
    let mut spawns = Vec::new();
    for (key, cell) in cells.iter_mut() {
        if let Some((at, slack)) = cell.checked {
            if !switches_moved && at.distance_squared(position) < slack * slack {
                continue;
            }
        }
        let mut slack = f32::INFINITY;
        for (index, instance) in cell.instances.iter_mut().enumerate() {
            let prototype = &PROTOTYPES[instance.prototype];
            let scale = instance.transform.scale.y;
            let reference = instance.transform.transform_point(prototype.lod.reference);
            let distance = reference.distance(position);
            let (mesh, far) = range_ends(instance.prototype, scale, enabled.0);
            let (model, impostor) = spawn_bounds(mesh, far);
            let nearest = [model, impostor.0, impostor.1]
                .into_iter()
                .map(|bound| (distance - bound).abs())
                .fold(f32::INFINITY, f32::min);
            slack = slack.min(nearest.max(distance * LOD_TOLERANCE));
            let spawned = spawned_at(instance.prototype, scale, distance, enabled.0);
            if spawned == instance.spawned {
                continue;
            }
            if instance.entity.is_none() && spawned.any() {
                let horizontal = instance.transform.translation.xz().distance(position.xz());
                spawns.push((horizontal, *key, index, spawned));
                continue;
            }
            instance.spawned = spawned;
            spawn(&mut commands, instance, &draw, &assets, &surface);
        }
        // whatever the slack, the camera moves a step before anything is worked out again
        cell.checked = Some((position, slack.max(LOD_STEP)));
    }

    spawns.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let later = spawns.split_off(spawns.len().min(SPAWN_BUDGET));
    for (_, key, index, spawned) in spawns {
        let instance = &mut cells.get_mut(&key).unwrap().instances[index];
        instance.spawned = spawned;
        spawn(&mut commands, instance, &draw, &assets, &surface);
    }
    // cells with instances still to draw are worked out again in the next frame
    for (_, key, _, _) in &later {
        cells.get_mut(key).unwrap().checked = None;
    }
    *changed = !later.is_empty();
}

/// Spawn or drop an instance's entity and its children to match what it has spawned. A child
/// that stays is left alone, so a model does not respawn as its impostor comes or goes.
fn spawn(
    commands: &mut Commands,
    instance: &mut Instance,
    draw: &ImpostorDraw,
    assets: &LandscapeTreeAssets,
    surface: &TerrainSurface,
) {
    let prototype = &PROTOTYPES[instance.prototype];
    let entity = match (instance.entity, instance.spawned.any()) {
        (Some(entity), false) => {
            commands.entity(entity).despawn();
            (instance.entity, instance.model, instance.impostor) = (None, None, None);
            return;
        }
        (None, false) => return,
        (Some(entity), true) => entity,
        (None, true) => {
            let translation = &mut instance.transform.translation;
            translation.y = surface.height(translation.x, -translation.z);
            let mut root = commands.spawn((
                Name::new(prototype.name),
                Tree {
                    #[cfg(test)]
                    parcel: instance.parcel,
                    #[cfg(test)]
                    index: instance.index,
                },
                instance.transform,
                Visibility::default(),
            ));
            if let Some(solid) =
                prototype_solid(instance.prototype, &assets.meshes[instance.prototype])
            {
                root.insert(solid);
            }
            let entity = root.id();
            instance.entity = Some(entity);
            entity
        }
    };
    let scale = instance.transform.scale.y;
    match (instance.spawned.model, instance.model) {
        (true, None) => {
            let model = commands.spawn((
                SceneRoot(assets.scenes[instance.prototype].clone()),
                ModelRange(model_range(instance.prototype, scale)),
                ChildOf(entity),
            ));
            instance.model = Some(model.id());
        }
        (false, Some(model)) => {
            commands.entity(model).despawn();
            instance.model = None;
        }
        _ => {}
    }
    match (instance.spawned.impostor, instance.impostor) {
        (true, None) => {
            let material = draw.materials[instance.prototype]
                .clone()
                .unwrap_or_default();
            // the impostor's shader has no shadow pass, and the scene impostors receive none
            // either
            let impostor = commands.spawn((
                Mesh3d(draw.boxes[instance.prototype].clone().unwrap_or_default()),
                MeshMaterial3d(material),
                impostor_transform(instance.prototype),
                impostor_range(instance.prototype, scale),
                NotShadowCaster,
                NotShadowReceiver,
                ChildOf(entity),
            ));
            instance.impostor = Some(impostor.id());
        }
        (false, Some(impostor)) => {
            commands.entity(impostor).despawn();
            instance.impostor = None;
        }
        _ => {}
    }
}
