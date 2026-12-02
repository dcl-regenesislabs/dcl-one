//! Trees, bushes and stones, each instance where the baked layout (`layout`) places it.
//!
//! Only empty parcels carry them, as the realm's resolved pointers say: a parcel that is unknown,
//! occupied or outside the terrain counts as occupied, and an instance whose footprint reaches
//! such a parcel is hidden.
//! They stand within the Landscape Distance of the player, on the terrain, and draw their model,
//! their baked impostor or nothing by their size on screen (`lod`).

use bevy::{
    asset::{embedded_asset, embedded_path, RenderAssetUsages},
    ecs::system::SystemParam,
    gltf::GltfAssetLabel,
    platform::collections::HashMap,
    prelude::*,
    render::{
        mesh::MeshAabb,
        primitives::Aabb,
        render_resource::{ShaderRef, TextureFormat},
        view::VisibilitySystems,
    },
};
use bevy_console::ConsoleCommand;
use common::{
    partition::PARCEL_SIZE,
    sets::RealmLifecycle,
    structs::{LandscapeDistance, PrimaryUser},
    terrain::Occupancy,
};
use console::DoAddConsoleCommand;
use scene_runner::{initialize_scene::ScenePointers, vec3_to_parcel};
use serde_json::json;

use crate::{
    mips::{add_mips, TexelKind},
    terrain::{TerrainSet, TerrainSurface},
};
use impostor::{atlas_files, atlas_settings, tree_impostor_plugin, TreeImpostor};
use layout::{
    hidden_by_occupancy, TreeLayout, TreeLayoutLoader, TreeLayouts, GENESIS_LABEL, WORLDS_LABEL,
};
use lod::{impostor_box, update_lods, ImpostorDraw, ImpostorsEnabled, ModelRange, TreeInstances};
use material::{
    stone_material, surface_material, StoneMaterial, Surface, SurfaceMaterial, TreeMaterial,
    TreeSway, ALL_SURFACES,
};
use prototypes::PROTOTYPES;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod bake;
pub(crate) mod impostor;
pub(crate) mod layout;
pub(crate) mod lod;
pub(crate) mod material;
pub(crate) mod prototypes;

const ASSET_DIR: &str = "embedded://landscape/trees";
const IMPOSTOR_DIR: &str = "embedded://landscape/impostors";
/// Both realms' tree layouts (`layout`).
const LAYOUT: &str = "embedded://landscape/layout/landscape.trees";

pub(crate) struct LandscapeTreesPlugin;

impl Plugin for LandscapeTreesPlugin {
    fn build(&self, app: &mut App) {
        embed_shaders(app);
        app.init_asset::<TreeLayout>()
            .init_asset::<TreeLayouts>()
            .init_asset_loader::<TreeLayoutLoader>()
            .add_plugins((
                MaterialPlugin::<TreeMaterial>::default(),
                MaterialPlugin::<StoneMaterial>::default(),
                tree_impostor_plugin(),
            ))
            .init_resource::<TreeWind>()
            .add_console_command::<TreeWindCommand, _>(tree_wind_command)
            .add_systems(Startup, setup)
            .add_systems(Update, (add_texture_mips, apply_tree_wind))
            .add_systems(
                PostUpdate,
                dress_trees.before(VisibilitySystems::CalculateBounds),
            );
        #[cfg(not(target_arch = "wasm32"))]
        {
            let preview = app
                .world()
                .get_resource::<common::structs::PreviewMode>()
                .is_some_and(|preview| preview.is_preview);
            if !preview {
                bake::add_bake_command(app);
            }
        }
        add_spawn_systems(app);
    }
}

/// Spawning and dropping the trees, after the realm has resolved this frame's pointers, so a
/// parcel resolved empty has its trees in that frame. Ordering the terrain itself after the realm
/// would close a cycle through the collider update, so a tree spawned here gets its colliders in
/// the next frame's collider update.
pub(crate) fn add_spawn_systems(app: &mut App) {
    app.init_resource::<TreeInstances>()
        .init_resource::<ImpostorsEnabled>()
        .init_resource::<ImpostorDraw>()
        .add_systems(
            PostUpdate,
            (update_trees, update_lods)
                .chain()
                .after(TerrainSet)
                .after(RealmLifecycle),
        );
}

/// The farthest the wind moves a vertex, in metres: the sway at full force (a crest of the wave
/// plus the noise's largest turbulence) along the wind with its fifth upwards, and the flutter
/// along a direction of up to unit size on each axis.
fn wind_reach(wind: &material::Wind) -> f32 {
    // three octaves of noise in 0..1 at amplitudes 0.5, 0.25 and 0.125
    const MAX_FBM: f32 = 0.875;
    let force = (1.0 + MAX_FBM * wind.turbulence) * wind.strength;
    force * (1.0f32 + 0.2 * 0.2).sqrt() + 3.0f32.sqrt() * wind.flutter_strength
}

/// The bounds padding, in mesh units, that keeps a swaying mesh inside its bounds at the smallest
/// scale any prototype is drawn at; 0 for a still surface.
pub(crate) fn wind_padding(wind: Option<&material::Wind>) -> f32 {
    let smallest = PROTOTYPES
        .iter()
        .map(|prototype| prototype.scale_xz.0.min(prototype.scale_y.0))
        .fold(f32::INFINITY, f32::min);
    wind.map_or(0.0, |wind| wind_reach(wind) / smallest)
}

fn embed_shaders(app: &mut App) {
    embedded_asset!(app, "landscape_tree.wgsl");
    embedded_asset!(app, "soft_shadows.wgsl");
    embedded_asset!(app, "landscape_tree_bake.wgsl");
    embedded_asset!(app, "landscape_tree_impostor.wgsl");
}

/// The fragment stage the impostors draw with.
pub(crate) fn tree_impostor_shader() -> ShaderRef {
    ShaderRef::Path(
        format!(
            "embedded://{}",
            embedded_path!("landscape_tree_impostor.wgsl").display()
        )
        .into(),
    )
}

/// A surface's fragment stage while it is baked into an impostor.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn tree_bake_shader() -> ShaderRef {
    ShaderRef::Path(
        format!(
            "embedded://{}",
            embedded_path!("landscape_tree_bake.wgsl").display()
        )
        .into(),
    )
}

pub(crate) fn tree_vertex_shader() -> ShaderRef {
    ShaderRef::Path(
        format!(
            "embedded://{}",
            embedded_path!("landscape_tree.wgsl").display()
        )
        .into(),
    )
}

pub(crate) fn soft_shadows_fragment() -> ShaderRef {
    ShaderRef::Path(
        format!(
            "embedded://{}",
            embedded_path!("soft_shadows.wgsl").display()
        )
        .into(),
    )
}

/// A drawn instance of the layout. Tests name it by its parcel and its index among the parcel's
/// instances.
#[derive(Component)]
pub(crate) struct Tree {
    #[cfg(test)]
    pub parcel: IVec2,
    #[cfg(test)]
    pub index: u32,
}

#[derive(Resource)]
pub(crate) struct LandscapeTreeAssets {
    pub genesis: Handle<TreeLayout>,
    pub worlds: Handle<TreeLayout>,
    /// By prototype.
    pub scenes: [Handle<Scene>; 8],
    /// By prototype, the model's first mesh: the stones collide with it.
    pub meshes: [Handle<Mesh>; 8],
}

/// The surfaces' materials, the models' own materials they replace, and the textures they use.
#[derive(Resource)]
struct TreeMaterials {
    /// By `Surface`.
    surfaces: Vec<SurfaceMaterial>,
    by_model_material: HashMap<AssetId<StandardMaterial>, (Surface, SurfaceMaterial)>,
    /// Held so the models' materials keep the ids `by_model_material` knows them by.
    _model_materials: Vec<Handle<StandardMaterial>>,
    textures: Vec<Handle<Image>>,
}

/// Parcels to scan either side of the player's parcel for instances within `distance_m`.
pub(crate) fn tree_radius_parcels(distance_m: f32) -> i32 {
    (distance_m / PARCEL_SIZE).floor() as i32 + 1
}

fn setup(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut materials: ResMut<Assets<TreeMaterial>>,
    mut stone_materials: ResMut<Assets<StoneMaterial>>,
    wind: Res<TreeWind>,
    (mut meshes, mut impostor_materials): (ResMut<Assets<Mesh>>, ResMut<Assets<TreeImpostor>>),
) {
    let mut textures = Vec::new();
    let surfaces: Vec<_> = ALL_SURFACES
        .iter()
        .map(|surface| {
            let spec = surface.spec();
            if let Some(stone) = &spec.stone {
                let (material, loading) = stone_material(spec, stone, &asset_server);
                textures.extend(loading);
                SurfaceMaterial::Stone(stone_materials.add(material))
            } else {
                let (material, loading) = surface_material(spec, &asset_server, wind.0);
                textures.extend(loading);
                SurfaceMaterial::Tree(materials.add(material))
            }
        })
        .collect();
    let mut by_model_material = HashMap::new();
    let mut model_materials = Vec::new();
    let model_meshes = std::array::from_fn(|index| {
        let path = format!("{ASSET_DIR}/{}.glb", PROTOTYPES[index].asset);
        asset_server.load(
            GltfAssetLabel::Primitive {
                mesh: 0,
                primitive: 0,
            }
            .from_asset(path),
        )
    });
    let scenes = std::array::from_fn(|index| {
        let prototype = &PROTOTYPES[index];
        let path = format!("{ASSET_DIR}/{}.glb", prototype.asset);
        for (slot, surface) in prototype.surfaces.iter().enumerate() {
            let model_material: Handle<StandardMaterial> = asset_server.load(
                GltfAssetLabel::Material {
                    index: slot,
                    is_scale_inverted: false,
                }
                .from_asset(path.clone()),
            );
            by_model_material.insert(
                model_material.id(),
                (*surface, surfaces[*surface as usize].clone()),
            );
            model_materials.push(model_material);
        }
        asset_server.load(GltfAssetLabel::Scene(0).from_asset(path))
    });
    let mut atlases = Vec::new();
    let impostors = std::array::from_fn(|index| {
        let prototype = &PROTOTYPES[index];
        prototype.lod.impostor.map(|_| {
            let [colour, normal_depth] = atlas_files(prototype.asset);
            let colour: Handle<Image> = asset_server
                .load_with_settings(format!("{IMPOSTOR_DIR}/{colour}"), atlas_settings(true));
            let normal_depth: Handle<Image> = asset_server.load_with_settings(
                format!("{IMPOSTOR_DIR}/{normal_depth}"),
                atlas_settings(false),
            );
            atlases.extend([colour.clone(), normal_depth.clone()]);
            impostor_materials.add(TreeImpostor::new(index, colour, normal_depth))
        })
    });
    commands.insert_resource(ImpostorDraw {
        boxes: std::array::from_fn(|index| {
            let impostor = PROTOTYPES[index].lod.impostor;
            impostor.map(|_| meshes.add(impostor_box(index)))
        }),
        materials: impostors,
        atlases,
    });
    commands.insert_resource(LandscapeTreeAssets {
        genesis: asset_server.load(format!("{LAYOUT}#{GENESIS_LABEL}")),
        worlds: asset_server.load(format!("{LAYOUT}#{WORLDS_LABEL}")),
        scenes,
        meshes: model_meshes,
    });
    commands.insert_resource(TreeMaterials {
        surfaces,
        by_model_material,
        _model_materials: model_materials,
        textures,
    });
}

/// The textures and the impostors' atlases load without mips: give them theirs, then let the
/// main world drop its copy. An atlas's colour and normal are premultiplied by coverage, so its
/// texels average as they are stored.
fn add_texture_mips(
    mut events: EventReader<AssetEvent<Image>>,
    mut images: ResMut<Assets<Image>>,
    materials: Res<TreeMaterials>,
    impostors: Res<ImpostorDraw>,
) {
    for event in events.read() {
        let AssetEvent::LoadedWithDependencies { id } = event else {
            continue;
        };
        let textures = materials.textures.iter().chain(&impostors.atlases);
        if !textures.into_iter().any(|texture| texture.id() == *id) {
            continue;
        }
        if let Some(image) = images.get_mut(*id) {
            let kind = match image.texture_descriptor.format {
                TextureFormat::Rgba8UnormSrgb => TexelKind::Colour,
                _ => TexelKind::Data,
            };
            if !add_mips(image, kind) {
                warn!("landscape tree texture {id} is not plain RGBA8; drawn without mips");
            }
            image.asset_usage = RenderAssetUsages::RENDER_WORLD;
        }
    }
}

/// A model mesh as the scene spawns it.
type ModelMesh = (
    Entity,
    &'static MeshMaterial3d<StandardMaterial>,
    &'static Mesh3d,
);

/// The models carry placeholder materials; swap in the surfaces' as their meshes spawn, hand each
/// mesh the range of distances its model shows over (`lod`), and pad a swaying mesh's bounds by
/// the wind's reach so it is not culled while it leans out of them. The padded bounds are worked
/// out once per mesh, not once per spawned instance.
fn dress_trees(
    mut commands: Commands,
    materials: Res<TreeMaterials>,
    meshes: Res<Assets<Mesh>>,
    added: Query<ModelMesh, Added<MeshMaterial3d<StandardMaterial>>>,
    (parents, ranges): (Query<&ChildOf>, Query<&ModelRange>),
    mut padded: Local<HashMap<(AssetId<Mesh>, Surface), Aabb>>,
) {
    for (entity, material, mesh) in &added {
        let Some((surface, surface_material)) = materials.by_model_material.get(&material.id())
        else {
            continue;
        };
        let range = parents
            .iter_ancestors(entity)
            .find_map(|ancestor| ranges.get(ancestor).ok());
        let mut entity = commands.entity(entity);
        if let Some(range) = range {
            entity.insert(range.0.clone());
        }
        entity.remove::<MeshMaterial3d<StandardMaterial>>();
        match surface_material {
            SurfaceMaterial::Tree(handle) => entity.insert(MeshMaterial3d(handle.clone())),
            SurfaceMaterial::Stone(handle) => entity.insert(MeshMaterial3d(handle.clone())),
        };
        let padding = wind_padding(surface.spec().wind.as_ref());
        if padding > 0.0 {
            let key = (mesh.0.id(), *surface);
            let aabb = padded.get(&key).copied().or_else(|| {
                let mut aabb = meshes.get(mesh)?.compute_aabb()?;
                aabb.half_extents += Vec3A::splat(padding);
                padded.insert(key, aabb);
                Some(aabb)
            });
            if let Some(aabb) = aabb {
                entity.insert(aabb);
            }
        }
    }
}

/// Whether the trees, bushes, grass, flowers and reeds sway. Still, they stand in their rest pose,
/// so two frames of them agree whenever they were taken (the end-to-end suite's visual references
/// need that).
#[derive(Resource)]
pub(crate) struct TreeWind(pub(crate) bool);

impl Default for TreeWind {
    fn default() -> Self {
        Self(true)
    }
}

/// Read or set whether the landscape's trees, bushes, grass, flowers and reeds sway in the wind.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/tree_wind")]
struct TreeWindCommand {
    enabled: Option<bool>,
}

fn tree_wind_command(mut cmd: ConsoleCommand<TreeWindCommand>, mut wind: ResMut<TreeWind>) {
    let Some(Ok(args)) = cmd.take() else { return };
    if let Some(enabled) = args.enabled {
        wind.0 = enabled;
    }
    cmd.reply_ok(json!({ "enabled": wind.0 }).to_string());
}

/// The wind in the surfaces' materials: their own, or none.
fn apply_tree_wind(
    wind: Res<TreeWind>,
    materials: Res<TreeMaterials>,
    mut assets: ResMut<Assets<TreeMaterial>>,
) {
    if !wind.is_changed() {
        return;
    }
    for (surface, material) in ALL_SURFACES.iter().zip(&materials.surfaces) {
        let SurfaceMaterial::Tree(handle) = material else {
            continue;
        };
        if let Some(material) = assets.get_mut(handle) {
            material.extension = TreeSway::new(surface.spec().wind.as_ref(), wind.0);
        }
    }
}

#[derive(SystemParam)]
struct Landscape<'w> {
    surface: Res<'w, TerrainSurface>,
    pointers: Res<'w, ScenePointers>,
    distance: Res<'w, LandscapeDistance>,
    assets: Res<'w, LandscapeTreeAssets>,
    layouts: Res<'w, Assets<TreeLayout>>,
}

/// The most instances that start to draw in one frame (`lod::update_lods`). Filling the Landscape
/// Distance at start or after a teleport spreads over frames, nearest first, instead of stalling
/// one; a parcel resolving empty once that is done spawns its few instances in the frame it
/// resolves.
pub(crate) const SPAWN_BUDGET: usize = 200;

#[derive(Default)]
struct TreeState {
    centre: Option<IVec2>,
    world: Option<bool>,
    /// The pointers' generation the trees last followed: change detection on the resource fires
    /// whenever anything takes it mutably, which some systems do every frame.
    generation: Option<u64>,
    /// Something changed that the trees have not followed yet.
    pending: bool,
}

/// An instance: its parcel and its index among the parcel's instances.
type Key = (IVec2, u32);

/// The layout's instances within `distance` metres of `player` (horizontally), with their
/// prototype and their transform at height 0. `empty` says which parcels are confirmed empty
/// landscape; any other parcel counts as occupied and hides an instance that reaches it.
fn desired_trees(
    layout: &TreeLayout,
    player: Vec3,
    distance: f32,
    empty: impl Fn(IVec2) -> bool,
) -> HashMap<Key, (usize, Transform)> {
    let centre = vec3_to_parcel(player);
    let radius = tree_radius_parcels(distance);
    let (min, max_excl) = layout.bounds();
    let from = (centre - radius).max(min);
    let to = (centre + radius + 1).min(max_excl);
    let mut desired = HashMap::new();
    for y in from.y..to.y {
        for x in from.x..to.x {
            let parcel = IVec2::new(x, y);
            if !empty(parcel) {
                continue;
            }
            for (index, instance) in layout.instances(parcel).iter().enumerate() {
                let transform = instance.transform(parcel, |_, _| 0.0);
                let position = transform.translation.xz();
                if position.distance(player.xz()) > distance {
                    continue;
                }
                let prototype = usize::from(instance.prototype);
                let reach = PROTOTYPES[prototype].radius * transform.scale.x;
                if hidden_by_occupancy(position, reach, |parcel| !empty(parcel)) {
                    continue;
                }
                desired.insert((parcel, index as u32), (prototype, transform));
            }
        }
    }
    desired
}

/// Keep the layout's instances in range of the player, and the drawn ones on the terrain. What
/// each draws, if anything, `update_lods` decides after.
fn update_trees(
    mut commands: Commands,
    landscape: Landscape,
    player: Query<&GlobalTransform, With<PrimaryUser>>,
    mut trees: Query<&mut Transform, With<Tree>>,
    mut instances: ResMut<TreeInstances>,
    mut state: Local<TreeState>,
) {
    let Ok(player) = player.single() else {
        return;
    };
    let position = player.translation();
    if !position.is_finite() {
        return;
    }
    let Landscape {
        surface,
        pointers,
        distance,
        assets,
        layouts,
    } = landscape;
    let centre = vec3_to_parcel(position);
    let world = pointers.terrain().is_world();
    let changes = surface.changes();

    state.pending |= state.centre != Some(centre)
        || state.world != Some(world)
        || state.generation != Some(pointers.generation())
        || distance.is_changed()
        || changes.relayout
        || changes.targets.is_some();
    state.generation = Some(pointers.generation());
    let layout = layouts.get(if world {
        &assets.worlds
    } else {
        &assets.genesis
    });
    // a realm of the other kind: the old layout's trees go at once, whether or not the new
    // layout has loaded
    if state.world != Some(world) {
        instances.clear(&mut commands);
        state.world = Some(world);
    }
    if let (true, Some(layout)) = (state.pending, layout) {
        state.centre = Some(centre);
        state.pending = false;
        // unknown parcels stay clear until the realm says they are empty
        let desired = desired_trees(layout, position, distance.0, |parcel| {
            surface.contains(parcel) && pointers.occupancy(parcel) == Occupancy::Empty
        });
        instances.replace(&mut commands, &surface, desired);
    }

    // only the heights move a tree: the layout, the step count and the parcels whose values
    // reach a tree's parcel through bilinear sampling
    if !changes.relayout && !changes.max_steps && changes.targets.is_none() {
        return;
    }
    let resnap = |parcel: IVec2| {
        changes.relayout
            || changes.max_steps
            || changes.targets.is_some_and(|(min, max)| {
                (min - 1).cmple(parcel).all() && (max + 1).cmpge(parcel).all()
            })
    };
    instances.resnap(&surface, resnap, |entity, y| {
        if let Ok(mut transform) = trees.get_mut(entity) {
            transform.translation.y = y;
        }
    });
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod spawn_tests;

#[cfg(test)]
mod impostor_tests;
