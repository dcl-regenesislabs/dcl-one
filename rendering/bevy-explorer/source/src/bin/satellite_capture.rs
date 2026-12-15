//! Windowless Genesis City JPEG capture. A job supplies the active parcel snapshot and pins
//! nearby scene entity IDs. The only scene loads this app starts are those immutable IDs.
use std::{
    collections::HashSet as Unique,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, ensure, Context, Result};
use bevy::{
    asset::{AssetLoadFailedEvent, RenderAssetUsages, UntypedAssetId, VisitAssetDependencies},
    core_pipeline::tonemapping::DebandDither,
    platform::collections::HashSet,
    prelude::*,
    render::{
        camera::{RenderTarget, ScalingMode},
        render_resource::{
            CachedPipelineState, Extent3d, PipelineCache, TextureDimension, TextureFormat,
            TextureUsages,
        },
        view::{
            screenshot::{Screenshot, ScreenshotCaptured},
            RenderLayers,
        },
        Render, RenderApp, RenderSet,
    },
};
use clap::Parser;
use common::runtime_analytics::AvatarLoadStage;
use common::{
    sets::{RealmLifecycle, SceneSets, SetupSets},
    structs::{
        AppConfig, CurrentRealm, PermissionType, PermissionValue, PrimaryCameraRes,
        SceneDrivenAnimationFeedback, GROUND_RENDERLAYER,
    },
};
use dcl_component::SceneEntityId;
use image::codecs::jpeg::JpegEncoder;
use ipfs::SceneIpfsLocation;
use scene_runner::{
    initialize_scene::{
        LiveScenes, PinnedSceneParcels, PointerResult, SceneHash, SceneLoading, ScenePointers,
    },
    renderer_context::{RendererSceneContext, FROZEN_BLOCK},
    update_world::gltf_container::{GltfDefinition, GltfHandle, GltfProcessed, GltfReady},
    FixedCaptureClock, LoadSceneEvent,
};
use serde::Deserialize;
use webgpu_build::{headless::setup_runtime_entities, offline_app::offline_app_with_comms};

#[derive(Parser)]
struct Args {
    #[arg(long)]
    job: PathBuf,
    #[arg(long)]
    output: PathBuf,
}

#[derive(Resource, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    realm: String,
    content_server: String,
    occupied_parcels: HashSet<IVec2>,
    scenes: Vec<Scene>,
    tiles: Vec<Tile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scene {
    entity_id: String,
    parcels: HashSet<IVec2>,
}

#[derive(Clone, Copy, Deserialize, Debug, Hash, Eq, PartialEq)]
struct Tile {
    level: u8,
    x: u16,
    y: u16,
}

impl Tile {
    fn metres(self) -> f32 {
        320.0 * 16.0 / (1 << self.level) as f32
    }

    fn centre(self) -> Vec3 {
        let span = self.metres();
        // The HUD places a world parcel at map grid (x-1, y-1).
        // The atlas's NW map edge (-153, 152) is world edge (-152, 153).
        Vec3::new(
            -152.0 * 16.0 + (f32::from(self.x) + 0.5) * span,
            0.0,
            -153.0 * 16.0 + (f32::from(self.y) + 0.5) * span,
        )
    }

    fn path(self, root: &Path) -> PathBuf {
        root.join(self.level.to_string())
            .join(format!("{},{}.jpg", self.x, self.y))
    }
}

// Genesis City map.sizes, including its northern and eastern extensions.
const MIN: IVec2 = IVec2::new(-150, -150);
const MAX: IVec2 = IVec2::new(163, 158);
const TILE_STALL_TIMEOUT: Duration = Duration::from_secs(240);
const SCENE_ASSET_TIMEOUT: Duration = Duration::from_secs(120);
const SNAPSHOT_TICK: u32 = 8;
const TILE_PIXELS: u32 = 1024;

impl Job {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=16).contains(&self.tiles.len()),
            "expected one to sixteen tiles per batch"
        );
        let mut tiles = Unique::new();
        let first = self.tiles[0];
        for tile in &self.tiles {
            ensure!(
                tile.level == 8
                    && tile.x / 4 == first.x / 4
                    && tile.y / 4 == first.y / 4
                    && tile.x < 1u16 << tile.level
                    && tile.y < 1u16 << tile.level
                    && tiles.insert(*tile),
                "invalid or repeated tile {tile:?}"
            );
        }
        let mut ids = Unique::new();
        let mut owners = HashSet::new();
        for scene in &self.scenes {
            ensure!(
                !scene.entity_id.is_empty()
                    && scene.entity_id.bytes().all(|c| c.is_ascii_alphanumeric())
                    && ids.insert(&scene.entity_id)
                    && !scene.parcels.is_empty(),
                "invalid or repeated scene {}",
                scene.entity_id
            );
            for p in &scene.parcels {
                ensure!(
                    self.occupied_parcels.contains(p) && owners.insert(*p),
                    "inconsistent ownership at {p}"
                );
            }
        }
        Ok(())
    }

    fn focus(&self) -> Vec3 {
        self.tiles.iter().map(|t| t.centre()).sum::<Vec3>() / self.tiles.len() as f32
    }
}

#[derive(Resource, Clone, Default)]
struct PipelinesReady(Arc<AtomicBool>);

#[derive(Resource)]
struct Capture {
    output: PathBuf,
    last_progress: Instant,
    index: usize,
    target: Option<Handle<Image>>,
    settled: u32,
    reading: bool,
    degraded: bool,
    avatars_ready: bool,
    asset_wait_started: Option<Instant>,
    scene_assets_timed_out: bool,
}

impl Capture {
    fn scene_assets_ready(&mut self, loaded: bool) -> bool {
        // The first asset check happens after the guest ticks have finished. Startup
        // still counts toward the separate watchdog, even while the landscape loads.
        if loaded {
            self.asset_wait_started = None;
            return true;
        }
        let started = self.asset_wait_started.get_or_insert_with(Instant::now);
        if !self.scene_assets_timed_out && started.elapsed() >= SCENE_ASSET_TIMEOUT {
            eprintln!(
                "satellite_capture: scene assets still pending, retaining available geometry"
            );
            self.scene_assets_timed_out = true;
            self.degraded = true;
        }
        self.scene_assets_timed_out
    }
}

fn main() -> AppExit {
    match run(Args::parse()) {
        Ok(exit) => exit,
        Err(e) => {
            eprintln!("satellite_capture: {e:#}");
            AppExit::error()
        }
    }
}

/// The IPFS override appends /content/ itself. Preserve a gateway prefix such as /peer.
fn content_root(server: &str) -> &str {
    let path = server.trim_end_matches('/');
    path.strip_suffix("/content").unwrap_or(path)
}

fn prepare_output(output: &Path) -> Result<()> {
    fs::create_dir_all(output)?;
    for item in fs::read_dir(output)? {
        let item = item?;
        ensure!(
            item.file_name() == "8"
                && item.file_type()?.is_dir()
                && fs::read_dir(item.path())?.next().is_none(),
            "expected an empty output directory or an empty level-8 directory"
        );
    }
    Ok(())
}

fn run(args: Args) -> Result<AppExit> {
    let job: Job = serde_json::from_slice(
        &fs::read(&args.job).with_context(|| args.job.display().to_string())?,
    )?;
    job.validate()?;
    prepare_output(&args.output)?;
    let last_progress = Instant::now();
    if !job.scenes.is_empty() {
        dcl_deno_ipc::init_capture_runtime()?;
    }

    // Both headless primaries start at this same unoccupied pose for every batch.
    let mut config = AppConfig {
        home_location: Some(MIN - IVec2::splat(32)),
        ..default()
    };
    config.graphics.fps_target = 30;
    config.graphics.vsync = false;
    config.scene_imposter_bake = common::structs::SceneImposterBake::Off;
    // A snapshot runs ordinary guests. Pin their content and prevent live requests,
    // portables and player movement from changing the camera or the captured scene set.
    for ty in [
        PermissionType::MovePlayer,
        PermissionType::ForceCamera,
        PermissionType::SetLocomotion,
        PermissionType::PlayEmote,
        PermissionType::HideAvatarsNametags,
        PermissionType::DisableVoice,
        PermissionType::Teleport,
        PermissionType::ChangeRealm,
        PermissionType::SpawnPortable,
        PermissionType::KillPortables,
        PermissionType::Web3,
        PermissionType::CopyToClipboard,
        PermissionType::Fetch,
        PermissionType::Websocket,
        PermissionType::OpenUrl,
        PermissionType::OpenExplorerUi,
        PermissionType::SendLocalFilePaths,
    ] {
        config.default_permissions.insert(ty, PermissionValue::Deny);
    }
    let mut app = offline_app_with_comms(
        config,
        &job.realm,
        content_root(&job.content_server).to_owned(),
        comms::LocalSceneCommsPlugin,
    );
    // Keep the client scene role. Server mode would also change what the guest renders.
    let ipfs = app.world().resource::<ipfs::IpfsResource>();
    ipfs.require_scene_content_map();
    ipfs.set_bevy_variants_base(None, "satellite capture");
    app.add_plugins((
        bevy_kira_audio::AudioPlugin,
        livestream_manager::plugin::LivestreamManagerPlugin,
        media::plugin::MediaPlugin,
        av::plugin::AVPlayerPlugin,
        collectibles::CollectiblesPlugin,
        avatar::AvatarPlugin,
        tween::TweenPlugin,
        image_processing::ImageProcessingPlugin,
        nft::NftShapePlugin,
        texture_camera::TextureCameraPlugin,
        particle_system::plugin::ParticleSystemPlugin,
    ));
    app.add_event::<system_bridge::settings::NewCameraEvent>()
        .init_resource::<SceneDrivenAnimationFeedback>();
    app.add_plugins(visuals::CaptureLandscapePlugin);

    let pipelines = PipelinesReady::default();
    app.sub_app_mut(RenderApp)
        .insert_resource(pipelines.clone())
        .add_systems(
            Render,
            (|cache: Res<PipelineCache>, ready: Res<PipelinesReady>| {
                ready.0.store(
                    cache
                        .pipelines()
                        .all(|p| matches!(p.state, CachedPipelineState::Ok(_))),
                    Ordering::Release,
                );
            })
            .in_set(RenderSet::Cleanup),
        )
        // Pin shader time (water, vegetation and scene materials) independently of download time.
        .add_systems(
            Render,
            (|mut time: ResMut<Time>| {
                *time = Time::default();
            })
            .before(RenderSet::PrepareResources),
        );
    // The scene scheduler needs advancing time to dispatch ticks. Step by a fixed
    // frame interval while loading, then freeze virtual time for all cameras.
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_secs_f64(1.0 / 30.0),
    ))
    .insert_resource(pipelines)
    .insert_resource(Capture {
        output: args.output,
        last_progress,
        index: 0,
        target: None,
        settled: 0,
        reading: false,
        degraded: false,
        avatars_ready: false,
        asset_wait_started: None,
        scene_assets_timed_out: false,
    })
    .insert_resource(job)
    // The live lifecycle both resolves current pointers and unloads roots outside the player ring.
    .configure_sets(PostUpdate, RealmLifecycle.run_if(|| false))
    .add_systems(
        Startup,
        (setup_runtime_entities, setup)
            .chain()
            .in_set(SetupSets::Init),
    )
    .add_systems(Update, freeze_scenes.in_set(SceneSets::PostInit));
    add_capture_systems(&mut app);
    Ok(app.run())
}

fn add_capture_systems(app: &mut App) {
    app.add_event::<avatar::AvatarLoadReport>().add_systems(
        Last,
        (
            check_deadline_and_assets,
            track_avatar_failures,
            check_scene_avatars,
            hide_viewer_attachments.run_if(|capture: Res<Capture>| capture.target.is_some()),
            drive_capture.run_if(visuals::capture_landscape_ready),
        )
            .chain(),
    );
}

fn setup(
    mut commands: Commands,
    player: Res<common::structs::PrimaryPlayerRes>,
    job: Res<Job>,
    mut pointers: ResMut<ScenePointers>,
    mut live: ResMut<LiveScenes>,
    mut load: EventWriter<LoadSceneEvent>,
) {
    commands.entity(player.0).insert(Visibility::Hidden);
    pointers.set_realm(MIN, MAX);
    for scene in &job.scenes {
        for p in &scene.parcels {
            pointers.insert(
                *p,
                PointerResult::Exists {
                    hash: scene.entity_id.clone(),
                    urn: None,
                },
            );
        }
        let root = commands
            .spawn((
                SceneHash(scene.entity_id.clone()),
                SceneLoading::SceneSpawned,
                PinnedSceneParcels(scene.parcels.clone()),
                FixedCaptureClock,
            ))
            .id();
        live.scenes.insert(scene.entity_id.clone(), root);
        load.write(LoadSceneEvent {
            entity: Some(root),
            location: SceneIpfsLocation::Hash(scene.entity_id.clone()),
            super_user: false,
        });
    }
    pointers.set_all_scenes_known();
    pointers.set_capture_terrain(&job.occupied_parcels);
    commands.spawn((
        DirectionalLight {
            illuminance: 32_000.0,
            shadows_enabled: false,
            ..default()
        },
        Transform::default().looking_to(Vec3::new(-0.45, -1.0, -0.3), Vec3::Y),
        GROUND_RENDERLAYER.with(0),
    ));
    commands.insert_resource(AmbientLight {
        brightness: 550.0,
        ..default()
    });
}

fn freeze_scenes(mut contexts: Query<&mut RendererSceneContext, Added<RendererSceneContext>>) {
    for mut scene in &mut contexts {
        scene.refreeze_at_tick = Some(SNAPSHOT_TICK);
    }
}

fn check_deadline_and_assets(
    mut capture: ResMut<Capture>,
    mut failed_images: EventReader<AssetLoadFailedEvent<Image>>,
    mut failed_models: EventReader<AssetLoadFailedEvent<Gltf>>,
    mut exit: EventWriter<AppExit>,
    containers: Query<&GltfDefinition, Without<GltfReady>>,
) {
    // The IPFS asset path contains the owning scene ID. The landscape has its own
    // readiness gate, so a failed ground texture still prevents publication.
    for failure in failed_images
        .read()
        .map(AssetLoadFailedEvent::untyped)
        .chain(failed_models.read().map(AssetLoadFailedEvent::untyped))
    {
        capture.degraded = true;
        eprintln!(
            "satellite_capture: asset {} failed: {}",
            failure.path, failure.error
        );
    }
    if capture.last_progress.elapsed() > TILE_STALL_TIMEOUT {
        let pending: Vec<_> = containers.iter().take(6).map(GltfDefinition::src).collect();
        eprintln!(
            "satellite_capture: readiness/readback timeout at tile {}, pending models {pending:?}",
            capture.index
        );
        exit.write(AppExit::error());
    }
}

fn asset_failed(assets: &AssetServer, id: UntypedAssetId) -> bool {
    assets.load_state(id).is_failed() || assets.recursive_dependency_load_state(id).is_failed()
}

// The scene proxies mirror the primaries. Their descendants can opt out of inherited
// visibility, so remove the entire attachment tree from the camera's render layers.
fn hide_viewer_attachments(
    mut commands: Commands,
    roots: Query<&RendererSceneContext>,
    children: Query<&Children>,
    layers: Query<&RenderLayers>,
) {
    for root in &roots {
        for id in [SceneEntityId::PLAYER, SceneEntityId::CAMERA] {
            let Some(proxy) = root.bevy_entity(id) else {
                continue;
            };
            for entity in std::iter::once(proxy).chain(children.iter_descendants(proxy)) {
                if !layers
                    .get(entity)
                    .is_ok_and(|mask| *mask == RenderLayers::none())
                {
                    commands.entity(entity).try_insert(RenderLayers::none());
                }
            }
        }
    }
}

#[derive(Component)]
struct CaptureAvatarFailed;

#[derive(Component)]
struct CaptureFailureReported;

// Terminal body failures emit a report instead of creating a processed child.
fn track_avatar_failures(
    mut commands: Commands,
    mut reports: EventReader<avatar::AvatarLoadReport>,
) {
    for report in reports.read() {
        let Ok(mut owner) = commands.get_entity(report.owner) else {
            continue;
        };
        if matches!(report.stage, AvatarLoadStage::Failed { .. }) {
            owner.try_insert(CaptureAvatarFailed);
        } else {
            owner.try_remove::<CaptureAvatarFailed>();
        }
    }
}

// Selection can wait on collectible URNs before a render child even exists.
fn check_scene_avatars(
    mut capture: ResMut<Capture>,
    shapes: Query<
        (
            Has<CaptureAvatarFailed>,
            &scene_runner::SceneEntity,
            Option<&Children>,
            Has<avatar::RetryRenderAvatar>,
            Option<&avatar::AvatarLoadFailures>,
        ),
        With<avatar::AvatarShape>,
    >,
    builds: Query<
        (
            Has<avatar::AvatarProcessed>,
            Option<&avatar::AvatarFailedImages>,
        ),
        With<avatar::AvatarDefinition>,
    >,
) {
    capture.avatars_ready = true;
    for (failed, scene, children, retrying, errors) in &shapes {
        if matches!(scene.id, SceneEntityId::PLAYER | SceneEntityId::CAMERA) {
            continue;
        }
        if failed {
            capture.degraded = true;
            continue;
        }
        let mut built = false;
        for child in children.into_iter().flat_map(|children| children.iter()) {
            if let Ok((processed, images)) = builds.get(child) {
                built = true;
                capture.avatars_ready &= processed;
                capture.degraded |= images.is_some_and(|images| !images.paths.is_empty());
            }
        }
        capture.avatars_ready &= built && !retrying;
        capture.degraded |=
            errors.is_some_and(|errors| errors.sorted().iter().any(|files| !files.is_empty()));
    }
}

fn drive_capture(
    mut commands: Commands,
    job: Res<Job>,
    mut capture: ResMut<Capture>,
    (camera, player): (
        Res<PrimaryCameraRes>,
        Res<common::structs::PrimaryPlayerRes>,
    ),
    pipelines: Res<PipelinesReady>,
    mut images: ResMut<Assets<Image>>,
    realm: Res<CurrentRealm>,
    roots: Query<(
        Entity,
        Has<CaptureFailureReported>,
        &SceneHash,
        Option<&SceneLoading>,
        Option<&RendererSceneContext>,
    )>,
    models: Query<
        (Option<&GltfHandle>, Has<GltfReady>, Option<&GltfProcessed>),
        With<GltfDefinition>,
    >,
    assets: Res<AssetServer>,
    materials: Res<Assets<scene_material::SceneMaterial>>,
    mut exit: EventWriter<AppExit>,
    mut clock: ResMut<Time<Virtual>>,
) {
    if capture.index == job.tiles.len() {
        // Only level 8 is writable by the isolated renderer. A missing marker certifies
        // these tiles as reusable, so failure to report a degraded capture must be fatal.
        if capture.degraded {
            if let Err(err) = File::create_new(capture.output.join("8/.degraded")) {
                eprintln!("satellite_capture: could not report incomplete geometry: {err}");
                exit.write(AppExit::error());
                return;
            }
        }
        exit.write(AppExit::Success);
        return;
    }
    if capture.reading {
        return;
    }
    let mut ready = realm.connected;
    let mut root_count = 0;
    for (root, reported, id, loading, context) in &roots {
        root_count += 1;
        if context.is_some_and(|c| *c.hash != id.0) {
            eprintln!("satellite_capture: scene {} identity mismatch", id.0);
            exit.write(AppExit::error());
            return;
        }
        if matches!(loading, Some(SceneLoading::Failed)) || context.is_some_and(|c| c.broken()) {
            capture.degraded = true;
            if !reported {
                commands.entity(root).try_insert(CaptureFailureReported);
                eprintln!(
                    "satellite_capture: scene {} failed, keeping available geometry",
                    id.0
                );
            }
            continue;
        }
        ready &= context
            .is_some_and(|c| c.tick_number == SNAPSHOT_TICK && c.blocked.contains(FROZEN_BLOCK));
    }
    if !ready || root_count != job.scenes.len() {
        capture.settled = 0;
        return;
    }
    clock.pause();
    let tile = job.tiles[capture.index];
    if capture.target.is_none() {
        // The guest ticks are over. Only now may terrain and vegetation follow the
        // hidden player to the batch while the camera visits individual tiles.
        if capture.index == 0 {
            commands
                .entity(player.0)
                .insert(Transform::from_translation(job.focus()));
        }
        let side = TILE_PIXELS;
        let mut image = Image::new_fill(
            Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0, 0, 0, 255],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::all(),
        );
        image.texture_descriptor.usage |=
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
        let target = images.add(image);
        commands.entity(camera.0).insert((
            Camera3d::default(),
            Camera {
                target: RenderTarget::Image(target.clone().into()),
                hdr: true,
                clear_color: ClearColorConfig::Custom(Color::srgb(0.27, 0.47, 0.62)),
                ..default()
            },
            Projection::Orthographic(OrthographicProjection {
                scaling_mode: ScalingMode::FixedVertical {
                    viewport_height: tile.metres(),
                },
                near: -4096.0,
                far: 4096.0,
                ..OrthographicProjection::default_3d()
            }),
            Transform::from_translation(tile.centre().with_y(40.0))
                .looking_to(Vec3::NEG_Y, Vec3::NEG_Z),
            GROUND_RENDERLAYER.with(0),
            Msaa::Off,
            DebandDither::Disabled,
        ));
        capture.target = Some(target);
        return;
    }
    let models_ready = models.iter().all(|(handle, finished, processed)| {
        // A missing file has no handle. A failed or empty glTF completes processing
        // without an instance. Neither can become a visible model by waiting.
        if handle.is_some_and(|h| asset_failed(&assets, h.id().untyped())) {
            capture.degraded = true;
            return true;
        }
        processed.is_some_and(|model| model.instance_id.is_none())
            || handle.is_none_or(|h| finished && assets.is_loaded_with_dependencies(h.id()))
    });
    let mut scene_ready = models_ready && capture.avatars_ready;
    if scene_ready {
        for (_, material) in materials.iter() {
            material.base.visit_dependencies(&mut |id| {
                if assets.get_path(id).is_some() {
                    let failed = asset_failed(&assets, id);
                    capture.degraded |= failed;
                    scene_ready &= assets.is_loaded_with_dependencies(id) || failed;
                }
            });
        }
    }
    if !capture.scene_assets_ready(scene_ready) || !pipelines.0.load(Ordering::Acquire) {
        capture.settled = 0;
        return;
    }
    // Allow scene instantiation, render extraction and asynchronous pipeline creation to reach the camera.
    capture.settled += 1;
    if capture.settled < 12 {
        return;
    }
    capture.reading = true;
    let path = tile.path(&capture.output);
    commands
        .spawn(Screenshot::image(capture.target.clone().unwrap()))
        .observe(
            move |mut shot: Trigger<ScreenshotCaptured>,
                  mut capture: ResMut<Capture>,
                  mut exit: EventWriter<AppExit>| {
                match save_jpeg(std::mem::take(&mut shot.0), &path) {
                    Ok(()) => {
                        capture.index += 1;
                        capture.last_progress = Instant::now();
                        capture.settled = 0;
                        capture.reading = false;
                        capture.target = None;
                    }
                    Err(e) => {
                        eprintln!("satellite_capture: {}: {e:#}", path.display());
                        exit.write(AppExit::error());
                    }
                }
            },
        );
}

fn save_jpeg(image: Image, path: &Path) -> Result<()> {
    let rgb = image
        .try_into_dynamic()
        .map_err(|e| anyhow!("{e:?}"))?
        .into_rgb8();
    ensure!(
        rgb.dimensions() == (TILE_PIXELS, TILE_PIXELS),
        "unexpected readback size"
    );
    fs::create_dir_all(path.parent().unwrap())?;
    let mut file = BufWriter::new(File::create_new(path)?);
    JpegEncoder::new_with_quality(&mut file, 90).encode_image(&rgb)?;
    file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_keeps_scene_state_without_installing_online_services() {
        let mut app = App::new();
        app.add_plugins(console::ConsolePlugin {
            add_bevy_console: false,
        });
        app.add_plugins(comms::LocalSceneCommsPlugin);
        assert!(app
            .world()
            .contains_resource::<comms::global_crdt::CrdtContexts>());
        assert!(app
            .world()
            .contains_resource::<Events<common::structs::PreviewCommand>>());
        assert!(!app.is_plugin_added::<comms::pulse::plugin::PulsePlugin>());
        assert!(!app.is_plugin_added::<comms::profile::UserProfilePlugin>());
        assert!(!app.is_plugin_added::<comms::nearby_mutes::NearbyMutesPlugin>());
    }
    #[test]
    fn gateway_prefix_is_preserved_when_ipfs_appends_the_content_path() {
        assert_eq!(
            content_root("https://realm.test/peer/content/"),
            "https://realm.test/peer"
        );
        assert_eq!(
            content_root("https://realm.test/peer/"),
            "https://realm.test/peer"
        );
    }

    fn capture_test_app(last_progress: Instant) -> App {
        let mut app = App::new();
        app.add_event::<AssetLoadFailedEvent<Image>>()
            .add_event::<AssetLoadFailedEvent<Gltf>>()
            .insert_resource(Capture {
                output: PathBuf::new(),
                last_progress,
                index: 0,
                target: None,
                settled: 0,
                reading: false,
                degraded: false,
                avatars_ready: false,
                asset_wait_started: None,
                scene_assets_timed_out: false,
            });
        add_capture_systems(&mut app);
        app
    }

    #[test]
    fn missing_landscape_cannot_write_a_tile_or_hold_the_worker_forever() {
        let mut app =
            capture_test_app(Instant::now() - TILE_STALL_TIMEOUT - Duration::from_secs(1));
        app.update();
        assert_eq!(app.should_exit(), Some(AppExit::error()));
        assert_eq!(app.world().resource::<Capture>().index, 0);
    }

    #[test]
    fn stalled_scene_assets_allow_degraded_tiles_but_never_bypass_the_watchdog() {
        let mut app = capture_test_app(Instant::now());
        {
            let mut capture = app.world_mut().resource_mut::<Capture>();
            assert!(!capture.scene_assets_ready(false));
            capture.last_progress -= SCENE_ASSET_TIMEOUT;
            assert!(!capture.scene_assets_ready(false));
            capture.asset_wait_started = Some(Instant::now() - SCENE_ASSET_TIMEOUT);
            assert!(capture.scene_assets_ready(false));
            assert!(capture.degraded);
            capture.last_progress = Instant::now();
            assert!(capture.scene_assets_ready(false));
            capture.last_progress -= TILE_STALL_TIMEOUT;
        }
        app.update();
        assert_eq!(app.should_exit(), Some(AppExit::error()));
    }

    #[test]
    fn npc_resolution_blocks_capture_until_a_terminal_failure() {
        let mut app = capture_test_app(Instant::now());
        let owner = app.world_mut().spawn_empty().id();
        app.world_mut().entity_mut(owner).insert((
            scene_runner::SceneEntity {
                root: owner,
                scene_id: dcl_types::SceneId(owner),
                id: SceneEntityId::new(513, 0),
            },
            avatar::AvatarShape(default()),
            avatar::RetryRenderAvatar,
        ));
        app.update();
        assert!(!app.world().resource::<Capture>().avatars_ready);
        app.world_mut()
            .entity_mut(owner)
            .remove::<avatar::RetryRenderAvatar>();
        app.world_mut().send_event(avatar::AvatarLoadReport::now(
            owner,
            AvatarLoadStage::Failed {
                body_shape: "missing".into(),
            },
        ));
        app.update();
        let capture = app.world().resource::<Capture>();
        assert!(capture.avatars_ready && capture.degraded);
        assert!(app.world().entity(owner).contains::<CaptureAvatarFailed>());
        app.world_mut().send_event(avatar::AvatarLoadReport::now(
            owner,
            AvatarLoadStage::Resolving,
        ));
        app.update();
        assert!(!app.world().entity(owner).contains::<CaptureAvatarFailed>());
        assert!(!app.world().resource::<Capture>().avatars_ready);
        app.world_mut().despawn(owner);
        app.world_mut().send_event(avatar::AvatarLoadReport::now(
            owner,
            AvatarLoadStage::Failed {
                body_shape: "late".into(),
            },
        ));
        app.update();
        assert!(app.world().resource::<Capture>().avatars_ready);
    }

    #[test]
    fn a_failed_model_does_not_abort_healthy_neighbors() {
        let mut app = capture_test_app(Instant::now());
        app.world_mut().send_event(AssetLoadFailedEvent::<Gltf> {
            id: default(),
            path: "missing.glb".into(),
            error: bevy::asset::AssetLoadError::AssetMetaReadError,
        });
        app.update();
        assert_eq!(app.should_exit(), None);
        assert!(app.world().resource::<Capture>().degraded);
        assert_eq!(app.world().resource::<Capture>().index, 0);
    }

    #[test]
    fn stage_may_already_contain_its_empty_level_but_never_an_existing_tile() {
        let path = std::env::temp_dir().join(format!("satellite_capture_{}", uuid::Uuid::new_v4()));
        prepare_output(&path).unwrap();
        let level = path.join("8");
        fs::create_dir(&level).unwrap();
        prepare_output(&path).unwrap();
        let existing = level.join("0,0.jpg");
        fs::write(&existing, b"old").unwrap();
        assert!(prepare_output(&path).is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"old");
        fs::remove_file(existing).unwrap();
        fs::remove_dir(level).unwrap();
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn level_eight_seam_meets_in_bevy_world_metres() {
        let west = Tile {
            level: 8,
            x: 127,
            y: 121,
        };
        let east = Tile {
            level: 8,
            x: 128,
            y: 121,
        };
        assert_eq!(west.metres(), 20.0);
        assert_eq!(east.centre().x - west.centre().x, 20.0);
        assert_eq!(east.centre().z, -18.0);
        assert_eq!(east.centre().x, 138.0);
    }

    #[test]
    fn rejects_a_batch_that_exceeds_scene_and_vegetation_coverage() {
        let job = |x: u16, level: u8| Job {
            realm: String::new(),
            content_server: String::new(),
            occupied_parcels: HashSet::new(),
            scenes: Vec::new(),
            tiles: vec![
                Tile {
                    level: 8,
                    x: 5,
                    y: 8,
                },
                Tile { level, x, y: 9 },
            ],
        };
        assert!(job(7, 8).validate().is_ok());
        assert!(job(8, 8).validate().is_err());
        assert!(job(7, 7).validate().is_err());
    }
}
