#![forbid(unsafe_code)]

use std::{collections::VecDeque, marker::PhantomData, time::Duration};

use dcl_types::TryRecvError;
use system_bridge::SystemApi;
use web_time::SystemTime;

use bevy::{
    diagnostic::FrameCount,
    ecs::{
        query::Has,
        schedule::{ExecutorKind, ScheduleLabel},
        system::SystemParam,
    },
    math::{FloatOrd, Vec3A, Vec3Swizzles},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    scene::scene_spawner_system,
    time::common_conditions::on_real_timer,
    utils::synccell::SyncCell,
    window::PrimaryWindow,
    winit::WinitWindows,
};

use common::{
    rpc::{RpcCall, RpcCallEvent, RpcOrigin},
    sets::{SceneLoopSets, SceneSets},
    structs::{
        AppConfig, AppError, CurrentRealm, DebugInfo, EditorMode, NoRenderApp, PhotoMode,
        PreviewMode, PrimaryCamera, PrimaryUser, SessionGraphics, TimeOfDay,
    },
    util::{dcl_assert, TryPushChildrenEx},
};
use comms::{
    global_crdt::GlobalCrdtState, scene_messages::SceneMessagesDelivered, SceneRoomConnection,
    SetCurrentScene,
};
use dcl_component::{
    proto_components::{
        common::BorderRect,
        sdk::components::{PbEngineInfo, PbRealmInfo, PbUiCanvasInformation},
    },
    transform_and_parent::DclTransformAndParent,
    DclReader, DclWriter, SceneComponentId, SceneEntityId,
};
use dcl_types::{
    interface::CrdtType, scene_response_channel, RendererResponse, SceneCensus, SceneId,
    SceneLogLevel, SceneLogMessage, SceneResponse, SceneResponseReceiver, SceneWake,
    TaggedSceneResponseSender,
};
use initialize_scene::{PortableScenes, TestingData};
use ipfs::SceneIpfsLocation;
use primary_entities::PrimaryEntities;
use ui_core::ui_actions::{Click, On};
use update_world::lights::LightsPlugin;
use util::SceneUtilPlugin;
mod debug_panel;

use web_time::Instant;

use crate::{
    asset_preload::plugin::AssetPreloadPlugin,
    initialize_scene::{CurrentImposterScene, PointerResult, SuperUserScene},
    scene_partition::{
        publish_download_priorities, queue_age, scene_tick_rate, tick_rate_allows,
        tick_rate_caps_lifted, update_scene_partitions, Partition, BEHIND_SCENE_TICK_PENALTY,
        GLOBAL_UPDATE_BACKLOG_DUE, SCENE_MESSAGE_BACKLOG_DUE,
    },
};
use common::partition::PartitionData;

use self::{
    initialize_scene::{
        LiveScenes, NoParcelScene, SceneLifecyclePlugin, SceneLoading, ScenePointers, PARCEL_SIZE,
    },
    renderer_context::{
        RendererSceneContext, SceneState, SCENE_FIRST_DISPATCH_TICK, SCENE_LOADED_TICK,
    },
    update_scene::SceneInputPlugin,
    update_world::{CrdtExtractors, SceneOutputPlugin},
};
use dcl_component::ComponentNameRegistry;

pub mod asset_preload;
pub mod automatic_testing;
mod loop_pacing;
pub mod visible_content_bytes;
mod voice_block;
/// Region decomposition, in `common` so `comms` can reach it too; re-exported here because this is
/// where it has always lived for callers.
pub use common::bounds_calc;
pub mod gltf_resolver;
pub mod initialize_scene;
pub mod load_timing;
pub mod permissions;
pub mod portables;
pub mod primary_entities;
pub mod renderer_context;
pub mod scene_lod;
pub mod scene_partition;
pub mod scene_spawn_slice;
mod scene_traffic;
mod stage;
#[cfg(test)]
pub mod test;
pub mod update_scene;
pub mod update_world;
pub mod util;

// bookkeeping struct for javascript execution of scenes
#[derive(Resource)]
pub struct SceneUpdates {
    pub sender: TaggedSceneResponseSender,
    // on wasm this is std's mpsc Receiver, which is !Sync; SyncCell only hands it out through &mut
    receiver: SyncCell<SceneResponseReceiver>,
    pub jobs_in_flight: HashSet<Entity>,
    pub update_deadline: SystemTime,
    pub eligible_jobs: usize,
    pub loop_end_time: Instant,
    /// The frame length `run_scene_loop` last targeted (vsync refresh rate or the fps target,
    /// with the session override); None when the target is uncapped (fps 0).
    pub frame_target: Option<Duration>,
    pub(crate) scene_queue: VecDeque<QueuedScene>,
    /// Engine frames since startup (one per `update_scene_priority` run).
    pub frames: u64,
    /// Scene-frames lost because the scene's previous job was still in flight when
    /// the eligible queue was snapshotted, so it could not be dispatched this frame.
    pub skipped_in_flight: u64,
    /// Scene-frames lost because the scene had already been dispatched this frame.
    pub skipped_already_sent: u64,
    /// Scene-frames skipped because the scene's distance band allowed no tick yet
    /// (`scene_tick_rate`).
    pub(crate) skipped_rate_capped: u64,
    /// Ticks sent to a capped scene before its band allowed, because of the global updates or
    /// peer messages it had not read (`GLOBAL_UPDATE_BACKLOG_DUE`, `SCENE_MESSAGE_BACKLOG_DUE`).
    pub(crate) released_by_backlog: u64,
    /// Whether `/scene_tick_rate_caps false` turned the distance bands off.
    pub(crate) tick_rate_caps_off: bool,
    /// Named scene entities that must be scheduled every frame (e.g. the
    /// movement controller). These scenes bypass the `scene_threads` limit
    /// but still occupy slots, preventing non-priority scenes from running.
    pub priority_scenes: HashMap<&'static str, Entity>,
}

/// A scene due this frame.
pub(crate) struct QueuedScene {
    pub(crate) scene: Entity,
    /// The queue key ([`scene_tick_key`]).
    pub(crate) key: FloatOrd,
    /// Whether it is due before its band allows, on unread global updates or peer messages
    /// (`GLOBAL_UPDATE_BACKLOG_DUE`, `SCENE_MESSAGE_BACKLOG_DUE`).
    pub(crate) due_on_backlog: bool,
}

impl SceneUpdates {
    pub fn receiver(&mut self) -> &mut SceneResponseReceiver {
        self.receiver.get()
    }

    /// The scene the next loop pass would start, if any. Priority scenes bypass the
    /// thread limit (but still occupy slots, preventing non-priority scenes from
    /// running). Non-priority scenes respect the limit.
    fn next_scene_to_start(&self, scene_threads: usize) -> Option<Entity> {
        let ent = self.scene_queue.front()?.scene;
        (self.jobs_in_flight.len() < scene_threads
            || self.priority_scenes.values().any(|&e| e == ent))
        .then_some(ent)
    }
}

#[derive(Debug)]
pub struct SceneThreadHandle {
    pub sender: tokio::sync::mpsc::UnboundedSender<RendererResponse>,
    // never sent on; dropping it with the handle is the kill signal the scene host
    // listens for. None on native, where the sender drop itself crosses the IPC
    // boundary and triggers the kill.
    pub kill_guard: Option<tokio::sync::oneshot::Sender<()>>,
    /// Whether the engine wakes the scene's runtime when it sends it something; set each frame
    /// from `player_scenes`.
    pub wake: SceneWake,
}

/// Emitted by [`receive_scene_updates`] when the scene thread responds to a
/// [`RendererResponse::GetCrdtSnapshot`] request.
#[derive(Event)]
pub struct CrdtSnapshotEvent {
    pub scene_entity: Entity,
    pub crdt: dcl_types::interface::CrdtStore,
}

/// Carries the response to a [`RendererResponse::AllocateEntity`] request: one result per requested
/// slot (`Ok(id)` instantiated, `Err` couldn't be allocated).
#[derive(Event)]
pub struct EntityAllocatedEvent {
    pub scene_entity: Entity,
    pub results: Vec<Result<dcl_component::SceneEntityId, dcl_types::AllocError>>,
}

// event which can be sent from anywhere to trigger replacing the current scene with the one specified
#[derive(Event)]
pub struct LoadSceneEvent {
    pub entity: Option<Entity>,
    pub location: SceneIpfsLocation,
    pub super_user: bool,
}

// this component is present on the bevy entity which maps to a scene entity explicitly
#[derive(Component, Debug, Clone)]
pub struct SceneEntity {
    pub root: Entity,
    pub scene_id: SceneId,
    pub id: SceneEntityId,
}

// this component is present on bevy entities which either
// - map to a scene entity
// - are owned by a scene entity
#[derive(Component, Debug, Clone, Copy)]
pub struct ContainerEntity {
    pub container: Entity,
    pub root: Entity,
    pub container_id: SceneEntityId,
}

// resource for adding toasts
#[derive(Resource, Default)]
pub struct Toasts(pub HashMap<String, Toast>);

#[derive(SystemParam)]
pub struct Toaster<'w, 's> {
    toasts: ResMut<'w, Toasts>,
    time: Res<'w, Time>,
    _p: PhantomData<&'s ()>,
}

impl Toaster<'_, '_> {
    pub fn do_add_toast(
        &mut self,
        key: impl Into<String>,
        message: impl Into<String>,
        on_click: Option<On<Click>>,
    ) {
        let key = key.into();
        let message = message.into();
        if let Some(existing) = self.toasts.0.get_mut(&key) {
            if existing.message == message {
                existing.last_update = self.time.elapsed_secs_f64();
                return;
            }
        }

        self.toasts.0.insert(
            key,
            Toast {
                message,
                time: self.time.elapsed_secs_f64(),
                last_update: self.time.elapsed_secs_f64(),
                on_click,
            },
        );
    }

    pub fn add_toast(&mut self, key: impl Into<String>, message: impl Into<String>) {
        self.do_add_toast(key, message, None)
    }

    pub fn add_clicky_toast(
        &mut self,
        key: impl Into<String>,
        message: impl Into<String>,
        on_click: On<Click>,
    ) {
        self.do_add_toast(key, message, Some(on_click))
    }

    pub fn clear_toast(&mut self, key: &str) {
        self.toasts.0.remove(key);
    }
}

pub struct Toast {
    pub message: String,
    pub time: f64,
    pub last_update: f64,
    pub on_click: Option<On<Click>>,
}

// plugin which creates and runs scripts
pub struct SceneRunnerPlugin;

/// What the scene loop did in the frame.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct SceneLoopTiming {
    /// From the loop's start until its deadline passed or no scene work remained.
    pub scene_loop_ms: f32,
    /// The frame limiter's sleep after the loop (native only; 0 on web).
    pub frame_limiter_sleep_ms: f32,
    /// Runs of the scene schedule in the loop.
    pub scene_schedule_run_count: u32,
    /// Scenes still eligible for a tick when the loop ended.
    pub eligible_scene_jobs_left_count: u32,
    /// The monitor's refresh rate in whole hertz, rounded up past it (60 Hz gives 61), when winit
    /// reports one (native only). See [`SessionGraphics::paced_fps`].
    pub refresh_hz: Option<usize>,
}

#[derive(Resource)]
pub struct SceneLoopSchedule {
    schedule: Schedule,
}

/// An empty scene loop, labelled `SceneLoopLabel`.
impl Default for SceneLoopSchedule {
    fn default() -> Self {
        Self {
            schedule: Schedule::new(SceneLoopLabel),
        }
    }
}

/// The time from the start of one scene loop pass to the start of the next while the loop
/// can only wait for replies.
const SCENE_REPLY_POLL: Duration = Duration::from_micros(250);

// left px, top px, right px, bottom px
#[derive(Default, Resource)]
pub struct InteractableArea(pub Option<Vec4>);

/// Tells scenes they run on a phone: they get the mobile platform and the mobile client's
/// interactable area, scaled to the window. The window keeps its own size, so the host makes it
/// phone-shaped (on web, the editor host sizes `#mygame-canvas`). The platform is fixed in a
/// scene's `CrdtContext` when it spawns and the SDK caches `getExplorerInformation` at module
/// load, so a scene picks the switch up when reloaded; the canvas size and interactable area
/// apply live. Native touch controls are not drawn.
#[derive(Default, Resource, PartialEq)]
pub struct MobileUiEmulation(pub bool);

/// the mobile client's UI canvas width and its interactable area on it (left, top, right,
/// bottom), as godot-explorer reports them for a 1600x720 landscape phone
pub const MOBILE_CANVAS_WIDTH: f32 = 1600.0;
pub const MOBILE_INTERACTABLE_AREA: Vec4 = Vec4::new(436.0, 32.0, 108.0, 45.0);

impl MobileUiEmulation {
    /// the mobile interactable area on a window this wide, or None when off
    pub fn interactable_area(&self, width: f32) -> Option<Vec4> {
        self.0
            .then(|| MOBILE_INTERACTABLE_AREA * (width / MOBILE_CANVAS_WIDTH))
    }
}

#[cfg(test)]
mod mobile_ui_tests {
    use super::*;

    #[test]
    fn scales_the_interactable_area_from_the_phone_width() {
        let on = MobileUiEmulation(true);
        assert_eq!(on.interactable_area(1600.0), Some(MOBILE_INTERACTABLE_AREA));
        let half = on.interactable_area(800.0).unwrap();
        assert!(
            half.abs_diff_eq(Vec4::new(218.0, 16.0, 54.0, 22.5), 1e-4),
            "{half}"
        );
    }

    #[test]
    fn no_area_when_off() {
        assert_eq!(MobileUiEmulation(false).interactable_area(1600.0), None);
    }
}

#[derive(SystemParam)]
struct ScreenAreas<'w> {
    interactable: Res<'w, InteractableArea>,
    mobile: Res<'w, MobileUiEmulation>,
}

/// A full-screen HUD surface covers the world (`SystemApi::SetUiFocus.covered`).
#[derive(Default, Resource)]
pub struct HudFullscreen(pub bool);

/// A HUD surface (panel, popup, prompt) is active (`SystemApi::SetUiFocus.ui`).
#[derive(Default, Resource)]
pub struct HudFocus(pub bool);

/// Frame-global inputs to `PBEngineInfo`. The world is hidden from the user while the engine's
/// loading backdrop (player `OutOfWorld`) or a full-screen HUD surface covers it.
#[derive(SystemParam)]
struct EngineInfoSource<'w, 's> {
    frame: Res<'w, FrameCount>,
    hud_fullscreen: Res<'w, HudFullscreen>,
    oow: Query<'w, 's, (), (With<PrimaryUser>, With<OutOfWorld>)>,
}

impl EngineInfoSource<'_, '_> {
    fn scene_hidden(&self) -> bool {
        self.hud_fullscreen.0 || !self.oow.is_empty()
    }
}

impl InteractableArea {
    pub fn get_or_default(&self, width: f32, height: f32) -> Vec4 {
        self.0.unwrap_or_else(|| {
            let vmin = width.min(height);
            Vec4::new(vmin * 0.27, vmin * 0.06, vmin * 0.12, vmin * 0.06)
        })
    }
}

#[derive(ScheduleLabel, Hash, PartialEq, Eq, Clone, Copy, Debug)]
pub struct SceneLoopLabel;

impl Plugin for SceneRunnerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CrdtExtractors>();
        app.init_resource::<ComponentNameRegistry>();
        app.init_resource::<DebugInfo>();
        app.init_resource::<Toasts>();
        app.init_resource::<TestingData>();
        app.init_resource::<InteractableArea>();
        app.init_resource::<MobileUiEmulation>();
        app.init_resource::<HudFullscreen>();
        app.init_resource::<HudFocus>();
        // shared by pointer results, trigger areas and the avatar crate — owned here so
        // trigger areas keep working when the pointer-result systems are skipped
        app.init_resource::<update_scene::pointer_results::AvatarColliders>();
        app.init_resource::<update_scene::pointer_results::PointerRay>();
        // Default false; the app entry overrides it from the --editor arg / boot param.
        app.init_resource::<EditorMode>();

        // let (sender, receiver) = tokio::sync::mpsc::channel(1000);
        let (sender, receiver) = scene_response_channel();
        app.insert_resource(SceneUpdates {
            sender,
            receiver: SyncCell::new(receiver),
            jobs_in_flight: Default::default(),
            update_deadline: web_time::SystemTime::now(),
            eligible_jobs: 0,
            scene_queue: Default::default(),
            loop_end_time: Instant::now(),
            frame_target: None,
            priority_scenes: Default::default(),
            frames: 0,
            skipped_in_flight: 0,
            skipped_already_sent: 0,
            skipped_rate_capped: 0,
            released_by_backlog: 0,
            tick_rate_caps_off: false,
        });

        app.add_event::<LoadSceneEvent>();
        app.add_event::<AppError>();
        app.add_event::<CrdtSnapshotEvent>();
        app.add_event::<EntityAllocatedEvent>();

        app.configure_sets(
            Update,
            (
                SceneSets::UiActions,
                SceneSets::Init.after(scene_spawner_system),
                SceneSets::PostInit,
                SceneSets::Input,
                SceneSets::RunLoop,
                SceneSets::PostLoop,
                SceneSets::RestrictedActions,
            )
                .chain(),
        );

        app.add_plugins(SceneLifecyclePlugin);
        app.add_plugins(portables::PortableExperiencesPlugin);

        app.add_systems(
            Update,
            (
                update_scene_partitions,
                publish_download_priorities,
                update_scene_priority,
                run_scene_loop,
            )
                .chain()
                .in_set(SceneSets::RunLoop),
        );
        app.add_plugins(loop_pacing::LoopPacingPlugin);

        let mut scene_loop = SceneLoopSchedule::default();
        let scene_schedule = &mut scene_loop.schedule;
        // most passes find nothing to do, so handing each system to a worker costs more
        // than running it
        scene_schedule.set_executor_kind(ExecutorKind::SingleThreaded);

        scene_schedule.configure_sets(
            (
                SceneLoopSets::SendToScene,
                SceneLoopSets::ReceiveFromScene,
                SceneLoopSets::Lifecycle,
                SceneLoopSets::UpdateWorld,
            )
                .chain(),
        );

        scene_schedule.add_systems(send_scene_updates.in_set(SceneLoopSets::SendToScene));
        scene_schedule.add_systems(receive_scene_updates.in_set(SceneLoopSets::ReceiveFromScene));
        scene_schedule.add_systems(process_scene_entity_lifecycle.in_set(SceneLoopSets::Lifecycle));

        app.insert_resource(scene_loop);

        app.add_plugins(SceneInputPlugin);
        app.add_plugins(SceneOutputPlugin);
        app.add_plugins(SceneUtilPlugin);
        if app.world().get_resource::<NoRenderApp>().is_none() {
            app.add_systems(Update, scene_traffic::track_parcel.in_set(SceneSets::Input));
            app.add_plugins(debug_panel::SceneDebugPanelPlugin);
            app.add_plugins(LightsPlugin);
            app.add_plugins(scene_lod::SceneLodPlugin);
        }
        app.add_plugins(AssetPreloadPlugin);
        app.add_plugins(scene_spawn_slice::SceneSpawnSlicePlugin);

        app.init_resource::<permissions::PermissionsInForce>();
        app.add_systems(
            Update,
            (
                update_scene_room,
                voice_block::update_scene_voice_block,
                permissions::publish_permissions_in_force
                    .after(update_world::camera_mode_area::update_camera_mode_area)
                    .after(update_world::avatar_modifier_area::update_avatar_modifier_area),
            )
                .in_set(SceneSets::PostLoop),
        );
        app.init_resource::<load_timing::FirstRingTiming>();
        app.add_systems(
            Update,
            load_timing::report_scene_load_times.in_set(SceneSets::PostLoop),
        );
        app.add_systems(Update, log_app_errors.in_set(SceneSets::PostLoop));
        app.add_systems(Update, set_ui_constraints.in_set(SceneSets::PostLoop));

        app.add_systems(
            Update,
            push_time_to_crdt
                .in_set(SceneSets::Input)
                .run_if(on_real_timer(Duration::from_secs(1))),
        );
        app.add_systems(Update, push_camera_fov_to_crdt.in_set(SceneSets::Input));

        app.add_systems(PostUpdate, consume_toasts);
    }
}

fn run_scene_loop(world: &mut World) {
    let mut window_query = world.query_filtered::<Entity, With<PrimaryWindow>>();
    let winit_windows = world.get_non_send_resource::<WinitWindows>();
    let refresh_rate = window_query
        .single(world)
        .ok()
        .and_then(|window_ent| winit_windows.and_then(|ww| ww.get_window(window_ent)))
        .and_then(|window| window.current_monitor())
        .and_then(|monitor| monitor.refresh_rate_millihertz());
    // TODO this should use video mode if we add fullscreen video modes
    let refresh_hz = refresh_rate.map(|rr| ((rr as f64 + 999.0) / 1000.0).ceil() as usize);
    let fps = SessionGraphics::paced_fps(
        world.get_resource::<SessionGraphics>(),
        world.resource::<AppConfig>(),
        refresh_hz,
    ) as f64;
    let scene_threads = world.resource::<AppConfig>().scene_threads;
    let mut loop_schedule = world.resource_mut::<SceneLoopSchedule>();
    let mut schedule = std::mem::take(&mut loop_schedule.schedule);

    let frame_target = (fps != 0.0).then(|| Duration::from_nanos((1e9 / fps) as u64));
    let start_loop_time = Instant::now();
    let mut paced = world
        .resource_mut::<loop_pacing::LoopPacing>()
        .begin(start_loop_time, frame_target);
    let target_end_time = paced.deadline;

    let mut updates = world.resource_mut::<SceneUpdates>();
    updates.loop_end_time = target_end_time;
    updates.frame_target = frame_target;

    // run at least once to collect updates even if no scenes are eligible
    let mut run_once = false;
    let mut scene_schedule_run_count = 0u32;

    // run until time elapsed or all scenes are updated
    while !run_once
        || (Instant::now() < target_end_time
            && (world.resource::<SceneUpdates>().eligible_jobs > 0
                || !world.resource::<SceneUpdates>().jobs_in_flight.is_empty()))
    {
        let pass_start = Instant::now();
        paced.pass_start();
        schedule.run(world);
        run_once = true;
        scene_schedule_run_count += 1;

        // with no scene to start, only a reply can give the next pass anything to do
        let updates = world.resource::<SceneUpdates>();
        if !updates.jobs_in_flight.is_empty()
            && updates.next_scene_to_start(scene_threads).is_none()
        {
            let next_pass = (pass_start + SCENE_REPLY_POLL).min(paced.last_wait_end);
            if let Some(wait) = next_pass.checked_duration_since(Instant::now()) {
                paced.wait(world, next_pass, wait);
            }
        }
    }
    let loop_end_time = Instant::now();
    let eligible_scene_jobs_left_count = world.resource::<SceneUpdates>().eligible_jobs as u32;

    world.resource_mut::<SceneLoopSchedule>().schedule = schedule;

    // natively, with a frame cap, the frame limiter sleeps to the deadline
    world
        .resource_mut::<loop_pacing::LoopPacing>()
        .end(paced, loop_end_time);
    let frame_limiter_sleep_ms = loop_end_time.elapsed().as_secs_f32() * 1000.0;
    world.insert_resource(SceneLoopTiming {
        scene_loop_ms: (loop_end_time - start_loop_time).as_secs_f32() * 1000.0,
        frame_limiter_sleep_ms,
        scene_schedule_run_count,
        eligible_scene_jobs_left_count,
        refresh_hz,
    });
}

fn update_scene_priority(
    mut scenes: Query<
        (
            Entity,
            Option<&Partition>,
            &mut RendererSceneContext,
            Option<&SuperUserScene>,
            Option<&SceneMessagesDelivered>,
        ),
        Without<SceneLoading>,
    >,
    player: Query<Entity, With<PrimaryUser>>,
    rendering_camera: Query<(&PrimaryCamera, Has<PhotoMode>), With<Camera>>,
    crdt_contexts: Query<&GlobalCrdtState>,
    imposter_scene: Res<CurrentImposterScene>,
    mut updates: ResMut<SceneUpdates>,
    time: Res<Time>,
    containing_scene: ContainingScene,
) {
    updates.eligible_jobs = 0;
    updates.frames += 1;

    let PlayerScenes {
        active: active_scenes,
        wake: wake_scenes,
    } = player_scenes(
        player.single().ok(),
        &containing_scene,
        &updates.priority_scenes,
    );

    let elapsed = time.elapsed_secs_f64();
    let caps_lifted =
        tick_rate_caps_lifted(rendering_camera.single().ok(), updates.tick_rate_caps_off);
    let rate_capped = caps_lifted.is_none();
    let imposter_hash = match &imposter_scene.0 {
        Some((PointerResult::Exists { hash, .. }, _)) => Some(hash.as_str()),
        _ => None,
    };
    for (ent, maybe_partition, mut context, maybe_super, _) in scenes.iter_mut() {
        // before this frame's dispatch
        if let Some(wake) = context.wake() {
            wake.set(wake_scenes.contains(&ent));
        }
        let full_rate = !rate_capped
            || active_scenes.contains(&ent)
            || wake_scenes.contains(&ent)
            || maybe_super.is_some()
            || context.inspected
            || imposter_hash == Some(&*context.hash)
            || context.tick_number < SCENE_LOADED_TICK;
        let partition = maybe_partition.map_or(PartitionData::NEAREST, |p| p.0);
        context.tick_rate_cap = (!full_rate).then(|| scene_tick_rate(&partition));
        // mark scenes that have been in-flight past the timeout as broken and free their
        // slot, so a wedged scene worker can't hold a scene thread forever
        if not_responding(
            context.in_flight(),
            context.inspected,
            maybe_super.is_some(),
            elapsed - context.last_sent,
        ) {
            warn!(
                "scene {} ({} @ {}) has not responded for {:.0}s, marking broken",
                context.hash,
                context.title,
                context.base,
                elapsed - context.last_sent
            );
            // dropping the thread handle closes the scene's renderer channel, which
            // signals the scene host to terminate the worker's isolate
            context.state = SceneState::Broken;
            updates.jobs_in_flight.remove(&ent);
        }
    }

    // check all in-flight scenes still exist
    let mut missing_in_flight = updates.jobs_in_flight.clone();

    // scene-frames lost this frame, tallied locally: the two closures below cannot
    // both borrow `updates` mutably at once.
    let mut skipped_in_flight = 0u64;
    let mut skipped_already_sent = 0u64;
    let mut skipped_rate_capped = 0u64;

    // sort eligible scenes
    updates.scene_queue = scenes
        .iter_mut()
        .filter(|(ent, _, context, maybe_super, _)| {
            missing_in_flight.remove(ent);
            let allow = !context.in_flight() && context.schedulable(maybe_super.is_some());
            if context.in_flight() {
                skipped_in_flight += 1;
            }
            if !allow {
                debug!(
                    "skipping {ent} (@{}) on {:?}",
                    context.base,
                    (
                        context.in_flight(),
                        context.broken(),
                        &context.blocked,
                        maybe_super.is_some()
                    )
                )
            }
            allow
        })
        .filter_map(|(ent, maybe_partition, mut context, _, delivered)| {
            let partition = maybe_partition.map_or(PartitionData::NEAREST, |p| p.0);
            let active = active_scenes.contains(&ent);
            context.priority = if active { 0.0 } else { partition.sqr_distance };
            let not_yet_run = context.last_sent < time.elapsed_secs_f64();

            if !context.in_flight() && !not_yet_run {
                skipped_already_sent += 1;
            }

            if context.in_flight() || !not_yet_run {
                return None;
            }
            let age = time.elapsed_secs_f64() - context.last_sent;
            let mut due_on_backlog = false;
            if let Some(rate) = context.tick_rate_cap {
                if !tick_rate_allows(rate, age, time.delta_secs_f64()) {
                    let (sent, delivered) = backlog_counts(&context, &crdt_contexts, delivered);
                    let unread_updates = sent.saturating_sub(context.global_updates_read);
                    let unread_messages = delivered.saturating_sub(context.scene_messages_read);
                    if unread_updates < GLOBAL_UPDATE_BACKLOG_DUE
                        && unread_messages < SCENE_MESSAGE_BACKLOG_DUE
                    {
                        skipped_rate_capped += 1;
                        return None;
                    }
                    due_on_backlog = true;
                }
            }
            updates.eligible_jobs += 1;
            let age = queue_age(
                context.tick_rate_cap,
                due_on_backlog,
                age,
                time.delta_secs_f64(),
            );
            Some(QueuedScene {
                scene: ent,
                key: scene_tick_key(partition, active, age),
                due_on_backlog,
            })
        })
        .collect();
    updates.skipped_in_flight += skipped_in_flight;
    updates.skipped_already_sent += skipped_already_sent;
    updates.skipped_rate_capped += skipped_rate_capped;
    updates
        .scene_queue
        .make_contiguous()
        .sort_by_key(|queued| queued.key);

    // remove any scenes we didn't see from the in-flight set
    updates.jobs_in_flight = &updates.jobs_in_flight - &missing_in_flight;
}

/// The scenes the player is in and the scenes the engine wakes ([`player_scenes`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PlayerScenes {
    /// The scenes the player is in, which tick first ([`ContainingScene::get`]).
    pub active: HashSet<Entity>,
    /// The scenes whose runtimes the engine wakes when it sends them something ([`SceneWake`]; the
    /// web relays wait for it, the others keep their poll).
    pub wake: HashSet<Entity>,
}

/// The scenes the player is in and the scenes the engine wakes: the parcel scene under the player,
/// also while they are kept out of the world arriving at a teleport's destination
/// ([`ContainingScene::get_oow`]), every portable experience, and the named priority scenes (the
/// movement scene). Without a player, or before it has a position, the player is in no scene and
/// the portable experiences and the priority scenes wake.
fn player_scenes(
    player: Option<Entity>,
    containing_scene: &ContainingScene,
    priority_scenes: &HashMap<&'static str, Entity>,
) -> PlayerScenes {
    let mut scenes = player
        .and_then(|player| containing_scene.get_in_and_at(player))
        .unwrap_or_else(|| PlayerScenes {
            active: HashSet::default(),
            wake: containing_scene.get_portables(false),
        });
    scenes.wake.extend(priority_scenes.values());
    scenes
}

/// The global updates the scene's crdt context has sent and the peer messages `delivered` holds.
fn backlog_counts(
    context: &RendererSceneContext,
    crdt_contexts: &Query<&GlobalCrdtState>,
    delivered: Option<&SceneMessagesDelivered>,
) -> (u64, u64) {
    let sent = context
        .crdt_context
        .and_then(|crdt_context| crdt_contexts.get(crdt_context).ok())
        .map_or(0, GlobalCrdtState::sent);
    (sent, delivered.map_or(0, |delivered| delivered.0))
}

/// Marks the scene sent at `now`, with every global update and peer message counted so far
/// ([`backlog_counts`]) read, and counts the dispatch in `released_by_backlog` when it was due on
/// a backlog.
fn record_dispatch(
    context: &mut RendererSceneContext,
    now: f64,
    crdt_contexts: &Query<&GlobalCrdtState>,
    delivered: Option<&SceneMessagesDelivered>,
    due_on_backlog: bool,
    released_by_backlog: &mut u64,
) {
    let (sent, delivered) = backlog_counts(context, crdt_contexts, delivered);
    context.set_in_flight(true);
    context.last_sent = now;
    context.global_updates_read = sent;
    context.scene_messages_read = delivered;
    if due_on_backlog {
        *released_by_backlog += 1;
    }
}

/// The queue key of a scene due this frame: its distance over its queue age (`queue_age`), 0
/// for the player's scenes. A scene behind the camera counts as
/// `BEHIND_SCENE_TICK_PENALTY` times farther: it still ticks, and yields first when frame time
/// runs short.
fn scene_tick_key(partition: PartitionData, active: bool, age: f64) -> FloatOrd {
    if active {
        return FloatOrd(0.0);
    }
    let penalty = if partition.is_behind {
        BEHIND_SCENE_TICK_PENALTY
    } else {
        1.0
    };
    FloatOrd(partition.sqr_distance / age as f32 * penalty)
}

// TODO: work out how to set this intelligently
// we need to keep enough scheduler time to ensure the main loop wakes enough
// otherwise we end up overrunning the budget
// also consider
// - reduce bevy async thread pool
// - reduce bevy primary thread pool
// - see if we can get v8 single threaded / no native threads working
// const MAX_CONCURRENT_SCENES: usize = 8;

#[cfg(test)]
mod tick_key_tests;

pub use common::structs::OutOfWorld;

// helper to get the scene entity containing a given world position
#[derive(SystemParam)]
pub struct ContainingScene<'w, 's> {
    pub transforms: Query<'w, 's, (&'static GlobalTransform, Has<OutOfWorld>)>,
    pointers: Res<'w, ScenePointers>,
    live_scenes: Res<'w, LiveScenes>,
    portable_scenes: Res<'w, PortableScenes>,
}

pub use common::partition::vec3_to_parcel;

/// The parcels within Chebyshev ring `ring` of `center`, `center` included: a square `2 * ring + 1`
/// parcels a side. A negative ring gives none.
pub fn ring_parcels(center: IVec2, ring: i32) -> impl Iterator<Item = IVec2> {
    (-ring..=ring).flat_map(move |x| (-ring..=ring).map(move |y| center + IVec2::new(x, y)))
}

pub fn parcel_to_vec3(parcel: IVec2) -> Vec3 {
    Vec3::new(
        (parcel.x as f32 + 0.5) * PARCEL_SIZE,
        0.,
        -(parcel.y as f32 + 0.5) * PARCEL_SIZE,
    )
}

impl ContainingScene<'_, '_> {
    // true if the set/placement of scenes changed this frame (pointer grid, live scenes,
    // portables). NOTE: this does NOT track entity movement — the `get*`/`get_area` lookups that
    // map an entity position to a scene also depend on that entity's GlobalTransform, so callers
    // gating on this must additionally detect the relevant position changing themselves.
    pub fn scene_layout_changed(&self) -> bool {
        self.pointers.is_changed()
            || self.live_scenes.is_changed()
            || self.portable_scenes.is_changed()
    }

    /// The hash of the scene on `parcel`, or why the parcel has none (yet).
    pub(crate) fn parcel_hash(&self, parcel: IVec2) -> Result<&str, NoParcelScene> {
        self.pointers.scene_hash(parcel)
    }

    /// The live scene on `parcel`, or why there is none (yet).
    pub(crate) fn parcel_scene(&self, parcel: IVec2) -> Result<Entity, NoParcelScene> {
        self.live(self.pointers.scene_hash(parcel)?)
    }

    /// [`Self::parcel_hash`] for the local player: a scene `bans` refuses them is
    /// [`NoParcelScene::Refused`] (`ScenePointers::admitted_hash`).
    pub(crate) fn admitted_hash(
        &self,
        parcel: IVec2,
        bans: &comms::SceneBanGate,
    ) -> Result<&str, NoParcelScene> {
        self.pointers.admitted_hash(parcel, bans)
    }

    /// [`Self::parcel_scene`] for the local player: a scene `bans` refuses them is
    /// [`NoParcelScene::Refused`], not one still to spawn.
    pub(crate) fn admitted_scene(
        &self,
        parcel: IVec2,
        bans: &comms::SceneBanGate,
    ) -> Result<Entity, NoParcelScene> {
        self.live(self.pointers.admitted_hash(parcel, bans)?)
    }

    fn live(&self, hash: &str) -> Result<Entity, NoParcelScene> {
        self.live_scenes
            .scenes
            .get(hash)
            .copied()
            .ok_or(NoParcelScene::NotSpawned)
    }

    // just the parcel at the position
    pub fn get_parcel_position(&self, position: Vec3) -> Option<Entity> {
        self.parcel_scene(vec3_to_parcel(position)).ok()
    }

    // just the parcel at the entity's position
    pub fn get_parcel(&self, ent: Entity) -> Option<Entity> {
        self.transforms.get(ent).ok().and_then(|(gt, oow)| {
            if oow {
                None
            } else {
                self.get_parcel_position(gt.translation())
            }
        })
    }

    // just the parcel at the entity's position, even if they are out of world
    pub fn get_parcel_oow(&self, ent: Entity) -> Option<Entity> {
        self.transforms
            .get(ent)
            .map(|(gt, _)| self.get_parcel_position(gt.translation()))
            .unwrap_or_default()
    }

    // the parcel at the position, plus any global scenes
    pub fn get_position(&self, position: Vec3) -> HashSet<Entity> {
        let mut results = HashSet::default();
        results.extend(self.get_parcel_position(position));
        results.extend(self.get_portables(false));
        results
    }

    pub fn get_portables(&self, only_super: bool) -> HashSet<Entity> {
        self.portable_scenes
            .iter()
            .flat_map(|(hash, source)| {
                if !source.super_user && only_super {
                    None
                } else {
                    self.live_scenes.scenes.get(hash)
                }
            })
            .copied()
            .collect()
    }

    // the parcel at the entity's position, plus any global scenes
    pub fn get(&self, ent: Entity) -> HashSet<Entity> {
        self.transforms
            .get(ent)
            .map(|(gt, oow)| self.scenes_in(oow, || self.get_position(gt.translation())))
            .unwrap_or_default()
    }

    // the scenes an entity is in, given the scenes at its position: out of world, only the
    // super-user portables
    fn scenes_in(
        &self,
        out_of_world: bool,
        at_position: impl FnOnce() -> HashSet<Entity>,
    ) -> HashSet<Entity> {
        if out_of_world {
            self.get_portables(true)
        } else {
            at_position()
        }
    }

    // the parcel at the entity's position, even if they are out of world (arriving: the player
    // is placed in the destination and kept out of world until it is ready), plus any global
    // scenes
    pub fn get_oow(&self, ent: Entity) -> HashSet<Entity> {
        self.transforms
            .get(ent)
            .map(|(gt, _)| self.get_position(gt.translation()))
            .unwrap_or_default()
    }

    /// [`Self::get`] and [`Self::get_oow`] of the player from one lookup of its position: the
    /// scenes it is in (`active`) and the scenes at its position even while it is out of world
    /// (`wake`). None while it has no position.
    pub(crate) fn get_in_and_at(&self, player: Entity) -> Option<PlayerScenes> {
        let (gt, oow) = self.transforms.get(player).ok()?;
        let wake = self.get_position(gt.translation());
        Some(PlayerScenes {
            active: self.scenes_in(oow, || wake.clone()),
            wake,
        })
    }

    // get all scenes within radius of the given entity, plus any global scenes
    pub fn get_area(&self, ent: Entity, radius: f32) -> HashSet<Entity> {
        let Some(focus) = self.transforms.get(ent).ok().and_then(|(gt, oow)| {
            if oow {
                None
            } else {
                Some(gt.translation().xz() * Vec2::new(1.0, -1.0))
            }
        }) else {
            return self.get_portables(false);
        };

        self.get_area_xz(focus, radius)
    }

    /// The scenes within `radius` of `position` on the ground plane, plus any global scenes.
    pub fn get_area_at(&self, position: Vec3, radius: f32) -> HashSet<Entity> {
        self.get_area_xz(position.xz() * Vec2::new(1.0, -1.0), radius)
    }

    // `focus` is in parcel orientation: world x, world -z
    fn get_area_xz(&self, focus: Vec2, radius: f32) -> HashSet<Entity> {
        let min_point = focus - Vec2::splat(radius);
        let max_point = focus + Vec2::splat(radius);

        let min_parcel = (min_point / PARCEL_SIZE).floor().as_ivec2();
        let max_parcel = (max_point / PARCEL_SIZE).floor().as_ivec2();

        let mut results = HashSet::default();

        for parcel_x in min_parcel.x..=max_parcel.x {
            for parcel_y in min_parcel.y..=max_parcel.y {
                results.extend(self.parcel_scene(IVec2::new(parcel_x, parcel_y)).ok());
            }
        }

        results.extend(self.get_portables(false));
        results
    }

    // get all scenes along a ray ordered by closest point, together with distance to closest point
    pub fn get_ray(&self, position: Vec3, mut ray: Vec3) -> Vec<(Entity, f32)> {
        // global scenes first
        let mut results: Vec<(Entity, f32)> = self
            .portable_scenes
            .iter()
            .flat_map(|(hash, _)| self.live_scenes.scenes.get(hash))
            .map(|ent| (*ent, 0.0))
            .collect();

        let mut distance = 0.0;

        if ray.length() == 0.0 {
            return results;
        }

        if ray.length() > 1000.0 {
            ray = ray.normalize() * 1000.0;
        }

        let length = ray.length();
        let dir = ray / length;
        if !length.is_finite() || length <= 0.0 || !position.is_finite() {
            return results;
        }
        let mut parcel = vec3_to_parcel(position);

        loop {
            if let Some(scene) = self.get_parcel_position(parcel_to_vec3(parcel)) {
                if !results.iter().any(|(ent, _)| *ent == scene) {
                    results.push((scene, distance));
                }
            }

            // distance along the ray to the current parcel's far edge on each axis
            let x_dist = if dir.x > 0.0 {
                ((parcel.x + 1) as f32 * PARCEL_SIZE - position.x) / dir.x
            } else if dir.x < 0.0 {
                (parcel.x as f32 * PARCEL_SIZE - position.x) / dir.x
            } else {
                f32::INFINITY
            };
            // parcel y runs along world -z
            let z_dist = if dir.z > 0.0 {
                (-parcel.y as f32 * PARCEL_SIZE - position.z) / dir.z
            } else if dir.z < 0.0 {
                (-(parcel.y + 1) as f32 * PARCEL_SIZE - position.z) / dir.z
            } else {
                f32::INFINITY
            };

            distance = x_dist.min(z_dist);
            if distance > length {
                return results;
            }

            if x_dist < z_dist {
                parcel.x += dir.x.signum() as i32;
            } else {
                parcel.y -= dir.z.signum() as i32;
            }
        }
    }
}

#[cfg(test)]
mod player_scenes_tests {
    use super::*;
    use crate::initialize_scene::PointerResult;
    use bevy::ecs::system::RunSystemOnce;
    use common::structs::CameraOverride;

    // parcel (2,2) is x 32..48, z -48..-32; (3,2) is x 48..64
    const HERE: Vec3 = Vec3::new(40.0, 0.0, -40.0);
    const EAST: Vec3 = Vec3::new(56.0, 0.0, -40.0);

    struct Scenes {
        here: Entity,
        east: Entity,
        portable: Entity,
        player: Entity,
    }

    // scenes on parcels (2,2) and (3,2), a portable experience, and the player on (2,2)
    fn scenes(world: &mut World) -> Scenes {
        let here = world.spawn_empty().id();
        let east = world.spawn_empty().id();
        let portable = world.spawn_empty().id();
        let mut pointers = ScenePointers::default();
        let mut live = LiveScenes::default();
        for (hash, scene, parcel) in [
            ("here", here, IVec2::new(2, 2)),
            ("east", east, IVec2::new(3, 2)),
        ] {
            live.scenes.insert(hash.to_owned(), scene);
            pointers.insert(
                parcel,
                PointerResult::Exists {
                    hash: hash.to_owned(),
                    urn: None,
                },
            );
        }
        live.scenes.insert("portable".to_owned(), portable);
        let mut portables = PortableScenes::default();
        portables.insert(
            "portable".to_owned(),
            initialize_scene::PortableSource {
                pid: "portable".to_owned(),
                parent_scene: None,
                ens: None,
                super_user: false,
                kind: initialize_scene::PortableKind::Startup,
            },
        );
        world.insert_resource(pointers);
        world.insert_resource(live);
        world.insert_resource(portables);
        let player = world
            .spawn((
                PrimaryUser::default(),
                GlobalTransform::from_translation(HERE),
            ))
            .id();
        Scenes {
            here,
            east,
            portable,
            player,
        }
    }

    fn player_scenes_of(world: &mut World, player: Entity, priority: Entity) -> PlayerScenes {
        world
            .run_system_once(move |containing: ContainingScene| {
                let priority = HashMap::from_iter([("movement_controller", priority)]);
                player_scenes(Some(player), &containing, &priority)
            })
            .unwrap()
    }

    #[test]
    fn the_scene_under_the_player_portables_and_the_movement_scene_wake() {
        let mut world = World::new();
        let Scenes {
            here,
            east,
            portable,
            player,
        } = scenes(&mut world);
        let movement = world.spawn_empty().id();

        let in_scene = |scene| PlayerScenes {
            active: HashSet::from_iter([scene, portable]),
            wake: HashSet::from_iter([scene, portable, movement]),
        };
        assert_eq!(
            player_scenes_of(&mut world, player, movement),
            in_scene(here)
        );

        // onto the next parcel: its scene replaces the one left
        *world.get_mut::<GlobalTransform>(player).unwrap() =
            GlobalTransform::from_translation(EAST);
        assert_eq!(
            player_scenes_of(&mut world, player, movement),
            in_scene(east)
        );

        // a teleport's arrival: out of the world at the destination, whose scene wakes already;
        // the player is in no scene but the super-user portables until it is ready
        world.entity_mut(player).insert(OutOfWorld::default());
        *world.get_mut::<GlobalTransform>(player).unwrap() =
            GlobalTransform::from_translation(HERE);
        assert_eq!(
            player_scenes_of(&mut world, player, movement),
            PlayerScenes {
                active: HashSet::default(),
                wake: HashSet::from_iter([here, portable, movement]),
            }
        );
    }

    /// Before the player has a position, as without a player, it is in no scene, and the
    /// portables and the movement scene wake.
    #[test]
    fn without_a_position_the_portables_and_the_movement_scene_wake() {
        let mut world = World::new();
        let Scenes {
            portable, player, ..
        } = scenes(&mut world);
        let movement = world.spawn_empty().id();
        let no_position = PlayerScenes {
            active: HashSet::default(),
            wake: HashSet::from_iter([portable, movement]),
        };

        world.entity_mut(player).remove::<GlobalTransform>();
        assert_eq!(player_scenes_of(&mut world, player, movement), no_position);
        let no_player = world
            .run_system_once(move |containing: ContainingScene| {
                let priority = HashMap::from_iter([("movement_controller", movement)]);
                player_scenes(None, &containing, &priority)
            })
            .unwrap();
        assert_eq!(no_player, no_position);
    }

    // a running scene with its engine handle
    fn live_scene(world: &mut World, scene: Entity, parcel: IVec2) {
        let mut context = RendererSceneContext::new(
            SceneId(scene),
            String::new(),
            String::new(),
            false,
            0,
            String::new(),
            parcel,
            [parcel].into_iter().collect(),
            Vec::new(),
            Default::default(),
            Vec::new(),
            scene,
            0.0,
            false,
            "",
            false,
            false,
        );
        context.state = SceneState::Live {
            handle: SceneThreadHandle {
                sender: tokio::sync::mpsc::unbounded_channel().0,
                kill_guard: None,
                wake: SceneWake::default(),
            },
            in_flight: false,
        };
        world.entity_mut(scene).insert(context);
    }

    fn scene_loop_resources(world: &mut World) {
        world.insert_resource(crate::scene_spawn_slice::tests::scene_updates(None));
        world.init_resource::<Time>();
        world.init_resource::<CurrentImposterScene>();
    }

    fn queued(world: &World) -> HashSet<Entity> {
        world
            .resource::<SceneUpdates>()
            .scene_queue
            .iter()
            .map(|queued| queued.scene)
            .collect()
    }

    /// With a rendering camera, a loaded scene beyond the last band waits out its interval; the
    /// player's scene and the portable are queued every frame.
    #[test]
    fn a_far_scene_waits_for_its_band_while_the_players_scenes_tick() {
        let mut world = World::new();
        let Scenes {
            here,
            east,
            portable,
            ..
        } = scenes(&mut world);
        for (scene, parcel) in [
            (here, IVec2::new(2, 2)),
            (east, IVec2::new(3, 2)),
            (portable, IVec2::ZERO),
        ] {
            live_scene(&mut world, scene, parcel);
            world
                .get_mut::<RendererSceneContext>(scene)
                .unwrap()
                .tick_number = SCENE_LOADED_TICK;
        }
        world.entity_mut(east).insert(Partition(PartitionData {
            sqr_distance: 100.0 * 100.0,
            parcel_distance: 6,
            is_behind: false,
        }));
        world.spawn((
            PrimaryCamera::default(),
            Camera::default(),
            GlobalTransform::default(),
        ));
        scene_loop_resources(&mut world);
        let frame = |world: &mut World, seconds: f32| {
            world
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(seconds));
            world.run_system_once(update_scene_priority).unwrap();
        };

        frame(&mut world, 0.1);
        assert_eq!(queued(&world), HashSet::from_iter([here, portable]));
        assert_eq!(world.resource::<SceneUpdates>().skipped_rate_capped, 1);
        for scene in [here, portable] {
            assert_eq!(
                world
                    .get::<RendererSceneContext>(scene)
                    .unwrap()
                    .tick_rate_cap,
                None
            );
        }
        assert_eq!(
            world
                .get::<RendererSceneContext>(east)
                .unwrap()
                .tick_rate_cap,
            Some(scene_partition::FAR_SCENE_TICK_RATE)
        );

        frame(&mut world, 2.0);
        assert!(queued(&world).contains(&east));

        // dispatched this frame: the next tick waits its interval from here
        let sent = world.resource::<Time>().elapsed_secs_f64();
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .last_sent = sent;
        // quarter-second frames pin the 2 s interval: its tolerance is a sixteenth of a second
        for _ in 0..7 {
            frame(&mut world, 0.25);
            assert!(!queued(&world).contains(&east));
        }
        frame(&mut world, 0.25);
        assert!(queued(&world).contains(&east));
    }

    /// A far scene's cap with a rendering camera, after `setup` marks the scene or the camera.
    fn far_scene_cap(setup: impl FnOnce(&mut World, Entity, Entity)) -> Option<f32> {
        let mut world = World::new();
        let Scenes { east, .. } = scenes(&mut world);
        live_scene(&mut world, east, IVec2::new(3, 2));
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .tick_number = SCENE_LOADED_TICK;
        world.entity_mut(east).insert(Partition(PartitionData {
            sqr_distance: 100.0 * 100.0,
            parcel_distance: 6,
            is_behind: false,
        }));
        let camera = world
            .spawn((
                PrimaryCamera::default(),
                Camera::default(),
                GlobalTransform::default(),
            ))
            .id();
        scene_loop_resources(&mut world);
        setup(&mut world, east, camera);
        world.run_system_once(update_scene_priority).unwrap();
        world
            .get::<RendererSceneContext>(east)
            .unwrap()
            .tick_rate_cap
    }

    #[test]
    fn a_far_scene_is_capped_unless_exempt() {
        assert_eq!(
            far_scene_cap(|_, _, _| {}),
            Some(scene_partition::FAR_SCENE_TICK_RATE)
        );
        assert_eq!(
            far_scene_cap(|world, scene, _| {
                world
                    .get_mut::<RendererSceneContext>(scene)
                    .unwrap()
                    .inspected = true;
            }),
            None
        );
        assert_eq!(
            far_scene_cap(|world, scene, _| {
                world.entity_mut(scene).insert(SuperUserScene);
            }),
            None
        );
        assert_eq!(
            far_scene_cap(|world, scene, _| {
                world
                    .get_mut::<RendererSceneContext>(scene)
                    .unwrap()
                    .tick_number = SCENE_LOADED_TICK - 1;
            }),
            None
        );
        // a scene's cinematic camera may frame scenes far from the player
        assert_eq!(
            far_scene_cap(|world, scene, camera| {
                world
                    .get_mut::<PrimaryCamera>(camera)
                    .unwrap()
                    .scene_override = Some(CameraOverride::Cinematic(
                    common::structs::CinematicSettings {
                        origin: scene,
                        allow_manual_rotation: false,
                        yaw_range: None,
                        pitch_range: None,
                        roll_range: None,
                        look_at_entity: None,
                        transition: None,
                        fov: 1.0,
                    },
                ));
            }),
            None
        );
    }

    /// While the photo camera frames the shot, no scene is capped: it may be far from the player.
    #[test]
    fn photo_mode_ticks_every_scene_at_the_full_rate() {
        let mut world = World::new();
        let Scenes { east, .. } = scenes(&mut world);
        live_scene(&mut world, east, IVec2::new(3, 2));
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .tick_number = SCENE_LOADED_TICK;
        world.entity_mut(east).insert(Partition(PartitionData {
            sqr_distance: 100.0 * 100.0,
            parcel_distance: 6,
            is_behind: true,
        }));
        world.spawn((
            PrimaryCamera::default(),
            Camera::default(),
            GlobalTransform::default(),
            PhotoMode,
        ));
        scene_loop_resources(&mut world);
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.1));
        world.run_system_once(update_scene_priority).unwrap();

        assert!(queued(&world).contains(&east));
        assert_eq!(
            world
                .get::<RendererSceneContext>(east)
                .unwrap()
                .tick_rate_cap,
            None
        );
    }

    /// A capped scene whose host holds many global updates it has not read is due before its
    /// band allows, so the host drops none.
    #[test]
    fn a_far_scene_with_unread_global_updates_is_due() {
        let mut world = World::new();
        let Scenes { east, .. } = scenes(&mut world);
        live_scene(&mut world, east, IVec2::new(3, 2));
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .tick_number = SCENE_LOADED_TICK;
        world.entity_mut(east).insert(Partition(PartitionData {
            sqr_distance: 100.0 * 100.0,
            parcel_distance: 6,
            is_behind: false,
        }));
        world.spawn((
            PrimaryCamera::default(),
            Camera::default(),
            GlobalTransform::default(),
        ));
        let mut crdt = GlobalCrdtState::new(None);
        // a scene host's subscription: without one nothing is sent
        let (_, _host) = crdt.subscribe_with_time_and_fov(Vec3::ZERO, TimeOfDay::default(), None);
        while crdt.sent() < GLOBAL_UPDATE_BACKLOG_DUE - 1 {
            crdt.update_time(TimeOfDay::default());
        }
        let crdt = world.spawn(crdt).id();
        // another context's updates go to other hosts: they make no scene of this one due
        let mut other = GlobalCrdtState::new(None);
        let (_, _other_host) =
            other.subscribe_with_time_and_fov(Vec3::ZERO, TimeOfDay::default(), None);
        while other.sent() < GLOBAL_UPDATE_BACKLOG_DUE {
            other.update_time(TimeOfDay::default());
        }
        world.spawn(other);
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .crdt_context = Some(crdt);
        scene_loop_resources(&mut world);
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.1));

        world.run_system_once(update_scene_priority).unwrap();
        assert!(!queued(&world).contains(&east));

        world
            .get_mut::<GlobalCrdtState>(crdt)
            .unwrap()
            .update_time(TimeOfDay::default());
        world.run_system_once(update_scene_priority).unwrap();
        // its dispatch is a release and reads the backlog, so the next frame holds it again
        assert!(dispatch_queued(&mut world, east));
        assert_eq!(world.resource::<SceneUpdates>().released_by_backlog, 1);
        // its reply arrives
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .set_in_flight(false);
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.1));
        world.run_system_once(update_scene_priority).unwrap();
        assert!(!queued(&world).contains(&east));
    }

    /// A capped scene whose inbound queues hold many peer messages it has not read is due before
    /// its band allows, so its message buses drop none.
    #[test]
    fn a_far_scene_with_unread_peer_messages_is_due() {
        let mut world = World::new();
        let Scenes { east, .. } = scenes(&mut world);
        live_scene(&mut world, east, IVec2::new(3, 2));
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .tick_number = SCENE_LOADED_TICK;
        world.entity_mut(east).insert(Partition(PartitionData {
            sqr_distance: 100.0 * 100.0,
            parcel_distance: 6,
            is_behind: false,
        }));
        world.spawn((
            PrimaryCamera::default(),
            Camera::default(),
            GlobalTransform::default(),
        ));
        scene_loop_resources(&mut world);
        world
            .entity_mut(east)
            .insert(SceneMessagesDelivered(SCENE_MESSAGE_BACKLOG_DUE - 1));
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.1));

        world.run_system_once(update_scene_priority).unwrap();
        assert!(!queued(&world).contains(&east));

        world.get_mut::<SceneMessagesDelivered>(east).unwrap().0 += 1;
        world.run_system_once(update_scene_priority).unwrap();
        // its dispatch is a release and reads the backlog, so the next frame holds it again
        assert!(dispatch_queued(&mut world, east));
        assert_eq!(world.resource::<SceneUpdates>().released_by_backlog, 1);
        world
            .get_mut::<RendererSceneContext>(east)
            .unwrap()
            .set_in_flight(false);
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.1));
        world.run_system_once(update_scene_priority).unwrap();
        assert!(!queued(&world).contains(&east));
    }

    /// Takes `scene` from this frame's queue and records its dispatch (`record_dispatch`); returns
    /// whether it was due on a backlog.
    fn dispatch_queued(world: &mut World, scene: Entity) -> bool {
        world
            .run_system_once(
                move |mut updates: ResMut<SceneUpdates>,
                      mut scenes: Query<(
                    &mut RendererSceneContext,
                    Option<&SceneMessagesDelivered>,
                )>,
                      crdt_contexts: Query<&GlobalCrdtState>,
                      time: Res<Time>| {
                    let at = updates
                        .scene_queue
                        .iter()
                        .position(|queued| queued.scene == scene)
                        .expect("the scene is queued");
                    let queued = updates.scene_queue.remove(at).unwrap();
                    let (mut context, delivered) = scenes.get_mut(scene).unwrap();
                    record_dispatch(
                        &mut context,
                        time.elapsed_secs_f64(),
                        &crdt_contexts,
                        delivered,
                        queued.due_on_backlog,
                        &mut updates.released_by_backlog,
                    );
                    queued.due_on_backlog
                },
            )
            .unwrap()
    }

    fn wakes(world: &World, scene: Entity) -> bool {
        world
            .get::<RendererSceneContext>(scene)
            .and_then(RendererSceneContext::wake)
            .unwrap()
            .get()
    }

    /// Each frame, before the dispatch, sets each running scene's flag: the scene the player
    /// walks into wakes, the one left stops.
    #[test]
    fn each_frame_sets_the_wake_flag_of_every_running_scene() {
        let mut world = World::new();
        let Scenes {
            here,
            east,
            portable,
            player,
        } = scenes(&mut world);
        live_scene(&mut world, here, IVec2::new(2, 2));
        live_scene(&mut world, east, IVec2::new(3, 2));
        live_scene(&mut world, portable, IVec2::ZERO);
        scene_loop_resources(&mut world);

        world.run_system_once(update_scene_priority).unwrap();
        assert!(wakes(&world, here) && wakes(&world, portable));
        assert!(!wakes(&world, east));

        *world.get_mut::<GlobalTransform>(player).unwrap() =
            GlobalTransform::from_translation(EAST);
        world.run_system_once(update_scene_priority).unwrap();
        assert!(wakes(&world, east) && wakes(&world, portable));
        assert!(!wakes(&world, here));
    }
}

#[cfg(test)]
mod get_ray_tests {
    use super::*;
    use crate::initialize_scene::PointerResult;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn scene_spanning_parcels_is_returned_once() {
        let mut world = World::new();
        let a = world.spawn_empty().id();
        let b = world.spawn_empty().id();
        // one row of parcels (z in -16..0): scene a on x 0..=2, scene b on x 3..=4
        let mut pointers = ScenePointers::default();
        let mut live = LiveScenes::default();
        for (hash, scene, parcels) in [("a", a, 0..=2), ("b", b, 3..=4)] {
            live.scenes.insert(hash.to_owned(), scene);
            for x in parcels {
                pointers.insert(
                    IVec2::new(x, 0),
                    PointerResult::Exists {
                        hash: hash.to_owned(),
                        urn: None,
                    },
                );
            }
        }
        world.insert_resource(pointers);
        world.insert_resource(live);
        world.init_resource::<PortableScenes>();

        let rays = world
            .run_system_once(|containing: ContainingScene| {
                [
                    // within scene a, across all three of its parcels
                    containing.get_ray(Vec3::new(1.0, 1.0, -8.0), Vec3::X * 46.0),
                    // across all five parcels
                    containing.get_ray(Vec3::new(1.0, 1.0, -8.0), Vec3::X * 78.0),
                ]
            })
            .unwrap();

        assert_eq!(rays[0], vec![(a, 0.0)]);
        assert_eq!(rays[1], vec![(a, 0.0), (b, 47.0)]);
    }

    #[test]
    fn ray_reports_the_parcel_it_enters_in_every_direction() {
        let mut world = World::new();
        let centre = world.spawn_empty().id();
        let east = world.spawn_empty().id();
        let south = world.spawn_empty().id();
        // centre is parcel (0,0) (x 0..16, z -16..0), east is (1,0), south is (0,-1) (z 0..16)
        let mut pointers = ScenePointers::default();
        let mut live = LiveScenes::default();
        for (hash, scene, parcel) in [
            ("centre", centre, IVec2::new(0, 0)),
            ("east", east, IVec2::new(1, 0)),
            ("south", south, IVec2::new(0, -1)),
        ] {
            live.scenes.insert(hash.to_owned(), scene);
            pointers.insert(
                parcel,
                PointerResult::Exists {
                    hash: hash.to_owned(),
                    urn: None,
                },
            );
        }
        world.insert_resource(pointers);
        world.insert_resource(live);
        world.init_resource::<PortableScenes>();

        // each ray ends inside the parcel it crosses into
        let rays = world
            .run_system_once(|containing: ContainingScene| {
                [
                    containing.get_ray(Vec3::new(10.0, 1.0, -8.0), Vec3::X * 10.0),
                    containing.get_ray(Vec3::new(20.0, 1.0, -8.0), Vec3::NEG_X * 10.0),
                    containing.get_ray(Vec3::new(8.0, 1.0, -10.0), Vec3::Z * 20.0),
                    containing.get_ray(Vec3::new(8.0, 1.0, 10.0), Vec3::NEG_Z * 20.0),
                ]
            })
            .unwrap();

        assert_eq!(rays[0], vec![(centre, 0.0), (east, 6.0)]);
        assert_eq!(rays[1], vec![(east, 0.0), (centre, 4.0)]);
        assert_eq!(rays[2], vec![(centre, 0.0), (south, 10.0)]);
        assert_eq!(rays[3], vec![(south, 0.0), (centre, 10.0)]);
    }

    #[test]
    fn ray_grazing_a_parcel_edge_reports_every_parcel_at_its_entry() {
        let mut world = World::new();
        let centre = world.spawn_empty().id();
        let west = world.spawn_empty().id();
        let south = world.spawn_empty().id();
        let south_west = world.spawn_empty().id();
        let mut pointers = ScenePointers::default();
        let mut live = LiveScenes::default();
        for (hash, scene, parcel) in [
            ("centre", centre, IVec2::new(0, 0)),
            ("west", west, IVec2::new(-1, 0)),
            ("south", south, IVec2::new(0, -1)),
            ("south_west", south_west, IVec2::new(-1, -1)),
        ] {
            live.scenes.insert(hash.to_owned(), scene);
            pointers.insert(
                parcel,
                PointerResult::Exists {
                    hash: hash.to_owned(),
                    urn: None,
                },
            );
        }
        world.insert_resource(pointers);
        world.insert_resource(live);
        world.init_resource::<PortableScenes>();

        // both rays run within 1.5 cm of the z = 0 edge and cross it at a shallow angle
        let rays = world
            .run_system_once(|containing: ContainingScene| {
                [
                    // crosses into south after 5 m
                    containing.get_ray(Vec3::new(1.0, 1.0, -0.005), Vec3::new(14.0, 0.0, 0.014)),
                    // crosses into west after 8 m, then into south_west after 18 m
                    containing.get_ray(Vec3::new(8.0, 1.0, -0.0135), Vec3::new(-40.0, 0.0, 0.03)),
                ]
            })
            .unwrap();

        let rounded = |hits: &[(Entity, f32)]| {
            hits.iter()
                .map(|(scene, distance)| (*scene, (distance * 100.0).round() / 100.0))
                .collect::<Vec<_>>()
        };
        assert_eq!(rounded(&rays[0]), vec![(centre, 0.0), (south, 5.0)]);
        assert_eq!(
            rounded(&rays[1]),
            vec![(centre, 0.0), (west, 8.0), (south_west, 18.0)]
        );
    }

    #[test]
    fn unusable_ray_returns_no_scenes() {
        let mut world = World::new();
        let centre = world.spawn_empty().id();
        let mut pointers = ScenePointers::default();
        let mut live = LiveScenes::default();
        live.scenes.insert("centre".to_owned(), centre);
        pointers.insert(
            IVec2::new(0, 0),
            PointerResult::Exists {
                hash: "centre".to_owned(),
                urn: None,
            },
        );
        world.insert_resource(pointers);
        world.insert_resource(live);
        world.init_resource::<PortableScenes>();

        let origin = Vec3::new(8.0, 1.0, -8.0);
        let rays = world
            .run_system_once(move |containing: ContainingScene| {
                [
                    // a zero direction, normalized
                    containing.get_ray(origin, Vec3::ZERO.normalize() * 10.0),
                    // an infinite max distance
                    containing.get_ray(origin, Vec3::X * f32::INFINITY),
                    // a ray whose length overflows
                    containing.get_ray(origin, Vec3::splat(1e30)),
                    containing.get_ray(Vec3::NAN, Vec3::X * 10.0),
                ]
            })
            .unwrap();

        for hits in rays {
            assert_eq!(hits, vec![]);
        }
    }
}

// serialized realm info, rebuilt only when the realm or a scene room changes
#[derive(Default)]
struct RealmInfoCache {
    disconnected: Vec<u8>,
    // the client's one scene room, for each scene it carries
    connected: Option<Vec<u8>>,
    // server mode holds N rooms in ServerSceneRooms (empty on clients), keyed by scene hash
    server: HashMap<String, Vec<u8>>,
}

impl RealmInfoCache {
    /// The realm info a scene reads. `connected` is whether the scene room that carries the
    /// scene is connected: until then `isConnectedSceneRoom` is false.
    fn for_scene(&self, hash: &str, connected: bool) -> &[u8] {
        connected
            .then(|| self.server.get(hash).or(self.connected.as_ref()))
            .flatten()
            .unwrap_or(&self.disconnected)
    }
}

/// The realm's base url and name as scenes are told them (`PbRealmInfo`).
pub fn realm_base_url_and_name(realm: &CurrentRealm) -> (String, String) {
    let base_url = realm
        .about_url
        .strip_suffix("/about")
        .unwrap_or(&realm.about_url);
    let realm_name = realm.config.realm_name.clone().unwrap_or_default();
    // an orchestrated engine has no realm name of its own, and stripping `/` off the end of
    // the content url is not what this is for
    let base_url = if realm_name.is_empty() {
        base_url
    } else {
        base_url
            .strip_suffix(&format!("/{realm_name}"))
            .unwrap_or(base_url)
    };
    (base_url.to_owned(), realm_name)
}

/// Whether an in-flight scene has gone past its not-responding timeout, to be marked broken. A
/// super-user scene (the client's own: the HUD's bridge scene) gets the longer
/// `SUPER_USER_SCENE_NOT_RESPONDING_TIMEOUT`: the client does not work without it, and its first
/// tick on a cold, busy page can take longer than the ordinary timeout, but a wedged one must
/// still give its thread slot back.
fn not_responding(in_flight: bool, inspected: bool, super_user: bool, since_sent: f64) -> bool {
    let limit = if super_user {
        renderer_context::SUPER_USER_SCENE_NOT_RESPONDING_TIMEOUT
    } else {
        renderer_context::SCENE_NOT_RESPONDING_TIMEOUT
    };
    in_flight && !inspected && since_sent > limit.as_secs_f64()
}

#[cfg(test)]
mod not_responding_tests {
    use super::*;

    #[test]
    fn a_super_user_scene_gets_the_longer_limit() {
        let past = renderer_context::SCENE_NOT_RESPONDING_TIMEOUT.as_secs_f64() + 1.0;
        let past_super =
            renderer_context::SUPER_USER_SCENE_NOT_RESPONDING_TIMEOUT.as_secs_f64() + 1.0;
        assert!(past < past_super);
        assert!(not_responding(true, false, false, past));
        assert!(!not_responding(true, false, true, past));
        assert!(not_responding(true, false, true, past_super));
        // within the timeout, inspected, or not in flight: nobody is
        assert!(!not_responding(true, false, false, 1.0));
        assert!(!not_responding(true, true, false, past));
        assert!(!not_responding(true, true, true, past_super));
        assert!(!not_responding(false, false, false, past));
        assert!(!not_responding(false, false, true, past_super));
    }
}

/// Engine time since a scene's previous dispatch, sent with this dispatch as the scene's next
/// tick dt. 0 for the first dispatch: before it, `last_sent` is the initialization stamp.
fn dispatch_dt(tick_number: u32, last_sent: f64, now: f64) -> f64 {
    if tick_number > SCENE_FIRST_DISPATCH_TICK {
        now - last_sent
    } else {
        0.0
    }
}

#[cfg(test)]
mod realm_info_tests {
    use super::*;

    #[test]
    fn a_scene_reads_a_connected_room_only_while_one_carries_it() {
        let client = RealmInfoCache {
            disconnected: vec![0],
            connected: Some(vec![1]),
            server: HashMap::default(),
        };
        // dialed, or another scene's room
        assert_eq!(client.for_scene("bafyscene", false), [0]);
        assert_eq!(client.for_scene("bafyscene", true), [1]);

        let server = RealmInfoCache {
            disconnected: vec![0],
            connected: None,
            server: HashMap::from_iter([("bafyscene".to_owned(), vec![2])]),
        };
        assert_eq!(server.for_scene("bafyscene", false), [0]);
        assert_eq!(server.for_scene("bafyscene", true), [2]);
    }
}

#[cfg(test)]
mod dispatch_dt_tests {
    use super::*;

    #[test]
    fn first_dispatch_is_zero_then_engine_interval() {
        // up to and including the first dispatch, last_sent is the init stamp
        assert_eq!(dispatch_dt(SCENE_FIRST_DISPATCH_TICK - 1, 1.0, 2.5), 0.0);
        assert_eq!(dispatch_dt(SCENE_FIRST_DISPATCH_TICK, 1.0, 2.5), 0.0);
        assert_eq!(
            dispatch_dt(SCENE_FIRST_DISPATCH_TICK + 1, 2.5, 2.516),
            2.516 - 2.5
        );
    }
}

fn send_scene_updates(
    mut scenes: Query<(
        Entity,
        &mut RendererSceneContext,
        &GlobalTransform,
        Has<SuperUserScene>,
        Option<&mut scene_traffic::SceneTraffic>,
        Option<&SceneMessagesDelivered>,
    )>,
    mut updates: ResMut<SceneUpdates>,
    time: Res<Time>,
    engine_info: EngineInfoSource,
    player: Query<&Transform, With<PrimaryUser>>,
    camera: Query<&Transform, With<PrimaryCamera>>,
    config: Res<AppConfig>,
    window: Query<&Window, With<PrimaryWindow>>,
    realm: Res<CurrentRealm>,
    (data_channel, server_rooms, scene_rooms): (
        Res<SceneRoomConnection>,
        Res<comms::ServerSceneRooms>,
        comms::scene_rooms::SceneRooms,
    ),
    scene_realms: Res<comms::global_crdt::SceneRealms>,
    screen_areas: ScreenAreas,
    preview_mode: Res<PreviewMode>,
    (mut buf, mut realm_info_cache, crdt_contexts): (
        Local<Vec<u8>>,
        Local<RealmInfoCache>,
        Query<&GlobalCrdtState>,
    ),
) {
    let updates = &mut *updates;
    let buf = &mut *buf;
    let realm_info_cache = &mut *realm_info_cache;

    // rebuild the cached realm info bytes; this must run before any early return
    // so a change is never missed
    if realm.is_changed()
        || data_channel.is_changed()
        || server_rooms.is_changed()
        || scene_realms.is_changed()
        || preview_mode.is_changed()
    {
        let (base_url, realm_name) = realm_base_url_and_name(&realm);
        let mut realm_info = PbRealmInfo {
            base_url,
            realm_name,
            network_id: realm.config.network_id.unwrap_or_default() as i32,
            comms_adapter: realm
                .comms
                .as_ref()
                .and_then(|comms| {
                    comms
                        .adapter
                        .clone()
                        .or_else(|| comms.fixed_adapter.clone())
                })
                .unwrap_or("offline".to_owned()),
            is_preview: preview_mode.is_preview,
            room: None,
            is_connected_scene_room: Some(false),
        };
        realm_info_cache.disconnected.clear();
        DclWriter::new(&mut realm_info_cache.disconnected).write(&realm_info);
        realm_info_cache.connected = data_channel.0.as_ref().map(|(_, addr, _)| {
            realm_info.room = Some(addr.clone());
            realm_info.is_connected_scene_room = Some(true);
            let mut bytes = Vec::new();
            DclWriter::new(&mut bytes).write(&realm_info);
            bytes
        });
        // Server-mode room adapter is `livekit:...?access_token=<JWT>` minted by the
        // orchestrator for THIS scene. Redact the token: RealmInfo is exposed to scene
        // JS via op_realm_information, so passing it verbatim would let a hostile scene
        // lift the authoritative-server room credential and impersonate the server in
        // its own room. Scenes only need to know they are in a connected room.
        realm_info_cache.server = server_rooms
            .0
            .iter()
            .map(|(hash, (addr, _))| {
                realm_info.room = Some(common::util::redact_access_token(addr));
                realm_info.is_connected_scene_room = Some(true);
                // the realm this scene is in, which an orchestrated engine is told per scene —
                // it is in none itself, so its own name is no answer for any of them
                realm_info.realm_name = scene_realms
                    .for_scene_hash(hash, realm.config.realm_name.as_deref())
                    .unwrap_or_default();
                let mut bytes = Vec::new();
                DclWriter::new(&mut bytes).write(&realm_info);
                (hash.clone(), bytes)
            })
            .collect();
    }

    // peek at the next scene before popping
    let Some(ent) = updates.next_scene_to_start(config.scene_threads) else {
        return;
    };

    let due_on_backlog = updates
        .scene_queue
        .pop_front()
        .is_some_and(|queued| queued.due_on_backlog);

    let (_, mut context, scene_transform, is_super, traffic, delivered) =
        scenes.get_mut(ent).unwrap();

    // only live scenes are queued, so this only fails if the scene broke this frame
    let Some(sender) = context.sender().cloned() else {
        return;
    };

    // collect components

    // generate updates for camera and player
    for (mut affine, id, is_player) in [
        (
            player
                .single()
                .map(Transform::compute_affine)
                .unwrap_or_default(),
            SceneEntityId::PLAYER,
            true,
        ),
        (
            camera
                .single()
                .map(Transform::compute_affine)
                .unwrap_or_default(),
            SceneEntityId::CAMERA,
            false,
        ),
    ] {
        affine.translation -= scene_transform.affine().translation * Vec3A::new(1.0, 0.0, 1.0);
        let relative_transform = Transform::from(GlobalTransform::from(affine));

        // delta-check against the last transform we sent
        let last_sent = if is_player {
            &mut context.last_sent_player_transform
        } else {
            &mut context.last_sent_camera_transform
        };
        let update = last_sent
            .map(|t| {
                (t.translation - relative_transform.translation).length_squared() > 0.0001
                    || t.rotation.angle_between(relative_transform.rotation) > 0.0001
            })
            .unwrap_or(true);

        if update {
            *last_sent = Some(relative_transform);
            buf.clear();
            DclWriter::new(buf).write(&DclTransformAndParent::from_bevy_transform_and_parent(
                &relative_transform,
                SceneEntityId::ROOT,
            ));
            context.crdt_store.update_if_different(
                SceneComponentId::TRANSFORM,
                CrdtType::LWW_ENT,
                id,
                Some(&mut DclReader::new(buf)),
            );
        }
    }

    // add realm info
    let connected = scene_rooms.connected(&context.hash);
    let realm_bytes = realm_info_cache.for_scene(&context.hash, connected);
    context.crdt_store.update_if_different(
        SceneComponentId::REALM_INFO,
        CrdtType::LWW_ANY,
        SceneEntityId::ROOT,
        Some(&mut DclReader::new(realm_bytes)),
    );

    // add canvas info
    let canvas_info = if let Ok(window) = window.single() {
        let width = window.resolution.width();
        let height = window.resolution.height();
        let interactable = screen_areas.interactable.get_or_default(width, height);
        let mobile_area = screen_areas
            .mobile
            .interactable_area(width)
            .filter(|_| !is_super);

        if let Some(area) = mobile_area {
            PbUiCanvasInformation {
                device_pixel_ratio: window.resolution.scale_factor(),
                width: width as i32,
                height: height as i32,
                interactable_area: Some(BorderRect {
                    left: area.x,
                    top: area.y,
                    right: area.z,
                    bottom: area.w,
                }),
                // no notch or system bars to emulate
                screen_inset_area: None,
            }
        } else if config.constrain_scene_ui && !is_super {
            // we optionally misreport window size and constrain scene ui directly as nobody uses this info properly
            PbUiCanvasInformation {
                device_pixel_ratio: window.resolution.scale_factor(),
                width: (width - interactable.x - interactable.z) as i32,
                height: (height - interactable.y - interactable.w) as i32,
                interactable_area: Some(BorderRect {
                    top: 0.0,
                    left: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                }),
                screen_inset_area: None,
            }
        } else {
            PbUiCanvasInformation {
                device_pixel_ratio: window.resolution.scale_factor(),
                width: width as i32,
                height: height as i32,
                interactable_area: Some(BorderRect {
                    left: interactable.x,
                    top: interactable.y,
                    right: interactable.z,
                    bottom: interactable.w,
                }),
                // Desktop and web have no platform-reserved screen insets.
                screen_inset_area: None,
            }
        }
    } else {
        PbUiCanvasInformation {
            device_pixel_ratio: 1.0,
            width: 1280,
            height: 720,
            interactable_area: Some(BorderRect::default()),
            screen_inset_area: None,
        }
    };

    buf.clear();
    DclWriter::new(buf).write(&canvas_info);
    context.crdt_store.update_if_different(
        SceneComponentId::CANVAS_INFO,
        CrdtType::LWW_ROOT,
        SceneEntityId::ROOT,
        Some(&mut DclReader::new(buf)),
    );

    // add engine info, only for the scene actually being sent
    buf.clear();
    DclWriter::new(buf).write(&PbEngineInfo {
        frame_number: engine_info.frame.0,
        total_runtime: context.total_runtime as f32,
        tick_number: context.tick_number,
        scene_hidden: engine_info.scene_hidden(),
        total_runtime_f64: context.total_runtime,
    });
    context.crdt_store.force_update(
        SceneComponentId::ENGINE_INFO,
        CrdtType::LWW_ROOT,
        SceneEntityId::ROOT,
        Some(&mut DclReader::new(buf)),
    );

    // Engine-initiated census to push to the scene. Drained here (only when this
    // scene is actually sent) rather than read from `nascent`/`death_row`, which
    // the lifecycle pass drains for every scene before we'd get a chance to send.
    // Holds only engine-originated changes, so it never echoes the scene's census.
    let census = SceneCensus {
        born: std::mem::take(&mut context.outbound_born),
        died: std::mem::take(&mut context.outbound_died),
    };

    let now = time.elapsed_secs_f64();
    let dt = dispatch_dt(context.tick_number, context.last_sent, now);

    let crdt = context.crdt_store.take_updates();
    if let Some(mut traffic) = traffic {
        traffic.record_sent(&crdt);
    }
    if let Err(e) = sender.send(RendererResponse::Ok(crdt, census, dt)) {
        error!(
            "failed to send updates to scene {ent:?} [{:?}]: {e:?}",
            context.base
        );
        context.state = SceneState::Broken;
    } else {
        record_dispatch(
            &mut context,
            now,
            &crdt_contexts,
            delivered,
            due_on_backlog,
            &mut updates.released_by_backlog,
        );
        dcl_assert!(!updates.jobs_in_flight.contains(&ent));
        updates.jobs_in_flight.insert(ent);
    }

    updates.eligible_jobs -= 1;
}

// system to run the current active script
fn receive_scene_updates(
    mut commands: Commands,
    mut updates: ResMut<SceneUpdates>,
    mut scenes: Query<&mut RendererSceneContext>,
    crdt_interfaces: Res<CrdtExtractors>,
    frame: Res<FrameCount>,
    mut rpc_call_events: EventWriter<RpcCallEvent>,
    mut toaster: Toaster,
    mut snapshot_events: EventWriter<CrdtSnapshotEvent>,
    mut entity_allocated_events: EventWriter<EntityAllocatedEvent>,
    mut traffic: Query<&mut scene_traffic::SceneTraffic>,
) {
    loop {
        let maybe_completed_job = match updates.receiver().try_recv() {
            Ok((scene_id, response)) => match response {
                SceneResponse::CrdtSnapshot(crdt) => {
                    // scene ids are the scene root entity
                    snapshot_events.write(CrdtSnapshotEvent {
                        scene_entity: scene_id.0,
                        crdt,
                    });
                    None
                }
                SceneResponse::EntityAllocated(results) => {
                    entity_allocated_events.write(EntityAllocatedEvent {
                        scene_entity: scene_id.0,
                        results,
                    });
                    None
                }
                SceneResponse::Stats(counters) => {
                    if let Ok(mut context) = scenes.get_mut(scene_id.0) {
                        let now = Instant::now();
                        context.crdt_bytes_per_second = context
                            .counter_sample_time
                            .zip(context.resource_counters.as_ref())
                            .and_then(|(time, previous)| {
                                let seconds = (now - time).as_secs_f64();
                                let bytes = counters.crdt_bytes.checked_sub(previous.crdt_bytes)?;
                                (seconds > 0.0).then(|| bytes as f64 / seconds)
                            });
                        context.counter_sample_time = Some(now);
                        context.resource_counters = Some(counters);
                    }
                    None
                }
                SceneResponse::WaitingForInspector => {
                    toaster.add_toast("inspector", "Scene paused waiting for inspector session");
                    None
                }
                SceneResponse::CompareSnapshot(compare) => {
                    debug!("[{scene_id:?}] requested snapshot");
                    if let Ok(context) = scenes.get(scene_id.0) {
                        rpc_call_events.write(RpcCallEvent {
                            origin: RpcOrigin::Scene {
                                entity: scene_id.0,
                                hash: context.hash.clone(),
                            },
                            call: RpcCall::TestSnapshot(compare),
                        });
                    }
                    None
                }
                SceneResponse::Error(message) => {
                    let root = scene_id.0;
                    if let Ok(mut context) = scenes.get_mut(root) {
                        context.state = SceneState::Broken;
                        let timestamp = context.total_runtime + 1.0;
                        error!("[{scene_id:?} @ {}] error: {message}", context.tick_number);
                        context.log(SceneLogMessage {
                            timestamp,
                            level: SceneLogLevel::SystemError,
                            message,
                        });
                    }
                    Some(root)
                }
                SceneResponse::Ok(census, mut crdt, runtime, messages, rpc_calls) => {
                    // scene ids are the scene root entity
                    let root = scene_id.0;
                    debug!(
                        "scene {:?} received updates! [+{}, -{}, {} rpc",
                        root,
                        census.born.len(),
                        census.died.len(),
                        rpc_calls.len(),
                    );
                    if let Ok(mut context) = scenes.get_mut(root) {
                        // this reply is the scene's in-flight tick coming back (a no-op for
                        // broken scenes, whose state holds no in-flight bit)
                        context.set_in_flight(false);
                        if context.broken() {
                            // drop late replies from a scene already marked broken so they
                            // can't un-break it; still fall through to free the job slot
                            debug!("[{scene_id:?}] discarding update for broken scene");
                        } else {
                            context.tick_number = context.tick_number.wrapping_add(1);
                            if context
                                .refreeze_at_tick
                                .is_some_and(|t| context.tick_number >= t)
                            {
                                context.blocked.insert(renderer_context::FROZEN_BLOCK);
                                context.refreeze_at_tick = None;
                            }
                            context.last_update_dt = runtime.0 - context.total_runtime;
                            if let Ok(mut history) = traffic.get_mut(root) {
                                history.record_received(&crdt, context.last_update_dt);
                            }
                            context.total_runtime = runtime.0;
                            context.last_update_frame = frame.0;
                            // extend (not assign) so renderer-side births (the inspector's /new_entity
                            // adds the freshly-allocated ids straight to `nascent`) aren't clobbered by
                            // the scene's reported births. `nascent` is drained every lifecycle pass, so
                            // this matches assignment for scene-reported births.
                            context.nascent.extend(census.born);
                            // Merge externally-queued deaths (e.g. /delete_entity) with
                            // scene-reported deaths, draining the old set so entries are
                            // only processed once.
                            let mut died = census.died;
                            died.extend(std::mem::take(&mut context.death_row));
                            context.death_row = died;
                            for message in messages.into_iter() {
                                context.log(message);
                            }
                            // Sync scene timestamps into crdt_store so renderer writes (e.g.
                            // /set_component) use a base timestamp that wins over the scene's current.
                            // Must happen before updates_to_entity drains `crdt`.
                            context.crdt_store.sync_lww_timestamps_from(&crdt);

                            let mut commands = commands.entity(root);
                            for (component_id, interface) in crdt_interfaces.0.iter() {
                                interface.updates_to_entity(
                                    *component_id,
                                    &mut crdt,
                                    &mut commands,
                                );
                            }
                            // dcl_assert!(
                            //     updates.jobs_in_flight.contains(root) || context.tick_number <= 2
                            // );

                            for call in rpc_calls {
                                rpc_call_events.write(RpcCallEvent {
                                    origin: RpcOrigin::Scene {
                                        entity: root,
                                        hash: context.hash.clone(),
                                    },
                                    call,
                                });
                            }
                        }
                    } else {
                        debug!(
                            "no scene entity, probably got dropped before we processed the result"
                        );
                    }
                    Some(root)
                }
                SceneResponse::ImmediateRpcCall(call) => {
                    debug!("[{scene_id:?}] immediate rpc: {call:?}");
                    if let Ok(context) = scenes.get(scene_id.0) {
                        rpc_call_events.write(RpcCallEvent {
                            origin: RpcOrigin::Scene {
                                entity: scene_id.0,
                                hash: context.hash.clone(),
                            },
                            call,
                        });
                    }
                    None
                }
            },
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                panic!("render thread receiver exploded");
            }
        };

        if let Some(completed_job) = maybe_completed_job {
            updates.jobs_in_flight.remove(&completed_job);
        }

        if Instant::now() > updates.loop_end_time {
            return;
        }
    }
}

// entities deleted this loop
// note this is only valid within the scene loop, as it is overwritten in each lifecycle update (within the loop)
#[derive(Component, Default)]
pub struct DeletedSceneEntities(pub HashSet<SceneEntityId>);

#[derive(Component)]
pub struct TargetParent(pub Entity);

fn process_scene_entity_lifecycle(
    mut commands: Commands,
    mut scenes: Query<(Entity, &mut RendererSceneContext, &mut DeletedSceneEntities)>,
    children: Query<&Children>,
    scene_entities: Query<(), With<SceneEntity>>,
    primaries: PrimaryEntities,
) {
    for (root, mut context, mut deleted_entities) in scenes.iter_mut() {
        if !context.nascent.is_empty() {
            debug!("{:?}: nascent: {:?}", root, context.nascent);
        }
        if !context.death_row.is_empty() {
            debug!("{:?}: death row: {:?}", root, context.death_row);
        }

        // update deleted entities list, used by crdt processors to filter results
        deleted_entities.0 = std::mem::take(&mut context.death_row);

        // drop dead entities from the renderer-side store, otherwise their timestamp /
        // renderer-written entries are retained for the scene's lifetime
        context.crdt_store.clean_up(&deleted_entities.0);

        for deleted_scene_entity in &deleted_entities.0 {
            if let Some(deleted_bevy_entity) = context.bevy_entity(*deleted_scene_entity) {
                // reparent scene-entity children to the root entity
                if let Ok(children) = children.get(deleted_bevy_entity) {
                    let scene_children = children
                        .iter()
                        .filter(|child| scene_entities.get(*child).is_ok())
                        .collect::<Vec<_>>();
                    commands
                        .entity(root)
                        .try_push_children(scene_children.as_slice());
                }

                debug!(
                    "despawned {:?} -> {:?}",
                    deleted_scene_entity, deleted_bevy_entity
                );
                commands.entity(deleted_bevy_entity).despawn();
            }
            context.set_dead(*deleted_scene_entity);
        }

        // add any new entities
        for scene_entity_id in std::mem::take(&mut context.nascent) {
            if context.bevy_entity(scene_entity_id).is_some() {
                continue;
            }

            context.spawn_bevy_entity(&mut commands, root, scene_entity_id, &primaries);
        }
    }
}

fn update_scene_room(
    mut writer: EventWriter<SetCurrentScene>,
    mut last: Local<Option<SetCurrentScene>>,
    realm: Res<CurrentRealm>,
    preview: Res<PreviewMode>,
    bans: comms::SceneBanGate,
    containing_scene: ContainingScene,
    player: Query<Entity, With<PrimaryUser>>,
    scenes: Query<&RendererSceneContext>,
) {
    let scene_id = player.single().ok().and_then(|player| {
        if let Some(scene) = containing_scene
            .get_parcel(player)
            .and_then(|entity| scenes.get(entity).ok())
        {
            return Some(scene.hash.as_ref());
        }
        if preview.is_preview || realm.is_local() {
            return None;
        }
        let (transform, out_of_world) = containing_scene.transforms.get(player).ok()?;
        let hash = containing_scene
            .parcel_hash(vec3_to_parcel(transform.translation()))
            .ok()?;
        // A banned parcel has no live scene to identify it. Its pointer must select the room
        // even when the player arrives from another scene, so fresh admission can restore it.
        let banned = bans.is_banned(hash);
        let previous = last.as_ref().is_some_and(|previous| {
            previous.realm_about_url == realm.about_url && previous.scene_id == *hash
        });
        (banned || (!out_of_world && previous)).then_some(hash)
    });
    let (Some(realm_name), Some(scene_id)) = (realm.config.realm_name.as_ref(), scene_id) else {
        if last.take().is_some() {
            debug!("clear scene room");
            writer.write(SetCurrentScene {
                realm_name: default(),
                realm_about_url: default(),
                scene_id: default(),
            });
        }
        return;
    };

    if last.as_ref().is_some_and(|ev| {
        &ev.realm_name == realm_name
            && ev.realm_about_url == realm.about_url
            && ev.scene_id == scene_id
    }) {
        return;
    }

    let ev = SetCurrentScene {
        realm_name: realm_name.to_owned(),
        realm_about_url: realm.about_url.clone(),
        scene_id: scene_id.to_owned(),
    };

    *last = Some(ev.clone());
    debug!("set scene room {ev:?}");
    writer.write(ev);
}

fn log_app_errors(mut toaster: Toaster, mut errors: EventReader<AppError>, frame: Res<FrameCount>) {
    for (i, error) in errors.read().enumerate() {
        toaster.add_toast(format!("app-error {}-{i}", frame.0), format!("{error:?}"));
    }
}

fn set_ui_constraints(
    mut events: EventReader<SystemApi>,
    mut interactable_area: ResMut<InteractableArea>,
    mut hud_fullscreen: ResMut<HudFullscreen>,
    mut hud_focus: ResMut<HudFocus>,
) {
    for ev in events.read() {
        match ev {
            SystemApi::SetInteractableArea(area) => interactable_area.0 = Some(*area),
            SystemApi::SetUiFocus { ui, covered, .. } => {
                hud_fullscreen.0 = *covered;
                hud_focus.0 = *ui;
            }
            _ => (),
        }
    }
}

/// Sends the time of day and the primary camera's vertical FOV to every context. Run once a
/// second, so a host that dropped updates has both again within a second.
fn push_time_to_crdt(
    time_of_day: Res<TimeOfDay>,
    camera: Query<&Projection, With<PrimaryCamera>>,
    mut contexts: Query<&mut GlobalCrdtState>,
) {
    let fov = match camera.single() {
        Ok(Projection::Perspective(p)) => Some(p.fov),
        _ => None,
    };
    for mut global_crdt_state in contexts.iter_mut() {
        global_crdt_state.update_time(*time_of_day);
        if let Some(fov) = fov {
            global_crdt_state.update_camera_fov(fov);
        }
    }
}

/// Pushes the active camera's vertical FOV to scene workers via GlobalCrdtState when it changes.
fn push_camera_fov_to_crdt(
    camera: Query<&Projection, With<PrimaryCamera>>,
    mut contexts: Query<&mut GlobalCrdtState>,
    mut last_pushed: Local<Option<f32>>,
) {
    let Ok(Projection::Perspective(p)) = camera.single() else {
        return;
    };
    if *last_pushed != Some(p.fov) {
        for mut global_crdt_state in contexts.iter_mut() {
            global_crdt_state.update_camera_fov(p.fov);
        }
        *last_pushed = Some(p.fov);
    }
}

fn consume_toasts(mut toasts: ResMut<Toasts>) {
    for (key, toast) in toasts.0.drain() {
        info!(target: "toast", "{}: {}", key, toast.message);
    }
}
