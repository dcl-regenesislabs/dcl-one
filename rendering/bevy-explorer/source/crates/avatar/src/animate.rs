mod scene_clips;

use std::{
    ops::{Deref, DerefMut},
    time::Duration,
};

use bevy::{
    animation::{
        graph::{AnimationMask, AnimationNodeType},
        RepeatAnimation,
    },
    app::PropagateStop,
    asset::LoadState,
    ecs::{
        schedule::ScheduleConfigs,
        system::{ScheduleSystem, SystemParam},
    },
    gltf::Gltf,
    math::Vec3Swizzles,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::{
        mesh::{skinning::SkinnedMesh, MeshTag},
        view::DynamicSkinnedMeshBounds,
    },
    scene::InstanceId,
};
#[cfg(feature = "explorer")]
use bevy_console::ConsoleCommand;
use collectibles::{
    ext::AvatarEmotesExt, Collectible, CollectibleData, CollectibleError, CollectibleManager,
    Emote, EmoteExtraData, EmoteUrn,
};
#[cfg(feature = "explorer")]
use common::rpc::{RpcCall, RpcCallEvent, RpcEventSender, RpcOrigin};
use common::{
    asset_cache::AssetCache,
    dynamics::landed,
    sets::SceneSets,
    structs::{
        AppConfig, AudioEmitter, AudioType, AvatarDynamicState, Clips, EmoteCommand,
        EmoteLifecycle, EmoteLifecycleEvent, EmoteLifecycleSource, EmoteMask, ForeignAvatar,
        MoveKind, OneShotAudio, PlayerEmoteTriggered, PlayerModifiers, PrimaryUser, Rolloff,
        SceneDrivenAnim, SceneDrivenAnimationFeedback, SceneDrivenAnimationFeedbackState,
        EMOTE_TRANSITION_SECONDS,
    },
    util::TryPushChildrenEx,
};
#[cfg(feature = "explorer")]
use comms::{broadcast, profile::CurrentUserProfile, BroadcastTarget, Transport};
#[cfg(feature = "explorer")]
use console::DoAddConsoleCommand;
use ipfs::partition::PartitionedEmoteDownloads;
use ipfs::IpfsAssetServer;
use scene_material::{
    gltf_scene_material, highlight::Highlight, insert_gltf_scene_material, SceneBound,
    SceneMaterial, SCENE_MATERIAL_NO_DITHERING_MESH_TAG,
};
#[cfg(feature = "explorer")]
use scene_runner::{
    asset_preload::plugin::{PreloadedAudio, PreloadedGltf},
    permissions::Permission,
};

#[cfg(feature = "explorer")]
use crate::foreign_dynamics::RemoteGait;
use crate::{
    material_cache::{bounds_bits, PropMatKey},
    process_avatar, upload_cpu_mesh, AvatarDefinition, AvatarRenderDefinition, AvatarShape,
    AVATAR_DITHER_BASE_OPACITY,
};

#[derive(Component)]
#[require(scene_clips::SceneClipLoad)]
pub struct AvatarAnimPlayer(pub Entity);

// engine-emote urns used every frame by the velocity selector; parsed once
// (EmoteUrn::new re-validates and re-allocates several times per call)
pub(crate) static URN_IDLE: std::sync::LazyLock<EmoteUrn> =
    std::sync::LazyLock::new(|| EmoteUrn::new("idle_male").unwrap());
pub(crate) static URN_JUMP: std::sync::LazyLock<EmoteUrn> =
    std::sync::LazyLock::new(|| EmoteUrn::new("jump").unwrap());
pub(crate) static URN_WALK: std::sync::LazyLock<EmoteUrn> =
    std::sync::LazyLock::new(|| EmoteUrn::new("walk").unwrap());
pub(crate) static URN_RUN: std::sync::LazyLock<EmoteUrn> =
    std::sync::LazyLock::new(|| EmoteUrn::new("run").unwrap());
pub(crate) static URN_DOUBLE_JUMP: std::sync::LazyLock<EmoteUrn> =
    std::sync::LazyLock::new(|| EmoteUrn::new("double_jump").unwrap());
pub(crate) static URN_GLIDE: std::sync::LazyLock<EmoteUrn> =
    std::sync::LazyLock::new(|| EmoteUrn::new("glide").unwrap());

// per-avatar animate state previously held in per-frame-rebuilt Local HashMaps
#[derive(Component, Default)]
pub struct AvatarAnimState {
    damped_velocity: Vec3,
    current_emote_min_velocity: f32,
    /// The timestamp of the local player's full-body emote command that a non-idle movement
    /// animation holds, with the time (`Time::elapsed_secs_f64`) the hold began.
    held_emote: Option<(i64, f64)>,
}

/// Game (virtual) seconds, from the frame the hold starts, that a non-idle movement animation may
/// hold the local player's requested full-body emote.
/// A request not taken by then ends unplayed: the player has moved on from the moment it was
/// asked for. Only taken emotes are broadcast, so remote players never see it.
const EMOTE_HOLD_LIMIT_SECS: f64 = 1.5;

/// The avatar graph's mask group holding the hips and legs: an upper-body emote clip is added
/// with this group masked so those bones stay with locomotion.
pub const LOWER_BODY_MASK_GROUP: u32 = 0;
const LOWER_BODY_MASK: AnimationMask = 1 << LOWER_BODY_MASK_GROUP;
/// Lowercased hips and leg bones; the `Avatar_Spine` subtree stays available to
/// upper-body emotes while hips translation stays with locomotion.
pub const LOWER_BODY_BONES: [&str; 9] = [
    "avatar_hips",
    "avatar_leftupleg",
    "avatar_leftleg",
    "avatar_leftfoot",
    "avatar_lefttoebase",
    "avatar_rightupleg",
    "avatar_rightleg",
    "avatar_rightfoot",
    "avatar_righttoebase",
];

/// The evaluator blends every playing clip by weighted average, and the locomotion transitions
/// always sum to weight 1, so an upper-body clip at weight `s / (1 - s)` gets share `s` of the
/// bones it animates. Capped short of 1 to keep the weight finite; the remaining locomotion share
/// is invisible.
const MASKED_MAX_SHARE: f32 = 0.999;

/// How long the velocity fallback's damped velocity takes to follow the avatar's, seconds.
pub(crate) const VELOCITY_DAMPING_SECS: f32 = 0.1;
/// The velocity fallback plays idle up to this damped horizontal speed, m/s.
const FALLBACK_STILL_SPEED: f32 = 0.1;
/// The velocity fallback walks up to this damped horizontal speed and runs beyond it, m/s.
const FALLBACK_WALK_SPEED: f32 = 2.6;
/// The transition into each clip the velocity fallback picks, seconds.
pub(crate) const FALLBACK_TRANSITION: f32 = 0.4;
/// The speeds the walk and run clips show at their own pace, m/s.
const WALK_CLIP_SPEED: f32 = 1.5;
const RUN_CLIP_SPEED: f32 = 4.5;

/// The gait the velocity fallback picks on the ground for a damped horizontal speed: idle, walk
/// or jog (the run clip).
pub(crate) fn fallback_gait(damped_speed: f32) -> MoveKind {
    let speed = damped_speed.abs();
    if speed > FALLBACK_STILL_SPEED {
        if speed <= FALLBACK_WALK_SPEED {
            MoveKind::Walk
        } else {
            MoveKind::Jog
        }
    } else {
        MoveKind::Idle
    }
}

fn masked_weight(share: f32) -> f32 {
    let share = share.min(MASKED_MAX_SHARE);
    share / (1.0 - share)
}

/// An upper-body emote (`EmoteCommand` with `EmoteMask::UpperBody`): a request that overlays
/// locomotion, kept while a full-body emote (or the glide pose) plays and resumed afterwards if it
/// loops. `animate` owns the request; `play_masked_emote` plays
/// it. Foreign avatars hold no suspended request: the wire has one emote slot and re-announces a
/// resume.
#[derive(Component, Default)]
pub struct MaskedEmote {
    scene_clip: scene_clips::SceneClipLoad,
    request: Option<MaskedRequest>,
    /// Clip nodes by urn, added to the avatar graph with the lower body masked out, and when each
    /// was last played (see `clip_node`).
    clips: HashMap<String, (AnimationNodeIndex, f32)>,
    /// The node being driven (playing, or fading out after the request ended) and its fade
    /// fraction, the share of the upper body it gets.
    playing: Option<(AnimationNodeIndex, f32)>,
}

struct MaskedRequest {
    playback: EmotePlayback,
    /// Rendered this frame — not suspended under a full-body emote. Set by `animate`.
    active: bool,
}

impl Deref for MaskedRequest {
    type Target = EmotePlayback;

    fn deref(&self) -> &Self::Target {
        &self.playback
    }
}

impl DerefMut for MaskedRequest {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.playback
    }
}

impl MaskedEmote {
    /// An upper-body emote drives the avatar this frame (head IK yields the head to it).
    pub fn is_playing(&self) -> bool {
        self.request.as_ref().is_some_and(|request| request.active)
    }

    /// The upper-body emote driving the avatar this frame, if there is one.
    pub fn active_request(&self) -> Option<&EmotePlayback> {
        self.request
            .as_ref()
            .filter(|request| request.active)
            .map(|request| &request.playback)
    }
}

/// Holds an avatar in a standing idle at time 0: no fade-in, no motion, the same pose in every
/// run, as production's pictures show it. The headless picture renderer sets it on its booth
/// avatars (`BoothInstance::frozen`); nothing else does, so every other avatar animates as
/// before.
///
/// The clip is the movement scene's standing idle (`STANDING_IDLE_ASSET`), not the in-world
/// `Idle_Male`. The avatar is not processed until that clip has loaded; `process_avatar` then
/// puts it on the player at speed 0 and time 0, and `animate` leaves the avatar alone, so
/// nothing moves it afterwards. A clip that fails to load is recorded as `FrozenPoseFailed`
/// and the avatar stays unbuilt, so a T-pose is never photographed. IK needs `AvatarShape`,
/// which booth avatars lack, and spring bones simulate only for the player or for avatars in
/// front of a `PrimaryCamera`, so neither moves a booth avatar.
#[derive(Component, Default, Debug, Clone, Copy)]
pub struct FrozenPose;

/// Why a frozen avatar has no pose: its standing clip could not be loaded. The renderer that
/// set `FrozenPose` reads it and ends the run.
#[derive(Component, Debug, Clone, PartialEq)]
pub struct FrozenPoseFailed(pub String);

/// The path of the standing idle among the embedded assets, written once: the binary that
/// embeds the clip and the load of it read the same literal.
macro_rules! standing_idle_asset {
    () => {
        "animations/idle_standing.glb"
    };
}

/// The standing idle a frozen pose is taken from: the Idle clip of the movement scene
/// (`movement-scene/assets/animations/Idle.glb`, byte for byte), whose legs stand level. The
/// embedded `Idle_Male` that avatars play in the world shifts its weight onto one leg, in every
/// frame of its loop, so no time of it is the symmetric stance of production's pictures.
///
/// The clip is not part of the engine's embedded assets, which ship in every build: the binary
/// that freezes avatars embeds it under this path.
pub const STANDING_IDLE_ASSET: &str = standing_idle_asset!();
const STANDING_IDLE_PATH: &str = concat!("embedded://", standing_idle_asset!());
const STANDING_IDLE_CLIP: &str = "Idle";

/// The standing idle's glTF, loaded when the first frozen avatar appears.
#[derive(Resource, Default)]
pub(crate) struct StandingIdle {
    pub(crate) gltf: Option<Handle<Gltf>>,
}

pub(crate) enum StandingClip {
    Loading,
    Ready(Handle<AnimationClip>),
    Failed(String),
}

impl StandingIdle {
    pub(crate) fn clip(&self, gltfs: &Assets<Gltf>, server: &AssetServer) -> StandingClip {
        let Some(handle) = &self.gltf else {
            return StandingClip::Loading;
        };
        if let Some(gltf) = gltfs.get(handle) {
            return match gltf.named_animations.get(STANDING_IDLE_CLIP) {
                Some(clip) => StandingClip::Ready(clip.clone()),
                None => StandingClip::Failed(format!(
                    "{STANDING_IDLE_PATH} has no {STANDING_IDLE_CLIP} animation"
                )),
            };
        }
        match server.load_state(handle) {
            LoadState::Failed(error) => {
                StandingClip::Failed(format!("{STANDING_IDLE_PATH} failed to load: {error}"))
            }
            _ => StandingClip::Loading,
        }
    }
}

fn load_standing_idle(
    _trigger: Trigger<OnAdd, FrozenPose>,
    server: Res<AssetServer>,
    mut idle: ResMut<StandingIdle>,
) {
    if idle.gltf.is_none() {
        idle.gltf = Some(server.load(STANDING_IDLE_PATH));
    }
}

pub struct AvatarAnimationPlugin;

impl Plugin for AvatarAnimationPlugin {
    fn build(&self, app: &mut App) {
        app.add_event::<PlayerEmoteTriggered>();
        app.init_resource::<StandingIdle>();
        app.add_observer(load_standing_idle);
        app.add_systems(
            Update,
            (
                // `file_emote_downloads` sits between choosing this frame's emotes and starting
                // their loads, so an emote's hash has its owner when its first request is queued
                (animate, file_emote_downloads, play_systems())
                    .chain()
                    .after(process_avatar),
                play_scene_driven_sounds.after(process_avatar),
                // after the filing, so a preloaded emote's first request has the player as owner
                preload_equipped_emotes.after(file_emote_downloads),
            )
                .in_set(SceneSets::PostLoop),
        );
        #[cfg(feature = "explorer")]
        {
            app.add_systems(
                Update,
                (handle_trigger_emotes, broadcast_emote)
                    .before(animate)
                    .in_set(SceneSets::PostLoop),
            );
            app.add_console_command::<EmoteConsoleCommand, _>(emote_console_command);
        }
    }
}

/// The play of each avatar's emote slots for the frame: the full-body slot, then the upper-body
/// overlay over it.
pub(crate) fn play_systems() -> ScheduleConfigs<ScheduleSystem> {
    (play_current_emote, play_masked_emote).chain()
}

/// File each avatar's emote downloads under the avatar, as its wearables are: the entity hashes
/// of the emotes it plays (the full-body one and the upper-body request), and for the player
/// the emotes they have equipped (`preload_equipped_emotes`), go on the avatar as
/// `PartitionedEmoteDownloads`, so the request slots rank an emote's definition, model and
/// sounds in the avatar tier at this avatar's partition. With no owner they rank after every
/// scene in range. A scene emote downloads under its scene's hash and a built-in one does not
/// download, so neither is listed. Written only when the list changes.
pub(crate) fn file_emote_downloads(
    mut commands: Commands,
    avatars: Query<
        (
            Entity,
            &ActiveEmote,
            Option<&MaskedEmote>,
            Option<&PartitionedEmoteDownloads>,
            Option<&AvatarShape>,
            Has<PrimaryUser>,
        ),
        With<AvatarAnimPlayer>,
    >,
    mut emote_loader: CollectibleManager<Emote>,
) {
    for (entity, active, masked, filed, shape, is_player) in &avatars {
        let masked = masked
            .and_then(|masked| masked.request.as_ref())
            .map(|request| &request.urn);
        let equipped = shape
            .filter(|_| is_player)
            .into_iter()
            .flat_map(|shape| shape.0.emotes.iter())
            .flat_map(|urn| EmoteUrn::new_quiet(urn).ok())
            .collect::<Vec<_>>();
        let hashes = emote_download_hashes(
            std::iter::once(&active.urn).chain(masked).chain(&equipped),
            |urn| emote_loader.get_hash(urn).ok(),
        );
        match (filed, hashes.is_empty()) {
            (None, true) => {}
            (Some(filed), false) if filed.0 == hashes => {}
            (_, true) => {
                commands
                    .entity(entity)
                    .try_remove::<PartitionedEmoteDownloads>();
            }
            (_, false) => {
                commands
                    .entity(entity)
                    .try_insert(PartitionedEmoteDownloads(hashes));
            }
        }
    }
}

/// The entity hashes behind the emotes an avatar plays, each once, sorted: `resolve` gives a
/// collectible emote's hash once its pointer is known. Scene emotes are left out without asking,
/// since they are no collectible and their content downloads under the scene's hash.
pub(crate) fn emote_download_hashes<'a>(
    urns: impl IntoIterator<Item = &'a EmoteUrn>,
    resolve: impl FnMut(&'a EmoteUrn) -> Option<String>,
) -> Vec<String> {
    common::partition::resolved_hashes(
        urns.into_iter().filter(|urn| urn.scene_emote().is_none()),
        resolve,
    )
}

#[derive(Component, Default)]
pub struct LastEmoteCommand(EmoteCommand);

/// The body shape and equipped emote urns whose clips have all loaded, on the player. Present
/// only while it matches what they have equipped; `preload_equipped_emotes` stops asking while it
/// does.
#[derive(Component, Debug, Clone, PartialEq)]
pub(crate) struct EquippedEmotesLoaded {
    pub(crate) body_shape: String,
    pub(crate) urns: Vec<String>,
}

/// Loads the local player's equipped emotes once their avatar is built, so the first press of
/// each plays at once instead of waiting on the pointer, entity and clip fetches. Loaded emotes
/// stay in the collectible cache, so this stops asking once every equipped clip has loaded or its
/// GLB has failed to load, and asks again when the equipped set or the body shape changes.
/// `file_emote_downloads` files the equipped emotes under the player, so their downloads rank
/// with the player's own.
pub(crate) fn preload_equipped_emotes(
    mut commands: Commands,
    player: Query<
        (
            Entity,
            &AvatarShape,
            &Children,
            Option<&EquippedEmotesLoaded>,
        ),
        With<PrimaryUser>,
    >,
    definitions: Query<&AvatarDefinition>,
    mut emote_loader: CollectibleManager<Emote>,
    gltfs: Res<Assets<Gltf>>,
    asset_server: Res<AssetServer>,
) {
    let Ok((player, shape, children, loaded)) = player.single() else {
        return;
    };
    let Some(definition) = children.iter().flat_map(|c| definitions.get(c).ok()).next() else {
        return;
    };
    let bodyshape = &definition.render.body_shape;
    let equipped = &shape.0.emotes;
    if loaded.is_some_and(|loaded| &loaded.body_shape == bodyshape && &loaded.urns == equipped) {
        return;
    }

    let mut pending = false;
    for urn in equipped
        .iter()
        .flat_map(|urn| EmoteUrn::new_quiet(urn).ok())
    {
        match emote_loader.get_representation(&urn, bodyshape) {
            // a GLB that failed to load never yields a clip, so it is settled too
            Ok(emote) => {
                pending |=
                    emote.avatar_animation(&gltfs).is_err() && !emote.load_failed(&asset_server)
            }
            Err(CollectibleError::Loading) => pending = true,
            // missing, failed or not made for this body shape: playing it fails the same way
            Err(_) => {}
        }
    }

    if !pending {
        commands.entity(player).try_insert(EquippedEmotesLoaded {
            body_shape: bodyshape.clone(),
            urns: equipped.clone(),
        });
    } else if loaded.is_some() {
        commands.entity(player).try_remove::<EquippedEmotesLoaded>();
    }
}

#[cfg(feature = "explorer")]
fn handle_trigger_emotes(
    mut commands: Commands,
    mut emote_cmds: EventReader<RpcCallEvent>,
    player: Query<(Entity, Option<&EmoteCommand>), With<PrimaryUser>>,
    mut perms: Permission<(EmoteCommand, &'static str)>,
    mut triggered: EventWriter<PlayerEmoteTriggered>,
) {
    let Ok((player, maybe_prev)) = player.single() else {
        return;
    };
    // the HUD plays the player's own emotes through a super-user system scene
    let source = |perms: &Permission<(EmoteCommand, &'static str)>, hash: &str| {
        if perms.is_system_scene(hash) {
            "self"
        } else {
            "scene"
        }
    };
    let timestamp = maybe_prev
        .map(|prev| prev.timestamp + 1)
        .unwrap_or_default();

    for ev in emote_cmds.read() {
        // a stop is an empty command; `animate` reports the interruption
        let (scene, command) = match (&ev.origin, &ev.call) {
            (
                RpcOrigin::Scene {
                    entity: scene,
                    hash,
                },
                RpcCall::TriggerEmote { urn, r#loop, mask },
            ) => (
                scene,
                (
                    EmoteCommand {
                        urn: urn.clone(),
                        r#loop: *r#loop,
                        timestamp,
                        mask: *mask,
                    },
                    source(&perms, hash),
                ),
            ),
            (
                RpcOrigin::Scene {
                    entity: scene,
                    hash,
                },
                RpcCall::StopEmote,
            ) => (
                scene,
                (
                    EmoteCommand {
                        urn: String::new(),
                        r#loop: false,
                        timestamp,
                        mask: EmoteMask::FullBody,
                    },
                    source(&perms, hash),
                ),
            ),
            _ => continue,
        };
        perms.check(
            common::structs::PermissionType::PlayEmote,
            *scene,
            command,
            None,
            false,
        );
    }

    for (emote, source) in perms.drain_success(common::structs::PermissionType::PlayEmote) {
        if !emote.urn.is_empty() {
            triggered.write(PlayerEmoteTriggered {
                urn: emote.urn.clone(),
                source,
            });
        }
        commands.entity(player).try_insert(emote);
    }

    for _ in perms.drain_fail(common::structs::PermissionType::PlayEmote) {}
}

// Broadcast the local player's triggered emotes. Sourced from `ActiveEmote` (set by `animate` and
// stamped with the clip duration by `play_current_emote`) rather than the raw `EmoteCommand`, so a
// one-shot can carry its resolved duration and a loop is known. A start goes out on first appearance
// (or a switch to a different urn); a looping emote also sends an explicit stop when it ends —
// one-shots end on the receiver's own timer (and the Pulse server's), so they need no stop.
//
// A scene emote from a scene served by a local dev server names its scene and file by their paths
// on this machine: its start goes out only once `SendLocalFilePaths` allows it, asked for each
// start, and its stop only if its start went out. While it waits, the emote it replaced is
// stopped.
#[cfg(feature = "explorer")]
fn broadcast_emote(
    mut commands: Commands,
    q: Query<(Entity, &ActiveEmote, &MaskedEmote, Option<&LocalSceneEmote>), With<PrimaryUser>>,
    emotes: CollectibleManager<Emote>,
    transports: Query<&Transport>,
    live_scenes: Res<scene_runner::initialize_scene::LiveScenes>,
    scenes: Query<&scene_runner::renderer_context::RendererSceneContext>,
    // a start, and when it was asked for
    mut perms: Permission<(comms::Emote, f64)>,
    // the emote we last announced a start for
    mut last: Local<Option<EmotePlayback>>,
    mut count: Local<u32>,
    time: Res<Time>,
    mut senders: Local<Vec<RpcEventSender>>,
    mut subscribe_events: EventReader<RpcCallEvent>,
) {
    const TY: common::structs::PermissionType = common::structs::PermissionType::SendLocalFilePaths;
    // gather any event receivers
    for sender in subscribe_events.read().filter_map(|ev| match &ev.call {
        RpcCall::SubscribePlayerExpression { sender } => Some(sender),
        _ => None,
    }) {
        senders.push(sender.clone());
    }
    // a closed sender holds one of its scene host's channels until it is dropped
    senders.retain(|sender| !sender.is_closed());

    // The currently-broadcastable emote: the one `playing` (the wire has one emote slot too), still
    // going, whose clip has resolved (`duration_ms` is stamped by the play system only once the
    // clip loads, which is also where `repeat` gets `default_repeat` folded in). Gating on it means
    // we never announce a start with a stale `repeat`/`duration` — an emote that never resolves is
    // simply never sent. A finished one-shot has ended.
    let player = q.single().ok();
    let current = player.and_then(|(_, active, masked, _)| {
        playing(active, masked)
            .filter(|playback| !playback.finished && playback.duration_ms.is_some())
            .cloned()
    });

    let asked = player.and_then(|(_, _, _, local_emote)| local_emote);
    let mut local_emote = asked.cloned();
    let prev = last.take();
    // whether the start of `prev` went out
    let prev_sent = local_emote
        .as_ref()
        .is_none_or(|local_emote| local_emote.sent);
    // the start of an emote that has ended does not go out when it is allowed
    if current.is_none() {
        local_emote = None;
    }
    // a question whose scene has gone is withdrawn: its emote has ended with it
    perms.withdraw_gone_scenes(TY);
    match (&prev, &current) {
        // New emote, or a switch to a different urn or mask: announce the start.
        (p, Some(emote))
            if p.as_ref().map(|p| (&p.urn, p.mask)) != Some((&emote.urn, emote.mask)) =>
        {
            let local = local_scene_of(&emote.urn);
            let ask = local
                .map(|scene| live_scenes.scenes.get(scene).copied())
                .filter(|scene| {
                    scene
                        .and_then(|scene| scenes.get(scene).ok())
                        .is_none_or(|ctx| ctx.asks_to_send_local_file_paths())
                });
            if ask.is_some() {
                // nothing replaces the emote on the wire while the start waits: stop it
                if let Some(p) = p.as_ref().filter(|_| prev_sent) {
                    *count += 1;
                    announce_stop(
                        &transports,
                        emotes.source_urn(&p.urn),
                        *count,
                        &time,
                        p.mask,
                    );
                }
            }
            *count += 1;
            let urn = emotes.source_urn(&emote.urn);
            debug!("sending emote start: {urn} {} {:?}", *count, emote.mask);
            // A one-shot carries its duration (observers and the Pulse completion timer use it); a
            // looping emote omits it and is ended by the explicit stop below.
            let duration_ms = if emote.repeat {
                None
            } else {
                emote.duration_ms
            };
            let start = comms::Emote {
                urn: urn.to_owned(),
                incremental_id: *count,
                timestamp: time.elapsed_secs_f64(),
                duration_ms,
                stopping: false,
                mask: emote.mask,
            };
            local_emote = local.map(|_| LocalSceneEmote {
                urn: emote.urn.as_str().to_owned(),
                id: *count,
                sent: ask.is_none(),
            });
            match ask {
                // asked before draining, so that an answer the stored rules give at once sends it
                // this frame; one whose scene is not live is not asked, and does not go out
                Some(scene) => {
                    if let Some(scene) = scene {
                        let asked_at = time.elapsed_secs_f64();
                        perms.check(TY, scene, (start, asked_at), None, true);
                    }
                }
                None => announce_start(&transports, &mut senders, start),
            }
        }
        // A looping emote ended: send an explicit stop. One-shots end on the receiver's own timer
        // (and the Pulse server's), so they need no stop and fall through to the `_` arm, except
        // one too long for Pulse, which goes out durationless like a loop.
        (Some(emote), None) if ends_with_stop(emote) && prev_sent => {
            *count += 1;
            let urn = emotes.source_urn(&emote.urn);
            debug!("sending emote stop: {urn}");
            announce_stop(&transports, urn, *count, &time, emote.mask);
        }
        _ => {}
    }

    // a start allowed while its emote still plays goes out, at the time it is sent and with what
    // is left of a one-shot; one for an emote since replaced or ended, or a one-shot with nothing
    // left, does not
    for (mut start, asked_at) in perms.drain_success(TY) {
        if let Some(local_emote) = local_emote
            .as_mut()
            .filter(|local_emote| !local_emote.sent && local_emote.id == start.incremental_id)
        {
            let now = time.elapsed_secs_f64();
            let waited_ms = ((now - asked_at) * 1000.0) as u32;
            start.duration_ms = start
                .duration_ms
                .map(|duration| duration.saturating_sub(waited_ms));
            if start.duration_ms == Some(0) {
                continue;
            }
            local_emote.sent = true;
            start.timestamp = now;
            announce_start(&transports, &mut senders, start);
        }
    }
    for _ in perms.drain_fail(TY) {}

    if let Some((player, ..)) = player {
        match local_emote {
            Some(local_emote) if asked != Some(&local_emote) => {
                commands.entity(player).try_insert(local_emote);
            }
            None if asked.is_some() => {
                commands.entity(player).try_remove::<LocalSceneEmote>();
            }
            _ => (),
        }
    }

    // Track the current emote so the next frame can detect a change; `None` when nothing is
    // playing. Set in one place so the unchanged `_` case can't drop the state and re-fire the
    // start.
    *last = current;
}

/// On the local player while it plays a scene emote of a scene served by a local dev server
/// ([`local_scene_of`]): its urn, the id of its start, and whether that start went out to other
/// players, which a portable's does once `SendLocalFilePaths` allows it. Until it has,
/// `emote_report` tells only the scene it came from.
#[cfg(feature = "explorer")]
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalSceneEmote {
    pub(crate) urn: String,
    pub(crate) id: u32,
    pub(crate) sent: bool,
}

/// The scene a scene emote came from, when a local dev server serves it: its urn names the scene's
/// files by their paths on this machine.
#[cfg(feature = "explorer")]
pub(crate) fn local_scene_of(urn: &EmoteUrn) -> Option<&str> {
    urn.scene_emote_hashes()
        .map(|(scene, _)| scene)
        .filter(|scene| common::structs::names_local_file_paths(scene))
}

/// Sends an emote's start to the other players and to the scenes subscribed to the player's
/// expressions.
#[cfg(feature = "explorer")]
fn announce_start(
    transports: &Query<&Transport>,
    senders: &mut Vec<RpcEventSender>,
    start: comms::Emote,
) {
    let urn = start.urn.clone();
    broadcast(transports.iter(), BroadcastTarget::PULSE, false, start);
    senders.retain(|sender| {
        let _ = sender.send(format!("{{ \"expressionId\": \"{urn}\" }}"));
        !sender.is_closed()
    });
}

/// Sends an emote's stop to the other players.
#[cfg(feature = "explorer")]
fn announce_stop(
    transports: &Query<&Transport>,
    urn: &str,
    incremental_id: u32,
    time: &Time,
    mask: EmoteMask,
) {
    broadcast(
        transports.iter(),
        BroadcastTarget::PULSE,
        false,
        comms::Emote {
            urn: urn.to_owned(),
            incremental_id,
            timestamp: time.elapsed_secs_f64(),
            duration_ms: None,
            stopping: true,
            mask,
        },
    );
}

/// Whether an emote that stops playing needs an explicit stop on the wire: a loop, or a one-shot
/// sent without its duration because Pulse refuses one that long.
#[cfg(feature = "explorer")]
fn ends_with_stop(emote: &EmotePlayback) -> bool {
    emote.repeat || comms::pulse_emote_duration(emote.duration_ms).is_none()
}

/// Outside control of an avatar's full-body emote, for previews that pause and scrub it: `paused`
/// holds the clip where it is, `seek` (seconds) moves it once. The play system reports back the
/// clip's `elapsed` time (completed loops included), `duration`, zero while nothing plays, and
/// whether the clip `repeat`s, so a one-shot running past its end is not read as a loop.
#[derive(Component, Default, Debug, Clone)]
pub struct EmoteControl {
    pub paused: bool,
    pub seek: Option<f32>,
    pub elapsed: f32,
    pub duration: f32,
    pub repeat: bool,
}

/// Where the current ActiveEmote came from. Controls override precedence and whether
/// the `SceneDrivenAnimationFeedback` resource is updated from this emote's playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ActiveEmoteSource {
    /// Engine-selected from velocity heuristics (the historical default).
    #[default]
    VelocitySelected,
    /// A scene invoked triggerSceneEmote.
    TriggeredEmote,
    /// The movement scene published a `MovementAnimation` block in `AvatarMovement`.
    SceneMovementAnim,
}

/// What one of an avatar's emote slots plays: the part of a full-body `ActiveEmote` and of an
/// upper-body request that the play, broadcast and report paths share.
#[derive(Clone, Debug)]
pub struct EmotePlayback {
    pub urn: EmoteUrn,
    pub repeat: bool,
    /// Play the clip from the top: a new request, or a resume.
    pub restart: bool,
    /// A one-shot ran to its end (or the urn failed to resolve).
    pub finished: bool,
    /// Resolved clip duration in milliseconds, stamped by the play system once the clip is
    /// playing. `broadcast_emote` attaches it to a one-shot emote's start so observers know when it
    /// ends; `animate` uses its presence as the signal that `repeat` has settled.
    pub duration_ms: Option<u32>,
    /// The slot this plays in.
    pub mask: EmoteMask,
    /// Timestamp of the command that triggered it, so a re-trigger of the same emote reads as a
    /// new one (see [`identity`]).
    pub generation: i64,
}

impl Default for EmotePlayback {
    fn default() -> Self {
        Self {
            urn: URN_IDLE.clone(),
            repeat: false,
            restart: false,
            finished: false,
            duration_ms: None,
            mask: EmoteMask::FullBody,
            generation: 0,
        }
    }
}

/// The full-body slot: the emote the avatar's body plays, whether triggered, scene-driven or
/// selected from its velocity. Derefs to its [`EmotePlayback`].
#[derive(Component)]
pub struct ActiveEmote {
    playback: EmotePlayback,
    speed: f32,
    transition_seconds: f32,
    initial_audio_mark: Option<f32>,
    /// Whether a `triggerSceneEmote` should be allowed to take over. Mirrors the movement
    /// scene's `idle` flag when `source == SceneMovementAnim`; otherwise unused.
    overridable: bool,
    /// Set by the animate system when the scene publishes a `playback_time` this frame.
    /// Consumed exactly once by `play_current_emote`.
    pending_seek: Option<f32>,
    /// Origin of the current selection; dictates override rules and feedback publishing.
    source: ActiveEmoteSource,
    /// Source path from `MovementAnimation.src`; used to populate feedback and detect
    /// cross-fade boundaries between scene-driven animations.
    scene_anim_src: Option<String>,
    /// Alternate state to play if the primary URN fails to resolve. Populated by
    /// `animate` for scene-driven selections with the velocity-based choice;
    /// `play_current_emote` swaps to it on resolution failure.
    fallback: Option<Box<ActiveEmote>>,
}

impl Default for ActiveEmote {
    fn default() -> Self {
        Self {
            playback: EmotePlayback::default(),
            speed: 1.0,
            transition_seconds: EMOTE_TRANSITION_SECONDS,
            initial_audio_mark: None,
            overridable: true,
            pending_seek: None,
            source: ActiveEmoteSource::VelocitySelected,
            scene_anim_src: None,
            fallback: None,
        }
    }
}

impl Deref for ActiveEmote {
    type Target = EmotePlayback;

    fn deref(&self) -> &Self::Target {
        &self.playback
    }
}

impl DerefMut for ActiveEmote {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.playback
    }
}

impl ActiveEmote {
    /// True when this represents an idle pose. For scene-driven anims the
    /// movement scene's idle flag is mirrored on `overridable`; for engine
    /// velocity-selected anims, the URN identifies it; triggered emotes
    /// (dances etc.) are never considered idle.
    pub fn is_idle(&self) -> bool {
        match self.source {
            ActiveEmoteSource::SceneMovementAnim => self.overridable,
            ActiveEmoteSource::VelocitySelected => self.urn.as_str().contains("idle"),
            ActiveEmoteSource::TriggeredEmote => false,
        }
    }

    pub fn transition_seconds(&self) -> f32 {
        self.transition_seconds
    }

    pub fn source(&self) -> ActiveEmoteSource {
        self.source
    }
}

/// The one emote the avatar is playing as far as the wire and scenes are concerned: a triggered
/// full-body emote (velocity-selected locomotion and scene movement anims aren't user emotes),
/// else the upper-body request while it's rendered. A full-body emote over an upper-body one takes
/// its place, and the resume afterwards is a fresh start.
fn playing<'a>(active: &'a ActiveEmote, masked: &'a MaskedEmote) -> Option<&'a EmotePlayback> {
    if active.source == ActiveEmoteSource::TriggeredEmote {
        return Some(&active.playback);
    }
    masked
        .request
        .as_ref()
        .filter(|request| request.active)
        .map(|request| &request.playback)
}

/// Whether the avatar is playing an emote in either slot (head gaze yields to it).
pub fn is_emoting(active: &ActiveEmote, masked: &MaskedEmote) -> bool {
    playing(active, masked).is_some()
}

/// What tells one played emote from another: a re-trigger of the same urn is a new emote.
fn identity(playback: &EmotePlayback) -> (&EmoteUrn, EmoteMask, i64) {
    (&playback.urn, playback.mask, playback.generation)
}

/// The clip of a moving gait and the speed it is drawn for, m/s; `None` for standing still. The
/// engine has one clip for both jogging and running.
pub(crate) fn gait_clip(gait: MoveKind) -> Option<(&'static EmoteUrn, f32)> {
    match gait {
        MoveKind::Walk => Some((&URN_WALK, WALK_CLIP_SPEED)),
        MoveKind::Jog | MoveKind::Run => Some((&URN_RUN, RUN_CLIP_SPEED)),
        _ => None,
    }
}

// TODO this function is a POS
// lots of magic numbers that don't even deserve to be constants, needs reworking
pub fn animate(
    mut commands: Commands,
    mut avatars: Query<
        (
            Entity,
            &mut AvatarDynamicState,
            Option<&EmoteCommand>,
            &GlobalTransform,
            Option<(&mut ActiveEmote, &mut AvatarAnimState, &mut MaskedEmote)>,
            Option<&ForeignAvatar>,
            Option<&mut LastEmoteCommand>,
            Option<Ref<SceneDrivenAnim>>,
            Has<PrimaryUser>,
        ),
        Without<FrozenPose>,
    >,
    #[cfg(feature = "explorer")] remote_gaits: Query<&RemoteGait>,
    time: Res<Time>,
    player: Query<(&PrimaryUser, Option<&PlayerModifiers>)>,
    mut lifecycle: EventWriter<EmoteLifecycleEvent>,
) {
    let (gravity, jump_height) = player
        .single()
        .map(|(p, m)| m.map(|m| m.combine(p)).unwrap_or(p.clone()))
        .map(|p| (-10.0f32, p.jump_height))
        .unwrap_or((-20.0, 1.25));
    let gravity = gravity.min(-0.1);
    let jump_height = jump_height.max(0.1);

    for (
        avatar_ent,
        mut dynamic_state,
        emote,
        gt,
        active_emote,
        maybe_foreign,
        last_emote,
        maybe_scene_anim,
        is_player,
    ) in avatars.iter_mut()
    {
        let Some((mut active_emote, mut anim_state, mut masked)) = active_emote else {
            // `EmoteCommand` keeps whatever is already there: an emote can land in the same command
            // flush as the avatar's spawn — Pulse replays an in-progress emote right behind the
            // `PlayerJoined` — and overwriting it here would drop it before it ever played. The
            // server records that replay as sent and dedups on `(emote_id, start_seq)`, so it never
            // comes again and the avatar stays idle until the emoter retriggers.
            commands
                .entity(avatar_ent)
                .try_insert((
                    ActiveEmote::default(),
                    AvatarAnimState::default(),
                    MaskedEmote::default(),
                ))
                .try_insert_if_new((EmoteCommand::default(), LastEmoteCommand::default()));
            continue;
        };

        // what the avatar came into the frame playing, compared with what it leaves it playing
        // at the end of the loop
        let was = playing(&active_emote, &masked).cloned();

        // calculate/store damped velocity
        let prior_velocity = anim_state.damped_velocity;
        let ratio = time.delta_secs().clamp(0.0, VELOCITY_DAMPING_SECS) / VELOCITY_DAMPING_SECS;
        let damped_velocity = dynamic_state.velocity * ratio + prior_velocity * (1.0 - ratio);
        let damped_velocity_len = damped_velocity.xz().length();
        anim_state.damped_velocity = damped_velocity;

        // `seek` (playback_time) is a one-shot, but it lives in the persistent `SceneDrivenAnim`
        // component, so honor it only on a frame the component actually arrived/changed. Remotes
        // only re-insert it on an SDA apply (so the seek fires once even while a static sender is
        // silent — e.g. a stunned hard landing); the local player's scene rewrites it every frame.
        let scene_anim_changed = maybe_scene_anim.as_ref().is_some_and(|a| a.is_changed());
        let scene_anim = maybe_scene_anim.as_deref().and_then(|a| a.active.as_ref());

        // A scene emote's urn ends `-{loop}`. That trailing token is the only loop signal
        // reaching a foreign avatar — rfc4 `PlayerEmote` has no loop field, so
        // `EmoteCommand::loop` is always false there — and it's what keeps the emote
        // looping until the wire stop instead of ending after one play.
        let parse_request = |urn: &str, r#loop: bool| {
            let parsed = EmoteUrn::new(urn).ok();
            let scene_loop = parsed
                .as_ref()
                .and_then(EmoteUrn::scene_emote)
                .is_some_and(|emote| emote.ends_with("-true"));
            (parsed, r#loop || scene_loop)
        };

        // get requested (full-body) emote; an upper-body request is tracked on `masked` below
        let (mut requested_emote, request_loop) = if let Some(EmoteCommand {
            urn,
            r#loop,
            mask: EmoteMask::FullBody,
            ..
        }) = emote
        {
            parse_request(urn, *r#loop)
        } else {
            (None, false)
        };

        let emote_changed = emote != last_emote.as_ref().map(|l| &l.0);

        // The upper-body request: taken from the command when it arrives, then kept here — the
        // command slot moves on to a full-body emote (which suspends it) or a stop (which ends it).
        // The full-body path below sees a masked command as "no request", so a masked start
        // interrupts a playing full-body emote through its usual clear-on-stop.
        if emote_changed {
            match emote {
                Some(command) if command.mask == EmoteMask::UpperBody => {
                    let (urn, repeat) = parse_request(&command.urn, command.r#loop);
                    masked.request = urn.map(|urn| MaskedRequest {
                        playback: EmotePlayback {
                            urn,
                            repeat,
                            restart: true,
                            mask: EmoteMask::UpperBody,
                            generation: command.timestamp,
                            ..Default::default()
                        },
                        active: false,
                    });
                    commands
                        .entity(avatar_ent)
                        .try_insert(LastEmoteCommand(command.clone()));
                }
                // `stopEmote` ends both slots
                Some(command) if command.urn.is_empty() => {
                    masked.request = None;
                    commands
                        .entity(avatar_ent)
                        .try_insert(LastEmoteCommand(command.clone()));
                }
                // A foreign avatar's wire slot is the whole story: a full-body start replaces the
                // upper-body emote (the sender re-announces it when it resumes) and a wire stop
                // removes the command.
                _ if maybe_foreign.is_some() => masked.request = None,
                _ => (),
            }
        }

        // check expired
        if !emote_changed && Some(&active_emote.urn) != requested_emote.as_ref() {
            requested_emote = None;
        }

        // A non-overridable movement animation holds a full-body request, the local player's for
        // at most `EMOTE_HOLD_LIMIT_SECS`, after which it is recorded in `LastEmoteCommand` so it
        // is never taken.
        if active_emote.source == ActiveEmoteSource::SceneMovementAnim && !active_emote.overridable
        {
            let now = time.elapsed_secs_f64();
            let request = emote.filter(|_| is_player && emote_changed && requested_emote.is_some());
            let request_timestamp = request.map(|command| command.timestamp);
            if anim_state.held_emote.map(|(timestamp, _)| timestamp) != request_timestamp {
                anim_state.held_emote = request_timestamp.map(|timestamp| (timestamp, now));
            }
            let expired = anim_state
                .held_emote
                .take_if(|(_, since)| now - *since >= EMOTE_HOLD_LIMIT_SECS);
            if let (Some(command), Some(_)) = (request, expired) {
                debug!("held emote not taken in time {:?}", command.urn);
                commands
                    .entity(avatar_ent)
                    .try_insert(LastEmoteCommand(command.clone()));
            }
            requested_emote = None;
        } else {
            anim_state.held_emote = None;
        }

        // check / cancel requested emote
        if Some(&active_emote.urn) == requested_emote.as_ref() {
            let playing_min_vel = anim_state.current_emote_min_velocity;
            // A non-idle scene-driven animation takes precedence over a triggered emote.
            let scene_cancels = scene_anim.is_some_and(|req| !req.idle);
            // Scene-driven animations handle their own motion semantics; don't cancel on move. Only
            // the local player's emotes cancel on motion — foreign emotes persist under movement
            // until an explicit stop arrives over the wire, so we never infer their
            // cancellation from interpolated velocity. A scene's avatar moves only as its scene
            // moves it, and its emote ends when the scene clears or replaces the trigger.
            let velocity_cancels = is_player
                && scene_anim.is_none()
                && active_emote.source != ActiveEmoteSource::SceneMovementAnim;
            if scene_cancels {
                debug!("clear on scene anim {:?}", active_emote.urn);
                requested_emote = None;
                anim_state.current_emote_min_velocity = 0.0;
            } else if velocity_cancels && damped_velocity_len * 0.9 > playing_min_vel {
                // stop emotes on move
                debug!(
                    "clear on motion {} > {}",
                    damped_velocity_len, playing_min_vel
                );
                requested_emote = None;
                anim_state.current_emote_min_velocity = 0.0;
            } else {
                anim_state.current_emote_min_velocity = damped_velocity_len.min(playing_min_vel);
            }

            if active_emote.finished {
                debug!("finished emoting {:?}", active_emote.urn);
                requested_emote = None;
            }
        } else {
            anim_state.current_emote_min_velocity = damped_velocity_len;
            // the command moved on under a playing emote: another emote (of either mask), an
            // explicit stop (`stopEmote`), or a scene avatar's trigger cleared
            if emote_changed
                && active_emote.source == ActiveEmoteSource::TriggeredEmote
                && !active_emote.finished
            {
                debug!("clear on command {:?}", active_emote.urn);
            }
        }

        // Precompute the velocity-based selection up-front so we can use it both as the
        // fallback for scene-driven anims (in case the URN fails to resolve) and as the
        // final default when nothing else claims the avatar.
        let time_to_peak = (jump_height * -gravity * 2.0).sqrt() / -gravity;
        let just_jumped = dynamic_state.jump_time
            > (time.elapsed_secs_f64() - time_to_peak as f64 / 2.0).max(0.0);
        let (velocity_emote, velocity_move_kind) =
            if dynamic_state.move_kind == MoveKind::DoubleJump {
                // Set on foreign avatars while the state at their playhead has jump_count >= 2
                // in the air (see foreign_dynamics).
                (
                    ActiveEmote {
                        playback: EmotePlayback {
                            urn: URN_DOUBLE_JUMP.clone(),
                            ..Default::default()
                        },
                        speed: 1.0,
                        transition_seconds: 0.1,
                        ..Default::default()
                    },
                    MoveKind::DoubleJump,
                )
            } else if dynamic_state.move_kind == MoveKind::Glide {
                // Set on foreign avatars while the state at their playhead has glide_state
                // OPENING_PROP or GLIDING, or CLOSING_PROP in the air (see foreign_dynamics).
                // Frozen at the neutral (straight) pose since we have no tilt input available.
                (
                    ActiveEmote {
                        playback: EmotePlayback {
                            urn: URN_GLIDE.clone(),
                            repeat: true,
                            ..Default::default()
                        },
                        speed: 0.0,
                        transition_seconds: 0.1,
                        pending_seek: Some(2.0 / 24.0),
                        ..Default::default()
                    },
                    MoveKind::Glide,
                )
            } else if !landed(dynamic_state.ground_height)
                || (dynamic_state.velocity.y > 0.0 && just_jumped)
            {
                let move_kind = if just_jumped {
                    MoveKind::Jump
                } else {
                    MoveKind::Falling
                };
                (
                    ActiveEmote {
                        playback: EmotePlayback {
                            urn: URN_JUMP.clone(),
                            repeat: true,
                            restart: dynamic_state.jump_time
                                > time.elapsed_secs_f64() - time.delta_secs_f64(),
                            ..Default::default()
                        },
                        speed: time_to_peak.recip() * 0.5,
                        transition_seconds: 0.1,
                        initial_audio_mark: if !just_jumped { Some(0.1) } else { None },
                        ..Default::default()
                    },
                    move_kind,
                )
            } else if active_emote.urn == *URN_JUMP && !active_emote.finished {
                (
                    ActiveEmote {
                        playback: EmotePlayback {
                            urn: URN_JUMP.clone(),
                            ..Default::default()
                        },
                        speed: 1.5,
                        transition_seconds: 0.1,
                        initial_audio_mark: Some(0.1),
                        ..Default::default()
                    },
                    dynamic_state.move_kind,
                )
            } else {
                let directional_velocity_len =
                    (damped_velocity * (Vec3::X + Vec3::Z)).dot(gt.forward().as_vec3());
                // A remote avatar shows the gait its sender sends; every other avatar, and a
                // remote one on the far tier, the gait of its speed.
                #[cfg(feature = "explorer")]
                let gait = remote_gaits
                    .get(avatar_ent)
                    .ok()
                    .and_then(|gait| gait.move_kind())
                    .unwrap_or_else(|| fallback_gait(damped_velocity_len));
                #[cfg(not(feature = "explorer"))]
                let gait = fallback_gait(damped_velocity_len);
                let (urn, speed) = match gait_clip(gait) {
                    Some((urn, clip_speed)) => (urn, directional_velocity_len / clip_speed),
                    None => (&*URN_IDLE, 1.0),
                };
                (
                    ActiveEmote {
                        playback: EmotePlayback {
                            urn: urn.clone(),
                            repeat: true,
                            ..Default::default()
                        },
                        speed,
                        transition_seconds: FALLBACK_TRANSITION,
                        ..Default::default()
                    },
                    gait,
                )
            };

        // play requested emote
        *active_emote = if let Some(requested_emote) = requested_emote {
            if emote_changed {
                dynamic_state.move_kind = MoveKind::Emote;
            }
            let command = emote.unwrap();
            commands
                .entity(avatar_ent)
                .try_insert(LastEmoteCommand(command.clone()));
            ActiveEmote {
                playback: EmotePlayback {
                    urn: requested_emote,
                    repeat: request_loop,
                    restart: emote_changed,
                    generation: command.timestamp,
                    ..Default::default()
                },
                source: ActiveEmoteSource::TriggeredEmote,
                ..Default::default()
            }
        } else if let Some(scene_anim_req) =
            scene_anim.and_then(|req| EmoteUrn::new(req.urn.as_str()).ok().map(|urn| (req, urn)))
        {
            let (req, urn) = scene_anim_req;
            dynamic_state.move_kind = if req.idle {
                MoveKind::Idle
            } else {
                MoveKind::Walk
            };
            // Detect anim change via URN (stable across local/remote sources) rather than src,
            // which is empty for requests received over the network.
            let is_new_anim = active_emote.source != ActiveEmoteSource::SceneMovementAnim
                || active_emote.urn != urn;
            ActiveEmote {
                playback: EmotePlayback {
                    urn,
                    repeat: req.r#loop,
                    restart: is_new_anim,
                    ..Default::default()
                },
                speed: req.usable_speed(),
                transition_seconds: req.usable_transition_seconds(),
                initial_audio_mark: None,
                overridable: req.idle,
                pending_seek: if scene_anim_changed {
                    req.usable_seek()
                } else {
                    None
                },
                source: ActiveEmoteSource::SceneMovementAnim,
                scene_anim_src: Some(req.src.clone()),
                fallback: Some(Box::new(velocity_emote)),
            }
        } else {
            dynamic_state.move_kind = velocity_move_kind;
            velocity_emote
        };

        // The upper-body request overlays locomotion but not a full-body emote, nor the glide
        // pose (which owns the arms). A looping one waits that out and resumes from the top; a
        // one-shot is dropped.
        if let Some(request) = masked.request.as_mut() {
            let suspended = active_emote.source == ActiveEmoteSource::TriggeredEmote
                || active_emote.urn == *URN_GLIDE;
            if suspended {
                if request.active && !request.repeat {
                    debug!("dropping suspended one-shot {:?}", request.urn);
                    masked.request = None;
                } else {
                    request.active = false;
                    request.restart = true;
                }
            } else if request.finished {
                debug!("finished masked emoting {:?}", request.urn);
                masked.request = None;
            } else {
                request.active = true;
            }
        }

        // Report what changed in what's playing, in playback order: the emote that ended (however
        // it did: ran out, cancelled, replaced, suspended), then the one that started. Scenes hear
        // the same sequence for this avatar as observers hear for it from the wire.
        let now = playing(&active_emote, &masked);
        if was.as_ref().map(identity) != now.map(identity) {
            let mut report = |event: EmoteLifecycle| {
                lifecycle.write(EmoteLifecycleEvent {
                    avatar: avatar_ent,
                    event,
                    source: EmoteLifecycleSource::Playback,
                });
            };
            if let Some(was) = &was {
                report(if was.finished {
                    EmoteLifecycle::Finished
                } else {
                    EmoteLifecycle::Interrupted
                });
            }
            if let Some(now) = now {
                report(EmoteLifecycle::Started {
                    urn: now.urn.as_str().to_owned(),
                    r#loop: now.repeat,
                    mask: now.mask,
                });
            }
        }
    }
}

struct SpawnedExtras {
    urn: EmoteUrn,
    scene: Option<(Entity, InstanceId)>,
    /// the prop is set up and shown: its clip has started
    scene_initialized: bool,
    audio: Option<(Entity, f32)>,
    clip: Option<(AnimationNodeIndex, Handle<AnimationGraph>)>,
    // Intended clip-start wall-time (`elapsed_secs - playtime`) captured when a seek was
    // requested on the frame the prop scene was spawned. Spawning a prop defers the
    // emote's play (we `continue` until the instance is ready), so a one-shot
    // `playback_time` from the scene would otherwise be gone before it's applied. Storing
    // the *start* time (rather than the raw seek) lets the deferred play resume at
    // `elapsed_secs - start` — i.e. advanced by however long the prop took to load — so a
    // slow load doesn't resume stale. Cleared when the avatar + prop finally play.
    deferred_start: Option<f64>,
    /// the prop's wait for a mesh material is logged, once per prop
    material_wait_logged: bool,
}

impl SpawnedExtras {
    pub fn new(urn: EmoteUrn) -> Self {
        Self {
            urn,
            scene: None,
            scene_initialized: false,
            audio: None,
            clip: None,
            deferred_start: None,
            material_wait_logged: false,
        }
    }
}

/// Drop an emote's prop scene and audio emitter.
fn despawn_extras(
    commands: &mut Commands,
    scene_spawner: &mut SceneSpawner,
    extras: SpawnedExtras,
) {
    if let Some((wrapper, scene)) = extras.scene {
        scene_spawner.despawn_instance(scene);
        if let Ok(mut commands) = commands.get_entity(wrapper) {
            commands.despawn();
        }
    }
    if let Some((audio_ent, _)) = extras.audio {
        if let Ok(mut commands) = commands.get_entity(audio_ent) {
            commands.despawn();
        }
    }
}

/// The avatar's animation players: its own (with the locomotion transitions and clip map) and a
/// prop's (a bare player from its gltf scene).
type PlayerQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut AnimationPlayer,
        Option<&'static mut AnimationTransitions>,
        Option<&'static mut Clips>,
        Option<&'static AnimationGraphHandle>,
    ),
>;

/// What playing a slot's clip, prop and audio needs, shared by the two play systems.
#[derive(SystemParam)]
struct PlayParams<'w, 's> {
    scene_spawner: ResMut<'w, SceneSpawner>,
    graphs: ResMut<'w, Assets<AnimationGraph>>,
    anim_clips: Res<'w, Assets<AnimationClip>>,
    sounds: Res<'w, Assets<bevy_kira_audio::AudioSource>>,
    emitters: Query<'w, 's, &'static mut AudioEmitter>,
    prop_details: Query<'w, 's, (Option<&'static Name>, &'static Transform, &'static ChildOf)>,
    prop_meshes: Query<
        'w,
        's,
        (
            &'static Mesh3d,
            Option<&'static MeshMaterial3d<StandardMaterial>>,
            Has<SkinnedMesh>,
        ),
    >,
    meshes: ResMut<'w, Assets<Mesh>>,
    std_materials: Res<'w, Assets<StandardMaterial>>,
    scene_materials: ResMut<'w, Assets<SceneMaterial>>,
    prop_materials: ResMut<'w, AssetCache<PropMatKey, SceneMaterial>>,
    config: Res<'w, AppConfig>,
    #[cfg(feature = "explorer")]
    preloaded_gltfs: Query<'w, 's, &'static PreloadedGltf>,
    ipfas: IpfsAssetServer<'w, 's>,
    time: Res<'w, Time>,
}

/// Resolve what a slot plays to its emote, loaded avatar clip and duration for `bodyshape`,
/// folding the collectible's loop flag into `playback`. A scene emote's gltf is fetched through
/// its scene's content (and registered as a builtin collectible on first sight), a wearable emote
/// through the collectible manager. `Err(Loading)` until everything is in, `Err(Failed)` if it
/// never will be.
fn resolve_playback<'a>(
    scene_clip: &mut scene_clips::SceneClipLoad,
    playback: &mut EmotePlayback,
    bodyshape: &str,
    emote_loader: &'a mut CollectibleManager<Emote>,
    gltfs: &mut Assets<Gltf>,
    params: &mut PlayParams,
) -> Result<(&'a Emote, Handle<AnimationClip>, f32), Hold> {
    let PlayParams {
        ipfas,
        #[cfg(feature = "explorer")]
        preloaded_gltfs,
        anim_clips,
        ..
    } = params;
    let urn = &playback.urn;
    if let Some(scene_emote) = urn.scene_emote() {
        debug!("got {scene_emote:?}");
        let Some((scene_hash, hash)) = urn.scene_emote_hashes() else {
            debug!("failed to split scene emote {scene_emote:?}");
            return Err(Hold::Failed);
        };

        if emote_loader.get_representation(urn, bodyshape).is_err() {
            #[cfg(feature = "explorer")]
            let preloaded = scene_clips::find_preload(preloaded_gltfs.iter(), scene_hash, hash);
            #[cfg(not(feature = "explorer"))]
            let preloaded: Option<Handle<Gltf>> = None;
            let now = bevy::platform::time::Instant::now();
            // The scene's modifier resolves b64 preview paths against their own origin.
            let handle = scene_clip.request(playback, now, preloaded, || {
                ipfas.load_scene_content_hash::<Gltf>(scene_hash, hash)
            });
            let Some(gltf) = gltfs.get_mut(handle.id()) else {
                return Err(scene_clip.unavailable(ipfas.load_state(handle.id()), now));
            };

            // fix up the gltf if possible/required
            if !gltf.named_animations.any_avatar_emote() {
                let Some(anim) = gltf.animations.first() else {
                    warn!("scene emote has no animations");
                    return Err(Hold::Failed);
                };

                gltf.named_animations.insert("_Avatar".into(), anim.clone());
            }

            *scene_clip = Default::default();
            // add repr
            emote_loader.add_builtin(
                urn.clone(),
                Collectible {
                    representations: HashMap::from_iter([(
                        bodyshape.to_owned(),
                        Emote {
                            gltf: handle,
                            default_repeat: false,
                            sound: Vec::default(),
                        },
                    )]),
                    data: CollectibleData::<Emote> {
                        hash: hash.to_owned(),
                        urn: urn.as_str().to_owned(),
                        thumbnail: "embedded://images/redx.png".to_owned(),
                        available_representations: HashSet::from_iter([bodyshape.to_owned()]),
                        name: urn.to_string(),
                        description: urn.to_string(),
                        extra_data: EmoteExtraData::default(),
                    },
                },
            );
        }
    }

    let emote = match emote_loader.get_representation(urn, bodyshape) {
        Ok(emote) => emote,
        Err(CollectibleError::Loading) => {
            debug!("{} -> loading", urn);
            return Err(Hold::Loading);
        }
        Err(e) => {
            debug!("{} -> {:?}", urn, e);
            return Err(Hold::Failed);
        }
    };
    playback.repeat |= emote.default_repeat;
    let clip = match emote.avatar_animation(gltfs) {
        Ok(Some(clip)) => clip,
        Err(e) => {
            debug!("animation error: {:?}", e);
            return Err(Hold::Loading);
        }
        Ok(None) => {
            debug!("{} -> no clip", urn);
            return Err(Hold::Failed);
        }
    };
    let duration = anim_clips
        .get(&clip)
        .map(|clip| clip.duration())
        .ok_or(Hold::Loading)?;
    Ok((emote, clip, duration))
}

/// Marks an emote prop's wrapper. `find_bones` skips it, since an emote GLB carries its own copy
/// of the avatar's armature.
#[derive(Component)]
pub(crate) struct EmoteProp;

enum PropState {
    /// No prop, or not known yet.
    None,
    /// Spawned this frame.
    Spawned,
    /// Still loading.
    Loading,
    /// Up, with the prop clip on its players; `fresh` until it is first shown.
    Ready {
        fresh: bool,
        players: Option<(Vec<Entity>, AnimationNodeIndex)>,
    },
}

/// The emote's prop scene, spawned under `avatar` on first sight, held in `extras` (keyed by
/// avatar) across frames: loading until its scene and every material its meshes are drawn with
/// are in; `play_slot` shows it once its clip starts.
fn ensure_prop(
    commands: &mut Commands,
    params: &mut PlayParams,
    gltfs: &Assets<Gltf>,
    players: &PlayerQuery,
    emote: &Emote,
    avatar: Entity,
    urn: &EmoteUrn,
    extras: &mut HashMap<Entity, SpawnedExtras>,
) -> PropState {
    let Ok(Some(props)) = emote.prop_scene(gltfs) else {
        return PropState::None;
    };
    let Some(spawned) = extras.get_mut(&avatar) else {
        // a prop takes no part in its avatar's hover glow
        let wrapper = commands
            .spawn((
                EmoteProp,
                Transform::default(),
                Visibility::Hidden,
                PropagateStop::<Highlight>::default(),
                ChildOf(avatar),
            ))
            .id();
        let scene = params.scene_spawner.spawn_as_child(props, wrapper);
        let mut spawned = SpawnedExtras::new(urn.clone());
        spawned.scene = Some((wrapper, scene));
        extras.insert(avatar, spawned);
        return PropState::Spawned;
    };
    let Some((_, instance)) = spawned.scene else {
        return PropState::Loading;
    };
    if !params.scene_spawner.instance_is_ready(instance) {
        return PropState::Loading;
    }
    if !spawned.scene_initialized {
        // a mesh is drawn only with its scene material: until every material it replaces is in,
        // the prop waits, hidden and loading, and is set up when its clip starts
        let materials_loaded = params
            .scene_spawner
            .iter_instance_entities(instance)
            .filter_map(|ent| params.prop_meshes.get(ent).ok())
            .all(|(_, material, _)| {
                material.is_none_or(|material| params.std_materials.contains(material))
            });
        if !materials_loaded {
            if !spawned.material_wait_logged {
                spawned.material_wait_logged = true;
                debug!("{urn} prop waits for a mesh material that is not loaded");
            }
            return PropState::Loading;
        }
    }

    let mut prop_players = None;
    if let Ok(Some(prop_clip)) = emote.prop_anim(gltfs) {
        let clip = spawned.clip.get_or_insert_with(|| {
            let (graph, ix) = AnimationGraph::from_clip(prop_clip);
            (ix, params.graphs.add(graph))
        });

        let ents = params
            .scene_spawner
            .iter_instance_entities(instance)
            .filter(|ent| {
                if let Ok((_, _, _, g)) = players.get(*ent) {
                    if g.is_none() {
                        commands
                            .entity(*ent)
                            .try_insert(AnimationGraphHandle(clip.1.clone()));
                    }
                    true
                } else {
                    false
                }
            })
            .collect::<Vec<_>>();
        if !ents.is_empty() {
            prop_players = Some((ents, clip.0))
        }
    }
    PropState::Ready {
        fresh: !spawned.scene_initialized,
        players: prop_players,
    }
}

/// Set up a prop and show it.
///
/// Its meshes are drawn with scene materials, as a scene's glTF models are, clipped by the
/// avatar's bounds and faded near the camera as its body is (the player's own body is not, nor
/// its prop). They take none of the avatar's style (toon shading, outline, facial lighting) and
/// no hover glow.
fn show_prop(
    commands: &mut Commands,
    params: &mut PlayParams,
    render: &AvatarRenderDefinition,
    (wrapper, instance): (Entity, InstanceId),
) {
    let oob = params.config.graphics.oob;
    let bound = SceneBound::new(&render.bounds, oob)
        .with_base_opacity(AVATAR_DITHER_BASE_OPACITY)
        .with_capsule_dither();
    let bounds = bounds_bits(&render.bounds);
    // the body's camera dither switch alone: a per-draw value, no pipeline of its own
    let tag = if render.disable_dither {
        SCENE_MATERIAL_NO_DITHERING_MESH_TAG
    } else {
        0
    };
    // one scene material for each of the glb's materials and the avatar's bounds, shared by
    // every prop that draws it: each material asset is its own bind group, so a copy per
    // prop would break the batch
    for spawned_ent in params.scene_spawner.iter_instance_entities(instance) {
        // a scene's preloaded glb keeps its meshes cpu-side for GltfContainer to upload
        if let Ok((mesh, material, skinned)) = params.prop_meshes.get(spawned_ent) {
            let mesh_id = mesh.id();
            upload_cpu_mesh(&mut params.meshes, mesh_id);
            let base = material.and_then(|material| params.std_materials.get(material));
            let mut mesh = commands.entity(spawned_ent);
            // skinning draws a prop off its vertices' rest box, which alone would cull it
            if skinned && crate::generate_joint_bounds(&mut params.meshes, mesh_id) {
                mesh.try_insert(DynamicSkinnedMeshBounds);
            }
            if let (Some(material), Some(base)) = (material, base) {
                let scene_material = params.prop_materials.get_or_add(
                    PropMatKey::new(material.id(), bounds.clone(), oob),
                    &mut params.scene_materials,
                    || gltf_scene_material(base, bound.clone()),
                );
                mesh.try_remove::<MeshMaterial3d<StandardMaterial>>();
                // before the material, so the scene material's own tag bits add to it
                mesh.try_insert(MeshTag(tag));
                insert_gltf_scene_material(&mut mesh, scene_material, &params.scene_materials);
            }
        }
        if let Ok((maybe_name, transform, parent)) = params.prop_details.get(spawned_ent) {
            // Reference, base and mask geometry is not part of the visible prop.
            if let Some(name) = maybe_name.map(Name::as_str).map(str::to_ascii_lowercase) {
                if name.contains("_reference")
                    || name.ends_with("_basemesh")
                    || name.starts_with("m_mask_")
                {
                    commands.entity(spawned_ent).try_insert(Visibility::Hidden);
                    debug!("hiding emote prop `{name}` due to name");
                }
            }

            if parent.parent() == wrapper {
                // children of root nodes -> rotate
                let mut rotated = *transform;
                rotated.rotate_around(Vec3::ZERO, Quat::from_rotation_y(std::f32::consts::PI));
                commands.entity(spawned_ent).try_insert(rotated);
            }
        }
    }
    commands.entity(wrapper).try_insert(Visibility::Inherited);
}

/// Run the prop clip alongside the avatar's: (re)started with it and given its loop, speed and
/// seek.
fn play_prop_clip(
    players: &mut PlayerQuery,
    (prop_players, clip_ix): (Vec<Entity>, AnimationNodeIndex),
    restart: bool,
    repeat: bool,
    speed: f32,
    seek: Option<f32>,
) {
    for ent in prop_players {
        let Ok((mut player, _, _, _)) = players.get_mut(ent) else {
            continue;
        };
        if restart || !player.is_playing_animation(clip_ix) {
            player.start(clip_ix).seek_to(0.0);
        }
        let Some(animation) = player.animation_mut(clip_ix) else {
            continue;
        };
        if repeat {
            animation.repeat();
        } else {
            animation.set_repeat(RepeatAnimation::Never);
        }
        animation.set_speed(speed);
        if let Some(seek) = seek {
            // `replay()` resets the seek, so it goes first (see the avatar's play)
            animation.replay();
            animation.seek_to(seek);
        }
    }
}

/// The sound due next in a slot: from the top on a restart (or from `default_mark`), else after
/// the mark of the one that last fired, wrapping into the next cycle of a repeating emote. `Err`
/// while a sound is still loading.
fn slot_sound(
    emote: &Emote,
    params: &PlayParams,
    extras: Option<&SpawnedExtras>,
    restart: bool,
    default_mark: Option<f32>,
    clip_duration: f32,
    repeat: bool,
) -> Result<Option<(f32, Handle<bevy_kira_audio::AudioSource>)>, CollectibleError> {
    let default_audio_mark = default_mark.unwrap_or(f32::NEG_INFINITY);
    let last_audio_mark = if restart {
        default_audio_mark
    } else {
        extras
            .and_then(|extras| extras.audio.as_ref())
            .map(|(_, mark)| *mark)
            .unwrap_or(default_audio_mark)
    };
    let completions = (last_audio_mark / clip_duration).floor();

    // get next time to play a sound, with a lot of messing around for inf values
    let sound = emote
        .audio(
            &params.sounds,
            if last_audio_mark.is_finite() {
                last_audio_mark % clip_duration
            } else {
                last_audio_mark
            },
        )?
        .map(|(t, s)| {
            if last_audio_mark.is_finite() {
                (t + completions * clip_duration, s)
            } else {
                (t, s)
            }
        });
    debug!(
        "audio with mark {last_audio_mark} -> {:?}",
        sound.as_ref().map(|(t, _)| t)
    );
    if sound.is_none() && repeat {
        Ok(emote
            .audio(&params.sounds, f32::NEG_INFINITY)?
            .map(|(play_time, s)| (play_time + clip_duration * (completions + 1.0), s)))
    } else {
        Ok(sound)
    }
}

/// Fire a slot's due sound once its playback reaches it.
fn fire_slot_sound(
    commands: &mut Commands,
    params: &mut PlayParams,
    extras: &mut HashMap<Entity, SpawnedExtras>,
    avatar: Entity,
    urn: &EmoteUrn,
    player_ent: Entity,
    sound: Option<(f32, Handle<bevy_kira_audio::AudioSource>)>,
    elapsed: f32,
) {
    let Some((play_time, sound)) = sound else {
        return;
    };
    if elapsed < play_time {
        return;
    }
    debug!("play {:?} @ {}>{}", sound.path(), elapsed, play_time);
    let extras = extras
        .entry(avatar)
        .or_insert_with(|| SpawnedExtras::new(urn.clone()));
    if let Some(mut existing_emitter) = extras
        .audio
        .as_ref()
        .and_then(|(e, _)| params.emitters.get_mut(*e).ok())
    {
        *existing_emitter = AudioEmitter {
            handle: sound,
            ty: AudioType::Avatar,
            ..Default::default()
        };
        extras.audio.as_mut().unwrap().1 = elapsed;
    } else {
        let audio_entity = commands
            .spawn((
                Transform::default(),
                Visibility::default(),
                AudioEmitter {
                    handle: sound,
                    ty: AudioType::Avatar,
                    ..Default::default()
                },
            ))
            .id();

        if let Ok(mut commands) = commands.get_entity(player_ent) {
            commands.try_push_children(&[audio_entity]);
        }

        extras.audio = Some((audio_entity, elapsed));
    }
}

/// How a slot's clip goes onto the avatar's player.
enum Slot<'a> {
    /// The locomotion main clip, cross-faded in through the `AnimationTransitions`.
    FullBody { transition_seconds: f32 },
    /// The upper-body overlay: the clip is added with the lower body masked out and run outside the
    /// transitions at the weight for its share (see `masked_weight`), replacing any other overlay
    /// clip still fading out.
    UpperBody {
        /// the overlay's graph nodes, by urn
        clips: &'a mut HashMap<String, (AnimationNodeIndex, f32)>,
        /// the overlay clip running and its share
        playing: &'a mut Option<(AnimationNodeIndex, f32)>,
    },
}

/// Clip nodes an avatar's graph holds per slot kind before a new clip replaces one: the graph
/// can't drop nodes, and each keeps its clip loaded.
const MAX_CLIP_NODES: usize = 16;

/// `urn`'s clip node in the avatar graph, stamped as played at `now`. A new urn gets `clip` under
/// `mask` on a new node or, at `MAX_CLIP_NODES`, on the least recently played node that's off the
/// player. `None` if the graph isn't loaded.
fn clip_node(
    nodes: &mut HashMap<String, (AnimationNodeIndex, f32)>,
    urn: &str,
    now: f32,
    player: &AnimationPlayer,
    graphs: &mut Assets<AnimationGraph>,
    graph: &AnimationGraphHandle,
    clip: Handle<AnimationClip>,
    mask: AnimationMask,
) -> Option<AnimationNodeIndex> {
    // look up by &str first — the entry api would allocate a String per call
    if let Some((ix, played)) = nodes.get_mut(urn) {
        *played = now;
        return Some(*ix);
    }

    // only mutate the graph when it changes: `get_mut` re-threads it
    let graph = graphs.get_mut(graph)?;
    let stale = if nodes.len() < MAX_CLIP_NODES {
        None
    } else {
        nodes
            .iter()
            .filter(|(_, (ix, _))| player.animation(*ix).is_none())
            .min_by(|(_, (_, a)), (_, (_, b))| a.total_cmp(b))
            .map(|(urn, (ix, _))| (urn.clone(), *ix))
    };
    let ix = match stale {
        Some((stale_urn, ix)) => {
            debug!("replacing clip {stale_urn} with {urn}");
            nodes.remove(&stale_urn);
            let node = graph.get_mut(ix)?;
            node.node_type = AnimationNodeType::Clip(clip);
            node.mask = mask;
            ix
        }
        None => {
            debug!("adding clip {urn}");
            graph.add_clip_with_mask(clip, mask, 1.0, graph.root)
        }
    };
    nodes.insert(urn.to_owned(), (ix, now));
    Some(ix)
}

/// Retire the extras of a clip that stopped: its audio stops now; its prop stays up until the
/// next clip's is visible (or that clip has none), to avoid a one-frame gap while it loads. An
/// already-retiring prop goes first, so a rapid run of switches can't pile them up. A prop never
/// shown goes at once and leaves the retiring one up.
fn retire_extras(
    commands: &mut Commands,
    scene_spawner: &mut SceneSpawner,
    retiring_extras: &mut HashMap<Entity, (Entity, InstanceId)>,
    avatar: Entity,
    extras: SpawnedExtras,
) {
    if let Some((wrapper, scene)) = extras.scene {
        let gone = if extras.scene_initialized {
            retiring_extras.insert(avatar, (wrapper, scene))
        } else {
            Some((wrapper, scene))
        };
        if let Some((old_wrapper, old_scene)) = gone {
            scene_spawner.despawn_instance(old_scene);
            if let Ok(mut commands) = commands.get_entity(old_wrapper) {
                commands.despawn();
            }
        }
    }
    if let Some((audio_ent, _)) = extras.audio.as_ref() {
        if let Ok(mut commands) = commands.get_entity(*audio_ent) {
            commands.despawn();
        }
    }
}

/// Why a slot didn't play this frame.
enum Hold {
    /// Clip, prop or sound still loading.
    Loading,
    /// The prop was spawned this frame; play waits for it.
    PropSpawned,
    /// The emote can't be played.
    Failed,
    /// No animation player.
    NoPlayer,
}

/// What a slot played this frame.
struct Played {
    clip_duration: f32,
    /// seconds into the emote, completed loops included
    elapsed: f32,
    /// the prop was shown this frame
    prop_fresh: bool,
    /// the emote is known to have no prop
    no_prop: bool,
}

/// Play a slot for one frame: its clip on the avatar's player (started unless it's the one already
/// running, and on a `restart`), with its loop, `speed` and `seek`, the prop clip alongside, and
/// the sound due. `playback` gets the clip duration and end.
fn play_slot(
    commands: &mut Commands,
    params: &mut PlayParams,
    emote_loader: &mut CollectibleManager<Emote>,
    gltfs: &mut Assets<Gltf>,
    players: &mut PlayerQuery,
    extras: &mut HashMap<Entity, SpawnedExtras>,
    avatar: Entity,
    player_ent: Entity,
    bodyshape: &str,
    render: &AvatarRenderDefinition,
    playback: &mut EmotePlayback,
    scene_clip: &mut scene_clips::SceneClipLoad,
    mut slot: Slot,
    speed: f32,
    seek: &mut Option<f32>,
    default_mark: Option<f32>,
) -> Result<Played, Hold> {
    let (emote, clip, clip_duration) =
        resolve_playback(scene_clip, playback, bodyshape, emote_loader, gltfs, params)?;

    // extract props and prop anim
    let (prop_fresh, prop_player_and_clip) = match ensure_prop(
        commands,
        params,
        gltfs,
        players,
        emote,
        avatar,
        &playback.urn,
        extras,
    ) {
        PropState::Spawned => {
            // Carry any seek requested this frame across the deferred play (below), so a
            // one-shot scene `playback_time` isn't lost while the prop loads. Stash the
            // intended clip-start time so the deferred play resumes advanced by the load
            // duration rather than at the (now-stale) requested value.
            if let Some(extras) = extras.get_mut(&avatar) {
                extras.deferred_start =
                    seek.map(|seek| params.time.elapsed_secs_f64() - seek as f64);
            }
            return Err(Hold::PropSpawned);
        }
        PropState::Loading => return Err(Hold::Loading),
        PropState::Ready { fresh, players } => (fresh, players),
        PropState::None => (false, None),
    };
    // `Err(Loading)` is left pending: the caller keeps showing the old prop until we know.
    let no_prop = matches!(emote.prop_scene(gltfs), Ok(None));

    let Ok((mut player, transitions, clips, graph)) = players.get_mut(player_ent) else {
        return Err(Hold::NoPlayer);
    };
    let now = params.time.elapsed_secs();
    let (clip_ix, restart) = match &mut slot {
        Slot::FullBody { .. } => {
            let mut clips = clips.unwrap();
            // the avatar's `Clips` durations (unused here) hold when each node was last played
            let clip_ix = graph
                .and_then(|graph| {
                    clip_node(
                        &mut clips.named,
                        playback.urn.as_str(),
                        now,
                        &player,
                        &mut params.graphs,
                        graph,
                        clip,
                        0,
                    )
                })
                .unwrap_or(AnimationNodeIndex::new(u32::MAX as usize));
            let running = match &transitions {
                Some(transitions) => transitions.get_main_animation() == Some(clip_ix),
                None => player.is_playing_animation(clip_ix),
            };
            (clip_ix, playback.restart || !running)
        }
        Slot::UpperBody { clips, .. } => {
            let Some(clip_ix) = graph.and_then(|graph| {
                clip_node(
                    clips,
                    playback.urn.as_str(),
                    now,
                    &player,
                    &mut params.graphs,
                    graph,
                    clip,
                    LOWER_BODY_MASK,
                )
            }) else {
                return Err(Hold::NoPlayer);
            };
            (
                clip_ix,
                playback.restart || !player.is_playing_animation(clip_ix),
            )
        }
    };

    let sound = slot_sound(
        emote,
        params,
        extras.get(&avatar),
        restart,
        default_mark,
        clip_duration,
        playback.repeat,
    )
    .map_err(|_| Hold::Loading)?;

    // Prefer a seek requested this frame; otherwise apply one stashed when the prop was
    // spawned (deferred a frame), advanced by the load duration via the stashed start time,
    // so the avatar + prop pick up in phase regardless of load time.
    let seek = seek
        .take()
        .or_else(|| {
            extras
                .get_mut(&avatar)
                .and_then(|extras| extras.deferred_start.take())
                .map(|start| (params.time.elapsed_secs_f64() - start) as f32)
        })
        .map(|seek| seek.clamp(0.0, clip_duration));

    let active_animation = if restart {
        debug!("starting clip {:?}", clip_ix);
        let active_animation = match slot {
            Slot::FullBody { transition_seconds } => match transitions {
                Some(mut transitions) => transitions.play(
                    &mut player,
                    clip_ix,
                    Duration::from_secs_f32(transition_seconds),
                ),
                None => player.start(clip_ix),
            },
            Slot::UpperBody { playing, .. } => {
                // a different clip still fading out is cut; the new one fades in over it
                let share = match playing.take() {
                    Some((running, share)) if running == clip_ix => share,
                    Some((running, _)) => {
                        player.stop(running);
                        0.0
                    }
                    None => 0.0,
                };
                *playing = Some((clip_ix, share));
                player.start(clip_ix).set_weight(masked_weight(share))
            }
        };
        active_animation.seek_to(0.0);
        active_animation
    } else {
        let Some(active_animation) = player.animation_mut(clip_ix) else {
            return Err(Hold::NoPlayer);
        };
        active_animation
    };

    if playback.repeat {
        active_animation.repeat();
    } else {
        active_animation.set_repeat(RepeatAnimation::Never);
    }

    // println!("active weight {}", active_animation.weight());
    active_animation.set_speed(speed);

    if let Some(seek) = seek {
        // `replay()` in bevy_animation resets `seek_time` to 0.0
        // (among other state), so it must run BEFORE `seek_to`
        // or the seek is clobbered. We still call it so a non-
        // looping clip that has completed can be restarted by a
        // new seek.
        active_animation.replay();
        active_animation.seek_to(seek);
    }

    // nasty hack for falling animation
    if playback.urn == *URN_JUMP && active_animation.seek_time() >= 0.4 && playback.repeat {
        active_animation.set_speed(speed * 0.125);
    }
    if playback.urn == *URN_JUMP && active_animation.seek_time() >= 0.5833 && playback.repeat {
        active_animation.seek_to(0.5833);
        active_animation.set_speed(0.0);
    }

    playback.finished |= active_animation.is_finished();
    let elapsed =
        active_animation.seek_time() + active_animation.completions() as f32 * clip_duration;

    // reset audio mark if we've rewound (jump hacks again)
    if let Some(mark) = extras
        .get_mut(&avatar)
        .and_then(|extras| extras.audio.as_mut())
        .map(|a| &mut a.1)
    {
        if elapsed < *mark {
            *mark = elapsed;
        }
    }

    // the prop shows with its clip, not before: a clip held for its sound leaves it hidden
    if prop_fresh {
        if let Some(extras) = extras.get_mut(&avatar) {
            if let Some(prop) = extras.scene {
                show_prop(commands, params, render, prop);
            }
            extras.scene_initialized = true;
        }
    }
    if let Some(prop) = prop_player_and_clip {
        play_prop_clip(players, prop, restart, playback.repeat, speed, seek);
    }

    // Stamped for every avatar: `animate` reads it back as "this emote resolved, so `repeat`
    // now includes the collectible's `default_repeat`" before reporting the emote to scenes.
    playback.duration_ms = Some((clip_duration * 1000.0) as u32);
    playback.restart = false;

    fire_slot_sound(
        commands,
        params,
        extras,
        avatar,
        &playback.urn,
        player_ent,
        sound,
        elapsed,
    );

    Ok(Played {
        clip_duration,
        elapsed,
        prop_fresh,
        no_prop,
    })
}

fn play_current_emote(
    mut commands: Commands,
    mut q: Query<(
        Entity,
        &mut ActiveEmote,
        &mut scene_clips::SceneClipLoad,
        &AvatarAnimPlayer,
        &Children,
        Option<&PrimaryUser>,
        Option<&mut EmoteControl>,
    )>,
    definitions: Query<&AvatarDefinition>,
    mut emote_loader: CollectibleManager<Emote>,
    mut gltfs: ResMut<Assets<Gltf>>,
    mut players: PlayerQuery,
    // spawned_extras: prop/audio for the current clip. retiring_extras: prop kept alive
    // across a clip change until its replacement is visible (or the new clip has no
    // prop), so a prop carried by both clips (e.g. an embedded glider) doesn't blink out
    // while the new scene loads — (wrapper entity, scene instance) keyed by avatar.
    // Grouped as a tuple to stay within Bevy's per-system param limit.
    (mut spawned_extras, mut retiring_extras): (
        Local<HashMap<Entity, SpawnedExtras>>,
        Local<HashMap<Entity, (Entity, InstanceId)>>,
    ),
    mut params: PlayParams,
    (mut feedback, mut frozen_feedback): (
        ResMut<SceneDrivenAnimationFeedback>,
        Local<Option<SceneDrivenAnimationFeedbackState>>,
    ),
) {
    let mut prev_spawned_extras = std::mem::take(&mut *spawned_extras);

    for (
        entity,
        mut active_emote,
        mut scene_clip,
        target_entity,
        children,
        maybe_primary,
        mut control,
    ) in q.iter_mut()
    {
        scene_clip.retain_request(Some(&active_emote.playback));
        debug!("emote {}", active_emote.urn);
        let Some(definition) = children.iter().flat_map(|c| definitions.get(c).ok()).next() else {
            warn!("no definition");
            continue;
        };

        // clean up old extras. Last frame's stand-in (below) waits aside until we know whether
        // it plays again.
        let mut stand_in_extras = None;
        if let Some(extras) = prev_spawned_extras.remove(&entity) {
            if extras.urn == active_emote.urn {
                spawned_extras.insert(entity, extras);
            } else if active_emote
                .fallback
                .as_ref()
                .is_some_and(|fb| fb.urn == extras.urn)
            {
                stand_in_extras = Some(extras);
            } else {
                retire_extras(
                    &mut commands,
                    &mut params.scene_spawner,
                    &mut retiring_extras,
                    entity,
                    extras,
                );
            }
        }

        let ent = target_entity.0;
        let bodyshape = &definition.render.body_shape;
        let render = &definition.render;
        let active_emote = &mut *active_emote;
        if let Some(seek) = control.as_mut().and_then(|control| control.seek.take()) {
            active_emote.pending_seek = Some(seek);
        }
        let paused = control.as_ref().is_some_and(|control| control.paused);

        // Play. On permanent failure, if a fallback is present (populated by `animate` for
        // scene-driven anims with the velocity-based choice), swap to it and retry. The swap
        // persists so downstream `SceneDrivenAnimationFeedback` publishing reports the
        // fallback source, not the failed scene-driven one.
        let played = loop {
            match play_slot(
                &mut commands,
                &mut params,
                &mut emote_loader,
                &mut gltfs,
                &mut players,
                &mut spawned_extras,
                entity,
                ent,
                bodyshape,
                render,
                &mut active_emote.playback,
                &mut scene_clip,
                Slot::FullBody {
                    transition_seconds: active_emote.transition_seconds,
                },
                if paused { 0.0 } else { active_emote.speed },
                &mut active_emote.pending_seek,
                active_emote.initial_audio_mark,
            ) {
                Err(Hold::Failed) => {
                    if let Some(fb) = active_emote.fallback.take() {
                        *active_emote = *fb;
                        // last frame's stand-in is this fallback: it keeps its extras
                        if let Some(extras) = stand_in_extras.take() {
                            spawned_extras.insert(entity, extras);
                        }
                        continue;
                    }
                    active_emote.finished = true;
                    break Ok(None);
                }
                Err(Hold::NoPlayer) => {
                    debug!("no player");
                    active_emote.finished = true;
                    break Ok(None);
                }
                Err(Hold::Loading) => break Err(Hold::Loading),
                Err(_) => break Ok(None),
                Ok(played) => break Ok(Some(played)),
            }
        };
        // While a scene's clip loads, play the velocity choice rather than gliding in the last
        // pose. The scene's request stays active and starts once loaded; no feedback meanwhile.
        // A clip already under way (its prop or sound loading) holds as before.
        let stand_in = played.is_err()
            && active_emote.fallback.is_some()
            && !spawned_extras.contains_key(&entity);
        if let Some(extras) = stand_in_extras {
            if stand_in {
                spawned_extras.insert(entity, extras);
            } else {
                retire_extras(
                    &mut commands,
                    &mut params.scene_spawner,
                    &mut retiring_extras,
                    entity,
                    extras,
                );
            }
        }
        let played = match played {
            Ok(played) => played,
            Err(_) if !stand_in => None,
            Err(_) => active_emote.fallback.as_deref_mut().and_then(|fb| {
                play_slot(
                    &mut commands,
                    &mut params,
                    &mut emote_loader,
                    &mut gltfs,
                    &mut players,
                    &mut spawned_extras,
                    entity,
                    ent,
                    bodyshape,
                    render,
                    &mut fb.playback,
                    &mut scene_clip,
                    Slot::FullBody {
                        transition_seconds: fb.transition_seconds,
                    },
                    fb.speed,
                    &mut fb.pending_seek,
                    fb.initial_audio_mark,
                )
                .ok()
            }),
        };
        if let Some(control) = control.as_mut() {
            (control.elapsed, control.duration) = played
                .as_ref()
                .map_or((0.0, 0.0), |played| (played.elapsed, played.clip_duration));
            control.repeat = active_emote.repeat;
        }
        let Some(played) = played else {
            continue;
        };

        // Replacement is up (and posed this same frame thanks to the thread_animation_graphs
        // ordering fix in the engine), or the new clip definitively has no prop (e.g. glide
        // ended): drop the prop we kept alive across the switch. The overlap covers the new
        // prop's load time; the engine fix covers the would-be bind-pose frame.
        if played.prop_fresh || played.no_prop {
            if let Some((old_wrapper, old_scene)) = retiring_extras.remove(&entity) {
                params.scene_spawner.despawn_instance(old_scene);
                if let Ok(mut commands) = commands.get_entity(old_wrapper) {
                    commands.despawn();
                }
            }
        }

        if maybe_primary.is_some() && !stand_in {
            let Played {
                clip_duration,
                elapsed,
                ..
            } = played;
            match active_emote.source {
                ActiveEmoteSource::SceneMovementAnim => {
                    let loops = elapsed / clip_duration;
                    let playback_time = if active_emote.repeat && clip_duration > 0.0 {
                        elapsed - loops.floor() * clip_duration
                    } else {
                        elapsed.min(clip_duration)
                    };
                    let loop_count = if clip_duration > 0.0 {
                        loops.floor().max(0.0) as u32
                    } else {
                        0
                    };
                    let state = SceneDrivenAnimationFeedbackState {
                        src: active_emote.scene_anim_src.clone().unwrap_or_default(),
                        r#loop: active_emote.repeat,
                        speed: active_emote.speed,
                        idle: active_emote.overridable,
                        playback_time,
                        duration: clip_duration,
                        loop_count,
                    };
                    *frozen_feedback = Some(state.clone());
                    feedback.state = Some(state);
                }
                ActiveEmoteSource::TriggeredEmote => {
                    feedback.state = frozen_feedback.clone();
                }
                ActiveEmoteSource::VelocitySelected => {
                    *frozen_feedback = None;
                    feedback.state = None;
                }
            }
        }
    }

    // extras of avatars that weren't handled this frame (despawned, or no longer emoting) go
    for extras in prev_spawned_extras.into_values() {
        despawn_extras(&mut commands, &mut params.scene_spawner, extras);
    }
    retiring_extras.retain(|avatar, (wrapper, scene)| {
        if q.contains(*avatar) {
            return true;
        }
        params.scene_spawner.despawn_instance(*scene);
        if let Ok(mut commands) = commands.get_entity(*wrapper) {
            commands.despawn();
        }
        false
    });
}

/// Play each avatar's upper-body emote request over whatever `play_current_emote` has going, as
/// the `Slot::UpperBody` overlay: faded in on start and out when the request ends or is suspended.
///
/// The emote's prop and audio come along like a full-body emote's, and go the moment the request
/// ends or is suspended; a resume brings them back from the top.
fn play_masked_emote(
    mut commands: Commands,
    mut q: Query<(Entity, &mut MaskedEmote, &AvatarAnimPlayer, &Children)>,
    definitions: Query<&AvatarDefinition>,
    mut emote_loader: CollectibleManager<Emote>,
    mut gltfs: ResMut<Assets<Gltf>>,
    mut players: PlayerQuery,
    mut params: PlayParams,
    // prop/audio for each avatar's rendered request
    mut spawned_extras: Local<HashMap<Entity, SpawnedExtras>>,
) {
    let mut prev_spawned_extras = std::mem::take(&mut *spawned_extras);

    for (entity, mut masked, target_entity, children) in q.iter_mut() {
        let MaskedEmote {
            scene_clip,
            request,
            clips,
            playing,
        } = &mut *masked;
        let ent = target_entity.0;

        // the request rendered this frame; extras of any other (ended, suspended, replaced) go
        let rendered = request
            .as_mut()
            .filter(|request| request.active && !request.finished);
        scene_clip.retain_request(rendered.as_ref().map(|request| &request.playback));
        if let Some(extras) = prev_spawned_extras.remove(&entity) {
            if rendered
                .as_ref()
                .is_some_and(|request| request.urn == extras.urn)
            {
                spawned_extras.insert(entity, extras);
            } else {
                despawn_extras(&mut commands, &mut params.scene_spawner, extras);
            }
        }

        // the share of the upper body the request wants this frame: 1 while it plays, 0 once it
        // ends or is suspended, unchanged while its clip loads
        let current_share = playing.map(|(_, share)| share).unwrap_or(0.0);
        let target_share = 'request: {
            let Some(request) = rendered else {
                break 'request 0.0;
            };
            let Some(definition) = children.iter().flat_map(|c| definitions.get(c).ok()).next()
            else {
                break 'request current_share;
            };
            match play_slot(
                &mut commands,
                &mut params,
                &mut emote_loader,
                &mut gltfs,
                &mut players,
                &mut spawned_extras,
                entity,
                ent,
                &definition.render.body_shape,
                &definition.render,
                &mut request.playback,
                scene_clip,
                Slot::UpperBody {
                    clips: &mut *clips,
                    playing: &mut *playing,
                },
                1.0,
                &mut None,
                None,
            ) {
                Ok(_) => 1.0,
                Err(Hold::Failed) => {
                    request.finished = true;
                    0.0
                }
                Err(_) => current_share,
            }
        };

        let Ok((mut player, _, _, _)) = players.get_mut(ent) else {
            continue;
        };

        // drive the fade; a fully faded-out clip is stopped
        if let Some((clip_ix, share)) = playing.as_mut() {
            let step = params.time.delta_secs() / EMOTE_TRANSITION_SECONDS;
            *share = if target_share > *share {
                (*share + step).min(target_share)
            } else {
                (*share - step).max(target_share)
            };
            if *share <= 0.0 {
                player.stop(*clip_ix);
                *playing = None;
            } else if let Some(active_animation) = player.animation_mut(*clip_ix) {
                active_animation.set_weight(masked_weight(*share));
            }
        }
    }

    // extras of avatars no longer in the query go
    for extras in prev_spawned_extras.into_values() {
        despawn_extras(&mut commands, &mut params.scene_spawner, extras);
    }
}

/// emote
#[cfg(feature = "explorer")]
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/emote")]
struct EmoteConsoleCommand {
    /// Emote urn, or a profile emote slot number
    urn: String,
    #[arg(long, default_value_t = false)]
    r#loop: bool,
    /// Play on the upper body only, over locomotion
    #[arg(long, default_value_t = false)]
    upper_body: bool,
}

#[cfg(feature = "explorer")]
fn emote_console_command(
    mut commands: Commands,
    mut input: ConsoleCommand<EmoteConsoleCommand>,
    player: Query<(Entity, Option<&EmoteCommand>), With<PrimaryUser>>,
    profile: Res<CurrentUserProfile>,
    mut triggered: EventWriter<PlayerEmoteTriggered>,
) {
    if let Some(Ok(command)) = input.take() {
        if let Ok((player, maybe_prev)) = player.single() {
            let mut urn = &command.urn;
            if let Ok(slot) = command.urn.parse::<u32>() {
                if let Some(emote) = profile
                    .profile
                    .as_ref()
                    .and_then(|p| p.content.avatar.emotes.as_ref())
                    .and_then(|es| es.iter().find(|e| e.slot == slot))
                {
                    urn = &emote.urn;
                }
            }

            info!("anim {} -> {}", command.urn, urn);
            let timestamp = maybe_prev.map(|p| p.timestamp + 1).unwrap_or_default();

            triggered.write(PlayerEmoteTriggered {
                urn: urn.clone(),
                source: "self",
            });
            commands.entity(player).try_insert(EmoteCommand {
                urn: urn.clone(),
                timestamp,
                r#loop: command.r#loop,
                mask: if command.upper_body {
                    EmoteMask::UpperBody
                } else {
                    EmoteMask::FullBody
                },
            });
            input.reply_ok(format!("playing emote {urn}"));
        } else {
            input.reply_failed("player not found");
        }
    }
}

// Plays avatar-bus audio clips requested by a scene-driven movement animation.
// Dedups against the last observed sound list per avatar so that the scene holding
// the same list across frames doesn't re-fire sounds — a new play is triggered
// only when the list transitions to a different value (including the scene clearing
// and re-asserting it on a later frame). Emitters are `OneShotAudio`, so the audio
// backend despawns them once they finish. A clip the scene's `AssetLoad` holds
// (`PreloadedAudio`) plays from there; any other clip is loaded for the play and held
// only by its emitter, so a clip that loads goes when its sound ends and the next play
// loads it again. A clip whose load fails does not play then: the audio backend keeps
// retrying its emitter, which holds the clip and plays it late if a later load of the
// clip succeeds.
pub fn play_scene_driven_sounds(
    mut commands: Commands,
    avatars: Query<(Entity, &SceneDrivenAnim)>,
    ipfas: IpfsAssetServer,
    mut last_sounds: Local<HashMap<Entity, Vec<String>>>,
    #[cfg(feature = "explorer")] preloaded_audio: Query<&PreloadedAudio>,
) {
    let mut seen: HashSet<Entity> = HashSet::default();
    for (entity, scene_anim) in avatars.iter() {
        seen.insert(entity);
        let Some(active) = scene_anim.active.as_ref() else {
            last_sounds.remove(&entity);
            continue;
        };
        let prev = last_sounds.get(&entity);
        if prev.map(|v| v.as_slice()) == Some(active.sounds.as_slice()) {
            continue;
        }
        for content_hash in &active.sounds {
            #[cfg(feature = "explorer")]
            let preloaded = preloaded_audio
                .iter()
                .find(|p| p.scene_hash == active.scene_hash && &p.content_hash == content_hash)
                .map(|p| p.handle.clone());
            #[cfg(not(feature = "explorer"))]
            let preloaded = None;
            let handle = preloaded.unwrap_or_else(|| {
                ipfas.load_scene_content_hash::<bevy_kira_audio::AudioSource>(
                    &active.scene_hash,
                    content_hash,
                )
            });
            let audio_entity = commands
                .spawn((
                    Transform::default(),
                    Visibility::default(),
                    movement_sound_emitter(handle),
                    OneShotAudio,
                ))
                .id();
            if let Ok(mut entity_commands) = commands.get_entity(entity) {
                entity_commands.try_push_children(&[audio_entity]);
            }
        }
        last_sounds.insert(entity, active.sounds.clone());
    }
    // Drop tracked state for avatars that no longer have the component.
    last_sounds.retain(|e, _| seen.contains(e));
}

/// The volume of a scene-driven movement sound, meant for steps, jumps and landings.
/// `MovementAnimation.sounds` carries no volume, so every movement sound takes it, the glider's
/// opening and closing too.
const MOVEMENT_SOUND_VOLUME: f32 = 0.4;

/// A scene-driven movement sound on the avatar bus, at the movement volume and fading with
/// distance on the avatar's movement curve ([`Rolloff::InverseDistance`]).
fn movement_sound_emitter(handle: Handle<bevy_kira_audio::AudioSource>) -> AudioEmitter {
    AudioEmitter {
        handle,
        ty: AudioType::Avatar,
        volume: MOVEMENT_SOUND_VOLUME,
        rolloff: Rolloff::InverseDistance,
        ..Default::default()
    }
}

#[cfg(test)]
mod movement_sound_tests {
    use super::*;
    use common::structs::AudioSettings;

    /// A step plays at 0.4 times the Avatar slider: 0.4 at the default settings, 0.2 with the
    /// slider at 50.
    #[test]
    fn a_movement_sound_plays_at_0_4_times_the_avatar_slider() {
        let emitter = movement_sound_emitter(Handle::default());
        for (avatar, expected) in [(100, 0.4), (50, 0.2)] {
            let settings = AudioSettings {
                avatar,
                ..Default::default()
            };
            let volume = emitter.source_volume(&settings, false);
            assert!(
                (volume - expected).abs() < 1e-6,
                "avatar slider {avatar}: volume {volume}, expected {expected}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::animation::{
        graph::AnimationNodeIndex,
        transition::{advance_transitions, expire_completed_transitions},
    };

    const IDLE: usize = 1;
    const WALK: usize = 2;
    const JUMP: usize = 3;
    /// Seconds. A step of 1/8 of `FADE` keeps the expected shares exact in `f32`.
    const FRAME: f32 = 0.0625;
    const FADE: f32 = 0.5;

    fn crossfade() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<Time>().add_systems(
            Update,
            (advance_transitions, expire_completed_transitions).chain(),
        );
        let avatar = app
            .world_mut()
            .spawn((AnimationPlayer::default(), AnimationTransitions::new()))
            .id();
        (app, avatar)
    }

    fn play(app: &mut App, avatar: Entity, clip: usize, seconds: f32) {
        let mut query = app
            .world_mut()
            .query::<(&mut AnimationPlayer, &mut AnimationTransitions)>();
        let (mut player, mut transitions) = query.get_mut(app.world_mut(), avatar).unwrap();
        transitions.play(
            &mut player,
            AnimationNodeIndex::new(clip),
            Duration::from_secs_f32(seconds),
        );
    }

    fn step(app: &mut App, seconds: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
    }

    /// Each playing clip's share of the pose. Asserts that the weights sum to 1, because the
    /// upper-body overlays rely on it.
    fn shares(app: &App, avatar: Entity) -> Vec<(usize, f32)> {
        let player = app.world().get::<AnimationPlayer>(avatar).unwrap();
        let total: f32 = player.playing_animations().map(|(_, a)| a.weight()).sum();
        assert!((total - 1.0).abs() < 1e-5, "weights sum to {total}");
        let mut shares: Vec<_> = player
            .playing_animations()
            .map(|(clip, a)| (clip.index(), a.weight() / total))
            .collect();
        shares.sort_by_key(|(clip, _)| *clip);
        shares
    }

    #[track_caller]
    fn assert_shares(app: &App, avatar: Entity, expected: &[(usize, f32)]) {
        let shares = shares(app, avatar);
        let matches = shares.len() == expected.len()
            && shares
                .iter()
                .zip(expected)
                .all(|((clip, share), (want_clip, want))| {
                    clip == want_clip && (share - want).abs() < 1e-5
                });
        assert!(matches, "shares {shares:?}, expected {expected:?}");
    }

    #[test]
    fn a_transition_hands_the_pose_over_linearly() {
        let (mut app, avatar) = crossfade();
        play(&mut app, avatar, IDLE, 0.2);
        step(&mut app, FRAME);
        assert_shares(&app, avatar, &[(IDLE, 1.0)]);

        play(&mut app, avatar, WALK, FADE);
        for frame in 1..8 {
            step(&mut app, FRAME);
            let walk = frame as f32 * FRAME / FADE;
            assert_shares(&app, avatar, &[(IDLE, 1.0 - walk), (WALK, walk)]);
        }
        // the outgoing clip stops when the transition ends
        step(&mut app, FRAME);
        assert_shares(&app, avatar, &[(WALK, 1.0)]);
    }

    #[test]
    fn a_zero_transition_cuts() {
        let (mut app, avatar) = crossfade();
        play(&mut app, avatar, IDLE, 0.2);
        step(&mut app, FRAME);
        play(&mut app, avatar, WALK, 0.0);
        step(&mut app, FRAME);
        assert_shares(&app, avatar, &[(WALK, 1.0)]);
    }

    #[test]
    fn a_transition_started_mid_way_fades_in_over_the_running_one() {
        let (mut app, avatar) = crossfade();
        play(&mut app, avatar, IDLE, 0.2);
        step(&mut app, FRAME);
        play(&mut app, avatar, WALK, FADE);
        for _ in 0..4 {
            step(&mut app, FRAME);
        }
        assert_shares(&app, avatar, &[(IDLE, 0.5), (WALK, 0.5)]);

        // the frame the jump starts, nothing has moved yet
        play(&mut app, avatar, JUMP, FADE / 2.0);
        step(&mut app, 0.0);
        assert_shares(&app, avatar, &[(IDLE, 0.5), (WALK, 0.5), (JUMP, 0.0)]);

        // the jump rises linearly over its own duration, and idle to walk carries on under it
        for frame in 1..4 {
            step(&mut app, FRAME);
            let jump = frame as f32 * FRAME / (FADE / 2.0);
            let walk = (4 + frame) as f32 * FRAME / FADE;
            assert_shares(
                &app,
                avatar,
                &[
                    (IDLE, (1.0 - jump) * (1.0 - walk)),
                    (WALK, (1.0 - jump) * walk),
                    (JUMP, jump),
                ],
            );
        }
        step(&mut app, FRAME);
        assert_shares(&app, avatar, &[(JUMP, 1.0)]);
    }

    #[test]
    fn returning_to_a_clip_fading_out_resumes_from_its_share() {
        let (mut app, avatar) = crossfade();
        play(&mut app, avatar, IDLE, 0.2);
        step(&mut app, FRAME);
        play(&mut app, avatar, WALK, FADE);
        for _ in 0..4 {
            step(&mut app, FRAME);
        }

        play(&mut app, avatar, IDLE, FADE);
        step(&mut app, 0.0);
        assert_shares(&app, avatar, &[(IDLE, 0.5), (WALK, 0.5)]);
        for frame in 1..4 {
            step(&mut app, FRAME);
            let idle = 0.5 + frame as f32 * FRAME / FADE;
            assert_shares(&app, avatar, &[(IDLE, idle), (WALK, 1.0 - idle)]);
        }
        step(&mut app, FRAME);
        assert_shares(&app, avatar, &[(IDLE, 1.0)]);
    }
}

#[cfg(all(test, feature = "explorer"))]
mod stop_tests {
    use super::*;

    fn one_shot(duration_ms: u32) -> EmotePlayback {
        EmotePlayback {
            duration_ms: Some(duration_ms),
            ..Default::default()
        }
    }

    #[test]
    fn a_one_shot_pulse_can_time_ends_without_a_stop() {
        assert!(!ends_with_stop(&one_shot(2_000)));
        assert!(!ends_with_stop(&one_shot(
            comms::PULSE_MAX_EMOTE_DURATION_MS
        )));
    }

    #[test]
    fn a_loop_or_a_one_shot_too_long_for_pulse_ends_with_a_stop() {
        assert!(ends_with_stop(&EmotePlayback {
            repeat: true,
            ..one_shot(2_000)
        }));
        assert!(ends_with_stop(&one_shot(
            comms::PULSE_MAX_EMOTE_DURATION_MS + 1
        )));
    }
}

#[cfg(all(test, feature = "explorer"))]
mod local_file_paths_tests {
    use std::time::Duration;

    use bevy::{
        asset::io::memory::{Dir, MemoryAssetReader},
        time::TimeUpdateStrategy,
    };
    use common::{
        rpc::{RpcStreamReceiver, RpcStreamSender},
        structs::{
            CurrentRealm, PermissionType, PermissionUsed, PermissionValue, PrimaryPlayerRes,
        },
    };
    use comms::{NetworkMessage, TransportType};
    use dcl_component::{
        proto_components::sdk::components::{EmoteState, PbAvatarEmoteCommand},
        DclReader, FromDclReader, SceneComponentId, SceneEntityId,
    };
    use ipfs::{IpfsIo, IpfsResource};
    use scene_runner::{
        initialize_scene::{LiveScenes, PortableScenes, PortableSource, ScenePointers},
        permissions::PermissionManager,
        renderer_context::RendererSceneContext,
    };
    use tokio::sync::mpsc;

    use super::*;

    /// A scene served by a local dev server: its hash holds its path on this machine.
    const LOCAL_SCENE: &str = "b64-L2hvbWUvZGV2L3NjZW5lLW1hY2hpbmU=";
    const WAVE: &str = "urn:decentraland:off-chain:base-emotes:wave";

    /// The local scene's looping emote.
    fn local_emote() -> String {
        format!("urn:decentraland:off-chain:scene-emote:{LOCAL_SCENE}-b64-d2F2ZQ==-true")
    }

    /// Another looping emote of the local scene.
    fn other_local_emote() -> String {
        format!("urn:decentraland:off-chain:scene-emote:{LOCAL_SCENE}-b64-anVtcA==-true")
    }

    /// The emote broadcast for a player, with the local scene live, `rule` stored for it, a Pulse
    /// transport and a scene subscribed to the player's expressions.
    struct Harness {
        app: App,
        player: Entity,
        wire: mpsc::Receiver<NetworkMessage>,
        expressions: RpcStreamReceiver<String>,
    }

    /// Adds a live portable to `app`.
    fn add_portable(app: &mut App, hash: &str) -> Entity {
        let scene = app.world_mut().spawn_empty().id();
        let context = RendererSceneContext::new(
            dcl_types::SceneId(scene),
            hash.to_owned(),
            String::new(),
            true,
            0,
            String::new(),
            IVec2::ZERO,
            default(),
            Vec::new(),
            default(),
            Vec::new(),
            scene,
            0.0,
            false,
            "",
            false,
            false,
        );
        app.world_mut().entity_mut(scene).insert(context);
        app.world_mut()
            .resource_mut::<LiveScenes>()
            .scenes
            .insert(hash.to_owned(), scene);
        app.world_mut().resource_mut::<PortableScenes>().insert(
            hash.to_owned(),
            PortableSource::new(hash.to_owned(), None, None, false),
        );
        scene
    }

    fn harness(rule: Option<PermissionValue>) -> Harness {
        let mut config = AppConfig::default();
        if let Some(rule) = rule {
            config.scene_permissions.insert(
                LOCAL_SCENE.to_owned(),
                [(PermissionType::SendLocalFilePaths, rule)].into(),
            );
        }
        let ipfs = IpfsIo::new(
            false,
            Box::new(MemoryAssetReader {
                root: Dir::default(),
            }),
            None,
            Default::default(),
            1,
            tokio::sync::mpsc::unbounded_channel().0,
        );
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .insert_resource(IpfsResource {
                inner: std::sync::Arc::new(ipfs),
            })
            .init_resource::<collectibles::Collectibles<Emote>>()
            .init_asset::<collectibles::Collectible<Emote>>()
            .init_asset::<collectibles::CollectibleData<Emote>>()
            .insert_resource(config)
            .init_resource::<CurrentRealm>()
            .init_resource::<ScenePointers>()
            .init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .init_resource::<PermissionManager>()
            .add_event::<PermissionUsed>()
            .add_event::<RpcCallEvent>()
            .add_systems(Update, broadcast_emote.before(SceneSets::RestrictedActions));

        add_portable(&mut app, LOCAL_SCENE);

        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                ActiveEmote::default(),
                MaskedEmote::default(),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(PrimaryPlayerRes(player));

        let (sender, wire) = mpsc::channel(64);
        app.world_mut().spawn(Transport {
            transport_type: TransportType::Pulse,
            sender,
            control: None,
            context: Entity::PLACEHOLDER,
        });
        let (subscriber, expressions) = RpcStreamSender::channel();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Engine,
            call: RpcCall::SubscribePlayerExpression { sender: subscriber },
        });
        Harness {
            app,
            player,
            wire,
            expressions,
        }
    }

    impl Harness {
        /// Plays `urn` as a looping triggered emote, or nothing, for a frame.
        fn play(&mut self, urn: Option<&str>) {
            self.play_as(urn, true, 2_000);
        }

        /// Plays `urn` as a one-shot of `duration_ms` for a frame.
        fn play_once(&mut self, urn: &str, duration_ms: u32) {
            self.play_as(Some(urn), false, duration_ms);
        }

        fn play_as(&mut self, urn: Option<&str>, repeat: bool, duration_ms: u32) {
            let mut active = self
                .app
                .world_mut()
                .get_mut::<ActiveEmote>(self.player)
                .unwrap();
            match urn {
                Some(urn) => {
                    active.source = ActiveEmoteSource::TriggeredEmote;
                    active.playback = EmotePlayback {
                        urn: EmoteUrn::new(urn).unwrap(),
                        repeat,
                        duration_ms: Some(duration_ms),
                        ..default()
                    };
                }
                None => active.source = ActiveEmoteSource::VelocitySelected,
            }
            self.app.update();
        }

        /// How many emote messages went out since the last call, and the emotes the subscribed
        /// scene was told of: every start goes out through `announce_start`, which tells it.
        fn sent(&mut self) -> (usize, Vec<String>) {
            let messages = std::iter::from_fn(|| self.wire.try_recv().ok()).count();
            let told = std::iter::from_fn(|| self.expressions.try_recv().ok())
                .map(|event| {
                    let event: serde_json::Value = serde_json::from_str(&event).unwrap();
                    event["expressionId"].as_str().unwrap().to_owned()
                })
                .collect();
            (messages, told)
        }

        /// The local scene emote the player is marked as playing, for `emote_report`: its urn,
        /// and whether its start went out.
        fn marked(&self) -> Option<(String, bool)> {
            self.app
                .world()
                .get::<LocalSceneEmote>(self.player)
                .map(|local_emote| (local_emote.urn.clone(), local_emote.sent))
        }

        /// Raises what playback reports of the player's emote, for the next frame.
        fn report(&mut self, event: EmoteLifecycle) {
            self.app.world_mut().send_event(EmoteLifecycleEvent {
                avatar: self.player,
                event,
                source: EmoteLifecycleSource::Playback,
            });
        }

        /// The states `scene` was told of the player's emotes, in order.
        fn heard(&self, scene: Entity) -> Vec<EmoteState> {
            let scene = self.app.world().get::<RendererSceneContext>(scene).unwrap();
            let Some(told) = scene
                .crdt_store
                .go
                .get(&SceneComponentId::AVATAR_EMOTE_COMMAND)
                .and_then(|told| told.0.get(&SceneEntityId::PLAYER))
            else {
                return Vec::new();
            };
            told.iter()
                .map(|entry| {
                    PbAvatarEmoteCommand::from_reader(&mut DclReader::new(&entry.data))
                        .unwrap()
                        .state()
                })
                .collect()
        }

        /// Answers the open `SendLocalFilePaths` prompt.
        fn answer(&mut self, allow: bool) {
            let mut manager = self.app.world_mut().resource_mut::<PermissionManager>();
            let request = manager.pending.pop_front().expect("a prompt");
            assert_eq!(request.ty, PermissionType::SendLocalFilePaths);
            request.sender.send(allow);
        }
    }

    /// a stored allow sends the local scene's emote at once, and its stop
    #[test]
    fn a_local_dev_servers_emote_goes_out_when_a_rule_allows_it() {
        let mut harness = harness(Some(PermissionValue::Allow));
        harness.play(Some(&local_emote()));
        assert_eq!(harness.sent(), (1, vec![local_emote()]));
        harness.play(None);
        assert_eq!(harness.sent(), (1, vec![]));
    }

    /// the emote of the local realm's own scene goes out with no question: the realm's players have
    /// that scene from the same server
    #[test]
    fn the_local_realms_own_emote_goes_out_unasked() {
        let mut harness = harness(None);
        let scene = harness.app.world().resource::<LiveScenes>().scenes[LOCAL_SCENE];
        harness
            .app
            .world_mut()
            .get_mut::<RendererSceneContext>(scene)
            .unwrap()
            .is_portable = false;
        harness.play(Some(&local_emote()));
        assert_eq!(harness.sent(), (1, vec![local_emote()]));
        assert_eq!(harness.marked(), Some((local_emote(), true)));
        let manager = harness.app.world().resource::<PermissionManager>();
        assert!(manager.pending.is_empty());
    }

    /// what `emote_report` tells the emote's own scene and another one as it plays and runs out:
    /// both hear it start and finish when it went out, the other one nothing when it was refused
    #[test]
    fn other_scenes_hear_a_local_emote_finish_only_if_its_start_went_out() {
        let played = [EmoteState::EsStarted, EmoteState::EsFinished];
        for (rule, other_hears) in [
            (PermissionValue::Allow, played.as_slice()),
            (PermissionValue::Deny, &[]),
        ] {
            let mut harness = harness(Some(rule));
            let own = harness.app.world().resource::<LiveScenes>().scenes[LOCAL_SCENE];
            let other = add_portable(&mut harness.app, "bafyother");
            harness
                .app
                .init_resource::<comms::global_crdt::CrdtContexts>()
                .add_plugins(crate::emote_report::EmoteReportPlugin);

            harness.report(EmoteLifecycle::Started {
                urn: local_emote(),
                r#loop: true,
                mask: EmoteMask::FullBody,
            });
            harness.play(Some(&local_emote()));
            harness.play(Some(&local_emote()));
            harness.report(EmoteLifecycle::Finished);
            harness.play(None);
            harness.play(None);
            assert_eq!(harness.heard(own), played, "{rule:?}");
            assert_eq!(harness.heard(other), other_hears, "{rule:?}");
        }
    }

    /// a refused start does not go out, and nor does its stop; the loop it replaced is stopped
    #[test]
    fn a_refused_start_stops_the_emote_it_replaced_and_sends_nothing_of_its_own() {
        let mut harness = harness(Some(PermissionValue::Deny));
        harness.play(Some(WAVE));
        assert_eq!(harness.sent(), (1, vec![WAVE.to_owned()]));
        harness.play(Some(&local_emote()));
        assert_eq!(harness.sent(), (1, vec![]));
        assert_eq!(harness.marked(), Some((local_emote(), false)));
        harness.play(None);
        assert_eq!(harness.sent(), (0, vec![]));
        assert_eq!(harness.marked(), None);
    }

    /// a one-shot the player replaces with a held start is stopped too, though its own end needs no
    /// stop: nothing else ends it for other players before its time
    #[test]
    fn a_held_start_stops_the_one_shot_it_replaced() {
        let mut harness = harness(None);
        harness.play_once(WAVE, 2_000);
        assert_eq!(harness.sent(), (1, vec![WAVE.to_owned()]));
        harness.play(Some(&local_emote()));
        assert_eq!(harness.sent(), (1, vec![]));
    }

    /// a one-shot allowed partway through goes out, and needs no stop; one allowed with none of it
    /// left does not go out
    #[test]
    fn a_one_shot_goes_out_late_only_with_some_of_it_left() {
        for (duration_ms, out) in [(2_000, true), (50, false)] {
            let mut harness = harness(None);
            harness
                .app
                .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                    100,
                )));
            harness.play_once(&local_emote(), duration_ms);
            assert_eq!(harness.sent(), (0, vec![]));
            harness.answer(true);
            harness.play_once(&local_emote(), duration_ms);
            let expected = if out {
                (1, vec![local_emote()])
            } else {
                (0, vec![])
            };
            assert_eq!(harness.sent(), expected, "{duration_ms} ms");
            assert_eq!(harness.marked(), Some((local_emote(), out)));
            harness.play(None);
            assert_eq!(harness.sent(), (0, vec![]), "{duration_ms} ms");
        }
    }

    /// a start waits for the player's answer, and goes out on a yes while its emote plays; the
    /// player is marked for `emote_report` with whether it went out while it plays
    #[test]
    fn a_start_goes_out_when_the_player_allows_it_while_it_plays() {
        let mut harness = harness(None);
        harness.play(Some(&local_emote()));
        assert_eq!(harness.sent(), (0, vec![]));
        assert_eq!(harness.marked(), Some((local_emote(), false)));
        harness.answer(true);
        harness.play(Some(&local_emote()));
        assert_eq!(harness.sent(), (1, vec![local_emote()]));
        assert_eq!(harness.marked(), Some((local_emote(), true)));
        harness.play(None);
        assert_eq!(harness.sent(), (1, vec![]));
        assert_eq!(harness.marked(), None);
    }

    /// a yes that lands as the emote ends sends nothing: no start with no stop after it
    #[test]
    fn a_yes_for_an_emote_that_has_ended_sends_nothing() {
        let mut harness = harness(None);
        harness.play(Some(&local_emote()));
        harness.answer(true);
        harness.play(None);
        harness.play(None);
        assert_eq!(harness.sent(), (0, vec![]));
    }

    /// a yes for a start the player has since replaced with another local emote sends nothing;
    /// the start that replaced it goes out on its own yes
    #[test]
    fn a_yes_for_a_replaced_local_emote_sends_nothing() {
        let mut harness = harness(None);
        harness.play(Some(&local_emote()));
        harness.play(Some(&other_local_emote()));
        harness.answer(true);
        harness.play(Some(&other_local_emote()));
        assert_eq!(harness.sent(), (0, vec![]));
        assert_eq!(harness.marked(), Some((other_local_emote(), false)));

        harness.answer(true);
        harness.play(Some(&other_local_emote()));
        assert_eq!(harness.sent(), (1, vec![other_local_emote()]));
    }

    /// the question for a start is withdrawn when its scene goes, closing its prompt
    #[test]
    fn a_question_is_withdrawn_when_its_scene_goes() {
        let mut harness = harness(None);
        harness.play(Some(&local_emote()));
        let withdrawn = |harness: &Harness| {
            let manager = harness.app.world().resource::<PermissionManager>();
            let [request] = manager.pending.iter().collect::<Vec<_>>()[..] else {
                panic!("one question");
            };
            request.sender.is_cancelled()
        };
        assert!(!withdrawn(&harness), "open while the scene is there");

        let scene = harness.app.world().resource::<LiveScenes>().scenes[LOCAL_SCENE];
        harness.app.world_mut().despawn(scene);
        harness.play(Some(&local_emote()));
        assert!(withdrawn(&harness));
        assert_eq!(harness.sent(), (0, vec![]));
    }
}

#[cfg(all(test, feature = "explorer"))]
mod scene_sound_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use bevy::asset::{
        io::memory::{Dir, MemoryAssetReader},
        LoadState,
    };
    use bevy::platform::time::Instant;
    use common::structs::SceneDrivenAnimationRequest;
    use ipfs::{IpfsIo, IpfsResource};

    use super::*;

    type Clip = AssetId<bevy_kira_audio::AudioSource>;

    const SCENE: &str = "bafymovementscene";
    const STEP: &str = "bafystep";

    /// Bounds a wait for a load against the in-memory reader, which settles within a few frames;
    /// generous so a slow runner does not fail the test.
    const LOAD_SETTLE_DEADLINE: Duration = Duration::from_secs(60);

    fn app_playing_scene_sounds() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<bevy_kira_audio::AudioSource>()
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
            .add_systems(Update, play_scene_driven_sounds);
        app
    }

    /// The scene's `AssetLoad` holds the step sound: the entity of that hold and its clip.
    fn preload_step(app: &mut App) -> (Entity, Clip) {
        let handle = app
            .world()
            .resource::<Assets<bevy_kira_audio::AudioSource>>()
            .reserve_handle();
        let clip = handle.id();
        let preloaded = app
            .world_mut()
            .spawn(PreloadedAudio {
                scene_hash: SCENE.to_owned(),
                content_hash: STEP.to_owned(),
                handle,
            })
            .id();
        (preloaded, clip)
    }

    /// The avatar's scene animation lists `sounds` this frame.
    fn list_sounds(app: &mut App, avatar: Entity, sounds: &[&str]) {
        app.world_mut().entity_mut(avatar).insert(SceneDrivenAnim {
            active: Some(SceneDrivenAnimationRequest {
                scene_hash: SCENE.to_owned(),
                sounds: sounds.iter().map(|s| (*s).to_owned()).collect(),
                ..Default::default()
            }),
        });
        app.update();
    }

    /// The avatar plays the step: the clip of the one emitter playing it.
    fn play_step(app: &mut App, avatar: Entity) -> Clip {
        list_sounds(app, avatar, &[]);
        list_sounds(app, avatar, &[STEP]);
        let [(_, clip)] = emitters(app)[..] else {
            panic!("one emitter plays the step");
        };
        clip
    }

    /// The one-shot emitters playing, by entity and clip.
    fn emitters(app: &mut App) -> Vec<(Entity, Clip)> {
        let mut query = app.world_mut().query::<(Entity, &AudioEmitter)>();
        query
            .iter(app.world())
            .map(|(entity, emitter)| (entity, emitter.handle.id()))
            .collect()
    }

    fn load_state(app: &App, clip: Clip) -> Option<LoadState> {
        app.world().resource::<AssetServer>().get_load_state(clip)
    }

    /// The step's clip is still loaded (or loading) under the path a play loads it by.
    fn step_held(app: &App) -> bool {
        app.world()
            .resource::<AssetServer>()
            .get_handle::<bevy_kira_audio::AudioSource>(IpfsAssetServer::scene_content_hash_path::<
                bevy_kira_audio::AudioSource,
            >(SCENE, STEP))
            .is_some()
    }

    /// The sounds playing end: the test despawns their one-shot emitters, as the audio backend
    /// does once a loaded clip ends. Each clip's load settles first (a play's load fails here:
    /// the test serves no files), so no load task holds it.
    fn end_sounds(app: &mut App) {
        let deadline = Instant::now() + LOAD_SETTLE_DEADLINE;
        while emitters(app).iter().any(|(_, clip)| {
            matches!(
                load_state(app, *clip),
                Some(LoadState::NotLoaded | LoadState::Loading)
            )
        }) {
            assert!(Instant::now() < deadline, "the clip's load never settled");
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        }
        for (emitter, _) in emitters(app) {
            app.world_mut().entity_mut(emitter).despawn();
        }
        app.update();
    }

    #[test]
    fn a_second_play_of_a_preloaded_movement_sound_reuses_the_preloaded_clip() {
        let mut app = app_playing_scene_sounds();
        let (_, preloaded) = preload_step(&mut app);
        let avatar = app.world_mut().spawn_empty().id();
        // another avatar playing the same scene, as a remote player's does
        let other = app.world_mut().spawn_empty().id();

        assert_eq!(play_step(&mut app, avatar), preloaded);
        end_sounds(&mut app);
        assert_eq!(
            play_step(&mut app, other),
            preloaded,
            "the second step plays the preloaded clip"
        );
        assert!(!step_held(&app), "no play loads the step by itself");
    }

    #[test]
    fn a_movement_sound_the_scene_did_not_preload_goes_when_it_ends() {
        let mut app = app_playing_scene_sounds();
        let remote = app.world_mut().spawn_empty().id();

        play_step(&mut app, remote);
        assert!(step_held(&app), "the playing step's clip is loaded");
        end_sounds(&mut app);
        // the remote avatar keeps playing the scene's animation
        list_sounds(&mut app, remote, &[]);
        assert!(
            !step_held(&app),
            "a sound named over the network is held only by its emitter"
        );
    }

    #[test]
    fn a_movement_sound_whose_load_failed_loads_again_on_its_next_play() {
        let mut app = app_playing_scene_sounds();
        let avatar = app.world_mut().spawn_empty().id();

        let first = play_step(&mut app, avatar);
        end_sounds(&mut app);
        assert!(
            matches!(load_state(&app, first), None | Some(LoadState::Failed(_))),
            "the first play's load failed"
        );
        let second = play_step(&mut app, avatar);
        let state = load_state(&app, second);
        assert!(
            matches!(state, Some(LoadState::Loading)),
            "the next play loads the clip again: {state:?}"
        );
    }

    #[test]
    fn a_movement_sound_whose_preload_failed_loads_on_its_next_play() {
        let mut app = app_playing_scene_sounds();
        let (preload, preloaded) = preload_step(&mut app);
        let avatar = app.world_mut().spawn_empty().id();

        assert_eq!(play_step(&mut app, avatar), preloaded);
        end_sounds(&mut app);
        // the preload failed: its `AssetLoad` drops the `PreloadedAudio`
        app.world_mut().entity_mut(preload).despawn();
        let second = play_step(&mut app, avatar);
        assert_ne!(second, preloaded, "the failed preload's clip is not played");
        let state = load_state(&app, second);
        assert!(
            matches!(state, Some(LoadState::Loading)),
            "the next play loads the clip: {state:?}"
        );
    }
}

/// How long a non-idle movement animation holds a requested full-body emote, through `animate`
/// with a movement animation set as the movement scene sets it, in frames of `FRAME` seconds.
#[cfg(test)]
mod emote_hold_tests {
    use super::*;
    use bevy::ecs::event::EventCursor;
    use common::structs::SceneDrivenAnimationRequest;

    const FRAME: f64 = 0.02;
    const WAVE: &str = "wave";
    const CLAP: &str = "clap";

    /// The movement scene's animation: a jump, a landing or a move are not idle.
    fn movement(idle: bool) -> SceneDrivenAnim {
        SceneDrivenAnim {
            active: Some(SceneDrivenAnimationRequest {
                urn: "run".to_owned(),
                r#loop: true,
                speed: 1.0,
                idle,
                ..Default::default()
            }),
        }
    }

    struct Harness {
        app: App,
        avatar: Entity,
        timestamp: i64,
        lifecycle: EventCursor<EmoteLifecycleEvent>,
        /// The urns of every `EmoteLifecycle::Started` the avatar reported.
        started: Vec<String>,
    }

    impl Harness {
        /// The local player, or a remote one, under a non-idle movement animation.
        fn new(local: bool) -> Self {
            let mut app = App::new();
            app.init_resource::<Time>()
                .add_event::<EmoteLifecycleEvent>()
                .add_systems(Update, animate);
            let mut avatar = app.world_mut().spawn((
                AvatarDynamicState::default(),
                GlobalTransform::default(),
                movement(false),
            ));
            if local {
                avatar.insert(PrimaryUser::default());
            } else {
                avatar.insert(ForeignAvatar);
            }
            let avatar = avatar.id();
            let mut harness = Self {
                app,
                avatar,
                timestamp: 0,
                lifecycle: EventCursor::default(),
                started: Vec::new(),
            };
            harness.run_for(2.0 * FRAME);
            assert_eq!(harness.playing(), None);
            harness
        }

        fn run_for(&mut self, secs: f64) {
            assert!(secs.is_finite() && secs > 0.0 && secs <= 10.0, "{secs} s");
            for _ in 0..(secs / FRAME).round() as usize {
                self.app
                    .world_mut()
                    .resource_mut::<Time>()
                    .advance_by(Duration::from_secs_f64(FRAME));
                self.app.update();
                let events = self.app.world().resource::<Events<EmoteLifecycleEvent>>();
                for event in self.lifecycle.read(events) {
                    if let EmoteLifecycle::Started { urn, .. } = &event.event {
                        self.started.push(urn.clone());
                    }
                }
            }
        }

        fn request(&mut self, urn: &str) -> EmoteCommand {
            self.timestamp += 1;
            let command = EmoteCommand {
                urn: urn.to_owned(),
                timestamp: self.timestamp,
                r#loop: true,
                mask: EmoteMask::FullBody,
            };
            self.app
                .world_mut()
                .entity_mut(self.avatar)
                .insert(command.clone());
            command
        }

        /// The command `animate` last took, or ended unplayed.
        fn last_command(&self) -> Option<&EmoteCommand> {
            Some(&self.app.world().get::<LastEmoteCommand>(self.avatar)?.0)
        }

        /// The request ended unplayed: recorded as taken, never started, and not started once the
        /// movement animation is idle.
        fn assert_ended_unplayed(&mut self, request: &EmoteCommand) {
            assert_eq!(self.last_command(), Some(request));
            assert_eq!(self.started, Vec::<String>::new());
            assert_eq!(self.stand_still(), None);
            assert_eq!(self.started, Vec::<String>::new());
        }

        fn idle(&mut self, idle: bool) {
            self.app
                .world_mut()
                .entity_mut(self.avatar)
                .insert(movement(idle));
        }

        /// The triggered emote the avatar plays.
        fn playing(&self) -> Option<String> {
            let active = self.app.world().get::<ActiveEmote>(self.avatar)?;
            (active.source == ActiveEmoteSource::TriggeredEmote).then(|| active.urn.to_string())
        }

        /// Lets the movement animation go idle and runs a second: `animate` takes a request on the
        /// frame after the one that sets the idle animation.
        fn stand_still(&mut self) -> Option<String> {
            self.idle(true);
            self.run_for(2.0 * FRAME);
            let started = self.playing();
            self.run_for(1.0);
            assert_eq!(self.playing(), started, "nothing starts later");
            started
        }
    }

    fn wave() -> Option<String> {
        Some(EmoteUrn::new(WAVE).unwrap().to_string())
    }

    fn clap() -> Option<String> {
        Some(EmoteUrn::new(CLAP).unwrap().to_string())
    }

    /// A request held 1.6 s, past the 1.5 s limit, ends unplayed.
    #[test]
    fn a_request_held_past_the_limit_ends_unplayed() {
        let mut harness = Harness::new(true);
        let request = harness.request(WAVE);
        harness.run_for(1.6);
        harness.assert_ended_unplayed(&request);
    }

    /// A request held 1.4 s, within the limit, plays once the animation is idle.
    #[test]
    fn a_request_taken_within_the_limit_plays() {
        let mut harness = Harness::new(true);
        harness.request(WAVE);
        harness.run_for(1.4);
        assert_eq!(harness.stand_still(), wave());
        assert_eq!(harness.started, vec![wave().unwrap()]);
    }

    /// The movement scene keeps its animation non-idle from a jump's take-off until the landing
    /// has blended into locomotion: 0.95 s for a jump key released on its first frame, 1.07 s for
    /// one held 0.1 s, 1.37 s for one held to the full height. A request at the take-off plays
    /// after the landing.
    #[test]
    fn a_request_at_a_jumps_take_off_plays_after_the_landing() {
        for jump in [0.95, 1.07, 1.37] {
            let mut harness = Harness::new(true);
            harness.request(WAVE);
            harness.run_for(jump);
            assert_eq!(harness.stand_still(), wave(), "{jump} s");
        }
    }

    /// A new request starts its own hold: one replacing a request held 1 s plays 1 s later, past
    /// the first request's limit.
    #[test]
    fn a_new_request_is_held_for_its_own_limit() {
        let mut harness = Harness::new(true);
        harness.request(WAVE);
        harness.run_for(1.0);
        harness.request(CLAP);
        harness.run_for(1.0);
        assert_eq!(harness.stand_still(), clap());
        assert_eq!(harness.started, vec![clap().unwrap()]);
    }

    /// A stop (`stopEmote`, an empty urn) while a request is held ends it: past the request's
    /// limit, the stop is still the last command and nothing started.
    #[test]
    fn a_stop_ends_a_held_request() {
        let mut harness = Harness::new(true);
        harness.request(WAVE);
        harness.run_for(0.5);
        let stop = harness.request("");
        harness.run_for(1.2);
        harness.assert_ended_unplayed(&stop);
    }

    /// The same emote requested again (a new timestamp) is a new request, held for its own limit:
    /// past the first request's limit nothing ended, and past its own the second request ended
    /// unplayed.
    #[test]
    fn the_same_emote_requested_again_is_held_for_its_own_limit() {
        let mut harness = Harness::new(true);
        let first = harness.request(WAVE);
        harness.run_for(1.0);
        let second = harness.request(WAVE);
        harness.run_for(0.6);
        assert_ne!(harness.last_command(), Some(&first));
        harness.run_for(1.0);
        harness.assert_ended_unplayed(&second);
    }

    /// A remote player's request is held with no limit.
    #[test]
    fn a_remote_players_request_waits_without_a_limit() {
        let mut harness = Harness::new(false);
        harness.request(WAVE);
        harness.run_for(4.5);
        assert_eq!(harness.stand_still(), wave());
    }
}

#[cfg(test)]
mod prop_tests {
    use scene_material::SceneBounds;

    use super::*;

    const PROP_EMOTE: &str = "urn:decentraland:matic:collections-v2:0xabc:0";

    /// An avatar with `bounds` playing an emote whose glb carries a prop: a lit mesh and an unlit
    /// one, each with the glb's own material. The avatar is the player's own when `primary`.
    /// Returns the app once the prop is set up, and the two meshes.
    fn played_prop(bounds: SceneBounds, primary: bool) -> (App, Entity, Entity) {
        let (mut app, _) = prop_app(bounds, primary);
        // the prop is spawned, then set up once its scene is in
        app.update();
        app.update();
        let (lit, unlit) = (named(&mut app, "Glider"), named(&mut app, "Trim"));
        (app, lit, unlit)
    }

    fn named(app: &mut App, name: &str) -> Entity {
        app.world_mut()
            .query::<(Entity, &Name)>()
            .iter(app.world())
            .find(|(_, n)| n.as_str() == name)
            .map(|(entity, _)| entity)
            .expect("the prop is spawned")
    }

    /// The app of `played_prop` before its first update, and the lit mesh's material.
    fn prop_app(bounds: SceneBounds, primary: bool) -> (App, AssetId<StandardMaterial>) {
        prop_app_with(bounds, primary, false, |_| ())
    }

    /// `prop_app`, the emote played on the upper body when `upper_body`, and `extend` run on the
    /// app before it is finished.
    fn prop_app_with(
        bounds: SceneBounds,
        primary: bool,
        upper_body: bool,
        extend: impl FnOnce(&mut App),
    ) -> (App, AssetId<StandardMaterial>) {
        use bevy::{
            asset::RenderAssetUsages,
            render::{mesh::PrimitiveTopology, view::VisibilityClass},
        };

        use crate::tests::{app_with_avatar_scenes_and, gltf_with_scene, register_test_emote_gltf};

        let mut app = app_with_avatar_scenes_and(extend);
        app.init_asset::<AnimationClip>()
            .init_asset::<bevy_kira_audio::AudioSource>()
            .init_resource::<SceneDrivenAnimationFeedback>()
            // the scene spawner fails an instance whose component types are not registered
            .register_type::<Mesh3d>()
            .register_type::<MeshMaterial3d<StandardMaterial>>()
            .register_type::<VisibilityClass>()
            .add_systems(Update, play_systems());
        let world = app.world_mut();

        let mesh = world.resource_mut::<Assets<Mesh>>().add(
            Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::MAIN_WORLD,
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32; 3]; 3]),
        );
        let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
        let lit = materials.add(StandardMaterial {
            base_color: Color::srgb(1.0, 0.0, 0.0),
            ..default()
        });
        let unlit = materials.add(StandardMaterial {
            unlit: true,
            ..default()
        });
        let mut scene = World::new();
        let root = scene
            .spawn((
                Name::new("Armature"),
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        let lit_id = lit.id();
        for (name, material) in [("Glider", lit), ("Trim", unlit)] {
            scene.spawn((
                Name::new(name),
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material),
                ChildOf(root),
            ));
        }
        let scene = world.resource_mut::<Assets<Scene>>().add(Scene::new(scene));
        let clip = world
            .resource_mut::<Assets<AnimationClip>>()
            .add(AnimationClip::default());
        let mut gltf = gltf_with_scene(Some(scene));
        gltf.meshes.push(Handle::default());
        gltf.named_animations.insert("Glide_Avatar".into(), clip);
        let gltf = world.resource_mut::<Assets<Gltf>>().add(gltf);
        register_test_emote_gltf(world, PROP_EMOTE, gltf);
        spawn_prop_avatar(world, bounds, primary, upper_body);
        (app, lit_id)
    }

    /// An avatar with `bounds` playing the prop emote, on the upper body when `upper_body`. It is
    /// the player's own when `primary`.
    fn spawn_prop_avatar(
        world: &mut World,
        bounds: SceneBounds,
        primary: bool,
        upper_body: bool,
    ) -> Entity {
        use crate::tests::{render_definition, TEST_BODY_SHAPE};

        let playback = EmotePlayback {
            urn: EmoteUrn::new(PROP_EMOTE).unwrap(),
            ..default()
        };
        // the avatar's own player and graph, so its body clip starts once the prop is set up
        let graph = world
            .resource_mut::<Assets<AnimationGraph>>()
            .add(AnimationGraph::new());
        let avatar = world
            .spawn((
                AnimationPlayer::default(),
                Clips::default(),
                AnimationGraphHandle(graph),
            ))
            .id();
        if upper_body {
            world.entity_mut(avatar).insert(MaskedEmote {
                request: Some(MaskedRequest {
                    playback,
                    active: true,
                }),
                ..default()
            });
        } else {
            world.entity_mut(avatar).insert(ActiveEmote {
                playback,
                ..default()
            });
        }
        world.entity_mut(avatar).insert(AvatarAnimPlayer(avatar));
        // the primary avatar's body skips the camera dither (`AvatarSelection::disable_dither`)
        let mut render = render_definition(true, primary);
        render.body_shape = TEST_BODY_SHAPE.to_owned();
        render.bounds = bounds;
        world.spawn((
            AvatarDefinition {
                render,
                emote: None,
            },
            ChildOf(avatar),
        ));
        avatar
    }

    fn prop_material(app: &App, mesh: Entity) -> &SceneMaterial {
        let world = app.world();
        assert!(
            world
                .get::<MeshMaterial3d<StandardMaterial>>(mesh)
                .is_none(),
            "the glb's material is replaced"
        );
        let handle = world
            .get::<MeshMaterial3d<SceneMaterial>>(mesh)
            .expect("a prop mesh is drawn with a scene material");
        world
            .resource::<Assets<SceneMaterial>>()
            .get(handle)
            .unwrap()
    }

    #[test]
    fn an_emote_prop_is_drawn_with_scene_materials_that_fade_with_the_avatar() {
        use bevy::pbr::NotShadowCaster;
        use scene_material::SCENE_DITHER_CAPSULE;

        let (app, lit, unlit) = played_prop(SceneBounds::unbounded(), false);

        let material = prop_material(&app, lit);
        assert_eq!(material.base.base_color, Color::srgb(1.0, 0.0, 0.0));
        let data = material.extension.data;
        assert_ne!(data.flags & SCENE_DITHER_CAPSULE, 0, "faded by the capsule");
        assert_eq!(data.base_opacity, AVATAR_DITHER_BASE_OPACITY);
        // no toon shading, outline or facial lighting, whatever the avatar's outline setting
        let world = app.world();
        assert_eq!(world.get::<MeshTag>(lit).map_or(0, |tag| tag.0), 0);
        assert!(world.get::<NotShadowCaster>(lit).is_none());

        // the glb's rule for scene models: an unlit material casts no shadow
        assert!(prop_material(&app, unlit).base.unlit);
        assert!(world.get::<NotShadowCaster>(unlit).is_some());
    }

    #[test]
    fn a_skinned_prop_mesh_is_culled_by_its_joints() {
        use bevy::{
            ecs::system::RunSystemOnce,
            render::mesh::{
                skinning::{entity_aabb_from_skinned_mesh_bounds, SkinnedMeshInverseBindposes},
                VertexAttributeValues,
            },
        };

        let (mut app, _) = prop_app(SceneBounds::unbounded(), false);
        app.register_type::<SkinnedMesh>()
            .init_asset::<SkinnedMeshInverseBindposes>();
        let world = app.world_mut();
        // transforms propagate to the prop only under an avatar that has one
        let avatar = world
            .query_filtered::<Entity, With<AvatarAnimPlayer>>()
            .single(world)
            .expect("the fixture has one avatar");
        world.entity_mut(avatar).insert(Transform::default());
        for (_, mesh) in world.resource_mut::<Assets<Mesh>>().iter_mut() {
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_POSITION,
                vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            );
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
            );
            mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0, 0.0, 0.0, 0.0]; 3]);
        }
        let inverse_bindposes = world
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(vec![Mat4::IDENTITY]);
        for (_, scene) in world.resource_mut::<Assets<Scene>>().iter_mut() {
            let scene = &mut scene.world;
            let mut names = scene.query::<(Entity, &Name)>();
            let find = |scene: &World, names: &mut QueryState<(Entity, &Name)>, name: &str| {
                names
                    .iter(scene)
                    .find(|(_, n)| n.as_str() == name)
                    .map(|(entity, _)| entity)
                    .expect("the fixture names it")
            };
            let armature = find(scene, &mut names, "Armature");
            let glider = find(scene, &mut names, "Glider");
            let joint = scene
                .spawn((Name::new("Joint"), Transform::default(), ChildOf(armature)))
                .id();
            scene.entity_mut(glider).insert(SkinnedMesh {
                inverse_bindposes: inverse_bindposes.clone(),
                joints: vec![joint],
            });
        }
        app.update();
        app.update();

        let (skinned, unskinned) = (named(&mut app, "Glider"), named(&mut app, "Trim"));
        let joint = named(&mut app, "Joint");
        let world = app.world_mut();
        assert!(world.get::<DynamicSkinnedMeshBounds>(skinned).is_some());
        assert!(world.get::<DynamicSkinnedMeshBounds>(unskinned).is_none());

        world
            .entity_mut(joint)
            .insert(Transform::from_xyz(0.0, 5.0, 0.0));
        app.update();
        let aabb = app
            .world_mut()
            .run_system_once(
                move |meshes: Query<(&Mesh3d, &SkinnedMesh, &GlobalTransform)>,
                      joints: Query<&GlobalTransform>,
                      mesh_assets: Res<Assets<Mesh>>,
                      inverse_bindposes: Res<Assets<SkinnedMeshInverseBindposes>>| {
                    let (mesh, skin, transform) = meshes.get(skinned).unwrap();
                    entity_aabb_from_skinned_mesh_bounds(
                        &joints,
                        mesh_assets.get(mesh).unwrap(),
                        skin,
                        inverse_bindposes.get(&skin.inverse_bindposes).unwrap(),
                        Some(transform),
                    )
                    .unwrap()
                },
            )
            .unwrap();
        assert!(Vec3::from(aabb.min).abs_diff_eq(Vec3::new(0.0, 5.0, 0.0), 1e-4));
        assert!(Vec3::from(aabb.max).abs_diff_eq(Vec3::new(1.0, 6.0, 0.0), 1e-4));
    }

    #[test]
    fn the_players_own_emote_prop_is_not_faded_as_its_body_is_not() {
        let (app, lit, unlit) = played_prop(SceneBounds::unbounded(), true);

        // the body's camera dither switch, and none of its style
        for mesh in [lit, unlit] {
            prop_material(&app, mesh);
            assert_eq!(
                app.world().get::<MeshTag>(mesh).map(|tag| tag.0),
                Some(SCENE_MATERIAL_NO_DITHERING_MESH_TAG)
            );
        }
    }

    /// whether `mesh` is drawn: neither it nor an ancestor is hidden
    fn drawn(app: &App, mesh: Entity) -> bool {
        let world = app.world();
        std::iter::successors(Some(mesh), |ent| {
            world.get::<ChildOf>(*ent).map(ChildOf::parent)
        })
        .all(|ent| world.get::<Visibility>(ent) != Some(&Visibility::Hidden))
    }

    #[test]
    fn an_emote_prop_waits_for_its_materials_rather_than_drawing_unbounded() {
        let (mut app, lit_material) = prop_app(SceneBounds::unbounded(), false);
        let material = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .remove(lit_material)
            .unwrap();
        app.update();
        app.update();
        app.update();
        let lit = named(&mut app, "Glider");
        assert!(
            !drawn(&app, lit),
            "a prop mesh is not drawn without its scene material"
        );
        // nor is any mesh still on the glb's material, the unlit one whose material is in too
        let standard = app
            .world_mut()
            .query_filtered::<Entity, With<MeshMaterial3d<StandardMaterial>>>()
            .iter(app.world())
            .collect::<Vec<_>>();
        assert_eq!(standard.len(), 2);
        assert!(standard.iter().all(|mesh| !drawn(&app, *mesh)));
        // and the body waits with its prop
        assert!(!body_clip_started(&mut app));

        // set up once the material is in
        app.world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .insert(lit_material, material);
        app.update();
        prop_material(&app, lit);
        assert!(drawn(&app, lit));
        assert!(body_clip_started(&mut app));
    }

    /// whether the avatar's body has started its emote clip
    fn body_clip_started(app: &mut App) -> bool {
        let (player, emote) = app
            .world_mut()
            .query::<(&AnimationPlayer, &ActiveEmote)>()
            .single(app.world())
            .unwrap();
        let started = player.playing_animations().next().is_some();
        // the clip's duration is stamped as it starts
        assert_eq!(started, emote.playback.duration_ms.is_some());
        started
    }

    #[test]
    fn the_players_own_emote_prop_keeps_the_show_out_of_bounds_tag_beside_its_dither_switch() {
        use common::structs::{PreviewMode, ShowOutOfBounds};
        use scene_material::{MaterialExtPlugin, SCENE_MATERIAL_SHOW_OUTSIDE_BOUNDS_MESH_TAG};

        // out-of-bounds geometry shown (preview, a loopback realm or the editor): the scene
        // material's observer adds its bit to the mesh tag as the material goes in
        let (mut app, _) = prop_app_with(SceneBounds::unbounded(), true, false, |app| {
            app.insert_resource(PreviewMode {
                is_preview: true,
                ..default()
            })
            .insert_resource(ShowOutOfBounds(true))
            // the material plugin's shaders go in as it is built
            .init_asset::<bevy::render::render_resource::Shader>()
            .add_plugins(MaterialExtPlugin::<SceneMaterial>::default());
        });
        app.update();
        app.update();

        for mesh in [named(&mut app, "Glider"), named(&mut app, "Trim")] {
            prop_material(&app, mesh);
            assert_eq!(
                app.world().get::<MeshTag>(mesh).map(|tag| tag.0),
                Some(
                    SCENE_MATERIAL_NO_DITHERING_MESH_TAG
                        | SCENE_MATERIAL_SHOW_OUTSIDE_BOUNDS_MESH_TAG
                )
            );
        }
    }

    /// the scene material `avatar`'s prop draws its mesh `name` with
    fn avatars_prop_material(
        app: &mut App,
        avatar: Entity,
        name: &str,
    ) -> (AssetId<SceneMaterial>, scene_material::SceneBoundData) {
        let mut meshes = app.world_mut().query::<(Entity, &Name)>();
        let world = app.world();
        let mesh = meshes
            .iter(world)
            .filter(|(_, n)| n.as_str() == name)
            .map(|(mesh, _)| mesh)
            .find(|mesh| {
                std::iter::successors(Some(*mesh), |ent| {
                    world.get::<ChildOf>(*ent).map(ChildOf::parent)
                })
                .any(|ent| ent == avatar)
            })
            .expect("the avatar's prop is spawned");
        let id = world
            .get::<MeshMaterial3d<SceneMaterial>>(mesh)
            .expect("a prop mesh is drawn with a scene material")
            .id();
        (id, prop_material(app, mesh).extension.data)
    }

    /// what a prop drawn within `bounds`, `oob` metres of out-of-bounds geometry shown, is
    /// clipped and faded by
    fn prop_bound(bounds: &SceneBounds, oob: f32) -> scene_material::SceneBoundData {
        use scene_material::{SceneBoundData, SCENE_DITHER_CAPSULE};

        let scene = SceneBound::new(bounds, oob).data;
        SceneBoundData {
            flags: scene.flags | SCENE_DITHER_CAPSULE,
            base_opacity: AVATAR_DITHER_BASE_OPACITY,
            ..scene
        }
    }

    #[test]
    fn avatars_with_the_same_bounds_share_their_props_scene_materials() {
        use scene_material::BoundRegion;

        let (mut app, _) = prop_app(SceneBounds::unbounded(), false);
        let scene = SceneBounds::rect(&BoundRegion::new(IVec2::new(10, 10), IVec2::new(11, 12), 6));
        let world = app.world_mut();
        let unbounded = spawn_prop_avatar(world, SceneBounds::unbounded(), false, false);
        // the player's own prop differs only by its mesh tag
        let player = spawn_prop_avatar(world, SceneBounds::unbounded(), true, false);
        // a scene-placed avatar
        let npc = spawn_prop_avatar(world, scene.clone(), false, false);
        app.update();
        app.update();

        let materials = |app: &mut App, name: &str| {
            app.world_mut()
                .query::<(&Name, &MeshMaterial3d<SceneMaterial>)>()
                .iter(app.world())
                .filter(|(n, _)| n.as_str() == name)
                .map(|(_, material)| material.id())
                .collect::<HashSet<_>>()
        };
        // one material for the three unbounded props, one for the scene-placed avatar's: a copy
        // per prop would be a bind group, and a batch break, each
        for name in ["Glider", "Trim"] {
            assert_eq!(materials(&mut app, name).len(), 2, "{name}");
        }
        assert_eq!(app.world().resource::<Assets<SceneMaterial>>().len(), 4);

        // each avatar's prop is drawn with the material of its own bounds
        let oob = app.world().resource::<AppConfig>().graphics.oob;
        for name in ["Glider", "Trim"] {
            let shared = avatars_prop_material(&mut app, unbounded, name);
            assert_eq!(
                shared.1,
                prop_bound(&SceneBounds::unbounded(), oob),
                "{name}"
            );
            assert_eq!(
                avatars_prop_material(&mut app, player, name),
                shared,
                "{name}"
            );
            let scene_placed = avatars_prop_material(&mut app, npc, name);
            assert_ne!(scene_placed.0, shared.0, "{name}");
            assert_eq!(scene_placed.1, prop_bound(&scene, oob), "{name}");
        }

        // a prop shown after the out-of-bounds distance changes, within the same bounds, is
        // drawn with a material of its own at the new distance
        let farther = oob + 1.0;
        app.world_mut().resource_mut::<AppConfig>().graphics.oob = farther;
        let later = spawn_prop_avatar(app.world_mut(), scene.clone(), false, false);
        app.update();
        app.update();
        for name in ["Glider", "Trim"] {
            let (earlier, _) = avatars_prop_material(&mut app, npc, name);
            let (id, data) = avatars_prop_material(&mut app, later, name);
            assert_ne!(id, earlier, "{name}");
            assert_eq!(data, prop_bound(&scene, farther), "{name}");
        }
        assert_eq!(app.world().resource::<Assets<SceneMaterial>>().len(), 6);
    }

    #[test]
    fn an_upper_body_emotes_prop_is_drawn_with_scene_materials_that_clip_and_fade_with_the_avatar()
    {
        use scene_material::{BoundRegion, SceneBoundData, SCENE_DITHER_CAPSULE};

        let bounds =
            SceneBounds::rect(&BoundRegion::new(IVec2::new(10, 10), IVec2::new(11, 12), 6));
        let (mut app, _) = prop_app_with(bounds.clone(), false, true, |_| ());
        app.update();
        app.update();

        let oob = app.world().resource::<AppConfig>().graphics.oob;
        let scene = SceneBound::new(&bounds, oob).data;
        for mesh in [named(&mut app, "Glider"), named(&mut app, "Trim")] {
            assert_eq!(
                prop_material(&app, mesh).extension.data,
                SceneBoundData {
                    flags: scene.flags | SCENE_DITHER_CAPSULE,
                    base_opacity: AVATAR_DITHER_BASE_OPACITY,
                    ..scene
                }
            );
            assert!(drawn(&app, mesh));
        }
    }

    #[test]
    fn an_emote_prop_takes_no_hover_glow() {
        use bevy::app::Propagate;
        use scene_material::highlight::{Highlight, HighlightPlugin};

        // the glow's propagation, as the scene material plugin installs it
        let (mut app, _) = prop_app_with(SceneBounds::unbounded(), false, false, |app| {
            app.add_plugins(HighlightPlugin);
        });
        // the avatar glows, as a hovered player does
        let glow = Highlight {
            color: LinearRgba::GREEN,
            width: 0.01,
        };
        let avatar = app
            .world_mut()
            .query_filtered::<Entity, With<ActiveEmote>>()
            .single(app.world())
            .unwrap();
        app.world_mut().entity_mut(avatar).insert(Propagate(glow));
        app.update();
        app.update();
        app.update();

        let world = app.world();
        let definition = world
            .entity(avatar)
            .get::<Children>()
            .and_then(|children| {
                children
                    .iter()
                    .find(|child| world.get::<AvatarDefinition>(*child).is_some())
            })
            .unwrap();
        assert_eq!(
            world.get::<Highlight>(definition),
            Some(&glow),
            "the glow spreads"
        );
        let lit = named(&mut app, "Glider");
        prop_material(&app, lit);
        assert_eq!(app.world().get::<Highlight>(lit), None);
    }

    #[test]
    fn a_scene_placed_avatars_emote_prop_is_clipped_by_its_scene() {
        use scene_material::{BoundRegion, SceneBoundData, SCENE_BOUNDED, SCENE_DITHER_CAPSULE};

        // the bounds a scene-placed avatar takes from its scene
        let bounds =
            SceneBounds::rect(&BoundRegion::new(IVec2::new(10, 10), IVec2::new(11, 12), 6));
        let (app, lit, _) = played_prop(bounds.clone(), false);

        // clipped as the scene's own models are, and faded as the avatar's body is
        let oob = app.world().resource::<AppConfig>().graphics.oob;
        let scene = SceneBound::new(&bounds, oob).data;
        assert_ne!(scene.flags & SCENE_BOUNDED, 0);
        assert_eq!(
            prop_material(&app, lit).extension.data,
            SceneBoundData {
                flags: scene.flags | SCENE_DITHER_CAPSULE,
                base_opacity: AVATAR_DITHER_BASE_OPACITY,
                ..scene
            }
        );
    }
}
