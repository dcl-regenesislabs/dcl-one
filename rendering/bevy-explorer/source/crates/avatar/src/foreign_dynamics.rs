//! Remote avatar playback: each remote avatar plays its received states on the clock that stamped
//! them, a measured delay behind the newest one (see [`crate::remote_timeline`]).
//!
//! Every frame, in order:
//! 1. [`ingest_remote_samples`] turns each [`PlayerPositionEvent`] into a sample of the avatar's
//!    [`RemoteTimeline`]: its clock floor, delay statistics and sample buffer.
//! 2. [`advance_remote_playheads`] moves each playhead toward `now − offset − delay` on real time,
//!    as the remote playback settings ([`RemotePlayback`]) of this frame say.
//! 3. [`slide_remote_run_ons`] moves each run past the newest state through the scenes'
//!    colliders.
//! 4. [`sample_remote_poses`] reads each path at its playhead, and steps the movement state
//!    (grounded, the announced jump, air jump or glide, the take-off) to the points it passed.
//! 5. [`write_remote_poses`] writes the pose to the transform, and the path's own velocity and the
//!    movement state to the animation state.
//! 6. [`silence_probe::probe_silent_avatars`] asks Pulse for the state of an avatar whose newest
//!    state moves and that has heard nothing since: the delta that stopped it may be lost.
//!
//! The gait is the sender's gait blend at the playhead ([`RemoteGait`]), held while airborne. On
//! the far tier, which sends no blend, it comes from that velocity: the path's derivative at the
//! playhead, the speed the body is drawn moving at. The clip's pace always follows that speed.
//! A scene's clip that came with a Pulse state plays when the playhead reaches that state
//! ([`PendingSceneAnim`]). One from the standalone packet, which carries no server time, is still
//! applied from the newest received state, not from the playhead.

use std::collections::VecDeque;

use bevy::{
    ecs::entity::EntityHashMap,
    math::DVec3,
    platform::collections::HashSet,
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
        curve::{EdgeMode, PoseSampler, RenderedPose, RunOn},
        delay::{DelayController, PlayheadStep, Tier},
        legacy_animation::{Announced, Locomotion, StateSampler},
        Pose, Sample, SampleKind,
    },
};
use comms::{
    global_crdt::{
        process_transport_updates, ForeignPlayer, ForeignSceneAnim, PlayerPositionEvent,
        PlayerSceneAnimEvent, PulseCarriesSceneAnimation,
    },
    pulse::{plugin::SilenceProbe, PulseSampleKind},
};
use dcl_component::{transform_and_parent::DclTransformAndParent, SceneEntityId};
use scene_runner::update_world::mesh_collider::{slide_avatar, ColliderId, SceneColliderData};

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
        // The scenes' colliders are only in the Explorer. Without them a run-on past the newest
        // state goes through whatever is in its way.
        app.add_systems(
            Update,
            slide_remote_run_ons
                .after(advance_remote_playheads)
                .before(sample_remote_poses),
        );
    }
}

pub(crate) fn add_playback_systems(app: &mut App) {
    app.add_event::<SilenceProbe>();
    app.init_resource::<PulseClock>()
        .init_resource::<RemotePlayback>()
        .init_resource::<PulseCarriesSceneAnimation>()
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

/// A flat ground at `height` under every remote avatar, which stops a run-on from above it,
/// where the Explorer moves each run-on through its scenes' colliders
/// ([`slide_remote_run_ons`]): for tests that have none.
#[cfg(test)]
pub(crate) fn add_flat_ground(app: &mut App, height: f32) {
    app.add_systems(
        Update,
        (move |mut timelines: Query<&mut RemoteTimeline>| {
            for mut timeline in timelines.iter_mut() {
                timeline.blocked = timeline
                    .run_on()
                    .map_or(Vec3::ZERO, |run_on| run_on.over_flat_ground(height));
            }
        })
        .after(advance_remote_playheads)
        .before(sample_remote_poses),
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

/// The clock floor of the Pulse server's clock, shared by every remote avatar: one connection
/// stamps them all, so an avatar first heard in a settled session plays on the settled offset
/// from its first state. A new clock epoch starts it over (see [`ClockFloor`]).
#[derive(Resource, Default)]
struct PulseClock {
    floor: ClockFloor,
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
    /// How far off its path this frame's run-on past the newest state is drawn, from
    /// [`slide_remote_run_ons`]: what the avatar's capsule ran into along it moved it there. Zero
    /// with nothing in its way, or off a run-on.
    blocked: Vec3,
    /// The last sweep of the run-on, which later frames of the same run-on go by.
    swept: Option<SweptRunOn>,
}

/// What [`slide_remote_run_ons`] found when it swept an avatar's run-on.
struct SweptRunOn {
    /// Where the run-on swept starts and how far it runs. One that starts and runs the same is
    /// the same run-on, whatever else of the path changed.
    from: Vec3,
    whole: Vec3,
    /// `None` when the whole run-on met nothing.
    blocked: Option<BlockedRunOn>,
}

impl SweptRunOn {
    /// Whether this is the sweep of `run_on`, and of no later one that starts and runs the same:
    /// that one has not run as far as this was last swept to.
    fn is_of(&self, run_on: &RunOn) -> bool {
        let swept_to = self
            .blocked
            .as_ref()
            .and_then(|blocked| blocked.last)
            .map_or(0.0, |(swept_to, _)| swept_to.length_squared());
        self.from == run_on.from
            && self.whole == run_on.whole
            && run_on.so_far.length_squared() >= swept_to
    }
}

/// A run-on that meets something on its way.
struct BlockedRunOn {
    /// The colliders the capsule starts in, by scene: they are not in its way.
    started_in: EntityHashMap<HashSet<ColliderId>>,
    /// How far the run-on had run when it was last swept, and how far off its path the capsule
    /// had got by then. The next sweep goes on from there.
    last: Option<(Vec3, Vec3)>,
}

/// A run-on that meets something is swept again once it has run this much further, m.
const RESWEEP_DISTANCE: f32 = 0.001;

impl RemoteTimeline {
    /// A new avatar's playback.
    fn new() -> Self {
        let cadence = Cadence::default();
        Self {
            sender_clock: ClockFloor::default(),
            delay: DelayController::default(),
            buffer: SampleBuffer::new(cadence.tier()),
            sampler: new_sampler(),
            cadence,
            newest: None,
            step: None,
            pose: None,
            states: StateSampler::default(),
            locomotion: None,
            blocked: Vec3::ZERO,
            swept: None,
        }
    }

    /// This frame's run-on past the newest state, while the avatar is drawn on one
    /// ([`PoseSampler::run_on`]).
    fn run_on(&self) -> Option<RunOn> {
        self.sampler.run_on(&self.buffer, self.step?.t_play)
    }

    /// The delay the playhead plays behind the server's clock, seconds: measured from this
    /// avatar's states, or the one the remote playback settings set, which it also is until
    /// there is a state to measure it from.
    pub(crate) fn target_delay(&self) -> f64 {
        self.delay.target_delay()
    }

    /// Plays as `playback` says from now on, without starting over: its delay, which the playhead
    /// reaches as it reaches any new target, and how the pose is drawn and corrected.
    fn follow(&mut self, playback: &RemotePlayback) {
        self.delay.tune(playback.delay);
        self.sampler.tune(playback.shaping);
    }

    /// Whether `sample` is on another clock than the states kept: of another clock epoch, or more
    /// than [`CLOCK_ROLLBACK_SECS`] behind the newest. A clip change's state is never that far
    /// behind by a restarted clock: it is late because the key of its clip was, and keeps its
    /// time however long that took.
    fn starts_new_clock(&self, sample: &Sample) -> bool {
        self.newest.is_some_and(|newest| {
            newest.sample.clock_epoch != sample.clock_epoch
                || (sample.kind != SampleKind::Change
                    && sample.server_secs < newest.sample.server_secs - CLOCK_ROLLBACK_SECS)
        })
    }

    /// Takes in one received state, `frame_dt_real` being the real length of the frame that
    /// decoded it and `pulse_clock` the Pulse clock's floor. Returns whether it is the newest
    /// state now: newer than every kept one, or the newest one's tick sent again.
    ///
    /// A state of another clock epoch, or one more than [`CLOCK_ROLLBACK_SECS`] behind the newest
    /// (a server restart, a sender's restarted clock), starts the buffer over: times of two
    /// clocks are not comparable. The needs measured stay; the link did not change.
    fn ingest(
        &mut self,
        received: Received,
        frame_dt_real: f64,
        pulse_clock: &mut PulseClock,
    ) -> bool {
        let mut sample = received.sample;
        if self.starts_new_clock(&sample) {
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
            pulse_clock.floor.observe(&sample);
            &pulse_clock.floor
        };
        let theta = clock.theta_for(&sample);

        let tier = self.cadence.tier();
        self.cadence.observe(&sample);
        if self.cadence.tier() != tier {
            self.buffer.set_tier(self.cadence.tier());
        }
        if self.cadence.tier() == Tier::Far {
            // The far tier sends neither velocity nor gait blend: what the decoder holds is from
            // the last nearer state.
            sample.pose.velocity = None;
            sample.pose.movement_blend = None;
        }

        self.delay.observe(&sample, theta, frame_dt_real);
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
        self.step = Some(
            self.delay
                .advance_to(now_real, theta, dt_real, &playback.pace),
        );
    }

    /// Reads the path and the movement state at this frame's playhead, `now` being the frame's
    /// local virtual time and `dt` its virtual length, then drops the samples it no longer needs.
    /// `in_view` tells whether an avatar standing at a position is in the camera's view.
    fn sample(&mut self, dt_real: f64, dt: f64, now: f64, in_view: impl Fn(Vec3) -> bool) {
        let Some(step) = self.step else { return };
        self.pose = self
            .sampler
            .sample_on(&self.buffer, &step, dt_real, in_view, self.blocked);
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
        PulseSampleKind::Change => SampleKind::Change,
    }
}

/// The server-time gaps between one avatar's regular deltas: the receiver's only view of the
/// interest tier the server serves that avatar at. Nothing received names the tier, and the
/// observer's distance does not settle it either: the server's tier radii are configurable, and a
/// parcel-set realm serves everyone at the near tier. The near and middle tiers both carry the
/// sender's 100 ms cadence (they differ in the tick a delta waits for, which the measured delay
/// covers), the far tier one delta per 200 ms tick. So the cadence tells the far tier alone, and
/// every other avatar plays as the middle tier.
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

/// Pending scene-driven animation for a foreign player.
///
/// While the Pulse server carries the animation, each update comes with the Pulse state it was
/// made at ([`PlayerPositionEvent::scene_anim`]) and waits in `timed` for the playhead to reach
/// that state: the clip starts with the body where the player started it.
///
/// Otherwise it is fed by [`PlayerSceneAnimEvent`] (which rides
/// LiveKit, separate from the Pulse position stream) and applied in sync with the position packet
/// whose motion it belongs to, so the clip starts/stops with the visible avatar. Ordering/dedup is
/// already done in `global_crdt` (by the sender's sequence), so events arrive here in order.
#[derive(Component, Default)]
struct PendingSceneAnim {
    /// The updates Pulse states brought, in arrival order, each with the server time it plays at.
    timed: VecDeque<(f64, ForeignSceneAnim)>,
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

impl PendingSceneAnim {
    /// Queues the update a Pulse state brought, to play at that state's server time `stamp`.
    /// Updates play in arrival order.
    fn queue(&mut self, stamp: f64, anim: &ForeignSceneAnim) {
        let stamp = self
            .timed
            .back()
            .map_or(stamp, |(last, _)| stamp.max(*last));
        self.timed.push_back((stamp, anim.clone()));
        self.animated |= anim.anim.is_some();
    }

    /// A state started a new clock, which the times of the updates still queued mean nothing on:
    /// they play now.
    fn play_queued_now(&mut self) {
        for (stamp, _) in &mut self.timed {
            *stamp = f64::NEG_INFINITY;
        }
    }

    /// The queued updates due by server time `t_play`, as one: the last one's clip, with the
    /// sounds of every one since the last that played no clip and, if it plays the same clip, an
    /// earlier seek it does not replace.
    fn take_due(&mut self, t_play: f64) -> Option<ForeignSceneAnim> {
        let mut due: Option<ForeignSceneAnim> = None;
        while self.timed.front().is_some_and(|(at, _)| *at <= t_play) {
            let (_, mut next) = self.timed.pop_front()?;
            if let (Some(Some(earlier)), Some(later)) =
                (due.as_ref().map(|d| d.anim.as_ref()), next.anim.as_mut())
            {
                if earlier.urn == later.urn {
                    later.seek = later.seek.or(earlier.seek);
                }
                let mut sounds = earlier.sounds.clone();
                sounds.append(&mut later.sounds);
                later.sounds = sounds;
            }
            due = Some(next);
        }
        due
    }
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
    over_pulse: Res<PulseCarriesSceneAnimation>,
    real: Res<Time<Real>>,
) {
    let frame_dt_real = real.delta_secs_f64();
    // Avatars first seen this frame: their timeline is inserted at the end, so every state of the
    // frame reaches it.
    let mut first_seen = EntityHashMap::<(RemoteTimeline, PendingSceneAnim)>::default();
    for ev in move_events.read() {
        let Ok((timeline, mut pending)) = players.get_mut(ev.player) else {
            continue;
        };
        // A Pulse server that does not carry the animation states no clip, which reads as "none
        // plays": the clips then come in the standalone packet ([`PlayerSceneAnimEvent`]), and a
        // Pulse state must not end them.
        let clip = ev.scene_anim.as_ref().filter(|_| over_pulse.0);
        let animated = pending.as_ref().is_some_and(|slot| slot.animated)
            || clip.is_some_and(|clip| clip.anim.is_some());
        let Some(mut timeline) = timeline else {
            let (timeline, pending) = first_seen.entry(ev.player).or_insert_with(|| {
                let mut timeline = RemoteTimeline::new();
                // by the settings' delay rule from its first state
                timeline.follow(&playback);
                (timeline, PendingSceneAnim::default())
            });
            let received = Received::from_event(ev, &real, animated || pending.animated);
            if timeline.starts_new_clock(&received.sample) {
                pending.play_queued_now();
            }
            if let Some(clip) = clip {
                pending.queue(ev.timestamp, clip);
            }
            timeline.ingest(received, frame_dt_real, &mut pulse_clock);
            continue;
        };
        let received = Received::from_event(ev, &real, animated);
        if let Some(pending) = pending.as_deref_mut() {
            if timeline.starts_new_clock(&received.sample) {
                pending.play_queued_now();
            }
            // Queued whether or not the state is the newest: a clip a late key released comes
            // with a state older than ones already taken in, and keeps its own time.
            if let Some(clip) = clip {
                pending.queue(ev.timestamp, clip);
            }
        }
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
    for (player, (timeline, pending)) in first_seen {
        commands.entity(player).try_insert((
            timeline,
            AvatarDynamicState::default(),
            RemoteGait::default(),
            pending,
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
                timed: VecDeque::new(),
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

/// The most sweeps [`slide_remote_run_ons`] makes in a frame, over every avatar.
const SWEEPS_PER_FRAME: usize = 5;

/// Moves each remote avatar's run-on past its newest state through the scenes' colliders, by
/// the rules the local player moves by ([`slide_avatar`]): the avatar is drawn where its capsule
/// gets to. A run-on is first swept whole. One that meets nothing is not swept again, so an
/// avatar costs one sweep for each state it runs past. One that meets something is moved frame
/// by frame as the local player is: from where its capsule got to, by what the run-on has run
/// since, once in each frame it has run [`RESWEEP_DISTANCE`] further, so not once it has halted.
/// What it meets turns that frame's move and not the rest of the run-on. A collider the capsule
/// starts in is not in its way: a position off the wire can be inside the floor its sender
/// stands on.
///
/// A frame makes [`SWEEPS_PER_FRAME`] sweeps at most, for the run-ons that have run furthest
/// since their last sweep: all it has run, for one not swept whole yet. A run-on that waits to
/// be swept whole is drawn with nothing in its way, and one that waits to be moved on is drawn
/// as far off its path as it last was; its next sweep moves it by all it has run since.
fn slide_remote_run_ons(
    mut timelines: Query<(Entity, &mut RemoteTimeline)>,
    mut scenes: Query<(Entity, &mut SceneColliderData)>,
) {
    // How far off the straight run `by` from `from` the capsule ends; `None` when nothing is in
    // its way.
    fn slide(
        scenes: &mut Query<(Entity, &mut SceneColliderData)>,
        from: DVec3,
        by: Vec3,
        started_in: &EntityHashMap<HashSet<ColliderId>>,
    ) -> Option<Vec3> {
        let (end, _, sweeps) = slide_avatar(scenes, from, by.as_dvec3(), 1.0, |scene| {
            started_in.get(&scene).into_iter().flatten().collect()
        });
        (sweeps > 1).then(|| (end - from).as_vec3() - by)
    }
    // The avatars whose run-on waits for a sweep, each with how far it has run since its last.
    let mut waiting = Vec::new();
    for (avatar, timeline) in timelines.iter_mut() {
        let timeline = timeline.into_inner();
        timeline.blocked = Vec3::ZERO;
        let Some(run_on) = timeline.run_on() else {
            continue;
        };
        let Some(swept) = timeline.swept.as_ref().filter(|swept| swept.is_of(&run_on)) else {
            waiting.push((run_on.so_far.length(), avatar));
            continue;
        };
        let Some(blocked) = &swept.blocked else {
            continue;
        };
        let (swept_to, off) = blocked.last.unwrap_or_default();
        timeline.blocked = off;
        let further = run_on.so_far.distance(swept_to);
        if blocked.last.is_none() || further >= RESWEEP_DISTANCE {
            waiting.push((further, avatar));
        }
    }
    waiting.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut sweeps = SWEEPS_PER_FRAME;
    for (_, avatar) in waiting {
        if sweeps == 0 {
            break;
        }
        let Ok((_, timeline)) = timelines.get_mut(avatar) else {
            continue;
        };
        let timeline = timeline.into_inner();
        let Some(run_on) = timeline.run_on() else {
            continue;
        };
        let from = run_on.from.as_dvec3();
        let swept = match &mut timeline.swept {
            Some(swept) if swept.is_of(&run_on) => swept,
            swept => {
                sweeps -= 1;
                let started_in: EntityHashMap<HashSet<ColliderId>> = scenes
                    .iter_mut()
                    .filter(|(_, colliders)| colliders.reaches_avatar(from))
                    .map(|(scene, mut colliders)| (scene, colliders.avatar_overlaps(from)))
                    .filter(|(_, overlapped)| !overlapped.is_empty())
                    .collect();
                let blocked = slide(&mut scenes, from, run_on.whole, &started_in)
                    .is_some()
                    .then_some(BlockedRunOn {
                        started_in,
                        last: None,
                    });
                swept.insert(SweptRunOn {
                    from: run_on.from,
                    whole: run_on.whole,
                    blocked,
                })
            }
        };
        // One just found to meet something is moved on in the same frame, while the frame has a
        // sweep left for it.
        let Some(blocked) = swept.blocked.as_mut().filter(|_| sweeps > 0) else {
            continue;
        };
        sweeps -= 1;
        let (swept_to, off) = blocked.last.unwrap_or_default();
        let at = from + (swept_to + off).as_dvec3();
        let turned = slide(
            &mut scenes,
            at,
            run_on.so_far - swept_to,
            &blocked.started_in,
        )
        .unwrap_or_default();
        blocked.last = Some((run_on.so_far, off + turned));
        timeline.blocked = off + turned;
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
        // No lower than the world's floor, as the local player is held: a run-on down with no
        // collider in its way stops there.
        actual.translation = pose.position.with_y(pose.position.y.max(0.0));
        // The path's own velocity, without the correction offset's motion: the gait follows the
        // movement played, not the corrections.
        dynamic_state.velocity = pose.velocity;
        apply_locomotion(&mut dynamic_state, &locomotion);
        gait.0 = locomotion.movement_blend;

        // The animation updates the playhead has reached land now, the lean with them.
        if let (Some(pending), Some(step)) = (maybe_pending.as_deref_mut(), timeline.step) {
            if let Some(due) = pending.take_due(step.t_play) {
                pending.tilt = avatar_tilt_quat(due.tilt.0, due.tilt.1);
                commands
                    .entity(foreign_ent)
                    .try_insert(SceneDrivenAnim { active: due.anim });
            }
        }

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
            let delay = timeline.target_delay();
            if pending.pending.is_some() && now >= pending.received_at + delay {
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
            scene_anim: None,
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
    /// changes as the old one. The playhead does not jump either.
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

    /// An app whose run-ons are moved through `boxes`, each a centre and its half extents, and
    /// its avatar.
    fn app_among(boxes: &[(Vec3, Vec3)]) -> (App, Entity) {
        let (mut app, avatar) = app_with_avatar(FRAME);
        app.add_systems(
            Update,
            slide_remote_run_ons
                .after(advance_remote_playheads)
                .before(sample_remote_poses),
        );
        let mut colliders = SceneColliderData::default();
        for (index, (centre, half_extents)) in boxes.iter().enumerate() {
            colliders.set_wall(
                &ColliderId::new(SceneEntityId::ROOT, None, index as u32),
                *centre,
                *half_extents,
                Quat::IDENTITY,
            );
        }
        app.world_mut().spawn(colliders);
        (app, avatar)
    }

    /// The server time of the first of [`walker`]'s states.
    const WALKER_FROM: f64 = SERVER_AHEAD + 1.0;

    /// Ten states of a sender walking along x at 4 m/s, at height 0: the last at x 3.6, read 1.92 s
    /// into the real clock.
    fn walker(app: &App, avatar: Entity) -> Vec<(f64, PlayerPositionEvent)> {
        (0..10)
            .map(|k| {
                let s = WALKER_FROM + 0.1 * k as f64;
                let ev = event(avatar, s, 0.4 * k as f32, 4.0);
                pulse(app, ev, PulseSampleKind::Delta, 0, s - SERVER_AHEAD + 0.020)
            })
            .collect()
    }

    /// How far along x [`walker`] is drawn a second past its last state, among `boxes`.
    fn walker_ends_at(boxes: &[(Vec3, Vec3)]) -> f32 {
        walker_drawn_at(boxes).x
    }

    /// Where [`walker`] is drawn a second past its last state, among `boxes`.
    fn walker_drawn_at(boxes: &[(Vec3, Vec3)]) -> Vec3 {
        let (mut app, avatar) = app_among(boxes);
        let mut feed = feed(walker(&app, avatar));
        until_first_state(&mut app, avatar, &mut feed);
        while real_now(&app) < 2.9 {
            frame(&mut app, &mut feed);
        }
        app.world().get::<Transform>(avatar).unwrap().translation
    }

    /// A wall across the walker's way, its near face at x 4.5.
    const WALL: (Vec3, Vec3) = (Vec3::new(5.0, 0.0, 0.0), Vec3::new(0.5, 3.0, 3.0));

    /// A run-on past the newest state stops at a collider in its way, where the local player
    /// would. A sender at 4 m/s whose states end 0.9 m from a wall runs on 0.8 m with nothing in
    /// its way, and up to the wall with it there.
    #[test]
    fn a_run_on_stops_at_a_collider_in_its_way() {
        let free = walker_ends_at(&[]);
        assert!((free - 4.4).abs() < 0.02, "{free} m");
        let stopped = walker_ends_at(&[WALL]);
        let reach = 4.5 - common::dynamics::PLAYER_COLLIDER_RADIUS;
        assert!(
            (stopped - reach).abs() < 0.01,
            "{stopped} m against {reach}"
        );
    }

    /// A kerb lower than the capsule's round end does not stop a run-on, as it does not stop the
    /// local player: each frame's move is turned up it, and the avatar runs on along its top. Its
    /// near face is 0.6 m past the walker's last state.
    #[test]
    fn a_run_on_climbs_a_kerb_in_its_way() {
        let free = walker_ends_at(&[]);
        for top in [0.02, 0.05, 0.1] {
            let kerb = (Vec3::new(4.7, top - 0.5, 0.0), Vec3::new(0.5, 0.5, 3.0));
            let drawn = walker_drawn_at(&[kerb]);
            assert!(
                (drawn.y - top).abs() < 2e-3,
                "kerb {top} m: drawn {} m up",
                drawn.y
            );
            assert!(
                free - drawn.x < 0.1,
                "kerb {top} m: {} m of {free} m",
                drawn.x
            );
        }
    }

    /// A state that arrives behind the newest one changes the path and not the run-on past it:
    /// an avatar that has climbed a kerb stays on it, where a run-on swept again from its start
    /// in one move would be turned off it.
    #[test]
    fn a_state_behind_the_newest_leaves_a_run_on_where_it_got_to() {
        let top = 0.1;
        let kerb = (Vec3::new(4.7, top - 0.5, 0.0), Vec3::new(0.5, 0.5, 3.0));
        let (mut app, avatar) = app_among(&[kerb]);
        let mut states = walker(&app, avatar);
        // between the walker's last two states, read while its run-on climbs the kerb
        let late = event(avatar, WALKER_FROM + 0.85, 3.4, 4.0);
        states.push(pulse(&app, late, PulseSampleKind::Delta, 0, 2.3));
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);
        while real_now(&app) < 2.25 {
            frame(&mut app, &mut feed);
        }
        let revision = timeline(&app, avatar).buffer.revision();
        while real_now(&app) < 2.9 {
            frame(&mut app, &mut feed);
        }
        assert!(feed.is_empty());
        assert!(timeline(&app, avatar).buffer.revision() > revision);
        let drawn = app.world().get::<Transform>(avatar).unwrap().translation;
        assert!((drawn.y - top).abs() < 2e-3, "drawn {} m up", drawn.y);
        assert!(drawn.x > 4.3, "drawn at {} m", drawn.x);
    }

    /// A frame makes [`SWEEPS_PER_FRAME`] sweeps at most. Twelve walkers reach the wall in the
    /// same frame: five a frame are stopped at it, the ones that wait their turn run a few
    /// centimetres on, and all of them end against it.
    #[test]
    fn a_crowd_of_run_ons_is_swept_a_few_a_frame() {
        let (mut app, first) = app_among(&[WALL]);
        let mut avatars = vec![first];
        for _ in 1..12 {
            let avatar = app.world_mut().spawn((ForeignAvatar, Transform::default()));
            avatars.push(avatar.id());
        }
        let mut states: Vec<_> = avatars
            .iter()
            .flat_map(|avatar| walker(&app, *avatar))
            .collect();
        states.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut feed = feed(states);
        until_first_state(&mut app, first, &mut feed);

        let reach = 4.5 - common::dynamics::PLAYER_COLLIDER_RADIUS;
        let stopped = |app: &App| {
            avatars
                .iter()
                .filter(|avatar| timeline(app, **avatar).blocked != Vec3::ZERO)
                .count()
        };
        let mut frames = 0;
        while real_now(&app) < 3.4 {
            let before = stopped(&app);
            frame(&mut app, &mut feed);
            let newly = stopped(&app).saturating_sub(before);
            assert!(newly <= SWEEPS_PER_FRAME, "{newly} stopped in a frame");
            frames += usize::from(newly > 0);
            for avatar in &avatars {
                let x = rendered_x(&app, *avatar);
                assert!(
                    x < reach + 0.1,
                    "drawn at {x} m, the wall stops it at {reach}"
                );
            }
        }
        assert!(frames >= 3, "all were stopped in {frames} frames");
        for avatar in &avatars {
            let x = rendered_x(&app, *avatar);
            assert!((x - reach).abs() < 0.01, "{x} m against {reach}");
        }
    }

    /// A position off the wire can be inside the floor its sender stands on. The floor is then
    /// not in the run-on's way, and a wall still is.
    #[test]
    fn a_run_on_is_not_stopped_by_a_collider_it_starts_in() {
        let free = walker_ends_at(&[]);
        for top in [0.001, 0.012, 0.3] {
            let floor = (Vec3::new(2.0, top - 0.5, 0.0), Vec3::new(20.0, 0.5, 20.0));
            let over = walker_ends_at(&[floor]);
            assert!((over - free).abs() < 1e-3, "floor {top} m up: {over} m");
            let stopped = walker_ends_at(&[floor, WALL]);
            let reach = 4.5 - common::dynamics::PLAYER_COLLIDER_RADIUS;
            assert!(
                (stopped - reach).abs() < 0.01,
                "floor {top} m up: {stopped} m against {reach}"
            );
        }
    }

    /// The states of a sender that walked on into the wall and stopped there arrive while its
    /// run-on stands against the wall: the avatar is never drawn in the wall and ends where its
    /// sender stopped.
    #[test]
    fn a_state_that_arrives_while_a_run_on_is_stopped_draws_nothing_in_the_collider() {
        let (mut app, avatar) = app_among(&[WALL]);
        let reach = 4.5 - common::dynamics::PLAYER_COLLIDER_RADIUS;
        let mut states = walker(&app, avatar);
        for (k, x, speed) in [(10, 4.0, 4.0), (11, reach, 0.0)] {
            let ev = event(avatar, WALKER_FROM + 0.1 * k as f64, x, speed);
            states.push(pulse(&app, ev, PulseSampleKind::Delta, 0, 2.5));
        }
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);
        while real_now(&app) < 3.5 {
            frame(&mut app, &mut feed);
            let x = rendered_x(&app, avatar);
            assert!(x < reach + 0.01, "{x} m at {}", real_now(&app));
        }
        let x = rendered_x(&app, avatar);
        assert!((x - reach).abs() < 0.01, "{x} m against {reach}");
    }

    /// A teleport that arrives while a run-on stands against a wall cuts the avatar to its place:
    /// nothing of what stopped the run-on is left on the pose.
    #[test]
    fn a_teleport_that_arrives_while_a_run_on_is_stopped_cuts_to_its_place() {
        let (mut app, avatar) = app_among(&[WALL]);
        let mut states = walker(&app, avatar);
        let teleport = event(avatar, WALKER_FROM + 1.0, 20.0, 0.0);
        states.push(pulse(&app, teleport, PulseSampleKind::Teleport, 0, 2.5));
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);
        while real_now(&app) < 3.5 {
            frame(&mut app, &mut feed);
            let x = rendered_x(&app, avatar);
            assert!(!(4.21..19.99).contains(&x), "{x} m at {}", real_now(&app));
        }
        let x = rendered_x(&app, avatar);
        assert!((x - 20.0).abs() < 0.01, "{x} m");
    }

    /// A sender falling at 5 m/s whose states end 1 m up runs on 1 m down with nothing under it,
    /// and onto a floor half a metre up with one there.
    #[test]
    fn a_falling_run_on_stops_on_a_floor() {
        let ends_at = |boxes: &[(Vec3, Vec3)]| {
            let (mut app, avatar) = app_among(boxes);
            let states = (0..5)
                .map(|k| {
                    let s = WALKER_FROM + 0.1 * k as f64;
                    let mut ev = event(avatar, s, 0.0, 0.0);
                    let at = Vec3::new(0.0, 3.0 - 0.5 * k as f32, 0.0);
                    ev.translation = DclTranslation::from_bevy_translation(at);
                    ev.velocity = Vec3::new(0.0, -5.0, 0.0);
                    ev.grounded = Some(false);
                    pulse(
                        &app,
                        ev,
                        PulseSampleKind::Delta,
                        0,
                        s - SERVER_AHEAD + 0.020,
                    )
                })
                .collect();
            let mut feed = feed(states);
            until_first_state(&mut app, avatar, &mut feed);
            while real_now(&app) < 2.9 {
                frame(&mut app, &mut feed);
            }
            app.world().get::<Transform>(avatar).unwrap().translation.y
        };
        let free = ends_at(&[]);
        assert!(free.abs() < 0.02, "{free} m");
        let floor = (Vec3::new(0.0, 0.0, 0.0), Vec3::new(5.0, 0.5, 5.0));
        let stopped = ends_at(&[floor]);
        assert!((stopped - 0.5).abs() < 0.01, "{stopped} m");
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
        // A set delay: an avatar without a measured one yet applies a scene clip at once.
        app.world_mut()
            .resource_mut::<RemotePlayback>()
            .delay
            .measured = false;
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

    /// The clip `urn`, as a Pulse state brings it.
    fn clip(urn: &str) -> ForeignSceneAnim {
        ForeignSceneAnim {
            anim: Some(SceneDrivenAnimationRequest {
                urn: urn.to_owned(),
                ..Default::default()
            }),
            tilt: (0.0, 0.0),
        }
    }

    /// The urn of the scene clip the avatar plays.
    fn playing(app: &App, avatar: Entity) -> Option<String> {
        let anim = app.world().get::<SceneDrivenAnim>(avatar)?;
        anim.active.as_ref().map(|anim| anim.urn.clone())
    }

    /// A clip a Pulse state brought starts when the playhead reaches that state, not when the
    /// state arrives, and the next one in its turn.
    #[test]
    fn a_pulse_clip_plays_when_the_playhead_reaches_its_state() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        app.insert_resource(PulseCarriesSceneAnimation(true));
        let mut states = walk(&app, avatar, (SERVER_AHEAD + 0.5, 0.0), 40, 0, SERVER_AHEAD);
        states[20].1.scene_anim = Some(clip("walk"));
        states[23].1.scene_anim = Some(clip("run"));
        let (s_walk, s_run) = (states[20].1.timestamp, states[23].1.timestamp);
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);

        let mut waited = false;
        while real_now(&app) < 4.5 {
            frame(&mut app, &mut feed);
            let t = t_play(&app, avatar);
            let expected = match t {
                t if t < s_walk => None,
                t if t < s_run => Some("walk"),
                _ => Some("run"),
            };
            assert_eq!(playing(&app, avatar).as_deref(), expected, "at {t}");
            let newest = timeline(&app, avatar).newest.unwrap().sample.server_secs;
            waited |= newest >= s_walk && t < s_walk;
        }
        assert!(waited, "the clip's state never waited for the playhead");
        assert_eq!(playing(&app, avatar).as_deref(), Some("run"));
    }

    /// A Pulse server that does not carry the animation states no clip on any state, which is not
    /// an update: the clip the standalone packet brought keeps playing.
    #[test]
    fn a_pulse_state_changes_no_clip_while_the_server_carries_none() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        let mut states = walk(&app, avatar, (SERVER_AHEAD + 0.5, 0.0), 30, 0, SERVER_AHEAD);
        for (_, state) in &mut states[10..] {
            state.scene_anim = Some(ForeignSceneAnim {
                anim: None,
                tilt: (0.0, 0.0),
            });
        }
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);
        app.world_mut().send_event(PlayerSceneAnimEvent {
            player: avatar,
            time: 0.0,
            anim: clip("walk").anim,
            tilt: (0.0, 0.0),
        });
        while real_now(&app) < 4.0 {
            frame(&mut app, &mut feed);
        }
        assert_eq!(playing(&app, avatar).as_deref(), Some("walk"));
    }

    /// The clip of a player's first state is not lost to a second state in the same frame, which
    /// finds no timeline on the avatar yet.
    #[test]
    fn a_new_players_pulse_clip_survives_a_second_state_in_the_same_frame() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        app.insert_resource(PulseCarriesSceneAnimation(true));
        let mut first = event(avatar, 7.0, 0.0, 1.0);
        first.scene_anim = Some(clip("walk"));
        app.world_mut().send_event(first);
        app.world_mut().send_event(event(avatar, 7.1, 0.1, 1.0));
        app.update();
        until_played(&mut app, avatar, 7.0);
        assert_eq!(playing(&app, avatar).as_deref(), Some("walk"));
    }

    /// A clip still waiting when its player's states start a new clock plays at once: its time
    /// means nothing on the new one.
    #[test]
    fn a_new_clock_plays_the_pulse_clips_still_waiting() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        app.insert_resource(PulseCarriesSceneAnimation(true));
        // A set delay longer than the gap between the two clocks' states.
        let delay = &mut app.world_mut().resource_mut::<RemotePlayback>().delay;
        (delay.measured, delay.set) = (false, 0.3);
        let old_ahead = 5000.0;
        let mut states = walk(&app, avatar, (old_ahead + 0.5, 0.0), 10, 0, old_ahead);
        let (received, last) = states.last_mut().unwrap();
        last.scene_anim = Some(clip("walk"));
        // The new connection's first state comes 100 ms after it, on a clock far behind.
        let new_ahead = 20.0 - (*received + 0.1);
        states.extend(walk(&app, avatar, (20.02, 1.0), 10, 1, new_ahead));
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);

        while timeline(&app, avatar).newest.unwrap().sample.clock_epoch == 0 {
            assert_eq!(playing(&app, avatar), None, "the clip played on arrival");
            frame(&mut app, &mut feed);
        }
        assert_eq!(playing(&app, avatar).as_deref(), Some("walk"));
    }

    /// Updates the playhead passes in one frame land as one: the last one's clip, with the sounds
    /// of each and a seek made on that clip. They play in the order they arrived, so one that
    /// came late with an earlier time waits for those ahead of it.
    #[test]
    fn pulse_clips_due_together_keep_their_sounds_and_seek() {
        let update = |urn: &str, seek: Option<f32>, sounds: &[&str]| {
            let mut update = clip(urn);
            let anim = update.anim.as_mut().unwrap();
            anim.seek = seek;
            anim.sounds = sounds.iter().map(|sound| sound.to_string()).collect();
            update
        };
        let mut pending = PendingSceneAnim::default();
        pending.queue(1.0, &update("walk", Some(0.5), &["a"]));
        pending.queue(1.1, &update("walk", None, &["b"]));
        pending.queue(1.2, &update("run", None, &["c"]));
        pending.queue(1.15, &update("jump", None, &[]));
        assert_eq!(pending.take_due(0.9), None);

        let due = pending.take_due(1.1).unwrap().anim.unwrap();
        assert_eq!((due.urn.as_str(), due.seek), ("walk", Some(0.5)));
        assert_eq!(due.sounds, ["a", "b"]);

        assert_eq!(pending.take_due(1.15), None);
        let due = pending.take_due(1.2).unwrap().anim.unwrap();
        assert_eq!((due.urn.as_str(), due.seek), ("jump", None));
        assert_eq!(due.sounds, ["c"]);
    }

    #[test]
    fn the_movement_report_keeps_the_position_the_comms_end_to_end_tool_reads() {
        let mut timeline = RemoteTimeline::new();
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

    /// The state a clip change comes as is stamped before the delta that brought it and received
    /// with it. It adds a point to the path and nothing to what the delay is measured from: the
    /// clock's offset, the delay's needs and the cadence are those of the deltas alone.
    #[test]
    fn the_state_of_a_clip_change_measures_nothing() {
        let run = |changes: bool| {
            let mut timeline = RemoteTimeline::new();
            let mut clock = PulseClock::default();
            for k in 0..15 {
                let s = 10.0 + 0.1 * k as f64;
                let state = |stamp: f64, kind| {
                    let mut state = received(stamp, Vec3::X);
                    state.sample.received_secs = s + 0.02 + 3.0 * jitter(k);
                    state.sample.kind = kind;
                    state.sample.pose.half_step = Vec3::splat(0.03);
                    state
                };
                let frame = FRAME.as_secs_f64();
                if changes {
                    timeline.ingest(state(s - 0.03, SampleKind::Change), frame, &mut clock);
                }
                timeline.ingest(state(s, SampleKind::Delta), frame, &mut clock);
            }
            let measured = (
                timeline.target_delay(),
                clock.floor.theta(),
                timeline.cadence.interval(),
            );
            (measured, timeline.buffer.points().len())
        };
        let ((plain, plain_points), (with_changes, points)) = (run(false), run(true));
        assert_eq!(plain, with_changes);
        assert_ne!(plain.0, RemoteTimeline::new().target_delay());
        assert_eq!(points, 2 * plain_points);
    }

    /// A clip change whose key came long after it keeps its time, however far behind the newest
    /// state that is, and starts no new clock: the states kept stay, and so does the newest. A
    /// delta that far behind does start one.
    #[test]
    fn a_clip_change_released_late_starts_no_new_clock() {
        let mut timeline = RemoteTimeline::new();
        let mut clock = PulseClock::default();
        let frame = FRAME.as_secs_f64();
        for k in 0..15 {
            timeline.ingest(received(100.0 + 0.1 * k as f64, Vec3::X), frame, &mut clock);
        }
        let points = timeline.buffer.points().len();
        let newest = timeline.newest.map(|newest| newest.sample.server_secs);

        let behind = 100.0 - CLOCK_ROLLBACK_SECS - 5.0;
        assert!(timeline.starts_new_clock(&received(behind, Vec3::X).sample));
        let mut late = received(behind, Vec3::X);
        late.sample.kind = SampleKind::Change;
        assert!(!timeline.starts_new_clock(&late.sample));
        timeline.ingest(late, frame, &mut clock);
        assert_eq!(
            timeline.newest.map(|newest| newest.sample.server_secs),
            newest
        );
        assert!(timeline.buffer.points().len() >= points);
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
        let mut timeline = RemoteTimeline::new();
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
        let longest_step = 1.25 * FRAME.as_secs_f64();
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

    /// A sender that stops while its playhead still closes on a delay that fell: past the stop
    /// the path is at rest, and the playhead goes on easing to its goal there without a jump,
    /// the avatar drawn where it stood.
    #[test]
    fn a_playhead_closing_on_its_goal_eases_on_once_the_avatar_stops() {
        let (mut app, avatar) = app_with_avatar(FRAME);
        // A set delay starts 100 ms longer and is set back after the first state: the playhead
        // plays faster for over a second.
        let mut playback = app.world_mut().resource_mut::<RemotePlayback>();
        playback.delay.measured = false;
        playback.delay.set += 0.1;
        let s0 = SERVER_AHEAD + 0.5;
        let mut states = walk(&app, avatar, (s0, 0.0), 10, 0, SERVER_AHEAD);
        let s_stop = s0 + 1.0;
        let r_stop = s_stop - SERVER_AHEAD + 0.020 + jitter(10);
        let stop = event(avatar, s_stop, 1.0, 0.0);
        states.push(pulse(&app, stop, PulseSampleKind::Delta, 0, r_stop));
        let mut feed = feed(states);
        until_first_state(&mut app, avatar, &mut feed);
        app.world_mut().resource_mut::<RemotePlayback>().delay.set -= 0.1;

        let dt = FRAME.as_secs_f64();
        let mut previous: Option<PlayheadStep> = None;
        let mut stopped = false;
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
            if !stopped {
                assert!(
                    before.rate > 1.0,
                    "the playhead was not closing on its goal at the stop: rate {}",
                    before.rate
                );
                stopped = true;
            }
            assert!(!step.hard_reset, "the playhead jumped at rest");
            assert!(step.rate >= 1.0, "rate {} at rest", step.rate);
            let x = rendered_x(&app, avatar);
            assert!(
                (x - 1.0).abs() < 1e-4,
                "the standing avatar is drawn at {x}"
            );
        }
        assert!(stopped, "the playhead did not reach the stop");
    }
}
