use std::{
    f32::consts::PI,
    marker::PhantomData,
    num::ParseIntError,
    ops::{Deref, Range, RangeInclusive},
    str::FromStr,
    sync::{atomic::AtomicU32, Arc},
};

use alloy_core::primitives::Address;
use bevy::{
    pbr::CascadeShadowConfig,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::{primitives::Aabb, view::RenderLayers},
};
use dcl_component::proto_components::{
    sdk::{
        components::common::CameraTransition,
        development::{ws_scene_message, UpdateModelType},
    },
    social_service::v2::PrivateMessagePrivacySetting,
};
pub use platform::{
    default_color_grading, scaled_bloom, scatter_bloom, scatter_lerp, CameraLook, BLOOM_SCATTER,
    GRADING_MIDTONES_RANGE, GRADING_SHADOWS_WEIGHT,
};
use serde::{Deserialize, Serialize};
use system_api_types::SatelliteView;
pub use system_api_types::{PermissionLevel, PermissionType, PermissionValue, PointerTargetType};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::inputs::{Action, InputIdentifier, InputMapSerialized, SystemAction};

#[derive(Resource)]
pub struct Version(pub String);

// main user entity
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrimaryUser {
    pub walk_speed: f32,
    pub jog_speed: f32,
    pub run_speed: f32,
    pub jump_height: f32,
    pub run_jump_height: f32,
    pub block_all: bool,
    pub block_run: bool,
    pub block_walk: bool,
    pub block_jump: bool,
    pub block_emote: bool,
}

impl Default for PrimaryUser {
    fn default() -> Self {
        Self {
            walk_speed: 1.5,
            jog_speed: 8.0,
            run_speed: 10.0,
            jump_height: 1.0,
            run_jump_height: 1.5,
            block_all: false,
            block_run: false,
            block_walk: false,
            block_jump: false,
            block_emote: false,
        }
    }
}

/// A player's wallet address: on every peer from its spawn, and on the local player while a
/// profile is set (not between login and the profile being set, nor in server mode).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerAddress(pub Address);

/// The walk, jog and run speeds (m/s) the primary user's locomotion currently allows, after area
/// modifiers and the active scene locomotion settings. Written by the movement plugin; read to
/// express the player's speed as a gait.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct LocomotionSpeeds {
    pub walk: f32,
    pub jog: f32,
    pub run: f32,
}

impl Default for LocomotionSpeeds {
    fn default() -> Self {
        let user = PrimaryUser::default();
        Self {
            walk: user.walk_speed,
            jog: user.jog_speed,
            run: user.run_speed,
        }
    }
}

#[derive(Component, Default, Debug)]
pub struct PlayerModifiers {
    pub hide: bool,
    pub hide_profile: bool,
    pub walk_speed: Option<f32>,
    pub run_speed: Option<f32>,
    pub friction: Option<f32>,
    pub gravity: Option<f32>,
    pub jump_height: Option<f32>,
    pub fall_speed: Option<f32>,
    pub control_type: Option<AvatarControl>,
    pub turn_speed: Option<f32>,
    pub block_all: bool,
    pub block_run: bool,
    pub block_walk: bool,
    pub block_jump: bool,
    pub block_emote: bool,
    pub areas: Vec<ActiveAvatarArea>,
    /// The scenes whose areas hide the primary player's avatar, passport or nametag now.
    pub hide_scenes: Vec<Entity>,
    /// The scenes whose areas or input modifiers change or block the primary player's movement now.
    pub locomotion_scenes: Vec<Entity>,
}

/// On the primary player: a debug tool hides its avatar, as a scene's avatar modifier area does.
/// `user_input` reads it with the player's other visibility.
#[derive(Component, Debug, Default)]
pub struct HidePlayerAvatar;

#[derive(Clone, Debug)]
pub struct ActiveAvatarArea {
    pub entity: Entity,
    pub allow_locomotion: PermissionState,
}

impl PlayerModifiers {
    pub fn combine(&self, user: &PrimaryUser) -> PrimaryUser {
        PrimaryUser {
            walk_speed: self.walk_speed.unwrap_or(user.walk_speed),
            jog_speed: self.run_speed.unwrap_or(user.jog_speed),
            run_speed: self.run_speed.unwrap_or(user.run_speed),
            jump_height: self.jump_height.unwrap_or(user.jump_height),
            run_jump_height: self.jump_height.unwrap_or(user.run_jump_height),
            block_all: self.block_all || user.block_all,
            block_run: self.block_run || user.block_run,
            block_walk: self.block_walk || user.block_walk,
            block_jump: self.block_jump || user.block_jump,
            block_emote: self.block_emote || user.block_emote,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PermissionState {
    Resolved(bool),
    NotRequested,
    Pending,
}

// attachment points for local or foreign players
#[derive(Component)]
pub struct AttachPoints {
    pub position: Entity,
    pub nametag: Entity,
    pub head: Entity,
    pub neck: Entity,
    pub spine: Entity,
    pub spine_1: Entity,
    pub spine_2: Entity,
    pub hip: Entity,
    pub left_shoulder: Entity,
    pub left_arm: Entity,
    pub left_forearm: Entity,
    pub left_hand: Entity,
    pub left_hand_index: Entity,
    pub right_shoulder: Entity,
    pub righ_arm: Entity,
    pub right_forearm: Entity,
    pub right_hand: Entity,
    pub right_hand_index: Entity,
    /// AAPT_LEFT_UP_LEG
    pub left_thigh: Entity,
    /// AAPT_LEFT_LEG
    pub left_shin: Entity,
    pub left_foot: Entity,
    pub left_toe_base: Entity,
    /// AAPT_RIGHT_UP_LEG
    pub right_thigh: Entity,
    /// AAPT_RIGHT_LEG
    pub right_shin: Entity,
    pub right_foot: Entity,
    pub right_toe_base: Entity,
}

impl AttachPoints {
    /// Bone anchors' rest transform before they are parented to their bone.
    fn bone_rest_transform() -> Transform {
        Transform::from_rotation(Quat::from_rotation_y(PI))
    }

    pub fn new(commands: &mut Commands) -> Self {
        let inverted_transform = Self::bone_rest_transform();
        let default_visibility = Visibility::default();
        let default_bundle = (inverted_transform, default_visibility);
        Self {
            position: commands
                .spawn((Transform::default(), Visibility::default()))
                .id(),
            nametag: commands
                .spawn((
                    Transform::from_translation(Vec3::Y * 2.2),
                    Visibility::default(),
                ))
                .id(),
            head: commands
                .spawn((
                    default_bundle,
                    // This Aabb roughly encloses the head
                    Aabb::from_min_max(Vec3::new(-16., -21., -22.), Vec3::new(16., 21., 22.)),
                ))
                .id(),
            neck: commands.spawn(default_bundle).id(),
            spine: commands.spawn(default_bundle).id(),
            spine_1: commands.spawn(default_bundle).id(),
            spine_2: commands.spawn(default_bundle).id(),
            hip: commands.spawn(default_bundle).id(),
            left_shoulder: commands.spawn(default_bundle).id(),
            left_arm: commands.spawn(default_bundle).id(),
            left_forearm: commands.spawn(default_bundle).id(),
            left_hand: commands.spawn(default_bundle).id(),
            left_hand_index: commands.spawn(default_bundle).id(),
            right_shoulder: commands.spawn(default_bundle).id(),
            righ_arm: commands.spawn(default_bundle).id(),
            right_forearm: commands.spawn(default_bundle).id(),
            right_hand: commands.spawn(default_bundle).id(),
            right_hand_index: commands.spawn(default_bundle).id(),
            left_thigh: commands.spawn(default_bundle).id(),
            left_shin: commands.spawn(default_bundle).id(),
            left_foot: commands.spawn(default_bundle).id(),
            left_toe_base: commands.spawn(default_bundle).id(),
            right_thigh: commands.spawn(default_bundle).id(),
            right_shin: commands.spawn(default_bundle).id(),
            right_foot: commands.spawn(default_bundle).id(),
            right_toe_base: commands.spawn(default_bundle).id(),
        }
    }

    /// Anchors for a player without a body: [`Self::new`]'s anchors, with each bone anchor raised
    /// on the root's vertical axis to about its height over the feet on a standing avatar.
    pub fn new_without_body(commands: &mut Commands) -> Self {
        let points = Self::new(commands);
        for (bone, height) in points.standing_bone_heights() {
            commands.entity(bone).insert(Transform {
                translation: Vec3::Y * height,
                ..Self::bone_rest_transform()
            });
        }
        points
    }

    fn standing_bone_heights(&self) -> [(Entity, f32); 24] {
        [
            (self.head, 1.65),
            (self.neck, 1.5),
            (self.spine, 1.05),
            (self.spine_1, 1.2),
            (self.spine_2, 1.35),
            (self.hip, 0.95),
            (self.left_shoulder, 1.45),
            (self.left_arm, 1.4),
            (self.left_forearm, 1.15),
            (self.left_hand, 0.9),
            (self.left_hand_index, 0.8),
            (self.right_shoulder, 1.45),
            (self.righ_arm, 1.4),
            (self.right_forearm, 1.15),
            (self.right_hand, 0.9),
            (self.right_hand_index, 0.8),
            (self.left_thigh, 0.9),
            (self.left_shin, 0.5),
            (self.left_foot, 0.1),
            (self.left_toe_base, 0.0),
            (self.right_thigh, 0.9),
            (self.right_shin, 0.5),
            (self.right_foot, 0.1),
            (self.right_toe_base, 0.0),
        ]
    }

    /// AttachPoints entities ordered by their protocol id
    pub fn entities(&self) -> [Entity; 26] {
        [
            self.position,
            self.nametag,
            self.left_hand,
            self.right_hand,
            self.head,
            self.neck,
            self.spine,
            self.spine_1,
            self.spine_2,
            self.hip,
            self.left_shoulder,
            self.left_arm,
            self.left_forearm,
            self.left_hand_index,
            self.right_shoulder,
            self.righ_arm,
            self.right_forearm,
            self.right_hand_index,
            self.left_thigh,
            self.left_shin,
            self.left_foot,
            self.left_toe_base,
            self.right_thigh,
            self.right_shin,
            self.right_foot,
            self.right_toe_base,
        ]
    }
}

/// Which bones an emote drives. Upper body = the `Avatar_Spine` subtree; hips and legs stay with
/// locomotion so the player keeps walking. Scene-only (`triggerEmote` / `triggerSceneEmote` with
/// `AvatarMask.AM_UPPER_BODY`); the wheel is always full body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EmoteMask {
    #[default]
    FullBody,
    UpperBody,
}

impl EmoteMask {
    /// The wire enum (rfc4 / Pulse / `AvatarEmoteCommand`): `0`/absent full body, `1` upper body.
    /// Not the sdk's `AvatarMask`, whose only value `AM_UPPER_BODY` is `0`.
    pub fn to_wire(self) -> Option<i32> {
        match self {
            EmoteMask::FullBody => None,
            EmoteMask::UpperBody => Some(1),
        }
    }

    pub fn from_wire(mask: Option<i32>) -> Self {
        match mask {
            Some(1) => EmoteMask::UpperBody,
            _ => EmoteMask::FullBody,
        }
    }
}

#[derive(Component, Clone, Debug, PartialEq, Default)]
pub struct EmoteCommand {
    pub urn: String,
    pub timestamp: i64,
    pub r#loop: bool,
    pub mask: EmoteMask,
}

/// The local player triggered an emote: `source` is `self` (the HUD, the console) or `scene`,
/// the `used_emote` source values.
#[derive(Event, Clone, Debug)]
pub struct PlayerEmoteTriggered {
    pub urn: String,
    pub source: &'static str,
}

/// The local player reacted with an emoji over their avatar: `emoji_index` is the emoji's index
/// on the wire, the `react_situation` reaction id.
#[derive(Event, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerReacted {
    pub emoji_index: i32,
}

/// A transition in an avatar's triggered-emote playback, reported to scenes as an
/// `AvatarEmoteCommand` entry by `avatar::emote_report`. Raised by `comms` from the wire (in wire
/// order, so client and server report the same sequence) and by the avatar animator from
/// playback; the reporter keeps the wire's word for foreign players and playback's for the rest.
#[derive(Event, Clone, Debug)]
pub struct EmoteLifecycleEvent {
    pub avatar: Entity,
    pub event: EmoteLifecycle,
    pub source: EmoteLifecycleSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmoteLifecycleSource {
    Playback,
    Wire,
}

/// One emote plays at a time, whatever its slot, so an end names no emote: it ends the last start.
#[derive(Clone, Debug)]
pub enum EmoteLifecycle {
    /// `r#loop` is the flag known at trigger time; the emote's own metadata may still make it loop.
    /// `mask` is the slot (full body / upper body) it plays in.
    Started {
        urn: String,
        r#loop: bool,
        mask: EmoteMask,
    },
    /// A one-shot ran to its end.
    Finished,
    /// Playback was cut short: movement, a scene animation, a stop from the wire.
    Interrupted,
}

// Current scene-driven movement animation request for a player avatar. For the
// primary player, written by the bridge system in `user_input` (after resolving
// the scene-relative path against the active scene's content map). For foreign
// players, written by the comms crate when a Movement packet with anim fields
// arrives. Read by `animate` in the avatar crate uniformly for both.
#[derive(Component, Default, Clone, Debug, PartialEq)]
pub struct SceneDrivenAnim {
    pub active: Option<SceneDrivenAnimationRequest>,
}

/// Build the render-only avatar tilt (lean) quaternion from pitch/roll in degrees.
/// Composed as `Y * X * Z`, so `Quat::from_rotation_y(yaw) * avatar_tilt_quat(p, r)`
/// equals `Quat::from_euler(EulerRot::YXZ, yaw, p_rad, r_rad)` — letting consumers recover
/// the authoritative yaw with `to_euler(EulerRot::YXZ).0` even when tilt is present.
pub fn avatar_tilt_quat(pitch_deg: f32, roll_deg: f32) -> bevy::math::Quat {
    bevy::math::Quat::from_euler(
        bevy::math::EulerRot::YXZ,
        0.0,
        pitch_deg.to_radians(),
        roll_deg.to_radians(),
    )
}

/// A triggered emote's crossfade: the full-body one when nothing asks for another (and for a
/// scene's one that no `Duration` holds), and the upper-body one, in and out.
pub const EMOTE_TRANSITION_SECONDS: f32 = 0.2;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SceneDrivenAnimationRequest {
    // scene-relative path (e.g. "assets/walk.glb") — used for feedback to the controlling
    // scene. Empty for remote requests received over the network.
    pub src: String,
    // Pre-built scene-emote URN encoding scene_hash + content_hash. For local requests
    // this is constructed by user_input; for remote requests it's reassembled from the
    // hash pair received on the wire.
    pub urn: String,
    // The two hashes that compose the URN. Kept alongside `urn` so the broadcaster can
    // ship them to remotes without repeating the fixed URN preamble on every packet.
    pub scene_hash: String,
    pub content_hash: String,
    pub r#loop: bool,
    pub speed: f32,
    pub idle: bool,
    pub transition_seconds: f32,
    pub seek: Option<f32>,
    // Scene-requested avatar-bus sound clips to play this update. Each entry is the
    // content_hash of a file hosted in the same scene as the animation. The consumer
    // dedups per-avatar so leaving identical entries across consecutive updates doesn't
    // re-fire; the scene clears the list on frames it doesn't want sound.
    pub sounds: Vec<String>,
    // The scene is a startup portable, as the movement scene is, so the clip's file name says the
    // avatar's motion (`ClipMotion::of_clip`). False for remote requests.
    pub movement_scene: bool,
}

/// The request as this client plays it, wherever it came from (a scene, another player), and as
/// it goes out to other players.
impl SceneDrivenAnimationRequest {
    /// The full-body transition time as a `Duration` holds it: a negative one cuts, and NaN, an
    /// infinite one or one too long to hold take the default; the rest is kept.
    pub fn usable_transition_seconds(&self) -> f32 {
        let seconds = self.transition_seconds;
        if seconds < 0.0 {
            0.0
        } else if std::time::Duration::try_from_secs_f32(seconds).is_ok() {
            seconds
        } else {
            EMOTE_TRANSITION_SECONDS
        }
    }

    /// The speed: NaN or an infinite one plays at 1, as a clip with no speed does.
    pub fn usable_speed(&self) -> f32 {
        if self.speed.is_finite() {
            self.speed
        } else {
            1.0
        }
    }

    /// The seek, in seconds: a NaN or negative one is the top.
    pub fn usable_seek(&self) -> Option<f32> {
        self.seek.map(|seek| if seek >= 0.0 { seek } else { 0.0 })
    }

    /// Whether the clip, its sounds and its seek go out to other players: a clip of a scene served
    /// by a local dev server only once the player allowed it ([`LocalFilePathsClip`]).
    pub fn goes_out(&self, local_clip: Option<&LocalFilePathsClip>) -> bool {
        !names_local_file_paths(&self.scene_hash)
            || local_clip.is_some_and(|clip| {
                clip.content_hash == self.content_hash
                    && clip.answer == PermissionState::Resolved(true)
            })
    }
}

// Current scene-driven animation playback state, written by `play_current_emote` in
// the avatar crate and mirrored into `AvatarMovementInfo.active_animation_state` by
// `broadcast_movement_info` in `user_input`.
// `playback_time` freezes while a triggerSceneEmote overrides the animation.
#[derive(Resource, Default)]
pub struct SceneDrivenAnimationFeedback {
    pub state: Option<SceneDrivenAnimationFeedbackState>,
}

/// Marker: present when the app has no render app. Render-only scene plugins are then
/// skipped — nothing displays their output and none of them feed results back to the
/// scene, so their components stay in the scene-side filtered store and never cross the
/// IPC boundary. Insert it before `SceneRunnerPlugin`, which reads it at build time.
///
/// Absence is the normal case, so nothing needs to opt in and no default can be wrong.
///
/// Narrower than "headless": `impost.rs` disables winit and runs with no primary window,
/// but keeps `DefaultPlugins` and a camera to bake imposters, so it must NOT insert this.
/// Doing so would strip every imposter texture with no panic and no test failure.
///
/// Also distinct from [`server_mode`]: the headless binary never has a render app, but
/// is only in server mode when run with --server-mode.
#[derive(Resource)]
pub struct NoRenderApp;

static SERVER_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Latch this process as an authoritative scene server: scenes run in server role and
/// `isServer()` returns true to scene JS. Set by the headless server binary before the
/// app is built; irreversible by design.
pub fn set_server_mode() {
    SERVER_MODE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// True once [`set_server_mode`] has been called.
pub fn server_mode() -> bool {
    SERVER_MODE.load(std::sync::atomic::Ordering::Relaxed)
}

static MULTI_TENANT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Latch this process as a multi-tenant (orchestrated) scene server: every scene has its
/// own room's crdt context, registered before the scene is queued. A standalone server
/// (`--server-mode` without `--orchestrated`) is NOT multi-tenant — its single scene
/// legitimately rides the shared context. Irreversible like [`set_server_mode`].
pub fn set_multi_tenant() {
    MULTI_TENANT.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// True once [`set_multi_tenant`] has been called.
pub fn multi_tenant() -> bool {
    MULTI_TENANT.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub struct SceneDrivenAnimationFeedbackState {
    pub src: String,
    pub r#loop: bool,
    pub speed: f32,
    pub idle: bool,
    pub playback_time: f32,
    pub duration: f32,
    pub loop_count: u32,
}

/// vertical fov of the player camera, in radians (60 degrees). also the
/// `PBVirtualCamera.fov` default, per the proto definition.
pub const PLAYER_CAMERA_FOV: f32 = std::f32::consts::PI / 3.0;

/// The player camera's zoom level. The wheel steps between the three; there is no zoom within one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraZoomLevel {
    FirstPerson,
    #[default]
    ThirdPerson,
    Drone,
}

/// Which shoulder the third-person and drone cameras look over while the cursor is locked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraShoulder {
    #[default]
    Right,
    Left,
}

/// Radians the player camera turns per pointer unit after the pointer sensitivity setting, and
/// per unit of camera stick or key input.
pub const LOOK_RADIANS_PER_UNIT: f32 = 0.005;

// main camera entity
#[derive(Component, Default)]
pub struct PrimaryCamera {
    // settings
    /// The player's own zoom level; a scene's override wins while it is set.
    pub level: CameraZoomLevel,
    pub shoulder: CameraShoulder,
    // impl details (todo: move to separate private struct)
    pub initialized: bool,
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    // override
    pub scene_override: Option<CameraOverride>,
    /// The scene whose camera mode area or virtual camera set `scene_override`.
    pub scene_override_owner: Option<Entity>,
    /// The last move to a new view the camera started; set by `user_input`'s
    /// `update_camera_position`.
    pub last_move: Option<CameraMove>,
}

/// A move of the primary camera to a new view: what it moves to and over how long.
#[derive(Clone, Debug)]
pub struct CameraMove {
    /// the override in effect at the end of the move
    pub to: Option<CameraOverride>,
    /// seconds; 0 when the camera snaps
    pub time: f32,
    /// `Time::elapsed_secs_f64` when the move started
    pub started: f64,
}

/// Where the camera sits relative to the player, with a scene's override applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraView {
    FirstPerson,
    ThirdPerson,
    Cinematic,
}

impl PrimaryCamera {
    /// The zoom level in effect: a scene's override wins over the player's own. None while a
    /// scene's cinematic camera has the view.
    pub fn level_in_effect(&self) -> Option<CameraZoomLevel> {
        match self.scene_override {
            Some(CameraOverride::Cinematic(_)) => None,
            Some(CameraOverride::Level(level)) => Some(level),
            None => Some(self.level),
        }
    }

    /// The view in effect, as scenes are told it: the drone level is third person to them.
    pub fn view(&self) -> CameraView {
        match self.level_in_effect() {
            None => CameraView::Cinematic,
            Some(CameraZoomLevel::FirstPerson) => CameraView::FirstPerson,
            Some(CameraZoomLevel::ThirdPerson | CameraZoomLevel::Drone) => CameraView::ThirdPerson,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CinematicSettings {
    pub origin: Entity,
    pub allow_manual_rotation: bool,
    pub yaw_range: Option<f32>,
    pub pitch_range: Option<f32>,
    pub roll_range: Option<f32>,
    pub look_at_entity: Option<Entity>,
    /// How the camera moves to this view: none is the player camera's own move, and a
    /// transition with no mode is a cut.
    pub transition: Option<CameraTransition>,
    /// vertical fov, in radians
    pub fov: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum AvatarControl {
    None,
    Relative,
    Tank,
}

#[derive(Clone, Debug)]
pub enum CameraOverride {
    Level(CameraZoomLevel),
    Cinematic(CinematicSettings),
}

impl CameraOverride {
    pub fn effectively_equals(&self, other: &CameraOverride) -> bool {
        match (self, other) {
            (CameraOverride::Level(x), CameraOverride::Level(y)) => x == y,
            (CameraOverride::Cinematic(c0), CameraOverride::Cinematic(c1)) => {
                c0.origin == c1.origin
            }
            _ => false,
        }
    }
}

#[derive(Resource)]
pub struct PrimaryPlayerRes(pub Entity);

#[derive(Resource)]
pub struct PrimaryCameraRes(pub Entity);

/// A camera that draws the lens flare of the directional light (`visuals::lens_flare`).
#[derive(Component, Clone, Copy, Default)]
pub struct LensFlare;

/// World-space head gaze angles, in degrees. On the local player, written each frame
/// from the real camera (and zeroed/disabled when a scene-driven camera is active). On
/// remote players, written from the incoming rfc4::Movement head-sync fields. The
/// `*_enabled` flags drive the receive-side IK weight crossfade and gate the broadcast
/// of valid angles for the local player.
#[derive(Component, Default, Clone, Copy)]
pub struct HeadSync {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub yaw_enabled: bool,
    pub pitch_enabled: bool,
}

/// World-space point-at state. On the local player, populated when the PointAt
/// action fires and `WorldPointerTarget` has a hit; cleared when the latch
/// expires. On remote players, populated from the incoming rfc4::Movement
/// `point_at_*` / `is_pointing_at` fields. Coordinates are stored in DCL
/// convention (Z mirrored from bevy world) so the same value flows over the
/// wire and into the IK apply step without a per-site flip.
#[derive(Component, Default, Clone, Copy)]
pub struct PointAtSync {
    pub target_world: Vec3,
    pub is_pointing: bool,
}

// marker for the root ui component (full screen, used for checking pointer/mouse button events are not intercepted by any other ui component)
#[derive(Component)]
pub struct UiRoot;

#[derive(PartialEq, Eq, Hash, PartialOrd, Ord, Clone, Copy)]
pub enum TooltipSource {
    Label(&'static str),
    Entity(Entity),
}

#[derive(Resource, Default)]
pub struct ToolTips(pub HashMap<TooltipSource, Vec<(String, bool)>>);

// web3 authorization chain link
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ChainLink {
    #[serde(rename = "type")]
    pub ty: String,
    pub payload: String,
    pub signature: String,
}

// ephemeral identity info
#[derive(Serialize, Deserialize, Clone)]
pub struct PreviousLogin {
    pub root_address: Address,
    pub ephemeral_key: Vec<u8>,
    pub auth: Vec<ChainLink>,
    #[serde(default)]
    pub guest_account: bool,
}

pub fn default_home_realm() -> String {
    crate::base_domain::url(crate::base_domain::Service::RealmProvider, "/main")
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PinnedHome {
    pub realm: String,
    pub location: IVec2,
}

/// The key of an account's entry in [`AppConfig::homes`].
pub fn home_account(address: &Address) -> String {
    format!("{address:#x}")
}

/// The values the "Live Scene Ring" setting takes, in parcel rings.
pub const LIVE_SCENE_RINGS: RangeInclusive<u16> = 0..=4;
/// The values the "Near LOD Ring" setting takes, in parcel rings.
pub const NEAR_LOD_RINGS: RangeInclusive<u16> = 1..=8;
/// The values the "Far LOD Ring" setting takes, in parcel rings.
pub const FAR_LOD_RINGS: RangeInclusive<u16> = 5..=30;
/// The largest imposter tile level (tiles of 2^level parcels a side) a far LOD may sit in. The
/// imposters split any tile with a stand-in's parcel in it down to single parcels; keeping far
/// LODs out of larger tiles keeps that split to the small tiles near the player, so the edge
/// between far LODs and imposters falls on a tile boundary. At the default imposter distances
/// tiles of level 2 (4 parcels a side) start 200 m away, so far LODs end between about 200 m and
/// 290 m, depending on how the tiles align. The edge has no hysteresis: holding a far LOD past it
/// would split a level-2 tile, so a far LOD goes, and its tile is drawn, as soon as the focus
/// parcel moves its tile out of level 1.
/// The stand-ins keep to it (`scene_runner::scene_lod`), and the far LOD count follows the edge
/// it gives ([`AppConfig::far_lods_cap`]).
pub const FAR_LOD_MAX_TILE_LEVEL: usize = 1;

/// The values the "Imposter Ring" setting takes, in parcel rings. The last one is no limit.
pub const IMPOSTER_RINGS: RangeInclusive<u16> = 20..=150;

/// The streaming bands, in Chebyshev parcel rings of the player's parcel
/// (`Partition::parcel_distance`; one ring is 16 m), from the "Live Scene Ring", "Near LOD Ring"
/// and "Far LOD Ring" settings ([`AppConfig::rings`]). Each keep ring is one past its start ring,
/// so a player walking along an edge does not start and drop a scene or stand-in every few
/// steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rings {
    /// a scene with a parcel within this ring goes live whatever the load distance
    pub live: u16,
    /// a live scene is kept until it is past this ring (and past the load distance and margin)
    pub live_keep: u16,
    /// a scene that is not live starts a near LOD within this ring; at or inside the live ring
    /// that leaves near LODs only to live scenes still loading
    pub near_start: u16,
    /// a near LOD is kept until its scene is past this ring
    pub near_keep: u16,
    /// a far LOD, the pipeline's one mesh for the scene, starts from this ring: past the near
    /// keep ring, and past the live keep ring when the live ring reaches further
    pub far_start: u16,
    /// the far LOD's outer bound; the imposter tiles may end it sooner
    /// ([`FAR_LOD_MAX_TILE_LEVEL`]). Beyond either only the imposters remain
    pub far: u16,
}

impl Rings {
    /// The ring the stand-ins' parcel scan covers: both LOD bands.
    pub fn scan(&self) -> u16 {
        self.far.max(self.near_keep)
    }
}

/// A ring within its setting's range, so a hand-edited config cannot reach past it.
fn ring_within(value: u16, range: RangeInclusive<u16>) -> u16 {
    value.clamp(*range.start(), *range.end())
}

/// One of the four scene loading bands, nearest first: each has one ring setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SceneRing {
    Live,
    Near,
    Far,
    Imposter,
}

/// The imposter tile distances of Distant Scene Rendering's Normal and Ultra, before the
/// Imposter Ring ends them.
pub const IMPOSTER_DISTANCES_NORMAL: [f32; 6] = [100.0, 200.0, 400.0, 800.0, 1600.0, 99999.0];
pub const IMPOSTER_DISTANCES_ULTRA: [f32; 5] = [200.0, 400.0, 800.0, 1600.0, 99999.0];

// app configuration
#[derive(Serialize, Deserialize, Resource, Clone)]
#[serde(default)]
pub struct AppConfig {
    /// A home pinned for no account: the first account to sign in adopts it
    /// ([`Self::adopt_home`]), and the headless server boots from it. --realm / --position are
    /// startup params (like the web's ?realm= / ?position=) and are deliberately never merged
    /// in here — the config file is rewritten wholesale on any settings change, which would
    /// silently persist a one-off CLI target as home.
    pub home_realm: Option<String>,
    pub home_location: Option<IVec2>,
    /// The home each account pinned, by [`home_account`]. An account with no entry has no home,
    /// and starts at the base-domain-derived default realm, on 0,0. A pinned home persists (and
    /// survives switching base domains) even when it happens to equal some domain's default.
    pub homes: HashMap<String, PinnedHome>,
    /// The account a home was last read for: the one whose home applies at startup when no
    /// sign-in is stored.
    pub home_last_account: Option<String>,
    pub previous_login: Option<PreviousLogin>,
    /// The root key of the benchmark autopilot's local guest (`wallet::local_guest`): it signs each
    /// ephemeral identity, so an expired one is signed again for the same account. Nothing but the
    /// autopilot reads it, and a person signing in leaves it: the guest keeps its address.
    pub guest_root_key: Option<Vec<u8>>,
    /// The [`TERMS_VERSION`] last accepted on this install, on the welcome page.
    pub accepted_terms: Option<u32>,
    pub graphics: GraphicsSettings,
    pub audio: AudioSettings,
    pub cache_bytes: u64,
    pub scene_threads: usize,
    /// Scenes within this many metres go live, with those of the live ring. No setting changes
    /// it: preview mode, the server and `/scene_distance` set their own.
    pub scene_load_distance: f32,
    pub scene_unload_extra_distance: f32,
    /// Scenes within this Chebyshev parcel ring of the player's parcel go live whatever the load
    /// distance, and are kept one ring further. Within [`LIVE_SCENE_RINGS`].
    pub live_scene_ring: u16,
    /// A scene that is not live starts a near LOD within this ring, kept one ring further; far
    /// LODs start past that. Within [`NEAR_LOD_RINGS`].
    pub near_lod_ring: u16,
    /// The outer bound of far LODs; the imposter tiles may end them sooner. Within
    /// [`FAR_LOD_RINGS`].
    pub far_lod_ring: u16,
    /// The ring the imposter tiles end at; the last of [`IMPOSTER_RINGS`] is no limit. The
    /// "Imposter Ring" and "Distant Scene Rendering" settings write `scene_imposter_distances`
    /// from it ([`Self::set_imposters`]).
    pub imposter_ring: u16,
    pub scene_imposter_distances: Vec<f32>,
    pub scene_imposter_multisample: bool,
    pub scene_imposter_multisample_amount: f32,
    pub scene_imposter_bake: SceneImposterBake,
    pub parcel_grass_setting: ParcelGrassSetting,
    /// The landscape distance in metres ([`LandscapeDistance`]), read at startup.
    pub landscape_distance: f32,
    pub sysinfo_visible: bool,
    pub scene_log_to_console: bool,
    pub max_avatars: usize,
    /// Shows every nearby avatar, whatever `max_avatars` says; that value is kept for when this
    /// goes off again.
    pub max_avatars_unlimited: bool,
    pub constrain_scene_ui: bool,
    /// Holding the pointer button and dragging turns the camera.
    pub left_drag_camera: bool,
    /// "Allow overriding scene controls": the player may change what the scene they stand in
    /// controls, today the time of day.
    pub allow_scene_control_override: bool,
    pub player_settings: PrimaryUser,
    pub max_videos: usize,
    pub max_concurrent_remotes: usize,
    pub user_id: String,
    pub default_permissions: HashMap<PermissionType, PermissionValue>,
    pub realm_permissions: HashMap<String, HashMap<PermissionType, PermissionValue>>,
    pub scene_permissions: HashMap<String, HashMap<PermissionType, PermissionValue>>,
    pub inputs: InputMapSerialized,
    pub point_at_marker_visibility: PointAtMarkerVisibility,
    pub chat_bubble_visibility: ChatBubbleVisibility,
    /// Whether situational reactions are also shown on screen, by the HUD.
    pub chat_reactions: bool,
    /// Who may DM the local user. Owned by the social service, so never persisted here: the
    /// slot mirrors the server value and the social crate upserts user changes to it. `None`
    /// until either the user or the server has set it.
    #[serde(skip)]
    pub dm_privacy: Option<DmPrivacy>,
    pub camera_smoothing: CameraSmoothing,
    /// The language the player chose (BCP-47); `None` follows the system language.
    pub language: Option<String>,
    /// Base url of an abgen Bevy variants service (prototype), when `--bevy-variants-url` /
    /// `?bevyVariants=` and an `abgen_cdn` override are absent and the endpoint feature flag
    /// names none; `None` = the asset-bundle generator's CDN for the base domain, `off` = off.
    pub bevy_variants_url: Option<String>,
    // field-level default (0) so configs saved before this field existed read as outdated,
    // rather than taking the current generation from the container-level default
    #[serde(default)]
    pub settings_generation: u32,
    #[serde(default)]
    pub inputs_generation: u32,
    /// set when the user_id was minted here rather than loaded, so startup saves the config to
    /// keep it. never serialized; the field-level default keeps loaded configs false
    #[serde(skip, default)]
    pub is_fresh_user_id: bool,
    /// The values this run uses in place of the player's, from launch flags, console commands and
    /// the host. Never serialized: [`Self::save`] writes the player's values in their place.
    #[serde(skip, default)]
    pub overrides: RunOverrides,
}

/// A config value a launch flag, a console command or a host sets for one run. Serialized as
/// the value alone, for `/run_overrides`.
#[derive(Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ConfigValue {
    FpsTarget(usize),
    /// From a host, down to [`MIN_HOST_RENDER_SCALE`].
    RenderScale(f32),
    ParcelGrass(ParcelGrassSetting),
    /// From the preview's `/avatar_demo cap`, past the setting's range ([`NO_AVATAR_CAP`] for
    /// none), with Unlimited Avatars off.
    MaxAvatars {
        #[serde(serialize_with = "serialize_avatar_cap")]
        count: usize,
        unlimited: bool,
    },
    Vsync(bool),
    Fog(FogSetting),
    SceneThreads(usize),
    ImposterDistances(Vec<f32>),
    ImposterMultisample {
        on: bool,
        amount: f32,
    },
    ImposterBake(SceneImposterBake),
    SysinfoVisible(bool),
    SceneLogToConsole(bool),
    SpringBones(bool),
    /// From Auto Graphics.
    Shadows(ShadowSetting),
    /// From Auto Graphics.
    Bloom(BloomSetting),
}

impl ConfigValue {
    fn write(&self, config: &mut AppConfig) {
        match self {
            Self::FpsTarget(fps) => config.graphics.fps_target = *fps,
            Self::RenderScale(scale) => config.graphics.render_scale = *scale,
            Self::ParcelGrass(grass) => config.parcel_grass_setting = *grass,
            Self::MaxAvatars { count, unlimited } => {
                config.max_avatars = *count;
                config.max_avatars_unlimited = *unlimited;
            }
            Self::Vsync(on) => config.graphics.vsync = *on,
            Self::Fog(fog) => config.graphics.fog = *fog,
            Self::SceneThreads(threads) => config.scene_threads = *threads,
            Self::ImposterDistances(distances) => {
                config.scene_imposter_distances = distances.clone()
            }
            Self::ImposterMultisample { on, amount } => {
                config.scene_imposter_multisample = *on;
                config.scene_imposter_multisample_amount = *amount;
            }
            Self::ImposterBake(bake) => config.scene_imposter_bake = *bake,
            Self::SysinfoVisible(on) => config.sysinfo_visible = *on,
            Self::SceneLogToConsole(on) => config.scene_log_to_console = *on,
            Self::SpringBones(on) => config.graphics.spring_bones = *on,
            Self::Shadows(shadows) => config.graphics.shadow_settings = *shadows,
            Self::Bloom(bloom) => config.graphics.bloom = *bloom,
        }
    }

    /// The value `config` holds in the field this one sets.
    fn read(&self, config: &AppConfig) -> Self {
        match self {
            Self::FpsTarget(_) => Self::FpsTarget(config.graphics.fps_target),
            Self::RenderScale(_) => Self::RenderScale(config.graphics.render_scale),
            Self::ParcelGrass(_) => Self::ParcelGrass(config.parcel_grass_setting),
            Self::MaxAvatars { .. } => Self::MaxAvatars {
                count: config.max_avatars,
                unlimited: config.max_avatars_unlimited,
            },
            Self::Vsync(_) => Self::Vsync(config.graphics.vsync),
            Self::Fog(_) => Self::Fog(config.graphics.fog),
            Self::SceneThreads(_) => Self::SceneThreads(config.scene_threads),
            Self::ImposterDistances(_) => {
                Self::ImposterDistances(config.scene_imposter_distances.clone())
            }
            Self::ImposterMultisample { .. } => Self::ImposterMultisample {
                on: config.scene_imposter_multisample,
                amount: config.scene_imposter_multisample_amount,
            },
            Self::ImposterBake(_) => Self::ImposterBake(config.scene_imposter_bake),
            Self::SysinfoVisible(_) => Self::SysinfoVisible(config.sysinfo_visible),
            Self::SceneLogToConsole(_) => Self::SceneLogToConsole(config.scene_log_to_console),
            Self::SpringBones(_) => Self::SpringBones(config.graphics.spring_bones),
            Self::Shadows(_) => Self::Shadows(config.graphics.shadow_settings),
            Self::Bloom(_) => Self::Bloom(config.graphics.bloom),
        }
    }

    /// The field this value sets.
    pub fn field(&self) -> ConfigField {
        match self {
            Self::FpsTarget(_) => ConfigField::Fps,
            Self::RenderScale(_) => ConfigField::RenderScale,
            Self::ParcelGrass(_) => ConfigField::Grass,
            Self::MaxAvatars { .. } => ConfigField::MaxAvatars,
            Self::Vsync(_) => ConfigField::Vsync,
            Self::Fog(_) => ConfigField::Fog,
            Self::SceneThreads(_) => ConfigField::SceneThreads,
            Self::ImposterDistances(_) => ConfigField::ImposterDistances,
            Self::ImposterMultisample { .. } => ConfigField::ImposterMultisample,
            Self::ImposterBake(_) => ConfigField::ImposterBake,
            Self::SysinfoVisible(_) => ConfigField::SysinfoVisible,
            Self::SceneLogToConsole(_) => ConfigField::SceneLogToConsole,
            Self::SpringBones(_) => ConfigField::SpringBones,
            Self::Shadows(_) => ConfigField::Shadows,
            Self::Bloom(_) => ConfigField::Bloom,
        }
    }
}

/// A field a run can override, named as `/session_graphics` and `/run_overrides` name it.
#[derive(
    Clone, Copy, PartialEq, Eq, Debug, strum_macros::EnumString, strum_macros::IntoStaticStr,
)]
#[strum(serialize_all = "snake_case")]
pub enum ConfigField {
    Fps,
    RenderScale,
    Grass,
    MaxAvatars,
    Vsync,
    Fog,
    SceneThreads,
    ImposterDistances,
    ImposterMultisample,
    ImposterBake,
    SysinfoVisible,
    SceneLogToConsole,
    SpringBones,
    Shadows,
    Bloom,
}

impl ConfigField {
    pub fn name(self) -> &'static str {
        self.into()
    }
}

/// [`NO_AVATAR_CAP`] as `"all"`, as `/avatar_demo` reports it, since JSON rounds it.
fn serialize_avatar_cap<S: serde::Serializer>(count: &usize, s: S) -> Result<S::Ok, S::Error> {
    match *count {
        NO_AVATAR_CAP => s.serialize_str("all"),
        count => s.serialize_u64(count as u64),
    }
}

/// This run's overrides, changed only through [`AppConfig`]'s methods.
#[derive(Clone, Default)]
pub struct RunOverrides(Vec<ConfigOverride>);

/// Who set a run override: Auto Graphics ends only the overrides it owns.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum OverrideOwner {
    /// Launch flags, the console and hosts.
    #[default]
    Run,
    /// The Auto Graphics controller.
    AutoGraphics,
}

/// A value for this run, who set it, and the player's value it stands in for.
#[derive(Clone, PartialEq)]
struct ConfigOverride {
    value: ConfigValue,
    player: ConfigValue,
    owner: OverrideOwner,
}

impl ConfigOverride {
    /// The field still holds the run's value. Once something else writes the field directly, that
    /// value is the player's, and is saved.
    fn holds(&self, config: &AppConfig) -> bool {
        self.value.read(config) == self.value
    }
}

/// bump to run one-time migrations of the preset-managed settings in existing configs
/// (see [`AppConfig::reset_outdated_settings`])
pub const SETTINGS_GENERATION: u32 = 7;

/// bump to run one-time migrations of saved input binding tables
/// (see [`AppConfig::migrate_inputs`])
pub const INPUTS_GENERATION: u32 = 4;

/// each quick emote with its numpad key and its top-row digit
const QUICK_EMOTE_KEYS: [(SystemAction, KeyCode, KeyCode); 10] = [
    (SystemAction::QuickEmote0, KeyCode::Numpad0, KeyCode::Digit0),
    (SystemAction::QuickEmote1, KeyCode::Numpad1, KeyCode::Digit1),
    (SystemAction::QuickEmote2, KeyCode::Numpad2, KeyCode::Digit2),
    (SystemAction::QuickEmote3, KeyCode::Numpad3, KeyCode::Digit3),
    (SystemAction::QuickEmote4, KeyCode::Numpad4, KeyCode::Digit4),
    (SystemAction::QuickEmote5, KeyCode::Numpad5, KeyCode::Digit5),
    (SystemAction::QuickEmote6, KeyCode::Numpad6, KeyCode::Digit6),
    (SystemAction::QuickEmote7, KeyCode::Numpad7, KeyCode::Digit7),
    (SystemAction::QuickEmote8, KeyCode::Numpad8, KeyCode::Digit8),
    (SystemAction::QuickEmote9, KeyCode::Numpad9, KeyCode::Digit9),
];

/// bump when the terms of use change, so every install accepts them again
pub const TERMS_VERSION: u32 = 1;

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            home_realm: None,
            home_location: None,
            homes: HashMap::new(),
            home_last_account: None,
            previous_login: None,
            guest_root_key: None,
            accepted_terms: None,
            graphics: Default::default(),
            audio: Default::default(),
            cache_bytes: 1024 * 1024 * 1024 * 10, // 10gb
            scene_threads: 4,
            scene_load_distance: 10.0,
            scene_unload_extra_distance: 10.0,
            live_scene_ring: 1,
            near_lod_ring: 3,
            far_lod_ring: 20,
            imposter_ring: *IMPOSTER_RINGS.end(),
            scene_imposter_distances: IMPOSTER_DISTANCES_NORMAL.to_vec(),
            scene_imposter_multisample: false,
            scene_imposter_multisample_amount: 0.0,
            scene_imposter_bake: SceneImposterBake::Off,
            parcel_grass_setting: Default::default(),
            landscape_distance: LandscapeDistance::default().0,
            sysinfo_visible: false,
            scene_log_to_console: false,
            max_avatars: 20,
            max_avatars_unlimited: false,
            constrain_scene_ui: false,
            left_drag_camera: false,
            allow_scene_control_override: false,
            player_settings: Default::default(),
            max_videos: 1,
            max_concurrent_remotes: 32,
            user_id: uuid::Uuid::new_v4().to_string(),
            default_permissions: Default::default(),
            realm_permissions: Default::default(),
            scene_permissions: Default::default(),
            inputs: Default::default(),
            point_at_marker_visibility: Default::default(),
            chat_bubble_visibility: Default::default(),
            chat_reactions: false,
            dm_privacy: None,
            camera_smoothing: Default::default(),
            language: None,
            bevy_variants_url: None,
            settings_generation: SETTINGS_GENERATION,
            inputs_generation: INPUTS_GENERATION,
            is_fresh_user_id: true,
            overrides: Default::default(),
        }
    }
}

impl AppConfig {
    /// True while Distant Scene Rendering is off: no imposter distances, and so no far LODs.
    pub fn distant_scenes_off(&self) -> bool {
        self.scene_imposter_distances.is_empty()
    }

    /// The streaming bands the ring settings give, each ring clamped to its setting's range:
    /// the one place the keep and start rings are worked out.
    pub fn rings(&self) -> Rings {
        let live = ring_within(self.live_scene_ring, LIVE_SCENE_RINGS);
        let near_start = ring_within(self.near_lod_ring, NEAR_LOD_RINGS);
        Rings {
            live,
            live_keep: live + 1,
            near_start,
            near_keep: near_start + 1,
            far_start: near_start.max(live) + 2,
            far: ring_within(self.far_lod_ring, FAR_LOD_RINGS),
        }
    }

    /// How many loading scenes may draw a near LOD (their own models) at once, in view and
    /// behind the camera together: the nearest in view start first, and with none free one
    /// behind the camera makes way for one in view, then one in view at least two rings farther
    /// than the newcomer, the farthest first. A near LOD's colliders take no place. The
    /// near ring gives it, so a wider ring draws more: 6, 12 and 20 at rings 2, 3 and 4, and
    /// never more than 40.
    pub fn near_lods_cap(&self) -> usize {
        let ring = usize::from(self.rings().near_start);
        (ring * (ring + 1)).min(40)
    }

    /// The ring far LODs end at: the far ring, or nearer where the imposter tiles end them. A
    /// far LOD keeps to imposter tiles of at most 2 parcels a side, and tiles of 4 start at the
    /// second imposter distance and are in use within one tile's diagonal past it: about 18
    /// parcels out on Normal and 30 on Ultra. With no tile that large, the far ring alone ends
    /// them.
    fn far_lod_edge(&self) -> u16 {
        let ring = self.rings().far;
        // the first tiles too large for a far LOD start at this distance, if the list has any
        let too_large = FAR_LOD_MAX_TILE_LEVEL + 1;
        if self.scene_imposter_distances.len() <= too_large {
            return ring;
        }
        let tile = 16.0 * (1 << too_large) as f32;
        let tiles_end = (self.scene_imposter_distances[FAR_LOD_MAX_TILE_LEVEL]
            + tile * std::f32::consts::SQRT_2)
            / 16.0;
        ring.min(tiles_end as u16)
    }

    /// How many scenes may load or show a far LOD (the asset pipeline's simplified mesh) at once,
    /// in view and behind the camera together, as [`Self::near_lods_cap`] counts near LODs: none
    /// while Distant Scene Rendering is off. Where far LODs end (`far_lod_edge`) gives
    /// it, not the far ring alone, so a ring past the edge adds none: 100, 200 and 400 at 12,
    /// 18 and 30 parcels, linear between.
    pub fn far_lods_cap(&self) -> usize {
        if self.distant_scenes_off() {
            return 0;
        }
        let edge = self.far_lod_edge() as usize;
        if edge <= 18 {
            ((50 * edge).saturating_sub(300) / 3).max(12)
        } else {
            200 + 50 * (edge - 18) / 3
        }
    }

    /// Set one band's ring, within its range, and move the others along where they would cross
    /// it, so the bands stay in order: near LODs reach past the live ring, far LODs at least two
    /// rings past the near ring, and imposters at least as far as far LODs. A ring further out
    /// than the one set is pushed out, one further in is pulled in.
    pub fn set_scene_ring(&mut self, ring: SceneRing, value: u16) {
        let imposter_was = self.imposter_ring;
        // a list given by hand or by `--impost`, not one a setting wrote, is left as it is
        let from_settings = self.imposters_from_settings();
        match ring {
            SceneRing::Live => self.live_scene_ring = value,
            SceneRing::Near => self.near_lod_ring = value,
            SceneRing::Far => self.far_lod_ring = value,
            SceneRing::Imposter => self.imposter_ring = value,
        }
        self.live_scene_ring = ring_within(self.live_scene_ring, LIVE_SCENE_RINGS);
        self.near_lod_ring = ring_within(self.near_lod_ring, NEAR_LOD_RINGS);
        self.far_lod_ring = ring_within(self.far_lod_ring, FAR_LOD_RINGS);
        self.imposter_ring = ring_within(self.imposter_ring, IMPOSTER_RINGS);

        // inwards from the ring set: every range reaches low enough for the one outside it
        if ring >= SceneRing::Imposter {
            self.far_lod_ring = self.far_lod_ring.min(self.imposter_ring);
        }
        if ring >= SceneRing::Far {
            self.near_lod_ring = self.near_lod_ring.min(self.far_lod_ring - 2);
        }
        if ring >= SceneRing::Near {
            self.live_scene_ring = self.live_scene_ring.min(self.near_lod_ring - 1);
        }
        // outwards: every range reaches high enough for the one inside it
        if ring <= SceneRing::Live {
            self.near_lod_ring = self.near_lod_ring.max(self.live_scene_ring + 1);
        }
        if ring <= SceneRing::Near {
            self.far_lod_ring = self.far_lod_ring.max(self.near_lod_ring + 2);
        }
        if ring <= SceneRing::Far {
            self.imposter_ring = self.imposter_ring.max(self.far_lod_ring);
        }

        if self.imposter_ring != imposter_was && from_settings {
            self.set_imposters(self.imposter_level());
        }
    }

    /// Whether the imposter distances are the ones the settings write: the level's list ended at
    /// the imposter ring. A list given by hand, `--impost` or `/impost` is not, and the
    /// imposter ring leaves it alone until Distant Scene Rendering is set again.
    pub fn imposters_from_settings(&self) -> bool {
        self.scene_imposter_distances
            == Self::imposters_within(self.imposter_level(), self.imposter_ring)
    }

    /// The imposter distances of Distant Scene Rendering's level, or none while it is off.
    pub fn imposter_level(&self) -> &'static [f32] {
        match self.scene_imposter_distances.first() {
            None => &[],
            Some(200.0) => &IMPOSTER_DISTANCES_ULTRA,
            _ => &IMPOSTER_DISTANCES_NORMAL,
        }
    }

    /// Write the imposter tile distances: `base` (one of the Distant Scene Rendering levels, or
    /// none for off), ended at the imposter ring. The first distance is kept whatever the ring,
    /// since it tells Normal from Ultra.
    pub fn set_imposters(&mut self, base: &[f32]) {
        self.scene_imposter_distances = Self::imposters_within(base, self.imposter_ring);
    }

    /// `base` ended at the imposter ring `ring`.
    fn imposters_within(base: &[f32], ring: u16) -> Vec<f32> {
        let ring = ring_within(ring, IMPOSTER_RINGS);
        if ring == *IMPOSTER_RINGS.end() {
            return base.to_vec();
        }
        let edge = f32::from(ring) * 16.0;
        let mut distances: Vec<f32> = base
            .iter()
            .enumerate()
            .filter(|(ix, distance)| *ix == 0 || **distance < edge)
            .map(|(_, distance)| *distance)
            .collect();
        if distances.last().is_some_and(|last| *last < edge) {
            distances.push(edge);
        }
        distances
    }

    /// How far the rings need scenes resolved, in metres: to the far corner of the outermost
    /// parcel of the widest ring in use. That is the live keep ring and, in an app with
    /// stand-ins, the near keep ring and the far ring while there are far LODs.
    pub fn ring_range(&self, stand_ins: bool) -> f32 {
        let rings = self.rings();
        let mut ring = rings.live_keep;
        if stand_ins {
            ring = ring.max(if self.far_lods_cap() > 0 {
                rings.scan()
            } else {
                rings.near_keep
            });
        }
        (f32::from(ring) + 1.0) * 16.0 * std::f32::consts::SQRT_2
    }

    /// How far imposters are needed, in metres: the last tile distance and the diagonal of the
    /// largest tile, or 0 with no imposters.
    pub fn imposter_range(&self) -> f32 {
        self.scene_imposter_distances.last().map_or(0.0, |last| {
            let tile = (1 << (self.scene_imposter_distances.len() - 1)) as f32 * 16.0;
            last + (2.0 * tile * tile).sqrt()
        })
    }

    /// Use `value` for this run only: its setting is disabled while it holds, and
    /// [`Self::save`] writes the player's value instead. A field has one override: a second
    /// value replaces the first, owner included, and ending it gives the player's value back, not
    /// the first's. The owner is [`OverrideOwner::Run`].
    pub fn override_for_run(&mut self, value: ConfigValue) {
        self.override_for_run_as(OverrideOwner::Run, value);
    }

    /// [`Self::override_for_run`], recorded as set by `owner`.
    pub fn override_for_run_as(&mut self, owner: OverrideOwner, value: ConfigValue) {
        self.forget_ended_overrides();
        let earlier = self
            .overrides
            .0
            .iter()
            .position(|o| o.value.field() == value.field())
            .map(|ix| self.overrides.0.remove(ix));
        // a second value for a field stands in for the same player value, not for the first
        let player = match earlier {
            Some(earlier) => earlier.player,
            None => value.read(self),
        };
        value.write(self);
        self.overrides.0.push(ConfigOverride {
            value,
            player,
            owner,
        });
    }

    /// End the override of `field`: it takes the player's value again.
    pub fn end_override(&mut self, field: ConfigField) {
        self.forget_ended_overrides();
        if let Some(ix) = self
            .overrides
            .0
            .iter()
            .position(|o| o.value.field() == field)
        {
            self.overrides.0.remove(ix).player.write(self);
        }
    }

    /// This run overrides `field`.
    pub fn is_overridden(&self, field: ConfigField) -> bool {
        self.overrides
            .0
            .iter()
            .any(|o| o.value.field() == field && o.holds(self))
    }

    /// `owner` set the override of `field` that still holds.
    pub fn is_overridden_by(&self, field: ConfigField, owner: OverrideOwner) -> bool {
        self.overrides
            .0
            .iter()
            .any(|o| o.value.field() == field && o.owner == owner && o.holds(self))
    }

    /// Drop the overrides something else has since written over, so none can hold again later.
    fn forget_ended_overrides(&mut self) {
        let overrides = std::mem::take(&mut self.overrides.0);
        self.overrides.0 = overrides.into_iter().filter(|o| o.holds(self)).collect();
    }

    /// Apply a change the player made (a setting, a preset): it goes to the player's values, and
    /// an override still in force keeps its value for the run, its setting still disabled.
    pub fn change_players<R>(&mut self, change: impl FnOnce(&mut AppConfig) -> R) -> R {
        self.forget_ended_overrides();
        let mut players = self.saved();
        let result = change(&mut players);
        let mut overrides = std::mem::take(&mut self.overrides.0);
        for o in overrides.iter_mut() {
            o.player = o.value.read(&players);
            o.value.write(&mut players);
        }
        players.overrides.0 = overrides;
        *self = players;
        result
    }

    /// The overrides in force: this run's value and the player's it stands in for.
    pub fn run_overrides(&self) -> impl Iterator<Item = (&ConfigValue, &ConfigValue)> {
        self.overrides
            .0
            .iter()
            .filter(|o| o.holds(self))
            .map(|o| (&o.value, &o.player))
    }

    /// This config as the config file holds it: the player's values, without this run's.
    pub fn saved(&self) -> Self {
        let mut saved = self.clone();
        for o in self.overrides.0.iter().filter(|o| o.holds(self)) {
            o.player.write(&mut saved);
        }
        saved
    }

    /// Write [`Self::saved`] to the config file.
    pub fn save(&self) {
        platform::write_config_file(&self.saved());
    }

    pub fn terms_accepted(&self) -> bool {
        self.accepted_terms.is_some_and(|v| v >= TERMS_VERSION)
    }

    /// Parse a saved config. One that fails to parse (e.g. written by a newer build) falls back
    /// to the default, keeping its user_id when that can still be read, in which case the file
    /// is left alone rather than overwritten at startup.
    pub fn from_json(json: &[u8]) -> Self {
        #[derive(Deserialize)]
        struct UserIdOnly {
            user_id: String,
        }

        match serde_json::from_slice(json) {
            Ok(config) => config,
            Err(e) => {
                warn!("failed to parse config.json: {e}");
                let mut config = Self::default();
                if let Ok(UserIdOnly { user_id }) = serde_json::from_slice(json) {
                    config.user_id = user_id;
                    config.is_fresh_user_id = false;
                }
                config
            }
        }
    }

    fn startup_home_account(&self) -> Option<String> {
        self.previous_login
            .as_ref()
            .map(|login| home_account(&login.root_address))
            .or_else(|| self.home_last_account.clone())
    }

    fn accountless_home(&self) -> Option<PinnedHome> {
        (self.home_realm.is_some() || self.home_location.is_some()).then(|| PinnedHome {
            realm: self.home_realm.clone().unwrap_or_else(default_home_realm),
            location: self.home_location.unwrap_or(IVec2::ZERO),
        })
    }

    /// The account-less home stands in until an account adopts it.
    pub fn pinned_home(&self, account: Option<&str>) -> Option<PinnedHome> {
        account
            .and_then(|account| self.homes.get(account).cloned())
            .or_else(|| self.accountless_home())
    }

    pub fn startup_home(&self) -> Option<PinnedHome> {
        self.pinned_home(self.startup_home_account().as_deref())
    }

    /// Record `account` as the one signed in: it takes the account-less home unless it has its
    /// own, and no later account inherits it. True when the config changed.
    pub fn adopt_home(&mut self, account: &str) -> bool {
        let mut changed = false;
        if let Some(home) = self.accountless_home() {
            self.homes.entry(account.to_owned()).or_insert(home);
            self.home_realm = None;
            self.home_location = None;
            changed = true;
        }
        if self.home_last_account.as_deref() != Some(account) {
            self.home_last_account = Some(account.to_owned());
            changed = true;
        }
        changed
    }

    /// The realm the engine starts in: the startup home's, else the base-domain-derived default.
    pub fn home_realm(&self) -> String {
        self.startup_home()
            .map_or_else(default_home_realm, |home| home.realm)
    }

    /// The parcel the engine starts on: the startup home's, else 0,0.
    pub fn home_location(&self) -> IVec2 {
        self.startup_home()
            .map_or(IVec2::ZERO, |home| home.location)
    }

    /// one-time migrations for configs saved with an older generation, keeping everything
    /// else. gen 1: reinitialize the preset-managed settings to the current defaults.
    /// gen 2: moved configs off an old bloom level; bloom is only on or off now (`BloomSetting`),
    /// so there is nothing left to move.
    /// gen 3: native gpu uploads became capped by default; move configs still uncapped (0).
    /// gen 4: the defaults became the Medium graphics preset; reset the settings the presets set,
    /// so every saved config lands on Medium.
    /// gen 5: Render Resolution moves in 10% steps; move a value saved between steps to its
    /// nearest step.
    /// gen 6: new defaults for the player speeds and jump heights, which now measure a jump
    /// released at once. A value still on its old default moves to the new default.
    /// gen 7: the load and unload distance settings are gone; a raised load distance becomes
    /// the widest live ring whose reach along the axes fits inside it, at most 3, and both
    /// distances go back to their defaults.
    pub fn reset_outdated_settings(&mut self) {
        if self.settings_generation >= SETTINGS_GENERATION {
            return;
        }
        let default = Self::default();
        if self.settings_generation < 1 {
            self.reset_preset_settings(&default);
        }
        if self.settings_generation < 3 && self.graphics.gpu_bytes_per_frame == 0 {
            self.graphics.gpu_bytes_per_frame = default.graphics.gpu_bytes_per_frame;
        }
        if self.settings_generation < 4 {
            self.graphics.reset_quality_preset(&default.graphics);
        }
        if self.settings_generation < 5 {
            self.graphics
                .set_render_scale_steps(self.graphics.render_scale_steps());
        }
        if self.settings_generation < 6 {
            let (saved, new) = (&mut self.player_settings, &default.player_settings);
            for (value, old, new) in [
                (&mut saved.walk_speed, 2.5, new.walk_speed),
                (&mut saved.jog_speed, 8.18, new.jog_speed),
                (&mut saved.run_speed, 11.0, new.run_speed),
                (&mut saved.jump_height, 1.9, new.jump_height),
                (&mut saved.run_jump_height, 2.95, new.run_jump_height),
            ] {
                if *value == old {
                    *value = new;
                }
            }
        }
        if self.settings_generation < 7 {
            // the load distance settings are gone: a raised one becomes the widest live ring
            // whose reach along the axes fits inside the distance
            let covering = (self.scene_load_distance / 16.0).floor() as u16;
            let mut ring = self.live_scene_ring;
            // only a value the removed slider could hold (10 to 150 m), and no further than
            // ring 3: an older build also saved `--distance`, so the value may be a launch flag's,
            // and the widest ring is left to an explicit choice
            if self.scene_load_distance > default.scene_load_distance
                && self.scene_load_distance <= 150.0
            {
                ring = ring.max(covering.min(3));
            }
            // set even when unchanged: a saved config with its rings out of order is put in
            // order here, the rings past the live ring pushed out
            self.set_scene_ring(SceneRing::Live, ring);
            self.scene_load_distance = default.scene_load_distance;
            self.scene_unload_extra_distance = default.scene_unload_extra_distance;
        }
        self.settings_generation = SETTINGS_GENERATION;
    }

    /// gen 1's list, frozen: the settings the presets managed then, load distances and avatars
    /// included. Today's preset settings are [`GraphicsSettings::reset_quality_preset`].
    fn reset_preset_settings(&mut self, default: &Self) {
        self.graphics.msaa = default.graphics.msaa;
        self.graphics.shadow_distance = default.graphics.shadow_distance;
        self.graphics.shadow_settings = default.graphics.shadow_settings;
        self.graphics.light_count = default.graphics.light_count;
        self.graphics.shadow_caster_count = default.graphics.shadow_caster_count;
        self.graphics.fog = default.graphics.fog;
        self.graphics.bloom = default.graphics.bloom;
        self.graphics.dof = default.graphics.dof;
        self.graphics.ssao = default.graphics.ssao;
        self.graphics.sky_reflections = default.graphics.sky_reflections;
        self.graphics.oob = default.graphics.oob;
        self.graphics.spring_bones = default.graphics.spring_bones;
        self.scene_load_distance = default.scene_load_distance;
        self.scene_unload_extra_distance = default.scene_unload_extra_distance;
        self.scene_imposter_distances = default.scene_imposter_distances.clone();
        self.scene_imposter_multisample = default.scene_imposter_multisample;
        self.scene_imposter_multisample_amount = default.scene_imposter_multisample_amount;
        self.parcel_grass_setting = default.parcel_grass_setting;
        self.max_avatars = default.max_avatars;
        self.max_videos = default.max_videos;
    }

    /// migrate saved input tables: replace bindings still on changed old defaults
    /// (generation 1: RollLeft/RollRight KeyT/KeyG freed for ChatPanel/Gallery, quick emotes
    /// moved off the Action 3-6 digits onto the numpad; generation 2: the microphone moved
    /// from KeyV to KeyT and ChatPanel lost KeyT; generation 3: Gallery moved from KeyG to
    /// KeyK; generation 4: quick emotes also take their top-row digit), and add
    /// defaults for any actions the saved table doesn't mention
    pub fn migrate_inputs(&mut self) {
        if self.inputs_generation < 1 {
            for (action, bindings) in self.inputs.0.iter_mut() {
                let (old_default, new_default) = match action {
                    Action::System(SystemAction::RollLeft) => (KeyCode::KeyT, None),
                    Action::System(SystemAction::RollRight) => (KeyCode::KeyG, None),
                    Action::System(SystemAction::QuickEmote0) => {
                        (KeyCode::Digit0, Some(KeyCode::Numpad0))
                    }
                    Action::System(SystemAction::QuickEmote1) => {
                        (KeyCode::Digit1, Some(KeyCode::Numpad1))
                    }
                    Action::System(SystemAction::QuickEmote2) => {
                        (KeyCode::Digit2, Some(KeyCode::Numpad2))
                    }
                    Action::System(SystemAction::QuickEmote3) => {
                        (KeyCode::Digit3, Some(KeyCode::Numpad3))
                    }
                    Action::System(SystemAction::QuickEmote4) => {
                        (KeyCode::Digit4, Some(KeyCode::Numpad4))
                    }
                    Action::System(SystemAction::QuickEmote5) => {
                        (KeyCode::Digit5, Some(KeyCode::Numpad5))
                    }
                    Action::System(SystemAction::QuickEmote6) => {
                        (KeyCode::Digit6, Some(KeyCode::Numpad6))
                    }
                    Action::System(SystemAction::QuickEmote7) => {
                        (KeyCode::Digit7, Some(KeyCode::Numpad7))
                    }
                    Action::System(SystemAction::QuickEmote8) => {
                        (KeyCode::Digit8, Some(KeyCode::Numpad8))
                    }
                    Action::System(SystemAction::QuickEmote9) => {
                        (KeyCode::Digit9, Some(KeyCode::Numpad9))
                    }
                    _ => continue,
                };
                if *bindings == [InputIdentifier::Key(old_default)] {
                    *bindings = new_default.map(InputIdentifier::Key).into_iter().collect();
                }
            }
        }
        if self.inputs_generation < 2 {
            let t = InputIdentifier::Key(KeyCode::KeyT);
            let v = InputIdentifier::Key(KeyCode::KeyV);
            let is = |action: &Action, system: SystemAction| *action == Action::System(system);
            let bindings_of = |system: SystemAction| {
                self.inputs
                    .0
                    .iter()
                    .find(|(action, _)| is(action, system))
                    .map(|(_, bindings)| bindings.as_slice())
            };
            // the microphone takes T when it is still on its old default (or has no row yet, so
            // the default merges in below) and no action other than the chat panel's old default
            // holds T; otherwise one press would fire both
            let chat_panel_on_t = bindings_of(SystemAction::ChatPanel) == Some(&[t][..]);
            let mic_on_old_default = bindings_of(SystemAction::Microphone).is_none_or(|b| b == [v]);
            // the rows that may hold T after the move: the microphone's, and the chat panel's old
            // default, which gives it up
            let gives_way = |action: &Action| {
                is(action, SystemAction::Microphone)
                    || (is(action, SystemAction::ChatPanel) && chat_panel_on_t)
            };
            let t_taken = self
                .inputs
                .0
                .iter()
                .any(|(action, bindings)| !gives_way(action) && bindings.contains(&t));
            // the chat panel gives up T only for the microphone: a player who moved the
            // microphone elsewhere keeps T on the chat panel
            if mic_on_old_default && !t_taken {
                for (action, bindings) in self.inputs.0.iter_mut() {
                    if is(action, SystemAction::ChatPanel) && *bindings == [t] {
                        bindings.clear();
                    } else if is(action, SystemAction::Microphone) {
                        *bindings = vec![t];
                    }
                }
            }
        }
        if self.inputs_generation < 3 {
            let g = InputIdentifier::Key(KeyCode::KeyG);
            let k = InputIdentifier::Key(KeyCode::KeyK);
            let gallery = Action::System(SystemAction::Gallery);
            // the gallery takes K only when no other action holds it; otherwise one press
            // would fire both
            let k_taken = self
                .inputs
                .0
                .iter()
                .any(|(action, bindings)| *action != gallery && bindings.contains(&k));
            if !k_taken {
                for (action, bindings) in self.inputs.0.iter_mut() {
                    if *action == gallery && *bindings == [g] {
                        *bindings = vec![k];
                    }
                }
            }
        }
        if self.inputs_generation < 4 {
            let defaults = InputMapSerialized::default().0;
            for (emote, numpad, digit) in QUICK_EMOTE_KEYS {
                let emote = Action::System(emote);
                let numpad = InputIdentifier::Key(numpad);
                let digit = InputIdentifier::Key(digit);
                // a quick emote still on its numpad default takes the digit too, unless an
                // action that does not share the digit by default holds it; otherwise one
                // press would fire both. The scene actions on the digits 1 to 4 share them:
                // a quick emote plays only while the emotes wheel is open, and scenes get
                // neither edge of a key pressed while it is
                let digit_taken = self.inputs.0.iter().any(|(action, bindings)| {
                    *action != emote
                        && bindings.contains(&digit)
                        && !defaults.iter().any(|(default_action, default_bindings)| {
                            default_action == action && default_bindings.contains(&digit)
                        })
                });
                if digit_taken {
                    continue;
                }
                for (action, bindings) in self.inputs.0.iter_mut() {
                    if *action == emote && *bindings == [numpad] {
                        bindings.push(digit);
                    }
                }
            }
        }
        self.inputs_generation = self.inputs_generation.max(INPUTS_GENERATION);
        // ShowProfile is legacy (see the SystemAction variant): drop saved rows so the dead
        // action neither lingers in tables nor resurfaces anywhere.
        self.inputs
            .0
            .retain(|(action, _)| *action != Action::System(SystemAction::ShowProfile));
        // A merged default leaves out inputs the user gave another action, or one press would
        // fire both. Inputs the defaults share on purpose still merge.
        let defaults = InputMapSerialized::default().0;
        let chosen: HashSet<InputIdentifier> = self
            .inputs
            .0
            .iter()
            .flat_map(|(action, bindings)| {
                let own = defaults
                    .iter()
                    .find(|(default_action, _)| default_action == action)
                    .map(|(_, default_bindings)| default_bindings.as_slice())
                    .unwrap_or_default();
                bindings.iter().filter(move |id| !own.contains(id)).copied()
            })
            .collect();
        for (action, bindings) in defaults {
            if !self
                .inputs
                .0
                .iter()
                .any(|(existing, _)| *existing == action)
            {
                let bindings = bindings
                    .into_iter()
                    .filter(|id| !chosen.contains(id))
                    .collect();
                self.inputs.0.push((action, bindings));
            }
        }
        // fixed bindings can never be removed — re-add any a saved table has lost.
        for (action, id) in crate::inputs::FIXED_BINDINGS {
            match self.inputs.0.iter_mut().find(|(a, _)| *a == action) {
                Some((_, bindings)) => {
                    if !bindings.contains(&id) {
                        bindings.push(id);
                    }
                }
                None => self.inputs.0.push((action, vec![id])),
            }
        }
    }

    pub fn get_permission(
        &self,
        ty: PermissionType,
        realm: impl AsRef<str>,
        scene: impl AsRef<str>,
        is_portable: bool,
    ) -> PermissionValue {
        self.scene_permissions
            .get(scene.as_ref())
            .and_then(|map| map.get(&ty))
            .or_else(|| {
                if !is_portable {
                    self.realm_permissions
                        .get(realm.as_ref())
                        .and_then(|map| map.get(&ty))
                } else {
                    None
                }
            })
            .or_else(|| self.default_permissions.get(&ty))
            .copied()
            .unwrap_or_else(|| Self::default_permission(ty))
    }

    pub const fn default_permission(ty: PermissionType) -> PermissionValue {
        match ty {
            PermissionType::MovePlayer
            | PermissionType::ForceCamera
            | PermissionType::PlayEmote
            | PermissionType::SetLocomotion
            | PermissionType::HideAvatarsNametags
            | PermissionType::DisableVoice
            | PermissionType::OpenExplorerUi
            | PermissionType::Fetch
            | PermissionType::Websocket => PermissionValue::Allow,
            _ => PermissionValue::Ask,
        }
    }
}

/// The `fps_target` meaning no cap (Max).
pub const UNCAPPED_FPS: usize = 999;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct GraphicsSettings {
    pub vsync: bool,
    pub log_fps: bool,
    pub msaa: AaSetting,
    pub fps_target: usize,
    pub shadow_distance: f32,
    pub shadow_settings: ShadowSetting,
    pub light_count: usize,
    pub shadow_caster_count: usize,
    pub window: WindowSetting,
    // removed until bevy window resizing bugs are fixed
    // pub fullscreen_res: FullscreenResSetting,
    pub fog: FogSetting,
    pub bloom: BloomSetting,
    pub dof: DofSetting,
    pub ssao: SsaoSetting,
    pub sky_reflections: SkyReflectionSetting,
    pub oob: f32,
    pub ambient_brightness: i32,
    /// draw the dark edge outline around avatars
    pub avatar_outline: bool,
    /// show a hologram ghost where an avatar is still loading
    pub avatar_ghosts: bool,
    /// swing the extra bones of wearables (hair, tails, capes) on the nearest avatars
    pub spring_bones: bool,
    /// bytes of throttled asset uploads to the gpu per frame; 0 = unlimited
    pub gpu_bytes_per_frame: usize,
    /// share of the window's device pixels the world renders at, upscaled to the window with FSR
    /// (`visuals::upscale`); the UI stays at full resolution
    pub render_scale: f32,
    /// let the explorer lower shadows, the render scale and bloom for the session while that
    /// shortens a frame over its target (`visuals::auto_graphics`); never saved into the others
    pub auto_graphics: bool,
    /// draw the lens flare of the sun by day and of the moon at night (`visuals::lens_flare`)
    pub lens_flare: bool,
}

/// The ambient brightness setting at which the Trilight ambient is the sky preset's
/// (visuals::sky_envmap).
pub const AMBIENT_BRIGHTNESS_DEFAULT: i32 = 50;

impl GraphicsSettings {
    /// Render Resolution steps in a render scale of 1: one step is 10%.
    pub const RENDER_SCALE_STEPS: i32 = 10;
    /// The lowest Render Resolution a player can choose, in steps (50%). Hosts may go lower for
    /// the run ([`MIN_HOST_RENDER_SCALE`]).
    pub const MIN_PLAYER_RENDER_SCALE_STEPS: i32 = 5;

    /// The saved render scale at its nearest Render Resolution step within the player's range.
    pub fn render_scale_steps(&self) -> i32 {
        ((self.render_scale * Self::RENDER_SCALE_STEPS as f32).round() as i32).clamp(
            Self::MIN_PLAYER_RENDER_SCALE_STEPS,
            Self::RENDER_SCALE_STEPS,
        )
    }

    pub fn set_render_scale_steps(&mut self, steps: i32) {
        self.render_scale = steps as f32 / Self::RENDER_SCALE_STEPS as f32;
    }
}

/// The defaults are the Medium graphics preset, the one a new install gets: the HUD's Graphics
/// Preset (`react-web/bridge-scene/src/domains/graphicsPresets.ts`) reads Medium off each
/// setting's published default.
impl Default for GraphicsSettings {
    fn default() -> Self {
        Self {
            // the browser paces the web build to the display, whatever this says
            vsync: !cfg!(target_arch = "wasm32"),
            log_fps: !cfg!(target_arch = "wasm32"),
            // FXAA, not MSAA, so depth of field stays on (see `DofSetting::apply_to_camera`)
            msaa: AaSetting::FxaaHigh,
            fps_target: 60,
            // one cascade on the 2048 map (`visuals`), so a short distance keeps its texels small
            shadow_distance: 20.0,
            // one cascade
            shadow_settings: ShadowSetting::Low,
            light_count: 6,
            // spot light shadows within 20 m
            shadow_caster_count: 3,
            window: WindowSetting::Windowed,
            // fullscreen_res: FullscreenResSetting(UVec2::new(1280,720)),
            fog: FogSetting::On,
            bloom: BloomSetting::On,
            dof: DofSetting::High,
            ssao: SsaoSetting::Off,
            sky_reflections: SkyReflectionSetting::High,
            oob: 2.0,
            ambient_brightness: AMBIENT_BRIGHTNESS_DEFAULT,
            avatar_outline: true,
            avatar_ghosts: true,
            spring_bones: false,
            gpu_bytes_per_frame: 10_000_000,
            render_scale: 1.0,
            auto_graphics: false,
            lens_flare: true,
        }
    }
}

impl GraphicsSettings {
    /// Set every setting the HUD's Graphics Preset sets to `preset`'s value, keeping the rest.
    pub fn reset_quality_preset(&mut self, preset: &Self) {
        self.vsync = preset.vsync;
        self.fps_target = preset.fps_target;
        self.render_scale = preset.render_scale;
        self.msaa = preset.msaa;
        self.bloom = preset.bloom;
        self.avatar_outline = preset.avatar_outline;
        self.shadow_settings = preset.shadow_settings;
        self.shadow_distance = preset.shadow_distance;
        self.light_count = preset.light_count;
        self.shadow_caster_count = preset.shadow_caster_count;
        self.lens_flare = preset.lens_flare;
        self.dof = preset.dof;
        self.ssao = preset.ssao;
        self.fog = preset.fog;
        self.sky_reflections = preset.sky_reflections;
    }
}

/// The lowest render scale a host can set for a run ([`ConfigValue::RenderScale`]). It is below
/// the player's Render Resolution floor (50%) on purpose: a player needs the world sharp enough
/// to play in, while a host such as the editor on a weak machine may trade more sharpness for
/// frame rate.
pub const MIN_HOST_RENDER_SCALE: f32 = 0.25;

/// The value of "no cap" in a Max Avatars count.
pub const NO_AVATAR_CAP: usize = usize::MAX;

impl AppConfig {
    /// No cap when Unlimited Avatars is on, else the Max Avatars count.
    pub fn avatar_cap(&self) -> usize {
        if self.max_avatars_unlimited {
            NO_AVATAR_CAP
        } else {
            self.max_avatars
        }
    }

    /// The frame rate the explorer paces to: the target, and with VSync on no faster than the
    /// monitor. VSync only removes tearing, so a lower target still applies, and Max
    /// ([`UNCAPPED_FPS`]) means the monitor's rate. `refresh_hz`, when known, is the monitor's
    /// rate rounded up past it (60 Hz gives 61), so at the monitor's rate VSync, not the pacer's
    /// sleep, sets the frame time.
    pub fn paced_fps(&self, refresh_hz: Option<usize>) -> usize {
        let target = self.graphics.fps_target;
        match refresh_hz {
            Some(refresh) if self.graphics.vsync && (target == 0 || refresh <= target + 1) => {
                refresh
            }
            _ => target,
        }
    }

    /// [`Self::paced_fps`] as the debug panel shows it: when VSync sets the rate, the monitor's
    /// rate (60 for a 60 Hz monitor, not the pacer's 61).
    pub fn shown_fps(&self, refresh_hz: Option<usize>) -> usize {
        let fps = self.paced_fps(refresh_hz);
        if self.graphics.vsync && refresh_hz == Some(fps) {
            fps.saturating_sub(1)
        } else {
            fps
        }
    }
}

#[derive(Debug)]
pub enum AudioType {
    Voice,
    Scene,
    System,
    Avatar,
}

// a field missing from a saved config takes its default (a failed parse resets the whole config)
#[derive(Resource, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct AudioSettings {
    pub master: i32, // 0-100
    /// nearby players' voices
    pub voice: i32,
    /// private calls and community voice streams
    pub voice_chat: i32,
    /// scenes' music and sound effects
    pub scene: i32,
    /// scenes' video players, audio streams and livestreams
    pub streaming: i32,
    pub system: i32,
    pub avatar: i32,
    /// Whether [`Self::microphone_focus`] passes the client window's focus through.
    pub mute_mic_in_background: bool,
    /// "Hear others": off is nearby voice off by the player's choice. Nobody nearby is heard and
    /// the nearby mic stays closed. Calls are unaffected.
    pub hear_nearby_voice: bool,
    /// The chosen audio input's device id; `None` uses the system default.
    pub microphone: Option<String>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            master: 100,
            voice: 100,
            voice_chat: 100,
            scene: 100,
            streaming: 100,
            system: 100,
            avatar: 100,
            mute_mic_in_background: true,
            hear_nearby_voice: true,
            microphone: None,
        }
    }
}

impl AudioSettings {
    /// `focus` while `mute_mic_in_background` is on, `Focused` while it is off.
    pub const fn microphone_focus(&self, focus: ClientWindowFocus) -> ClientWindowFocus {
        if self.mute_mic_in_background {
            focus
        } else {
            ClientWindowFocus::Focused
        }
    }
    pub fn voice(&self) -> f32 {
        if !self.hear_nearby_voice {
            return 0.0;
        }
        (self.voice * self.master) as f32 / 10_000.0
    }
    pub fn voice_chat(&self) -> f32 {
        (self.voice_chat * self.master) as f32 / 10_000.0
    }
    pub fn scene(&self) -> f32 {
        (self.scene * self.master) as f32 / 10_000.0
    }
    pub fn streaming(&self) -> f32 {
        (self.streaming * self.master) as f32 / 10_000.0
    }
    pub fn system(&self) -> f32 {
        (self.system * self.master) as f32 / 10_000.0
    }
    pub fn avatar(&self) -> f32 {
        (self.avatar * self.master) as f32 / 10_000.0
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShadowSetting {
    Off,
    /// one cascade, hardware 2x2 filtering
    Low,
    /// four soft cascades
    High,
}

/// The far bounds of High's first three cascades, as fractions of the shadow distance.
pub const SUN_CASCADE_4_SPLITS: [f32; 3] = [0.102, 0.282, 0.474];
/// How far from the player a spot light can cast shadows, in metres.
pub const SPOT_SHADOW_MAX_DISTANCE: f32 = 20.0;
pub const MIN_CASCADE: f32 = 0.1;
/// How far Low's one cascade reaches, in metres, whatever the shadow distance: past it the
/// 2048 map's texels are too large to hold an avatar's shadow (see decisions.md).
pub const SUN_LOW_MAX_DISTANCE: f32 = 40.0;

/// A light with its own cascades (the lobby stage's key light): the shadow settings only turn its
/// shadows on or off.
#[derive(Component)]
pub struct StageLight;

/// A light that never casts shadows (a photo booth's key light): the shadow settings leave it
/// alone.
#[derive(Component)]
pub struct ShadowlessLight;

/// The sun's cascades for a quality and a shadow distance, `None` when it casts no shadows. Low's
/// one cascade stops at `SUN_LOW_MAX_DISTANCE`.
pub fn sun_cascades(setting: ShadowSetting, distance: f32) -> Option<CascadeShadowConfig> {
    if distance <= 0.0 {
        return None;
    }
    let far = distance.max(MIN_CASCADE + f32::EPSILON);
    let bounds = match setting {
        ShadowSetting::Off => return None,
        ShadowSetting::Low => vec![far.min(SUN_LOW_MAX_DISTANCE)],
        ShadowSetting::High => {
            let mut previous = MIN_CASCADE;
            SUN_CASCADE_4_SPLITS
                .iter()
                .map(|split| (f64::from(*split) * f64::from(far)) as f32)
                .chain([far])
                .map(|bound| {
                    // bounds must increase strictly, even for a distance under the minimum
                    previous = bound.max(previous + f32::EPSILON);
                    previous
                })
                .collect()
        }
    };
    Some(CascadeShadowConfig {
        bounds,
        overlap_proportion: 0.2,
        minimum_distance: MIN_CASCADE,
    })
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum AaSetting {
    Off,
    FxaaLow,
    FxaaHigh,
    Msaa2x,
    Msaa4x,
    Msaa8x,
}

impl AaSetting {
    pub fn is_msaa(self) -> bool {
        matches!(self, Self::Msaa2x | Self::Msaa4x | Self::Msaa8x)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowSetting {
    #[cfg(not(target_arch = "wasm32"))]
    Fullscreen,
    Windowed,
    Borderless,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct FullscreenResSetting(pub UVec2);

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum FogSetting {
    Off,
    #[serde(alias = "Basic", alias = "Atmospheric")]
    On,
}

/// Bloom is on or off. A saved config may name one of the two levels there used to be: both
/// read as on. On is saved as `High`, the old level it draws, so an older client reads it.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum BloomSetting {
    Off,
    #[serde(rename = "High", alias = "Low", alias = "On")]
    On,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum DofSetting {
    Off,
    Low,
    High,
}

#[derive(Component)]
// (sensor height, extra focal distance)
pub struct DofConfig {
    pub default_sensor_height: f32,
    pub extra_focal_distance: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum SsaoSetting {
    Off,
    Low,
    High,
}

/// The sky environment map: the sky's reflections and ambient light.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum SkyReflectionSetting {
    /// one colour per direction: sky, horizon and ground
    Low,
    /// filtered reflections of the sky
    High,
}

#[derive(Debug)]
pub enum AudioDecoderError {
    StreamClosed,
    Other(String),
}

#[derive(Resource)]
pub struct SceneLoadDistance {
    /// Negative in an app that loads nothing by player position.
    pub load: f32,
    pub unload: f32, // additional
    pub load_imposter: f32,
    /// How far the rings need scenes resolved ([`AppConfig::ring_range`]); 0 in an app that
    /// loads nothing by ring.
    pub ring: f32,
    /// Whether this app runs the stand-ins, whose rings the radius then covers too: set once
    /// where the app is built.
    pub stand_ins: bool,
}

impl SceneLoadDistance {
    /// Write the two distances the scene loading settings give: every ring setting and
    /// Distant Scene Rendering call it when they change.
    pub fn set_setting_ranges(&mut self, config: &AppConfig) {
        self.load_imposter = config.imposter_range();
        self.set_ring(config);
    }

    /// Write the ring radius: what the rings of this app need, or 0 while a negative load
    /// distance (`--distance -1`, `/scene_distance -1`) turns loading by position off.
    pub fn set_ring(&mut self, config: &AppConfig) {
        self.ring = if self.load < 0.0 {
            0.0
        } else {
            config.ring_range(self.stand_ins)
        };
    }
}

/// The landscape distance in metres: how far the hills are displaced and the cliffs and the sea
/// are drawn, and, up to 180 m, how far grass grows. Set from the config's `landscape_distance`
/// at startup ([`LandscapeDistance::from_config`]).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct LandscapeDistance(pub f32);

impl LandscapeDistance {
    pub const MIN: f32 = 500.0;
    pub const MAX: f32 = 7000.0;

    /// The config's value held to [`Self::MIN`]..=[`Self::MAX`]; a value that is not a number
    /// gives the default.
    pub fn from_config(metres: f32) -> Self {
        if metres.is_nan() {
            Self::default()
        } else {
            Self(metres.clamp(Self::MIN, Self::MAX))
        }
    }
}

impl Default for LandscapeDistance {
    fn default() -> Self {
        Self(1000.0)
    }
}

#[derive(Debug)]
pub struct IVec2Arg(pub IVec2);

impl FromStr for IVec2Arg {
    type Err = ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut chars = s.chars().peekable();

        let skip = |chars: &mut std::iter::Peekable<std::str::Chars>, numeric: bool| {
            while numeric
                == chars
                    .peek()
                    .map_or(!numeric, |c| c.is_numeric() || *c == '-')
            {
                chars.next();
            }
        };

        let parse = |chars: &std::iter::Peekable<std::str::Chars>| {
            chars
                .clone()
                .take_while(|c| c.is_numeric() || *c == '-')
                .collect::<String>()
                .parse::<i32>()
        };

        skip(&mut chars, false);
        let x = parse(&chars)?;
        skip(&mut chars, true);
        skip(&mut chars, false);
        let y = parse(&chars)?;

        Ok(IVec2Arg(IVec2::new(x, y)))
    }
}

// scene metadata
#[derive(Deserialize, Debug, Clone)]
pub struct SpawnPosition {
    x: serde_json::Value,
    y: serde_json::Value,
    z: serde_json::Value,
}

impl SpawnPosition {
    pub fn bounding_box(&self) -> (Vec3, Vec3) {
        let parse_val = |v: &serde_json::Value| -> Option<Range<f32>> {
            if let Some(val) = v.as_f64() {
                Some(val as f32..val as f32)
            } else if let Some(array) = v.as_array() {
                if let Some(mut start) = array.first().and_then(|s| s.as_f64()) {
                    let mut end = array.get(1).and_then(|e| e.as_f64()).unwrap_or(start);
                    if end < start {
                        (start, end) = (end, start);
                    }
                    Some(start as f32..end as f32)
                } else {
                    None
                }
            } else {
                None
            }
        };

        let x = parse_val(&self.x).unwrap_or(0.0..16.0);
        let y = parse_val(&self.y).unwrap_or(0.0..0.0);
        let z = parse_val(&self.z).unwrap_or(0.0..16.0);

        (
            Vec3::new(x.start, y.start, z.start),
            Vec3::new(x.end, y.end, z.end),
        )
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct SpawnPoint {
    pub name: Option<String>,
    #[serde(default)]
    pub default: bool,
    pub position: SpawnPosition,
    /// `cameraTarget`: the point, relative to the scene's base parcel, the player faces on
    /// landing here. Kept as raw json so a value of another shape never fails the scene.json;
    /// read through [`SpawnPoint::camera_target`].
    #[serde(default, rename = "cameraTarget")]
    camera_target: Option<serde_json::Value>,
}

impl SpawnPoint {
    /// The `cameraTarget` in Decentraland scene coordinates, or None when it is absent or is not
    /// an object with finite numeric `x`, `y` and `z`.
    pub fn camera_target(&self) -> Option<Vec3> {
        let target = self.camera_target.as_ref()?;
        let axis = |key: &str| {
            target
                .get(key)?
                .as_f64()
                .map(|v| v as f32)
                .filter(|v| v.is_finite())
        };
        Some(Vec3::new(axis("x")?, axis("y")?, axis("z")?))
    }
}

#[derive(Deserialize, Debug)]
pub struct SceneMetaScene {
    pub base: String,
    pub parcels: Vec<String>,
}

#[derive(Deserialize, Debug)]
pub struct SceneDisplay {
    pub title: Option<String>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SkyboxConfig {
    pub fixed_time: Option<f32>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SceneMeta {
    pub owner: Option<String>,
    pub display: Option<SceneDisplay>,
    pub main: String,
    pub scene: SceneMetaScene,
    pub runtime_version: Option<String>,
    pub spawn_points: Option<Vec<SpawnPoint>>,
    pub skybox_config: Option<SkyboxConfig>,
    pub authoritative_multiplayer: Option<bool>,
    /// `featureToggles`: a host scene's switches, of which `portableExperiences`
    /// ([`PortableExperiencesToggle`]) and `nearbyVoiceChat` are read. Kept as raw json so a value of another shape never
    /// fails the scene.json.
    pub feature_toggles: Option<serde_json::Value>,
    /// `isPortableExperience`. Kept as raw json so a value of another shape never fails the
    /// scene.json.
    pub is_portable_experience: Option<serde_json::Value>,
}

impl SceneMeta {
    /// `isPortableExperience: true`, however the scene was loaded.
    pub fn declares_portable_experience(&self) -> bool {
        self.is_portable_experience
            .as_ref()
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    /// What this scene says about portable experiences while the player stands in it.
    pub fn portable_experiences_toggle(&self) -> PortableExperiencesToggle {
        self.feature_toggles
            .as_ref()
            .and_then(|toggles| toggles.get("portableExperiences"))
            .and_then(serde_json::Value::as_str)
            .map(|value| value.parse().unwrap_or_default())
            .unwrap_or_default()
    }

    /// Whether nearby voice stays on while the player stands in this scene: `nearbyVoiceChat`
    /// absent, not a string, empty or `enabled` (any case); any other string turns it off.
    pub fn nearby_voice_chat_enabled(&self) -> bool {
        self.feature_toggles
            .as_ref()
            .and_then(|toggles| toggles.get("nearbyVoiceChat"))
            .and_then(serde_json::Value::as_str)
            .is_none_or(|value| value.is_empty() || value.eq_ignore_ascii_case("enabled"))
    }
}

/// A host scene's `featureToggles.portableExperiences`: whether portable experiences run (and
/// show their UI) while the player is inside the scene. Anything but `disabled` lets them run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PortableExperiencesToggle {
    #[default]
    Enabled,
    Disabled,
    HideUi,
}

impl std::str::FromStr for PortableExperiencesToggle {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "enabled" => Ok(Self::Enabled),
            "disabled" => Ok(Self::Disabled),
            "hideui" => Ok(Self::HideUi),
            _ => Err(()),
        }
    }
}

#[derive(Component)]
pub struct NearbyVoiceDisabled;

/// On the scene whose request to turn nearby voice off the player is visiting: the answer of
/// the `DisableVoice` permission, `None` until there is one. Removed when the player leaves.
#[derive(Component)]
pub struct VoiceOffAnswer(pub Option<bool>);

/// Whether a scene's files are named by their path on this machine: a local dev server's
/// `b64-<base64(absolute path and machine id)>` hashes.
pub fn names_local_file_paths(scene_hash: &str) -> bool {
    scene_hash.starts_with("b64-")
}

/// On the primary player while a scene plays a clip on it from a scene served by a local dev
/// server ([`names_local_file_paths`]): the clip, by its scene and content hash, and the answer
/// of the `SendLocalFilePaths` permission for it, which only a portable's clip is asked for.
/// Until that is a yes, the clip, its sounds and its seek go out to no other player.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct LocalFilePathsClip {
    pub scene: Entity,
    pub content_hash: String,
    pub answer: PermissionState,
}

/// On the root of a scene loaded as a portable experience whose scene.json also declares
/// `isPortableExperience: true`: the only scenes whose `MapPin`s are read.
#[derive(Component)]
pub struct ReadsMapPins;

pub trait PermissionStrings {
    fn active(&self) -> &str;
    fn passive(&self) -> &str;
    fn title(&self) -> &str;
    fn request(&self) -> String;
    fn on_success(&self, portable: Option<&str>, additional: Option<&str>) -> String;

    fn on_fail(&self, portable: Option<&str>) -> String;
    fn description(&self) -> String;
}

impl PermissionStrings for PermissionType {
    fn title(&self) -> &str {
        match self {
            PermissionType::MovePlayer => "Move Avatar",
            PermissionType::ForceCamera => "Force Camera",
            PermissionType::PlayEmote => "Play Emote",
            PermissionType::SetLocomotion => "Set Locomotion",
            PermissionType::HideAvatarsNametags => {
                "Hide Avatars and/or Nametags, and/or disables Passports"
            }
            PermissionType::DisableVoice => "Disable Voice",
            PermissionType::Teleport => "Teleport",
            PermissionType::ChangeRealm => "Change Realm",
            PermissionType::SpawnPortable => "Spawn Portable Experience",
            PermissionType::KillPortables => "Manage Portable Experiences",
            PermissionType::Web3 => "Web3 Transaction",
            PermissionType::Fetch => "Fetch Data",
            PermissionType::Websocket => "Open Websocket",
            PermissionType::OpenUrl => "Open Url",
            PermissionType::CopyToClipboard => "Copy to Clipboard",
            PermissionType::OpenExplorerUi => "Open Explorer Menu or Item Purchase",
            PermissionType::SendLocalFilePaths => "Send Local File Paths",
        }
    }

    fn request(&self) -> String {
        format!("The scene wants permission to {}", self.passive())
    }

    fn description(&self) -> String {
        format!(
            "This permission is requested when scene attempts to {}",
            self.passive()
        )
    }

    fn on_success(&self, portable: Option<&str>, additional: Option<&str>) -> String {
        format!(
            "{} is {}{}(click to manage)",
            match portable {
                Some(portable) => format!("The portable scene {portable}"),
                None => "The scene".to_owned(),
            },
            self.active(),
            additional
                .map(|add| format!(": {add} "))
                .unwrap_or_default(),
        )
    }
    fn on_fail(&self, portable: Option<&str>) -> String {
        format!(
            "{} was blocked from {} (click to manage)",
            match portable {
                Some(portable) => format!("The portable scene {portable}"),
                None => "The scene".to_owned(),
            },
            self.active()
        )
    }

    fn passive(&self) -> &str {
        match self {
            PermissionType::MovePlayer => "move your avatar within the scene bounds",
            PermissionType::ForceCamera => "temporarily change the camera view",
            PermissionType::PlayEmote => "make your avatar perform an emote",
            PermissionType::SetLocomotion => "temporarily modify your avatar's locomotion settings",
            PermissionType::HideAvatarsNametags => {
                "temporarily hide player avatars and/or nametags, and/or disables passports"
            }
            PermissionType::DisableVoice => "temporarily disable voice chat",
            PermissionType::Teleport => "teleport you to a new location",
            PermissionType::ChangeRealm => "move you to a new realm",
            PermissionType::SpawnPortable => "spawn a portable experience",
            PermissionType::KillPortables => "manage your active portable experiences",
            PermissionType::Web3 => "initiate a web3 transaction with your wallet",
            PermissionType::Fetch => "fetch data from a remote server",
            PermissionType::Websocket => "open a web socket to communicate with a remote server",
            PermissionType::OpenUrl => "open a url in your browser",
            PermissionType::CopyToClipboard => "copy text into the clipboard",
            PermissionType::OpenExplorerUi => {
                "open an explorer menu panel (map, backpack, settings, ...) or the purchase confirmation for an item"
            }
            PermissionType::SendLocalFilePaths => {
                "send other players the paths of its files on this computer"
            }
        }
    }

    fn active(&self) -> &str {
        match self {
            PermissionType::MovePlayer => "moving your avatar",
            PermissionType::ForceCamera => "enforcing the camera view",
            PermissionType::PlayEmote => "making your avatar perform an emote",
            PermissionType::SetLocomotion => "enforcing your locomotion settings",
            PermissionType::HideAvatarsNametags => {
                "hiding some avatars and/or nametags, and/or disables passports"
            }
            PermissionType::DisableVoice => "disabling voice communications",
            PermissionType::Teleport => "teleporting you to a new location",
            PermissionType::ChangeRealm => "teleporting you to a new realm",
            PermissionType::SpawnPortable => "spawning a portable experience",
            PermissionType::KillPortables => "managing your active portables",
            PermissionType::Web3 => "initiating a web3 transaction",
            PermissionType::Fetch => "fetching remote data",
            PermissionType::Websocket => "opening a websocket",
            PermissionType::OpenUrl => "opening a url in your browser",
            PermissionType::CopyToClipboard => "copying text into the clipboard",
            PermissionType::OpenExplorerUi => {
                "opening an explorer menu panel or an item's purchase confirmation"
            }
            PermissionType::SendLocalFilePaths => {
                "sending other players the paths of its files on this computer"
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Event)]
#[serde(rename_all = "camelCase")]
pub struct PermissionUsed {
    pub ty: PermissionType,
    pub additional: Option<String>,
    pub scene: String,
    pub was_allowed: bool,
    /// `None` for a use: the scene asked and was allowed or refused. `Some` reports instead that
    /// what the permission allows started (`true`) or stopped (`false`) acting on the player,
    /// such as a camera the scene holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_force: Option<bool>,
}

#[derive(Resource)]
pub struct ActiveDialog(Arc<Semaphore>);

impl Default for ActiveDialog {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(1)))
    }
}

impl ActiveDialog {
    pub fn try_acquire(&self) -> Option<DialogPermit> {
        self.0
            .clone()
            .try_acquire_owned()
            .ok()
            .map(|p| DialogPermit { _p: Some(p) })
    }

    pub fn in_use(&self) -> bool {
        self.0.available_permits() == 0
    }
}

#[derive(Component)]
pub struct DialogPermit {
    _p: Option<OwnedSemaphorePermit>,
}

impl DialogPermit {
    pub fn take(&mut self) -> Self {
        Self {
            _p: Some(self._p.take().unwrap()),
        }
    }
}

#[derive(Event, Clone)]
pub struct SystemAudio {
    pub path: String,
    /// Scales the System volume for this sound; 1 plays it as the setting has it.
    pub volume: f32,
}

impl SystemAudio {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            volume: 1.0,
        }
    }

    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = volume;
        self
    }
}

impl From<&str> for SystemAudio {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for SystemAudio {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&String> for SystemAudio {
    fn from(value: &String) -> Self {
        Self::new(value)
    }
}

// render layers
// 0 is default
// - normally 0 and 1 is used for the player, when in first person only 1 is used for the player
// - world lights target both 0 and 1, the main camera uses 0
// - this allows shadows to be cast by the player without the player being visible
pub const PRIMARY_AVATAR_LIGHT_LAYER_INDEX: usize = 1;
pub const PRIMARY_AVATAR_LIGHT_LAYER: RenderLayers =
    RenderLayers::layer(PRIMARY_AVATAR_LIGHT_LAYER_INDEX);
// layer for profile content
pub const PROFILE_UI_RENDERLAYER: RenderLayers = RenderLayers::layer(3);
// layer for ground
pub const GROUND_RENDERLAYER: RenderLayers = RenderLayers::layer(4);

#[derive(PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
pub enum SceneImposterBake {
    Off,
    FullSpeed,
    HalfSpeed,
    QuarterSpeed,
}

impl SceneImposterBake {
    pub fn as_mult(&self) -> f32 {
        match self {
            SceneImposterBake::Off => panic!(),
            SceneImposterBake::FullSpeed => 1.0,
            SceneImposterBake::HalfSpeed => 0.5,
            SceneImposterBake::QuarterSpeed => 0.25,
        }
    }
}

#[derive(Resource, Default)]
pub struct CursorLocks(pub HashSet<&'static str>);

/// Present on a window whose display server is Wayland.
/// Wayland compositors refuse unlocked cursor warps and exclusive fullscreen modes.
#[derive(Component, Default, Debug)]
pub struct WaylandWindow;

/// The `CursorLocks` entry held while the pointer turns the camera.
pub const CAMERA_CURSOR_LOCK: &str = "camera";

/// Controls engine-level overrides to avatar movement, independent of scene-driven movement.
#[derive(Resource, Default)]
pub struct EngineMovementControl {
    /// Non-empty means collision/clipping is disabled (e.g. "noclip" from /idnoclip)
    pub suppress_clipping: HashSet<&'static str>,
    /// Non-empty means avatar physics movement systems are suppressed (e.g. "player_move" during a
    /// timed `movePlayerTo`). The controller scene's velocity and orientation are then ignored:
    /// whoever holds the suppression moves the avatar, writes its `AvatarDynamicState::velocity`
    /// and sets that velocity to zero when it lets go. The scene's animation still plays: the
    /// holder tells the scene the velocity it applies (`AvatarMovementInfo`'s `actual_velocity`,
    /// with no `requested_velocity`), and the scene animates the move from it.
    pub suppress_avatar_physics: HashSet<&'static str>,
    /// Scene-driven `AvatarMovement` is ignored (physics suppressed) until a tick
    /// initiated strictly after this time (engine dispatch clock, `last_sent` secs)
    /// is received. Set by `movePlayerTo` when it places the player (at once, or at the
    /// end of a timed move), so no in-flight stale tick moves it from there, the
    /// controller scene sees the placement as a move without a requested velocity, and
    /// an imposed orientation survives until the scene reads the new transform and
    /// echoes it back.
    pub accept_movement_after: f64,
}

impl EngineMovementControl {
    /// The [`Self::suppress_avatar_physics`] entry a reload hold ([`Landing::Stay`]) keeps until
    /// the player lands, so nothing moves the avatar from where it is held.
    pub const RELOAD_HOLD: &'static str = "reload_hold";

    /// Whether anything holds `suppress_avatar_physics`: the engine is moving the avatar itself.
    pub fn avatar_physics_suppressed(&self) -> bool {
        !self.suppress_avatar_physics.is_empty()
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveKind {
    #[default]
    Idle,
    Walk,
    Jog,
    Run,
    Jump,
    /// In-air second jump. Set on foreign avatars while the state at their playhead
    /// has jump_count >= 2 in the air and there's no scene-driven animation to take
    /// precedence; the velocity picker emits the `double_jump` emote for it.
    DoubleJump,
    Falling,
    LongFalling,
    /// Gliding state. Set on foreign avatars while the state at their playhead has
    /// glide_state OPENING_PROP or GLIDING, or CLOSING_PROP in the air, and there's no
    /// scene-driven animation; the velocity picker emits the `glide` emote.
    Glide,
    Emote,
}

#[derive(Component, Default)]
pub struct AvatarDynamicState {
    pub velocity: Vec3,
    /// Primary player only: how far a startup portable's controller (launch-time, console or
    /// server-hosted, such as the default controller) moved the player this frame, after collisions
    /// and without lifts or platforms, with movement input held; zero while a parcel scene, a
    /// smart wearable or a scene-spawned portable drives, a suppression holds or a force pushes the
    /// player.
    pub own_displacement: Vec3,
    /// Height of the feet above the ground the avatar can stand on.
    pub ground_height: f32,
    pub jump_time: f64,
    pub move_kind: MoveKind,
}

#[derive(Event)]
pub enum PreviewCommand {
    ReloadScene {
        hash: String,
    },
    ReloadModel {
        hash: String,
        src: String,
        scene_id: String,
    },
    RemoveModel {
        hash: String,
        src: String,
        scene_id: String,
    },
}

impl From<ws_scene_message::Message> for PreviewCommand {
    fn from(value: ws_scene_message::Message) -> Self {
        match value {
            ws_scene_message::Message::UpdateScene(update_scene) => Self::ReloadScene {
                hash: update_scene.scene_id.to_owned(),
            },
            ws_scene_message::Message::UpdateModel(update_model) => match update_model.r#type() {
                UpdateModelType::UmtChange => Self::ReloadModel {
                    hash: update_model.hash.to_owned(),
                    src: update_model.src.to_owned(),
                    scene_id: update_model.scene_id.to_owned(),
                },
                UpdateModelType::UmtRemove => Self::RemoveModel {
                    hash: update_model.hash.to_owned(),
                    src: update_model.src.to_owned(),
                    scene_id: update_model.scene_id.to_owned(),
                },
            },
        }
    }
}

/// The local player was instantly repositioned — a durationless `move_player_to`, a `teleport_player`,
/// or a spawn snap — rather than walking there. Comms turns this into a Pulse `TeleportRequest` so peers
/// snap to the new position instead of interpolating across the gap. `position` is Bevy world space.
#[derive(Event)]
pub struct PlayerTeleported {
    pub position: Vec3,
}

/// On the local player: the velocity the ground under it carries it at, m/s: how far that ground
/// moved the player in the last completed tick of its scene, over that tick's length. Zero while
/// the player stands on no moving ground. [`AvatarDynamicState::velocity`] does not hold it: the
/// player's own movement leaves it out, and comms adds it to the velocity it sends.
#[derive(Component, Default, Clone, Copy, Debug, PartialEq)]
pub struct GroundCarry {
    pub velocity: Vec3,
    /// How far the ground has moved the player since the last tick of the ground's scene.
    pub moved_since_tick: Vec3,
}

/// The local player's parcel changed, the scene the realm lists at it did, or the player entered
/// or left the world. `old` is the parcel before (`None` for the first; `parcel` itself when only
/// the scene or `in_world` changed). `scene`: `None` unresolved, `Some(None)` an empty parcel,
/// `Some(Some(hash))` a scene. `in_world` is read with the parcel: false behind the loading
/// screen ([`OutOfWorld`]).
///
/// A change of the scene alone is reported too: analytics cannot read the scene pointers, and a
/// realm change at the same parcel lists another scene there.
#[derive(Event, Clone, Debug, PartialEq)]
pub struct PlayerParcelChanged {
    pub old: Option<IVec2>,
    pub parcel: IVec2,
    pub scene: Option<Option<String>>,
    pub in_world: bool,
}

/// Marks the local player as behind the loading screen — teleported or spawning, with a provisional
/// position — until the destination scene resolves and they're placed in-world. Lives here (rather
/// than `scene_runner`) so lower-level crates like `comms` can read it; `scene_runner` re-exports it.
#[derive(Component, Default, Debug)]
pub struct OutOfWorld {
    pub landing: Landing,
}

impl OutOfWorld {
    /// A landing on the destination scene's spawn point of this name.
    pub fn at_spawn_point(spawn_point: Option<String>) -> Self {
        Self {
            landing: Landing::SpawnPoint(spawn_point),
        }
    }

    /// The name of the spawn point this landing looks for.
    pub fn spawn_point(&self) -> Option<&String> {
        match &self.landing {
            Landing::SpawnPoint(name) => name.as_ref(),
            Landing::Stay(_) => None,
        }
    }

    /// Whether the loading screen covers the wait: an arrival does, a hold in place does not.
    pub fn shows_loading_screen(&self) -> bool {
        !matches!(self.landing, Landing::Stay(_))
    }
}

/// Where the player is placed once their scene can hold them.
#[derive(Clone, Debug, PartialEq)]
pub enum Landing {
    /// On a spawn point of the destination scene: the one of this name, compared in lowercase.
    /// Without one, or when the scene has none of that name, the scene's default spawn points.
    SpawnPoint(Option<String>),
    /// Where a reload of the parcel scene under the player holds them: where they stood when it
    /// started, or where a move during the hold took them.
    Stay(Vec3),
}

impl Default for Landing {
    fn default() -> Self {
        Self::SpawnPoint(None)
    }
}

/// How many times the player has come into the world (its `OutOfWorld` removed). Every realm
/// change and parcel teleport takes it out of world first, so a driver reads this before one and
/// waits for it to grow: `inWorld` alone is still true for a frame or two after the request. It
/// also catches a period out of world that began and ended between two samples, which leaves no
/// trace in a query. Counted in `PreUpdate` by `scene_runner`'s `ArrivalsPlugin`.
#[derive(Resource, Default, Debug)]
pub struct Arrivals(pub u64);

/// The primary camera is the camera reel's free photo camera: the player camera systems leave its
/// transform and projection alone until it is removed.
#[derive(Component)]
pub struct PhotoMode;

/// The player is let back into the world (`OutOfWorld` removed), and why: the parcel scene is
/// ready (or there is none), or it never will be and they go in regardless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReturnedToWorld {
    SceneReady,
    /// the parcel scene hung past the not-responding timeout, errored or was unreachable
    SceneBroken,
    /// the parcel scene failed to load
    SceneLoadFailed,
}

/// Holds the world back for a lobby shown before it: the realm is resolved (so sign-in, profiles
/// and wearables work) and system scenes run, but no realm scenes or realm comms load. Released
/// by the first successful realm change request.
#[derive(Resource)]
pub struct WorldHold;

/// The parcels the player is kept on (`--bounds` / `?bounds=`). Invisible walls stand outside the
/// set's outline, each one's inner face the avatar's radius out of its edge (visuals::bounds), so a
/// body whose centre is on a parcel of the set never touches one, and every check is a parcel
/// lookup (restricted_actions): a landing outside the set moves to its first parcel, a scene's
/// spawn point off the set is not used, and a teleport, a scene's move or a scene's walk to a
/// parcel off the set is refused. While the set stands, no realm change goes through (ipfs).
/// Absent = no walls.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct PlayerBounds {
    parcels: Vec<IVec2>,
    set: HashSet<IVec2>,
    walls: Vec<(Vec3, Vec3)>,
}

impl PlayerBounds {
    /// From under the ground, so no slope runs beneath a wall, to far above anything a scene can
    /// build: a scene's height limit is 20 × log2(parcels + 1) m, 240 m over 4096 parcels, and
    /// the bounded parcels may sit in a larger scene than the LAND, so the top leaves room for any.
    pub const WALL_BOTTOM: f32 = -20.0;
    pub const WALL_TOP: f32 = 10_000.0;
    pub const WALL_HALF_THICKNESS: f32 = 0.25;
    /// The highest a move may put the player, so a move never sets the body down above the walls.
    /// Anything that lifts it over them afterwards (a jump, a scene's push) is caught by the
    /// restricted actions' per-frame backstop, which puts a player off the set back on it.
    pub const MOVE_CEILING: f32 = Self::WALL_TOP - crate::dynamics::PLAYER_COLLIDER_HEIGHT;
    /// How far out of the set's edge each wall's inner face stands: the avatar's radius, so a body
    /// whose centre is on a parcel of the set never reaches a wall.
    pub const WALL_OFFSET: f32 = crate::dynamics::PLAYER_COLLIDER_RADIUS;
    /// The answer to a request that would take the player off the set, or out of its realm.
    pub const HELD: &'static str = "the player is held to its parcels";

    pub fn new(parcels: Vec<IVec2>) -> Self {
        let set: HashSet<IVec2> = parcels.iter().copied().collect();
        let walls = Self::walls_of(&parcels, &set);
        Self {
            parcels,
            set,
            walls,
        }
    }

    /// The parcels, in the order given.
    pub fn parcels(&self) -> &[IVec2] {
        &self.parcels
    }

    /// Whether the parcel is one of the set.
    pub fn holds(&self, parcel: IVec2) -> bool {
        self.set.contains(&parcel)
    }

    /// Whether the world point is over a parcel of the set.
    pub fn holds_point(&self, point: Vec3) -> bool {
        // a position that is not a number reads as parcel 0,0: never held
        point.is_finite() && self.holds(crate::partition::vec3_to_parcel(point))
    }

    /// The centre and half extents (bevy: x east, y up, z south) of one wall per parcel edge that
    /// no other parcel of the set shares, each standing `WALL_OFFSET` out of its edge. Parcel
    /// (x, y) spans x from 16x to 16(x + 1) and z from -16(y + 1) to -16y.
    pub fn walls(&self) -> &[(Vec3, Vec3)] {
        &self.walls
    }

    /// Each wall runs along its edge, out by `WALL_OFFSET` plus its half thickness. At an outer
    /// corner (the edge's next parcel along it is off the set) it runs on by `WALL_OFFSET` plus its
    /// thickness, so it meets the pushed-out wall of the other edge there. Along a straight run (the
    /// next parcel is on the set, the one beyond it off) it stops where the next parcel's wall
    /// starts. Where the parcel beyond is on the set (an inner corner, or two parcels of the set
    /// meeting only at that corner) it stops `WALL_OFFSET` short, out of reach of a body on the
    /// parcel beyond, and still crosses that parcel's wall, which stops as short: a centre may reach
    /// a few centimetres past the corner, never further.
    fn walls_of(parcels: &[IVec2], set: &HashSet<IVec2>) -> Vec<(Vec3, Vec3)> {
        let has = |p: IVec2| set.contains(&p);
        let mid_y = (Self::WALL_BOTTOM + Self::WALL_TOP) / 2.0;
        let half_y = (Self::WALL_TOP - Self::WALL_BOTTOM) / 2.0;
        let size = crate::partition::PARCEL_SIZE;
        let thick = Self::WALL_HALF_THICKNESS;
        let out_by = Self::WALL_OFFSET + thick;
        let run_on = Self::WALL_OFFSET + 2.0 * thick;
        // a wall along x from `from` to `to` at z, or along z from `from` to `to` at x
        let along_x = |from: f32, to: f32, z: f32| {
            (
                Vec3::new((from + to) / 2.0, mid_y, z),
                Vec3::new((to - from) / 2.0, half_y, thick),
            )
        };
        let along_z = |from: f32, to: f32, x: f32| {
            (
                Vec3::new(x, mid_y, (from + to) / 2.0),
                Vec3::new(thick, half_y, (to - from) / 2.0),
            )
        };
        // how far a wall runs past its edge's end: `next`, the parcel on along the edge, and
        // `outward`, the side the wall stands on, tell an outer corner, a straight run, or a parcel
        // of the set beyond the corner
        let end = |next: IVec2, outward: IVec2| match (has(next), has(next + outward)) {
            (false, false) => run_on,
            (true, false) => 0.0,
            (_, true) => -Self::WALL_OFFSET,
        };
        let (x, y) = (IVec2::X, IVec2::Y);
        let mut out = Vec::new();
        for &p in parcels {
            let (west, east) = (p.x as f32 * size, (p.x + 1) as f32 * size);
            let (north, south) = (-(p.y + 1) as f32 * size, -p.y as f32 * size);
            if !has(p + y) {
                out.push(along_x(
                    west - end(p - x, y),
                    east + end(p + x, y),
                    north - out_by,
                ));
            }
            if !has(p - y) {
                out.push(along_x(
                    west - end(p - x, -y),
                    east + end(p + x, -y),
                    south + out_by,
                ));
            }
            if !has(p - x) {
                out.push(along_z(
                    north - end(p + y, -x),
                    south + end(p - y, -x),
                    west - out_by,
                ));
            }
            if !has(p + x) {
                out.push(along_z(
                    north - end(p + y, x),
                    south + end(p - y, x),
                    east + out_by,
                ));
            }
        }
        out
    }
}

pub struct StartupScene {
    pub source: String,
    pub super_user: bool,
    pub preview: bool,
    pub hot_reload: Option<tokio::sync::mpsc::UnboundedSender<PreviewCommand>>,
    pub hash: Option<String>,
    /// the source didn't resolve: the scene is never coming
    pub failed: bool,
    /// the global portables flag added it: it is left out of the page's `portables`, so a reload
    /// follows the flag again
    pub flagged: bool,
}

#[derive(Resource)]
pub struct StartupScenes {
    pub scenes: Vec<StartupScene>,
}

#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct SceneGlobalLight {
    pub source: Option<Entity>,
    pub dir_color: Color,
    pub dir_illuminance: f32,
    pub dir_direction: Vec3,
    /// the sun as the sky draws it. the same as the directional light by day, but it keeps
    /// setting below the horizon at night while the light follows the moon
    pub sun_illuminance: f32,
    pub sun_direction: Vec3,
    /// a tint and a multiplier on the Trilight ambient and on the floor the sky reflections are
    /// levelled towards (visuals::sky_envmap): white at 1 unless a scene overrides it
    pub ambient_color: Color,
    pub ambient_brightness: f32,
    /// a scene hid the sun and moon discs (not their light)
    pub sun_hidden: bool,
    pub layers: RenderLayers,
}

/// The time the sky shows and who sets it. Sent whole to every scene, which reads it with
/// `~system/Runtime.getWorldTime`.
#[derive(Resource, Clone, Copy, Default, PartialEq, Debug, Serialize, Deserialize)]
pub struct TimeOfDay {
    /// secs since midnight
    pub time: f32,
    /// The scene the player stands in holds the time of day and the player may not change it.
    pub locked: bool,
    /// The speed of the player's clock; 0 when it is stopped.
    pub speed: f32,
    /// The player's clock sets the sky: no scene's time does.
    pub follows_clock: bool,
}

impl TimeOfDay {
    pub fn elapsed_secs(&self) -> f32 {
        self.time
    }
}

/// Vertical FOV of the active player camera, in radians. Pushed to scene
/// workers via the GlobalCrdtState channel — defaulted on the worker side and
/// updated when the renderer's camera projection changes.
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct CameraFov(pub f32);

/// Fixed time defined on `scene.json` `skyboxConfig`
#[derive(Component)]
#[component(immutable)]
pub struct SceneTime {
    /// secs since midnight
    pub time: f32,
}

// porting aid, used to be one component
pub type TextStyle = (TextFont, TextColor);

// non-spatial audio
#[derive(Component, Debug)]
pub struct AudioEmitter {
    pub handle: Handle<bevy_kira_audio::AudioSource>,
    pub playing: bool,
    pub playback_speed: f32,
    pub r#loop: bool,
    pub volume: f32,
    pub global: bool,
    pub seek_time: Option<f32>,
    /// This write asks a clip that is playing to jump to `seek_time`.
    pub seek: bool,
    pub ty: AudioType,
    /// How the sound fades with its distance to the listener, unless `global`.
    pub rolloff: Rolloff,
}

impl Default for AudioEmitter {
    fn default() -> Self {
        Self {
            handle: default(),
            playing: true,
            playback_speed: 1.0,
            r#loop: false,
            volume: 1.0,
            global: false,
            seek_time: None,
            seek: false,
            ty: AudioType::System,
            rolloff: Rolloff::default(),
        }
    }
}

impl AudioEmitter {
    /// The sound's gain before its distance falloff and panning: its bus's slider times its own
    /// volume (voices take the slider alone). A scene's sound plays only while the player is in
    /// that scene.
    pub fn source_volume(&self, settings: &AudioSettings, in_player_scene: bool) -> f32 {
        match self.ty {
            AudioType::Voice => settings.voice(),
            AudioType::System => self.volume * settings.system(),
            AudioType::Avatar => self.volume * settings.avatar(),
            AudioType::Scene if in_player_scene => self.volume * settings.scene(),
            AudioType::Scene => 0.0,
        }
    }
}

/// How a positioned sound's gain falls with its distance (metres) to the listener.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rolloff {
    /// `(1 - d / 75)²`, silent from 75 m: scene sounds, emote sounds and streams.
    #[default]
    Quadratic,
    /// An avatar's movement sounds: full volume within 1 m, `1 / d` beyond it to 32 m, then a
    /// smooth fade to silence at 50 m.
    InverseDistance,
    /// A nearby player's voice: full volume within 3 m, half at 8 m, 3% at 14 m, silent from
    /// 16 m, along a cubic curve through those points (see [`NEARBY_VOICE_CURVE`]).
    NearbyVoice,
}

/// One point of [`NEARBY_VOICE_CURVE`]: a distance in metres, the gain there, and the slope (gain
/// per metre) arriving at it and leaving it.
struct CurvePoint {
    distance: f32,
    gain: f32,
    slope_in: f32,
    slope_out: f32,
}

const fn point(distance: f32, gain: f32, slope_in: f32, slope_out: f32) -> CurvePoint {
    CurvePoint {
        distance,
        gain,
        slope_in,
        slope_out,
    }
}

/// The gain of a nearby voice by distance. Between two points the gain is the cubic Hermite
/// curve through their gains, leaving the first at its `slope_out` and arriving at the second at
/// its `slope_in`; past the last point it stays at the last gain, which is zero.
const NEARBY_VOICE_CURVE: [CurvePoint; 5] = [
    point(0.0, 1.0, 0.0, 0.0),
    point(3.0, 1.0, 0.0, 0.0),
    point(8.0, 0.5, -0.15, -0.15),
    point(14.0, 0.03, -0.04, -0.02),
    point(16.0, 0.0, -0.01, 0.0),
];

impl Rolloff {
    /// Metres within which [`Rolloff::InverseDistance`] plays at full volume.
    const MIN_DISTANCE: f32 = 1.0;
    /// Metres from which [`Rolloff::InverseDistance`] fades from `1 / d` to silence.
    const FADE_DISTANCE: f32 = 32.0;
    /// Metres from which [`Rolloff::InverseDistance`] is silent.
    const MAX_DISTANCE: f32 = 50.0;

    pub(crate) fn gain(self, distance: f32) -> f32 {
        match self {
            Rolloff::Quadratic => (1. - distance / 75.0).clamp(0., 1.).powi(2),
            Rolloff::InverseDistance if distance >= Self::MAX_DISTANCE => 0.0,
            Rolloff::InverseDistance if distance > Self::FADE_DISTANCE => Self::fade(distance),
            Rolloff::InverseDistance => Self::MIN_DISTANCE / distance.max(Self::MIN_DISTANCE),
            Rolloff::NearbyVoice => Self::nearby_voice(distance),
        }
    }

    fn nearby_voice(distance: f32) -> f32 {
        let last = &NEARBY_VOICE_CURVE[NEARBY_VOICE_CURVE.len() - 1];
        // a distance that is not a number is silent, not loud
        if distance.is_nan() || distance >= last.distance {
            return last.gain;
        }
        let distance = distance.max(0.0);
        for pair in NEARBY_VOICE_CURVE.windows(2) {
            let (from, to) = (&pair[0], &pair[1]);
            if distance <= to.distance {
                let span = to.distance - from.distance;
                let s = (distance - from.distance) / span;
                let gain = Self::hermite(
                    from.gain,
                    span * from.slope_out,
                    to.gain,
                    span * to.slope_in,
                    s,
                );
                return gain.clamp(0.0, 1.0);
            }
        }
        last.gain
    }

    /// The fade from `1 / d` to silence: a cubic Hermite from `1 / 32` at 32 m to 0 at 50 m, its
    /// slopes in gain per unit of `d / 50`. `START_SLOPE` is the slope of `1 / d` at 32 m
    /// (`-50 / 32²`), so the fade joins `1 / d` without a kink. `END_SLOPE` is the tangent of the
    /// curve's end at 50 m in the same units (about -0.002 gain per metre): the gain reaches zero
    /// at 50 m still falling, so the sound ends there instead of lingering just above silence.
    fn fade(distance: f32) -> f32 {
        const START_SLOPE: f32 = -Rolloff::MIN_DISTANCE * Rolloff::MAX_DISTANCE
            / (Rolloff::FADE_DISTANCE * Rolloff::FADE_DISTANCE);
        const END_SLOPE: f32 = -0.098_127_85;
        let span = Self::MAX_DISTANCE - Self::FADE_DISTANCE;
        let tangent_scale = span / Self::MAX_DISTANCE;
        let s = (distance - Self::FADE_DISTANCE) / span;
        Self::hermite(
            Self::MIN_DISTANCE / Self::FADE_DISTANCE,
            tangent_scale * START_SLOPE,
            0.0,
            tangent_scale * END_SLOPE,
            s,
        )
    }

    /// The cubic Hermite curve at `s`, 0 to 1 along it, from `start` leaving at `start_tangent` to
    /// `end` arriving at `end_tangent`; the tangents are per unit of `s`.
    fn hermite(start: f32, start_tangent: f32, end: f32, end_tangent: f32, s: f32) -> f32 {
        let (s2, s3) = (s * s, s * s * s);
        (2. * s3 - 3. * s2 + 1.) * start
            + (s3 - 2. * s2 + s) * start_tangent
            + (-2. * s3 + 3. * s2) * end
            + (s3 - s2) * end_tangent
    }
}

// despawns the `AudioEmitter` entity once its (non-looping) sound has finished playing
#[derive(Component, Debug, Default)]
pub struct OneShotAudio;

#[derive(Clone, Copy)]
#[repr(i32)]
pub enum ZOrder {
    Crosshair = -65536,
    // PortableScene -> -65535 <= value <= -1
    // default 0 => appear in world, under scene ui
    PointAtMarker = 1,
    OutOfWorldBackdrop,
    SceneUi,
    SceneUiOverlay,
    SystemSceneUi,
    SystemSceneUiOverlay,
    MouseInteractionComponent,
    SceneLoadingDialog,
    ChatBubble,
    NftDialog,
    EmoteSelect,
    ProfileView,
    Login,
    Minimap,
    SystemUi,
    ToolTip,
    Backpack,
    BackpackPopup,
    Toast,
    Permission,
    DefaultComboPopup,
}

impl ZOrder {
    pub fn default(self) -> GlobalZIndex {
        GlobalZIndex(self as i32)
    }
}

#[derive(Event, Debug)]
pub enum AppError {
    NetworkFailure(anyhow::Error),
}

/// The client's focus: one representation for the native window's focus and the browser page's
/// focus.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientWindowFocus {
    Focused,
    NoFocus,
}

impl ClientWindowFocus {
    /// From the OS's focus report for the window, not `Window::focused`, which also holds
    /// unanswered focus requests.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_window_focused(window_focused: &bevy::window::WindowFocused) -> Self {
        Self::from_has_focus(window_focused.focused)
    }

    /// `page_has_focus` is `document.hasFocus()`, not `Window::focused`.
    #[cfg(target_arch = "wasm32")]
    pub fn from_page_focus(page_has_focus: bool) -> Self {
        Self::from_has_focus(page_has_focus)
    }

    fn from_has_focus(has_focus: bool) -> Self {
        if has_focus {
            Self::Focused
        } else {
            Self::NoFocus
        }
    }
}

/// Asks the OS to focus the primary window. [`ClientWindowFocus`] changes only once the OS
/// reports the focus.
#[derive(Event, Debug, Clone, Copy)]
pub struct RequestClientWindowFocus;

/// An audio input the host offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicrophoneInput {
    pub id: String,
    pub label: String,
}

/// An input reported during this session, kept after it is unplugged.
#[derive(Debug, Clone, PartialEq, Eq)]
struct KnownMicrophone {
    input: MicrophoneInput,
    present: bool,
}

/// Every audio input the host reported this session, in first-report order. An input keeps its
/// place once seen, so a choice index read from an older list still names the same input.
#[derive(Resource, Default, Debug, Clone, PartialEq, Eq)]
pub struct MicrophoneDevices {
    known: Vec<KnownMicrophone>,
}

impl MicrophoneDevices {
    /// Whether the host's latest report listed `id`.
    pub fn offers(&self, id: &str) -> bool {
        self.known
            .iter()
            .any(|known| known.present && known.input.id == id)
    }

    /// How many inputs the host's latest report listed.
    pub fn offered(&self) -> usize {
        self.known.iter().filter(|known| known.present).count()
    }

    /// Every known input's id, in choice order.
    pub fn ids(&self) -> Vec<String> {
        self.known
            .iter()
            .map(|known| known.input.id.clone())
            .collect()
    }

    /// Every known input's name, in choice order.
    pub fn labels(&self) -> Vec<String> {
        self.known.iter().map(Self::shown).collect()
    }

    fn shown(known: &KnownMicrophone) -> String {
        if known.present {
            known.input.label.clone()
        } else {
            format!("{} (unplugged)", known.input.label)
        }
    }

    /// Takes the host's current inputs.
    pub fn replace(&mut self, reported: Vec<MicrophoneInput>) {
        for known in self.known.iter_mut() {
            known.present = reported.iter().any(|input| input.id == known.input.id);
        }
        for input in reported {
            match self
                .known
                .iter_mut()
                .find(|known| known.input.id == input.id)
            {
                Some(known) => known.input.label = input.label,
                None => self.known.push(KnownMicrophone {
                    input,
                    present: true,
                }),
            }
        }
    }
}

#[derive(Resource, Default, Serialize, Deserialize, Clone)]
pub struct MicState {
    pub available: bool,
    pub enabled: bool,
    /// Nearby voice is off where the player stands: the scene turns it off, or the scene room
    /// refused the player as banned. Nobody nearby is heard and the mic stays closed. Written
    /// through [`MicState::set_scene_disabled`] and [`MicState::set_scene_banned`].
    #[serde(default)]
    scene_blocked: bool,
    /// The scene the player stands in turns nearby voice off, and the player's `DisableVoice`
    /// permission allows it.
    #[serde(skip)]
    scene_disabled: bool,
    /// The current scene's room refused the player as banned.
    #[serde(skip)]
    scene_banned: bool,
    /// Counts the mic opens the scene refused.
    #[serde(default)]
    pub refusals: u32,
    /// The mic key opened the nearby mic, this time or the last; false when the HUD did.
    #[serde(skip)]
    opened_by_key: bool,
    /// A press of the mic key is holding the nearby mic open.
    #[serde(default)]
    key_held: bool,
}

impl MicState {
    /// This state with `enabled` false while the client window lacks focus, since the mic is
    /// paused then.
    pub fn gated_by_client_window_focus(&self, focus: ClientWindowFocus) -> Self {
        Self {
            enabled: self.enabled && focus == ClientWindowFocus::Focused,
            ..self.clone()
        }
    }

    pub const fn scene_blocked(&self) -> bool {
        self.scene_blocked
    }

    pub fn scene_disabled(&self) -> bool {
        self.scene_disabled
    }

    pub fn scene_banned(&self) -> bool {
        self.scene_banned
    }

    /// Leaving the scene does not reopen the mic.
    pub fn set_scene_disabled(&mut self, disabled: bool) {
        self.scene_disabled = disabled;
        self.update_scene_blocked();
    }

    /// Being admitted again does not reopen the mic.
    pub fn set_scene_banned(&mut self, banned: bool) {
        self.scene_banned = banned;
        self.update_scene_blocked();
    }

    fn update_scene_blocked(&mut self) {
        self.scene_blocked = self.scene_disabled || self.scene_banned;
        if self.scene_blocked {
            self.enabled = false;
        }
    }

    pub fn refuse(&mut self) {
        self.refusals = self.refusals.wrapping_add(1);
    }

    pub const fn opened_by_key(&self) -> bool {
        self.opened_by_key
    }

    pub const fn key_held(&self) -> bool {
        self.key_held
    }

    /// The mic key went down outside a call: it opens the nearby mic and holds it open until
    /// [`MicState::key_up`].
    pub fn key_down(&mut self) {
        if !self.enabled {
            self.opened_by_key = true;
        }
        self.enabled = true;
        self.key_held = true;
    }

    pub fn key_up(&mut self) {
        self.enabled = false;
        self.key_held = false;
    }

    /// Closing the mic is never refused.
    pub fn request_enabled(&mut self, enabled: bool) {
        if enabled && self.available && self.scene_blocked {
            self.refuse();
        }
        let open = self.available && !self.scene_blocked && enabled;
        if open && !self.enabled {
            self.opened_by_key = false;
        }
        self.enabled = open;
    }
}

#[derive(Debug, Resource, Default)]
pub struct PreviewMode {
    pub server: Option<String>,
    pub is_preview: bool,
    pub preview_parcel: Option<IVec2>,
}

/// Render out-of-bounds geometry (dithered) instead of culling it, and keep its colliders on.
/// Set at startup (preview, a loopback realm, or editor mode — never a public realm); read by
/// scene_material's show-outside-bounds observer and by the scene collider data.
#[derive(Debug, Resource, Default)]
pub struct ShowOutOfBounds(pub bool);

impl ShowOutOfBounds {
    /// The switch for a run on `realm`: on in the editor, in preview and on a loopback realm
    /// (local development). A run with no realm of its own passes none.
    pub fn for_run(editor: bool, preview: bool, realm: Option<&str>) -> Self {
        Self(editor || preview || realm.is_some_and(crate::util::is_loopback_url))
    }
}

/// True when the explorer is embedded in a scene editor (the explicit `--editor` arg /
/// `editor` web boot param — the editor host is expected to unfreeze scenes when the
/// user hits play). Set once at startup; freezes a scene after main() has run once so
/// the initial state is deterministic. Default false; NOT implied by preview or a
/// loopback realm — plain previews must free-run.
#[derive(Debug, Resource, Default)]
pub struct EditorMode(pub bool);

// resource into which systems can add debug info
#[derive(Resource, Default, Debug)]
pub struct DebugInfo {
    pub info: HashMap<&'static str, String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum GlobalCrdtStateUpdate {
    Crdt(
        #[serde(with = "crate::rpc::binary_bytes")] Vec<u8>,
        dcl_component::Localizer,
    ),
    Time(TimeOfDay),
    /// Vertical FOV of the active camera, in radians. Pushed when the value
    /// changes (camera zoom etc.).
    CameraFov(f32),
}

/// The animation graph nodes an avatar or a glTF container exposes: the default clip, and the
/// named clips with the time each was last played. Scenes drive them through their animator,
/// avatars through emote playback.
#[derive(Component, Default)]
pub struct Clips {
    pub default: Option<AnimationNodeIndex>,
    pub named: HashMap<String, (AnimationNodeIndex, f32)>,
}

/// A remote player's avatar; comms' `ForeignPlayer` requires it. Avatar systems that
/// treat remote and local emotes differently read this instead of the comms type.
#[derive(Component, Default, Debug, Clone, Copy)]
pub struct ForeignAvatar;

/// On a remote player hidden for being farther than the Max Avatars nearest. The avatar crate keeps
/// it current; the player's visibility reads it as one more reason to hide, and the player's
/// whole avatar (body, props, nametag, reactions) goes with it. Scene avatars never carry it: the
/// setting limits the crowd of other players, not a scene's own content.
#[derive(Component, Default, Debug, Clone, Copy)]
pub struct BeyondMaxAvatars;

// used for responses to scenes which require strict monotonic timestamps
// by convention we use T = the protobuf struct containing the timestamp (e.g. PbPointerEventsResult, PbTriggerAreaResult)
#[derive(Resource)]
pub struct MonotonicTimestamp<T>(AtomicU32, PhantomData<fn() -> T>);

impl<T> Default for MonotonicTimestamp<T> {
    fn default() -> Self {
        Self(Default::default(), Default::default())
    }
}

impl<T> MonotonicTimestamp<T> {
    pub fn next_timestamp(&self) -> u32 {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParcelGrassSetting {
    Off,
    #[default]
    Low,
    Mid,
    High,
}

impl Deref for ParcelGrassSetting {
    type Target = ParcelGrassConfig;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Off => &ParcelGrassConfig { per_parcel: 0 },
            Self::Low => &ParcelGrassConfig { per_parcel: 64 },
            Self::Mid => &ParcelGrassConfig { per_parcel: 128 },
            Self::High => &ParcelGrassConfig { per_parcel: 256 },
        }
    }
}

/// How densely grass, flowers and reeds grow on empty parcels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Resource, Serialize, Deserialize)]
pub struct ParcelGrassConfig {
    /// Grass tufts per parcel, up to 256; flowers and reeds scale with them.
    pub per_parcel: u32,
}

impl Default for ParcelGrassConfig {
    fn default() -> Self {
        *ParcelGrassSetting::default()
    }
}

#[derive(Resource, Default, Debug)]
pub struct CurrentRealm {
    pub about_url: String,
    pub address: String,
    pub connected: bool,
    pub config: ServerConfiguration,
    pub comms: Option<CommsConfig>,
    pub public_url: String,
    /// The parcel the realm (a world) spawns players on, from its manifest; none for a city
    pub spawn_parcel: Option<IVec2>,
}

impl CurrentRealm {
    /// Serves a project being developed (a `dcl start` server, or the web editor's preview), which
    /// it signals by listing the project's parcels in its `about`.
    pub fn is_local(&self) -> bool {
        self.config
            .local_scene_parcels
            .as_ref()
            .is_some_and(|parcels| !parcels.is_empty())
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CommsConfig {
    pub healthy: bool,
    pub protocol: String,
    pub fixed_adapter: Option<String>,
    pub adapter: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfiguration {
    pub scenes_urn: Option<Vec<String>>,
    pub realm_name: Option<String>,
    pub network_id: Option<u32>,
    pub city_loader_content_server: Option<String>,
    pub map: Option<MapData>,
    pub local_scene_parcels: Option<Vec<String>>,
}

impl ServerConfiguration {
    /// Whether the realm lists its scenes up front: a World, and also some previews and the
    /// editor's realm. A city lists none and resolves its scenes around the player.
    pub fn lists_scenes(&self) -> bool {
        self.scenes_urn
            .as_ref()
            .is_some_and(|urns| !urns.is_empty())
    }

    /// The parcels of a project being developed (see [`CurrentRealm::is_local`]).
    pub fn local_parcels(&self) -> impl Iterator<Item = IVec2> + '_ {
        self.local_scene_parcels
            .iter()
            .flatten()
            .filter_map(|parcel| IVec2Arg::from_str(parcel).ok())
            .map(|IVec2Arg(parcel)| parcel)
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct MapData {
    pub minimap_enabled: Option<bool>,
    #[serde(default, deserialize_with = "lenient_satellite_view")]
    pub satellite_view: Option<SatelliteView>,
    pub sizes: Vec<Region>,
}

// A malformed satellite view is treated as absent rather than failing the whole `/about`.
fn lenient_satellite_view<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SatelliteView>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Region {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointAtMarkerVisibility {
    #[default]
    All,
    Friends,
    None,
}

/// Which chat messages open a bubble over their sender's nametag.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatBubbleVisibility {
    #[default]
    All,
    NearbyOnly,
    None,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CameraSmoothing {
    Raw,
    #[default]
    Smoothed,
    Drunk,
}

impl CameraSmoothing {
    /// exponential smoothing rate; `None` means no smoothing
    pub fn rate(&self) -> Option<f32> {
        match self {
            CameraSmoothing::Raw => None,
            CameraSmoothing::Smoothed => Some(15.0),
            CameraSmoothing::Drunk => Some(5.0),
        }
    }

    /// This frame's look delta: `raw` filtered against `smoothed`, the previous frame's result,
    /// which is updated in place.
    pub fn smooth(&self, raw: Vec2, smoothed: &mut Vec2, dt: f32) -> Vec2 {
        match self.rate() {
            Some(rate) => {
                let factor = 1.0 - (-dt * rate).exp();
                *smoothed = factor * raw + (1.0 - factor) * *smoothed;
            }
            None => *smoothed = raw,
        }
        *smoothed
    }
}

#[derive(Event)]
pub struct PointAtMarkerVisibilityChanged;

/// The local player's language as a BCP-47 tag: the chosen one, else the system's. `None` where
/// no player is present (headless).
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerLanguage(pub Option<String>);

/// Who may DM a user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DmPrivacy {
    #[default]
    All,
    OnlyFriends,
}

impl From<PrivateMessagePrivacySetting> for DmPrivacy {
    fn from(value: PrivateMessagePrivacySetting) -> Self {
        match value {
            PrivateMessagePrivacySetting::All => DmPrivacy::All,
            PrivateMessagePrivacySetting::OnlyFriends => DmPrivacy::OnlyFriends,
        }
    }
}

impl From<DmPrivacy> for PrivateMessagePrivacySetting {
    fn from(value: DmPrivacy) -> Self {
        match value {
            DmPrivacy::All => PrivateMessagePrivacySetting::All,
            DmPrivacy::OnlyFriends => PrivateMessagePrivacySetting::OnlyFriends,
        }
    }
}

/// Another user's DM privacy, as returned by `GetPrivateMessagesSettings`.
#[derive(Clone, Debug)]
pub struct DmPrivacyOf {
    pub address: String,
    pub privacy: DmPrivacy,
}

/// A scene's javascript, as loaded from its content
#[derive(Asset, Debug, Clone, TypePath)]
pub struct SceneJsFile(pub Arc<String>);

impl SceneJsFile {
    // Scene code travels as a `String` through the asset, the sidecar pipe and the web relay,
    // so a wasm scene rides along as this marker plus base64.
    const WASM_MARKER: &'static str = "\0asm:";

    /// A scene's main file as loaded: javascript source, or a wasm module.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, std::string::FromUtf8Error> {
        use base64::Engine;
        if bytes.starts_with(b"\0asm") {
            let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return Ok(Self(Arc::new(format!("{}{encoded}", Self::WASM_MARKER))));
        }
        Ok(Self(Arc::new(String::from_utf8(bytes)?)))
    }

    /// The wasm module, when the scene is one.
    pub fn wasm_module(&self) -> Option<Vec<u8>> {
        use base64::Engine;
        let encoded = self.0.strip_prefix(Self::WASM_MARKER)?;
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
    }
}

/// Starts the `localStorage` root of a system scene (`scene_runner::initialize_scene::storage_root`).
pub const SYSTEM_SCENE_STORAGE_PREFIX: &str = "system-scene.";

/// A world password the HUD must ask for (see `ipfs::world_access`); answered with the password,
/// or `None` when the player gives up. Dropped unanswered when the realm change no longer needs it.
pub struct WorldPasswordPrompt {
    pub world: String,
    /// Why the previous answer was refused; `None` on the first ask
    pub error: Option<String>,
    pub answer: tokio::sync::oneshot::Sender<Option<String>>,
}

/// Where world password prompts go, installed by whatever shows them (the system bridge). Without
/// it a password-protected world can't be entered.
#[derive(Resource, Clone)]
pub struct WorldPasswordPrompter(pub tokio::sync::mpsc::UnboundedSender<WorldPasswordPrompt>);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::CommonInputAction;

    /// An avatar sound at the default volume keeps its level: the Avatar slider alone.
    #[test]
    fn an_avatar_sound_at_the_default_volume_plays_at_the_slider() {
        let settings = AudioSettings {
            avatar: 50,
            ..Default::default()
        };
        let emitter = AudioEmitter {
            ty: AudioType::Avatar,
            ..Default::default()
        };
        assert_eq!(emitter.source_volume(&settings, false), 0.5);
    }

    #[test]
    fn scene_sounds_keep_the_quadratic_rolloff() {
        assert_eq!(AudioEmitter::default().rolloff, Rolloff::Quadratic);
        for (distance, expected) in [(0.0, 1.0), (5.27, 0.864_404), (37.5, 0.25), (75.0, 0.0)] {
            let gain = Rolloff::Quadratic.gain(distance);
            assert!(
                (gain - expected).abs() < 1e-5,
                "{distance} m: {gain}, expected {expected}"
            );
        }
    }

    /// A nearby voice holds full volume to 3 m, is half at 8 m, 3% at 14 m and silent from 16 m,
    /// falling smoothly between those points and never rising with distance.
    #[test]
    fn a_nearby_voice_fades_to_silence_at_16_m() {
        for (distance, expected) in [
            (0.0, 1.0),
            (3.0, 1.0),
            (8.0, 0.5),
            (14.0, 0.03),
            (16.0, 0.0),
            (30.0, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NAN, 0.0),
            (-1.0, 1.0),
        ] {
            let gain = Rolloff::NearbyVoice.gain(distance);
            assert!(
                (gain - expected).abs() < 1e-6,
                "{distance} m: {gain}, expected {expected}"
            );
        }
        let mut previous = 1.0;
        for step in 0..=1700 {
            let gain = Rolloff::NearbyVoice.gain(step as f32 * 0.01);
            assert!(
                (0.0..=1.0).contains(&gain) && gain <= previous + 1e-6,
                "step {step}: {gain}"
            );
            previous = gain;
        }
    }

    /// A movement sound plays at full volume within 1 m, fades as 1/d to 32 m, then smoothly to
    /// silence at 50 m; 5.27 m is the default third-person camera's distance to the avatar's feet.
    #[test]
    fn a_movement_sound_fades_as_one_over_distance_to_silence_at_50_m() {
        for (distance, expected) in [
            (5.27, 1.0 / 5.27),
            (0.5, 1.0),
            (1.0, 1.0),
            (25.0, 0.04),
            (32.0, 0.031_25),
            (40.0, 0.019_683_8),
            (48.0, 0.003_980_1),
            (50.0, 0.0),
            (60.0, 0.0),
        ] {
            let gain = Rolloff::InverseDistance.gain(distance);
            assert!(
                (gain - expected).abs() < 1e-6,
                "{distance} m: gain {gain}, expected {expected}"
            );
        }
    }

    /// The movement curve's fade leaves `1 / d` at 32 m on the same slope, `-1 / 32²` per metre.
    /// The fade is a cubic in distance, so four samples 6 m apart fix it, and its slope at 32 m
    /// is `(-11 f(32) + 18 f(38) - 9 f(44) + 2 f(50)) / 36`.
    #[test]
    fn the_movement_fade_leaves_one_over_distance_on_its_slope() {
        let [at32, at38, at44, at50] = [32.0, 38.0, 44.0, 50.0].map(Rolloff::fade);
        let slope = (-11. * at32 + 18. * at38 - 9. * at44 + 2. * at50) / 36.;
        let expected = -Rolloff::MIN_DISTANCE / (32. * 32.);
        assert!(
            ((slope - expected) / expected).abs() < 5e-5,
            "slope {slope} per metre at 32 m, expected {expected}"
        );
    }

    /// `--autopilot-walk-to` fails the run on these instead of standing still
    #[test]
    fn a_parcel_argument_needs_two_integers() {
        assert_eq!(IVec2Arg::from_str("-3,5").unwrap().0, IVec2::new(-3, 5));
        for bad in ["3", "3,", "a,", "a,5", ""] {
            assert!(IVec2Arg::from_str(bad).is_err(), "{bad}");
        }
    }

    /// the removed `cel_shading` field in a saved config must not stop it loading
    #[test]
    fn old_config_with_cel_shading_still_loads() {
        let mut graphics = serde_json::to_value(GraphicsSettings::default()).unwrap();
        graphics["cel_shading"] = serde_json::Value::Bool(false);
        let config: AppConfig =
            serde_json::from_value(serde_json::json!({ "graphics": graphics })).unwrap();
        assert_eq!(
            serde_json::to_value(&config.graphics).unwrap(),
            serde_json::to_value(GraphicsSettings::default()).unwrap()
        );
    }

    #[test]
    fn out_of_bounds_geometry_shows_in_the_editor_in_preview_and_on_a_loopback_realm() {
        let public = Some("https://realm.example.test/main");
        assert!(!ShowOutOfBounds::for_run(false, false, public).0);
        assert!(ShowOutOfBounds::for_run(true, false, public).0);
        assert!(ShowOutOfBounds::for_run(false, true, public).0);
        assert!(ShowOutOfBounds::for_run(false, false, Some("http://127.0.0.1:8000")).0);
        assert!(ShowOutOfBounds::for_run(false, false, Some("http://localhost:8000")).0);
        // a preview server reached by its LAN address
        assert!(!ShowOutOfBounds::for_run(false, false, Some("http://192.168.1.20:8000")).0);
        // no realm of its own
        assert!(!ShowOutOfBounds::for_run(false, false, None).0);
        assert!(ShowOutOfBounds::for_run(false, true, None).0);
    }

    #[test]
    fn fog_reads_the_old_variants_as_on() {
        for old in ["\"Basic\"", "\"Atmospheric\"", "\"On\""] {
            assert_eq!(
                serde_json::from_str::<FogSetting>(old).unwrap(),
                FogSetting::On
            );
        }
    }

    #[test]
    fn grading_brightens_shadows_and_keeps_gamma_neutral() {
        let g = default_color_grading();
        // the shadows weight w adds 4w to the (1, 1, 1) multiplier
        assert_eq!(g.shadows.gain, 1.0 + 4.0 * GRADING_SHADOWS_WEIGHT);
        assert_eq!(g.shadows.lift, 0.0);
        assert_eq!(
            (g.shadows.gamma, g.midtones.gamma, g.highlights.gamma),
            (1.0, 1.0, 1.0)
        );
        assert_eq!(g.global.midtones_range, GRADING_MIDTONES_RANGE);
    }

    const TONEMAPPING_SHADER: &str = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/rendering/bevy-explorer/bevy/crates/bevy_core_pipeline/src/tonemapping/tonemapping_shared.wgsl"
    ));

    /// bevy_core_pipeline's `sectional_color_grading` (tonemapping_shared.wgsl): the weight of
    /// the shadows section for a colour whose channels average `level`.
    fn bevy_shadows_weight(level: f32) -> f32 {
        const LEVEL_MARGIN: f32 = 0.1;
        let midtones = (level - GRADING_MIDTONES_RANGE.start) / (2.0 * LEVEL_MARGIN) + 0.5;
        1.0 - midtones.clamp(0.0, 1.0)
    }

    /// The shader the function above stands for: the shadows section fades into the midtones.
    /// With the fade given to the highlights instead, the shadow gain ends at a hard step, and
    /// a pixel just above the step comes out darker than one just below it: a dark rim along
    /// every shadow edge, and blotches wherever a shaded surface straddles the step.
    #[test]
    fn bevy_fades_the_shadows_section_into_the_midtones() {
        assert!(TONEMAPPING_SHADER.contains("const LEVEL_MARGIN: f32 = 0.1;"));
        let fade = TONEMAPPING_SHADER
            .split("level < midtone_range.x + LEVEL_MARGIN")
            .nth(1)
            .and_then(|rest| rest.split("} else if").next())
            .expect("the shadows to midtones fade");
        assert!(fade.contains("levels.x = 1.0 - levels.y;"), "{fade}");
    }

    #[test]
    fn grading_shadow_band_follows_the_smoothstep() {
        // the target band: `1 - smoothstep(start, end, luma)` with the
        // limits 0 and 0.3
        let target = |level: f32| {
            let t = (level / 0.3).clamp(0.0, 1.0);
            1.0 - t * t * (3.0 - 2.0 * t)
        };
        for step in 0..=100 {
            let level = step as f32 / 100.0;
            let (ours, theirs) = (bevy_shadows_weight(level), target(level));
            assert!((ours - theirs).abs() < 0.08, "{level}: {ours} vs {theirs}");
        }
    }

    #[test]
    fn grading_never_darkens_a_brighter_pixel() {
        let gain = default_color_grading().shadows.gain;
        let graded = |level: f32| level * (1.0 + (gain - 1.0) * bevy_shadows_weight(level));
        for step in 0..1000 {
            let (darker, brighter) = (step as f32 / 1000.0, (step + 1) as f32 / 1000.0);
            assert!(graded(darker) < graded(brighter), "{darker}");
        }
    }

    /// bevy_core_pipeline's `compute_blend_factor` (bloom/mod.rs): the blend constant of the
    /// upsample pass that adds mip `mip` of `max_mip` into the finer one; mip 0 is the composite.
    fn bevy_bloom_blend(b: &bevy::core_pipeline::bloom::Bloom, mip: f32, max_mip: f32) -> f32 {
        let lf_boost = (1.0
            - (1.0 - mip / max_mip).powf(1.0 / (1.0 - b.low_frequency_boost_curvature)))
            * b.low_frequency_boost;
        b.intensity + lf_boost
    }

    #[test]
    fn bloom_weighs_mips_by_scatter() {
        // the Explorer's scatter and the avatar preview's
        for setting in [BLOOM_SCATTER, 0.6] {
            let b = scatter_bloom(setting);
            assert_eq!(b.prefilter.threshold, 1.0);
            // the knee is threshold * 0.5; bevy: knee = threshold * softness
            assert_eq!(b.prefilter.threshold_softness, 0.5);
            assert_eq!(b.high_pass_frequency, 1.0);
            // a scatter bloom folds lerp(fine, coarse, s) over the chain and adds the result once:
            // mip i weighs (1 - s) s^i. bevy adds mip i with weight blend(0) * blend(1) * .. * blend(i).
            let s = scatter_lerp(setting);
            let max_mip = 7.0;
            let mut weight = 1.0;
            for mip in 0..=7 {
                weight *= bevy_bloom_blend(&b, mip as f32, max_mip);
                let scatter = (1.0 - s) * s.powi(mip);
                assert!(
                    (weight - scatter).abs() < 0.002,
                    "scatter {setting}, mip {mip}: bevy {weight} vs scatter {scatter}"
                );
            }
        }
    }

    #[test]
    fn scaled_bloom_multiplies_the_whole_glow() {
        let own = scatter_bloom(BLOOM_SCATTER);
        let max_mip = 7.0;
        let weights = |b: &bevy::core_pipeline::bloom::Bloom| {
            let mut weight = 1.0;
            (0..=7)
                .map(|mip| {
                    weight *= bevy_bloom_blend(b, mip as f32, max_mip);
                    weight
                })
                .collect::<Vec<f32>>()
        };
        let base = weights(&own);
        for scale in [0.0, 0.5, 1.5, 2.0] {
            for (mip, (w, b)) in weights(&scaled_bloom(&own, scale))
                .iter()
                .zip(&base)
                .enumerate()
            {
                assert!(
                    (w - b * scale).abs() < 1e-5,
                    "scale {scale}, mip {mip}: {w} vs {b}"
                );
            }
        }
        // capped where the composite reaches full weight
        assert_eq!(scaled_bloom(&own, 4.0).intensity, 1.0);
        assert_eq!(
            weights(&scaled_bloom(&own, 4.0)),
            weights(&scaled_bloom(&own, 2.0))
        );
    }

    #[test]
    fn landscape_distance_from_config_is_clamped() {
        let from = |metres| LandscapeDistance::from_config(metres).0;
        assert_eq!(from(1000.0), 1000.0);
        assert_eq!(from(0.0), LandscapeDistance::MIN);
        assert_eq!(from(-50.0), LandscapeDistance::MIN);
        assert_eq!(from(20_000.0), LandscapeDistance::MAX);
        assert_eq!(from(f32::INFINITY), LandscapeDistance::MAX);
        assert_eq!(from(f32::NAN), LandscapeDistance::default().0);
    }

    #[test]
    fn sun_cascades_split_the_shadow_distance() {
        let high = sun_cascades(ShadowSetting::High, 100.0).unwrap();
        assert_eq!(high.bounds, vec![10.2, 28.2, 47.4, 100.0]);
        assert_eq!(high.minimum_distance, MIN_CASCADE);
        let medium = sun_cascades(ShadowSetting::Low, 20.0).unwrap();
        assert_eq!(medium.bounds, vec![20.0]);
        // Low's one cascade stops at 40 m; High's four reach the whole distance
        for distance in [40.0, 60.0, 300.0] {
            let low = sun_cascades(ShadowSetting::Low, distance).unwrap();
            assert_eq!(low.bounds, vec![SUN_LOW_MAX_DISTANCE]);
        }
        let far = sun_cascades(ShadowSetting::High, 300.0).unwrap();
        assert_eq!(far.bounds.last(), Some(&300.0));
        assert!(sun_cascades(ShadowSetting::Off, 60.0).is_none());
        assert!(sun_cascades(ShadowSetting::High, 0.0).is_none());
        // a distance under the minimum still yields a strictly increasing config
        let tiny = sun_cascades(ShadowSetting::High, 0.05).unwrap();
        assert!(tiny.bounds.windows(2).all(|w| w[0] < w[1]) && tiny.bounds[0] > MIN_CASCADE);
    }

    #[test]
    fn a_config_saved_before_the_voice_chat_volume_keeps_its_audio() {
        let config = AppConfig::from_json(
            br#"{"user_id":"u","audio":{"master":80,"voice":40,"scene":30,"system":20,"avatar":10}}"#,
        );
        assert_eq!(config.user_id, "u");
        assert_eq!(
            config.audio,
            AudioSettings {
                master: 80,
                voice: 40,
                voice_chat: 100,
                scene: 30,
                streaming: 100,
                system: 20,
                avatar: 10,
                mute_mic_in_background: true,
                hear_nearby_voice: true,
                microphone: None,
            }
        );
    }

    #[test]
    fn the_mic_follows_the_window_focus_only_while_it_mutes_in_the_background() {
        let mut audio = AudioSettings::default();
        assert_eq!(
            audio.microphone_focus(ClientWindowFocus::NoFocus),
            ClientWindowFocus::NoFocus
        );
        audio.mute_mic_in_background = false;
        assert_eq!(
            audio.microphone_focus(ClientWindowFocus::NoFocus),
            ClientWindowFocus::Focused
        );
    }

    #[test]
    fn the_mic_stays_closed_after_leaving_a_scene_that_turns_nearby_voice_off() {
        let mut mic = MicState {
            available: true,
            enabled: true,
            ..Default::default()
        };
        mic.set_scene_disabled(true);
        assert!(mic.scene_blocked && !mic.enabled);
        mic.set_scene_disabled(false);
        assert!(!mic.scene_blocked && !mic.enabled);
    }

    #[test]
    fn a_scene_ban_and_a_scene_turning_voice_off_block_nearby_voice_until_both_clear() {
        let mut mic = MicState {
            available: true,
            enabled: true,
            ..Default::default()
        };
        mic.set_scene_banned(true);
        assert!(mic.scene_blocked && !mic.enabled, "a ban closes the mic");
        mic.set_scene_disabled(true);
        mic.set_scene_banned(false);
        assert!(mic.scene_blocked, "the scene still turns voice off");
        mic.request_enabled(true);
        assert!(!mic.enabled);
        mic.set_scene_disabled(false);
        assert!(!mic.scene_blocked && !mic.enabled);
        mic.request_enabled(true);
        assert!(mic.enabled);
    }

    #[test]
    fn a_scene_that_turns_nearby_voice_off_counts_each_refused_open() {
        let mut mic = MicState {
            available: true,
            enabled: false,
            ..Default::default()
        };
        mic.set_scene_disabled(true);
        mic.request_enabled(true);
        assert!(!mic.enabled);
        assert_eq!(mic.refusals, 1);
        mic.request_enabled(false);
        assert_eq!(mic.refusals, 1, "closing the mic is never refused");

        mic.available = false;
        mic.request_enabled(true);
        assert_eq!(mic.refusals, 1, "no mic to refuse");

        mic.available = true;
        mic.set_scene_disabled(false);
        mic.request_enabled(true);
        assert!(mic.enabled);
        assert_eq!(mic.refusals, 1);
    }

    #[test]
    fn hearing_off_silences_nearby_voice_at_any_volume() {
        let mut audio = AudioSettings::default();
        assert_eq!(audio.voice(), 1.0);
        audio.hear_nearby_voice = false;
        assert_eq!(audio.voice(), 0.0);
        assert_eq!(audio.voice_chat(), 1.0, "calls are unaffected");
    }

    #[test]
    fn the_mic_remembers_whether_the_key_opened_it() {
        let mut mic = MicState {
            available: true,
            ..Default::default()
        };
        mic.key_down();
        assert!(mic.enabled && mic.key_held && mic.opened_by_key);
        mic.key_up();
        assert!(!mic.enabled && !mic.key_held);
        assert!(mic.opened_by_key, "the closing chime still follows the key");

        mic.request_enabled(true);
        assert!(mic.enabled && !mic.opened_by_key);
        mic.key_down();
        assert!(
            mic.key_held && !mic.opened_by_key,
            "a press with the mic open did not open it"
        );
        mic.key_up();
        assert!(!mic.enabled && !mic.opened_by_key);
    }

    #[test]
    fn a_scene_turns_nearby_voice_off_with_any_value_but_enabled() {
        let enabled = |toggles: &str| {
            let meta: SceneMeta = serde_json::from_str(&format!(
                r#"{{"main":"index.js","scene":{{"base":"0,0","parcels":["0,0"]}}{toggles}}}"#
            ))
            .unwrap();
            meta.nearby_voice_chat_enabled()
        };
        assert!(enabled(""));
        assert!(enabled(r#","featureToggles":{}"#));
        assert!(enabled(r#","featureToggles":{"voiceChat":"disabled"}"#));
        assert!(enabled(r#","featureToggles":{"nearbyVoiceChat":""}"#));
        assert!(enabled(
            r#","featureToggles":{"nearbyVoiceChat":"enabled"}"#
        ));
        assert!(enabled(
            r#","featureToggles":{"nearbyVoiceChat":"ENABLED"}"#
        ));
        assert!(!enabled(
            r#","featureToggles":{"nearbyVoiceChat":"disabled"}"#
        ));
        assert!(!enabled(r#","featureToggles":{"nearbyVoiceChat":"off"}"#));
        // values of another shape are ignored rather than failing the scene.json
        assert!(enabled(r#","featureToggles":{"nearbyVoiceChat":false}"#));
        assert!(enabled(r#","featureToggles":{"nearbyVoiceChat":1}"#));
        assert!(enabled(r#","featureToggles":["disabled"]"#));
    }

    #[test]
    fn reset_outdated_settings_caps_uncapped_uploads() {
        let saved = |gpu_bytes_per_frame| {
            let mut config = AppConfig {
                settings_generation: 2,
                ..Default::default()
            };
            config.graphics.gpu_bytes_per_frame = gpu_bytes_per_frame;
            config.reset_outdated_settings();
            config
        };
        let uncapped = saved(0);
        assert_eq!(uncapped.graphics.gpu_bytes_per_frame, 10_000_000);
        assert_eq!(uncapped.settings_generation, SETTINGS_GENERATION);
        assert_eq!(saved(500_000).graphics.gpu_bytes_per_frame, 500_000);
    }

    #[test]
    fn reset_outdated_settings_moves_render_scale_to_a_ten_percent_step() {
        for (saved, migrated) in [
            (0.97, 1.0),
            (0.84, 0.8),
            (0.53, 0.5),
            (0.3, 0.5),
            (0.7, 0.7),
        ] {
            let mut config = AppConfig {
                settings_generation: 4,
                ..Default::default()
            };
            config.graphics.render_scale = saved;
            config.reset_outdated_settings();
            assert_eq!(config.graphics.render_scale, migrated);
        }
    }

    #[test]
    fn reset_outdated_settings_moves_movement_still_on_the_old_defaults() {
        // written by the old build and read back through JSON, as at startup
        let saved = |settings_generation, walk_speed| {
            let old = AppConfig {
                settings_generation,
                player_settings: PrimaryUser {
                    walk_speed,
                    jog_speed: 8.18,
                    run_speed: 11.0,
                    jump_height: 1.9,
                    run_jump_height: 2.95,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut config = AppConfig::from_json(&serde_json::to_vec(&old).unwrap());
            config.reset_outdated_settings();
            config
        };
        let moved = |user: &PrimaryUser| {
            (
                user.jog_speed,
                user.run_speed,
                user.jump_height,
                user.run_jump_height,
            )
        };

        let config = saved(5, 2.5);
        assert_eq!(config.player_settings.walk_speed, 1.5);
        assert_eq!(moved(&config.player_settings), (8.0, 10.0, 1.0, 1.5));
        assert_eq!(config.settings_generation, SETTINGS_GENERATION);

        // a value the player set stays
        let config = saved(5, 3.2);
        assert_eq!(config.player_settings.walk_speed, 3.2);
        assert_eq!(moved(&config.player_settings), (8.0, 10.0, 1.0, 1.5));

        // a config already on the current generation chose these values
        let config = saved(SETTINGS_GENERATION, 2.5);
        assert_eq!(config.player_settings.walk_speed, 2.5);
        assert_eq!(moved(&config.player_settings), (8.18, 11.0, 1.9, 2.95));
    }

    #[test]
    fn default_graphics_are_the_medium_preset() {
        let g = GraphicsSettings::default();
        assert_eq!((g.fps_target, g.render_scale), (60, 1.0));
        assert_eq!((g.bloom, g.avatar_outline), (BloomSetting::On, true));
        assert_eq!(
            (
                g.shadow_settings,
                g.shadow_distance,
                g.light_count,
                g.shadow_caster_count
            ),
            (ShadowSetting::Low, 20.0, 6, 3)
        );
        assert_eq!(
            (g.dof, g.ssao, g.fog, g.sky_reflections),
            (
                DofSetting::High,
                SsaoSetting::Off,
                FogSetting::On,
                SkyReflectionSetting::High
            )
        );
        assert_eq!(g.msaa, AaSetting::FxaaHigh);
        assert_eq!(g.vsync, !cfg!(target_arch = "wasm32"));
    }

    #[test]
    fn vsync_caps_the_target_at_the_refresh_rate() {
        let mut config = AppConfig::default();
        config.graphics.vsync = true;
        config.graphics.fps_target = 60;
        assert_eq!(config.paced_fps(Some(144)), 60);
        assert_eq!(config.paced_fps(Some(50)), 50);
        // a 60 Hz monitor reads as 61: VSync sets the rate
        assert_eq!(config.paced_fps(Some(61)), 61);
        assert_eq!(config.paced_fps(None), 60);
        config.graphics.fps_target = UNCAPPED_FPS;
        assert_eq!(config.paced_fps(Some(144)), 144);
        config.graphics.vsync = false;
        assert_eq!(config.paced_fps(Some(144)), UNCAPPED_FPS);
        config.graphics.fps_target = 30;
        assert_eq!(config.paced_fps(Some(144)), 30);
    }

    #[test]
    fn the_shown_rate_is_the_monitors_when_vsync_sets_it() {
        let mut config = AppConfig::default();
        let shown = |config: &AppConfig, refresh| config.shown_fps(refresh);
        config.graphics.vsync = true;
        config.graphics.fps_target = UNCAPPED_FPS;
        assert_eq!(shown(&config, Some(61)), 60);
        assert_eq!(shown(&config, None), UNCAPPED_FPS);
        config.graphics.fps_target = 60;
        assert_eq!(shown(&config, Some(61)), 60);
        assert_eq!(shown(&config, Some(145)), 60);
        config.graphics.vsync = false;
        config.graphics.fps_target = UNCAPPED_FPS;
        assert_eq!(shown(&config, Some(61)), UNCAPPED_FPS);
    }

    #[test]
    fn a_run_override_is_used_and_disables_its_setting_but_saves_the_players_value() {
        let mut config = AppConfig::default();
        config.graphics.fps_target = 60;
        config.override_for_run(ConfigValue::FpsTarget(1000));

        assert_eq!(config.graphics.fps_target, 1000);
        assert!(config.is_overridden(ConfigField::Fps));
        assert!(!config.is_overridden(ConfigField::Vsync));
        let saved = config.saved();
        assert_eq!(saved.graphics.fps_target, 60);
    }

    #[test]
    fn a_later_change_to_an_overridden_field_is_the_players_and_is_saved() {
        let mut config = AppConfig::default();
        config.graphics.fps_target = 60;
        config.override_for_run(ConfigValue::FpsTarget(1000));
        // written directly, not as an override or the player's change
        config.graphics.fps_target = 30;

        assert!(!config.is_overridden(ConfigField::Fps));
        assert_eq!(config.saved().graphics.fps_target, 30);
    }

    #[test]
    fn the_players_change_to_an_overridden_field_is_saved_and_the_run_keeps_its_value() {
        let mut config = AppConfig::default();
        config.graphics.fps_target = 60;
        config.override_for_run(ConfigValue::FpsTarget(1000));
        // a preset picked during the run
        config.change_players(|players| {
            players.graphics.fps_target = 30;
            players.graphics.vsync = false;
        });

        assert_eq!(config.graphics.fps_target, 1000);
        assert!(!config.graphics.vsync);
        assert!(config.is_overridden(ConfigField::Fps));
        assert_eq!(config.saved().graphics.fps_target, 30);
        let listed = config
            .run_overrides()
            .map(|(run, player)| (run.field(), serde_json::json!([run, player])))
            .collect::<Vec<_>>();
        assert_eq!(listed, [(ConfigField::Fps, serde_json::json!([1000, 30]))]);
        config.end_override(ConfigField::Fps);
        assert_eq!(config.graphics.fps_target, 30);
    }

    #[test]
    fn unlimited_avatars_lifts_the_cap_but_keeps_the_count_and_yields_to_the_run() {
        let mut config = AppConfig::default();
        assert_eq!(config.avatar_cap(), 20);
        config.max_avatars_unlimited = true;
        assert_eq!(config.avatar_cap(), NO_AVATAR_CAP);
        assert_eq!(config.max_avatars, 20);
        config.override_for_run(ConfigValue::MaxAvatars {
            count: 5,
            unlimited: false,
        });
        assert_eq!(config.avatar_cap(), 5);
        let saved = config.saved();
        assert!(saved.max_avatars_unlimited && saved.max_avatars == 20);
    }

    #[test]
    fn a_second_override_replaces_the_owner_and_is_overridden_by_names_it() {
        let mut config = AppConfig::default();
        config.graphics.fps_target = 60;
        assert!(!config.is_overridden_by(ConfigField::Fps, OverrideOwner::Run));
        config.override_for_run_as(OverrideOwner::AutoGraphics, ConfigValue::FpsTarget(30));
        assert!(config.is_overridden_by(ConfigField::Fps, OverrideOwner::AutoGraphics));
        assert!(!config.is_overridden_by(ConfigField::Fps, OverrideOwner::Run));

        // the same value from a host is the host's override, over the same player value
        config.override_for_run(ConfigValue::FpsTarget(30));
        assert!(config.is_overridden(ConfigField::Fps));
        assert!(config.is_overridden_by(ConfigField::Fps, OverrideOwner::Run));
        assert!(!config.is_overridden_by(ConfigField::Fps, OverrideOwner::AutoGraphics));
        assert_eq!(config.saved().graphics.fps_target, 60);
        config.change_players(|players| players.graphics.vsync = !players.graphics.vsync);
        assert!(config.is_overridden_by(ConfigField::Fps, OverrideOwner::Run));
    }

    #[test]
    fn one_override_per_field_ending_a_second_value_gives_the_players_back_not_the_first() {
        let mut config = AppConfig::default();
        config.graphics.fps_target = 60;
        // `--fps 1000`, then the host's `/session_graphics fps 30`
        config.override_for_run(ConfigValue::FpsTarget(1000));
        config.override_for_run(ConfigValue::FpsTarget(30));

        assert_eq!(config.graphics.fps_target, 30);
        assert_eq!(config.saved().graphics.fps_target, 60);
        config.end_override(ConfigField::Fps);
        assert_eq!(config.graphics.fps_target, 60);
        assert!(!config.is_overridden(ConfigField::Fps));
    }

    #[test]
    fn a_run_value_equal_to_the_players_still_holds_for_the_run() {
        let mut config = AppConfig::default();
        config.graphics.fps_target = 30;
        // the perf panel's 30 FPS limit, for a player already at 30
        config.override_for_run(ConfigValue::FpsTarget(30));
        assert!(config.is_overridden(ConfigField::Fps));
        // a preset that lands on the run's value keeps it, and the player's next change is saved
        config.change_players(|players| players.graphics.fps_target = 30);
        config.change_players(|players| players.graphics.fps_target = 60);

        assert_eq!(config.graphics.fps_target, 30);
        assert!(config.is_overridden(ConfigField::Fps));
        assert_eq!(config.saved().graphics.fps_target, 60);
    }

    #[test]
    fn an_override_written_over_does_not_hold_again() {
        let mut config = AppConfig::default();
        config.graphics.spring_bones = true;
        config.override_for_run(ConfigValue::SpringBones(false));
        // written directly, then the player picks a preset that turns it off
        config.graphics.spring_bones = true;
        config.change_players(|players| players.graphics.spring_bones = false);

        assert!(!config.is_overridden(ConfigField::SpringBones));
        assert!(!config.saved().graphics.spring_bones);
    }

    #[test]
    fn a_shadows_or_bloom_override_is_used_for_the_run_and_the_players_value_is_saved() {
        let mut config = AppConfig::default();
        config.graphics.shadow_settings = ShadowSetting::High;
        config.graphics.bloom = BloomSetting::On;
        config.override_for_run(ConfigValue::Shadows(ShadowSetting::Off));
        config.override_for_run(ConfigValue::Bloom(BloomSetting::Off));

        assert_eq!(config.graphics.shadow_settings, ShadowSetting::Off);
        assert_eq!(config.graphics.bloom, BloomSetting::Off);
        assert!(config.is_overridden(ConfigField::Shadows));
        assert!(config.is_overridden(ConfigField::Bloom));
        let saved = config.saved();
        assert_eq!(saved.graphics.shadow_settings, ShadowSetting::High);
        assert_eq!(saved.graphics.bloom, BloomSetting::On);

        config.end_override(ConfigField::Shadows);
        config.end_override(ConfigField::Bloom);
        assert_eq!(config.graphics.shadow_settings, ShadowSetting::High);
        assert_eq!(config.graphics.bloom, BloomSetting::On);
        assert!(!config.is_overridden(ConfigField::Shadows));
        assert!(!config.is_overridden(ConfigField::Bloom));
    }

    #[test]
    fn no_avatar_cap_lists_as_all() {
        let mut config = AppConfig::default();
        config.override_for_run(ConfigValue::MaxAvatars {
            count: NO_AVATAR_CAP,
            unlimited: false,
        });
        let (run, player) = config.run_overrides().next().unwrap();
        assert_eq!(
            serde_json::to_value(run).unwrap(),
            serde_json::json!({ "count": "all", "unlimited": false })
        );
        assert_eq!(
            serde_json::to_value(player).unwrap(),
            serde_json::json!({ "count": 20, "unlimited": false })
        );
    }

    #[test]
    fn a_saved_bloom_level_reads_as_on() {
        let read = |saved: &str| serde_json::from_str::<BloomSetting>(saved).unwrap();
        assert_eq!(read(r#""Low""#), BloomSetting::On);
        assert_eq!(read(r#""High""#), BloomSetting::On);
        assert_eq!(read(r#""On""#), BloomSetting::On);
        assert_eq!(read(r#""Off""#), BloomSetting::Off);
        // saved under the old name an older client reads
        let write = |setting| serde_json::to_string(&setting).unwrap();
        assert_eq!(write(BloomSetting::On), r#""High""#);
        assert_eq!(write(BloomSetting::Off), r#""Off""#);
    }

    #[test]
    fn distant_scene_rendering_off_turns_far_lods_off() {
        let mut config = AppConfig::default();
        assert_eq!(config.far_lods_cap(), 200);
        config.scene_imposter_distances.clear();
        assert_eq!(config.far_lods_cap(), 0);
    }

    #[test]
    fn the_rings_give_the_lod_counts() {
        let caps = |near_lod_ring, far_lod_ring, ultra: bool| {
            let mut config = AppConfig {
                near_lod_ring,
                far_lod_ring,
                ..Default::default()
            };
            if ultra {
                config.set_imposters(&IMPOSTER_DISTANCES_ULTRA);
            }
            (config.near_lods_cap(), config.far_lods_cap())
        };
        // the Low, Medium and High presets
        assert_eq!(caps(2, 12, false), (6, 100));
        assert_eq!(caps(3, 20, false), (12, 200));
        assert_eq!(caps(4, 30, true), (20, 400));
        // the ends of both ranges, and values past them
        assert_eq!(caps(1, 5, false), (2, 12));
        assert_eq!(caps(8, 30, true), (40, 400));
        assert_eq!(caps(0, 0, false), (2, 12));
        assert_eq!(caps(u16::MAX, u16::MAX, true), (40, 400));
        // a wider ring never draws fewer
        for ring in 1..30 {
            for ultra in [false, true] {
                let ((near, far), (wider_near, wider_far)) =
                    (caps(ring, ring, ultra), caps(ring + 1, ring + 1, ultra));
                assert!(wider_near >= near && wider_far >= far);
            }
        }
    }

    #[test]
    fn the_ring_range_covers_the_widest_ring_in_use() {
        let range = |ring: f32| (ring + 1.0) * 16.0 * std::f32::consts::SQRT_2;
        let mut config = AppConfig::default();
        // the far ring; without stand-ins the live keep ring alone
        assert_eq!(config.ring_range(true), range(20.0));
        assert_eq!(config.ring_range(false), range(2.0));
        // Distant Scene Rendering off: the near keep ring
        config.set_imposters(&[]);
        assert_eq!(config.ring_range(true), range(4.0));
        config.set_scene_ring(SceneRing::Live, 4);
        assert_eq!(config.ring_range(true), range(6.0));
        assert_eq!(config.ring_range(false), range(5.0));
    }

    #[test]
    fn far_lods_end_at_the_imposter_tiles_or_the_far_ring() {
        let edge = |far_lod_ring, imposter_ring, base: &[f32]| {
            let mut config = AppConfig {
                far_lod_ring,
                imposter_ring,
                ..Default::default()
            };
            config.set_imposters(base);
            (config.far_lod_edge(), config.far_lods_cap())
        };
        // Normal: tiles of 4 parcels are in use by 18 parcels out, so a wider ring adds nothing
        assert_eq!(edge(12, 150, &IMPOSTER_DISTANCES_NORMAL), (12, 100));
        assert_eq!(edge(20, 150, &IMPOSTER_DISTANCES_NORMAL), (18, 200));
        assert_eq!(edge(30, 150, &IMPOSTER_DISTANCES_NORMAL), (18, 200));
        // Ultra: by 30
        assert_eq!(edge(20, 150, &IMPOSTER_DISTANCES_ULTRA), (20, 233));
        assert_eq!(edge(30, 150, &IMPOSTER_DISTANCES_ULTRA), (30, 400));
        // an imposter ring that leaves Ultra no tile of 4 parcels: the far ring alone
        assert_eq!(edge(20, 20, &IMPOSTER_DISTANCES_ULTRA), (20, 233));
        // Normal still has them from 200 m to that ring, so the tiles end far LODs
        assert_eq!(edge(20, 20, &IMPOSTER_DISTANCES_NORMAL), (18, 200));
        // off: the ring is kept, and no far LOD shows
        assert_eq!(edge(20, 150, &[]), (20, 0));
    }

    #[test]
    fn the_imposter_ring_ends_the_tile_distances() {
        let mut config = AppConfig::default();
        config.set_imposters(&IMPOSTER_DISTANCES_NORMAL);
        assert_eq!(config.scene_imposter_distances, IMPOSTER_DISTANCES_NORMAL);

        config.imposter_ring = 50;
        config.set_imposters(&IMPOSTER_DISTANCES_NORMAL);
        assert_eq!(
            config.scene_imposter_distances,
            [100.0, 200.0, 400.0, 800.0]
        );
        config.set_imposters(&IMPOSTER_DISTANCES_ULTRA);
        assert_eq!(config.scene_imposter_distances, [200.0, 400.0, 800.0]);

        // the narrowest ring, and one below it: the first distance stays
        config.imposter_ring = 0;
        config.set_imposters(&IMPOSTER_DISTANCES_ULTRA);
        assert_eq!(config.scene_imposter_distances, [200.0, 320.0]);
        config.set_imposters(&IMPOSTER_DISTANCES_NORMAL);
        assert_eq!(config.scene_imposter_distances, [100.0, 200.0, 320.0]);

        config.set_imposters(&[]);
        assert!(config.distant_scenes_off());
        assert_eq!(config.imposter_range(), 0.0);

        // a list no setting wrote is kept when a ring moves the imposter ring
        let mut config = AppConfig {
            scene_imposter_distances: vec![150.0, 300.0, 5000.0],
            ..Default::default()
        };
        assert!(!config.imposters_from_settings());
        config.set_scene_ring(SceneRing::Imposter, 40);
        assert_eq!(config.imposter_ring, 40);
        assert_eq!(config.scene_imposter_distances, [150.0, 300.0, 5000.0]);
        // setting the level again puts the settings back in charge
        config.set_imposters(&IMPOSTER_DISTANCES_NORMAL);
        assert!(config.imposters_from_settings());
    }

    #[test]
    fn a_ring_moves_the_others_along_to_keep_the_bands_in_order() {
        let rings = |config: &AppConfig| {
            (
                config.live_scene_ring,
                config.near_lod_ring,
                config.far_lod_ring,
                config.imposter_ring,
            )
        };
        let mut config = AppConfig::default();
        assert_eq!(rings(&config), (1, 3, 20, 150));

        // nothing crosses: only the ring set moves
        config.set_scene_ring(SceneRing::Far, 12);
        assert_eq!(rings(&config), (1, 3, 12, 150));
        assert_eq!(config.scene_imposter_distances, IMPOSTER_DISTANCES_NORMAL);

        // pulled in: imposters drag the far ring, the far ring drags near and live
        config.set_scene_ring(SceneRing::Imposter, 20);
        config.set_scene_ring(SceneRing::Far, 30);
        assert_eq!(rings(&config), (1, 3, 30, 30));
        assert_eq!(config.scene_imposter_distances.last(), Some(&480.0));
        config.set_scene_ring(SceneRing::Imposter, 25);
        assert_eq!(rings(&config), (1, 3, 25, 25));
        config.set_scene_ring(SceneRing::Near, 8);
        config.set_scene_ring(SceneRing::Live, 4);
        config.set_scene_ring(SceneRing::Far, 5);
        assert_eq!(rings(&config), (2, 3, 5, 25));
        config.set_scene_ring(SceneRing::Near, 1);
        assert_eq!(rings(&config), (0, 1, 5, 25));

        // pushed out: live drags near, near drags far, far drags imposters
        config.set_scene_ring(SceneRing::Live, 4);
        assert_eq!(rings(&config), (4, 5, 7, 25));
        config.set_scene_ring(SceneRing::Near, 8);
        assert_eq!(rings(&config), (4, 8, 10, 25));
        config.set_scene_ring(SceneRing::Far, 30);
        assert_eq!(rings(&config), (4, 8, 30, 30));

        // values past a range are clamped first, and while Distant Scene Rendering is off the
        // imposter ring moves without bringing tiles back
        config.set_imposters(&[]);
        config.set_scene_ring(SceneRing::Far, u16::MAX);
        assert_eq!(rings(&config), (4, 8, 30, 30));
        config.set_scene_ring(SceneRing::Imposter, 20);
        assert_eq!(rings(&config), (4, 8, 20, 20));
        assert!(config.distant_scenes_off());

        // every preset is in order, so applying one ring at a time lands on it
        for preset in [(1, 2, 12, 50), (1, 3, 20, 150), (2, 4, 30, 150)] {
            config.set_scene_ring(SceneRing::Live, preset.0);
            config.set_scene_ring(SceneRing::Near, preset.1);
            config.set_scene_ring(SceneRing::Far, preset.2);
            config.set_scene_ring(SceneRing::Imposter, preset.3);
            assert_eq!(rings(&config), preset);
        }
    }

    #[test]
    fn generation_7_turns_a_raised_load_distance_into_the_live_ring() {
        let migrated = |scene_load_distance: f32, live_scene_ring: u16| {
            let mut config = AppConfig {
                settings_generation: 6,
                scene_load_distance,
                scene_unload_extra_distance: 40.0,
                live_scene_ring,
                ..Default::default()
            };
            config.reset_outdated_settings();
            assert_eq!(config.settings_generation, SETTINGS_GENERATION);
            assert_eq!(config.scene_unload_extra_distance, 10.0);
            (config.scene_load_distance, config.live_scene_ring)
        };
        // the default distance, and one below it, keep the ring
        assert_eq!(migrated(10.0, 1), (10.0, 1));
        assert_eq!(migrated(0.0, 0), (10.0, 0));
        // 48 m is 3 parcels; 150 m stops at ring 3; 17 m and 47 m round down; 300 m is
        // more than the slider allowed, so it was no setting
        assert_eq!(migrated(300.0, 1), (10.0, 1));
        assert_eq!(migrated(48.0, 1), (10.0, 3));
        assert_eq!(migrated(17.0, 1), (10.0, 1));
        assert_eq!(migrated(47.0, 1), (10.0, 2));
        assert_eq!(migrated(150.0, 1), (10.0, 3));
        // a ring already wider stays
        assert_eq!(migrated(20.0, 3), (10.0, 3));

        // rings saved out of order are put in order, pushed out from the live ring
        let mut config = AppConfig {
            settings_generation: 6,
            live_scene_ring: 3,
            near_lod_ring: 2,
            far_lod_ring: 5,
            ..Default::default()
        };
        config.reset_outdated_settings();
        assert_eq!(
            (
                config.live_scene_ring,
                config.near_lod_ring,
                config.far_lod_ring
            ),
            (3, 4, 6)
        );
    }

    #[test]
    fn generation_4_lands_on_medium_and_keeps_the_rest() {
        let mut config = AppConfig {
            settings_generation: 3,
            scene_load_distance: 100.0,
            max_avatars: 50,
            ..Default::default()
        };
        let g = &mut config.graphics;
        (g.vsync, g.fps_target, g.render_scale) = (false, 144, 0.5);
        (g.msaa, g.bloom, g.dof) = (AaSetting::FxaaLow, BloomSetting::Off, DofSetting::Off);
        (g.shadow_distance, g.light_count, g.shadow_caster_count) = (200.0, 32, 8);
        g.lens_flare = false;
        (g.ambient_brightness, g.oob) = (10, 0.0);
        config.reset_outdated_settings();

        let mut medium = GraphicsSettings::default();
        (medium.ambient_brightness, medium.oob) = (10, 0.0);
        assert_eq!(
            serde_json::to_value(&config.graphics).unwrap(),
            serde_json::to_value(&medium).unwrap()
        );
        // generation 7 takes the load distance into the live ring
        assert_eq!(
            (
                config.scene_load_distance,
                config.live_scene_ring,
                config.max_avatars
            ),
            (10.0, 3, 50)
        );
        assert_eq!(config.settings_generation, SETTINGS_GENERATION);
    }

    #[test]
    fn migrate_inputs_updates_old_tables() {
        // a table saved before Places/Gallery/etc existed, with old roll defaults and
        // one deliberate user customization
        let mut config = AppConfig {
            inputs: InputMapSerialized(
                vec![
                    (
                        Action::System(SystemAction::RollLeft),
                        vec![InputIdentifier::Key(KeyCode::KeyT)],
                    ),
                    (
                        Action::System(SystemAction::RollRight),
                        vec![InputIdentifier::Key(KeyCode::KeyR)],
                    ),
                    // a fixed binding the user managed to strip (older build)
                    (Action::System(SystemAction::ScrollUp), vec![]),
                    // legacy action from an old default table
                    (
                        Action::System(SystemAction::ShowProfile),
                        vec![InputIdentifier::Gamepad(
                            bevy::input::gamepad::GamepadButton::North,
                        )],
                    ),
                    // quick emote still on its old digit default, and one rebound
                    (
                        Action::System(SystemAction::QuickEmote3),
                        vec![InputIdentifier::Key(KeyCode::Digit3)],
                    ),
                    (
                        Action::System(SystemAction::QuickEmote4),
                        vec![InputIdentifier::Key(KeyCode::KeyX)],
                    ),
                    // a default binding that a photo-mode default shares
                    (
                        Action::Scene(CommonInputAction::IaPrimary),
                        vec![InputIdentifier::Key(KeyCode::KeyE)],
                    ),
                ],
                Default::default(),
            ),
            inputs_generation: 0,
            ..Default::default()
        };

        config.migrate_inputs();

        fn get(config: &AppConfig, action: SystemAction) -> Option<Vec<InputIdentifier>> {
            config
                .inputs
                .0
                .iter()
                .find(|(a, _)| *a == Action::System(action))
                .map(|(_, bindings)| bindings.clone())
        }

        // old default cleared, user customization preserved
        assert_eq!(get(&config, SystemAction::RollLeft), Some(vec![]));
        assert_eq!(
            get(&config, SystemAction::RollRight),
            Some(vec![InputIdentifier::Key(KeyCode::KeyR)])
        );
        // missing actions merged in with their defaults
        assert_eq!(
            get(&config, SystemAction::Places),
            Some(vec![InputIdentifier::Key(KeyCode::KeyZ)])
        );
        // ...but not onto a key the user gave another action: X stays QuickEmote4's alone
        assert_eq!(get(&config, SystemAction::Events), Some(vec![]));
        // a key the defaults share on purpose still merges
        let photo_tilt_right = InputMapSerialized::default()
            .0
            .into_iter()
            .find(|(a, _)| *a == Action::System(SystemAction::PhotoTiltRight))
            .map(|(_, bindings)| bindings);
        assert!(photo_tilt_right
            .as_ref()
            .is_some_and(|b| b.contains(&InputIdentifier::Key(KeyCode::KeyE))));
        assert_eq!(get(&config, SystemAction::PhotoTiltRight), photo_tilt_right);
        assert_eq!(config.inputs_generation, INPUTS_GENERATION);
        // fixed bindings restored: the wheel always scrolls
        assert_eq!(
            get(&config, SystemAction::ScrollUp),
            Some(vec![InputIdentifier::Analog(
                crate::inputs::AxisIdentifier::MouseWheel,
                crate::inputs::InputDirection::Up
            )])
        );
        // the legacy ShowProfile row is stripped, not merged back
        assert_eq!(get(&config, SystemAction::ShowProfile), None);
        // quick emotes: old digit default remapped to the numpad, which then takes the digit
        // beside it (generation 4); a rebind preserved
        assert_eq!(
            get(&config, SystemAction::QuickEmote3),
            Some(vec![
                InputIdentifier::Key(KeyCode::Numpad3),
                InputIdentifier::Key(KeyCode::Digit3)
            ])
        );
        assert_eq!(
            get(&config, SystemAction::QuickEmote4),
            Some(vec![InputIdentifier::Key(KeyCode::KeyX)])
        );

        // re-running after a deliberate rebind back to KeyT doesn't clear it again
        let roll_left = config
            .inputs
            .0
            .iter_mut()
            .find(|(a, _)| *a == Action::System(SystemAction::RollLeft))
            .unwrap();
        roll_left.1 = vec![InputIdentifier::Key(KeyCode::KeyT)];
        config.migrate_inputs();
        assert_eq!(
            get(&config, SystemAction::RollLeft),
            Some(vec![InputIdentifier::Key(KeyCode::KeyT)])
        );
    }

    /// a saved table at `generation` holding only `rows`; `None` is a row with no binding
    fn input_table(generation: u32, rows: &[(SystemAction, Option<KeyCode>)]) -> AppConfig {
        AppConfig {
            inputs: InputMapSerialized(
                rows.iter()
                    .map(|(action, key)| {
                        (
                            Action::System(*action),
                            key.map(InputIdentifier::Key).into_iter().collect(),
                        )
                    })
                    .collect(),
                Default::default(),
            ),
            inputs_generation: generation,
            ..Default::default()
        }
    }

    fn bindings_of(config: &AppConfig, action: SystemAction) -> Vec<InputIdentifier> {
        config
            .inputs
            .0
            .iter()
            .find(|(a, _)| *a == Action::System(action))
            .map(|(_, bindings)| bindings.clone())
            .unwrap()
    }

    #[test]
    fn migrate_inputs_moves_the_microphone_to_t() {
        let t = InputIdentifier::Key(KeyCode::KeyT);
        let v = InputIdentifier::Key(KeyCode::KeyV);

        // both on the old defaults: the microphone takes T, ChatPanel is left unbound
        let mut config = input_table(
            1,
            &[
                (SystemAction::Microphone, Some(KeyCode::KeyV)),
                (SystemAction::ChatPanel, Some(KeyCode::KeyT)),
            ],
        );
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Microphone), vec![t]);
        assert_eq!(bindings_of(&config, SystemAction::ChatPanel), vec![]);
        assert_eq!(config.inputs_generation, INPUTS_GENERATION);

        // rebinds are kept
        let mut config = input_table(
            1,
            &[
                (SystemAction::Microphone, Some(KeyCode::KeyB)),
                (SystemAction::ChatPanel, Some(KeyCode::KeyY)),
            ],
        );
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::Microphone),
            vec![InputIdentifier::Key(KeyCode::KeyB)]
        );
        assert_eq!(
            bindings_of(&config, SystemAction::ChatPanel),
            vec![InputIdentifier::Key(KeyCode::KeyY)]
        );

        // the microphone moved elsewhere by the player: the chat panel keeps T
        let mut config = input_table(
            1,
            &[
                (SystemAction::Microphone, Some(KeyCode::KeyB)),
                (SystemAction::ChatPanel, Some(KeyCode::KeyT)),
            ],
        );
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::Microphone),
            vec![InputIdentifier::Key(KeyCode::KeyB)]
        );
        assert_eq!(bindings_of(&config, SystemAction::ChatPanel), vec![t]);

        // no microphone row yet: the chat panel gives up T and the default merges in on T
        let mut config = input_table(1, &[(SystemAction::ChatPanel, Some(KeyCode::KeyT))]);
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Microphone), vec![t]);
        assert_eq!(bindings_of(&config, SystemAction::ChatPanel), vec![]);

        // T given to another action: the microphone stays on V, the chat panel keeps T
        let mut config = input_table(
            1,
            &[
                (SystemAction::Microphone, Some(KeyCode::KeyV)),
                (SystemAction::ChatPanel, Some(KeyCode::KeyY)),
                (SystemAction::RollLeft, Some(KeyCode::KeyT)),
            ],
        );
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Microphone), vec![v]);
        assert_eq!(bindings_of(&config, SystemAction::RollLeft), vec![t]);

        // a deliberate rebind of the microphone back to V after the migration stays
        let mut config = input_table(1, &[(SystemAction::Microphone, Some(KeyCode::KeyV))]);
        config.inputs_generation = INPUTS_GENERATION;
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Microphone), vec![v]);
    }

    #[test]
    fn migrate_inputs_gives_quick_emotes_their_digit() {
        let key = InputIdentifier::Key;
        let scene_on =
            |action: CommonInputAction, code: KeyCode| (Action::Scene(action), vec![key(code)]);

        // on the numpad default: the digit joins it, for a digit a scene action shares by
        // default (1 to 4) and for a free one alike
        let mut config = input_table(
            3,
            &[
                (SystemAction::QuickEmote3, Some(KeyCode::Numpad3)),
                (SystemAction::QuickEmote7, Some(KeyCode::Numpad7)),
            ],
        );
        config
            .inputs
            .0
            .push(scene_on(CommonInputAction::IaAction5, KeyCode::Digit3));
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::QuickEmote3),
            vec![key(KeyCode::Numpad3), key(KeyCode::Digit3)]
        );
        assert_eq!(
            bindings_of(&config, SystemAction::QuickEmote7),
            vec![key(KeyCode::Numpad7), key(KeyCode::Digit7)]
        );
        assert_eq!(config.inputs_generation, INPUTS_GENERATION);

        // a rebound or unbound quick emote keeps what the player chose
        let mut config = input_table(
            3,
            &[
                (SystemAction::QuickEmote3, Some(KeyCode::KeyX)),
                (SystemAction::QuickEmote7, None),
            ],
        );
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::QuickEmote3),
            vec![key(KeyCode::KeyX)]
        );
        assert_eq!(bindings_of(&config, SystemAction::QuickEmote7), vec![]);

        // a digit the player gave another action stays that action's alone: a system action,
        // or a scene action other than the one that shares the digit by default
        let mut config = input_table(
            3,
            &[
                (SystemAction::QuickEmote7, Some(KeyCode::Numpad7)),
                (SystemAction::Map, Some(KeyCode::Digit7)),
                (SystemAction::QuickEmote2, Some(KeyCode::Numpad2)),
            ],
        );
        config
            .inputs
            .0
            .push(scene_on(CommonInputAction::IaPrimary, KeyCode::Digit2));
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::QuickEmote7),
            vec![key(KeyCode::Numpad7)]
        );
        assert_eq!(
            bindings_of(&config, SystemAction::QuickEmote2),
            vec![key(KeyCode::Numpad2)]
        );

        // a table already at this generation is left alone: a player may take the digit off
        let mut config = input_table(4, &[(SystemAction::QuickEmote3, Some(KeyCode::Numpad3))]);
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::QuickEmote3),
            vec![key(KeyCode::Numpad3)]
        );

        // a table with no quick emote rows takes the defaults, both keys
        let mut config = input_table(3, &[(SystemAction::Map, Some(KeyCode::KeyM))]);
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::QuickEmote1),
            vec![key(KeyCode::Numpad1), key(KeyCode::Digit1)]
        );
    }

    #[test]
    fn migrate_inputs_moves_the_gallery_to_k() {
        let g = InputIdentifier::Key(KeyCode::KeyG);
        let k = InputIdentifier::Key(KeyCode::KeyK);

        for (action, bindings) in InputMapSerialized::default().0 {
            let is_gallery = action == Action::System(SystemAction::Gallery);
            assert_eq!(bindings.contains(&k), is_gallery, "{action:?}");
        }

        let mut config = input_table(2, &[(SystemAction::Gallery, Some(KeyCode::KeyG))]);
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Gallery), vec![k]);
        assert_eq!(config.inputs_generation, INPUTS_GENERATION);

        let mut config = input_table(2, &[(SystemAction::Gallery, Some(KeyCode::KeyY))]);
        config.migrate_inputs();
        assert_eq!(
            bindings_of(&config, SystemAction::Gallery),
            vec![InputIdentifier::Key(KeyCode::KeyY)]
        );

        let mut config = input_table(
            2,
            &[
                (SystemAction::Gallery, Some(KeyCode::KeyG)),
                (SystemAction::RollRight, Some(KeyCode::KeyK)),
            ],
        );
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Gallery), vec![g]);
        assert_eq!(bindings_of(&config, SystemAction::RollRight), vec![k]);

        // no gallery row yet: the default merges in on K
        let mut config = input_table(2, &[(SystemAction::Places, Some(KeyCode::KeyZ))]);
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Gallery), vec![k]);

        // a rebind back to G after the migration stays
        let mut config = input_table(2, &[(SystemAction::Gallery, Some(KeyCode::KeyG))]);
        config.inputs_generation = INPUTS_GENERATION;
        config.migrate_inputs();
        assert_eq!(bindings_of(&config, SystemAction::Gallery), vec![g]);
    }

    #[test]
    fn malformed_satellite_view_is_absent() {
        let parse = |map: &str| serde_json::from_str::<MapData>(map).unwrap().satellite_view;

        let genesis = parse(
            r#"{"minimapEnabled":true,"sizes":[],"satelliteView":{"version":"v1","baseUrl":"https://genesis.city/map/latest","suffixUrl":".jpg","topLeftOffset":{"x":-2,"y":-6}}}"#,
        )
        .unwrap();
        assert_eq!(genesis.base_url, "https://genesis.city/map/latest");
        assert_eq!(genesis.top_left_offset.y, -6.0);

        assert!(parse(r#"{"minimapEnabled":false,"sizes":[]}"#).is_none());
        assert!(parse(r#"{"sizes":[],"satelliteView":{"topLeftOffset":null}}"#).is_none());
        assert!(parse(r#"{"sizes":[],"satelliteView":{"topLeftOffset":{"x":1}}}"#).is_none());
        assert!(parse(r#"{"sizes":[],"satelliteView":{"version":1}}"#).is_none());
    }

    #[test]
    fn feature_toggles_parse_leniently() {
        let meta = |toggles: &str| -> SceneMeta {
            serde_json::from_str(&format!(
                r#"{{"main":"bin/index.js","scene":{{"base":"0,0","parcels":["0,0"]}}{toggles}}}"#
            ))
            .unwrap()
        };
        assert_eq!(
            meta("").portable_experiences_toggle(),
            PortableExperiencesToggle::Enabled
        );
        assert_eq!(
            meta(r#","featureToggles":{"portableExperiences":"disabled","voiceChat":false}"#)
                .portable_experiences_toggle(),
            PortableExperiencesToggle::Disabled
        );
        assert_eq!(
            meta(r#","featureToggles":{"portableExperiences":"hideUi"}"#)
                .portable_experiences_toggle(),
            PortableExperiencesToggle::HideUi
        );
        // values of another shape are ignored rather than failing the scene.json
        for toggles in [
            r#","featureToggles":{"portableExperiences":1}"#,
            r#","featureToggles":["disabled"]"#,
            r#","featureToggles":{"portableExperiences":"unknown"}"#,
        ] {
            assert_eq!(
                meta(toggles).portable_experiences_toggle(),
                PortableExperiencesToggle::Enabled,
                "{toggles}"
            );
        }
    }

    #[test]
    fn a_realm_lists_scenes_only_with_a_scene_in_its_list() {
        let config = |json: &str| serde_json::from_str::<ServerConfiguration>(json).unwrap();
        assert!(config(r#"{"scenesUrn":["urn:decentraland:entity:a"]}"#).lists_scenes());
        assert!(!config(r#"{"scenesUrn":[]}"#).lists_scenes());
        assert!(!config(r#"{"realmName":"main"}"#).lists_scenes());
    }

    #[test]
    fn is_portable_experience_parses_leniently() {
        let meta = |field: &str| -> SceneMeta {
            serde_json::from_str(&format!(
                r#"{{"main":"bin/index.js","scene":{{"base":"0,0","parcels":["0,0"]}}{field}}}"#
            ))
            .unwrap()
        };
        assert!(meta(r#","isPortableExperience":true"#).declares_portable_experience());
        for field in [
            "",
            r#","isPortableExperience":false"#,
            r#","isPortableExperience":"true""#,
            r#","isPortableExperience":1"#,
        ] {
            assert!(!meta(field).declares_portable_experience(), "{field}");
        }
    }

    fn home(realm: &str, x: i32, y: i32) -> PinnedHome {
        PinnedHome {
            realm: realm.to_owned(),
            location: IVec2::new(x, y),
        }
    }

    #[test]
    fn an_account_with_no_home_starts_at_the_default() {
        let mut config = AppConfig::default();
        assert_eq!(config.pinned_home(Some("0xa")), None);
        assert_eq!(config.startup_home(), None);
        assert_eq!(config.home_location(), IVec2::ZERO);
        assert_eq!(config.home_realm(), default_home_realm());

        config.homes.insert("0xa".into(), home("w.dcl.eth", 0, 0));
        assert_eq!(config.pinned_home(Some("0xb")), None);
        assert_eq!(config.pinned_home(None), None);
    }

    #[test]
    fn each_account_keeps_its_own_home_and_clearing_one_leaves_the_other() {
        let mut config = AppConfig::default();
        config.homes.insert("0xa".into(), home("realm-a", 3, 4));
        config.homes.insert("0xb".into(), home("realm-b", -5, 6));
        assert_eq!(config.pinned_home(Some("0xa")), Some(home("realm-a", 3, 4)));
        assert_eq!(
            config.pinned_home(Some("0xb")),
            Some(home("realm-b", -5, 6))
        );

        config.homes.remove("0xa");
        assert_eq!(config.pinned_home(Some("0xa")), None);
        assert_eq!(
            config.pinned_home(Some("0xb")),
            Some(home("realm-b", -5, 6))
        );
    }

    #[test]
    fn the_first_account_adopts_the_accountless_home_and_no_later_one_inherits_it() {
        let mut config = AppConfig {
            home_realm: Some("realm-old".into()),
            home_location: Some(IVec2::new(7, 8)),
            ..Default::default()
        };
        assert_eq!(config.startup_home(), Some(home("realm-old", 7, 8)));

        assert!(config.adopt_home("0xa"));
        assert_eq!(
            config.pinned_home(Some("0xa")),
            Some(home("realm-old", 7, 8))
        );
        assert_eq!(
            (config.home_realm.clone(), config.home_location),
            (None, None)
        );
        assert!(!config.adopt_home("0xa"));

        assert!(config.adopt_home("0xb"));
        assert_eq!(config.pinned_home(Some("0xb")), None);
    }

    #[test]
    fn an_account_with_its_own_home_keeps_it_over_the_accountless_one() {
        let mut config = AppConfig {
            home_location: Some(IVec2::new(7, 8)),
            ..Default::default()
        };
        config.homes.insert("0xa".into(), home("realm-a", 1, 2));
        assert!(config.adopt_home("0xa"));
        assert_eq!(config.pinned_home(Some("0xa")), Some(home("realm-a", 1, 2)));
        assert_eq!(config.home_location, None);
    }

    #[test]
    fn startup_uses_the_stored_sign_in_then_the_last_account() {
        let mut config = AppConfig::default();
        let address = Address::repeat_byte(0x11);
        let account = home_account(&address);
        assert_eq!(account, format!("0x{}", "11".repeat(20)));
        config.homes.insert(account.clone(), home("realm-a", 9, 9));
        config.homes.insert("0xb".into(), home("realm-b", 2, 2));

        config.home_last_account = Some("0xb".into());
        assert_eq!(config.home_location(), IVec2::new(2, 2));
        assert_eq!(config.home_realm(), "realm-b");

        config.previous_login = Some(PreviousLogin {
            root_address: address,
            ephemeral_key: Vec::new(),
            auth: Vec::new(),
            guest_account: false,
        });
        assert_eq!(config.home_location(), IVec2::new(9, 9));

        let old: AppConfig =
            serde_json::from_str(r#"{"home_realm":"r","home_location":[1,2]}"#).unwrap();
        assert_eq!(old.startup_home(), Some(home("r", 1, 2)));
    }
}
