use std::{path::PathBuf, sync::Arc, time::Duration};

use bevy::asset::io::{
    memory::{Dir, MemoryAssetReader},
    AssetSource, AssetSourceId,
};
use bevy::platform::time::Instant;
use bevy_kira_audio::prelude::WavLoader;
use dcl_component::{DclReader, SceneEntityId};
use dcl_types::SceneId;
use ipfs::{ContentMap, IpfsIo, IpfsResource};

use super::*;

const SCENE: &str = "bafyscene";
const STEP_FILE: &str = "assets/sounds/step.wav";
const STEP_HASH: &str = "bafystep";

/// Bounds a wait for a load against the in-memory reader, which settles within a few frames;
/// generous so a slow runner does not fail the test.
const LOAD_SETTLE_DEADLINE: Duration = Duration::from_secs(60);

/// A silent mono 16-bit PCM wav of 16 samples.
fn silent_wav() -> Vec<u8> {
    let samples = 16u32;
    let data_len = samples * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(wav.len() + data_len as usize, 0);
    wav
}

fn step_path() -> PathBuf {
    PathBuf::from(&IpfsPath::new(IpfsType::new_content_file(
        SCENE.to_owned(),
        STEP_FILE.to_owned(),
    )))
}

/// A scene whose content holds one step sound, and the entity of its `AssetLoad` of that file.
fn app_with_preloaded_step() -> (App, Entity) {
    app_with_asset_load_of_step(Some(silent_wav()))
}

/// A scene whose content lists one step sound, and the entity of its `AssetLoad` of that file.
/// The reader serves `step` as the file's bytes, or nothing (the file is missing) when `None`.
fn app_with_asset_load_of_step(step: Option<Vec<u8>>) -> (App, Entity) {
    let mut app = app_with_scene_listing_step(step);
    let asset_load = spawn_asset_load_of_step(&mut app);
    (app, asset_load)
}

/// An app with kira's audio assets whose scene content lists one step sound, before any
/// `AssetLoad`. The reader serves `step` as the file's bytes, or nothing when `None`.
fn app_with_scene_listing_step(step: Option<Vec<u8>>) -> App {
    let mut app = app_without_kira_listing_step(step);
    app.init_asset::<bevy_kira_audio::AudioSource>()
        .register_asset_loader(WavLoader);
    app
}

/// An app whose scene content lists one step sound, before any `AssetLoad`, with no kira asset
/// type or loader registered. The reader serves `step` as the file's bytes, or nothing when
/// `None`.
fn app_without_kira_listing_step(step: Option<Vec<u8>>) -> App {
    let files = Dir::default();
    if let Some(step) = step {
        files.insert_asset(&step_path(), step);
    }
    let mut app = App::new();
    app.register_asset_source(
        AssetSourceId::Default,
        AssetSource::build().with_reader(move || {
            Box::new(MemoryAssetReader {
                root: files.clone(),
            })
        }),
    );
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Gltf>()
        .init_resource::<MonotonicTimestamp<PbAssetLoadLoadingState>>()
        .insert_resource(IpfsResource {
            inner: Arc::new(IpfsIo::new(
                false,
                Box::new(MemoryAssetReader {
                    root: Dir::default(),
                }),
                None,
                Default::default(),
                1,
                tokio::sync::mpsc::unbounded_channel().0,
            )),
        })
        .add_observer(asset_load_on_insert)
        .add_observer(asset_load_on_replace)
        .add_systems(Update, verify_preload_state);
    app.world().resource::<IpfsResource>().add_collection(
        SCENE.to_owned(),
        ContentMap::new_single(STEP_FILE.to_owned(), STEP_HASH.to_owned()),
        None,
        None,
    );
    app
}

/// Spawns the scene and its `AssetLoad` of the step sound, and returns the `AssetLoad` entity.
fn spawn_asset_load_of_step(app: &mut App) -> Entity {
    let world = app.world_mut();
    let root = world.spawn_empty().id();
    let context = RendererSceneContext::new(
        SceneId(root),
        SCENE.to_owned(),
        String::new(),
        true,
        0,
        String::new(),
        IVec2::ZERO,
        default(),
        Vec::new(),
        default(),
        Vec::new(),
        root,
        0.0,
        false,
        "",
        false,
        false,
    );
    world.entity_mut(root).insert(context);
    world
        .spawn((
            ContainerEntity {
                container: root,
                root,
                container_id: SceneEntityId {
                    id: 512,
                    generation: 0,
                },
            },
            AssetLoad {
                assets: vec![STEP_FILE.to_owned()],
            },
        ))
        .id()
}

/// Runs the app until the step sound's load settles and its load state is reported.
fn update_until_reported(app: &mut App) {
    let deadline = Instant::now() + LOAD_SETTLE_DEADLINE;
    loop {
        app.update();
        let mut loading = app
            .world_mut()
            .query_filtered::<(), With<LoadingPreloadedAsset>>();
        if loading.iter(app.world()).next().is_none() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the step sound's load never settled"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // a dropped handle is freed on the next frames
    app.update();
    app.update();
}

/// The load states reported to the scene of the `AssetLoad` on `asset_load`, in order.
fn reported_states(app: &App, asset_load: Entity) -> Vec<PbAssetLoadLoadingState> {
    let container = app.world().get::<ContainerEntity>(asset_load).unwrap();
    let context = app
        .world()
        .get::<RendererSceneContext>(container.root)
        .unwrap();
    context
        .crdt_store
        .go
        .get(&SceneComponentId::ASSET_LOAD_LOADING_STATE)
        .and_then(|state| state.0.get(&container.container_id))
        .map(|entries| {
            entries
                .iter()
                .map(|entry| DclReader::new(&entry.data).read().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the step sound's load was reported finished.
fn step_reported_finished(app: &App, asset_load: Entity) -> bool {
    reported_states(app, asset_load).iter().any(|state| {
        state.asset == STEP_FILE && state.current_state == LoadingState::Finished as i32
    })
}

fn held_step(app: &App) -> Option<Handle<bevy_kira_audio::AudioSource>> {
    app.world()
        .resource::<AssetServer>()
        .get_handle::<bevy_kira_audio::AudioSource>(step_path())
}

#[test]
fn an_asset_loaded_audio_file_stays_loaded_while_its_asset_load_lives_and_is_released_with_it() {
    let (mut app, asset_load) = app_with_preloaded_step();
    update_until_reported(&mut app);

    let held = held_step(&app).expect("the loaded step sound is still held");
    assert!(
        app.world()
            .resource::<Assets<bevy_kira_audio::AudioSource>>()
            .contains(held.id()),
        "the held step sound is decoded and in the assets"
    );
    let id = held.id();
    drop(held);

    // the AssetLoad entity goes, as it does with its scene
    app.world_mut().entity_mut(asset_load).despawn();
    app.update();
    app.update();

    assert!(held_step(&app).is_none(), "nothing holds the step sound");
    assert!(
        !app.world()
            .resource::<Assets<bevy_kira_audio::AudioSource>>()
            .contains(id),
        "the step sound is released"
    );
}

#[test]
fn an_asset_loaded_audio_file_is_found_by_its_scene_and_content_hash() {
    let (mut app, _) = app_with_preloaded_step();
    update_until_reported(&mut app);

    let mut preloaded = app.world_mut().query::<&PreloadedAudio>();
    let found = preloaded
        .iter(app.world())
        .find(|p| p.scene_hash == SCENE && p.content_hash == STEP_HASH)
        .map(|p| p.handle.id());
    assert_eq!(found, held_step(&app).map(|h| h.id()));
    assert!(found.is_some());
}

#[test]
fn an_asset_loaded_audio_file_that_fails_to_load_is_not_held() {
    let (mut app, _) = app_with_asset_load_of_step(None);
    update_until_reported(&mut app);

    let mut preloaded = app.world_mut().query::<&PreloadedAudio>();
    assert_eq!(
        preloaded.iter(app.world()).count(),
        0,
        "a failed load leaves no `PreloadedAudio`, so movement sounds load the file by itself"
    );
    assert!(held_step(&app).is_none(), "nothing holds the failed load");
}

#[test]
fn an_app_without_a_render_app_loads_an_asset_loaded_audio_file_and_does_not_hold_it() {
    let mut app = app_with_scene_listing_step(Some(silent_wav()));
    // kira's assets are registered, so only `NoRenderApp` marks this app as the headless server
    app.insert_resource(NoRenderApp);
    let asset_load = spawn_asset_load_of_step(&mut app);
    update_until_reported(&mut app);

    assert!(
        step_reported_finished(&app, asset_load),
        "the step sound's load is reported finished"
    );
    let mut preloaded = app.world_mut().query::<&PreloadedAudio>();
    assert_eq!(
        preloaded.iter(app.world()).count(),
        0,
        "an app without a render app plays no sound, so it keeps no `PreloadedAudio`"
    );
    assert!(
        held_step(&app).is_none(),
        "the step sound is dropped once loaded"
    );
}

#[test]
fn an_app_without_kira_reports_an_asset_loaded_audio_file_finished_without_holding_it() {
    // no `NoRenderApp` either: only the missing kira asset type tells this app plays no sound
    let mut app = app_without_kira_listing_step(Some(silent_wav()));
    let asset_load = spawn_asset_load_of_step(&mut app);
    update_until_reported(&mut app);

    assert!(
        step_reported_finished(&app, asset_load),
        "the step sound's load is reported finished"
    );
    let mut preloaded = app.world_mut().query::<&PreloadedAudio>();
    assert_eq!(
        preloaded.iter(app.world()).count(),
        0,
        "an app without kira keeps no `PreloadedAudio`"
    );
    // with no audio loader the untyped load fails as a missing loader: reported finished, and
    // its preload entity goes with the handle
    let mut preloads = app.world_mut().query::<&PreloadedAsset>();
    assert_eq!(
        preloads.iter(app.world()).count(),
        0,
        "nothing holds the step file once its load settles"
    );
}
