//! What each instance in range draws: its model near the camera, its baked impostor further out,
//! nothing beyond, at the reference's screen heights, with a floor under the impostors'
//! ([`IMPOSTOR_FLOOR`]).
//!
//! An instance that draws something is one entity carrying its place and its colliders, with its
//! model or its impostor as a child, or both around the model's switch. Each child carries the
//! range of distances it shows over, both measured from the instance's origin: over the last
//! [`FADE`] of the model's range the model dithers out while the impostor dithers in, pixel for
//! pixel. The children are spawned a little beyond their ranges and change only when the
//! instance's class changes, and a culled instance has no entity at all, so the far landscape
//! costs nothing but its entry in the list. The classes are worked out again only when the camera
//! has moved a step, the instances in range have changed, or impostors are switched. As in the
//! reference, the switches do not follow the camera's zoom: screen heights are measured under the
//! player camera's default field of view.

use bevy::{
    pbr::NotShadowCaster, platform::collections::HashMap, prelude::*, render::view::VisibilityRange,
};
use common::structs::{PrimaryCamera, PLAYER_CAMERA_FOV};

use super::{
    layout::TreeInstance, material::TreeImpostor, prototypes::PROTOTYPES, LandscapeTreeAssets,
    Tree, SPAWN_BUDGET,
};
use crate::{solids::prototype_solid, terrain::TerrainSurface};

/// What an instance draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lod {
    Mesh,
    Impostor,
    Culled,
    /// The model and its impostor, around the model's switch.
    Both,
}

/// The reference's quality bias at its middle preset (its three are 0.75, 1 and 1.25): the screen
/// heights apply as they are.
pub(crate) const LOD_BIAS: f32 = 1.0;

/// How far the camera moves, in metres, before the classes are worked out again. At the nearest
/// switch (a small bush, about 30 m out) a step moves the switch by about 3%.
pub(crate) const LOD_STEP: f32 = 1.0;

/// The impostor's scales per prototype, evenly over its scale range: each has its own material,
/// since an impostor's size lives in its material. The nearest is at most 1/30 of the range off.
pub(crate) const IMPOSTOR_SCALES: usize = 16;

/// The lowest screen height an impostor draws at, whatever its group's own: a hundredth of the
/// view's height, about 11 pixels of a view 1080 high. The reference draws a bush's impostor
/// down to under three pixels, one to three kilometres out; here each impostor is an entity with a
/// range of its own, and at those heights most of the entities in range on open land would be
/// bushes too small to tell from the ground. Under the floor a bush leaves 240 to 400 m out. The
/// trees' own heights are all above it, so they keep the reference's.
pub(crate) const IMPOSTOR_FLOOR: f32 = 0.01;

/// The share of the model's range, at its far end, over which the model dithers out and its
/// impostor dithers in: the reference's cross-fade width.
pub(crate) const FADE: f32 = 0.1;

/// How much nearer than the model's fade the impostor's starts, as a share of the model's range:
/// where the two fades round apart a pixel shows both rather than neither.
const LEAD: f32 = 0.02;

/// The share of the model's range over which its sway fades out, before its impostor starts to
/// dither in.
const WIND_FADE: f32 = 0.2;

/// The shares of the model's range at which its sway starts to fade and is still: still where its
/// impostor starts to dither in, so the impostor, baked at rest, takes over a model at rest.
pub(crate) fn wind_rest() -> (f32, f32) {
    let still = 1.0 - LEAD - FADE;
    (still - WIND_FADE, still)
}

/// The distance from the instance's origin at which an instance at `scale` has dithered its
/// model out. Measured at the scale of its impostor's step, so that a prototype's ranges are a
/// few dozen, shared by its instances: the renderer keeps every range it has seen.
pub(crate) fn model_end(prototype: usize, scale: f32) -> f32 {
    let step = impostor_step_scale(prototype, impostor_scale_step(prototype, scale));
    switch_distance(prototype, PROTOTYPES[prototype].lod.mesh) * step
}

/// The distances an instance's model shows over: it dithers out over the end of its range, into
/// its impostor or, without one, into nothing.
pub(crate) fn model_range(prototype: usize, scale: f32) -> VisibilityRange {
    let end = model_end(prototype, scale);
    VisibilityRange {
        start_margin: 0.0..0.0,
        end_margin: end * (1.0 - FADE)..end,
        use_aabb: false,
    }
}

/// The distances an instance's impostor shows over: it dithers in as its model dithers out, a
/// little ahead of it, and is culled at the far end of its own range ([`impostor_height`]).
pub(crate) fn impostor_range(prototype: usize, scale: f32) -> VisibilityRange {
    let end = model_end(prototype, scale);
    let near = end * (1.0 - LEAD);
    VisibilityRange {
        start_margin: near - end * FADE..near,
        end_margin: f32::MAX..f32::MAX,
        use_aabb: false,
    }
}

/// How far past a range a child stays spawned: a range is measured from the instance's origin and
/// the classes from its group's reference point, at most the reference's offset apart, and the
/// classes follow the camera only once it has moved a step or [`LOD_TOLERANCE`] of its distance.
fn spawn_margin(prototype: usize, scale: f32, distance: f32) -> f32 {
    PROTOTYPES[prototype].lod.reference.length() * scale + LOD_STEP + distance * LOD_TOLERANCE
}

/// The distances from the group's reference point at which an instance at `scale` drops its
/// model, and starts its impostor: past the ends of their ranges by [`spawn_margin`].
fn spawn_bounds(prototype: usize, scale: f32) -> (f32, f32) {
    let model = model_range(prototype, scale).end_margin.end;
    let impostor = impostor_range(prototype, scale).start_margin.start;
    (
        model + spawn_margin(prototype, scale, model),
        impostor - spawn_margin(prototype, scale, impostor),
    )
}

/// The farthest from the camera, horizontally, that the origin of a prototype's instance can be
/// while it draws anything: its largest scale's farthest class, or the end of its model's spawn,
/// past its reference point's offset and the classes' lag. Its instances further out never draw,
/// so they need not be listed.
pub(crate) fn draw_reach(prototype: usize, impostors: bool) -> f32 {
    let prototype_ = &PROTOTYPES[prototype];
    let scale = prototype_.scale_y.1;
    let height = impostor_height(prototype)
        .filter(|_| impostors)
        .unwrap_or(prototype_.lod.mesh);
    let far = (switch_distance(prototype, height) * scale).max(spawn_bounds(prototype, scale).0);
    // the reference point stands off the origin by the instance's scale on each axis
    let offset = prototype_.lod.reference.length() * scale.max(prototype_.scale_xz.1);
    far + offset + LOD_STEP + far * LOD_TOLERANCE
}

/// What an instance `distance` metres from the camera draws, its group covering `screen_height`
/// of the view: its class, with the model kept and the impostor started early enough that both
/// are spawned wherever their ranges dither.
pub(crate) fn lod_at(
    prototype: usize,
    scale: f32,
    distance: f32,
    screen_height: f32,
    impostors: bool,
) -> Lod {
    let class = lod_for(prototype, screen_height);
    let has_impostor = impostors && impostor_height(prototype).is_some();
    let (drop_model, start_impostor) = spawn_bounds(prototype, scale);
    let model = class == Lod::Mesh || distance < drop_model;
    let impostor = has_impostor
        && (class == Lod::Impostor || (class == Lod::Mesh && distance >= start_impostor));
    match (model, impostor) {
        (true, true) => Lod::Both,
        (true, false) => Lod::Mesh,
        (false, true) => Lod::Impostor,
        (false, false) => Lod::Culled,
    }
}

/// The screen height below which a prototype's impostor is culled: its group's, or the floor.
/// None for a prototype without an impostor.
pub(crate) fn impostor_height(prototype: usize) -> Option<f32> {
    PROTOTYPES[prototype]
        .lod
        .impostor
        .map(|height| height.max(IMPOSTOR_FLOOR))
}

/// The class of a prototype's instance that covers `screen_height` of the view.
pub(crate) fn lod_for(prototype: usize, screen_height: f32) -> Lod {
    if screen_height >= PROTOTYPES[prototype].lod.mesh {
        Lod::Mesh
    } else if impostor_height(prototype).is_some_and(|impostor| screen_height >= impostor) {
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
pub(crate) fn screen_height(prototype: usize, scale: f32, distance: f32) -> f32 {
    let size = PROTOTYPES[prototype].lod.size * scale;
    size * 0.5 / (distance.max(1e-3) * (REFERENCE_FOV * 0.5).tan()) * LOD_BIAS
}

/// The distance at which a prototype at scale 1 covers `height` of the view.
pub(crate) fn switch_distance(prototype: usize, height: f32) -> f32 {
    PROTOTYPES[prototype].lod.size * 0.5 * LOD_BIAS / (height * (REFERENCE_FOV * 0.5).tan())
}

/// The impostor scale nearest to `scale`.
pub(crate) fn impostor_scale_step(prototype: usize, scale: f32) -> usize {
    let (low, high) = PROTOTYPES[prototype].scale_y;
    let last = (IMPOSTOR_SCALES - 1) as f32;
    ((scale - low) / (high - low) * last)
        .round()
        .clamp(0.0, last) as usize
}

pub(crate) fn impostor_step_scale(prototype: usize, step: usize) -> f32 {
    let (low, high) = PROTOTYPES[prototype].scale_y;
    low + (high - low) * step as f32 / (IMPOSTOR_SCALES - 1) as f32
}

/// The impostor of an instance at `scale`: its scale step, and the transform under the instance
/// that turns its box ([`impostor_box`]) into the model's bounds at the step's scale. The box
/// stays at the instance's origin, where the model's meshes stand, so that the impostor's range is
/// measured from the same point as the model's.
pub(crate) fn impostor_transform(prototype: usize, scale: f32) -> (usize, Transform) {
    let step = impostor_scale_step(prototype, scale);
    let relative = impostor_step_scale(prototype, step) / scale;
    (
        step,
        Transform::from_scale(PROTOTYPES[prototype].size() * relative),
    )
}

/// The centre of a prototype's bounds under [`impostor_transform`]: where its box stands, and
/// where its impostor's material centres the baked views.
pub(crate) fn impostor_centre(prototype: usize) -> Vec3 {
    let prototype = &PROTOTYPES[prototype];
    prototype.centre() / prototype.size()
}

/// The box a prototype's impostor draws on, under [`impostor_transform`]: a unit cube about
/// [`impostor_centre`].
pub(crate) fn impostor_box(prototype: usize) -> Mesh {
    let mut mesh = Mesh::from(Cuboid::from_length(1.0)).translated_by(impostor_centre(prototype));
    // the engine's bevy works out a mesh's bounds as its positions are inserted, not as they are
    // moved in place: put them in again, or the box would be culled as if it stood about the
    // instance's origin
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

/// What impostors draw with: per prototype its box, and one material per scale step (none for a
/// prototype without an impostor).
#[derive(Resource, Default)]
pub(crate) struct ImpostorDraw {
    pub boxes: [Handle<Mesh>; 8],
    pub materials: [Vec<Handle<TreeImpostor>>; 8],
}

/// The range a model's meshes show over, on the model's root: `dress_trees` hands it to each
/// mesh as the scene spawns it.
#[derive(Component, Clone)]
pub(crate) struct ModelRange(pub VisibilityRange);

/// An instance of the layout in range on empty land.
struct Instance {
    parcel: IVec2,
    index: u32,
    prototype: usize,
    /// On the terrain as it was when the instance was listed or last started to draw, and kept on
    /// it while it draws.
    transform: Transform,
    lod: Lod,
    entity: Option<Entity>,
    /// The children it draws, kept when its class changes to one that still draws them.
    model: Option<Entity>,
    impostor: Option<Entity>,
}

/// Parcels along a side of the square of land whose instances are worked out together.
const CELL_PARCELS: i32 = 8;

/// The instances of a square of land, and how far the camera may move from where they were last
/// worked out before one of them could change class (none: at the next pass).
#[derive(Default)]
struct Cell {
    instances: Vec<Instance>,
    checked: Option<(Vec3, f32)>,
}

/// The instances in range, whatever they draw, by square of land.
#[derive(Resource, Default)]
pub(crate) struct TreeInstances {
    cells: HashMap<IVec2, Cell>,
    /// Something changed that the classes have not followed yet.
    changed: bool,
    /// Passes over the cells so far.
    passes: u64,
}

impl TreeInstances {
    fn instances(&self) -> impl Iterator<Item = &Instance> {
        self.cells.values().flat_map(|cell| &cell.instances)
    }

    /// Instances per class: mesh, impostor, culled.
    /// An instance drawing both counts as each.
    pub(crate) fn counts(&self) -> [usize; 3] {
        let mut counts = [0; 3];
        for instance in self.instances() {
            match instance.lod {
                Lod::Mesh => counts[0] += 1,
                Lod::Impostor => counts[1] += 1,
                Lod::Culled => counts[2] += 1,
                Lod::Both => {
                    counts[0] += 1;
                    counts[1] += 1;
                }
            }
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

    /// The instances listed, whatever they draw.
    #[cfg(test)]
    pub(crate) fn listed(&self) -> usize {
        self.instances().count()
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
            if instance.lod == Lod::Both {
                models.insert(instance.prototype);
            }
            match instance.lod {
                Lod::Mesh => {
                    models.insert(instance.prototype);
                }
                Lod::Impostor | Lod::Both => {
                    impostors += 1;
                    let scale = instance.transform.scale.y;
                    materials.insert((
                        instance.prototype,
                        impostor_scale_step(instance.prototype, scale),
                    ));
                }
                Lod::Culled => {}
            }
        }
        let model_batches = models
            .iter()
            .map(|prototype| PROTOTYPES[*prototype].surfaces.len())
            .sum();
        (model_batches, materials.len(), impostors)
    }

    /// Keep the instances `keep` names by parcel and index, drop the others with their entities,
    /// and add the rest of `keep` as culled instances, on the terrain. `keep` is left empty, with
    /// its storage, for the next list.
    pub(crate) fn replace(
        &mut self,
        commands: &mut Commands,
        surface: &TerrainSurface,
        keep: &mut HashMap<(IVec2, u32), TreeInstance>,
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
        for ((parcel, index), placed) in keep.drain() {
            let cell = self
                .cells
                .entry(parcel.div_euclid(IVec2::splat(CELL_PARCELS)))
                .or_default();
            cell.instances.push(Instance {
                parcel,
                index,
                prototype: usize::from(placed.prototype),
                transform: placed.transform(parcel, |x, z| surface.height(x, -z)),
                lod: Lod::Culled,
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

/// How far past a switch, as a share of its distance, an instance may be before it switches:
/// a far instance is worked out again only once the camera has moved this share of its
/// distance, or as far as its nearest switch.
pub(crate) const LOD_TOLERANCE: f32 = 0.01;

#[derive(Default)]
pub(crate) struct LodState {
    camera: Option<Vec3>,
    enabled: bool,
}

/// Work out the classes of the instances whose class may have changed, when something they
/// depend on has changed, and change what those whose class changed draw. At most `SPAWN_BUDGET`
/// instances that drew nothing start to draw in one pass, the nearest to the camera first; the
/// others wait for the next frame's pass.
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

    // the distances at which each prototype at scale 1 leaves its model, and draws nothing
    let switch = switch_distance;
    let switches: [(f32, f32); 8] = std::array::from_fn(|prototype| {
        let mesh = switch(prototype, PROTOTYPES[prototype].lod.mesh);
        let far = match impostor_height(prototype) {
            Some(impostor) if enabled.0 => switch(prototype, impostor),
            _ => mesh,
        };
        (mesh, far)
    });

    // instances that drew nothing and now draw: their horizontal distance, cell, index and class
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
            let (mesh, far) = switches[instance.prototype];
            let (drop_model, start_impostor) = spawn_bounds(instance.prototype, scale);
            let nearest = [mesh * scale, far * scale, drop_model, start_impostor]
                .into_iter()
                .map(|bound| (distance - bound).abs())
                .fold(f32::INFINITY, f32::min);
            slack = slack.min(nearest.max(distance * LOD_TOLERANCE));
            let height = screen_height(instance.prototype, scale, distance);
            let lod = lod_at(instance.prototype, scale, distance, height, enabled.0);
            if lod == instance.lod {
                continue;
            }
            if instance.entity.is_none() && lod != Lod::Culled {
                let horizontal = instance.transform.translation.xz().distance(position.xz());
                spawns.push((horizontal, *key, index, lod));
                continue;
            }
            instance.lod = lod;
            switch_lod(&mut commands, instance, &draw, &assets, &surface);
        }
        // whatever the slack, the camera moves a step before anything is worked out again
        cell.checked = Some((position, slack.max(LOD_STEP)));
    }

    spawns.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let later = spawns.split_off(spawns.len().min(SPAWN_BUDGET));
    for (_, key, index, lod) in spawns {
        let instance = &mut cells.get_mut(&key).unwrap().instances[index];
        instance.lod = lod;
        switch_lod(&mut commands, instance, &draw, &assets, &surface);
    }
    // cells with instances still to draw are worked out again in the next frame
    for (_, key, _, _) in &later {
        cells.get_mut(key).unwrap().checked = None;
    }
    *changed = !later.is_empty();
}

/// Change what an instance draws to its class.
fn switch_lod(
    commands: &mut Commands,
    instance: &mut Instance,
    draw: &ImpostorDraw,
    assets: &LandscapeTreeAssets,
    surface: &TerrainSurface,
) {
    let prototype = &PROTOTYPES[instance.prototype];
    let entity = match (instance.entity, instance.lod) {
        (Some(entity), Lod::Culled) => {
            commands.entity(entity).despawn();
            instance.entity = None;
            instance.model = None;
            instance.impostor = None;
            return;
        }
        (None, Lod::Culled) => return,
        (Some(entity), _) => entity,
        (None, _) => {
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
    // a child that the new class still draws stays: a model spawned again would vanish for the
    // frames its scene takes to load
    let draws_model = matches!(instance.lod, Lod::Mesh | Lod::Both);
    match (instance.model, draws_model) {
        (Some(model), false) => {
            commands.entity(model).despawn();
            instance.model = None;
        }
        (None, true) => {
            let scale = instance.transform.scale.y;
            let model = commands.spawn((
                ChildOf(entity),
                SceneRoot(assets.scenes[instance.prototype].clone()),
                ModelRange(model_range(instance.prototype, scale)),
            ));
            instance.model = Some(model.id());
        }
        _ => {}
    }
    let draws_impostor = matches!(instance.lod, Lod::Impostor | Lod::Both);
    match (instance.impostor, draws_impostor) {
        (Some(impostor), false) => {
            commands.entity(impostor).despawn();
            instance.impostor = None;
        }
        (None, true) => {
            let scale = instance.transform.scale.y;
            let (step, transform) = impostor_transform(instance.prototype, scale);
            let material = draw.materials[instance.prototype]
                .get(step)
                .cloned()
                .unwrap_or_default();
            // boimp's impostor shader has no shadow pass; the impostor receives the sun's
            // shadows (`landscape_tree_impostor.wgsl`)
            let impostor = commands.spawn((
                ChildOf(entity),
                Mesh3d(draw.boxes[instance.prototype].clone()),
                MeshMaterial3d(material),
                transform,
                impostor_range(instance.prototype, scale),
                NotShadowCaster,
            ));
            instance.impostor = Some(impostor.id());
        }
        _ => {}
    }
}
