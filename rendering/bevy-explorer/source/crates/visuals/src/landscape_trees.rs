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
use boimp::{Imposter, ImposterBakePlugin, ImposterLoaderSettings, ImposterRenderPlugin};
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
use layout::{
    reaches_occupied, TreeInstance, TreeLayout, TreeLayoutLoader, TreeLayouts, GENESIS_LABEL,
    WORLDS_LABEL,
};
use lod::{
    draw_reach, impostor_box, impostor_centre, impostor_step_scale, update_lods, ImpostorDraw,
    ImpostorsEnabled, ModelRange, TreeInstances, IMPOSTOR_SCALES,
};
use material::{
    stone_material, surface_material, ImpostorLight, StoneMaterial, Surface, SurfaceMaterial,
    TreeImpostor, TreeMaterial, TreeSway, ALL_SURFACES,
};
use prototypes::PROTOTYPES;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod bake;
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
        let preview = app
            .world()
            .get_resource::<common::structs::PreviewMode>()
            .is_some_and(|preview| preview.is_preview);
        add_impostor_plugins(app, !preview);
        app.init_asset::<TreeLayout>()
            .init_asset::<TreeLayouts>()
            .init_asset_loader::<TreeLayoutLoader>()
            .add_plugins((
                MaterialPlugin::<TreeMaterial>::default(),
                MaterialPlugin::<StoneMaterial>::default(),
                MaterialPlugin::<TreeImpostor>::default(),
            ))
            .init_resource::<TreeWind>()
            .add_console_command::<TreeWindCommand, _>(tree_wind_command)
            .add_systems(Startup, setup)
            .add_systems(Update, (add_texture_mips, apply_tree_wind, scale_impostors))
            .add_systems(
                PostUpdate,
                dress_trees.before(VisibilitySystems::CalculateBounds),
            );
        add_spawn_systems(app);
    }
}

/// boimp's plugins. Drawing needs its render plugin (its shaders and loader); outside preview
/// mode the scene impostors bake, and their plugin's bake plugin brings the render plugin with
/// it, so it is added here in its place, whichever of the two plugins is built first.
fn add_impostor_plugins(app: &mut App, scenes_bake: bool) {
    let bake = app.is_plugin_added::<ImposterBakePlugin>();
    if scenes_bake && !bake {
        app.add_plugins(ImposterBakePlugin);
    } else if !bake && !app.is_plugin_added::<ImposterRenderPlugin>() {
        app.add_plugins(ImposterRenderPlugin);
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

/// The impostors' fragment stage.
pub(crate) fn impostor_fragment() -> ShaderRef {
    ShaderRef::Path(
        format!(
            "embedded://{}",
            embedded_path!("landscape_tree_impostor.wgsl").display()
        )
        .into(),
    )
}

/// The tree material's fragment stage when it is baked into an impostor.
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
    /// By prototype, for those with an impostor, at scale 1.
    pub impostors: [Option<Handle<Imposter>>; 8],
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

pub(super) fn capture_textures_ready(world: &World, server: &AssetServer) -> bool {
    world
        .get_resource::<TreeMaterials>()
        .is_some_and(|materials| {
            materials
                .textures
                .iter()
                .all(|image| server.is_loaded_with_dependencies(image.id()))
        })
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
    (mut meshes, impostor_materials): (ResMut<Assets<Mesh>>, Res<Assets<TreeImpostor>>),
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
    let impostors = std::array::from_fn(|index| {
        let prototype = &PROTOTYPES[index];
        prototype.lod.impostor.map(|_| {
            asset_server.load_with_settings::<Imposter, ImposterLoaderSettings>(
                format!("{IMPOSTOR_DIR}/{}.boimp", prototype.asset),
                |settings| *settings = impostor_loader_settings(),
            )
        })
    });
    commands.insert_resource(ImpostorDraw {
        boxes: std::array::from_fn(|index| meshes.add(impostor_box(index))),
        materials: std::array::from_fn(|index| {
            if PROTOTYPES[index].lod.impostor.is_some() {
                (0..IMPOSTOR_SCALES)
                    .map(|_| impostor_materials.reserve_handle())
                    .collect()
            } else {
                Vec::new()
            }
        }),
    });
    commands.insert_resource(LandscapeTreeAssets {
        genesis: asset_server.load(format!("{LAYOUT}#{GENESIS_LABEL}")),
        worlds: asset_server.load(format!("{LAYOUT}#{WORLDS_LABEL}")),
        scenes,
        impostors,
        meshes: model_meshes,
    });
    commands.insert_resource(TreeMaterials {
        surfaces,
        by_model_material,
        _model_materials: model_materials,
        textures,
    });
}

/// Impostors drawn with boimp's own material, blended at their edges, with their images kept on
/// the GPU only. Each read blends the four nearest texels: just past its switch an impostor's
/// texel spans about four screen pixels across, which one texel per read draws as a hard square.
pub(crate) fn impostor_loader_settings() -> ImposterLoaderSettings {
    ImposterLoaderSettings {
        multisample: true,
        alpha: 1.0,
        alpha_blend: 0.0,
        multisample_amount: 0.99,
        asset_usages: RenderAssetUsages::RENDER_WORLD,
        ..default()
    }
}

/// An impostor's size and centre live in its material: give each loaded impostor its material at
/// each of its prototype's scale steps, centred in its box.
fn scale_impostors(
    mut events: EventReader<AssetEvent<Imposter>>,
    assets: Option<Res<LandscapeTreeAssets>>,
    draw: Option<Res<ImpostorDraw>>,
    imposters: Res<Assets<Imposter>>,
    mut materials: ResMut<Assets<TreeImpostor>>,
) {
    let (Some(assets), Some(draw)) = (assets, draw) else {
        events.clear();
        return;
    };
    for event in events.read() {
        let AssetEvent::LoadedWithDependencies { id } = event else {
            continue;
        };
        let Some(prototype) = assets
            .impostors
            .iter()
            .position(|handle| handle.as_ref().is_some_and(|handle| handle.id() == *id))
        else {
            continue;
        };
        let Some(base) = imposters.get(*id).cloned() else {
            continue;
        };
        for (step, handle) in draw.materials[prototype].iter().enumerate() {
            let mut scaled = base.clone();
            let scale = scaled.data.center_and_scale.w * impostor_step_scale(prototype, step);
            scaled.data.center_and_scale = impostor_centre(prototype).extend(scale);
            materials.insert(
                handle.id(),
                TreeImpostor {
                    base: scaled,
                    extension: ImpostorLight {},
                },
            );
        }
    }
}

/// The textures load without mips: give them theirs, then let the main world drop its copy.
fn add_texture_mips(
    mut events: EventReader<AssetEvent<Image>>,
    mut images: ResMut<Assets<Image>>,
    materials: Res<TreeMaterials>,
) {
    for event in events.read() {
        let AssetEvent::LoadedWithDependencies { id } = event else {
            continue;
        };
        if !materials.textures.iter().any(|texture| texture.id() == *id) {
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
    impostors: Res<'w, ImpostorsEnabled>,
    assets: Res<'w, LandscapeTreeAssets>,
    layouts: Res<'w, Assets<TreeLayout>>,
}

/// The farthest the camera is taken to stand from the player, horizontally, in metres: the drone
/// view's orbit is about 12 m, and a scene's own camera is taken to stay near the scene the player
/// is in. The classes are measured from the camera, the list from the player, so a camera a scene
/// holds further off sees the farthest instances on the player's side only.
const CAMERA_REACH: f32 = 50.0;

/// How far from the player, horizontally, each prototype's instances are listed: within the
/// Landscape Distance, and no further than the prototype can draw from a camera within
/// [`CAMERA_REACH`] of the player, wherever in their parcel the player has walked since the list
/// was made.
fn listing_distances(distance: f32, impostors: bool) -> [f32; 8] {
    std::array::from_fn(|prototype| {
        let reach = draw_reach(prototype, impostors) + CAMERA_REACH;
        distance.min(reach + PARCEL_SIZE * std::f32::consts::SQRT_2)
    })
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
    listing: Listing,
}

/// An instance: its parcel and its index among the parcel's instances.
type Key = (IVec2, u32);

/// What a list of the instances in range is worked out in, kept from one list to the next so
/// that a parcel crossing allocates nothing.
#[derive(Default)]
struct Listing {
    /// The instances in range; `TreeInstances::replace` empties it.
    desired: HashMap<Key, TreeInstance>,
    parcels: EmptyParcels,
}

/// Which parcels of a rectangle are empty landscape, each asked once.
#[derive(Default)]
struct EmptyParcels {
    min: IVec2,
    size: IVec2,
    /// Row by row from `min`, x first.
    empty: Vec<bool>,
}

impl EmptyParcels {
    /// Ask `empty` about each parcel from `min` to `max_excl`.
    fn fill(&mut self, min: IVec2, max_excl: IVec2, empty: impl Fn(IVec2) -> bool) {
        self.min = min;
        self.size = (max_excl - min).max(IVec2::ZERO);
        self.empty.clear();
        for y in min.y..min.y + self.size.y {
            for x in min.x..min.x + self.size.x {
                self.empty.push(empty(IVec2::new(x, y)));
            }
        }
    }

    /// Whether `parcel` is empty landscape; no parcel outside the rectangle is.
    fn get(&self, parcel: IVec2) -> bool {
        let offset = parcel - self.min;
        offset.cmpge(IVec2::ZERO).all()
            && offset.cmplt(self.size).all()
            && self.empty[(offset.y * self.size.x + offset.x) as usize]
    }
}

/// List in `listing.desired` the layout's instances on empty land near `player`: each within its
/// prototype's distance in `distances` (horizontally, in metres). `empty` says which parcels are
/// confirmed empty landscape; any other parcel counts as occupied and hides an instance that
/// reaches it.
fn desired_trees(
    layout: &TreeLayout,
    player: Vec3,
    distances: [f32; 8],
    empty: impl Fn(IVec2) -> bool,
    listing: &mut Listing,
) {
    let Listing { desired, parcels } = listing;
    desired.clear();
    let centre = vec3_to_parcel(player);
    let radius = tree_radius_parcels(distances.iter().copied().fold(0.0, f32::max));
    let (min, max_excl) = layout.bounds();
    let from = (centre - radius).max(min);
    let to = (centre + radius + 1).min(max_excl);
    // an instance reaches no further than the parcels around its own
    parcels.fill(from - 1, to + 1, empty);
    // parcel coordinates grow north, which is bevy -z
    let player = Vec2::new(player.x, -player.z);
    let squared = distances.map(|distance| distance * distance);
    for y in from.y..to.y {
        for x in from.x..to.x {
            let parcel = IVec2::new(x, y);
            let instances = layout.instances(parcel);
            if instances.is_empty() || !parcels.get(parcel) {
                continue;
            }
            let occupied = |east: i32, north: i32| !parcels.get(parcel + IVec2::new(east, north));
            // most parcels of open land have no occupied parcel around them
            let open = (-1..=1).all(|north| (-1..=1).all(|east| !occupied(east, north)));
            let corner = parcel.as_vec2() * PARCEL_SIZE;
            for (index, instance) in instances.iter().enumerate() {
                let prototype = usize::from(instance.prototype);
                let local = instance.local();
                if (corner + local).distance_squared(player) > squared[prototype] {
                    continue;
                }
                if !open {
                    let reach = PROTOTYPES[prototype].radius * instance.scale_xz();
                    if reaches_occupied(local, reach, occupied) {
                        continue;
                    }
                }
                desired.insert((parcel, index as u32), *instance);
            }
        }
    }
}

/// Keep the layout's instances in range of the player ([`listing_distances`]), and the drawn ones
/// on the terrain. What each draws, if anything, `update_lods` decides after.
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
        impostors,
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
        || impostors.is_changed()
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
        let distances = listing_distances(distance.0, impostors.0);
        let empty = |parcel: IVec2| {
            surface.contains(parcel) && pointers.occupancy(parcel) == Occupancy::Empty
        };
        desired_trees(layout, position, distances, empty, &mut state.listing);
        instances.replace(&mut commands, &surface, &mut state.listing.desired);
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
