//! Remote avatar playback: each remote avatar plays its received states on the clock that stamped
//! them, a measured delay behind the newest one (see [`crate::remote_timeline`]).
//!
//! Every frame, in order:
//! 1. [`ingest_remote_samples`] turns each [`PlayerPositionEvent`] into a sample of the avatar's
//!    [`RemoteTimeline`]: its clock floor, delay statistics and sample buffer.
//! 2. [`advance_remote_playheads`] moves each playhead toward `now − offset − delay` on real time,
//!    as the remote playback settings ([`RemotePlayback`]) of this frame say.
//! 3. [`sample_remote_poses`] reads each path at its playhead, and steps the movement state
//!    (grounded, the announced jump, air jump or glide, the take-off) to the points it passed.
//! 4. [`write_remote_poses`] writes the pose to the transform, and the path's own velocity and the
//!    movement state to the animation state.
//! 5. [`silence_probe::probe_silent_avatars`] asks Pulse for the state of an avatar whose newest
//!    state moves and that has heard nothing since: the delta that stopped it may be lost.
//!
//! The gait is the sender's gait blend at the playhead ([`RemoteGait`]), held while airborne. On
//! the far tier, which sends no blend, it comes from that velocity: the path's derivative at the
//! playhead, the speed the body is drawn moving at. The clip's pace always follows that speed.
//! The scene's movement clip is still applied from the newest received state, not from the
//! playhead.

use bevy::{
    ecs::entity::EntityHashMap,
    prelude::*,
    render::primitives::{Frustum, Sphere},
};

use common::{
    sets::SceneSets,
    structs::{
        avatar_tilt_quat, AvatarDynamicState, ForeignAvatar, MoveKind, PrimaryCamera,
        SceneDrivenAnim, SceneDrivenAnimationRequest,
    },
    util::QuatNormalizeExt,
};

use crate::{
    animate::{ActiveEmote, ActiveEmoteSource},
    remote_timeline::{
        buffer::{Inserted, SampleBuffer},
        clock::{ClockFloor, CLOCK_ROLLBACK_SECS},
        curve::{EdgeMode, PoseSampler, RenderedPose},
        delay::{DelayController, DelayMode, NeedPrior, PlayheadStep, SessionNeeds, Tier},
        state::{Announced, Locomotion, StateSampler},
        Pose, Sample, SampleKind,
    },
};
use comms::{
    global_crdt::{
        process_transport_updates, ForeignPlayer, PlayerPositionEvent, PlayerSceneAnimEvent,
    },
    pulse::{plugin::SilenceProbe, PulseSampleKind},
};
use dcl_component::{transform_and_parent::DclTransformAndParent, SceneEntityId};
use scene_runner::{
    update_world::mesh_collider::{GlobalGroundCollider, SceneColliderData},
    ContainingScene,
};

use bevy_console::ConsoleCommand;
use common::util::AsH160;
use comms::profile::UserProfile;
use console::{AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand};
use serde_json::json;

/// The clock epoch of states that come without a Pulse receipt. Their time is the sender's own
/// clock, which no Pulse epoch shares, so a Pulse state after them starts a new clock. The self
/// replica stamps its ghost's states with it too: they come back on a clock of their own.
pub(crate) const SENDER_CLOCK_EPOCH: u32 = u32::MAX;

/// How far behind the playhead, server seconds, samples are kept past the segment it plays. A
/// delay that grows at once (a fast attack, a new clock offset) sends the playhead back to its
/// goal by up to the delay's whole range, 0.06 to 0.6 s; the path there must still be drawn from
/// its samples rather than held at the oldest one kept.
const PRUNE_MARGIN_SECS: f64 = 0.6;

/// Regular delta gaps the cadence reads the tier from: enough that loss rarely lengthens all of
/// them at once. At 30% random loss, six gaps in a row lengthened by a loss come about once in
/// three and a half minutes.
const CADENCE_GAPS: usize = 6;
/// The far tier sends a delta every 200 ms, the nearer ones every 100 ms, and a lost delta leaves
/// one 200 ms gap among 100 ms ones. So the far tier is taken only once each of the last
/// [`CADENCE_GAPS`] gaps is over the first bound, and left on the first gap under the second.
const FAR_CADENCE_ABOVE_SECS: f64 = 0.17;
const NEAR_CADENCE_BELOW_SECS: f64 = 0.14;

/// Half a step of the `movement_blend` Pulse sends, 5 bits over 0 to 3: a blend at a gait's
/// index, the top of its speed range, arrives up to this much above it.
const BLEND_HALF_STEP: f32 = 3.0 / 31.0 / 2.0;
/// A blend at or below this is standing still: the sender sends none below it.
const BLEND_IDLE: f32 = 0.05;

/// Time constant of the scene clip's lean following its newest value, seconds: about one movement
/// interval, so a new lean blends in instead of snapping.
const TILT_BLEND_SECS: f32 = 0.1;

pub(crate) mod playback_probe;
pub(crate) use playback_probe::PlaybackProbe;
pub(crate) mod remote_playback;
pub(crate) use remote_playback::RemotePlayback;
pub(crate) mod silence_probe;

pub struct PlayerMovementPlugin;

impl Plugin for PlayerMovementPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MovementProfile>()
            .add_console_command::<MovementProfileCommand, _>(movement_profile)
            .add_console_command::<ForeignMovementCommand, _>(foreign_movement)
            .add_debug_section(DebugSection {
                title: "Multiplayer movement",
                query: "/foreign_movement",
                fields: &[
                    ("Remote players", "count"),
                    ("Profile", "name"),
                    ("Wallet", "wallet"),
                    ("Entity", "entity"),
                    ("Profile version", "version"),
                    ("Last target was a teleport", "teleport"),
                    ("Packet timestamp (s)", "timestamp"),
                    ("Time since receipt (s)", "age"),
                    ("Estimated packet interval (s)", "interval"),
                    ("Playback delay target (ms)", "timeline.delay_target_ms"),
                    ("Newest packet ahead of playback (ms)", "timeline.lead_ms"),
                    ("Rendered position (X / Y / Z)", "position"),
                    ("Target position (X / Y / Z)", "target"),
                    ("Target yaw (degrees)", "yaw"),
                    ("Packet velocity (X / Y / Z)", "velocity"),
                    ("Movement kind", "movement"),
                    (
                        "Remote players animated by a room clip",
                        "animation.room_clip",
                    ),
                    (
                        "Remote players animated by the velocity fallback",
                        "animation.fallback",
                    ),
                    (
                        "Remote players with a triggered emote or none yet",
                        "animation.other",
                    ),
                    ("Jump take-off in flight", "jump"),
                ],
                actions: &[("Inspect first remote player", "/movement_profile")],
                inputs: &[DebugInput {
                    label: "Inspect name or wallet",
                    field: "selector",
                    command: "/movement_profile {value}",
                    kind: DebugInputKind::Text,
                }],
            });
        remote_playback::add_remote_playback_console(app);
        add_playback_systems(app);
        // The scenes' colliders only in the Explorer: without them an avatar hanging in the air
        // comes down to the height it last stood at.
        app.add_systems(
            Update,
            find_remote_ground
                .after(advance_remote_playheads)
                .before(sample_remote_poses),
        );
    }
}

pub(crate) fn add_playback_systems(app: &mut App) {
    app.add_event::<SilenceProbe>();
    app.init_resource::<PulseClock>()
        .init_resource::<RemotePlayback>()
        .add_systems(
            Update,
            (
                ingest_remote_samples,
                update_foreign_scene_anim,
                advance_remote_playheads,
                sample_remote_poses,
                write_remote_poses,
                silence_probe::probe_silent_avatars,
            )
                .chain()
                // Apply the rejoin pose before PostLoop visibility can reveal the avatar.
                .after(process_transport_updates)
                // the jump take-off clip restarts on the frame `jump_time` is set, so the
                // animation must see that frame
                .before(SceneSets::PostLoop),
        );
}

#[derive(Resource, Default)]
struct MovementProfile(Option<String>);

/// Select a remote player by name or wallet. Omit the selector to inspect the first peer.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/movement_profile")]
struct MovementProfileCommand {
    selector: Vec<String>,
}

fn movement_profile(
    mut input: ConsoleCommand<MovementProfileCommand>,
    mut profile: ResMut<MovementProfile>,
) {
    if let Some(Ok(command)) = input.take() {
        profile.0 = (!command.selector.is_empty()).then(|| command.selector.join(" "));
        input.reply_ok("Movement profile selected");
    }
}

/// How many remote players each animation source currently drives.
#[derive(Debug, Default, PartialEq, Eq)]
struct AnimationSourceCounts {
    room_clip: usize,
    fallback: usize,
    other: usize,
}

impl AnimationSourceCounts {
    /// `None` is a player that has no animation state yet; it counts as neither source.
    fn count(sources: impl IntoIterator<Item = Option<ActiveEmoteSource>>) -> Self {
        let mut counts = Self::default();
        for source in sources {
            match source {
                Some(ActiveEmoteSource::SceneMovementAnim) => counts.room_clip += 1,
                Some(ActiveEmoteSource::VelocitySelected) => counts.fallback += 1,
                Some(ActiveEmoteSource::TriggeredEmote) | None => counts.other += 1,
            }
        }
        counts
    }
}

/// Read the newest received state, the playback and the rendered transform of a remote player.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/foreign_movement")]
struct ForeignMovementCommand;

fn foreign_movement(
    mut input: ConsoleCommand<ForeignMovementCommand>,
    filter: Res<MovementProfile>,
    real: Res<Time<Real>>,
    peers: Query<(
        Entity,
        &ForeignPlayer,
        Option<&UserProfile>,
        Option<&Transform>,
        Option<&RemoteTimeline>,
        Option<&AvatarDynamicState>,
    )>,
    emotes: Query<Option<&ActiveEmote>, With<ForeignPlayer>>,
) {
    let Some(Ok(_)) = input.take() else { return };
    let selector = filter.0.as_deref();
    let address = selector.and_then(|id| id.as_h160());
    let count = peers.iter().count();
    let animation = AnimationSourceCounts::count(emotes.iter().map(|e| e.map(|e| e.source())));
    let mut report = json!({
        "count": count,
        "selector": selector,
        "animation": {
            "room_clip": animation.room_clip,
            "fallback": animation.fallback,
            "other": animation.other,
        },
    });
    if let Some((entity, player, profile, pose, timeline, dynamics)) = peers
        .iter()
        .filter(|(_, player, profile, ..)| {
            selector.is_none_or(|id| {
                Some(player.address) == address
                    || profile.is_some_and(|p| p.content.name.eq_ignore_ascii_case(id))
            })
        })
        .min_by_key(|(entity, player, ..)| (player.address, *entity))
    {
        report["entity"] = json!(format!("{entity:?}"));
        report["wallet"] = json!(format!("{:#x}", player.address));
        report["name"] = json!(profile.map(|p| p.content.name.as_str()));
        report["version"] = json!(player.profile_version);
        movement_report(
            &mut report,
            pose,
            timeline,
            dynamics,
            real.elapsed_secs_f64(),
        );
    } else {
        report["unavailable"] = json!({"": if count == 0 {
            "No remote players are present"
        } else {
            "No remote player matches this name or wallet"
        }});
    }
    input.reply_ok(report.to_string());
}

/// The selected player's movement in the `/foreign_movement` report: its rendered transform, its
/// animation state and, once a state arrived, the newest one and its playback. The comms
/// end-to-end tool reads `position`, the rendered translation.
fn movement_report(
    report: &mut serde_json::Value,
    pose: Option<&Transform>,
    timeline: Option<&RemoteTimeline>,
    dynamics: Option<&AvatarDynamicState>,
    now_real: f64,
) {
    report["position"] = json!(pose.map(|t| t.translation.to_array()));
    report["jump"] = json!(dynamics.map(|d| d.jump_time > 0.0));
    report["movement"] = json!(dynamics.map(|d| match d.move_kind {
        MoveKind::Idle => "idle",
        MoveKind::Walk => "walk",
        MoveKind::Jog => "jog",
        MoveKind::Run => "run",
        MoveKind::Jump => "jump",
        MoveKind::DoubleJump => "double jump",
        MoveKind::Falling => "falling",
        MoveKind::LongFalling => "long falling",
        MoveKind::Glide => "glide",
        MoveKind::Emote => "emote",
    }));
    report["unavailable"] = json!({
        "": "No movement packet received for this player",
        "name": "Waiting for the player profile",
        "position": "The player has no rendered transform",
        "movement": "The player has no animation state",
        "jump": "The player has no animation state",
    });
    let Some((timeline, newest)) = timeline.and_then(|timeline| Some((timeline, timeline.newest?)))
    else {
        return;
    };
    let sample = &newest.sample;
    report["teleport"] = json!(newest.teleport);
    report["timestamp"] = json!(sample.server_secs);
    report["age"] = json!((now_real - sample.received_secs).max(0.0));
    report["interval"] = json!(timeline.cadence.interval());
    report["target"] = json!(sample.pose.position.to_array());
    report["velocity"] = json!(newest.velocity.to_array());
    report["yaw"] = json!(sample.pose.yaw.to_degrees());
    report["timeline"] = json!({
        "delay_target_ms": timeline.target_delay() * 1000.0,
        "lead_ms": timeline.step.map(|step| (sample.server_secs - step.t_play) * 1000.0),
        "rate": timeline.step.map(|step| step.rate),
        "buffered": timeline.buffer.points().len(),
        "offset_m": timeline.pose.map(|pose| pose.offset.length()),
        "extrapolating": timeline.pose.map(|pose| pose.extrapolating),
        "far_tier": timeline.cadence.tier() == Tier::Far,
    });
    report["unavailable"]["interval"] = json!("Too few regular packets to estimate the interval");
}

/// The clock floor of the Pulse server's clock and the needs measured against it, shared by
/// every remote avatar: one connection stamps them all, so an avatar first heard in a settled
/// session plays on the settled offset and from the session's delay from its first state. A new
/// clock epoch starts both over (see [`ClockFloor`], [`SessionNeeds`]).
#[derive(Resource, Default)]
struct PulseClock {
    floor: ClockFloor,
    needs: SessionNeeds,
}

impl PulseClock {
    /// Takes in one Pulse sample of any avatar.
    fn observe(&mut self, sample: &Sample) {
        if self.floor.observe(sample) {
            self.needs = SessionNeeds::default();
        }
    }

    /// The session's prior for an avatar at `tier` that received `sample`: `None` for a sample
    /// of another clock, such as its sender's own.
    fn prior(&self, tier: Tier, sample: &Sample) -> Option<NeedPrior> {
        let theta = self.floor.theta_for(sample)?;
        self.needs.prior(tier, theta)
    }
}

/// The gait blend a remote avatar's sender sends, read at the playhead
/// ([`Locomotion::movement_blend`]). `None` where the server sends none (the far tier): the
/// animation then reads the gait from the drawn speed.
#[derive(Component, Default, Clone, Copy, Debug, PartialEq)]
pub struct RemoteGait(pub(crate) Option<f32>);

impl RemoteGait {
    /// The gait the sender shows, as its blend defines it: 0 idle, up to 1 walk, up to 2 jog,
    /// up to 3 run.
    pub(crate) fn move_kind(self) -> Option<MoveKind> {
        let blend = self.0?;
        Some(if blend <= BLEND_IDLE {
            MoveKind::Idle
        } else if blend <= 1.0 + BLEND_HALF_STEP {
            MoveKind::Walk
        } else if blend <= 2.0 + BLEND_HALF_STEP {
            MoveKind::Jog
        } else {
            MoveKind::Run
        })
    }
}

/// One remote avatar's playback: its received states on the clock that stamped them, a playhead a
/// measured delay behind the newest one, and the pose drawn there.
#[derive(Component)]
pub(crate) struct RemoteTimeline {
    /// The clock floor of this avatar's states without a receipt: they carry their sender's own
    /// clock, which no other avatar shares. Pulse states read [`PulseClock`].
    sender_clock: ClockFloor,
    delay: DelayController,
    buffer: SampleBuffer,
    sampler: PoseSampler,
    cadence: Cadence,
    /// The newest state taken in on the current clock.
    newest: Option<Received>,
    /// This frame's playhead, from [`advance_remote_playheads`].
    step: Option<PlayheadStep>,
    /// This frame's pose, from [`sample_remote_poses`].
    pose: Option<RenderedPose>,
    states: StateSampler,
    /// This frame's movement state, from [`sample_remote_poses`].
    locomotion: Option<Locomotion>,
    /// This frame's ground under the avatar, m, from [`find_remote_ground`]: looked for only
    /// while it hangs in the air past its newest state, `None` otherwise or with no collider
    /// under it.
    ground: Option<f32>,
}

impl RemoteTimeline {
    /// A new avatar's playback, `prior` being its session's needs at the starting cadence.
    fn new(prior: Option<NeedPrior>) -> Self {
        let cadence = Cadence::default();
        Self {
            sender_clock: ClockFloor::default(),
            delay: DelayController::new(DelayMode::default(), cadence.tier(), prior),
            buffer: SampleBuffer::new(cadence.tier()),
            sampler: new_sampler(),
            cadence,
            newest: None,
            step: None,
            pose: None,
            states: StateSampler::default(),
            locomotion: None,
            ground: None,
        }
    }

    /// Where to look for the ground under the avatar this frame: where it was last drawn, while
    /// its playhead is past the newest state of an avatar in the air and the extrapolation's
    /// window ([`PoseSampler::hangs`]). `None` otherwise: no other avatar is asked about.
    fn hanging_at(&self) -> Option<Vec3> {
        let (step, pose) = (self.step?, self.pose?);
        self.sampler
            .hangs(&self.buffer, step.t_play)
            .then_some(pose.position)
    }

    /// The delay the playhead plays behind the newest state's server time, seconds: the measured
    /// target, or the fixed one the remote playback settings hold.
    pub(crate) fn target_delay(&self) -> f64 {
        self.delay.target_delay()
    }

    /// Plays as `playback` says from now on, without starting over: its delay mode and fixed
    /// delay, which the playhead reaches as it reaches any new target, and how the pose is drawn
    /// and corrected.
    fn follow(&mut self, playback: &RemotePlayback) {
        if self.delay.mode() != playback.delay_mode {
            self.delay.set_mode(playback.delay_mode);
        }
        self.delay.set_fixed(playback.fixed_delay());
        self.sampler.tune(playback.shaping);
    }

    /// Takes in one received state, `frame_dt_real` being the real length of the frame that
    /// decoded it and `pulse_clock` the Pulse clock's floor and needs. Returns whether it is the
    /// newest state now: newer than every kept one, or the newest one's tick sent again.
    ///
    /// A state of another clock epoch, or one more than [`CLOCK_ROLLBACK_SECS`] behind the newest
    /// (a server restart, a sender's restarted clock), starts the buffer over: times of two
    /// clocks are not comparable. The delay statistics stay; the link did not change.
    fn ingest(
        &mut self,
        received: Received,
        frame_dt_real: f64,
        pulse_clock: &mut PulseClock,
    ) -> bool {
        let mut sample = received.sample;
        let new_clock = self.newest.is_some_and(|newest| {
            newest.sample.clock_epoch != sample.clock_epoch
                || sample.server_secs < newest.sample.server_secs - CLOCK_ROLLBACK_SECS
        });
        if new_clock {
            self.sender_clock = ClockFloor::default();
            self.buffer.reset(self.cadence.tier());
            self.cadence.restart();
            self.states.restart();
            self.delay.restart();
            self.newest = None;
            if sample.kind == SampleKind::Teleport {
                // The pose starts from the new clock's first state instead of easing from the old
                // path, however short the distance.
                let shaping = *self.sampler.shaping();
                self.sampler = new_sampler();
                self.sampler.tune(shaping);
            }
        }
        let clock = if sample.clock_epoch == SENDER_CLOCK_EPOCH {
            self.sender_clock.observe(&sample);
            &self.sender_clock
        } else {
            pulse_clock.observe(&sample);
            &pulse_clock.floor
        };
        let theta = clock
            .theta_for(&sample)
            .unwrap_or(sample.received_secs - sample.server_secs);

        let tier = self.cadence.tier();
        self.cadence.observe(&sample);
        if self.cadence.tier() != tier {
            self.delay.set_tier(self.cadence.tier());
            self.buffer.set_tier(self.cadence.tier());
        }
        if self.cadence.tier() == Tier::Far {
            // The far tier sends neither velocity nor gait blend: what the decoder holds is from
            // the last nearer state.
            sample.pose.velocity = None;
            sample.pose.movement_blend = None;
        }

        let taken = self.delay.observe(&sample, theta, frame_dt_real);
        if sample.clock_epoch != SENDER_CLOCK_EPOCH {
            for need in taken.into_iter().flatten() {
                pulse_clock.needs.insert(self.cadence.tier(), need, theta);
            }
        }
        let newest = match self.buffer.insert(sample) {
            Inserted::Newest => true,
            // The newest tick sent again (an emote's full state, a teleport on the tick of a
            // delta) carries the newest movement state too.
            Inserted::Duplicate => self
                .newest
                .is_some_and(|newest| newest.sample.server_secs == sample.server_secs),
            Inserted::Reordered | Inserted::Stale => false,
        };
        if newest {
            self.newest = Some(Received { sample, ..received });
        }
        newest
    }

    /// Moves the playhead for a frame `dt_real` long ending at `now_real`, real seconds, as
    /// `playback` says.
    fn advance(
        &mut self,
        now_real: f64,
        dt_real: f64,
        pulse_clock: &ClockFloor,
        playback: &RemotePlayback,
    ) {
        self.follow(playback);
        let Some(newest) = self.newest else { return };
        let clock = if newest.sample.clock_epoch == SENDER_CLOCK_EPOCH {
            &self.sender_clock
        } else {
            pulse_clock
        };
        // Until its clock has a regular delta, the newest state's own offset: a state that is not
        // a delta may be seconds old, and then the avatar holds it until a delta comes.
        let theta = clock
            .theta_for(&newest.sample)
            .unwrap_or(newest.sample.received_secs - newest.sample.server_secs);
        let buffer = &self.buffer;
        let at_rest = |a: f64, b: f64| buffer.at_rest(a, b);
        self.step = Some(
            self.delay
                .advance_to(now_real, theta, dt_real, at_rest, &playback.pace),
        );
    }

    /// Reads the path and the movement state at this frame's playhead, `now` being the frame's
    /// local virtual time and `dt` its virtual length, then drops the samples it no longer needs.
    /// `in_view` tells whether an avatar standing at a position is in the camera's view.
    fn sample(&mut self, dt_real: f64, dt: f64, now: f64, in_view: impl Fn(Vec3) -> bool) {
        let Some(step) = self.step else { return };
        self.pose = self
            .sampler
            .sample_on(&self.buffer, &step, dt_real, in_view, self.ground);
        self.locomotion = self
            .states
            .advance(self.buffer.points(), &step, dt_real.min(dt), now);
        self.buffer.prune(step.t_play - PRUNE_MARGIN_SECS);
    }
}

fn new_sampler() -> PoseSampler {
    PoseSampler::new(EdgeMode::default())
}

/// A received state as playback takes it: its sample, and what the debug report reads from the
/// newest one.
#[derive(Clone, Copy)]
struct Received {
    sample: Sample,
    /// As received, before the far tier's is dropped from the sample.
    velocity: Vec3,
    teleport: bool,
    /// The Pulse sequence of the state; 0 for a state without a receipt.
    seq: u32,
}

impl Received {
    /// A Pulse state is timed by its receipt: the server tick, the time the transport read it and
    /// the connection's clock epoch. A state without one is read as a regular delta stamped by its
    /// sender's own clock, received at this frame's real time, on [`SENDER_CLOCK_EPOCH`]. A state
    /// flagged as a teleport snaps whatever its kind. `animated`: the sender plays a movement
    /// animation.
    fn from_event(ev: &PlayerPositionEvent, real: &Time<Real>, animated: bool) -> Self {
        let transform = DclTransformAndParent {
            translation: ev.translation,
            rotation: ev.rotation,
            scale: Vec3::ONE,
            parent: SceneEntityId::WORLD_ORIGIN,
        }
        .to_bevy_transform();
        let (kind, received_secs, clock_epoch, seq) = match ev.receipt {
            Some(receipt) => (
                sample_kind(receipt.kind),
                receipt.received_secs(real),
                receipt.clock_epoch,
                receipt.seq,
            ),
            None => (
                SampleKind::Delta,
                real.elapsed_secs_f64(),
                SENDER_CLOCK_EPOCH,
                0,
            ),
        };
        let yaw = transform
            .rotation
            .normalize_or_identity()
            .to_euler(EulerRot::YXZ)
            .0;
        Self {
            sample: Sample {
                server_secs: ev.timestamp,
                received_secs,
                kind: if ev.teleport {
                    SampleKind::Teleport
                } else {
                    kind
                },
                clock_epoch,
                pose: Pose {
                    position: transform.translation,
                    velocity: Some(ev.velocity),
                    yaw,
                    grounded: ev.grounded.unwrap_or(true),
                    jump_count: ev.jump_count,
                    announced: match ev.move_kind() {
                        Some(MoveKind::Jump) => Announced::Jump,
                        Some(MoveKind::DoubleJump) => Announced::DoubleJump,
                        Some(MoveKind::Glide) => Announced::Glide,
                        _ => Announced::None,
                    },
                    movement_blend: Some(ev.movement_blend),
                    full_velocity: animated,
                    half_step: ev.precision,
                },
            },
            velocity: ev.velocity,
            teleport: ev.teleport,
            seq,
        }
    }
}

fn sample_kind(kind: PulseSampleKind) -> SampleKind {
    match kind {
        PulseSampleKind::Delta => SampleKind::Delta,
        PulseSampleKind::ResyncReply => SampleKind::ResyncReply,
        PulseSampleKind::Full => SampleKind::Full,
        PulseSampleKind::Teleport => SampleKind::Teleport,
        PulseSampleKind::Join => SampleKind::Join,
        PulseSampleKind::Replay => SampleKind::Replay,
    }
}

/// The server-time gaps between one avatar's regular deltas: the receiver's only view of the
/// interest tier the server serves that avatar at. Nothing received names the tier, and the
/// observer's distance does not settle it either: the server's tier radii are configurable, and a
/// parcel-set realm serves everyone at the near tier. The near and middle tiers both carry the
/// sender's 100 ms cadence (they differ in the tick a delta waits for, which the measured delay
/// covers), the far tier one delta per 200 ms tick. So the cadence tells the far tier alone, and
/// every other avatar plays as the middle tier: its cold-start delay waits for the middle tier's
/// slower tick, and the near tier's measured delay replaces it within a second.
#[derive(Default)]
struct Cadence {
    previous: Option<f64>,
    /// The last [`CADENCE_GAPS`] gaps, server seconds; `next` is overwritten first.
    gaps: [f64; CADENCE_GAPS],
    next: usize,
    /// Gaps taken in, up to [`CADENCE_GAPS`].
    filled: usize,
    far: bool,
}

impl Cadence {
    fn observe(&mut self, sample: &Sample) {
        if sample.kind != SampleKind::Delta {
            return;
        }
        let Some(previous) = self.previous.replace(sample.server_secs) else {
            return;
        };
        let gap = sample.server_secs - previous;
        if gap <= 0.0 {
            self.previous = Some(previous);
            return;
        }
        // A longer gap is a pause or a loss, not the cadence.
        if gap > Tier::Far.interval_cap() {
            return;
        }
        self.gaps[self.next] = gap;
        self.next = (self.next + 1) % CADENCE_GAPS;
        self.filled = (self.filled + 1).min(CADENCE_GAPS);
        self.far = if self.far {
            gap >= NEAR_CADENCE_BELOW_SECS
        } else {
            self.interval()
                .is_some_and(|interval| interval > FAR_CADENCE_ABOVE_SECS)
        };
    }

    /// The shortest of the last [`CADENCE_GAPS`] gaps between regular deltas, server seconds,
    /// once that many were seen: a loss only lengthens a gap.
    fn interval(&self) -> Option<f64> {
        (self.filled == CADENCE_GAPS).then(|| self.gaps.iter().copied().fold(f64::MAX, f64::min))
    }

    fn tier(&self) -> Tier {
        if self.far {
            Tier::Far
        } else {
            Tier::Mid
        }
    }

    /// A new clock: the next gap is measured from its first delta. The gaps seen stay; the
    /// distance to the avatar did not change.
    fn restart(&mut self) {
        self.previous = None;
    }
}

/// Pending scene-driven animation for a foreign player, fed by [`PlayerSceneAnimEvent`] (which rides
/// LiveKit, separate from the Pulse position stream) and applied in sync with the position packet
/// whose motion it belongs to, so the clip starts/stops with the visible avatar. Ordering/dedup is
/// already done in `global_crdt` (by the sender's sequence), so events arrive here in order.
#[derive(Component, Default)]
struct PendingSceneAnim {
    /// The animation awaiting its movement trigger (`None` = clear). Fired in sync with the position
    /// packet whose motion it belongs to: the next packet arms it ([`fire_on_next_movement`]) and the
    /// one after fires it, delaying the clip by ~one packet interval so it lands with the delayed
    /// body rather than ahead of it. As a backstop — a static sender stops sending packets — it
    /// also fires once the playback delay elapses from receipt. `None` once applied.
    pending: Option<Option<SceneDrivenAnimationRequest>>,
    /// Local time the pending anim was received, for the backstop.
    received_at: f64,
    /// Whether the next movement packet should fire `pending` (vs. merely arm it; see `pending`).
    fire_on_next_movement: bool,
    /// Render-only lean from the latest scene-anim event, composed onto the played yaw each frame.
    /// Tracked continuously (not gated on the apply delay like the clip) since it's a pose
    /// overlay, not a transition. `IDENTITY` = upright.
    tilt: Quat,
    /// The lean drawn, following `tilt` with [`TILT_BLEND_SECS`] so a change blends in.
    shown_tilt: Quat,
    /// The player has sent a movement animation: from then on its velocity is read as how the
    /// body moves (see `Pose::full_velocity`).
    animated: bool,
}

fn ingest_remote_samples(
    mut commands: Commands,
    mut move_events: EventReader<PlayerPositionEvent>,
    mut players: Query<
        (Option<&mut RemoteTimeline>, Option<&mut PendingSceneAnim>),
        With<ForeignAvatar>,
    >,
    mut pulse_clock: ResMut<PulseClock>,
    playback: Res<RemotePlayback>,
    real: Res<Time<Real>>,
) {
    let frame_dt_real = real.delta_secs_f64();
    // Avatars first seen this frame: their timeline is inserted at the end, so every state of the
    // frame reaches it.
    let mut first_seen = EntityHashMap::<RemoteTimeline>::default();
    for ev in move_events.read() {
        let Ok((timeline, pending)) = players.get_mut(ev.player) else {
            continue;
        };
        let animated = pending.as_ref().is_some_and(|slot| slot.animated);
        let received = Received::from_event(ev, &real, animated);
        let Some(mut timeline) = timeline else {
            first_seen
                .entry(ev.player)
                .or_insert_with(|| {
                    let prior = pulse_clock.prior(Cadence::default().tier(), &received.sample);
                    let mut timeline = RemoteTimeline::new(prior);
                    // in the settings' delay mode from its first state
                    timeline.follow(&playback);
                    timeline
                })
                .ingest(received, frame_dt_real, &mut pulse_clock);
            continue;
        };
        if !timeline.ingest(received, frame_dt_real, &mut pulse_clock) {
            continue;
        }
        // Movement trigger: the first packet after an anim arrives arms it; the next one
        // fires it, in sync with the motion (see `PendingSceneAnim`).
        if let Some(mut pending) = pending {
            if pending.pending.is_some() {
                if pending.fire_on_next_movement {
                    let anim = pending.pending.take().unwrap();
                    commands
                        .entity(ev.player)
                        .try_insert(SceneDrivenAnim { active: anim });
                } else {
                    pending.fire_on_next_movement = true;
                }
            }
        }
    }
    for (player, timeline) in first_seen {
        commands.entity(player).try_insert((
            timeline,
            AvatarDynamicState::default(),
            RemoteGait::default(),
            PendingSceneAnim::default(),
        ));
    }
}

/// Stash each incoming [`PlayerSceneAnimEvent`] as the player's pending animation, to be applied by
/// the movement trigger (see [`PendingSceneAnim`]). Events arrive in order; if a newer one lands
/// before the previous has fired, the previous is applied first (apply-before-overwrite) so it
/// isn't silently dropped.
fn update_foreign_scene_anim(
    mut commands: Commands,
    mut anim_events: EventReader<PlayerSceneAnimEvent>,
    mut players: Query<&mut PendingSceneAnim>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    for ev in anim_events.read() {
        let tilt = avatar_tilt_quat(ev.tilt.0, ev.tilt.1);
        // The next movement packet arms the clip and the one after fires it (see `PendingSceneAnim`),
        // delaying the anim by ~one packet interval so it lands in sync with the delayed body.
        if let Ok(mut slot) = players.get_mut(ev.player) {
            if let Some(anim) = slot.pending.take() {
                commands
                    .entity(ev.player)
                    .try_insert(SceneDrivenAnim { active: anim });
            }
            slot.pending = Some(ev.anim.clone());
            slot.received_at = now;
            slot.fire_on_next_movement = false;
            slot.tilt = tilt;
            slot.animated |= ev.anim.is_some();
        } else {
            commands.entity(ev.player).try_insert(PendingSceneAnim {
                pending: Some(ev.anim.clone()),
                received_at: now,
                fire_on_next_movement: false,
                tilt,
                shown_tilt: Quat::IDENTITY,
                animated: ev.anim.is_some(),
            });
        }
    }
}

fn advance_remote_playheads(
    mut timelines: Query<&mut RemoteTimeline>,
    pulse_clock: Res<PulseClock>,
    playback: Res<RemotePlayback>,
    real: Res<Time<Real>>,
) {
    let now_real = real.elapsed_secs_f64();
    let dt_real = real.delta_secs_f64();
    for mut timeline in timelines.iter_mut() {
        timeline.advance(now_real, dt_real, &pulse_clock.floor, &playback);
    }
}

/// The ground under each remote avatar that hangs in the air past its newest state, for it to
/// come down to: the highest collider under where it was last drawn, in the scenes there and the
/// ground outside them. Only such avatars are asked about, one ball cast each per scene.
fn find_remote_ground(
    mut timelines: Query<&mut RemoteTimeline>,
    containing: ContainingScene,
    mut scenes: Query<&mut SceneColliderData>,
    global_ground: Query<Entity, With<GlobalGroundCollider>>,
) {
    for mut timeline in timelines.iter_mut() {
        let Some(at) = timeline.hanging_at() else {
            timeline.ground = None;
            continue;
        };
        let mut ground: Option<f32> = None;
        for scene in containing
            .get_position(at)
            .into_iter()
            .chain(global_ground.iter())
        {
            let Ok(mut colliders) = scenes.get_mut(scene) else {
                continue;
            };
            if let Some((height, _)) = colliders.get_ground(at) {
                let y = at.y - height;
                ground = Some(ground.map_or(y, |highest| highest.max(y)));
            }
        }
        timeline.ground = ground;
    }
}

/// A remote avatar standing at a position is in view when a sphere this far above it, m, of
/// [`AVATAR_RADIUS`], touches the camera's frustum: it holds the body and the nametag.
const AVATAR_MIDDLE: f32 = 1.0;
const AVATAR_RADIUS: f32 = 1.5;

fn sample_remote_poses(
    mut timelines: Query<&mut RemoteTimeline>,
    camera: Query<&Frustum, With<PrimaryCamera>>,
    real: Res<Time<Real>>,
    time: Res<Time>,
) {
    let dt_real = real.delta_secs_f64();
    let dt = time.delta_secs_f64();
    let now = time.elapsed_secs_f64();
    // Last frame's frustum, asked only for a correction past the unseen snap's size. Without one
    // camera everything counts as in view, so nothing snaps for being unseen.
    let frustum = camera.single().ok();
    let in_view = |position: Vec3| {
        frustum.is_none_or(|frustum| {
            let sphere = Sphere {
                center: (position + Vec3::Y * AVATAR_MIDDLE).into(),
                radius: AVATAR_RADIUS,
            };
            frustum.intersects_sphere(&sphere, true)
        })
    };
    for mut timeline in timelines.iter_mut() {
        timeline.sample(dt_real, dt, now, in_view);
    }
}

/// Writes a remote avatar's movement state to its animation state.
///
/// `jump_time` is the take-off of the jump in flight (`-1.0` for none): the animation starts the
/// take-off clip in the frame it is set and the falling loop follows. A falling avatar is one off
/// the ground without a take-off. DoubleJump / Glide select the matching clip; a Jump, or no
/// announced state, clears a previously applied DoubleJump / Glide so the picker reclaims.
fn apply_locomotion(dynamic_state: &mut AvatarDynamicState, locomotion: &Locomotion) {
    dynamic_state.jump_time = locomotion.take_off.unwrap_or(-1.0);
    dynamic_state.ground_height = if locomotion.grounded { 0.0 } else { 1.0 };
    match locomotion.announced {
        Announced::DoubleJump => dynamic_state.move_kind = MoveKind::DoubleJump,
        Announced::Glide => dynamic_state.move_kind = MoveKind::Glide,
        Announced::Jump | Announced::None => {
            if matches!(
                dynamic_state.move_kind,
                MoveKind::DoubleJump | MoveKind::Glide
            ) {
                dynamic_state.move_kind = MoveKind::Idle;
            }
        }
    }
}

fn write_remote_poses(
    mut commands: Commands,
    mut avatars: Query<(
        Entity,
        &RemoteTimeline,
        &mut Transform,
        &mut AvatarDynamicState,
        &mut RemoteGait,
        Option<&mut PendingSceneAnim>,
    )>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    for (foreign_ent, timeline, mut actual, mut dynamic_state, mut gait, mut maybe_pending) in
        avatars.iter_mut()
    {
        let (Some(pose), Some(locomotion)) = (timeline.pose, timeline.locomotion) else {
            continue;
        };
        actual.translation = pose.position;
        // The path's own velocity, without the correction offset's motion: the gait follows the
        // movement played, not the corrections.
        dynamic_state.velocity = pose.velocity;
        apply_locomotion(&mut dynamic_state, &locomotion);
        gait.0 = locomotion.movement_blend;

        // Compose the render-only lean onto the played yaw. The yaw itself is what scenes read
        // through the CRDT transform, so the lean never enters it.
        let tilt = match maybe_pending.as_deref_mut() {
            Some(pending) => {
                let blend = 1.0 - (-time.delta_secs() / TILT_BLEND_SECS).exp();
                pending.shown_tilt = pending.shown_tilt.slerp(pending.tilt, blend);
                pending.shown_tilt
            }
            None => Quat::IDENTITY,
        };
        actual.rotation = Quat::from_rotation_y(pose.yaw) * tilt;

        // Backstop: the movement trigger fires the pending anim in sync with the motion, but a
        // static sender stops sending packets — so once the playback delay elapses from receipt
        // with no trigger, apply it anyway rather than strand it.
        if let Some(mut pending) = maybe_pending {
            if pending.pending.is_some() && now >= pending.received_at + timeline.target_delay() {
                let anim = pending.pending.take().unwrap();
                commands
                    .entity(foreign_ent)
                    .try_insert(SceneDrivenAnim { active: anim });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::VecDeque, time::Duration};

    use bevy::time::TimeUpdateStrategy;
    use comms::pulse::PulseReceipt;
    use dcl_component::{
        proto_components::kernel::comms::rfc4::movement::GlideState,
        transform_and_parent::{DclQuat, DclTranslation},
    };

    use super::*;

    /// A 60 Hz frame.
    const FRAME: Duration = Duration::from_micros(16_667);
    /// A 10 Hz frame, for the movement state tests.
    const STEP: Duration = Duration::from_millis(100);
    /// Server clock minus the receiver's real clock, seconds.
    const SERVER_AHEAD: f64 = 1000.0;

    /// The playback systems on clocks that advance `frame` per update, real and virtual alike, with
    /// one remote avatar that has received nothing yet.
    fn app_with_avatar(frame: Duration) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(frame))
            .add_event::<PlayerPositionEvent>()
            .add_event::<PlayerSceneAnimEvent>();
        add_playback_systems(&mut app);
        let avatar = app
            .world_mut()
            .spawn((ForeignAvatar, Transform::default()))
            .id();
        // the clocks read zero until their second update
        app.update();
        (app, avatar)
    }

    /// A grounded state at `x` on the x axis, moving along it at `speed`, without a receipt.
    fn event(avatar: Entity, s: f64, x: f32, speed: f32) -> PlayerPositionEvent {
        PlayerPositionEvent {
            player: avatar,
            timestamp: s,
            translation: DclTranslation::from_bevy_translation(Vec3::new(x, 0.0, 0.0)),
            rotation: DclQuat::default(),
            velocity: Vec3::new(speed, 0.0, 0.0),
            grounded: Some(true),
            jump_count: 0,
            glide_state: GlideState::PropClosed,
            jumping: false,
            movement_blend: 0.0,
            teleport: false,
            precision: Vec3::ZERO,
            receipt: None,
        }
    }

    /// `ev` announcing `kind` as a sender does: by its jump count and glider state.
    fn announce(ev: &mut PlayerPositionEvent, kind: Option<MoveKind>) {
        (ev.jump_count, ev.glide_state) = match kind {
            Some(MoveKind::Jump) => (1, GlideState::PropClosed),
            Some(MoveKind::DoubleJump) => (2, GlideState::PropClosed),
            Some(MoveKind::Glide) => (2, GlideState::Gliding),
            _ => (0, GlideState::PropClosed),
        };
    }

    /// `ev` as a Pulse state the transport read `received_secs` into the real clock's elapsed
    /// time, paired with that time.
    fn pulse(
        app: &App,
        mut ev: PlayerPositionEvent,
        kind: PulseSampleKind,
        clock_epoch: u32,
        received_secs: f64,
    ) -> (f64, PlayerPositionEvent) {
        let real = app.world().resource::<Time<Real>>();
        ev.teleport |= kind == PulseSampleKind::Teleport;
        ev.receipt = Some(PulseReceipt {
            kind,
            seq: 0,
            clock_epoch,
            received_at: real.first_update().unwrap() + Duration::from_secs_f64(received_secs),
        });
        (received_secs, ev)
    }

    /// Transport latency of the `k`th delta beyond the fastest, seconds: spread evenly over 0–30
    /// ms in a fixed order.
    fn jitter(k: usize) -> f64 {
        0.030 * (k as f64 * 0.618_034).fract()
    }

    /// Regular deltas of a sender walking along +x at 1 m/s from `x0`, one per 100 ms of server
    /// time from `s0`, on `clock_epoch`; the server clock runs `ahead` of the real one, and each
    /// delta takes 20 ms plus [`jitter`] to reach the transport.
    fn walk(
        app: &App,
        avatar: Entity,
        (s0, x0): (f64, f32),
        count: usize,
        clock_epoch: u32,
        ahead: f64,
    ) -> Vec<(f64, PlayerPositionEvent)> {
        (0..count)
            .map(|k| {
                let s = s0 + 0.1 * k as f64;
                let ev = event(avatar, s, x0 + 0.1 * k as f32, 1.0);
                let received = s - ahead + 0.020 + jitter(k);
                pulse(app, ev, PulseSampleKind::Delta, clock_epoch, received)
            })
            .collect()
    }

    fn feed(mut states: Vec<(f64, PlayerPositionEvent)>) -> VecDeque<(f64, PlayerPositionEvent)> {
        states.sort_by(|a, b| a.0.total_cmp(&b.0));
        states.into()
    }

    /// One frame: the states the transport read by the frame's real time are decoded in it.
    fn frame(app: &mut App, feed: &mut VecDeque<(f64, PlayerPositionEvent)>) {
        let next = real_now(app) + FRAME.as_secs_f64();
        while feed.front().is_some_and(|(r, _)| *r <= next) {
            let (_, ev) = feed.pop_front().unwrap();
            app.world_mut().send_event(ev);
        }
        app.update();
    }

    /// Frames until the avatar's first state was decoded and its timeline exists.
    fn until_first_state(
        app: &mut App,
        avatar: Entity,
        feed: &mut VecDeque<(f64, PlayerPositionEvent)>,
    ) {
        while app.world().get::<RemoteTimeline>(avatar).is_none() {
            frame(app, feed);
        }
    }

    fn real_now(app: &App) -> f64 {
        app.world().resource::<Time<Real>>().elapsed_secs_f64()
    }

    fn timeline(app: &App, avatar: Entity) -> &RemoteTimeline {
        app.world().get::<RemoteTimeline>(avatar).unwrap()
    }

    fn rendered_x(app: &App, avatar: Entity) -> f32 {
        app.world().get::<Transform>(avatar).unwrap().translation.x
    }

    fn t_play(app: &App, avatar: Entity) -> f64 {
        timeline(app, avatar).step.unwrap().t_play
    }

    /// A teleport is shown at its server time, a delay after it arrived, as a cut: the avatar holds
    /// its last walked position until the playhead reaches the teleport and is then at the new
    /// place, never in between. Three metres is short of every distance rule, so only the
    /// teleport's own flag can make the cut.
    #[test]
    fn a_teleport_snaps_when_the_playhead_reaches_it() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s0 = SERVER_AHEAD + 0.5;
        let mut states = walk(&app, avatar, (s0, 0.0), 31, 0, SERVER_AHEAD);
        let s_teleport = s0 + 3.1;
        let r_teleport = s_teleport - SERVER_AHEAD + 0.020;
        let teleport = event(avatar, s_teleport, 6.1, 1.0);
        states.push(pulse(
            &app,
            teleport,
            PulseSampleKind::Teleport,
            0,
            r_teleport,
        ));
        states.extend(walk(
            &app,
            avatar,
            (s_teleport + 0.1, 6.2),
            10,
            0,
            SERVER_AHEAD,
        ));
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);

        let mut cut = None;
        let mut seen_arrival = false;
        while real_now(&app) < 5.5 {
            frame(&mut app, &mut feed);
            let (t, x) = (t_play(&app, avatar), rendered_x(&app, avatar));
            let newest = timeline(&app, avatar).newest.unwrap().sample.server_secs;
            if newest == s_teleport && !seen_arrival {
                seen_arrival = true;
                assert!(t < s_teleport, "the teleport played on arrival");
            }
            assert!(
                !(3.05..6.05).contains(&x),
                "the avatar crossed the teleport: x {x} at {t}"
            );
            if t < s_teleport {
                assert!(
                    x < 3.05,
                    "the avatar left before the teleport: x {x} at {t}"
                );
            } else if cut.is_none() {
                cut = Some((t, x));
            }
        }
        assert!(seen_arrival);
        let (t, x) = cut.expect("the playhead never reached the teleport");
        let expected = 6.1 + (t - s_teleport) as f32;
        assert!(
            (x - expected).abs() < 0.02,
            "the frame reaching the teleport draws x {x}, the teleport's path {expected}"
        );
    }

    /// A server whose clock restarts within a connection sends times a long way behind the kept
    /// ones. They start the buffer over and play on their own, instead of sorting in front of
    /// the old clock's states.
    #[test]
    fn a_clock_rollback_of_more_than_a_minute_starts_the_buffer_over() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let old_ahead = 5000.0;
        let mut states = walk(&app, avatar, (old_ahead + 0.5, 0.0), 20, 0, old_ahead);
        // The old clock's last delta was sent at 2.4 s real; the restarted one counts from 20 s.
        let new_ahead = 20.0 - 2.5;
        let restart = walk(&app, avatar, (20.0, 2.0), 20, 0, new_ahead);
        let first_restarted = restart[0].1.timestamp;
        states.extend(restart);
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);

        let mut restarted = false;
        // while the new clock's walk still arrives
        while real_now(&app) < 4.0 {
            frame(&mut app, &mut feed);
            let timeline = timeline(&app, avatar);
            if timeline.newest.unwrap().sample.server_secs < old_ahead {
                restarted = true;
                let kept: Vec<f64> = timeline.buffer.points().iter().map(|p| p.s).collect();
                assert!(
                    kept.iter().all(|&s| s >= first_restarted),
                    "the old clock's states stayed in the buffer: {kept:?}"
                );
            }
        }
        assert!(restarted);
        let t = t_play(&app, avatar);
        assert!(t < 100.0, "the playhead stayed on the old clock: {t}");
        let expected = 2.0 + (t - first_restarted) as f32;
        let x = rendered_x(&app, avatar);
        assert!(
            (x - expected).abs() < 0.05,
            "the avatar does not play the new clock's walk: x {x}, expected {expected}"
        );
    }

    /// A sender that stops sends nothing until it moves again. Five seconds of that silence are not
    /// a slow network: the delay stays where the walk left it, the avatar stands without drifting,
    /// and the walk resumes without the playhead jumping.
    #[test]
    fn five_seconds_of_silence_leave_the_delay_where_it_was() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s0 = SERVER_AHEAD + 0.5;
        let mut states = walk(&app, avatar, (s0, 0.0), 40, 0, SERVER_AHEAD);
        let s_stop = s0 + 4.0;
        let r_stop = s_stop - SERVER_AHEAD + 0.020 + jitter(40);
        let stop = event(avatar, s_stop, 3.95, 0.0);
        states.push(pulse(&app, stop, PulseSampleKind::Delta, 0, r_stop));
        let s_resume = s_stop + 5.0;
        let r_resume = s_resume - SERVER_AHEAD;
        states.extend(walk(&app, avatar, (s_resume, 4.0), 15, 0, SERVER_AHEAD));
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);

        let mut before_silence = None;
        let mut standing_at = None;
        while real_now(&app) < r_resume + 1.5 {
            frame(&mut app, &mut feed);
            let now = real_now(&app);
            let timeline = timeline(&app, avatar);
            let step = timeline.step.unwrap();
            if now > 1.0 {
                assert!(!step.hard_reset, "the playhead jumped at {now}");
            }
            let delay = timeline.delay.target_delay();
            // until the second delta after the silence measures a pair again
            if now >= r_stop + 0.05 && now < r_resume + 0.1 {
                let before = *before_silence.get_or_insert(delay);
                assert_eq!(delay, before, "the delay moved in the silence, at {now}");
            }
            if step.t_play > s_stop + 0.3 && step.t_play < s_resume - 0.2 {
                let x = rendered_x(&app, avatar);
                let standing = *standing_at.get_or_insert(x);
                assert!(
                    (x - standing).abs() < 1e-4,
                    "the avatar drifted to {x} from {standing}"
                );
            }
        }
        let before = before_silence.expect("the silence was not reached");
        assert!(standing_at.is_some());
        let delay = timeline(&app, avatar).delay.target_delay();
        assert!(
            (delay - before).abs() < 0.010,
            "the walk after the silence moved the delay from {before} to {delay}"
        );
    }

    /// A reconnect brings a new clock: the rejoin snapshot and a delta on it can be decoded in the
    /// same frame. The avatar is placed at the snapshot in that frame, not eased there from where
    /// the old connection left it, however short the distance.
    #[test]
    fn reconnect_snapshot_snaps_even_with_a_delta_in_the_same_frame() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let mut walked = feed(walk(
            &app,
            avatar,
            (SERVER_AHEAD + 0.5, 0.0),
            10,
            0,
            SERVER_AHEAD,
        ));
        while real_now(&app) < 2.0 {
            frame(&mut app, &mut walked);
        }
        // where the old connection left it, past its last delta by at most the extrapolation
        let x_before = rendered_x(&app, avatar);
        assert!((0.85..1.15).contains(&x_before), "{x_before}");

        let now = real_now(&app) + 0.001;
        let mut rejoin = event(avatar, 144.5, 2.0, 1.0);
        rejoin.teleport = true;
        let rejoin = pulse(&app, rejoin, PulseSampleKind::Join, 1, now);
        let delta = event(avatar, 144.6, 2.1, 1.0);
        let delta = pulse(&app, delta, PulseSampleKind::Delta, 1, now);
        let mut reconnect = feed(vec![rejoin, delta]);
        frame(&mut app, &mut reconnect);
        assert!(reconnect.is_empty());

        let timeline = timeline(&app, avatar);
        assert_eq!(timeline.newest.unwrap().sample.server_secs, 144.6);
        let x = rendered_x(&app, avatar);
        assert!(
            (x - 2.0).abs() < 0.02,
            "the rejoined avatar is drawn at x {x}, its snapshot is at 2"
        );
    }

    /// States without a Pulse receipt play on their sender's own clock, received at the frame's
    /// real time: the avatar walks without stepping back, a short delay behind the newest state.
    #[test]
    fn states_without_a_receipt_play_on_the_senders_clock() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let sender_clock = 7.0;
        let mut feed = feed(
            (0..20)
                .map(|k| {
                    let received = 0.1 * k as f64 + 0.05;
                    let s = sender_clock + 0.1 * k as f64;
                    (received, event(avatar, s, 0.1 * k as f32, 1.0))
                })
                .collect(),
        );
        let mut previous = None;
        while real_now(&app) < 1.95 {
            frame(&mut app, &mut feed);
            let x = rendered_x(&app, avatar);
            if let Some(previous) = previous {
                assert!(
                    x >= previous - 1e-4,
                    "the avatar stepped back from {previous} to {x}"
                );
            }
            previous = Some(x);
        }
        let newest = timeline(&app, avatar).newest.unwrap().sample;
        assert_eq!(newest.clock_epoch, SENDER_CLOCK_EPOCH);
        let lag = newest.pose.position.x - rendered_x(&app, avatar);
        assert!(
            (0.05..0.3).contains(&lag),
            "the avatar trails the newest state by {lag} m"
        );
    }

    /// A reconnect whose first state is a plain delta, not a teleport, on a server whose clock
    /// runs where the old one did: the avatar eases from where the old connection left it to the
    /// new state instead of jumping there, even when the new path's buffer has seen as few
    /// changes as the old one.
    #[test]
    fn a_new_clock_epoch_without_a_teleport_eases_the_avatar_over() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let standing = event(avatar, SERVER_AHEAD + 0.5, 0.0, 0.0);
        let mut first = feed(vec![pulse(&app, standing, PulseSampleKind::Delta, 0, 0.52)]);
        while real_now(&app) < 1.5 {
            frame(&mut app, &mut first);
        }
        assert!(rendered_x(&app, avatar).abs() < 1e-4);
        let revision = timeline(&app, avatar).buffer.revision();

        let r = real_now(&app) + 0.001;
        let moved = event(avatar, r + SERVER_AHEAD - 0.020, 0.5, 0.0);
        let mut second = feed(vec![pulse(&app, moved, PulseSampleKind::Delta, 1, r)]);
        let mut previous = rendered_x(&app, avatar);
        while real_now(&app) < 3.0 {
            frame(&mut app, &mut second);
            let timeline = timeline(&app, avatar);
            assert!(!timeline.step.unwrap().hard_reset);
            assert!(timeline.buffer.revision() > revision);
            let x = rendered_x(&app, avatar);
            assert!(
                (x - previous).abs() < 0.1,
                "the avatar jumped from {previous} to {x}"
            );
            previous = x;
        }
        assert!(second.is_empty());
        assert_eq!(timeline(&app, avatar).newest.unwrap().sample.clock_epoch, 1);
        assert!(
            (previous - 0.5).abs() < 0.01,
            "the avatar stays at {previous}"
        );
    }

    /// Pulse stamps every avatar with one clock. An avatar first heard in a session whose clock
    /// floor has settled plays on that floor from its first state, not on the offset of its own
    /// first delta, which waited longer than the fastest.
    #[test]
    fn an_avatar_first_heard_in_a_settled_session_starts_on_its_offset() {
        let (mut app, walker) = app_with_avatar(FRAME);
        let newcomer = app
            .world_mut()
            .spawn((ForeignAvatar, Transform::default()))
            .id();
        let mut states = walk(&app, walker, (SERVER_AHEAD + 0.5, 0.0), 30, 0, SERVER_AHEAD);
        // 80 ms slower than the fastest delivery.
        let r_first = 2.5;
        let s_first = r_first + SERVER_AHEAD - 0.020 - 0.080;
        let first = event(newcomer, s_first, 5.0, 1.0);
        states.push(pulse(&app, first, PulseSampleKind::Delta, 0, r_first));
        let mut feed = feed(states);
        until_first_state(&mut app, newcomer, &mut feed);

        let settled = app.world().resource::<PulseClock>().floor.theta().unwrap();
        assert!((settled - (0.020 - SERVER_AHEAD)).abs() < 1e-6, "{settled}");
        let timeline = timeline(&app, newcomer);
        let step = timeline.step.unwrap();
        assert!(step.hard_reset);
        let theta = real_now(&app) - step.t_play - timeline.delay.target_delay();
        assert!(
            (theta - settled).abs() < 1e-6,
            "the newcomer plays on the offset {theta}, the session's is {settled}"
        );
    }

    #[test]
    fn a_first_seen_avatar_is_drawn_in_its_first_frame() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        app.world_mut().send_event(event(avatar, 7.0, 3.0, 0.0));
        app.update();
        assert!(app.world().get::<RemoteTimeline>(avatar).is_some());
        let x = rendered_x(&app, avatar);
        assert!((x - 3.0).abs() < 1e-5, "the avatar is drawn at x {x}");
    }

    /// A player's velocity is read as how the body moves from its first movement animation on,
    /// and stays so when the animation is cleared.
    #[test]
    fn a_player_that_sent_a_movement_animation_sends_its_whole_velocity_from_then_on() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let full_velocity = |app: &App| {
            let newest = timeline(app, avatar).newest.unwrap();
            newest.sample.pose.full_velocity
        };
        let s = 7.0;
        app.world_mut().send_event(event(avatar, s, 0.0, 1.0));
        app.update();
        assert!(!full_velocity(&app));

        for (k, anim) in [Some(SceneDrivenAnimationRequest::default()), None]
            .into_iter()
            .enumerate()
        {
            app.world_mut().send_event(PlayerSceneAnimEvent {
                player: avatar,
                time: 0.0,
                anim,
                tilt: (0.0, 0.0),
            });
            app.update();
            let s = s + 0.1 * (k + 1) as f64;
            app.world_mut().send_event(event(avatar, s, 0.1, 1.0));
            app.update();
            assert!(full_velocity(&app), "state {k}");
        }
    }

    /// The newest tick sent again, here as a teleport that took off, is the newest movement
    /// state: it sets the take-off, reports the teleport and fires an armed scene clip.
    #[test]
    fn a_state_sent_again_on_the_newest_tick_updates_the_movement_state() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s = 7.0;
        app.world_mut().send_event(event(avatar, s, 0.0, 1.0));
        app.update();
        app.world_mut().send_event(PlayerSceneAnimEvent {
            player: avatar,
            time: 0.0,
            anim: None,
            tilt: (0.0, 0.0),
        });
        app.update();
        // The next state arms the scene clip.
        app.world_mut().send_event(event(avatar, s + 0.1, 0.1, 1.0));
        app.update();
        assert!(app.world().get::<SceneDrivenAnim>(avatar).is_none());
        assert!(state(&app, avatar).0 < 0.0);

        let mut again = event(avatar, s + 0.1, 0.1, 1.0);
        again.teleport = true;
        again.grounded = Some(false);
        announce(&mut again, Some(MoveKind::Jump));
        app.world_mut().send_event(again);
        app.update();
        let newest = timeline(&app, avatar).newest.unwrap();
        assert!(newest.teleport);
        assert!(!newest.sample.pose.grounded);
        assert!(
            app.world().get::<SceneDrivenAnim>(avatar).is_some(),
            "the armed scene clip did not fire"
        );
        // The take-off is shown once the playhead reaches it.
        until_played(&mut app, avatar, s + 0.1);
        assert!(state(&app, avatar).0 > 0.0, "the take-off was not applied");
    }

    #[test]
    fn the_movement_report_keeps_the_position_the_comms_end_to_end_tool_reads() {
        let mut timeline = RemoteTimeline::new(None);
        timeline.ingest(
            received(5.0, Vec3::X),
            1.0 / 60.0,
            &mut PulseClock::default(),
        );
        let mut report = json!({});
        let rendered = Transform::from_xyz(1.0, 2.0, 3.0);
        movement_report(&mut report, Some(&rendered), Some(&timeline), None, 6.0);
        assert_eq!(report["position"], json!([1.0, 2.0, 3.0]));
        assert_eq!(report["target"], json!([5.0, 0.0, 0.0]));
    }

    /// A regular delta at `s`, at `x = s` and moving at `velocity`, as playback takes it in.
    fn received(s: f64, velocity: Vec3) -> Received {
        Received {
            sample: Sample {
                server_secs: s,
                received_secs: s,
                kind: SampleKind::Delta,
                clock_epoch: 0,
                pose: Pose {
                    position: Vec3::new(s as f32, 0.0, 0.0),
                    velocity: Some(velocity),
                    grounded: true,
                    movement_blend: Some(1.0),
                    ..Pose::default()
                },
            },
            velocity,
            teleport: false,
            seq: 0,
        }
    }

    fn cadence_of(times: impl IntoIterator<Item = f64>) -> Cadence {
        let mut cadence = Cadence::default();
        for s in times {
            cadence.observe(&received(s, Vec3::X).sample);
        }
        cadence
    }

    /// Losing every other delta for half a second, each loss alone, leaves five 200 ms gaps in a
    /// row among the 100 ms ones: the tier stays put.
    #[test]
    fn a_tenth_of_a_second_cadence_with_lost_deltas_stays_off_the_far_tier() {
        let mut cadence = Cadence::default();
        for k in 0..200 {
            if matches!(k % 20, 1 | 3 | 5 | 7 | 9) {
                continue;
            }
            cadence.observe(&received(0.1 * k as f64, Vec3::X).sample);
            assert_eq!(cadence.tier(), Tier::Mid, "at delta {k}");
        }
        assert!((cadence.interval().unwrap() - 0.1).abs() < 1e-9);
    }

    #[test]
    fn a_steady_fifth_of_a_second_cadence_is_the_far_tier() {
        let mut cadence = cadence_of((0..6).map(|k| 0.2 * k as f64));
        assert_eq!(cadence.tier(), Tier::Mid, "five gaps are too few");
        cadence.observe(&received(1.2, Vec3::X).sample);
        assert_eq!(cadence.tier(), Tier::Far);
        // A lost far delta leaves a longer gap, not a shorter one.
        cadence.observe(&received(1.6, Vec3::X).sample);
        assert_eq!(cadence.tier(), Tier::Far);
        // The first 100 ms gap leaves it.
        cadence.observe(&received(1.7, Vec3::X).sample);
        assert_eq!(cadence.tier(), Tier::Mid);
    }

    #[test]
    fn a_sender_idle_at_one_state_a_second_is_not_a_cadence() {
        let idle = cadence_of((0..10).map(f64::from));
        assert_eq!(idle.interval(), None);
        assert_eq!(idle.tier(), Tier::Mid);
        let walked = cadence_of(
            (0..7)
                .map(|k| 0.1 * k as f64)
                .chain((1..10).map(|k| 0.6 + k as f64)),
        );
        assert_eq!(walked.tier(), Tier::Mid);
        assert!((walked.interval().unwrap() - 0.1).abs() < 1e-9);
    }

    /// The far tier sends no velocity and no gait blend, so the path is drawn without the ones
    /// the decoder kept; the report still shows the velocity as received.
    #[test]
    fn the_far_tier_drops_the_velocity() {
        let mut timeline = RemoteTimeline::new(None);
        let mut clock = PulseClock::default();
        for k in 0..8 {
            timeline.ingest(received(0.2 * k as f64, Vec3::X), 1.0 / 60.0, &mut clock);
            let newest = timeline.buffer.points().last().unwrap();
            let velocity = newest.velocity;
            assert_eq!(velocity.is_none(), k >= 6, "delta {k}: {velocity:?}");
            assert_eq!(newest.movement_blend.is_none(), k >= 6, "delta {k}");
            assert_eq!(timeline.newest.unwrap().velocity, Vec3::X);
        }
    }

    /// One movement state with no receipt, stamped with the virtual clock, then the frames until
    /// the playhead reaches it.
    fn receive(app: &mut App, avatar: Entity, kind: Option<MoveKind>, grounded: bool) {
        let time = app.world().resource::<Time>().elapsed_secs_f64();
        let mut ev = event(avatar, time, 0.0, 0.0);
        announce(&mut ev, kind);
        ev.grounded = Some(grounded);
        app.world_mut().send_event(ev);
        app.update();
        until_played(app, avatar, time);
    }

    /// Frames until the playhead reaches server time `s`.
    fn until_played(app: &mut App, avatar: Entity, s: f64) {
        for _ in 0..100 {
            if t_play(app, avatar) >= s {
                return;
            }
            app.update();
        }
        panic!("the playhead did not reach {s}");
    }

    fn state(app: &App, avatar: Entity) -> (f64, MoveKind) {
        let d = app.world().get::<AvatarDynamicState>(avatar).unwrap();
        (d.jump_time, d.move_kind)
    }

    #[test]
    fn a_remote_jump_sets_the_take_off_time_once_and_keeps_it_while_airborne() {
        let (mut app, avatar) = app_with_avatar(STEP);
        receive(&mut app, avatar, None, true);
        assert!(state(&app, avatar).0 < 0.0);

        receive(&mut app, avatar, Some(MoveKind::Jump), false);
        let (take_off, _) = state(&app, avatar);
        assert!(take_off > 0.0);

        // later frames of the same jump, with and without new packets
        for _ in 0..5 {
            app.update();
            receive(&mut app, avatar, Some(MoveKind::Jump), false);
            assert_eq!(state(&app, avatar).0, take_off);
        }
    }

    #[test]
    fn landing_clears_the_take_off_time_and_a_second_jump_sets_it_again() {
        let (mut app, avatar) = app_with_avatar(STEP);
        receive(&mut app, avatar, Some(MoveKind::Jump), false);
        let (first, _) = state(&app, avatar);
        assert!(first > 0.0);

        receive(&mut app, avatar, None, true);
        assert!(state(&app, avatar).0 < 0.0);

        receive(&mut app, avatar, Some(MoveKind::Jump), false);
        let (second, _) = state(&app, avatar);
        assert!(second > first);
    }

    #[test]
    fn a_double_jump_and_a_glide_keep_selecting_their_clips_until_the_jump_ends() {
        let (mut app, avatar) = app_with_avatar(STEP);
        receive(&mut app, avatar, Some(MoveKind::Jump), false);
        receive(&mut app, avatar, Some(MoveKind::DoubleJump), false);
        assert_eq!(state(&app, avatar).1, MoveKind::DoubleJump);
        receive(&mut app, avatar, Some(MoveKind::Glide), false);
        assert_eq!(state(&app, avatar).1, MoveKind::Glide);

        receive(&mut app, avatar, None, true);
        assert_eq!(state(&app, avatar).1, MoveKind::Idle);
        assert!(state(&app, avatar).0 < 0.0);
    }

    #[test]
    fn a_jump_after_an_air_jump_or_a_glide_continues_the_fall() {
        for air_move in [MoveKind::DoubleJump, MoveKind::Glide] {
            let (mut app, avatar) = app_with_avatar(STEP);
            receive(&mut app, avatar, None, true);
            // walked off a ledge: in the air with no jump
            receive(&mut app, avatar, None, false);
            assert!(state(&app, avatar).0 <= 0.0);

            receive(&mut app, avatar, Some(air_move), false);
            let (air_start, _) = state(&app, avatar);
            // the fall after the air jump, or a glider closed in the air
            for _ in 0..5 {
                app.update();
                receive(&mut app, avatar, Some(MoveKind::Jump), false);
                assert_eq!(state(&app, avatar).0, air_start, "{air_move:?}");
                assert_ne!(state(&app, avatar).1, air_move);
            }

            receive(&mut app, avatar, None, true);
            assert!(state(&app, avatar).0 < 0.0);
            // a jump from the ground takes off again
            app.update();
            receive(&mut app, avatar, Some(MoveKind::Jump), true);
            assert!(state(&app, avatar).0 > air_start, "{air_move:?}");
        }
    }

    #[test]
    fn a_jump_after_a_double_jump_does_not_replay_the_double_jump_clip() {
        // the landing packet was lost: the next jump follows the double jump directly
        let (mut app, avatar) = app_with_avatar(STEP);
        receive(&mut app, avatar, Some(MoveKind::DoubleJump), false);
        receive(&mut app, avatar, Some(MoveKind::Jump), false);
        assert_ne!(state(&app, avatar).1, MoveKind::DoubleJump);
    }

    /// Vertical acceleration of the jump arcs below, m/s².
    const GRAVITY: f32 = -20.0;

    /// A Pulse delta of a sender at `position` moving at `velocity`, announcing `kind`, that took
    /// 20 ms plus [`jitter`]`(k)` to reach the transport.
    fn delta(
        app: &App,
        avatar: Entity,
        (s, k): (f64, usize),
        (position, velocity): (Vec3, Vec3),
        grounded: bool,
        kind: Option<MoveKind>,
    ) -> (f64, PlayerPositionEvent) {
        let mut ev = event(avatar, s, 0.0, 0.0);
        ev.translation = DclTranslation::from_bevy_translation(position);
        ev.velocity = velocity;
        ev.grounded = Some(grounded);
        announce(&mut ev, kind);
        let received = s - SERVER_AHEAD + 0.020 + jitter(k);
        pulse(app, ev, PulseSampleKind::Delta, 0, received)
    }

    /// A sender walking along +x at 1 m/s, one delta per 100 ms from `s0`, that jumps at
    /// `s_jump` at `jump_speed` up announcing `kind`: the take-off is sent as it happens, the arc
    /// every 100 ms after it, the landing when the arc meets the ground again, and the walk on
    /// from there for a second. Returns the states and the landing's server time.
    fn walk_and_jump(
        app: &App,
        avatar: Entity,
        (s0, s_jump): (f64, f64),
        jump_speed: f32,
        kind: MoveKind,
    ) -> (Vec<(f64, PlayerPositionEvent)>, f64) {
        let at = |s: f64| Vec3::new((s - s0) as f32, 0.0, 0.0);
        let mut states = Vec::new();
        let mut k = 0;
        let mut push = |s, motion, grounded, kind| {
            states.push(delta(app, avatar, (s, k), motion, grounded, kind));
            k += 1;
        };
        let mut s = s0;
        while s < s_jump {
            push(s, (at(s), Vec3::X), true, None);
            s += 0.1;
        }
        let flight = f64::from(2.0 * jump_speed / -GRAVITY);
        let mut tau = 0.0;
        while tau < flight {
            let t = tau as f32;
            let height = jump_speed * t + 0.5 * GRAVITY * t * t;
            let velocity = Vec3::new(1.0, jump_speed + GRAVITY * t, 0.0);
            let position = at(s_jump + tau) + Vec3::Y * height;
            push(s_jump + tau, (position, velocity), false, Some(kind));
            tau += 0.1;
        }
        let s_land = s_jump + flight;
        let mut s = s_land;
        while s < s_land + 1.0 {
            push(s, (at(s), Vec3::X), true, None);
            s += 0.1;
        }
        (states, s_land)
    }

    /// One drawn frame of a remote avatar: its local time, playhead, height and movement state.
    #[derive(Clone, Copy, Debug)]
    struct Drawn {
        now: f64,
        t_play: f64,
        height: f32,
        jump_time: f64,
        airborne: bool,
        move_kind: MoveKind,
    }

    /// Plays `states` frame by frame until the playhead is a second past `until`.
    fn play(
        app: &mut App,
        avatar: Entity,
        states: Vec<(f64, PlayerPositionEvent)>,
        until: f64,
    ) -> Vec<Drawn> {
        let mut feed = feed(states);
        until_first_state(app, avatar, &mut feed);
        let mut drawn = Vec::new();
        while t_play(app, avatar) < until + 1.0 {
            frame(app, &mut feed);
            let dynamics = app.world().get::<AvatarDynamicState>(avatar).unwrap();
            drawn.push(Drawn {
                now: app.world().resource::<Time>().elapsed_secs_f64(),
                t_play: t_play(app, avatar),
                height: app.world().get::<Transform>(avatar).unwrap().translation.y,
                jump_time: dynamics.jump_time,
                airborne: dynamics.ground_height > 0.0,
                move_kind: dynamics.move_kind,
            });
        }
        drawn
    }

    /// The first frame whose playhead reached server time `s`.
    fn reaching(drawn: &[Drawn], s: f64) -> usize {
        drawn.iter().position(|d| d.t_play >= s).unwrap()
    }

    /// The local time the playhead reached `s`, between the frames before and at [`reaching`].
    fn reached_at(drawn: &[Drawn], s: f64) -> f64 {
        let i = reaching(drawn, s);
        let (a, b) = (drawn[i - 1], drawn[i]);
        a.now + (b.now - a.now) * (s - a.t_play) / (b.t_play - a.t_play)
    }

    /// The take-off of a remote jump is the moment the playhead reaches the state that started
    /// it, within a frame: the take-off clip starts as the body leaves the ground, not a playback
    /// delay before it.
    #[test]
    fn the_take_off_is_the_moment_the_playhead_reaches_it() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s0 = SERVER_AHEAD + 0.5;
        let s_jump = s0 + 1.55;
        let (states, s_land) = walk_and_jump(&app, avatar, (s0, s_jump), 8.9, MoveKind::Jump);
        let drawn = play(&mut app, avatar, states, s_land);

        let expected = reached_at(&drawn, s_jump);
        let set = drawn
            .iter()
            .find(|d| d.jump_time > 0.0)
            .expect("the take-off was never set");
        let frame = FRAME.as_secs_f64();
        assert!(
            (set.jump_time - expected).abs() <= frame,
            "the take-off is at {}, the playhead reached it at {expected}",
            set.jump_time
        );
        assert!(
            (0.0..=frame).contains(&(set.now - expected)),
            "the take-off was set at {}, the playhead reached it at {expected}",
            set.now
        );
    }

    /// The movement state changes in the frame the body is drawn at the state that changes it,
    /// within one frame: airborne as the body leaves the ground, and grounded as it lands, not a
    /// metre above it.
    #[test]
    fn the_movement_state_changes_with_the_body_within_a_frame() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s0 = SERVER_AHEAD + 0.5;
        let s_jump = s0 + 1.55;
        let (states, s_land) = walk_and_jump(&app, avatar, (s0, s_jump), 8.9, MoveKind::Jump);
        let drawn = play(&mut app, avatar, states, s_land);

        let lift_off = drawn.iter().position(|d| d.airborne).unwrap();
        let reached = reaching(&drawn, s_jump);
        assert!(
            lift_off.abs_diff(reached) <= 1,
            "airborne in frame {lift_off}, the playhead reached the take-off in frame {reached}"
        );
        assert!(
            drawn[..lift_off].iter().all(|d| d.height.abs() < 1e-3),
            "the body left the ground before the state did"
        );
        let landing = lift_off + drawn[lift_off..].iter().position(|d| !d.airborne).unwrap();
        let reached = reaching(&drawn, s_land);
        assert!(
            landing.abs_diff(reached) <= 1,
            "grounded in frame {landing}, the playhead reached the landing in frame {reached}"
        );
        // One frame of the fall, 8.9 m/s, above the ground at most.
        let height = drawn[landing].height;
        assert!(
            height < 0.16,
            "the avatar landed {height} m above the ground"
        );
    }

    /// A count that goes from 0 to 2 within one server tick, in the air, is the take-off and the
    /// air jump at once: the air jump plays from the frame the playhead reaches it.
    #[test]
    fn a_count_from_none_to_two_in_one_tick_plays_the_air_jump() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s0 = SERVER_AHEAD + 0.5;
        let s_jump = s0 + 1.55;
        let (states, s_land) = walk_and_jump(&app, avatar, (s0, s_jump), 8.9, MoveKind::DoubleJump);
        let drawn = play(&mut app, avatar, states, s_land);

        let air_jump = drawn
            .iter()
            .position(|d| d.move_kind == MoveKind::DoubleJump)
            .expect("the air jump never played");
        let reached = reaching(&drawn, s_jump);
        assert!(
            air_jump.abs_diff(reached) <= 1,
            "the air jump played from frame {air_jump}, the playhead reached it in frame {reached}"
        );
        let expected = reached_at(&drawn, s_jump);
        let take_off = drawn[air_jump].jump_time;
        assert!(
            (take_off - expected).abs() <= FRAME.as_secs_f64(),
            "the take-off is at {take_off}, the playhead reached it at {expected}"
        );
        let landing = reaching(&drawn, s_land);
        assert!(drawn[landing + 1..]
            .iter()
            .all(|d| d.move_kind != MoveKind::DoubleJump && d.jump_time < 0.0));
    }

    /// A hop shorter than a frame: its take-off and its landing arrive together and a long frame
    /// passes both. The jump is still shown, in that frame, and the landing in the next.
    #[test]
    fn a_hop_passed_within_one_frame_still_plays_the_jump() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s0 = SERVER_AHEAD + 0.5;
        let s_jump = s0 + 1.55;
        // 0.8 m/s up lands 80 ms later.
        let (mut states, s_land) = walk_and_jump(&app, avatar, (s0, s_jump), 0.8, MoveKind::Jump);
        // The take-off waited for its landing in the transport.
        let r_land = states
            .iter()
            .find(|(_, ev)| ev.timestamp == s_land)
            .unwrap()
            .0;
        for (r, ev) in &mut states {
            if ev.timestamp == s_jump {
                *r = r_land;
                ev.receipt.as_mut().unwrap().received_at =
                    app.world().resource::<Time<Real>>().first_update().unwrap()
                        + Duration::from_secs_f64(r_land);
            }
        }
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);
        let longest_step = 1.06 * FRAME.as_secs_f64();
        while t_play(&app, avatar) + longest_step < s_jump {
            frame(&mut app, &mut feed);
            assert!(state(&app, avatar).0 < 0.0);
        }
        assert!(t_play(&app, avatar) < s_jump);

        let long = Duration::from_millis(150);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(long));
        let until = real_now(&app) + long.as_secs_f64();
        while feed.front().is_some_and(|(r, _)| *r <= until) {
            let (_, ev) = feed.pop_front().unwrap();
            app.world_mut().send_event(ev);
        }
        app.update();
        assert!(
            t_play(&app, avatar) > s_land,
            "the long frame did not pass the hop"
        );
        let now = app.world().resource::<Time>().elapsed_secs_f64();
        let (jump_time, _) = state(&app, avatar);
        assert!(
            jump_time > now - long.as_secs_f64(),
            "the hop was not shown: take-off {jump_time} at {now}"
        );
        let airborne = |app: &App| {
            app.world()
                .get::<AvatarDynamicState>(avatar)
                .unwrap()
                .ground_height
                > 0.0
        };
        assert!(airborne(&app));

        app.insert_resource(TimeUpdateStrategy::ManualDuration(FRAME));
        frame(&mut app, &mut feed);
        assert!(!airborne(&app));
        assert!(state(&app, avatar).0 < 0.0);
    }

    /// A sender running at 10 m/s sends a blend of 3: its avatar plays the run gait, where its
    /// speed alone reads a jog.
    #[test]
    fn a_sender_at_ten_metres_a_second_plays_the_run_gait() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let s0 = SERVER_AHEAD + 0.5;
        let states = (0..20)
            .map(|k| {
                let s = s0 + 0.1 * k as f64;
                let mut ev = event(avatar, s, k as f32, 10.0);
                ev.movement_blend = 3.0;
                let received = s - SERVER_AHEAD + 0.020 + jitter(k);
                pulse(&app, ev, PulseSampleKind::Delta, 0, received)
            })
            .collect();
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);
        for _ in 0..200 {
            if t_play(&app, avatar) >= s0 + 1.0 {
                break;
            }
            frame(&mut app, &mut feed);
        }
        assert!(t_play(&app, avatar) >= s0 + 1.0);
        let gait = *app.world().get::<RemoteGait>(avatar).unwrap();
        assert_eq!(gait.move_kind(), Some(MoveKind::Run), "{gait:?}");
        let (clip, _) = crate::animate::gait_clip(MoveKind::Run).unwrap();
        assert_eq!(*clip, collectibles::EmoteUrn::new("run").unwrap());
    }

    /// The gait of a blend as Pulse quantizes it: a walk or a jog at the top of its range
    /// arrives a little above its index and keeps its gait.
    #[test]
    fn the_gait_of_a_quantized_blend() {
        let quantized = |k: f32| Some(3.0 * k / 31.0);
        for (blend, gait) in [
            (Some(0.0), Some(MoveKind::Idle)),
            (quantized(10.0), Some(MoveKind::Walk)),
            (quantized(16.0), Some(MoveKind::Jog)),
            (quantized(21.0), Some(MoveKind::Jog)),
            (quantized(26.0), Some(MoveKind::Run)),
            (Some(3.0), Some(MoveKind::Run)),
            (None, None),
        ] {
            assert_eq!(RemoteGait(blend).move_kind(), gait, "{blend:?}");
        }
    }

    #[test]
    fn counts_split_room_clips_from_the_fallback() {
        let counts = AnimationSourceCounts::count([
            Some(ActiveEmoteSource::SceneMovementAnim),
            Some(ActiveEmoteSource::VelocitySelected),
            Some(ActiveEmoteSource::VelocitySelected),
            Some(ActiveEmoteSource::TriggeredEmote),
            None,
        ]);
        assert_eq!(
            counts,
            AnimationSourceCounts {
                room_clip: 1,
                fallback: 2,
                other: 2,
            }
        );
    }

    #[test]
    fn no_remote_players_counts_nothing() {
        assert_eq!(
            AnimationSourceCounts::count([]),
            AnimationSourceCounts::default()
        );
    }

    /// An avatar first heard in a settled session starts from the delay the session measured:
    /// its first frame plays within 30 ms of the delay of the avatar already there, not at the
    /// cold start, which is 80 ms off on this network.
    #[test]
    fn an_avatar_first_heard_in_a_settled_session_starts_on_its_delay() {
        let (mut app, walker) = app_with_avatar(FRAME);
        app.world_mut().resource_mut::<RemotePlayback>().delay_mode = DelayMode::Smooth;
        let newcomer = app
            .world_mut()
            .spawn((ForeignAvatar, Transform::default()))
            .id();
        let mut states = walk(&app, walker, (SERVER_AHEAD + 0.5, 0.0), 30, 0, SERVER_AHEAD);
        let r_first = 2.5;
        let first = event(newcomer, r_first + SERVER_AHEAD - 0.020, 5.0, 1.0);
        states.push(pulse(&app, first, PulseSampleKind::Delta, 0, r_first));
        let mut feed = feed(states);
        until_first_state(&mut app, newcomer, &mut feed);

        let settled = timeline(&app, walker).delay.target_delay();
        let first = timeline(&app, newcomer).delay.target_delay();
        assert!(
            (first - settled).abs() <= 0.030,
            "the newcomer starts at {first}, the session plays at {settled}"
        );
        let cold = DelayController::new(DelayMode::Smooth, Tier::Mid, None).target_delay();
        assert!((cold - settled).abs() > 0.060, "the cold start {cold}");
    }

    /// The needs a session measured are counted from its clock's floor: a new clock epoch starts
    /// them over with the floor.
    #[test]
    fn a_new_clock_epoch_starts_the_sessions_needs_over() {
        let mut clock = PulseClock::default();
        let mut timeline = RemoteTimeline::new(None);
        for k in 0..20 {
            timeline.ingest(received(0.1 * k as f64, Vec3::X), 1.0 / 60.0, &mut clock);
        }
        let old = received(2.0, Vec3::X).sample;
        assert!(clock.prior(Tier::Mid, &old).is_some());

        let mut new = received(100.0, Vec3::X);
        new.sample.clock_epoch = 1;
        timeline.ingest(new, 1.0 / 60.0, &mut clock);
        assert!(clock.floor.theta_for(&new.sample).is_some());
        assert!(clock.prior(Tier::Mid, &new.sample).is_none());
    }

    /// An avatar without a delay mode of its own plays the default one, from its session's
    /// prior.
    #[test]
    fn an_avatar_in_the_default_mode_starts_from_its_sessions_prior() {
        let mut needs = SessionNeeds::default();
        for _ in 0..50 {
            needs.insert(Tier::Mid, 0.3, 0.0);
        }
        let timeline = RemoteTimeline::new(needs.prior(Tier::Mid, 0.0));
        assert_eq!(timeline.delay.mode(), DelayMode::default());
        let target = timeline.delay.target_delay();
        // Every need lies in the 300-305 ms bucket; the responsive mode plays its 60th
        // percentile. A cold start would be 150 ms.
        assert!((0.300..=0.305).contains(&target), "starts at {target}");
    }

    /// States on their sender's own clock are measured for the avatar alone: their needs count
    /// from a floor no other avatar shares, so the session does not take them in.
    #[test]
    fn states_on_the_senders_clock_do_not_feed_the_sessions_needs() {
        let mut clock = PulseClock::default();
        let mut timeline = RemoteTimeline::new(None);
        for k in 0..20 {
            let mut received = received(0.1 * k as f64, Vec3::X);
            received.sample.clock_epoch = SENDER_CLOCK_EPOCH;
            timeline.ingest(received, 1.0 / 60.0, &mut clock);
        }
        assert!(
            timeline.delay.target_delay() < 0.15,
            "the avatar measured its pairs"
        );
        assert!(clock.needs.prior(Tier::Mid, 0.0).is_none());
    }

    /// A sender that stops while its playhead still catches up a delay that fell: once the
    /// playhead passes the stop the path is at rest, and the playhead jumps to its goal there,
    /// drawing the avatar where it stood, instead of speeding through the rest.
    #[test]
    fn a_playhead_catching_up_jumps_to_its_goal_once_the_avatar_stops() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        // The smooth cold start is 80 ms above what this network needs: after the first pairs the
        // playhead speeds up for over a second.
        app.world_mut().resource_mut::<RemotePlayback>().delay_mode = DelayMode::Smooth;
        let s0 = SERVER_AHEAD + 0.5;
        let mut states = walk(&app, avatar, (s0, 0.0), 10, 0, SERVER_AHEAD);
        let s_stop = s0 + 1.0;
        let r_stop = s_stop - SERVER_AHEAD + 0.020 + jitter(10);
        let stop = event(avatar, s_stop, 1.0, 0.0);
        states.push(pulse(&app, stop, PulseSampleKind::Delta, 0, r_stop));
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);

        let dt = FRAME.as_secs_f64();
        let mut previous: Option<PlayheadStep> = None;
        let mut caught_up = false;
        while real_now(&app) < r_stop + 1.5 {
            frame(&mut app, &mut feed);
            let timeline = timeline(&app, avatar);
            let step = timeline.step.unwrap();
            let Some(before) = previous.replace(step) else {
                continue;
            };
            // Until the frame starts past the stop, the avatar walks.
            if before.t_play + dt < s_stop {
                continue;
            }
            if !caught_up {
                assert!(
                    before.rate > 1.0,
                    "the playhead was not catching up at the stop: rate {}",
                    before.rate
                );
                assert!(step.hard_reset, "the playhead dilates past the stop");
                let offset = timeline.pose.unwrap().offset.length();
                assert!(offset < 1e-6, "the jump left an offset of {offset} m");
                caught_up = true;
            }
            assert!(step.rate <= 1.0, "rate {} at rest", step.rate);
            let x = rendered_x(&app, avatar);
            assert!(
                (x - 1.0).abs() < 1e-4,
                "the standing avatar is drawn at {x}"
            );
        }
        assert!(caught_up, "the playhead did not reach the stop");
    }
}
