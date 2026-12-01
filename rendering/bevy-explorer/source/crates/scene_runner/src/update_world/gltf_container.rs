// TODO
// - gltf collider flags
use std::{
    collections::BTreeMap,
    f32::consts::{PI, TAU},
    hash::{Hash, Hasher},
};

use bevy::{
    animation::AnimationTarget,
    asset::{LoadState, RenderAssetTransferPriority},
    ecs::system::SystemParam,
    gltf::{Gltf, GltfExtras, GltfLoaderSettings},
    pbr::{ExtendedMaterial, NotShadowCaster},
    platform::{
        collections::{HashMap, HashSet},
        time::Instant,
    },
    prelude::*,
    render::{
        mesh::{skinning::SkinnedMesh, Indices, VertexAttributeValues},
        render_asset::RenderAssetUsages,
        view::NoFrustumCulling,
    },
    scene::{scene_spawner_system, InstanceId},
    transform::TransformSystem,
};
use common::{
    anim_last_system,
    structs::{AppConfig, NoRenderApp, PrimaryUser},
    util::{ModifyComponentExt, SceneSpawnerPlus},
};
use rapier3d_f64::prelude::*;

use crate::{
    initialize_scene::SceneEntityDefinitionHandle,
    renderer_context::RendererSceneContext,
    scene_spawn_slice::{
        spawn_timing::{ProcessedModel, SlowestProcessing},
        ProcessingDeadline,
    },
    update_world::{
        lights::LightSource,
        material::{
            dcl_material_from_standard_material, BaseMaterial, PbMaterialComponent,
            ShadowCasterOverride,
        },
        mesh_collider::{ColliderType, CtCollider},
        trigger_area::CtTrigger,
    },
    ContainerEntity, ContainingScene, OutOfWorld, SceneEntity, SceneSets,
};
use dcl_component::{
    proto_components::{
        sdk::components::{
            common::LoadingState, pb_light_source, pb_material, pb_mesh_collider, pb_mesh_renderer,
            ColliderLayer, GltfNodeStateValue, PbGltfContainer, PbGltfContainerLoadingState,
            PbGltfNode, PbGltfNodeModifiers, PbGltfNodeState, PbLightSource, PbMaterial,
            PbMeshCollider, PbMeshRenderer,
        },
        Color3BevyToDcl,
    },
    transform_and_parent::DclTransformAndParent,
    SceneComponentId, SceneEntityId,
};
use dcl_types::interface::{ComponentPosition, CrdtType};
use ipfs::{EntityDefinition, IpfsAssetServer};
use scene_material::{SceneBound, SceneBounds, SceneMaterial};

use super::{
    animation::{Clips, PlaysOnce},
    lights::LightEntity,
    mesh_collider::{MeshCollider, MeshColliderShape},
    transform_and_parent::TransformHelperPub,
    AddCrdtInterfaceExt, ComponentTracker,
};

pub struct GltfDefinitionPlugin;

#[derive(SystemSet, Debug, PartialEq, Eq, Hash, Clone)]
pub struct GltfLinkSet;

#[derive(Component, Debug)]
pub struct GltfDefinition(PbGltfContainer);

impl From<PbGltfContainer> for GltfDefinition {
    fn from(value: PbGltfContainer) -> Self {
        Self(value)
    }
}

impl GltfDefinition {
    /// The model's file, as the scene names it.
    pub fn src(&self) -> &str {
        &self.0.src
    }
}

/// The mesh/skin/material/animation names a scene sees in `GltfContainerLoadingState`.
///
/// Extracted once per glTF, after which `Gltf::source` is dropped: bevy retains the whole
/// parsed document *and* the GLB binary blob there for the asset's lifetime, and these four
/// lists were the only thing we ever read from it (24MB on cleantheclub, 57MB on flagtag,
/// measured headless). Cached rather than re-read because a second container sharing the
/// same glTF arrives after the source is gone.
#[derive(Clone, Default)]
pub struct GltfNames {
    pub meshes: Vec<String>,
    pub skins: Vec<String>,
    pub materials: Vec<String>,
    pub animations: Vec<String>,
}

impl GltfNames {
    /// Empty when the source is already absent — callers get the same shape either way.
    fn extract(gltf: &Gltf) -> Self {
        let Some(src) = gltf.source.as_ref() else {
            return Self::default();
        };
        let named = |name: Option<&str>, prefix: &str, ix: usize| {
            name.map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("{prefix}{ix}"))
        };
        Self {
            meshes: src
                .meshes()
                .enumerate()
                .map(|(ix, m)| named(m.name(), "Mesh", ix))
                .collect(),
            skins: src
                .skins()
                .enumerate()
                .map(|(ix, s)| named(s.name(), "Skin", ix))
                .collect(),
            materials: src
                .materials()
                .enumerate()
                .map(|(ix, m)| named(m.name(), "Material", ix))
                .collect(),
            animations: src
                .animations()
                .enumerate()
                .map(|(ix, a)| named(a.name(), "Animation", ix))
                .collect(),
        }
    }
}

/// Adds a model's clips to its graph: the first one, which plays while the model has no
/// Animator, and each one under the name an Animator plays it by. `names` are the names the
/// scene is told, one for each animation: an animation that has none in the file is played by
/// that one.
fn clip_table(
    graph: &mut AnimationGraph,
    animations: &[Handle<AnimationClip>],
    named_animations: &HashMap<Box<str>, Handle<AnimationClip>>,
    names: &[String],
    duration: impl Fn(&Handle<AnimationClip>) -> f32,
) -> Clips {
    let default = animations
        .first()
        .cloned()
        .map(|clip| graph.add_clip(clip, 1.0, graph.root));
    let mut named: HashMap<String, (AnimationNodeIndex, f32)> = named_animations
        .iter()
        .map(|(name, clip)| {
            let node = graph.add_clip(clip.clone(), 1.0, graph.root);
            (name.to_string(), (node, duration(clip)))
        })
        .collect();
    // a name from the file keeps its animation
    for (clip, name) in animations.iter().zip(names) {
        named.entry(name.clone()).or_insert_with(|| {
            let node = graph.add_clip(clip.clone(), 1.0, graph.root);
            (node, duration(clip))
        });
    }
    Clips { default, named }
}

#[derive(Resource, Default)]
pub struct GltfNameCache(HashMap<AssetId<Gltf>, GltfNames>);

/// Removes from the name cache and the shared models an asset that is gone or was read again.
/// A `Modified` asset without a `source` had its source dropped, not a reload, and stays.
fn maintain_gltf_caches(
    mut events: EventReader<AssetEvent<Gltf>>,
    mut cache: ResMut<GltfNameCache>,
    mut shared: ResMut<SharedGltfs>,
    gltfs: Res<Assets<Gltf>>,
) {
    let mut gone: HashSet<AssetId<Gltf>> = HashSet::default();
    for ev in events.read() {
        match ev {
            // deliberately not `Unused`: an unused asset can be resurrected by a fresh
            // handle without reloading, and its source is already gone, so a purge there
            // would leave the next container with no names at all. `AssetId` is
            // generational, so an entry kept until `Removed` can never match a later asset.
            AssetEvent::Removed { id } => {
                gone.insert(*id);
            }
            AssetEvent::Modified { id }
                if gltfs.get(*id).is_some_and(|gltf| gltf.source.is_some()) =>
            {
                gone.insert(*id);
            }
            _ => (),
        }
    }
    if gone.is_empty() {
        return;
    }
    cache.0.retain(|id, _| !gone.contains(id));
    shared.0.retain(|_, id| !gone.contains(id));
}

impl Plugin for GltfDefinitionPlugin {
    fn build(&self, app: &mut App) {
        app.add_crdt_lww_component::<PbGltfContainer, GltfDefinition>(
            SceneComponentId::GLTF_CONTAINER,
            ComponentPosition::EntityOnly,
        );

        app.add_crdt_lww_component::<PbGltfNode, GltfNodeRequest>(
            SceneComponentId::GLTF_NODE,
            ComponentPosition::EntityOnly,
        );

        app.add_crdt_lww_component::<PbGltfNodeModifiers, GltfNodeModifiers>(
            SceneComponentId::GLTF_NODE_MODIFIERS,
            ComponentPosition::EntityOnly,
        );

        app.init_resource::<GltfNameCache>()
            .init_resource::<SharedGltfs>()
            .init_resource::<SharedMeshes>();
        app.add_systems(Update, update_gltf.in_set(SceneSets::PostLoop));
        app.add_systems(
            Update,
            (retry_repaired_gltfs, maintain_gltf_caches)
                .in_set(SceneSets::PostLoop)
                .before(update_gltf),
        );
        app.add_systems(Update, maintain_shared_meshes);
        app.add_systems(SpawnScene, update_ready_gltfs.after(scene_spawner_system));
        app.add_systems(Update, check_gltfs_ready.in_set(SceneSets::PostInit));
        app.add_systems(
            Update,
            (expose_gltfs, update_gltf_linked_visibility)
                .chain()
                .in_set(SceneSets::PostLoop),
        );
        app.add_systems(
            PostUpdate,
            update_gltf_linked_transforms
                .in_set(GltfLinkSet)
                .after(anim_last_system!())
                .before(TransformSystem::TransformPropagate),
        );
        app.add_systems(Update, debug_modifiers);

        app.add_observer(clear_stale_instance);
        app.add_observer(on_gltf_container_removed);
    }
}

#[derive(Component, Debug)]
pub struct GltfEntity {
    pub container_id: SceneEntityId,
}

#[derive(Component)]
pub(crate) struct GltfLoaded(Option<InstanceId>);

impl GltfLoaded {
    /// A container whose file has loaded, with its model's instance if it has one: processing
    /// starts with the first node.
    fn start(instance: Option<InstanceId>) -> (Self, GltfProcessing) {
        (Self(instance), GltfProcessing::default())
    }
}

/// The value the model was loaded for: a scene may put the same value again, which keeps it.
#[derive(Component)]
struct GltfSource(PbGltfContainer);
#[derive(Component, Default)]
pub struct GltfProcessed {
    pub instance_id: Option<InstanceId>,
    pub named_nodes: HashMap<String, Entity>,
}

/// A loaded glTF container `update_ready_gltfs` has not finished: it comes with [`GltfLoaded`],
/// is updated in place as the model's nodes are processed, a slice a frame, and goes once they all
/// are. The instance stays hidden until then. A node is processed once it has a
/// [`ContainerEntity`], which processing gives it first.
#[derive(Component, Default)]
pub(crate) struct GltfProcessing {
    /// The instance's nodes before this position, in `iter_instance_entities` order, are
    /// processed or gone: each frame resumes there. Above 0, processing has started, and the
    /// model goes before those that have not.
    next: usize,
    /// Collider indices handed out so far, per collider name.
    collider_counter: HashMap<Option<String>, u32>,
    has_animations: bool,
    named_nodes: HashMap<String, Entity>,
}

/// The collider mask in the extras of a node or a primitive, given as their JSON. ADR-215
/// reserves `dcl_collider_mask`; a model that carries `dcl_collision_mask` keeps its mask. A
/// value that is not a `u32` is ignored on its own, so the other name still counts.
fn extras_collider_mask(extras: &str) -> Option<u32> {
    let extras = serde_json::from_str::<serde_json::Value>(extras).ok()?;
    ["dcl_collider_mask", "dcl_collision_mask"]
        .into_iter()
        .find_map(|name| u32::try_from(extras.get(name)?.as_u64()?).ok())
}

#[derive(Component)]
pub struct GltfHandle(Handle<Gltf>);

/// The url a glTF file's bytes are read from, when every read of it gives the same bytes
/// (`IpfsIo::immutable_source_url`): two models with the same `GltfUrl` hold the same file.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct GltfUrl(String);

/// The glTF assets scenes share, by their [`GltfUrl`]. It holds only assets whose file
/// references no other file.
#[derive(Resource, Default)]
pub(crate) struct SharedGltfs(HashMap<GltfUrl, AssetId<Gltf>>);

impl SharedGltfs {
    /// The number of models scenes can share.
    pub(crate) fn models(&self) -> usize {
        self.0.len()
    }

    /// The asset a container whose model loaded as `h_gltf` from `url` takes instead: the live
    /// asset shared under `url`, when that is another. Otherwise `h_gltf` is shared from then on,
    /// when its file references no other.
    fn adopt(
        &mut self,
        asset_server: &AssetServer,
        url: GltfUrl,
        h_gltf: &Handle<Gltf>,
        references_no_file: bool,
    ) -> Option<Handle<Gltf>> {
        if let Some(h_shared) = self
            .0
            .get(&url)
            .and_then(|shared| asset_server.get_id_handle(*shared))
        {
            return (h_shared.id() != h_gltf.id()).then_some(h_shared);
        }
        if references_no_file {
            self.0.insert(url, h_gltf.id());
        }
        None
    }
}

/// True when the glTF's file references no other file: every buffer and image is in the file
/// or in a `data:` uri. False once its source is dropped.
fn references_no_file(gltf: &Gltf) -> bool {
    gltf.source.as_ref().is_some_and(|source| {
        let json = source.as_json();
        uris_in_file(
            json.buffers
                .iter()
                .map(|buffer| buffer.uri.as_deref())
                .chain(json.images.iter().map(|image| image.uri.as_deref())),
        )
    })
}

/// True when each uri is absent (the data is in the file) or a data uri the glTF loader decodes
/// itself: `data:<mime>,<data>`. A `data:` uri without a comma is resolved as a file.
fn uris_in_file<'a>(uris: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    uris.into_iter().all(|uri| {
        uri.is_none_or(|uri| {
            uri.strip_prefix("data:")
                .is_some_and(|rest| rest.contains(','))
        })
    })
}

/// The bounds the materials of a root's glTF containers clip to, on a root with no
/// `RendererSceneContext`: a scene's stand-in (`scene_lod`), whose containers this path loads and
/// processes as it does a live scene's. Such a root also carries the scene's
/// `SceneEntityDefinitionHandle` (or a `StandInContent`), a `SceneResourceLookup`, a
/// `ComponentTracker` and a `SceneColliderData`.
#[derive(Component)]
pub struct StandInBounds(pub SceneBounds);

/// The part of its model a stand-in's container (`scene_lod`) takes; a live scene's container
/// has none and takes all of it.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub enum GltfPart {
    /// The colliders alone: loaded under an asset path of its own with no textures, materials or
    /// lights (`collider_gltf_loader_settings`), its meshes kept in main-world memory only and
    /// none of them drawn. Once processed the container lets the glTF go: its colliders keep
    /// their shapes and collider meshes.
    Colliders,
    /// What is drawn: shares the live scene's asset and builds no collider.
    Visuals,
}

/// The scene hash a stand-in root's containers load under when the root has no entity
/// definition: a far LOD, whose one model is a url. The url resolves without the scene's content
/// map, and its download ranks under the scene's hash.
#[derive(Component)]
pub(crate) struct StandInContent(pub String);

#[derive(Component, Deref)]
pub struct GltfReady(pub(super) InstanceId);

fn clear_stale_instance(
    trigger: Trigger<OnReplace, GltfReady>,
    mut commands: Commands,
    gltf_readys: Query<&GltfReady>,
    mut scene_spawner: ResMut<SceneSpawner>,
) {
    let entity = trigger.target();
    let Ok(gltf_ready) = gltf_readys.get(entity) else {
        unreachable!("Infallible query");
    };

    despawn_instance_non_recursive(
        &mut commands,
        scene_spawner.iter_instance_entities(**gltf_ready),
    );
    scene_spawner.unregister_instance(**gltf_ready);
}

fn despawn_instance_non_recursive(commands: &mut Commands, entities: impl Iterator<Item = Entity>) {
    for entity in entities {
        if let Ok(mut commands) = commands.get_entity(entity) {
            // have to do this non-recursively and safely because we may have removed some entities already
            commands.try_despawn();
        }
    }
}

fn on_gltf_container_removed(
    trigger: Trigger<OnRemove, GltfDefinition>,
    mut commands: Commands,
    loaded: Query<(&GltfLoaded, Has<GltfProcessed>)>,
    mut scene_spawner: ResMut<SceneSpawner>,
) {
    let entity = trigger.target();
    // a processed model goes with its GltfReady (clear_stale_instance); one still spawning or
    // processing has none yet, so it goes here
    if let Ok((GltfLoaded(Some(instance)), false)) = loaded.get(entity) {
        despawn_instance_non_recursive(
            &mut commands,
            scene_spawner.iter_instance_entities(*instance),
        );
        scene_spawner.unregister_instance(*instance);
    }
    commands.entity(entity).try_remove::<(
        GltfLoaded,
        GltfProcessed,
        GltfProcessing,
        GltfReady,
        GltfAssetFailed,
        GltfSource,
        AnimationPlayer,
        AnimationGraphHandle,
        Clips,
        PlaysOnce,
    )>();
}

// assets are keyed by path and the first load's settings win, so every gltf that might
// also be used by a GltfContainer (e.g. AssetLoad preloads) must load with these settings
pub fn scene_gltf_loader_settings(
    transfer_priority: RenderAssetTransferPriority,
    no_render_app: bool,
) -> impl Fn(&mut GltfLoaderSettings) + Send + Sync + 'static {
    move |s| {
        s.load_cameras = false;
        s.load_lights = true;
        s.load_meshes = RenderAssetUsages::MAIN_WORLD; // we'll modify then upload
                                                       // no renderer can ever sample a material, and empty usages also tell the
                                                       // loader to register embedded textures as 1x1 placeholders instead of decoding them
        s.load_materials = if no_render_app {
            RenderAssetUsages::empty()
        } else {
            RenderAssetUsages::RENDER_WORLD
        };
        s.include_source = true;
        s.transfer_priority = transfer_priority;
    }
}

/// A colliders-part load ([`GltfPart::Colliders`]): meshes in main-world memory only, nothing for
/// the renderer. Empty material usages make the loader register embedded textures as 1x1
/// placeholders, and the part's uri resolver points referenced images at one placeholder
/// (`ipfs::ipfs_path::COLLIDERS_PART`), so no texture is fetched or decoded.
fn collider_gltf_loader_settings(s: &mut GltfLoaderSettings) {
    s.load_cameras = false;
    s.load_lights = false;
    s.load_meshes = RenderAssetUsages::MAIN_WORLD;
    s.load_materials = RenderAssetUsages::empty();
    s.include_source = false;
}

fn update_gltf(
    mut commands: Commands,
    mut commands2: Commands,
    new_gltfs: Query<
        (
            Entity,
            &SceneEntity,
            &GltfDefinition,
            Option<&GltfLoaded>,
            Has<GltfProcessed>,
            Option<&GltfSource>,
            Option<&GltfPart>,
        ),
        Changed<GltfDefinition>,
    >,
    unprocessed_gltfs: Query<
        (
            Entity,
            &SceneEntity,
            &GltfHandle,
            Ref<GltfDefinition>,
            Option<&GltfPart>,
            Option<&GltfSource>,
        ),
        (With<GltfDefinition>, Without<GltfLoaded>),
    >,
    scene_contents: Query<(
        Option<&SceneEntityDefinitionHandle>,
        Option<&StandInContent>,
    )>,
    (scene_defs, gltfs, images, ipfas, mut base_mats): (
        Res<Assets<EntityDefinition>>,
        Res<Assets<Gltf>>,
        Res<Assets<Image>>,
        IpfsAssetServer,
        ResMut<Assets<StandardMaterial>>,
    ),
    mut scene_spawner: ResMut<SceneSpawner>,
    mut contexts: Query<(Entity, &mut RendererSceneContext, Has<SceneResourceLookup>)>,
    containing_scenes: ContainingScene,
    oow_player: Query<Entity, (With<OutOfWorld>, With<PrimaryUser>)>,
    no_render_app: Option<Res<NoRenderApp>>,
    mut shared_gltfs: ResMut<SharedGltfs>,
) {
    let immediate_scene = oow_player
        .single()
        .ok()
        .and_then(|e| containing_scenes.get_parcel_oow(e));

    let mut set_state = |scene_ent: &SceneEntity, current_state: LoadingState| {
        if let Ok((root, mut context, has_material_lookup)) = contexts.get_mut(scene_ent.root) {
            context.update_crdt(
                SceneComponentId::GLTF_CONTAINER_LOADING_STATE,
                CrdtType::LWW_ANY,
                scene_ent.id,
                &PbGltfContainerLoadingState {
                    current_state: current_state as i32,
                    node_paths: Default::default(),
                    mesh_names: Default::default(),
                    material_names: Default::default(),
                    skin_names: Default::default(),
                    animation_names: Default::default(),
                },
            );

            if !has_material_lookup {
                commands2
                    .entity(root)
                    .try_insert(SceneResourceLookup::default());
            }
        };
    };

    for (ent, scene_ent, gltf, maybe_loaded, has_gltf_processed, source, part) in new_gltfs.iter() {
        // the value last acted on, put again (some scenes do it every tick): the model it loaded
        // stays, and one that could not load is not tried again; a different value is
        if source.is_some_and(|source| source.0 == gltf.0) {
            continue;
        }
        debug!("{} has {}", scene_ent.id, gltf.0.src);

        commands
            .entity(ent)
            .try_insert(GltfSource(gltf.0.clone()))
            .remove::<GltfLoaded>()
            .remove::<GltfProcessed>()
            .remove::<GltfProcessing>()
            .remove::<GltfAssetFailed>();

        if let Some(GltfLoaded(Some(instance_id))) = maybe_loaded {
            if !has_gltf_processed {
                despawn_instance_non_recursive(
                    &mut commands,
                    scene_spawner.iter_instance_entities(*instance_id),
                );
                scene_spawner.unregister_instance(*instance_id);
            }
        }

        // a value that cannot load leaves no handle behind: the previous model's would spawn it
        // again
        let content_hash = match scene_contents.get(scene_ent.root) {
            Ok((Some(h_scene_def), _)) => {
                let Some(scene_def) = scene_defs.get(h_scene_def.0.id()) else {
                    warn!("scene definition not loaded, can't process file request");
                    commands.entity(ent).try_remove::<GltfHandle>();
                    continue;
                };
                scene_def.id.as_str()
            }
            Ok((None, Some(content))) => content.0.as_str(),
            _ => {
                warn!("no scene definition found, can't process file request");
                commands.entity(ent).try_remove::<GltfHandle>();
                continue;
            }
        };

        let transfer_priority = if immediate_scene == Some(scene_ent.root) {
            RenderAssetTransferPriority::Priority(1)
        } else {
            RenderAssetTransferPriority::Priority(0)
        };
        // the shared asset for this file's url, when one is loaded; never for a colliders part.
        // The url costs a blocking context read, so it is taken only while a model is shared
        let shared = (part != Some(&GltfPart::Colliders) && !shared_gltfs.0.is_empty())
            .then(|| ipfas.content_file_source_url(&gltf.0.src, content_hash))
            .flatten()
            .and_then(|url| shared_gltfs.0.get(&GltfUrl(url)).copied())
            .and_then(|id| ipfas.asset_server().get_id_handle(id));
        let h_gltf = if part == Some(&GltfPart::Colliders) {
            Ok(
                ipfas.load_content_file_colliders::<Gltf, GltfLoaderSettings>(
                    &gltf.0.src,
                    content_hash,
                    collider_gltf_loader_settings,
                ),
            )
        } else if let Some(h_gltf) = shared {
            Ok(h_gltf)
        } else {
            ipfas.load_content_file_with_settings::<Gltf, GltfLoaderSettings>(
                &gltf.0.src,
                content_hash,
                scene_gltf_loader_settings(transfer_priority, no_render_app.is_some()),
            )
        };

        let h_gltf = match h_gltf {
            Ok(h_gltf) => h_gltf,
            Err(e) => {
                warn!("gltf content file not found: {e}");
                set_state(scene_ent, LoadingState::NotFound);
                commands
                    .entity(ent)
                    .try_remove::<(GltfLoaded, GltfReady, GltfHandle)>();
                continue;
            }
        };

        set_state(scene_ent, LoadingState::Loading);
        commands
            .entity(ent)
            .try_insert(GltfHandle(h_gltf))
            .remove::<GltfLoaded>();
    }

    for (ent, scene_ent, h_gltf, def, part, source) in unprocessed_gltfs.iter() {
        // a definition that differs from the source acted on has its new model queued above, so
        // this handle is the old one. The source is written by deferred commands, so it still
        // holds the previous value this frame. An equal value put again keeps its handle
        if def.is_changed() && source.is_none_or(|source| source.0 != def.0) {
            continue;
        }
        match ipfas.load_state(h_gltf.0.id()) {
            bevy::asset::LoadState::Loaded => (),
            bevy::asset::LoadState::Failed(e) => {
                warn!("failed to process gltf {}: {}", def.0.src, e);
                set_state(scene_ent, LoadingState::FinishedWithError);
                // the marker lets retry_repaired_gltfs pick this up if the asset
                // is repaired and reloaded (see below)
                commands
                    .entity(ent)
                    .try_insert((GltfLoaded::start(None), GltfAssetFailed));
                continue;
            }
            bevy::asset::LoadState::Loading => continue,
            other => {
                warn!("unexpected load state: {other:?}");
                continue;
            }
        }

        let Some(gltf) = gltfs.get(h_gltf.0.id()) else {
            warn!("gltf {} unloaded between load state and lookup", def.0.src);
            set_state(scene_ent, LoadingState::FinishedWithError);
            commands.entity(ent).try_insert(GltfLoaded::start(None));
            continue;
        };
        let gltf_scene_handle = gltf.default_scene.as_ref();

        let id = h_gltf.0.id();
        let url = (part != Some(&GltfPart::Colliders))
            .then(|| ipfas.asset_server().get_path(id))
            .flatten()
            .and_then(|path| ipfas.ipfs().immutable_source_url(path.path()))
            .map(GltfUrl);
        if let Some(url) = url {
            if let Some(h_shared) = shared_gltfs.adopt(
                ipfas.asset_server(),
                url,
                &h_gltf.0,
                references_no_file(gltf),
            ) {
                commands.entity(ent).try_insert(GltfHandle(h_shared));
                continue;
            }
        }

        // validate texture types. A mutable borrow marks the material changed, so it is taken
        // only to disable a texture
        for h_mat in gltf.materials.iter() {
            let invalid = base_mats
                .get(h_mat)
                .and_then(|mat| mat.base_color_texture.as_ref())
                .filter(|h_base| {
                    !matches!(
                        ipfas.asset_server().get_load_state(*h_base),
                        Some(LoadState::Loading)
                    )
                })
                .and_then(|h_base| images.get(h_base))
                .is_some_and(|texture| {
                    texture.texture_descriptor.format.sample_type(None, None)
                        != Some(bevy::render::render_resource::TextureSampleType::Float {
                            filterable: true,
                        })
                });
            if invalid {
                warn!("invalid format for base color texture, disabling");
                if let Some(mat) = base_mats.get_mut(h_mat) {
                    mat.base_color_texture = None;
                }
            }
        }

        match gltf_scene_handle {
            Some(gltf_scene_handle) => {
                // hidden until update_ready_gltfs has processed it: before that it shows bevy's
                // materials and its collider meshes
                let instance_id =
                    scene_spawner.spawn_as_child_hidden(gltf_scene_handle.clone_weak(), ent);
                commands
                    .entity(ent)
                    .try_insert(GltfLoaded::start(Some(instance_id)));
            }
            None => {
                warn!("no default scene found in gltf.");
                set_state(scene_ent, LoadingState::FinishedWithError);
                commands.entity(ent).try_insert(GltfLoaded::start(None));
            }
        }
    }
}

// marks a container whose underlying gltf asset failed to load, so that
// retry_repaired_gltfs watches it for a repair
#[derive(Component)]
struct GltfAssetFailed;

// a gltf that failed to load may be repaired externally (draco-compressed
// geometry is decompressed into the cache by the image_processing plugin,
// which then reloads the asset). when a marked container's asset is loading
// (or has finished loading) again, run it back through the load flow. the
// marker is only applied when the asset itself failed, so a non-failed state
// can only mean a repair-reload happened.
fn retry_repaired_gltfs(
    mut commands: Commands,
    failed_gltfs: Query<
        (Entity, &SceneEntity, &GltfHandle, &GltfLoaded),
        (With<GltfDefinition>, With<GltfAssetFailed>),
    >,
    ipfas: IpfsAssetServer,
    mut contexts: Query<&mut RendererSceneContext>,
) {
    for (ent, scene_ent, h_gltf, loaded) in failed_gltfs.iter() {
        if loaded.0.is_some()
            || !matches!(
                ipfas.load_state(h_gltf.0.id()),
                LoadState::Loading | LoadState::Loaded
            )
        {
            continue;
        }

        debug!("retrying repaired gltf for {}", scene_ent.id);
        commands.entity(ent).try_remove::<(
            GltfLoaded,
            GltfProcessed,
            GltfProcessing,
            GltfReady,
            GltfAssetFailed,
        )>();

        if let Ok(mut context) = contexts.get_mut(scene_ent.root) {
            context.update_crdt(
                SceneComponentId::GLTF_CONTAINER_LOADING_STATE,
                CrdtType::LWW_ANY,
                scene_ent.id,
                &PbGltfContainerLoadingState {
                    current_state: LoadingState::Loading as i32,
                    ..Default::default()
                },
            );
        }
    }
}

#[derive(Component, Debug)]
pub struct GltfMaterialName(String);

#[derive(Clone)]
pub(crate) struct CachedMeshData {
    pub mesh_id: AssetId<Mesh>,
    pub is_skinned: bool,
    /// the collision shape, which only colliders read: built for a part that may make colliders,
    /// and left `None` by a visuals part until a part that may make colliders reuses the mesh
    pub shape: Option<SharedShape>,
    pub maybe_collider: Option<Handle<Mesh>>,
}

/// The meshes and materials a scene uses: its view of [`SharedMeshes`], and the scene materials
/// made from its glTFs' materials, which clip to its bounds.
#[derive(Component, Default)]
pub struct SceneResourceLookup {
    pub materials: HashMap<Handle<StandardMaterial>, Handle<SceneMaterial>>,
    /// the meshes it uses, by the hash of their data and whether they are drawn
    pub mesh_ids_by_hash: HashMap<(u64, bool), AssetId<Mesh>>,
}

/// The converted meshes of every scene, with their collision shapes, by the salted hash of their
/// data and whether they are drawn.
#[derive(Resource)]
pub(crate) struct SharedMeshes {
    /// random for the process and hashed in first, so a scene cannot choose mesh data whose
    /// hash equals another scene's mesh's. `None` when `getrandom` has no entropy source
    hash_salt: Option<[u8; 16]>,
    by_hash: HashMap<(u64, bool), CachedMeshData>,
    /// a mesh asset's hash, taken before conversion changes the mesh
    hash_by_id: HashMap<AssetId<Mesh>, u64>,
}

impl Default for SharedMeshes {
    fn default() -> Self {
        let mut salt = [0; 16];
        let hash_salt = match getrandom::fill(&mut salt) {
            Ok(()) => Some(salt),
            Err(e) => {
                error!("no random salt for mesh hashes, so scenes do not share meshes: {e}");
                None
            }
        };
        Self {
            hash_salt,
            by_hash: HashMap::default(),
            hash_by_id: HashMap::default(),
        }
    }
}

impl SharedMeshes {
    /// The number of converted meshes.
    pub(crate) fn meshes(&self) -> usize {
        self.by_hash.len()
    }
}

/// Forgets the meshes whose asset is gone, and converts again a cached mesh that loads again.
fn maintain_shared_meshes(
    mut events: EventReader<AssetEvent<Mesh>>,
    mut shared: ResMut<SharedMeshes>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    for event in events.read() {
        match *event {
            AssetEvent::Removed { id } => {
                let Some(hash) = shared.hash_by_id.remove(&id) else {
                    continue;
                };
                for key in [(hash, true), (hash, false)] {
                    if shared
                        .by_hash
                        .get(&key)
                        .is_some_and(|data| data.mesh_id == id)
                    {
                        shared.by_hash.remove(&key);
                    }
                }
            }
            // a model loading again replaces its labeled meshes in place, under ids other scenes
            // may still draw, with unconverted data. Content paths name their content, so the
            // data and its hash are the same: convert it again and keep the entry. Not so under
            // the `hot_reload` feature, where an edited model keeps its old hash and skinning.
            // A first load sends this event too, often after processing converted the mesh: a
            // converted mesh is left alone, as `get_mut` would upload it again
            AssetEvent::LoadedWithDependencies { id } => {
                let Some(&hash) = shared.hash_by_id.get(&id) else {
                    continue;
                };
                for visuals in [true, false] {
                    let Some(data) = shared
                        .by_hash
                        .get(&(hash, visuals))
                        .filter(|data| data.mesh_id == id)
                    else {
                        continue;
                    };
                    let unconverted = meshes.get(id).is_some_and(|mesh_data| {
                        (visuals
                            && !mesh_data
                                .asset_usage
                                .contains(RenderAssetUsages::RENDER_WORLD))
                            || (!data.is_skinned
                                && (mesh_data.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_some()
                                    || mesh_data.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).is_some()))
                    });
                    if let Some(mesh_data) = unconverted.then(|| meshes.get_mut(id)).flatten() {
                        convert_mesh(mesh_data, visuals, data.is_skinned);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Converts a loaded glTF mesh in place: joint weights normalized, joints and weights removed
/// from an unskinned mesh (bevy crashes if an unskinned mesh has them, or a skinned one lacks
/// them), and uploaded when drawn.
/// A colliders part's meshes never reach the gpu.
fn convert_mesh(mesh_data: &mut Mesh, visuals: bool, is_skinned: bool) {
    mesh_data.normalize_joint_weights();
    if visuals {
        mesh_data.asset_usage |= RenderAssetUsages::RENDER_WORLD;
    }
    if !is_skinned {
        mesh_data.remove_attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
        mesh_data.remove_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
    }
}

/// A loaded glTF container `update_ready_gltfs` has not finished processing.
type UnprocessedGltf = (
    Entity,
    &'static SceneEntity,
    &'static GltfLoaded,
    &'static GltfDefinition,
    &'static GltfHandle,
    &'static mut GltfProcessing,
    Option<&'static GltfPart>,
);

/// The components of a glTF node processing reads.
type GltfNode = (
    Option<&'static Name>,
    &'static Transform,
    &'static ChildOf,
    Option<&'static AnimationPlayer>,
    Option<&'static Mesh3d>,
    Option<&'static GltfExtras>,
    Option<&'static SkinnedMesh>,
    Option<&'static MeshMaterial3d<StandardMaterial>>,
    Option<&'static AnimationTarget>,
    Option<&'static DirectionalLight>,
    Option<&'static PointLight>,
    Option<&'static SpotLight>,
);

/// What processing a node reads and writes, besides its model's progress and its scene's
/// resources.
#[derive(SystemParam)]
pub(crate) struct NodeProcessing<'w, 's> {
    nodes: Query<'w, 's, GltfNode>,
    base_mats: Res<'w, Assets<StandardMaterial>>,
    bound_mats: ResMut<'w, Assets<SceneMaterial>>,
    meshes: ResMut<'w, Assets<Mesh>>,
    shared_meshes: ResMut<'w, SharedMeshes>,
    asset_server: Res<'w, AssetServer>,
    config: Res<'w, AppConfig>,
}

/// The model a node belongs to.
#[derive(Clone, Copy)]
struct Model<'a> {
    container: Entity,
    scene_entity: &'a SceneEntity,
    definition: &'a GltfDefinition,
    gltf: &'a Gltf,
    /// the bounds its materials clip to; a colliders part, which has no material, may have none
    scene_bounds: Option<&'a SceneBounds>,
    part: Option<GltfPart>,
}

/// A material of the model is not loaded: the model is spawned again.
struct MissingMaterial;

impl NodeProcessing<'_, '_> {
    /// Prepares one node of `model` for the scene: the scene's material instead of bevy's, its
    /// collider, shadows for its light, its name and animation target, and the rotation of a
    /// root's children.
    fn process(
        &mut self,
        commands: &mut Commands,
        model: Model,
        spawned_ent: Entity,
        progress: &mut GltfProcessing,
        resource_lookup: &mut SceneResourceLookup,
        tracker: &mut ComponentTracker,
    ) -> Result<(), MissingMaterial> {
        let Model {
            container: bevy_scene_entity,
            scene_entity: dcl_scene_entity,
            definition,
            gltf,
            scene_bounds,
            part,
        } = model;
        let colliders = part != Some(GltfPart::Visuals);
        let visuals = part != Some(GltfPart::Colliders);
        let NodeProcessing {
            nodes: gltf_spawned_entities,
            base_mats,
            bound_mats,
            meshes,
            shared_meshes,
            asset_server,
            config,
        } = self;

        // special behaviours, mainly from ADR-215
        // position
        // - children of root nodes -> rotate (why ?! - probably bevy rhs coordinate system specific)
        // skinned mesh
        // - fix zero bone weights (bevy specific, unity and three.js do this automatically)
        // - ignore any mask bits, never create collider
        // colliders
        // - name == *_collider -> not visible
        // - node extras.dcl_collider_mask -> specifies collider mask
        // - name != *_collider -> default collider mask 0
        // - name == *_collider -> default collider mask CL_PHYSICS
        // - PbGltfContainer.disable_physics_colliders -> mask &= ~CL_PHYSICS (switch off physics bit)
        // - PbGltfContainer.create_pointer_colliders && name != *collider -> mask |= CL_POINTERS (switch on pointers bit)
        // - if mask != 0 create collider

        // delete any base materials
        commands
            .entity(spawned_ent)
            .try_remove::<(MeshMaterial3d<StandardMaterial>,)>();

        // add a container node so other systems can reference the root
        commands.entity(spawned_ent).try_insert(ContainerEntity {
            container: bevy_scene_entity,
            root: dcl_scene_entity.root,
            container_id: dcl_scene_entity.id,
        });

        if let Ok((
            maybe_name,
            transform,
            parent,
            maybe_player,
            maybe_h_mesh,
            maybe_extras,
            maybe_skin,
            maybe_material,
            maybe_target,
            maybe_directional,
            maybe_point,
            maybe_spot,
        )) = gltf_spawned_entities.get(spawned_ent)
        {
            // remove directional lights
            if maybe_directional.is_some() {
                commands.entity(spawned_ent).despawn();
                return Ok(());
            }

            // enable shadows for other lights
            if let Some(point) = maybe_point {
                commands.entity(spawned_ent).try_insert((
                    PointLight {
                        shadows_enabled: true,
                        ..*point
                    },
                    LightEntity {
                        scene: dcl_scene_entity.root,
                        enabled: true,
                        shadows_enabled: true,
                        range: point.range,
                    },
                ));
            }
            if let Some(spot) = maybe_spot {
                commands.entity(spawned_ent).try_insert((
                    SpotLight {
                        shadows_enabled: true,
                        ..*spot
                    },
                    LightEntity {
                        scene: dcl_scene_entity.root,
                        enabled: true,
                        shadows_enabled: true,
                        range: spot.range,
                    },
                ));
            }

            // collect named nodes to push to scene on request
            if let Some(name) = maybe_name {
                let mut name = name.to_string();
                let mut ptr = parent.parent();
                while ptr != bevy_scene_entity {
                    let (maybe_name, _, parent, ..) = gltf_spawned_entities.get(ptr).unwrap();
                    if let Some(parent_name) = maybe_name {
                        name = format!("{parent_name}/{name}");
                    }
                    ptr = parent.parent();
                }
                progress.named_nodes.insert(name, spawned_ent);
            }

            // children of root nodes -> rotate
            if parent.parent() == bevy_scene_entity {
                let mut rotated = *transform;
                rotated.rotate_around(Vec3::ZERO, Quat::from_rotation_y(std::f32::consts::PI));
                commands.entity(spawned_ent).try_insert(rotated);
            }

            // retarget animations to our manually added root player
            if let Some(target) = maybe_target {
                commands.entity(spawned_ent).try_insert(AnimationTarget {
                    player: bevy_scene_entity,
                    ..*target
                });
            }

            // if there is an animation player, record the entity (bevy-specific hack). A
            // colliders part plays nothing
            if maybe_player.is_some() && visuals {
                if let Some(name) = maybe_name {
                    debug!("animator found on {name} node of {}", definition.0.src);
                    // animation_roots.try_insert((spawned_ent, name.clone()));
                    progress.has_animations = true;
                    commands.entity(spawned_ent).remove::<AnimationPlayer>();
                    *tracker.0.entry("embedded://animations").or_default() += 1;
                }
            }

            // if there is no mesh, there's nothing further to do
            let Some(h_gltf_mesh) = maybe_h_mesh else {
                return Ok(());
            };

            let Some(read_only_mesh_data) = meshes.get(h_gltf_mesh) else {
                error!("gltf contained mesh not loaded?!");
                return Ok(());
            };

            if read_only_mesh_data.count_vertices() == 0 {
                commands.entity(spawned_ent).try_remove::<Mesh3d>();
                return Ok(());
            }

            // get or create hash
            // note we must use the handle lookup rather than recomputing the hash as we may modify the mesh on first load,
            // then recalculating would yield a different hash result
            let hash_salt = shared_meshes.hash_salt;
            let maybe_hash = if read_only_mesh_data.has_morph_targets() {
                // we can't include morph targets in the hash, so just skip hashing for them
                // TODO: this means we reprocess these meshes even if already loaded which is not optimal
                None
            } else {
                Some(
                    *shared_meshes
                        .hash_by_id
                        .entry(h_gltf_mesh.id())
                        .or_insert_with(|| {
                            let hasher = &mut std::hash::DefaultHasher::new();
                            hash_salt.hash(hasher);

                            for (attr, data) in read_only_mesh_data.attributes() {
                                attr.id.hash(hasher);
                                attr.format.hash(hasher);
                                data.get_bytes().hash(hasher);
                            }

                            let has_joints = read_only_mesh_data
                                .attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
                                .is_some();
                            let has_weights = read_only_mesh_data
                                .attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
                                .is_some();
                            let has_skin = maybe_skin.is_some();
                            let is_skinned = has_skin && has_joints && has_weights;

                            is_skinned.hash(hasher);

                            read_only_mesh_data.primitive_topology().hash(hasher);

                            // the count first, so no index list and an empty one differ
                            let indices = read_only_mesh_data.indices();
                            indices.map(|indices| indices.len()).hash(hasher);
                            if let Some(indices) = indices {
                                indices.iter().for_each(|index| index.hash(hasher));
                            }

                            hasher.finish()
                        }),
                )
            };

            // try and get existing mesh/collider data from hash, converted for a part that draws
            // as this one does: by any scene with a salt, and only this scene's own mesh without
            let existing_data = maybe_hash
                .and_then(|hash| {
                    shared_meshes.by_hash.get(&(hash, visuals)).filter(|data| {
                        shared_meshes.hash_salt.is_some()
                            || resource_lookup.mesh_ids_by_hash.get(&(hash, visuals))
                                == Some(&data.mesh_id)
                    })
                })
                .and_then(|data| asset_server.get_id_handle(data.mesh_id).map(|h| (h, data)));

            let (h_mesh, data) = if let Some((h_mesh, cached_data)) = existing_data {
                if h_mesh.id() != h_gltf_mesh.0.id() {
                    // overwrite with cached handle
                    commands
                        .entity(spawned_ent)
                        .try_insert(Mesh3d(h_mesh.clone()));
                }
                (h_mesh, cached_data.clone())
            } else {
                let mesh_data = meshes.get_mut(h_gltf_mesh.0.id()).unwrap();
                let has_joints = mesh_data.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_some();
                let has_weights = mesh_data.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).is_some();
                let has_skin = maybe_skin.is_some();
                let is_skinned = has_skin && has_joints && has_weights;
                convert_mesh(mesh_data, visuals, is_skinned);

                // a visuals part makes no colliders, so it builds no shape for them
                let shape = colliders.then(|| collider_shape(mesh_data));

                let maybe_collider = if is_skinned {
                    let mut new_mesh = Mesh::new(
                        mesh_data.primitive_topology(),
                        RenderAssetUsages::RENDER_WORLD,
                    );
                    if let Some(indices) = mesh_data.indices().cloned() {
                        new_mesh.insert_indices(indices);
                    }
                    for (attribute, data) in mesh_data.attributes() {
                        let attribute = match attribute.id {
                            id if id == Mesh::ATTRIBUTE_JOINT_INDEX.id => continue,
                            id if id == Mesh::ATTRIBUTE_JOINT_WEIGHT.id => continue,
                            id if id == Mesh::ATTRIBUTE_POSITION.id => Mesh::ATTRIBUTE_POSITION,
                            id if id == Mesh::ATTRIBUTE_NORMAL.id => Mesh::ATTRIBUTE_NORMAL,
                            id if id == Mesh::ATTRIBUTE_UV_0.id => Mesh::ATTRIBUTE_UV_0,
                            id if id == Mesh::ATTRIBUTE_UV_1.id => Mesh::ATTRIBUTE_UV_1,
                            id if id == Mesh::ATTRIBUTE_TANGENT.id => Mesh::ATTRIBUTE_TANGENT,
                            id if id == Mesh::ATTRIBUTE_COLOR.id => Mesh::ATTRIBUTE_COLOR,
                            _ => continue,
                        };

                        new_mesh.insert_attribute(attribute, data.clone());
                    }
                    Some(meshes.add(new_mesh))
                } else {
                    None
                };

                let data = CachedMeshData {
                    mesh_id: h_gltf_mesh.id(),
                    is_skinned,
                    shape,
                    maybe_collider,
                };

                // and store it for next time
                if let Some(hash) = maybe_hash {
                    shared_meshes.by_hash.insert((hash, visuals), data.clone());
                }
                *tracker.0.entry("Unique Meshes").or_default() += 1;
                (h_gltf_mesh.0.clone(), data)
            };

            // a mesh a visuals part cached has no shape: build it for a part that may make
            // colliders, once, and keep it in the cache
            let mut data = data;
            if colliders && data.shape.is_none() {
                if let Some(mesh_data) = meshes.get(h_mesh.id()) {
                    data.shape = Some(collider_shape(mesh_data));
                    if let Some(cached) =
                        maybe_hash.and_then(|hash| shared_meshes.by_hash.get_mut(&(hash, visuals)))
                    {
                        cached.shape = data.shape.clone();
                    }
                } else {
                    warn!("mesh for colliders is gone from the assets; its colliders are dropped");
                }
            }
            if let Some(hash) = maybe_hash {
                resource_lookup
                    .mesh_ids_by_hash
                    .insert((hash, visuals), data.mesh_id);
            }

            *tracker.0.entry("Total Meshes").or_default() += 1;

            if data.is_skinned {
                // bevy doesn't calculate culling correctly for skinned entities
                commands.entity(spawned_ent).try_insert(NoFrustumCulling);
            } else if maybe_skin.is_some() {
                // remove skin data if mesh doesn't have all required data
                commands.entity(spawned_ent).remove::<SkinnedMesh>();
            }

            // substitute material; a colliders part draws nothing
            if let (true, Some(h_material), Some(scene_bounds)) =
                (visuals, maybe_material, scene_bounds)
            {
                let material_name = gltf
                    .named_materials
                    .iter()
                    .find(|(_, handle)| *handle == &h_material.0)
                    .map(|(name, _)| name.to_string())
                    .unwrap_or_else(|| {
                        let ix = gltf
                            .materials
                            .iter()
                            .enumerate()
                            .find(|(_, handle)| *handle == &h_material.0)
                            .map(|(ix, _)| ix)
                            .unwrap_or(usize::MAX); // TODO handle inverted materials (make a list in Gltf, choose based on scale of the target?)
                        format!("Material{ix}")
                    });

                let h_scene_material =
                    if let Some(h_scene_material) = resource_lookup.materials.get(&h_material.0) {
                        h_scene_material.clone()
                    } else {
                        let Some(base) = base_mats.get(h_material) else {
                            warn!("error acquiring gltf material; retrying full gltf next frame");
                            return Err(MissingMaterial);
                        };

                        // materials with anisotropy were causing issues
                        // see https://github.com/decentraland/bevy-explorer/issues/424
                        let mut base_clone = base.clone();
                        base_clone.anisotropy_strength = 0.;
                        // a glTF occlusion texture does not darken the ambient light:
                        // scene materials take it at full strength (see decisions.md)
                        base_clone.occlusion_texture = None;

                        let h_scene_material = bound_mats.add(ExtendedMaterial {
                            base: base_clone,
                            extension: SceneBound::new(scene_bounds, config.graphics.oob),
                        });
                        resource_lookup
                            .materials
                            .insert(h_material.0.clone(), h_scene_material.clone());

                        *tracker.0.entry("Unique Materials").or_default() += 1;
                        h_scene_material
                    };
                if bound_mats
                    .get(&h_scene_material)
                    .is_some_and(|mat| mat.base.unlit)
                {
                    commands.entity(spawned_ent).try_insert(NotShadowCaster);
                }
                commands
                    .entity(spawned_ent)
                    .try_insert(MeshMaterial3d(h_scene_material))
                    .try_insert(GltfMaterialName(material_name));
            }
            *tracker.0.entry("Materials").or_default() += 1;

            // process collider
            let mut collider_base_name = maybe_name
                .map(Name::as_str)
                .filter(|name| name.to_ascii_lowercase().contains("_collider"));
            if collider_base_name.is_none() {
                // check parent name also
                collider_base_name = gltf_spawned_entities
                    .get(parent.parent())
                    .ok()
                    .and_then(|(name, ..)| name)
                    .map(|name| name.as_str())
                    .filter(|name| name.to_ascii_lowercase().contains("_collider"))
            }
            let is_collider = collider_base_name.is_some();

            // process trigger
            let mut trigger_base_name = maybe_name
                .map(Name::as_str)
                .filter(|name| name.to_ascii_lowercase().contains("_trigger"));
            if trigger_base_name.is_none() {
                // check parent name also
                trigger_base_name = gltf_spawned_entities
                    .get(parent.parent())
                    .ok()
                    .and_then(|(name, ..)| name)
                    .map(|name| name.as_str())
                    .filter(|name| name.to_ascii_lowercase().contains("_trigger"))
            }
            let is_trigger = trigger_base_name.is_some();

            if is_collider || is_trigger {
                // make invisible by removing mesh handle
                // TODO - this will break with toggling, we need to store the handle somewhere
                commands.entity(spawned_ent).remove::<Mesh3d>();
            }

            // get specified or default collider bits
            // try mesh node first
            let collider_bits = maybe_extras
                .and_then(|extras| extras_collider_mask(&extras.value))
                .or_else(|| {
                    // then try parent node
                    gltf_spawned_entities
                        .get(parent.parent())
                        .ok()
                        .and_then(|tpl| tpl.5)
                        .and_then(|extras| extras_collider_mask(&extras.value))
                        .or({
                            //fall back to container-specified default
                            if is_collider || is_trigger {
                                definition.0.invisible_meshes_collision_mask.or(
                                    // colliders default to physics + pointers
                                    if data.is_skinned {
                                        // if skinned, maybe foundation uses 0 default?
                                        Some(0)
                                    } else {
                                        None
                                    },
                                )
                            } else {
                                definition.0.visible_meshes_collision_mask.or(
                                    // non-colliders default to nothing
                                    Some(0),
                                )
                            }
                        })
                });

            // when `visible_meshes_collision_mask` is specified, we should treat all meshes as colliders but NOT make
            // them invisible, so we recalculate `is_collider` here
            let is_collider = is_collider || definition.0.visible_meshes_collision_mask.is_some();

            // a visuals part leaves its colliders to its scene's colliders part
            if let (true, Some(shape)) = (
                colliders && is_collider && collider_bits != Some(0),
                &data.shape,
            ) {
                let collider_bits = collider_bits
                    .unwrap_or(ColliderLayer::ClPhysics as u32 | ColliderLayer::ClPointer as u32);
                let index = progress
                    .collider_counter
                    .entry(collider_base_name.map(ToOwned::to_owned))
                    .or_default();
                *index += 1u32;

                let h_collider = if data.is_skinned {
                    data.maybe_collider.clone().unwrap()
                } else {
                    h_mesh.clone()
                };

                commands
                    .entity(spawned_ent)
                    .try_insert(MeshCollider::<CtCollider> {
                        shape: MeshColliderShape::Shape(shape.clone(), h_collider),
                        collision_mask: collider_bits,
                        mesh_name: collider_base_name.map(ToOwned::to_owned),
                        index: *index,
                        _p: Default::default(),
                    });
            }

            if let (true, Some(shape)) = (
                colliders && is_trigger && collider_bits != Some(0),
                &data.shape,
            ) {
                let collider_bits = collider_bits.unwrap_or(ColliderLayer::ClPlayer as u32);
                let index = progress
                    .collider_counter
                    .entry(collider_base_name.map(ToOwned::to_owned))
                    .or_default();
                *index += 1u32;

                let h_collider = if data.is_skinned {
                    data.maybe_collider.clone().unwrap()
                } else {
                    h_mesh.clone()
                };

                commands
                    .entity(spawned_ent)
                    .try_insert(MeshCollider::<CtTrigger> {
                        shape: MeshColliderShape::Shape(shape.clone(), h_collider),
                        collision_mask: collider_bits,
                        mesh_name: collider_base_name.map(ToOwned::to_owned),
                        index: *index,
                        _p: Default::default(),
                    });
            }

            // a colliders part draws none of its meshes: its collider nodes hold theirs, the
            // rest go with the glTF
            if !visuals {
                commands.entity(spawned_ent).try_remove::<Mesh3d>();
            }
        }
        Ok(())
    }
}

pub(crate) fn update_ready_gltfs(
    mut commands: Commands,
    mut models: Query<UnprocessedGltf, Without<GltfProcessed>>,
    unprocessed_nodes: Query<(), Without<ContainerEntity>>,
    mut node_processing: NodeProcessing,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut scene_spawner: SceneSpawnerPlus,
    mut contexts: Query<(
        Option<&mut RendererSceneContext>,
        Option<&StandInBounds>,
        &mut SceneResourceLookup,
        &mut ComponentTracker,
    )>,
    _debug_query: Query<(
        Entity,
        Option<&Name>,
        Option<&Children>,
        Option<&SkinnedMesh>,
        &Transform,
    )>,
    mut gltfs: ResMut<Assets<Gltf>>,
    animation_clips: Res<Assets<AnimationClip>>,
    mut name_cache: ResMut<GltfNameCache>,
    processing_deadline: Res<ProcessingDeadline>,
    mut slowest: ResMut<SlowestProcessing>,
) {
    let mut failed = Vec::default();
    // sources are dropped after the loop: `gltf` is borrowed from `gltfs` throughout it
    let mut drop_sources = Vec::default();

    // nodes are processed until the frame's processing deadline, at least one a frame; the rest
    // resume next frame
    let deadline = processing_deadline.0;
    let has_time = |processed_any: bool| {
        !processed_any || deadline.is_none_or(|deadline| Instant::now() < deadline)
    };
    let mut processed_any = false;

    // models already in progress first
    'outer: for in_progress in [true, false] {
        for (
            bevy_scene_entity,
            dcl_scene_entity,
            loaded,
            definition,
            h_gltf,
            mut processing,
            part,
        ) in models.iter_mut()
        {
            let part = part.copied();
            if (processing.next > 0) != in_progress {
                continue;
            }
            let Some(instance) = loaded.0 else {
                // nothing to process: done whatever the deadline
                commands
                    .entity(bevy_scene_entity)
                    .try_insert(GltfProcessed::default())
                    .try_remove::<(GltfReady, GltfProcessing)>();
                continue;
            };
            // a model in progress was ready when its processing started
            if !has_time(processed_any)
                || !in_progress && !scene_spawner.instance_is_really_ready(instance)
            {
                continue;
            }
            let Some(gltf) = gltfs.get(h_gltf.0.id()) else {
                commands
                    .entity(bevy_scene_entity)
                    .try_insert(GltfProcessed::default())
                    .try_remove::<(GltfReady, GltfProcessing)>();
                error!("gltf was unloaded mysteriously. this shouldn't happen and things will be broken as a result.");
                reveal(&mut commands, instance);
                continue;
            };

            // let graph = _node_graph(&_debug_query, bevy_scene_entity);
            // println!("{bevy_scene_entity:?}");
            // println!("{graph}");

            let Ok((mut context, stand_in, mut resource_lookup, mut tracker)) =
                contexts.get_mut(dcl_scene_entity.root)
            else {
                continue;
            };
            // a live scene's root, or a stand-in's (`scene_lod`), which has no scene to tell. A
            // colliders part has no material to clip, and its root no bounds
            let scene_bounds = context
                .as_deref()
                .map(|context| &context.scene_bounds)
                .or(stand_in.map(|stand_in| &stand_in.0));
            if scene_bounds.is_none() && part != Some(GltfPart::Colliders) {
                continue;
            }
            let model = Model {
                container: bevy_scene_entity,
                scene_entity: dcl_scene_entity,
                definition,
                gltf,
                scene_bounds,
                part,
            };

            // resume where the last frame stopped
            let started = Instant::now();
            let mut processed_now = 0;
            let mut complete = true;
            for (position, spawned_ent) in scene_spawner
                .iter_instance_entities(instance)
                .enumerate()
                .skip(processing.next)
            {
                // processed nodes have a ContainerEntity, and lights are despawned
                if !unprocessed_nodes.contains(spawned_ent) {
                    continue;
                }
                if !has_time(processed_any) {
                    // every node before this one is processed or gone
                    processing.next = position;
                    complete = false;
                    break;
                }
                processed_now += 1;
                processed_any = true;
                let processed = node_processing.process(
                    &mut commands,
                    model,
                    spawned_ent,
                    &mut processing,
                    &mut resource_lookup,
                    &mut tracker,
                );
                if processed.is_err() {
                    failed.push((bevy_scene_entity, instance));
                    break 'outer;
                }
            }
            slowest.record(ProcessedModel {
                container: bevy_scene_entity,
                nodes: processed_now,
                time: started.elapsed(),
            });
            if !complete {
                // out of time: the rest waits for the next frame
                continue;
            }

            commands
                .entity(bevy_scene_entity)
                .try_remove::<GltfProcessing>();
            let named_nodes = std::mem::take(&mut processing.named_nodes);
            let has_animations = processing.has_animations;

            if part == Some(GltfPart::Colliders) {
                // its colliders hold their shapes and collider meshes: the glTF, with every
                // other mesh, goes once no other load of this asset path holds it. No scene
                // reads its names
                commands
                    .entity(bevy_scene_entity)
                    .try_insert((
                        GltfProcessed {
                            instance_id: Some(instance),
                            named_nodes,
                        },
                        GltfReady(instance),
                    ))
                    .try_remove::<GltfHandle>();
                reveal(&mut commands, instance);
                continue;
            }

            // names for the loading-state message; extracted once, then the source is
            // dropped after this loop (see GltfNames)
            let id = h_gltf.0.id();
            let names = match name_cache.0.get(&id) {
                Some(names) => names.clone(),
                None => {
                    let names = GltfNames::extract(gltf);
                    name_cache.0.insert(id, names.clone());
                    drop_sources.push(id);
                    names
                }
            };
            let GltfNames {
                meshes: mesh_names,
                skins: skin_names,
                materials: material_names,
                animations: animation_names,
            } = names;

            // collect named skins and assign names to unnamed meshes
            if let Some(context) = context.as_mut() {
                context.update_crdt(
                    SceneComponentId::GLTF_CONTAINER_LOADING_STATE,
                    CrdtType::LWW_ANY,
                    dcl_scene_entity.id,
                    &PbGltfContainerLoadingState {
                        current_state: LoadingState::Finished as i32,
                        node_paths: named_nodes.keys().cloned().collect(),
                        mesh_names,
                        material_names,
                        skin_names,
                        animation_names: animation_names.clone(),
                    },
                );
            }
            commands.entity(bevy_scene_entity).try_insert((
                GltfProcessed {
                    instance_id: Some(instance),
                    named_nodes,
                },
                GltfReady(instance),
            ));
            reveal(&mut commands, instance);
            if has_animations && !gltf.animations.is_empty() {
                let mut graph = AnimationGraph::new();
                let animation_clips = clip_table(
                    &mut graph,
                    &gltf.animations,
                    &gltf.named_animations,
                    &animation_names,
                    |clip| {
                        animation_clips
                            .get(clip)
                            .map(|clip| clip.duration())
                            .unwrap_or(0.0)
                    },
                );
                commands.entity(bevy_scene_entity).try_insert((
                    AnimationPlayer::default(),
                    AnimationGraphHandle(graphs.add(graph)),
                    animation_clips,
                ));
            } else {
                // the model this one replaces may have had clips, whose end would be reported
                commands.entity(bevy_scene_entity).try_remove::<(
                    AnimationPlayer,
                    AnimationGraphHandle,
                    Clips,
                    PlaysOnce,
                )>();
            }
            *tracker.0.entry("Live Meshes").or_default() = resource_lookup
                .mesh_ids_by_hash
                .values()
                .filter(|id| node_processing.meshes.get(**id).is_some())
                .count();
        }
    }

    for (bevy_scene_entity, instance) in failed {
        // without GltfLoaded, update_gltf spawns the model again
        commands
            .entity(bevy_scene_entity)
            .try_remove::<(GltfLoaded, GltfProcessing)>();
        scene_spawner.despawn_instance(instance);
    }

    // now that nothing borrows `gltfs`, release the parsed documents + GLB blobs whose
    // names we just cached. `get_mut` marks the asset Modified.
    for id in drop_sources {
        if let Some(gltf) = gltfs.get_mut(id) {
            gltf.source = None;
        }
    }
}

/// Shows an instance `update_gltf` spawned hidden, with the commands queued before it applied.
fn reveal(commands: &mut Commands, instance: InstanceId) {
    commands.queue(move |world: &mut World| {
        world.resource_scope(|world, mut spawner: Mut<SceneSpawner>| {
            spawner.reveal_instance_sync(world, instance);
        });
    });
}

pub const GLTF_LOADING: &str = "gltfs loading";

#[derive(Component)]
pub struct GltfLoadingCount(pub usize);

fn check_gltfs_ready(
    mut commands: Commands,
    mut scenes: Query<(
        Entity,
        &mut RendererSceneContext,
        Option<&mut GltfLoadingCount>,
    )>,
    unready_gltfs: Query<&SceneEntity, (With<GltfDefinition>, Without<GltfProcessed>)>,
) {
    let mut unready_scenes = HashMap::<Entity, usize>::default();

    for ent in &unready_gltfs {
        *unready_scenes.entry(ent.root).or_default() += 1;
    }

    for (root, mut context, maybe_count) in scenes.iter_mut() {
        if context.tick_number <= 5 {
            if let Some(n) = unready_scenes.get(&root) {
                debug!("{root:?} blocked on gltfs");
                context.blocked.insert(GLTF_LOADING);
                if let Some(mut count) = maybe_count {
                    count.0 = *n;
                } else {
                    commands.entity(root).try_insert(GltfLoadingCount(*n));
                }
                continue;
            }
        }

        context.blocked.remove(GLTF_LOADING);
        if let Some(mut count) = maybe_count {
            count.0 = 0;
        }
    }
}

// debug show the gltf graph
#[allow(deprecated)]
fn _node_graph(
    scene_entity_query: &Query<(
        Entity,
        Option<&Name>,
        Option<&Children>,
        Option<&SkinnedMesh>,
        &Transform,
    )>,
    root: Entity,
) -> String {
    let mut graph_nodes = HashMap::new();
    let mut graph = petgraph::Graph::<_, ()>::new();
    let mut to_check = vec![root];

    while let Some(ent) = to_check.pop() {
        debug!("current: {ent:?}, to_check: {to_check:?}");
        let Ok((ent, name, maybe_children, maybe_skinned, transform)) = scene_entity_query.get(ent)
        else {
            return "?".to_owned();
        };

        let graph_node = *graph_nodes.entry(ent).or_insert_with(|| {
            graph.add_node(format!(
                "{ent:?}:{:?} {} [{:?}] ",
                name,
                if maybe_skinned.is_some() { "(*)" } else { "" },
                transform.scale
            ))
        });

        if let Some(children) = maybe_children {
            let sorted_children_with_name: BTreeMap<_, _> = children
                .iter()
                .map(|c| {
                    (
                        scene_entity_query
                            .get(c)
                            .map(|q| q.1.map(|name| name.as_str().to_owned()))
                            .unwrap_or(Some(String::from("?"))),
                        (
                            c,
                            scene_entity_query
                                .get(c)
                                .map(|(_, _, _, skin, _)| skin.is_some())
                                .unwrap_or(false),
                            scene_entity_query
                                .get(c)
                                .map(|(_, _, _, _, t)| t.scale)
                                .unwrap_or(Vec3::ZERO),
                        ),
                    )
                })
                .collect();

            to_check.extend(sorted_children_with_name.values().map(|(ent, ..)| *ent));
            for (child_id, (child_ent, is_skinned, child_scale)) in
                sorted_children_with_name.into_iter()
            {
                let child_graph_node = *graph_nodes.entry(child_ent).or_insert_with(|| {
                    graph.add_node(format!(
                        "{child_ent:?}:{:?} {} [{:?}]",
                        child_id,
                        if is_skinned { "(*)" } else { "" },
                        child_scale
                    ))
                });
                graph.add_edge(graph_node, child_graph_node, ());
            }
        }
    }

    let dot = petgraph::dot::Dot::with_config(&graph, &[petgraph::dot::Config::EdgeNoLabel]);
    format!("{dot:?}")
}

/// A mesh's collision shape, or a small placeholder for a mesh with no positions.
fn collider_shape(mesh_data: &Mesh) -> SharedShape {
    mesh_to_parry_shape(mesh_data).unwrap_or_else(|| {
        warn!("gltf mesh has no positions; using placeholder collider");
        SharedShape::ball(0.01)
    })
}

/// Returns None when the mesh has no POSITION attribute — a crafted glTF can produce
/// such a primitive (the lenient fork loader accepts accessors with no bufferView), and
/// panicking here would abort the shared engine and every co-tenant scene.
pub fn mesh_to_parry_shape(mesh_data: &Mesh) -> Option<SharedShape> {
    // create collider shape
    let VertexAttributeValues::Float32x3(positions_ref) =
        mesh_data.attribute(Mesh::ATTRIBUTE_POSITION)?
    else {
        warn!("gltf collider mesh POSITION is not Float32x3; skipping");
        return None;
    };

    let positions_parry: Vec<_> = positions_ref
        .iter()
        .map(|pos| Point::from([pos[0] as f64, pos[1] as f64, pos[2] as f64]))
        .collect();

    let indices: Vec<u32> = match mesh_data.indices() {
        None => (0..positions_ref.len() as u32).collect(),
        Some(Indices::U16(ixs)) => ixs.iter().map(|ix| *ix as u32).collect(),
        Some(Indices::U32(ixs)) => ixs.to_vec(),
    };
    // parry indexes vertices directly (TriMesh::triangle) and its builder rejects only
    // empty index buffers, so a triangle pointing past the position count panics inside
    // trimesh_with_flags rather than erroring. drop those triangles.
    let vertex_count = positions_ref.len() as u32;
    let total_triangles = indices.len() / 3;
    let indices_parry: Vec<[u32; 3]> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|chunk| chunk.iter().all(|ix| *ix < vertex_count))
        .copied()
        .collect();
    if indices_parry.len() < total_triangles {
        warn!(
            "gltf collider mesh: dropped {} triangle(s) indexing past {vertex_count} vertices",
            total_triangles - indices_parry.len()
        );
    }

    Some(
        SharedShape::trimesh_with_flags(
            positions_parry,
            indices_parry,
            TriMeshFlags::DELETE_DEGENERATE_TRIANGLES
                | TriMeshFlags::DELETE_DUPLICATE_TRIANGLES
                | TriMeshFlags::MERGE_DUPLICATE_VERTICES,
        )
        .unwrap_or_else(|_| {
            warn!("empty indices, can't generate collider");
            SharedShape::ball(0.01)
        }),
    )
}

#[derive(Component, Debug)]
pub struct GltfNodeModifiers(PbGltfNodeModifiers);

#[derive(Component)]
pub struct RetryNodeModifiers;

impl From<PbGltfNodeModifiers> for GltfNodeModifiers {
    fn from(value: PbGltfNodeModifiers) -> Self {
        Self(value)
    }
}

fn debug_modifiers(
    mut commands: Commands,
    q: Query<
        (&GltfNodeModifiers, &GltfProcessed, Option<&GltfDefinition>),
        Or<(Changed<GltfNodeModifiers>, Changed<GltfProcessed>)>,
    >,
    child_nodes: Query<
        (
            Option<&MeshMaterial3d<SceneMaterial>>,
            Option<&HiddenMaterial>,
        ),
        With<Mesh3d>,
    >,
    removed_q: Query<&GltfProcessed>,
    mut removed_components: RemovedComponents<GltfNodeModifiers>,
    scene_materials: Res<Assets<SceneMaterial>>,
) {
    // reset to the gltf default: unlit materials don't cast shadows
    let reset_shadows = |commands: &mut Commands, child: Entity| {
        let original_material = child_nodes
            .get(child)
            .ok()
            .and_then(|(material, hidden)| hidden.map(|hidden| &hidden.0).or(material));
        if original_material
            .and_then(|material| scene_materials.get(material))
            .is_some_and(|material| material.base.unlit)
        {
            commands.entity(child).try_insert(NotShadowCaster);
        } else {
            commands.entity(child).try_remove::<NotShadowCaster>();
        }
        commands.entity(child).try_remove::<ShadowCasterOverride>();
    };

    fn path_matches(node: &[&str], modifier: &[String]) -> bool {
        !modifier.is_empty()
            && node.windows(modifier.len()).any(|window| {
                window
                    .iter()
                    .zip(modifier)
                    .all(|(node, modifier)| node == modifier)
            })
    }

    // Legacy primitive alias: Cube1_4 can refer to Cube1/Primitive4.
    fn path_subsegments(segment: &str) -> Vec<String> {
        let Some(last_underscore) = segment.rfind('_') else {
            return vec![segment.to_owned()];
        };

        let Ok(number) = segment[last_underscore + 1..].parse::<usize>() else {
            return vec![segment.to_owned()];
        };

        vec![
            segment[..last_underscore].to_owned(),
            format!("Primitive{number}"),
        ]
    }

    for (modifiers, processed, def) in q {
        let node_paths = processed
            .named_nodes
            .iter()
            .map(|(path, child)| {
                (
                    *child,
                    path.split('/')
                        .filter(|segment| !segment.is_empty())
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();

        let mut modifiers = modifiers
            .0
            .modifiers
            .iter()
            .map(|modifier| {
                let path = if modifier.path.is_empty() {
                    None
                } else {
                    let literal = modifier
                        .path
                        .split('/')
                        .filter(|segment| !segment.is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    // Numbered suffixes can be authored node names, not primitive aliases.
                    // Prefer a literal hierarchy match before translating importer names.
                    Some(
                        if node_paths
                            .iter()
                            .any(|(_, path)| path_matches(path, &literal))
                        {
                            literal
                        } else {
                            literal
                                .iter()
                                .flat_map(|segment| path_subsegments(segment))
                                .collect()
                        },
                    )
                };

                (path, (modifier.cast_shadows, &modifier.material))
            })
            .collect::<Vec<_>>();

        // sort by segment length to apply most specific last
        modifiers.sort_by_key(|(path, _)| {
            path.as_ref()
                .map(|path| {
                    (
                        path.len(),
                        path.iter().map(|segment| segment.len()).sum::<usize>(),
                    )
                })
                .unwrap_or_default()
        });

        let mut unused = modifiers
            .iter()
            .flat_map(|(path, _)| path)
            .collect::<HashSet<_>>();

        for (child, node_path_components) in &node_paths {
            let Ok((existing_material, existing_hidden)) = child_nodes.get(*child) else {
                continue;
            };

            reset_shadows(&mut commands, *child);

            let mut material_modified = false;
            for (modifier_path, (shadows, maybe_material)) in
                modifiers.iter().filter(|(modifier_path_components, _)| {
                    modifier_path_components
                        .as_ref()
                        .is_none_or(|modifier_path_components| {
                            path_matches(node_path_components, modifier_path_components)
                        })
                })
            {
                if let Some(modifier_path) = modifier_path {
                    unused.remove(modifier_path);
                }

                if let Some(shadows) = shadows {
                    commands
                        .entity(*child)
                        .try_insert(ShadowCasterOverride(*shadows));
                    if *shadows {
                        commands.entity(*child).try_remove::<NotShadowCaster>();
                    } else {
                        commands.entity(*child).try_insert(NotShadowCaster);
                    }
                }

                if let Some(material) = maybe_material {
                    material_modified = true;
                    if let (Some(existing), None) = (existing_material, existing_hidden) {
                        commands
                            .entity(*child)
                            .try_insert(HiddenMaterial(existing.clone()));
                    }
                    commands
                        .entity(*child)
                        .try_insert(PbMaterialComponent(material.clone()));
                }
            }

            if !material_modified {
                commands
                    .entity(*child)
                    .try_remove::<(HiddenMaterial, PbMaterialComponent)>();

                if let Ok((_, Some(prev_material))) = child_nodes.get(*child) {
                    commands.entity(*child).try_insert(prev_material.0.clone());
                }
            }
        }

        if !unused.is_empty() {
            warn!(
                "no match for gltf modifiers {unused:?} in nodes {:?} from {:?}",
                processed.named_nodes.keys().collect::<Vec<_>>(),
                def.map(|d| &d.0.src)
            )
        }
    }

    for removed in removed_components.read() {
        let Ok(processed) = removed_q.get(removed) else {
            continue;
        };

        for (_, child) in processed.named_nodes.iter() {
            reset_shadows(&mut commands, *child);
            commands
                .entity(*child)
                .try_remove::<(HiddenMaterial, PbMaterialComponent)>();
            if let Ok((_, Some(prev_material))) = child_nodes.get(*child) {
                commands.entity(*child).try_insert(prev_material.0.clone());
            }
        }
    }
}

#[derive(Component)]
pub struct GltfNodeRequest(String);

impl From<PbGltfNode> for GltfNodeRequest {
    fn from(value: PbGltfNode) -> Self {
        GltfNodeRequest(value.path)
    }
}

#[derive(Component)]
pub struct GltfNodeRequestRetry;
#[derive(Component)]
pub struct SceneNodeLink {
    gltf_entity: Entity,
    gltf_parent: Entity,
    scene_parent: (Entity, SceneEntityId),
}
#[derive(Component)]
pub struct RendererNodeLink(Entity);

#[derive(Debug)]
pub enum GltfLinkState<'a> {
    Pending,
    Failed(&'static str),
    Ready {
        gltf_entity: Entity,
        src: &'a str,
        gltf_node_parent: Entity,
        scene_parent: (Entity, SceneEntityId),
    },
}

#[derive(Component)]
pub struct HiddenMaterial(MeshMaterial3d<SceneMaterial>);

#[derive(Component)]
pub struct HiddenCollider<T: ColliderType>(MeshCollider<T>);

#[derive(Component)]
pub struct HiddenPointLight(PointLight);

#[derive(Component)]
pub struct HiddenSpotLight(SpotLight);

fn expose_gltfs(
    mut commands: Commands,
    new_links: Query<
        (Entity, &SceneEntity, &GltfNodeRequest, &ChildOf),
        Or<(
            Changed<GltfNodeRequest>,
            Changed<ChildOf>,
            With<GltfNodeRequestRetry>,
        )>,
    >,
    parents: Query<(
        Option<&GltfDefinition>,
        Option<&GltfProcessed>,
        Option<&GltfNodeRequest>,
        &SceneEntity,
        &ChildOf,
    )>,
    already_linked: Query<&RendererNodeLink>,
    mut scenes: Query<&mut RendererSceneContext>,
    mut removed: RemovedComponents<GltfNodeRequest>,
    node_data: Query<(
        Option<&MeshMaterial3d<SceneMaterial>>,
        Option<&GltfMaterialName>,
        Option<&Mesh3d>,
        Option<&SkinnedMesh>,
        Option<&MeshCollider<CtCollider>>,
        Option<&MeshCollider<CtTrigger>>,
        Option<&Name>,
        Option<&PointLight>,
        Option<&SpotLight>,
    )>,
    mats: Res<Assets<SceneMaterial>>,
    images: Res<Assets<Image>>,
) {
    for e in removed.read() {
        if let Ok(mut commands) = commands.get_entity(e) {
            commands.remove::<SceneNodeLink>();
        }
    }

    for (ent, scene_ent, req, parent) in new_links.iter() {
        commands.entity(ent).remove::<SceneNodeLink>();

        let mut parent = parent.parent();
        let mut scene_parent = None; // (gltf_path, entity, scene_entity_id)
        let state = loop {
            // walk up parents until we find a gltf container
            let Ok((maybe_gltf, maybe_processed, maybe_parent_request, scene_entity, next)) =
                parents.get(parent)
            else {
                break GltfLinkState::Failed(
                    "GltfNode is not a child of an entity with a GltfContainer or GltfNode",
                );
            };

            if maybe_parent_request.is_none() && maybe_gltf.is_none() {
                break GltfLinkState::Failed(
                    "GltfNode is not a child of an entity with a GltfContainer or GltfNode",
                );
            }

            if let Some(parent_request) = maybe_parent_request {
                // record scene parent
                if scene_parent.is_none() {
                    scene_parent = Some((parent_request.0.clone(), parent, scene_entity.id));
                }
            }

            if let Some(processed) = maybe_processed {
                commands.entity(ent).remove::<GltfNodeRequestRetry>();

                if processed.instance_id.is_none() {
                    // gltf didn't load
                    break GltfLinkState::Failed("Gltf failed to load");
                }

                // gltf loaded, try and get the named node
                let target = processed.named_nodes.get(&req.0).copied();
                match target {
                    None => {
                        warn!("no match for {:?} in {:?}", req.0, processed.named_nodes);
                        break GltfLinkState::Failed("requested node name not found in gtlf");
                    }
                    Some(t) => {
                        if already_linked.get(t).is_ok() {
                            break GltfLinkState::Failed("duplicate node name requested");
                        }

                        // make sure the new linked node is a child of the gltf parent (if any)
                        let gltf_node_parent = if let Some((parent_path, ..)) =
                            scene_parent.as_ref()
                        {
                            if req.0.strip_prefix(parent_path).is_none() {
                                break GltfLinkState::Failed(
                                    "requested GltfNode is not a descendent of the parent GltfNode",
                                );
                            }

                            let Some(parent_node) = processed.named_nodes.get(parent_path) else {
                                break GltfLinkState::Failed(
                                    "requested GltfNode parent GltfNode not found",
                                );
                            };

                            *parent_node
                        } else {
                            parent
                        };

                        break GltfLinkState::Ready {
                            gltf_entity: t,
                            src: &maybe_gltf.unwrap().0.src,
                            gltf_node_parent,
                            scene_parent: scene_parent
                                .map(|(_, scene_entity, scene_entity_id)| {
                                    (scene_entity, scene_entity_id)
                                })
                                .unwrap_or((parent, scene_entity.id)),
                        };
                    }
                }
            }

            if maybe_gltf.is_some() {
                // this is the gltf but it's not ready yet
                commands.entity(ent).try_insert(GltfNodeRequestRetry);
                break GltfLinkState::Pending;
            }

            // otherwise keep checking parents
            parent = next.parent();
        };

        let Ok(mut scene) = scenes.get_mut(scene_ent.root) else {
            warn!("no scene");
            continue;
        };

        match state {
            GltfLinkState::Pending => {
                scene.update_crdt(
                    SceneComponentId::GLTF_NODE_STATE,
                    CrdtType::LWW_ANY,
                    scene_ent.id,
                    &PbGltfNodeState {
                        state: GltfNodeStateValue::GnsvPending as i32,
                        error: None,
                    },
                );
            }
            GltfLinkState::Failed(err) => {
                scene.update_crdt(
                    SceneComponentId::GLTF_NODE_STATE,
                    CrdtType::LWW_ANY,
                    scene_ent.id,
                    &PbGltfNodeState {
                        state: GltfNodeStateValue::GnsvFailed as i32,
                        error: Some(err.to_owned()),
                    },
                );
            }
            GltfLinkState::Ready {
                gltf_entity,
                src,
                gltf_node_parent: gltf_parent,
                scene_parent,
            } => {
                scene.update_crdt(
                    SceneComponentId::GLTF_NODE_STATE,
                    CrdtType::LWW_ANY,
                    scene_ent.id,
                    &PbGltfNodeState {
                        state: GltfNodeStateValue::GnsvReady as i32,
                        error: None,
                    },
                );

                let Ok(mut target_commands) = commands.get_entity(gltf_entity) else {
                    warn!("gltf node entity not found");
                    continue;
                };

                debug!("adding");
                debug!("link");
                target_commands.try_insert(RendererNodeLink(ent));

                let (
                    maybe_material,
                    maybe_mat_name,
                    maybe_mesh,
                    maybe_skin,
                    maybe_collider,
                    maybe_trigger,
                    maybe_name,
                    maybe_point,
                    maybe_spot,
                ) = node_data.get(gltf_entity).unwrap_or_default();

                if let Some(mesh) = maybe_mesh {
                    debug!("link mesh");
                    commands.entity(ent).try_insert(mesh.clone());
                    // write to scene
                    scene.update_crdt(
                        SceneComponentId::MESH_RENDERER,
                        CrdtType::LWW_ANY,
                        scene_ent.id,
                        &PbMeshRenderer {
                            mesh: Some(pb_mesh_renderer::Mesh::Gltf(pb_mesh_renderer::GltfMesh {
                                gltf_src: src.to_owned(),
                                name: maybe_name
                                    .map(|n| n.to_string())
                                    .unwrap_or_else(|| "???".to_owned()),
                            })),
                        },
                    );
                }
                if let Some(skin) = maybe_skin {
                    debug!("link skin");
                    commands.entity(ent).try_insert(skin.clone());
                }
                if let Some(collider) = maybe_collider {
                    debug!("link collider");
                    // hide
                    commands
                        .entity(gltf_entity)
                        .remove::<MeshCollider<CtCollider>>()
                        .try_insert(HiddenCollider::<CtCollider>(collider.clone()));
                    // copy
                    commands.entity(ent).try_insert(collider.clone());
                    // write to scene
                    scene.update_crdt(
                        SceneComponentId::MESH_COLLIDER,
                        CrdtType::LWW_ANY,
                        scene_ent.id,
                        &PbMeshCollider {
                            collision_mask: Some(collider.collision_mask),
                            mesh: Some(pb_mesh_collider::Mesh::Gltf(pb_mesh_collider::GltfMesh {
                                gltf_src: src.to_owned(),
                                name: collider
                                    .mesh_name
                                    .clone()
                                    .unwrap_or_else(|| "???".to_owned()),
                            })),
                        },
                    );
                }
                if let Some(trigger) = maybe_trigger {
                    debug!("link trigger");
                    // hide
                    commands
                        .entity(gltf_entity)
                        .remove::<MeshCollider<CtTrigger>>()
                        .try_insert(HiddenCollider::<CtTrigger>(trigger.clone()));
                    // copy
                    commands.entity(ent).try_insert(trigger.clone());
                    // write to scene
                    // TODO: extend protocol to allow Gltf type for triggers

                    // scene.update_crdt(
                    //     SceneComponentId::TRIGGER_AREA,
                    //     CrdtType::LWW_ANY,
                    //     scene_ent.id,
                    //     &PbMeshCollider {
                    //         collision_mask: Some(trigger.collision_mask),
                    //         mesh: Some(pb_mesh_collider::Mesh::Gltf(pb_mesh_collider::GltfMesh {
                    //             gltf_src: src.to_owned(),
                    //             name: trigger
                    //                 .mesh_name
                    //                 .clone()
                    //                 .unwrap_or_else(|| "???".to_owned()),
                    //         })),
                    //     },
                    // )
                }
                if let Some(material) = maybe_material {
                    debug!("link material ({} / {:?})", src, maybe_mat_name);
                    // hide
                    commands
                        .entity(gltf_entity)
                        .remove::<MeshMaterial3d<SceneMaterial>>()
                        .try_insert(HiddenMaterial(material.clone()));
                    // copy
                    commands.entity(ent).try_insert(material.clone());
                    // set base
                    let base = mats.get(material.id()).unwrap();
                    if base.base.unlit {
                        commands.entity(ent).try_insert(NotShadowCaster);
                    } else {
                        commands.entity(ent).try_remove::<NotShadowCaster>();
                    }
                    commands.entity(ent).try_insert(BaseMaterial {
                        material: base.base.clone(),
                        gltf: src.to_owned(),
                        name: maybe_mat_name.unwrap().0.clone(),
                    });

                    // write to scene
                    scene.update_crdt(
                        SceneComponentId::MATERIAL,
                        CrdtType::LWW_ANY,
                        scene_ent.id,
                        &PbMaterial {
                            material: Some(dcl_material_from_standard_material(
                                &base.base, &images,
                            )),
                            gltf: maybe_mat_name.map(|name| pb_material::GltfMaterial {
                                gltf_src: src.to_owned(),
                                name: name.0.clone(),
                            }),
                        },
                    );
                }

                if let Some(point) = maybe_point {
                    debug!("link point light ({})", src);
                    // hide
                    commands
                        .entity(gltf_entity)
                        .remove::<PointLight>()
                        .try_insert(HiddenPointLight(*point));
                    // copy
                    commands.entity(ent).try_insert(LightSource {
                        enabled: true,
                        intensity: Some(point.intensity / (4.0 * PI)),
                        shadow: Some(true),
                        color: Some(point.color),
                        ..Default::default()
                    });
                    // write to scene
                    scene.update_crdt(
                        SceneComponentId::LIGHT_SOURCE,
                        CrdtType::LWW_ANY,
                        scene_ent.id,
                        &PbLightSource {
                            active: None,
                            intensity: Some(point.intensity / (4.0 * PI)),
                            shadow: Some(true),
                            color: Some(point.color.convert_srgb()),
                            r#type: Some(pb_light_source::Type::Point(pb_light_source::Point {})),
                            range: Some(point.range),
                            shadow_mask_texture: None,
                        },
                    );
                }

                if let Some(spot) = maybe_spot {
                    debug!("link spot light ({})", src);
                    // hide
                    commands
                        .entity(gltf_entity)
                        .remove::<SpotLight>()
                        .try_insert(HiddenSpotLight(*spot));
                    // copy
                    commands.entity(ent).try_insert((LightSource {
                        enabled: true,
                        intensity: Some(spot.intensity / (4.0 * PI)),
                        shadow: Some(true),
                        color: Some(spot.color),
                        spotlight_angles: Some((
                            (spot.inner_angle * 360.0 / TAU),
                            (spot.outer_angle * 360.0 / TAU),
                        )),
                        ..Default::default()
                    },));
                    // write to scene
                    scene.update_crdt(
                        SceneComponentId::LIGHT_SOURCE,
                        CrdtType::LWW_ANY,
                        scene_ent.id,
                        &PbLightSource {
                            active: None,
                            intensity: Some(spot.intensity / (4.0 * PI)),
                            shadow: Some(true),
                            color: Some(spot.color.convert_srgb()),
                            r#type: Some(pb_light_source::Type::Spot(pb_light_source::Spot {
                                inner_angle: Some(spot.inner_angle * 360.0 / TAU),
                                outer_angle: Some(spot.outer_angle * 360.0 / TAU),
                            })),
                            range: Some(spot.range),
                            shadow_mask_texture: None,
                        },
                    );
                }

                commands.entity(ent).try_insert(SceneNodeLink {
                    gltf_entity,
                    gltf_parent,
                    scene_parent,
                });
            }
        }
    }
}

fn update_gltf_linked_transforms(
    mut commands: Commands,
    gltf_nodes: Query<(
        Entity,
        &RendererNodeLink,
        &ContainerEntity,
        &ChildOf,
        Option<&HiddenMaterial>,
        Option<&HiddenCollider<CtCollider>>,
        Option<&HiddenCollider<CtTrigger>>,
        Option<&HiddenPointLight>,
        Option<&HiddenSpotLight>,
    )>,
    scene_nodes: Query<(&SceneEntity, Ref<Transform>, &ChildOf, &SceneNodeLink)>,
    mut scenes: Query<&mut RendererSceneContext>,
    gt_helper: TransformHelperPub,
    mut stored_transforms_and_parents: Local<HashMap<Entity, (Transform, Vec<Entity>)>>,
) {
    let mut prev_transforms_and_parents = std::mem::take(&mut *stored_transforms_and_parents);

    #[derive(Clone)]
    struct UpdateData {
        state: MoveState,
        gltf_parent: Entity,
        scene_entity: Entity,
        scene_entity_id: SceneEntityId,
        scene: Entity,
        transform_root: Entity,
        scene_parent_scene_id: SceneEntityId,
        root_relative_transform: Transform,
    }

    #[derive(Clone, PartialEq, Debug)]
    enum MoveState {
        Anim,
        Scene,
    }

    let mut node_movement_state = HashMap::new();

    // init parents and positions, check for changes
    for (
        gltf_entity,
        link,
        container,
        parent,
        maybe_hidden_material,
        maybe_hidden_collider,
        maybe_hidden_trigger,
        maybe_hidden_point,
        maybe_hidden_spot,
    ) in gltf_nodes.iter()
    {
        let unlink = |gltf_entity: Entity, commands: &mut Commands| {
            // scene link removed, reset
            commands.entity(gltf_entity).remove::<RendererNodeLink>();
            // unhide
            if let Some(hidden) = maybe_hidden_material {
                commands
                    .entity(gltf_entity)
                    .remove::<HiddenMaterial>()
                    .try_insert(hidden.0.clone());
            }
            if let Some(hidden) = maybe_hidden_collider {
                commands
                    .entity(gltf_entity)
                    .remove::<HiddenCollider<CtCollider>>()
                    .try_insert(hidden.0.clone());
            }
            if let Some(hidden) = maybe_hidden_trigger {
                commands
                    .entity(gltf_entity)
                    .remove::<HiddenCollider<CtTrigger>>()
                    .try_insert(hidden.0.clone());
            }
            if let Some(hidden) = maybe_hidden_point {
                commands
                    .entity(gltf_entity)
                    .remove::<HiddenPointLight>()
                    .try_insert(hidden.0);
            }
            if let Some(hidden) = maybe_hidden_spot {
                commands
                    .entity(gltf_entity)
                    .remove::<HiddenSpotLight>()
                    .try_insert(hidden.0);
            }
        };

        let Ok((scene_entity_id, scene_transform, scene_parent, scene_link)) =
            scene_nodes.get(link.0)
        else {
            unlink(gltf_entity, &mut commands);
            warn!("no scene node");
            continue;
        };

        if scene_parent.parent() != scene_link.scene_parent.0 {
            unlink(gltf_entity, &mut commands);
            warn!("linked entity moved out of container");
            continue;
        }

        match prev_transforms_and_parents.remove(&gltf_entity) {
            Some((prev_transform, parents)) => {
                let Ok(gltf_root_relative_transform) = gt_helper.compute_relative_transform(
                    gltf_entity,
                    Some(scene_link.gltf_parent),
                    None,
                    None,
                ) else {
                    warn!("failed to get gt");
                    continue;
                };
                debug!("[{gltf_entity:?}] rrt {gltf_root_relative_transform:?}");
                debug!("[{gltf_entity:?}] prev: {prev_transform:?}");
                let update = if prev_transform != gltf_root_relative_transform {
                    Some((MoveState::Anim, gltf_root_relative_transform))
                } else if scene_transform.is_changed() && prev_transform != *scene_transform {
                    Some((MoveState::Scene, *scene_transform))
                } else {
                    None
                };

                if let Some((state, root_relative_transform)) = update {
                    node_movement_state.insert(
                        gltf_entity,
                        UpdateData {
                            state,
                            root_relative_transform,
                            gltf_parent: parent.parent(),
                            scene_entity: link.0,
                            scene_entity_id: scene_entity_id.id,
                            scene: container.root,
                            transform_root: scene_link.gltf_parent,
                            scene_parent_scene_id: scene_link.scene_parent.1,
                        },
                    );
                    stored_transforms_and_parents
                        .insert(gltf_entity, (root_relative_transform, parents));
                } else {
                    stored_transforms_and_parents.insert(gltf_entity, (prev_transform, parents));
                }
            }
            None => {
                debug!("new link {gltf_entity:?}");
                let mut parents = Vec::default();
                let Ok(root_relative_transform) = gt_helper.compute_relative_transform(
                    gltf_entity,
                    Some(scene_link.gltf_parent),
                    None,
                    Some(&mut parents),
                ) else {
                    warn!("failed to get ancestors");
                    continue;
                };
                stored_transforms_and_parents
                    .insert(gltf_entity, (root_relative_transform, parents));
                node_movement_state.insert(
                    gltf_entity,
                    UpdateData {
                        state: MoveState::Anim,
                        root_relative_transform,
                        gltf_parent: parent.parent(),
                        scene_entity: link.0,
                        scene_entity_id: scene_entity_id.id,
                        scene: container.root,
                        transform_root: scene_link.gltf_parent,
                        scene_parent_scene_id: scene_link.scene_parent.1,
                    },
                );
            }
        }
    }

    let mut updated_transforms = HashMap::new();

    // update
    while !node_movement_state.is_empty() {
        node_movement_state = node_movement_state
            .clone()
            .into_iter()
            .filter_map(|(gltf_ent, data)| {
                match data.state {
                    MoveState::Anim => {
                        // update scene / scene entity
                        let Ok(mut scene) = scenes.get_mut(data.scene) else {
                            warn!("no scene");
                            return None;
                        };

                        scene.update_crdt(
                            SceneComponentId::TRANSFORM,
                            CrdtType::LWW_ANY,
                            data.scene_entity_id,
                            &DclTransformAndParent::from_bevy_transform_and_parent(
                                &data.root_relative_transform, // transform relative to container root
                                data.scene_parent_scene_id,
                            ),
                        );

                        debug!("[{gltf_ent:?}] r -> s {:?}", data.root_relative_transform);
                        commands.entity(data.scene_entity).modify_component(
                            move |t: &mut Transform| *t = data.root_relative_transform,
                        );

                        None
                    }
                    MoveState::Scene => {
                        let parents = &stored_transforms_and_parents.get(&gltf_ent).unwrap().1;
                        for parent in parents.iter() {
                            if node_movement_state.get(parent).is_some() {
                                // retain till all parents are processed
                                return Some((gltf_ent, data));
                            }
                        }

                        // update gltf entity
                        let Ok(parent_transform) = gt_helper
                            .compute_global_transform_with_overrides(
                                data.gltf_parent,
                                Some(data.transform_root),
                                &updated_transforms,
                            )
                        else {
                            return None;
                        };
                        let gltf_node_transform =
                            GlobalTransform::from(data.root_relative_transform)
                                .reparented_to(&parent_transform);

                        updated_transforms.insert(gltf_ent, gltf_node_transform);

                        commands
                            .entity(gltf_ent)
                            .modify_component(move |t: &mut Transform| *t = gltf_node_transform);

                        debug!("[{gltf_ent:?}] s -> r {:?}", gltf_node_transform);

                        // and update stored state with the rrt we will compute next frame, to avoid rounding errors
                        let Ok(gltf_root_relative) = gt_helper.compute_relative_transform(
                            gltf_ent,
                            Some(data.transform_root),
                            Some(&updated_transforms),
                            None,
                        ) else {
                            return None;
                        };
                        stored_transforms_and_parents.get_mut(&gltf_ent).unwrap().0 =
                            gltf_root_relative;
                        None
                    }
                }
            })
            .collect();
    }
}

fn update_gltf_linked_visibility(
    mut gltf_nodes: Query<&mut Visibility, With<RendererNodeLink>>,
    scene_nodes: Query<
        (&SceneNodeLink, &Visibility),
        (
            Without<RendererNodeLink>,
            Or<(Changed<Visibility>, Changed<SceneNodeLink>)>,
        ),
    >,
) {
    for (link, vis) in scene_nodes.iter() {
        if let Ok(mut target_vis) = gltf_nodes.get_mut(link.gltf_entity) {
            *target_vis = *vis;
        }
    }
}

#[cfg(test)]
mod processing_tests;

#[cfg(test)]
mod modifier_tests;

#[cfg(test)]
mod tests {
    use bevy::scene::{ScenePlugin, SceneSpawner};

    use super::*;

    // an app with the gltf instance observer and a spawned one-entity scene instance
    // under `parent`
    fn setup() -> (App, Entity, InstanceId) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), ScenePlugin));
        app.add_observer(clear_stale_instance);

        let mut scene_world = World::new();
        scene_world.spawn_empty();
        let h_scene = app
            .world_mut()
            .resource_mut::<Assets<Scene>>()
            .add(Scene::new(scene_world));

        let parent = app.world_mut().spawn_empty().id();
        let instance = app
            .world_mut()
            .resource_mut::<SceneSpawner>()
            .spawn_as_child(h_scene, parent);
        app.update();
        assert!(app
            .world()
            .resource::<SceneSpawner>()
            .instance_is_ready(instance));

        (app, parent, instance)
    }

    #[test]
    fn ready_instance_is_released_when_replaced() {
        let (mut app, parent, instance) = setup();
        let scene_ent = app
            .world()
            .resource::<SceneSpawner>()
            .iter_instance_entities(instance)
            .next()
            .unwrap();
        app.world_mut()
            .entity_mut(parent)
            .insert(GltfReady(instance));

        app.world_mut().entity_mut(parent).remove::<GltfReady>();

        assert!(!app
            .world()
            .resource::<SceneSpawner>()
            .instance_is_ready(instance));
        assert!(app.world().get_entity(scene_ent).is_err());
        assert!(app.world().get_entity(parent).is_ok());
    }

    #[test]
    fn an_unnamed_animation_is_played_by_the_name_its_scene_is_told() {
        let mut clips = Assets::<AnimationClip>::default();
        let mut clip = || clips.add(AnimationClip::default());
        let (unnamed, walk) = (clip(), clip());
        // a name from the file that the next, unnamed animation is told too
        let (taken, also_unnamed) = (clip(), clip());
        // two animations with one name: the file's name map holds the second
        let (run, run_again) = (clip(), clip());
        let animations = [
            unnamed.clone(),
            walk.clone(),
            taken.clone(),
            also_unnamed,
            run,
            run_again.clone(),
        ];
        let named_animations = HashMap::from_iter([
            ("Walk".into(), walk.clone()),
            ("Animation3".into(), taken.clone()),
            ("Run".into(), run_again.clone()),
        ]);
        let told = [
            "Animation0",
            "Walk",
            "Animation3",
            "Animation3",
            "Run",
            "Run",
        ]
        .map(str::to_owned);

        let mut graph = AnimationGraph::new();
        let table = clip_table(&mut graph, &animations, &named_animations, &told, |clip| {
            if *clip == walk {
                2.0
            } else {
                1.0
            }
        });

        let clip_of = |node: AnimationNodeIndex| match &graph.get(node).unwrap().node_type {
            bevy::animation::graph::AnimationNodeType::Clip(clip) => clip.clone(),
            _ => panic!("not a clip node"),
        };
        // every name the scene is told, and no other
        let mut names: Vec<_> = table.named.keys().cloned().collect();
        names.sort();
        assert_eq!(names, ["Animation0", "Animation3", "Run", "Walk"]);
        assert_eq!(clip_of(table.named["Animation0"].0), unnamed);
        assert_eq!(table.named["Walk"].1, 2.0);
        assert_eq!(clip_of(table.named["Walk"].0), walk);
        assert_eq!(clip_of(table.named["Animation3"].0), taken);
        assert_eq!(clip_of(table.named["Run"].0), run_again);
        assert_eq!(clip_of(table.default.unwrap()), unnamed);
    }

    #[test]
    fn instance_is_released_on_despawn() {
        let (mut app, parent, instance) = setup();

        app.world_mut().entity_mut(parent).despawn();
        app.update();

        assert!(!app
            .world()
            .resource::<SceneSpawner>()
            .instance_is_ready(instance));
    }
}
