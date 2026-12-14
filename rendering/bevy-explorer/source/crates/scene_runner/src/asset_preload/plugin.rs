use std::path::PathBuf;

use bevy::{
    asset::{
        io::AssetReaderError, AssetLoadError, RecursiveDependencyLoadState,
        RenderAssetTransferPriority,
    },
    ecs::relationship::Relationship,
    gltf::{Gltf, GltfLoaderSettings},
    prelude::*,
};
use common::{
    debug_panic,
    structs::{MonotonicTimestamp, NoRenderApp},
};
use dcl_component::{
    proto_components::sdk::components::{
        common::LoadingState, PbAssetLoad, PbAssetLoadLoadingState,
    },
    SceneComponentId,
};
use dcl_types::interface::{ComponentPosition, CrdtType};
use ipfs::{
    ipfs_path::{IpfsPath, IpfsType},
    IpfsAssetServer,
};

use crate::{
    asset_preload::AssetLoad,
    renderer_context::RendererSceneContext,
    update_world::{gltf_container::scene_gltf_loader_settings, AddCrdtInterfaceExt},
    ContainerEntity,
};

pub struct AssetPreloadPlugin;

impl Plugin for AssetPreloadPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MonotonicTimestamp<PbAssetLoadLoadingState>>();

        app.add_crdt_lww_component::<PbAssetLoad, AssetLoad>(
            SceneComponentId::ASSET_LOAD,
            ComponentPosition::EntityOnly,
        );

        app.add_observer(asset_load_on_insert);
        app.add_observer(asset_load_on_replace);

        app.add_systems(Update, verify_preload_state);
    }
}

#[derive(Component)]
#[relationship(relationship_target = Preloader)]
struct PreloadedAssetOf(Entity);

#[derive(Component)]
#[relationship_target(relationship = PreloadedAssetOf, linked_spawn)]
struct Preloader(Vec<Entity>);

#[derive(Component)]
pub(crate) struct PreloadedAsset {
    pub(crate) file_path: String,
    handle: UntypedHandle,
}

#[derive(Component)]
pub(crate) struct LoadingPreloadedAsset;

/// A preloaded asset held until its `AssetLoad` goes rather than dropped once loaded.
#[derive(Component)]
struct HoldWhenLoaded;

/// A glb an `AssetLoad` holds, by scene and content hash. Avatar animation loads a scene's clips
/// by content hash, a different asset path from the scene's file path, so it plays a preloaded
/// clip through this.
#[derive(Component)]
pub struct PreloadedGltf {
    pub scene_hash: String,
    pub content_hash: String,
    pub handle: Handle<Gltf>,
}

/// An audio file an `AssetLoad` holds, by scene and content hash. Avatar movement sounds load a
/// scene's files by content hash, a different asset path from the scene's file path, so they play
/// a preloaded file through this.
#[derive(Component)]
pub struct PreloadedAudio {
    pub scene_hash: String,
    pub content_hash: String,
    pub handle: Handle<bevy_kira_audio::AudioSource>,
}

/// The extensions of the audio files kira loads by path.
const AUDIO_EXTENSIONS: [&str; 6] = [".wav", ".mp3", ".ogg", ".oga", ".spx", ".flac"];

fn asset_load_on_insert(
    trigger: Trigger<OnInsert, AssetLoad>,
    mut commands: Commands,
    asset_loads: Query<(&AssetLoad, Option<&ContainerEntity>)>,
    mut renderer_scene_contexts: Query<&mut RendererSceneContext>,
    ipfas: IpfsAssetServer,
    timestamp: Res<MonotonicTimestamp<PbAssetLoadLoadingState>>,
    no_render_app: Option<Res<NoRenderApp>>,
    audio_assets: Option<Res<Assets<bevy_kira_audio::AudioSource>>>,
) {
    let asset_server = ipfas.asset_server();
    let entity = trigger.target();

    let Ok((asset_load, maybe_container_entity)) = asset_loads.get(entity) else {
        debug_panic!("AssetLoad must be available to its observers.");
    };
    let Some(container_entity) = maybe_container_entity else {
        debug_panic!("AssetLoad entity did not have ContainerEntity.");
    };
    debug!(
        "Entity {} on {} requested assets {:?}.",
        entity, container_entity.root, asset_load.assets
    );

    let Ok(mut renderer_scene_context) = renderer_scene_contexts.get_mut(container_entity.root)
    else {
        debug_panic!("Root of AssetLoad does not contain RendererSceneContext.");
    };

    for file_path in &asset_load.assets {
        let ipfs_path = IpfsPath::new(IpfsType::new_content_file(
            renderer_scene_context.hash.to_string(),
            file_path.to_owned(),
        ));
        // gltfs must load with the same settings as gltf containers: assets are keyed by
        // path and the first load's settings win, so preloading with default settings
        // would strip `include_source` (and the render asset usages) from any
        // GltfContainer sharing the file.
        // Audio is held as well: kira's loaders take no settings, so a scene `AudioSource` of
        // the file shares the held clip, and avatar movement sounds find it through
        // `PreloadedAudio`. Audio is held only where the app plays sound (it has a render app)
        // and kira's `AudioSource` is registered: loading that type unregistered panics. Any
        // other app (the headless server, an app without kira's audio assets) loads the file
        // untyped and holds nothing once its load settles; with no audio loader that load fails
        // as a missing loader, which is reported finished.
        let lower_file_path = file_path.to_lowercase();
        let is_gltf = lower_file_path.ends_with(".glb") || lower_file_path.ends_with(".gltf");
        let is_audio = no_render_app.is_none()
            && audio_assets.is_some()
            && AUDIO_EXTENSIONS
                .iter()
                .any(|ext| lower_file_path.ends_with(ext));
        let content_hash = || ipfs_path.hash(&ipfas.ipfs().context.blocking_read());
        let scene_hash = renderer_scene_context.hash.to_string();
        let mut preloaded = commands.spawn((PreloadedAssetOf(entity), LoadingPreloadedAsset));
        let handle = if is_gltf {
            let gltf = asset_server.load_with_settings::<Gltf, GltfLoaderSettings>(
                PathBuf::from(&ipfs_path),
                scene_gltf_loader_settings(
                    RenderAssetTransferPriority::Priority(0),
                    no_render_app.is_some(),
                ),
            );
            preloaded.insert(HoldWhenLoaded);
            if let Some(content_hash) = content_hash() {
                preloaded.insert(PreloadedGltf {
                    scene_hash,
                    content_hash,
                    handle: gltf.clone(),
                });
            }
            gltf.untyped()
        } else if is_audio {
            let audio =
                asset_server.load::<bevy_kira_audio::AudioSource>(PathBuf::from(&ipfs_path));
            preloaded.insert(HoldWhenLoaded);
            if let Some(content_hash) = content_hash() {
                preloaded.insert(PreloadedAudio {
                    scene_hash,
                    content_hash,
                    handle: audio.clone(),
                });
            }
            audio.untyped()
        } else {
            asset_server
                .load_untyped(PathBuf::from(&ipfs_path))
                .untyped()
        };
        preloaded.insert(PreloadedAsset {
            file_path: file_path.to_owned(),
            handle,
        });

        let event = PbAssetLoadLoadingState {
            current_state: LoadingState::Loading as i32,
            asset: file_path.to_owned(),
            timestamp: timestamp.next_timestamp(),
        };
        renderer_scene_context.update_crdt(
            SceneComponentId::ASSET_LOAD_LOADING_STATE,
            CrdtType::GO_ANY,
            container_entity.container_id,
            &event,
        );
    }
}

fn asset_load_on_replace(
    trigger: Trigger<OnReplace, AssetLoad>,
    mut commands: Commands,
    asset_loads: Query<(&AssetLoad, Option<&ContainerEntity>)>,
) {
    let entity = trigger.target();

    let Ok((asset_load, maybe_container_entity)) = asset_loads.get(entity) else {
        debug_panic!("AssetLoad must be available to its observers.");
    };
    let Some(container_entity) = maybe_container_entity else {
        debug_panic!("AssetLoad entity did not have ContainerEntity.");
    };
    debug!(
        "Entity {} on {} no longer requires assets {:?}.",
        entity, container_entity.root, asset_load.assets
    );

    // Fails when the entity is being despawned; nothing to do then.
    commands
        .entity(entity)
        .queue_silenced(|mut entity: EntityWorldMut| {
            entity.despawn_related::<Preloader>();
        });
}

/// Reports each asset's load state once. A loaded glb or audio file stays held until its
/// `AssetLoad` goes, so avatar animation and movement sounds can play it; other assets are dropped
/// once loaded, as is a failed one.
fn verify_preload_state(
    mut commands: Commands,
    preloaded_assets: Populated<
        (
            Entity,
            &PreloadedAsset,
            &PreloadedAssetOf,
            Has<HoldWhenLoaded>,
        ),
        With<LoadingPreloadedAsset>,
    >,
    asset_loads: Query<&ContainerEntity, With<AssetLoad>>,
    mut renderer_scene_contexts: Query<&mut RendererSceneContext>,
    asset_server: Res<AssetServer>,
    timestamp: Res<MonotonicTimestamp<PbAssetLoadLoadingState>>,
) {
    for (entity, preloaded_asset, preloaded_asset_of, hold) in preloaded_assets.into_inner() {
        let Ok(container_entity) = asset_loads.get(preloaded_asset_of.get()) else {
            debug_panic!("Could not get the AssetLoad of a PreloadedAsset.");
        };
        let Ok(mut renderer_scene_context) = renderer_scene_contexts.get_mut(container_entity.root)
        else {
            debug_panic!("Root of AssetLoad does not contain RendererSceneContext.");
        };

        match asset_server.get_recursive_dependency_load_state(preloaded_asset.handle.id()) {
            Some(
                RecursiveDependencyLoadState::NotLoaded | RecursiveDependencyLoadState::Loading,
            ) => (),
            Some(RecursiveDependencyLoadState::Loaded) => {
                let event = PbAssetLoadLoadingState {
                    current_state: LoadingState::Finished as i32,
                    asset: preloaded_asset.file_path.to_owned(),
                    timestamp: timestamp.next_timestamp(),
                };
                renderer_scene_context.update_crdt(
                    SceneComponentId::ASSET_LOAD_LOADING_STATE,
                    CrdtType::GO_ANY,
                    container_entity.container_id,
                    &event,
                );
                // Holding is only safe for glbs and audio: every glb consumer shares one set of
                // loader settings (`scene_gltf_loader_settings`), and audio has none. Other types
                // don't (a material sets its own sampler on each texture), so a held image would
                // pin the default settings.
                if hold {
                    commands.entity(entity).remove::<LoadingPreloadedAsset>();
                } else {
                    commands.entity(entity).despawn();
                }
            }
            Some(RecursiveDependencyLoadState::Failed(err)) => {
                let loading_state = match err.as_ref() {
                    AssetLoadError::MissingAssetLoader { .. } => {
                        // Assume that assets with missing AssetLoaders are downloaded
                        // successfully, this is important for assets like videos
                        // as they are fed into ffmpeg instead of being added to the
                        // AssetServer
                        LoadingState::Finished
                    }
                    AssetLoadError::AssetReaderError(AssetReaderError::NotFound(_)) => {
                        LoadingState::NotFound
                    }
                    _ => LoadingState::FinishedWithError,
                };

                let event = PbAssetLoadLoadingState {
                    current_state: loading_state as i32,
                    asset: preloaded_asset.file_path.to_owned(),
                    timestamp: timestamp.next_timestamp(),
                };
                renderer_scene_context.update_crdt(
                    SceneComponentId::ASSET_LOAD_LOADING_STATE,
                    CrdtType::GO_ANY,
                    container_entity.container_id,
                    &event,
                );
                commands.entity(entity).despawn();
            }
            None => {
                debug_panic!("Preload asset handle not found in asset server.");
            }
        }
    }
}

#[cfg(test)]
mod tests;
