//! The self replica: a ghost of this client's own player drawn on it, played from what this client
//! sends the other players, sent back through a model of the network between two clients
//! ([`loopback`], under the conditions `/net_impair` sets) into the receive path that plays remote
//! avatars (`foreign_dynamics`, then `animate`). It shows, and records, what another player sees
//! of this one.
//!
//! The ghost plays by the remote playback settings every remote avatar plays by
//! (`foreign_dynamics::RemotePlayback`, `/remote_playback`): the self replica has none of its own.
//!
//! The ghost is a remote avatar to that receive path and to nothing else: it is no
//! `ForeignPlayer`, so comms holds nothing of it, scenes do not see it and nothing of it goes out.
//! Its states play on a clock of their own, as a sender's own clock does, apart from the Pulse
//! connection's clock that every real remote avatar shares. So the clock floor the playback learns
//! (`ClockFloor`, the offset between the server's clock and this client's) is learnt from the
//! ghost's own deltas alone, from its first one: a real remote avatar reads the Pulse connection's
//! floor (`PulseClock`), which every avatar on that connection settles, so one first heard in a
//! settled session plays on the settled offset from its first state. The ghost starts as an avatar
//! first heard on a fresh connection does.
//!
//! Each frame, in order: the server model's ticks due and what reached the observer by now are
//! handed to the ghost as the transports hand a remote player's (`PreUpdate`); what this client
//! sends this frame goes into the loopback once the frame's pose has propagated, built by a sender
//! of the replica's own as `broadcast_position` builds it (`PostUpdateSets::Broadcast`); the
//! ghost's trajectory is traced and drawn while asked ([`gizmos`], `PostUpdate`); the player and
//! the ghost are recorded as drawn ([`record`], `Last`).

pub(crate) mod loopback;
pub(crate) mod server;

mod gizmos;
mod impair;
mod record;
mod view;

use std::{collections::VecDeque, time::Duration};

use alloy_core::primitives::Address;
use bevy::{
    animation::graph::AnimationNodeType, app::Propagate, platform::collections::HashMap,
    prelude::*, render::view::RenderLayers,
};
use bevy_console::ConsoleCommand;
use common::{
    dynamics::landed,
    sets::PostUpdateSets,
    structs::{
        AvatarDynamicState, Clips, ForeignAvatar, GroundCarry, HeadSync, LocomotionSpeeds,
        MoveKind, PlayerTeleported, PointAtSync, PreviewMode, PrimaryCamera, PrimaryUser,
        SceneDrivenAnim,
    },
};
use comms::{
    broadcast_position::{Outgoing, PlayerFrame, PositionSender},
    global_crdt::{
        movement_sync, position_event, scene_anim_event, PlayerPositionEvent, PlayerSceneAnimEvent,
        RemoteAnimState,
    },
    pulse::{from_movement, PulseParcelGrid, PulseReceipt},
};
use console::{
    reply::refusal, AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand,
};
use dcl_component::{
    proto_components::{kernel::comms::rfc4, pulse},
    transform_and_parent::DclTranslation,
};
use serde_json::{json, Value};
use wallet::Wallet;

use crate::{
    animate::{ActiveEmote, ActiveEmoteSource, AvatarAnimPlayer},
    foreign_dynamics::{RemotePlayback, RemoteTimeline, SENDER_CLOCK_EPOCH},
    link_sim::{LinkSpec, Net, SenderFrames},
    remote_timeline::buffer::Point,
    AvatarSelection, AvatarShape,
};
use impair::{from_now, impairment_json, Changes, Impairment};
use loopback::{Arrival, Loopback};
use record::{FrameIo, PlayingClip, Selection, Side};
use server::TICK_SECS;

/// Lines kept for `drain` at most, about ten minutes of frames at 60 per second; past it the
/// oldest go. The header is kept apart and never goes.
const MAX_WAITING_LINES: usize = 36_000;
/// Lines one `drain` replies by default, about eight seconds of frames at 60 per second.
const DEFAULT_DRAIN_LINES: usize = 500;
/// Lines one `drain` replies at most (`--max-lines`).
const MAX_DRAIN_LINES: usize = 5_000;
/// What holds the ghost while it runs, as a second `start`'s refusal names it.
const HOLDER: &str = "self_replica start";
/// The debug panel's fields, as `/self_replica status` replies them.
const STATUS_FIELDS: &[(&str, &str)] = &[
    ("Running", "running"),
    ("Network conditions", "net.profile"),
    ("Network conditions described", "net.name"),
    ("Ghost placed", "ghost.placed"),
    ("Ghost playback delay target (s)", "ghost.play.d"),
    ("Ghost playback rate", "ghost.play.rate"),
    ("Ghost states buffered", "ghost.play.buffered"),
    (
        "Ghost newest state ahead of the playhead (s)",
        "ghost.play.lead",
    ),
    (
        "Ghost playhead past the newest state",
        "ghost.play.extrapolating",
    ),
    ("Ghost correction offset (m)", "ghost.play.correction"),
    ("Ghost pose snaps", "counts.snaps"),
    ("Ghost playhead jumps", "counts.jumps"),
    ("Ghost playhead steps back", "counts.stepsBack"),
    ("Resync probes sent", "counts.probes"),
    ("Past state: reached the server (s)", "ghost.past.t"),
    ("Past state position (X / Y / Z)", "ghost.past.pos"),
    ("Past state velocity (X / Y / Z)", "ghost.past.vel"),
    ("Past state yaw (degrees)", "ghost.past.yaw"),
    ("Past state movement", "ghost.past.kind"),
    ("Next state: reached the server (s)", "ghost.next.t"),
    ("Next state position (X / Y / Z)", "ghost.next.pos"),
    ("Next state velocity (X / Y / Z)", "ghost.next.vel"),
    ("Next state yaw (degrees)", "ghost.next.yaw"),
    ("Next state movement", "ghost.next.kind"),
    ("Shift held", "shiftLoss.held"),
    ("Sends lost while Shift was held", "shiftLoss.lost"),
    ("Frames recorded", "recording.frames"),
    ("Lines waiting to be drained", "recording.waiting"),
    ("Pulse inputs lost on the way up", "links.pulseUp.lost"),
    (
        "Pulse messages lost on the way down",
        "links.pulseDown.lost",
    ),
    ("LiveKit packets lost on the way up", "links.livekitUp.lost"),
];
/// The debug panel's controls. The network's numbers change both paths and show the Pulse
/// path's value.
const INPUTS: &[DebugInput<'static>] = &[
    DebugInput {
        label: "Ghost",
        field: "running",
        command: "/self_replica {value}",
        kind: DebugInputKind::ActionButton {
            enable: ("Start", "start"),
            disable: ("Stop", "stop"),
        },
    },
    DebugInput {
        label: "Ghost offset east of where it plays (m)",
        field: "tuning.offsetEast",
        command: "/self_replica offset {value}",
        kind: DebugInputKind::Number {
            min: -MAX_OFFSET_M,
            max: MAX_OFFSET_M,
            step: 0.1,
        },
    },
    DebugInput {
        label: "Draw the ghost's trajectory: trail, states, path, playhead",
        field: "view.gizmos",
        command: "/self_replica gizmos {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Freeze the camera here",
        field: "view.freezeCamera",
        command: "/self_replica freeze-camera {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Hide my avatar",
        field: "view.hideAvatar",
        command: "/self_replica hide-avatar {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Silence probe (resync request)",
        field: "tuning.silenceProbe",
        command: "/self_replica silence-probe {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Lose sends while Shift is held",
        field: "tuning.shiftLoss",
        command: "/self_replica shift-loss {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "While Shift is held",
        field: "tuning.shiftLossMode",
        command: "/self_replica shift-loss-mode {value}",
        kind: DebugInputKind::Select(&[
            ("Lose by the Loss % and burst fields", "fields"),
            ("Lose every send (100 %)", "full"),
        ]),
    },
    DebugInput {
        label: "Network conditions",
        field: "net.preset",
        command: "/net_impair {value}",
        kind: DebugInputKind::Select(&[
            ("Custom: the numbers below", "current"),
            ("Clean", "clean"),
            ("N0: 5 ms", "n0"),
            ("N1: 40 ± 10 ms", "n1"),
            ("N1, non-reordering", "n1-nr"),
            ("N2: poor Wi-Fi", "n2"),
            ("N2, non-reordering", "n2-nr"),
            ("N3: 10% loss", "n3"),
            ("N4: 500 ms stall", "n4"),
            ("N4, non-reordering", "n4-nr"),
            ("N5: LiveKit 150 ms late", "n5-livekit-late"),
            ("N5: LiveKit late, non-reordering", "n5-livekit-late-nr"),
            ("N5: Pulse 150 ms late", "n5-pulse-late"),
            ("N5: Pulse late, non-reordering", "n5-pulse-late-nr"),
            ("N6: 150 ± 30 ms", "n6"),
            ("N6, non-reordering", "n6-nr"),
            ("N7: bufferbloat, 250 ± 150 ms with a delay tail", "n7"),
            ("N8: congested Wi-Fi, 20% loss in bursts", "n8"),
            ("N9: mobile handover, 2 s out every 10 s", "n9"),
            ("N10: N7, N8 and N9 at once, from a weak sender", "n10"),
            (
                "Weak sender: 10-20 sends a second, N1 network",
                "weak-sender",
            ),
        ]),
    },
    DebugInput {
        label: "One-way delay of each hop (ms)",
        field: "net.pulse.oneWayMs",
        command: "/net_impair current --delay {value}",
        kind: DebugInputKind::Number {
            min: 0.0,
            max: 2000.0,
            step: 1.0,
        },
    },
    DebugInput {
        label: "Jitter (ms)",
        field: "net.pulse.jitterMs",
        command: "/net_impair current --jitter {value}",
        kind: DebugInputKind::Number {
            min: 0.0,
            max: 1000.0,
            step: 0.1,
        },
    },
    DebugInput {
        label: "Jitter shape",
        field: "net.pulse.jitterShape",
        command: "/net_impair current --jitter-shape {value}",
        kind: DebugInputKind::Select(&[("Uniform, reorders", "uniform"), ("Non-reordering", "nr")]),
    },
    DebugInput {
        label: "Loss (%)",
        field: "net.pulse.lossPct",
        command: "/net_impair current --loss-pct {value}",
        kind: DebugInputKind::Number {
            min: 0.0,
            max: 99.0,
            step: 0.1,
        },
    },
    DebugInput {
        label: "Mean loss burst (sends)",
        field: "net.pulse.burst",
        command: "/net_impair current --burst {value}",
        kind: DebugInputKind::Number {
            min: 1.0,
            max: 100.0,
            step: 0.1,
        },
    },
    DebugInput {
        label: "Delay tail share (%)",
        field: "net.pulse.tailPct",
        command: "/net_impair current --tail-pct {value}",
        kind: DebugInputKind::Number {
            min: 0.0,
            max: 100.0,
            step: 0.1,
        },
    },
    DebugInput {
        label: "Reorder (%)",
        field: "net.pulse.reorderPct",
        command: "/net_impair current --reorder-pct {value}",
        kind: DebugInputKind::Number {
            min: 0.0,
            max: 100.0,
            step: 0.1,
        },
    },
];
/// How far east the ghost is drawn from where it plays by default, metres: on the player, so the
/// two are compared in place.
const DEFAULT_OFFSET_EAST: f32 = 0.0;
/// The furthest the ghost is drawn from where it plays, either way, metres.
const MAX_OFFSET_M: f64 = 100.0;

pub struct SelfReplicaPlugin;

impl Plugin for SelfReplicaPlugin {
    fn build(&self, app: &mut App) {
        add_replica_systems(app);
        // drawn where there are gizmos to draw with
        if app.is_plugin_added::<bevy::gizmos::GizmoPlugin>()
            && !app
                .world()
                .contains_resource::<common::structs::NoRenderApp>()
        {
            app.add_systems(
                PostUpdate,
                gizmos::draw_trajectory
                    .after(gizmos::trace_ghost)
                    .run_if(running),
            );
        }
        // a debug tool, as `/noclip` is: in preview (and the editor) alone
        app.add_preview_console_command::<SelfReplicaCommand, _>(self_replica_command)
            .add_preview_console_command::<NetImpairCommand, _>(net_impair_command);
        if app
            .world()
            .get_resource::<PreviewMode>()
            .is_some_and(|preview| preview.is_preview)
        {
            app.add_debug_section(DebugSection {
                title: "Self replica",
                query: "/self_replica status",
                fields: STATUS_FIELDS,
                actions: &[],
                inputs: INPUTS,
            });
        }
    }
}

fn add_replica_systems(app: &mut App) {
    app.init_resource::<SelfReplica>()
        .init_resource::<Impairment>()
        .add_event::<PlayerTeleported>()
        .add_systems(PreUpdate, deliver_to_ghost.run_if(running))
        .add_systems(
            PostUpdate,
            (
                probe_from_ghost,
                send_to_loopback.in_set(PostUpdateSets::Broadcast),
            )
                .run_if(running),
        )
        // the ghost's pose as this frame places it
        .add_systems(
            PostUpdate,
            gizmos::trace_ghost
                .after(TransformSystem::TransformPropagate)
                .run_if(running),
        )
        .add_systems(Last, record_frame.run_if(running));
}

/// Whether a ghost runs. Only a preview starts one, so elsewhere the replica's systems never run.
fn running(replica: Res<SelfReplica>) -> bool {
    replica.run.is_some()
}

/// Marks the self replica's ghost.
#[derive(Component)]
pub(crate) struct SelfReplicaGhost;

/// What the debug panel sets of what reaches the ghost and where it is drawn, kept from one run to
/// the next. How it plays is the remote playback settings' ([`RemotePlayback`]), as for every
/// remote avatar. The default is what ships: the silence probe every remote avatar sends.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GhostSettings {
    /// The ghost asks the server model for its state when it is silent in motion.
    silence_probe: bool,
    /// What the player sends unreliable is lost on its way while Shift is held.
    shift_loss: bool,
    /// How it is lost: by the conditions' loss fields, or all of it.
    shift_loss_mode: ShiftLossMode,
    /// How far east of where it plays the ghost is drawn, metres; a running ghost moves there as
    /// it is set.
    offset_east: f32,
}

/// How what the player sends is lost while Shift is held, with `shift-loss` on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ShiftLossMode {
    /// The conditions' Loss % and burst apply only while Shift is held; the rest of the time
    /// nothing is lost.
    #[default]
    Fields,
    /// Every unreliable send is lost while Shift is held, as a full outage of the player's
    /// connection; the conditions apply as they are the rest of the time.
    Full,
}

impl ShiftLossMode {
    fn name(self) -> &'static str {
        match self {
            Self::Fields => "fields",
            Self::Full => "full",
        }
    }

    fn named(name: &str) -> Result<Self, String> {
        match name.to_ascii_lowercase().as_str() {
            "fields" => Ok(Self::Fields),
            "full" => Ok(Self::Full),
            other => Err(format!("shift-loss-mode `{other}`: use fields or full")),
        }
    }
}

/// An offset east the ghost takes, metres: within [`MAX_OFFSET_M`] either way.
fn offset_east(value: &str) -> Result<f32, String> {
    let metres: f32 = value
        .parse()
        .map_err(|_| format!("offset `{value}`: give metres east"))?;
    if !metres.is_finite() || f64::from(metres.abs()) > MAX_OFFSET_M {
        return Err(format!("offset {metres} is not within {MAX_OFFSET_M} m"));
    }
    Ok(metres)
}

impl Default for GhostSettings {
    fn default() -> Self {
        Self {
            silence_probe: true,
            shift_loss: false,
            shift_loss_mode: ShiftLossMode::default(),
            offset_east: DEFAULT_OFFSET_EAST,
        }
    }
}

impl GhostSettings {
    fn json(&self) -> Value {
        json!({
            "silenceProbe": self.silence_probe,
            "shiftLoss": self.shift_loss,
            "shiftLossMode": self.shift_loss_mode.name(),
            "offsetEast": self.offset_east,
        })
    }

    /// Sets the setting `action` names to `value`, as `/self_replica <action> <value>` does.
    fn set(&mut self, action: &str, value: &str) -> Result<(), String> {
        let flag = match action {
            "shift-loss-mode" => {
                self.shift_loss_mode = ShiftLossMode::named(value)?;
                return Ok(());
            }
            "offset" => {
                self.offset_east = offset_east(value)?;
                return Ok(());
            }
            "silence-probe" => &mut self.silence_probe,
            "shift-loss" => &mut self.shift_loss,
            other => {
                return Err(format!(
                    "action `{other}`: use start, stop, status, drain, silence-probe, \
                     shift-loss, shift-loss-mode, offset, gizmos, freeze-camera or hide-avatar; \
                     /remote_playback sets how the ghost plays, with every remote avatar"
                ))
            }
        };
        *flag = switch(action, value)?;
        Ok(())
    }
}

/// `on` or `off`, as a setting's value.
fn switch(action: &str, value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "on" | "1" => Ok(true),
        "false" | "off" | "0" => Ok(false),
        other => Err(format!("{action} `{other}`: use on or off")),
    }
}

/// What the ghost's playback and the loopback did since the start, as the debug panel counts it.
#[derive(Debug, Default)]
struct Counts {
    /// Frames the playhead jumped to its goal instead of moving toward it.
    jumps: u64,
    /// Frames the playhead went back in server time.
    steps_back: u64,
    /// The playhead of the last frame recorded.
    last_t_play: Option<f64>,
    /// Sends lost while Shift was held: Pulse inputs and scene animation packets.
    shift_lost: u64,
}

/// Whether Shift is held.
fn shift_held(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight])
}

/// The recording, kept for `drain`.
#[derive(Default)]
struct Recording {
    /// The header while it waits for `drain`, kept apart so that no dropped line takes it.
    header: Option<String>,
    waiting: VecDeque<String>,
    frames: u64,
    dropped: u64,
}

impl Recording {
    /// The recording's first line.
    fn begin(&mut self, header: String) {
        self.header = Some(header);
    }

    fn push(&mut self, line: String) {
        if self.waiting.len() >= MAX_WAITING_LINES {
            self.waiting.pop_front();
            self.dropped += 1;
        }
        self.waiting.push_back(line);
    }

    /// Up to `max_lines` of the lines waiting, oldest first: the header first, while it waits.
    fn drain(&mut self, max_lines: usize) -> String {
        let header = if max_lines > 0 {
            self.header.take()
        } else {
            None
        };
        let rest = max_lines.saturating_sub(usize::from(header.is_some()));
        let rest = self.waiting.drain(..rest.min(self.waiting.len()));
        header
            .into_iter()
            .chain(rest)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Lines waiting for `drain`, the header among them.
    fn waiting(&self) -> usize {
        self.waiting.len() + usize::from(self.header.is_some())
    }

    fn json(&self) -> Value {
        json!({
            "frames": self.frames,
            "waiting": self.waiting(),
            "dropped": self.dropped,
        })
    }
}

struct Run {
    ghost: Entity,
    loopback: Loopback,
    /// Real seconds at the start: zero on the loopback's clock and the recording's.
    start_real: f64,
    next_tick_ms: f64,
    offset_east: f32,
    seed: u64,
    anim_state: RemoteAnimState,
    io: FrameIo,
    /// The movement scene's clips by urn, named by their files, from the player's requests.
    clip_names: HashMap<String, String>,
    counts: Counts,
    /// The conditions as they took effect, the observer's stall moved to when they did.
    net: Net,
    /// The loopback runs [`Self::net`] without its losses: they wait for Shift
    /// ([`ShiftLossMode::Fields`]).
    loss_gated: bool,
    /// What a weak sender sends of this client's sends ([`Net::sender_fps`]).
    weak: WeakSender,
    /// An offset set while the ghost runs, to reach it with the next frame sent.
    pending_offset: Option<f32>,
    /// An offset sent with a teleport, taken from the first teleport that reaches the ghost.
    awaiting_offset: Option<f32>,
    /// What the trajectory's gizmos keep.
    trace: gizmos::Trace,
    /// The remote playback settings the recording holds last: the header's, or a change marked
    /// since.
    playback: RemotePlayback,
    /// This client's sender, run beside `broadcast_position` on the same frames: it builds what
    /// that sends, so the replica reads nothing from the transports.
    sender: PositionSender,
    /// What this client sent this frame, until the loopback takes it.
    outbox: Vec<SentFrame>,
}

/// What one frame this client sent put on the wire for the other players' avatars.
#[derive(Debug, Clone)]
struct SentFrame {
    /// The movement, as Pulse takes it.
    movement: rfc4::Movement,
    /// The scene-driven animation packet, as LiveKit takes it.
    scene_driven_animation: Option<rfc4::SceneDrivenAnimation>,
}

impl Run {
    fn now_ms(&self, real: &Time<Real>) -> f64 {
        (real.elapsed_secs_f64() - self.start_real) * 1000.0
    }

    /// The conditions the loopback runs under now: [`Self::net`], without its losses while they
    /// wait for Shift.
    fn applied_net(&self) -> Net {
        if self.loss_gated {
            lossless(&self.net)
        } else {
            self.net
        }
    }
}

/// `net` without its losses, on both paths.
fn lossless(net: &Net) -> Net {
    Net {
        pulse: LinkSpec {
            loss: 0.0,
            ..net.pulse
        },
        livekit: LinkSpec {
            loss: 0.0,
            ..net.livekit
        },
        ..*net
    }
}

/// A weak sender ([`Net::sender_fps`]): this client's sends go out only on the frames the weak
/// client renders, each one the newest movement sent since the one before, with the newest scene
/// animation packet among them. Without a weak sender every send goes out as it is made.
struct WeakSender {
    fps: Option<(f64, f64)>,
    frames: SenderFrames,
    held: Option<SentFrame>,
}

impl WeakSender {
    fn new(fps: Option<(f64, f64)>, seed: u64) -> Self {
        Self {
            fps,
            frames: SenderFrames::new(fps, seed),
            held: None,
        }
    }

    /// From now on, a weak sender of `fps`, or none; what it holds still goes out.
    fn set_fps(&mut self, fps: Option<(f64, f64)>, seed: u64) {
        if fps != self.fps {
            let held = self.held.take();
            *self = Self {
                held,
                ..Self::new(fps, seed)
            };
        }
    }

    /// What goes out at `now_ms` of `sent`, the sends this client made this frame.
    fn pass(&mut self, now_ms: f64, sent: Vec<SentFrame>) -> Vec<SentFrame> {
        if self.fps.is_none() {
            return self.held.take().into_iter().chain(sent).collect();
        }
        for frame in sent {
            let earlier = self
                .held
                .take()
                .and_then(|held| held.scene_driven_animation);
            self.held = Some(SentFrame {
                movement: frame.movement,
                scene_driven_animation: frame.scene_driven_animation.or(earlier),
            });
        }
        if self.frames.frame(now_ms) {
            self.held.take().into_iter().collect()
        } else {
            Vec::new()
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct SelfReplica {
    run: Option<Run>,
    /// The running recording, or the last one, until the next start.
    recording: Recording,
    settings: GhostSettings,
    view: view::View,
}

/// How a run starts.
#[derive(Clone)]
struct StartOptions {
    offset_east: f32,
    seed: u64,
}

/// Hold the camera where it is (`freeze-camera`), hide the player's avatar (`hide-avatar`) or draw
/// the ghost's trajectory (`gizmos`), or stop.
fn set_view(
    commands: &mut Commands,
    replica: &mut SelfReplica,
    camera: Option<(Entity, &GlobalTransform, &Projection)>,
    player: Option<Entity>,
    action: &str,
    value: Option<&str>,
) -> Result<Value, String> {
    let value =
        value.ok_or_else(|| format!("{action}: give its value, /self_replica {action} on"))?;
    let on = switch(action, value)?;
    let SelfReplica { view, run, .. } = replica;
    match action {
        "freeze-camera" => view::freeze_camera(commands, view, camera, on)?,
        "gizmos" => {
            view.gizmos = on;
            // a trace from before is no longer the ghost's last second
            if let Some(run) = run {
                run.trace.clear();
            }
        }
        _ => view::hide_avatar(commands, view, player, on)?,
    }
    Ok(view.json())
}

/// The recording's first line, or a part's: the run, the conditions and the remote playback
/// settings as they stand.
fn header_json(
    seed: u64,
    offset_east: f32,
    settings: &GhostSettings,
    impairment: &Impairment,
    playback: &RemotePlayback,
) -> Value {
    json!({
        "type": "header",
        "format": record::FORMAT,
        "clock": "real seconds since the start",
        "tickMs": TICK_SECS * 1000.0,
        "seed": seed,
        "offsetEast": offset_east,
        "tuning": settings.json(),
        "playback": playback.json(),
        "net": impairment_json(impairment),
    })
}

/// Spawn the ghost where the player stands and start the loopback and the recording.
#[allow(clippy::too_many_arguments)]
fn start(
    commands: &mut Commands,
    replica: &mut SelfReplica,
    player: (&GlobalTransform, &AvatarShape),
    impairment: &Impairment,
    playback: &RemotePlayback,
    real: &Time<Real>,
    wallet: Option<Address>,
    options: StartOptions,
) -> Result<Value, String> {
    if replica.run.is_some() {
        return Err(refusal(
            "the self replica is running: /self_replica stop first",
            Some(json!({ "holder": HOLDER })),
        ));
    }
    let mut recording = Recording::default();
    replica.settings.offset_east = options.offset_east;
    let settings = replica.settings;
    let (transform, shape) = player;
    let (_, rotation, translation) = transform.to_scale_rotation_translation();
    let mut shape = shape.clone();
    // no nametag: the ghost is nobody else
    shape.0.name = None;
    let ghost = commands
        .spawn((
            Name::new("self replica"),
            SelfReplicaGhost,
            ForeignAvatar,
            Transform::from_translation(translation + Vec3::X * options.offset_east)
                .with_rotation(rotation),
            Visibility::default(),
            Propagate(RenderLayers::default()),
            HeadSync::default(),
            PointAtSync::default(),
            shape.clone(),
            AvatarSelection {
                scene: None,
                shape,
                automatic_delete: false,
                disable_dither: false,
            },
        ))
        .id();

    let start_real = real.elapsed_secs_f64();
    let clock = real.first_update().unwrap_or(real.startup())
        + Duration::from_secs_f64(start_real.max(0.0));
    let wallet = wallet.unwrap_or(Address::ZERO);
    let header = header_json(
        options.seed,
        options.offset_east,
        &settings,
        impairment,
        playback,
    );
    recording.begin(header.to_string());
    let reply = json!({
        "started": true,
        "ghost": format!("{ghost:?}"),
        "net": impairment_json(impairment),
        "seed": options.seed,
        "offsetEast": options.offset_east,
        "tuning": settings.json(),
        "playback": playback.json(),
    });
    replica.recording = recording;
    let net = from_now(&impairment.net, 0.0);
    replica.run = Some(Run {
        ghost,
        loopback: Loopback::new(&net, options.seed, wallet, clock),
        start_real,
        // the server's first tick comes a tick after the start
        next_tick_ms: TICK_SECS * 1000.0,
        offset_east: options.offset_east,
        seed: options.seed,
        anim_state: RemoteAnimState::default(),
        io: FrameIo::default(),
        clip_names: HashMap::default(),
        counts: Counts::default(),
        net,
        loss_gated: false,
        weak: WeakSender::new(net.sender_fps, options.seed),
        pending_offset: None,
        awaiting_offset: None,
        trace: gizmos::Trace::default(),
        playback: *playback,
        sender: PositionSender::default(),
        outbox: Vec::new(),
    });
    Ok(reply)
}

/// Set one of the ghost's settings, as `/self_replica <action> <value>` does: a running ghost
/// takes it from the next frame on, and the change is marked in the recording. A running ghost
/// moves to a new offset as a teleport of the player to where it stands, sent with the next frame
/// ([`send_to_loopback`]): the states from that teleport on are drawn at the new offset, and the
/// ghost cuts there when its playhead reaches it.
fn tune(
    replica: &mut SelfReplica,
    action: &str,
    value: Option<&str>,
    real: &Time<Real>,
) -> Result<Value, String> {
    let value =
        value.ok_or_else(|| format!("{action}: give its value, /self_replica {action} on"))?;
    replica.settings.set(action, value)?;
    let SelfReplica {
        run,
        recording,
        settings,
        ..
    } = replica;
    if let Some(run) = run {
        if action == "offset" {
            run.pending_offset = Some(settings.offset_east);
        }
        recording.push(
            json!({
                "type": "tuning",
                "t": run.now_ms(real) / 1000.0,
                "tuning": settings.json(),
            })
            .to_string(),
        );
    }
    Ok(settings.json())
}

/// Let the view go ([`view::release`]), with `player` the player's entity, despawn the ghost and
/// end the recording with its footer. What is left of it stays for `drain` until the next start.
fn stop(
    commands: &mut Commands,
    replica: &mut SelfReplica,
    player: Option<Entity>,
) -> Option<Value> {
    view::release(commands, &mut replica.view, player);
    let run = replica.run.take()?;
    commands.entity(run.ghost).try_despawn();
    let links = record::links_json(&run.loopback.stats());
    let recording = &mut replica.recording;
    let footer = json!({
        "type": "footer",
        "frames": recording.frames,
        "dropped": recording.dropped,
        "links": links,
    });
    recording.push(footer.to_string());
    Some(json!({
        "stopped": true,
        "recording": recording.json(),
        "links": links,
    }))
}

/// Show a ghost of the player drawn on it, played from what this client sends other players
/// through the network conditions `/net_impair` sets and the receive path of remote avatars, and
/// record both frame by frame on one clock. `start` replies once the ghost is spawned, and is
/// refused while it runs; `drain` replies the oldest of the recording's lines not yet drained
/// (JSON Lines, the header first), at most `--max-lines` of them: drain until the reply is empty;
/// `status` replies JSON; `stop` removes the ghost, ends the recording with its footer and turns
/// `freeze-camera`, `hide-avatar` and `gizmos` off. The ghost plays as every remote avatar does,
/// by the settings `/remote_playback` sets. The other actions set, with their value, what reaches
/// the ghost and where it is drawn, the ghost alone, for this run and the next: `silence-probe`
/// (off: no resync request when silent in motion), `shift-loss` (on: the player's unreliable sends
/// are lost while Shift is held), `shift-loss-mode` (`fields`: the conditions' Loss % and burst
/// apply only while Shift is held, the default; `full`: every unreliable send is lost while it is
/// held) and `offset` (metres east of where it plays the ghost is drawn, 0 included; a running
/// ghost moves there). Each replies the settings. `freeze-camera` holds the camera where it is,
/// over any scene's camera, `hide-avatar` stops drawing the player's avatar and `gizmos` draws the
/// ghost's trajectory (`on` or `off`); none changes input or movement. In preview (and the editor)
/// only
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/self_replica")]
struct SelfReplicaCommand {
    /// `start`, `stop`, `status`, `drain`, or a setting
    action: String,
    /// The setting's value: `on` or `off`, a delay mode, milliseconds, seconds, metres
    #[arg(allow_negative_numbers = true)]
    value: Option<String>,
    /// start: metres east of where it plays the ghost is drawn (0 by default, where it plays)
    #[arg(long, allow_hyphen_values = true)]
    offset: Option<f32>,
    /// start: the seed of the network model's draws (1 by default)
    #[arg(long)]
    seed: Option<u64>,
    /// drain: the most lines one reply carries (500 by default, 5000 at most)
    #[arg(long)]
    max_lines: Option<usize>,
}

#[allow(clippy::too_many_arguments)]
fn self_replica_command(
    mut input: ConsoleCommand<SelfReplicaCommand>,
    mut commands: Commands,
    mut replica: ResMut<SelfReplica>,
    impairment: Res<Impairment>,
    playback: Res<RemotePlayback>,
    player: Query<(&GlobalTransform, Option<&AvatarShape>), With<PrimaryUser>>,
    ghosts: Query<(&GlobalTransform, Option<&RemoteTimeline>), With<SelfReplicaGhost>>,
    real: Res<Time<Real>>,
    wallet: Res<Wallet>,
    keys: Res<ButtonInput<KeyCode>>,
    cameras: Query<(Entity, &GlobalTransform, &Projection), With<PrimaryCamera>>,
    players: Query<Entity, With<PrimaryUser>>,
) {
    let Some(Ok(command)) = input.take() else {
        return;
    };
    match command.action.as_str() {
        "start" => {
            let options = (|| {
                let offset_east = command.offset.unwrap_or(replica.settings.offset_east);
                if !offset_east.is_finite() || f64::from(offset_east.abs()) > MAX_OFFSET_M {
                    return Err(format!(
                        "--offset {offset_east} is not within {MAX_OFFSET_M} m"
                    ));
                }
                Ok(StartOptions {
                    offset_east,
                    seed: command.seed.unwrap_or(1),
                })
            })();
            let result = options.and_then(|options| {
                let Ok((transform, Some(shape))) = player.single() else {
                    return Err("the player has no avatar yet".to_owned());
                };
                start(
                    &mut commands,
                    &mut replica,
                    (transform, shape),
                    &impairment,
                    &playback,
                    &real,
                    wallet.address(),
                    options,
                )
            });
            match result {
                Ok(reply) => input.reply_ok(reply.to_string()),
                Err(e) => input.reply_failed(e),
            }
        }
        "stop" => match stop(&mut commands, &mut replica, players.single().ok()) {
            Some(reply) => input.reply_ok(reply.to_string()),
            None => input.reply_ok(json!({"stopped": false}).to_string()),
        },
        action @ ("freeze-camera" | "hide-avatar" | "gizmos") => {
            match set_view(
                &mut commands,
                &mut replica,
                cameras.single().ok(),
                players.single().ok(),
                action,
                command.value.as_deref(),
            ) {
                Ok(reply) => input.reply_ok(reply.to_string()),
                Err(e) => input.reply_failed(e),
            }
        }
        "status" => {
            let shift = shift_held(&keys);
            input.reply_ok(status(&replica, &impairment, &playback, &ghosts, shift).to_string())
        }
        "drain" => match command.max_lines.unwrap_or(DEFAULT_DRAIN_LINES) {
            0 => input.reply_failed("--max-lines 0 drains nothing: give at least 1"),
            n if n > MAX_DRAIN_LINES => input.reply_failed(format!(
                "--max-lines {n} is more than {MAX_DRAIN_LINES}: drain in several replies"
            )),
            n => input.reply_ok(replica.recording.drain(n)),
        },
        action => match tune(&mut replica, action, command.value.as_deref(), &real) {
            Ok(reply) => input.reply_ok(reply.to_string()),
            Err(e) => input.reply_failed(e),
        },
    }
}

fn status(
    replica: &SelfReplica,
    impairment: &Impairment,
    playback: &RemotePlayback,
    ghosts: &Query<(&GlobalTransform, Option<&RemoteTimeline>), With<SelfReplicaGhost>>,
    shift_held: bool,
) -> Value {
    const STOPPED: &str = "The self replica is not running";
    let mut report = json!({
        "running": replica.run.is_some(),
        "net": impairment_json(impairment),
        "recording": replica.recording.json(),
        "view": replica.view.json(),
        "tuning": replica.settings.json(),
        "playback": playback.json(),
        "shiftLoss": { "held": shift_held },
        "unavailable": {
            "ghost": STOPPED,
            "links": STOPPED,
            "counts": STOPPED,
            "shiftLoss.lost": STOPPED,
        },
    });
    let Some(run) = &replica.run else {
        return report;
    };
    let ghost = ghosts.get(run.ghost).ok();
    let timeline = ghost.and_then(|(_, timeline)| timeline);
    let probe = timeline.map(RemoteTimeline::probe);
    let view = timeline.map(RemoteTimeline::view);
    let past = view.and_then(|view| view.past);
    let next = view.and_then(|view| view.next);
    let point =
        |point: Option<Point>| point.map(|point| record::point_json(&point, run.offset_east));
    report["seed"] = json!(run.seed);
    report["offsetEast"] = json!(run.offset_east);
    report["ghost"] = json!({
        "entity": format!("{:?}", run.ghost),
        "placed": probe.is_some(),
        "position": ghost.map(|(transform, _)| transform.translation().to_array()),
        "play": probe
            .as_ref()
            .map(|probe| record::playback_json(probe, t_sent(&run.loopback, probe))),
        "past": point(past),
        "next": point(next),
    });
    report["counts"] = json!({
        "snaps": view.map(|view| view.snaps),
        "jumps": run.counts.jumps,
        "stepsBack": run.counts.steps_back,
        "probes": run.loopback.probes_sent(),
    });
    report["shiftLoss"]["lost"] = json!(run.counts.shift_lost);
    report["links"] = record::links_json(&run.loopback.stats());
    const NOTHING_YET: &str = "No state has reached the ghost yet";
    report["unavailable"] = json!({
        "ghost.play": NOTHING_YET,
        "ghost.past": NOTHING_YET,
        "ghost.next": if probe.is_some() {
            "The playhead is past the newest state"
        } else {
            NOTHING_YET
        },
        "counts.snaps": NOTHING_YET,
    });
    for (side, point) in [("past", past), ("next", next)] {
        if point.is_some() {
            report["unavailable"][format!("ghost.{side}.vel")] =
                json!("The far tier sends no velocity");
            report["unavailable"][format!("ghost.{side}.kind")] =
                json!("The far tier sends no gait");
        }
    }
    report
}

/// Set the conditions of the self replica's network, and only those: this client's own
/// connections are left as they are. A profile names the replication rig's conditions, and the
/// options change any of their parameters, on both paths or the one `--path` names; a running
/// replica takes them from its next send on. Without arguments, replies the current ones
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/net_impair")]
struct NetImpairCommand {
    /// `clean`, `n0` to `n6` (`n5-livekit-late`, `n5-pulse-late`), their non-reordering twins
    /// (`n1-nr`, `n2-nr`, `n4-nr`, `n5-livekit-late-nr`, `n5-pulse-late-nr`, `n6-nr`), `custom`
    /// (clean, with the non-reordering jitter) or `current` (the conditions now, the options
    /// changing only what they name)
    profile: Option<String>,
    /// One-way delay of each hop, milliseconds
    #[arg(long)]
    delay: Option<f64>,
    /// How far the delay varies, milliseconds: the bound either way (`uniform`) or the standard
    /// deviation (`nr`, at most a third of the delay)
    #[arg(long)]
    jitter: Option<f64>,
    /// `uniform` (independent draws that can reorder) or `nr` (RFC 8868's non-reordering jitter:
    /// a late send holds back the ones behind it)
    #[arg(long)]
    jitter_shape: Option<String>,
    /// The share of sends delayed further by an exponential tail
    #[arg(long)]
    tail: Option<f64>,
    /// `--tail` as a percentage
    #[arg(long, conflicts_with = "tail")]
    tail_pct: Option<f64>,
    /// The tail's mean, milliseconds (100 by default)
    #[arg(long)]
    tail_mean: Option<f64>,
    /// The longest tail delay, milliseconds (1000 by default)
    #[arg(long)]
    tail_max: Option<f64>,
    /// The share of unreliable sends lost (reliable ones are sent again)
    #[arg(long)]
    loss: Option<f64>,
    /// `--loss` as a percentage
    #[arg(long, conflicts_with = "loss")]
    loss_pct: Option<f64>,
    /// The mean number of sends a loss lasts
    #[arg(long)]
    burst: Option<f64>,
    /// The share of sends held back so that later ones overtake them
    #[arg(long)]
    reorder: Option<f64>,
    /// `--reorder` as a percentage
    #[arg(long, conflicts_with = "reorder")]
    reorder_pct: Option<f64>,
    /// How long a reordered send is held back, milliseconds
    #[arg(long)]
    reorder_ms: Option<f64>,
    /// The path the options change: `both` (the default), `pulse` or `livekit`
    #[arg(long)]
    path: Option<String>,
}

fn net_impair_command(
    mut input: ConsoleCommand<NetImpairCommand>,
    mut impairment: ResMut<Impairment>,
    mut replica: ResMut<SelfReplica>,
    real: Res<Time<Real>>,
) {
    let Some(Ok(command)) = input.take() else {
        return;
    };
    let changes = net_changes(&command);
    let Some(profile) = command.profile.as_deref() else {
        if changes == Changes::default() {
            input.reply_ok(impairment_json(&impairment).to_string());
        } else {
            input.reply_failed("name the profile to change: /net_impair current --delay 50");
        }
        return;
    };
    match net_conditions(profile, &changes, &impairment) {
        Ok(new) => {
            *impairment = new;
            change_net(&mut replica, &impairment, &real);
            input.reply_ok(impairment_json(&impairment).to_string());
        }
        Err(e) => input.reply_failed(e),
    }
}

/// The changes `/net_impair` names, its percentages as shares.
fn net_changes(command: &NetImpairCommand) -> Changes {
    let percent = |share: Option<f64>| share.map(|percent| percent / 100.0);
    Changes {
        delay_ms: command.delay,
        jitter_ms: command.jitter,
        jitter_shape: command.jitter_shape.clone(),
        tail: command.tail.or(percent(command.tail_pct)),
        tail_mean_ms: command.tail_mean,
        tail_max_ms: command.tail_max,
        loss: command.loss.or(percent(command.loss_pct)),
        burst: command.burst,
        reorder: command.reorder.or(percent(command.reorder_pct)),
        reorder_ms: command.reorder_ms,
        path: command.path.clone(),
    }
}

/// The conditions `/net_impair <profile>` with `changes` sets: those `profile` names, or for
/// `current` those of `current`, with the changes made and named in the label.
fn net_conditions(
    profile: &str,
    changes: &Changes,
    current: &Impairment,
) -> Result<Impairment, String> {
    let mut new = if profile.eq_ignore_ascii_case("current") {
        impair::changed(current, changes)?
    } else {
        impair::impairment(profile, changes)?
    };
    new.label = label(&new.label, changes);
    Ok(new)
}

/// Run a running replica's loopback under `impairment` from now on, an observer stall starting
/// as long after now as the conditions name (without their losses while they wait for Shift), and
/// mark the change in the recording.
fn change_net(replica: &mut SelfReplica, impairment: &Impairment, real: &Time<Real>) {
    let SelfReplica { run, recording, .. } = replica;
    let Some(run) = run else {
        return;
    };
    let now_ms = run.now_ms(real);
    run.net = from_now(&impairment.net, now_ms);
    let net = run.applied_net();
    run.loopback.set_net(&net);
    run.weak.set_fps(run.net.sender_fps, run.seed);
    recording.push(
        json!({
            "type": "net",
            "t": now_ms / 1000.0,
            "net": impairment_json(impairment),
        })
        .to_string(),
    );
}

/// `base`, a profile and the options that changed it as `/net_impair` takes them, with the options
/// of `changes` too: each option once, at its last value.
fn label(base: &str, changes: &Changes) -> String {
    let mut parts = base.split(" --");
    let mut label = parts.next().unwrap_or_default().to_owned();
    let mut options: Vec<(String, String)> = parts
        .filter_map(|option| {
            let (name, value) = option.split_once(' ')?;
            Some((name.to_owned(), value.to_owned()))
        })
        .collect();
    let number = |value: Option<f64>| value.map(|value| value.to_string());
    let given = [
        ("delay", number(changes.delay_ms)),
        ("jitter", number(changes.jitter_ms)),
        ("tail", number(changes.tail)),
        ("tail-mean", number(changes.tail_mean_ms)),
        ("tail-max", number(changes.tail_max_ms)),
        ("loss", number(changes.loss)),
        ("burst", number(changes.burst)),
        ("reorder", number(changes.reorder)),
        ("reorder-ms", number(changes.reorder_ms)),
        ("jitter-shape", changes.jitter_shape.clone()),
        ("path", changes.path.clone()),
    ];
    for (name, value) in given {
        let Some(value) = value else { continue };
        match options.iter_mut().find(|(known, _)| known == name) {
            Some(option) => option.1 = value,
            None => options.push((name.to_owned(), value)),
        }
    }
    for (name, value) in options {
        label.push_str(&format!(" --{name} {value}"));
    }
    label
}

/// A state that came back, drawn `offset_east` metres east of where it plays: its position and
/// what it points at.
fn offset_movement(movement: &rfc4::Movement, offset_east: f32) -> rfc4::Movement {
    let mut movement = movement.clone();
    movement.position_x += offset_east;
    movement.point_at_x += offset_east;
    movement
}

/// The ghost's position event for a state that came back: the receive path's own, timed on the
/// ghost's own clock, apart from the Pulse connection's.
fn ghost_position_event(
    movement: &rfc4::Movement,
    ghost: Entity,
    timestamp: f64,
    teleport: bool,
    receipt: PulseReceipt,
) -> PlayerPositionEvent {
    let receipt = PulseReceipt {
        clock_epoch: SENDER_CLOCK_EPOCH,
        ..receipt
    };
    position_event(movement, ghost, timestamp, teleport, Some(receipt))
}

/// The sender a scene animation packet came from, as LiveKit hands a packet with its sender's
/// identity: the address it names as its origin, the wallet this client had when it sent it. A
/// packet that names none, or none that parses, comes from nobody it could name, and the receive
/// path drops it as it drops such a packet from another player.
fn anim_sender(anim: &rfc4::SceneDrivenAnimation) -> Address {
    anim.origin_address
        .as_deref()
        .and_then(|origin| origin.parse().ok())
        .unwrap_or(Address::ZERO)
}

/// The teleport the client sends the Pulse server when its player is moved at once to `position`
/// (engine space), as `send_teleport_at` builds it; `None` off the Pulse grid.
fn teleport_request(position: Vec3) -> Option<pulse::TeleportRequest> {
    let dcl = Vec3::from_array(DclTranslation::from_bevy_translation(position).0);
    let (parcel_index, local) = PulseParcelGrid::default().encode_to_parcel(dcl)?;
    Some(pulse::TeleportRequest {
        parcel_index,
        position_x: pulse::TeleportRequest::position_x_quantized(local.x),
        position_y: pulse::TeleportRequest::position_y_quantized(local.y),
        position_z: pulse::TeleportRequest::position_z_quantized(local.z),
        realm: String::new(),
    })
}

/// When the player sent the state the ghost's playhead plays, seconds on the recording's clock.
fn t_sent(loopback: &Loopback, probe: &crate::foreign_dynamics::PlaybackProbe) -> Option<f64> {
    loopback
        .sent_ms_at(probe.t_play?)
        .map(|sent_ms| sent_ms / 1000.0)
}

/// Run the server model's ticks due, and hand the ghost what reached it by now as the transports
/// hand a remote player's: its head and pointing from every movement, as comms inserts a remote
/// player's, and its movements and animations to the playback.
fn deliver_to_ghost(
    mut commands: Commands,
    mut replica: ResMut<SelfReplica>,
    real: Res<Time<Real>>,
    time: Res<Time>,
    mut positions: EventWriter<PlayerPositionEvent>,
    mut anims: EventWriter<PlayerSceneAnimEvent>,
) {
    let Some(run) = replica.run.as_mut() else {
        return;
    };
    let now_ms = run.now_ms(&real);
    while run.next_tick_ms <= now_ms {
        run.loopback.tick(run.next_tick_ms);
        run.next_tick_ms += TICK_SECS * 1000.0;
    }
    let now = time.elapsed_secs_f64();
    for (_, arrival) in run.loopback.deliver(now_ms) {
        match arrival {
            Arrival::Movement {
                movement,
                timestamp,
                teleport,
                receipt,
            } => {
                run.io.movements += 1;
                run.io.teleports += u32::from(teleport);
                if teleport {
                    if let Some(offset_east) = run.awaiting_offset.take() {
                        run.offset_east = offset_east;
                        run.trace.clear();
                    }
                }
                let movement = offset_movement(&movement, run.offset_east);
                commands
                    .entity(run.ghost)
                    .try_insert(movement_sync(&movement));
                positions.write(ghost_position_event(
                    &movement, run.ghost, timestamp, teleport, receipt,
                ));
            }
            Arrival::SceneAnim(anim) => {
                run.io.anims += 1;
                let sender = anim_sender(&anim);
                if let Some(event) =
                    scene_anim_event(&mut run.anim_state, run.ghost, sender, anim, now)
                {
                    anims.write(event);
                }
            }
        }
    }
}

/// Ask the server model for the subject's state when the ghost is silent in motion, as the
/// playback asks Pulse for a remote player's (`foreign_dynamics::silence_probe`), unless the
/// probe is off.
fn probe_from_ghost(
    mut replica: ResMut<SelfReplica>,
    timelines: Query<&RemoteTimeline>,
    real: Res<Time<Real>>,
) {
    if !replica.settings.silence_probe {
        return;
    }
    let Some(run) = replica.run.as_mut() else {
        return;
    };
    let silent = timelines
        .get(run.ghost)
        .ok()
        .and_then(|timeline| timeline.silent_after_motion(real.elapsed_secs_f64()));
    if let Some(seq) = silent {
        let now_ms = run.now_ms(&real);
        run.loopback.probe(now_ms, seq);
    }
}

/// The player as `broadcast_position` reads it for its frame.
type SendingPlayer<'w, 's> = Query<
    'w,
    's,
    (
        &'static GlobalTransform,
        &'static AvatarDynamicState,
        Option<&'static SceneDrivenAnim>,
        Option<&'static HeadSync>,
        Option<&'static PointAtSync>,
        Option<&'static LocomotionSpeeds>,
    ),
    With<PrimaryUser>,
>;

/// Put what this client sent this frame into the loopback, as the Pulse and LiveKit transports
/// take it: the teleport its player made, marked in the recording, then the frame the run's own
/// sender built from this frame's pose as `broadcast_position` builds it, only when a weak
/// sender's frames send it ([`WeakSender`]). With `shift-loss` on, while Shift is held, the frames
/// are lost on the player's own hop ([`ShiftLossMode::Full`]; the teleport, reliable, is not), or
/// the conditions' losses apply only then ([`ShiftLossMode::Fields`]): what reaches other players
/// from a client whose sends are lost while its player runs. An offset set since the last frame
/// goes as a teleport of the player to where it stands, which the ghost takes the new offset
/// from.
#[allow(clippy::too_many_arguments)]
fn send_to_loopback(
    mut replica: ResMut<SelfReplica>,
    real: Res<Time<Real>>,
    time: Res<Time>,
    wallet: Res<Wallet>,
    mut teleports: EventReader<PlayerTeleported>,
    keys: Res<ButtonInput<KeyCode>>,
    player: SendingPlayer,
    carry: Option<Res<GroundCarry>>,
) {
    // the latest teleport of the frame, as the client coalesces them
    let teleport = teleports.read().last().map(|teleport| teleport.position);
    let SelfReplica {
        run,
        recording,
        settings,
        ..
    } = &mut *replica;
    let Some(run) = run.as_mut() else {
        return;
    };
    let player = player.single().ok();
    if let Some((transform, dynamics, scene_anim, head_sync, point_at, speeds)) = player {
        let (_, rotation, translation) = transform.to_scale_rotation_translation();
        let frame = PlayerFrame {
            time: time.elapsed_secs_f64(),
            translation,
            rotation,
            dynamics,
            scene_anim: scene_anim.and_then(|anim| anim.active.as_ref()),
            head_sync: head_sync.copied().unwrap_or_default(),
            point_at: point_at.copied().unwrap_or_default(),
            speeds: speeds.copied().unwrap_or_default(),
            ground_carry: carry.map_or(Vec3::ZERO, |carry| carry.velocity),
        };
        if let Some(Outgoing {
            movement,
            scene_driven_animation,
            ..
        }) = run.sender.frame(frame, || wallet.address())
        {
            run.outbox.push(SentFrame {
                movement,
                scene_driven_animation,
            });
        }
    }
    let held = shift_held(&keys);
    let lost = settings.shift_loss && settings.shift_loss_mode == ShiftLossMode::Full && held;
    let gated = settings.shift_loss && settings.shift_loss_mode == ShiftLossMode::Fields && !held;
    if gated != run.loss_gated {
        run.loss_gated = gated;
        let net = run.applied_net();
        run.loopback.set_net(&net);
    }
    let now_ms = run.now_ms(&real);
    if let Some(offset_east) = run.pending_offset.take() {
        if teleport.and_then(teleport_request).is_some() {
            // the player's own teleport this frame carries it
            run.awaiting_offset = Some(offset_east);
        } else if let Some(request) =
            player.and_then(|(transform, ..)| teleport_request(transform.translation()))
        {
            // a teleport of the player to where it stands
            run.loopback.teleport(now_ms, request);
            run.awaiting_offset = Some(offset_east);
        } else {
            // off the Pulse grid nothing goes: from the next state on
            run.offset_east = offset_east;
            run.trace.clear();
        }
    }
    if let Some(position) = teleport {
        let request = teleport_request(position);
        recording.push(
            json!({
                "type": "teleport",
                "t": now_ms / 1000.0,
                "pos": position.to_array(),
                "sent": request.is_some(),
            })
            .to_string(),
        );
        if let Some(request) = request {
            run.loopback.teleport(now_ms, request);
        }
    }
    let sent = std::mem::take(&mut run.outbox);
    for frame in run.weak.pass(now_ms, sent) {
        run.io.sent += 1;
        run.io.sent_anims += u32::from(frame.scene_driven_animation.is_some());
        let state = from_movement(&frame.movement, &PulseParcelGrid::default());
        if lost {
            let anim = frame.scene_driven_animation.is_some();
            run.counts.shift_lost += u64::from(state.is_some()) + u64::from(anim);
            run.loopback.lose(now_ms, state.is_some(), anim);
        } else {
            run.loopback
                .send(now_ms, state, frame.scene_driven_animation);
        }
    }
}

fn move_kind_name(kind: MoveKind) -> &'static str {
    match kind {
        MoveKind::Idle => "idle",
        MoveKind::Walk => "walk",
        MoveKind::Jog => "jog",
        MoveKind::Run => "run",
        MoveKind::Jump => "jump",
        MoveKind::DoubleJump => "double_jump",
        MoveKind::Falling => "falling",
        MoveKind::LongFalling => "long_falling",
        MoveKind::Glide => "glide",
        MoveKind::Emote => "emote",
    }
}

fn clip_name(urn: &str, names: &HashMap<String, String>) -> String {
    names.get(urn).cloned().unwrap_or_else(|| urn.to_owned())
}

fn selection(emote: &ActiveEmote, names: &HashMap<String, String>) -> Option<Selection> {
    let urn = emote.urn.as_str();
    (!urn.is_empty()).then(|| Selection {
        clip: clip_name(urn, names),
        source: match emote.source() {
            ActiveEmoteSource::SceneMovementAnim => "scene",
            ActiveEmoteSource::VelocitySelected => "velocity",
            ActiveEmoteSource::TriggeredEmote => "emote",
        },
        transition: emote.transition_seconds(),
    })
}

type Animators<'w, 's> = Query<
    'w,
    's,
    (
        &'static AnimationPlayer,
        &'static Clips,
        Option<&'static AnimationGraphHandle>,
    ),
>;

/// The full-body clips an avatar's animation player plays, `None` before it has one.
fn playing_clips(
    anim_player: Option<&AvatarAnimPlayer>,
    animators: &Animators,
    graphs: &Assets<AnimationGraph>,
    clips: &Assets<AnimationClip>,
    names: &HashMap<String, String>,
) -> Option<Vec<PlayingClip>> {
    let (animator, named, graph) = animators.get(anim_player?.0).ok()?;
    let graph = graph.and_then(|graph| graphs.get(graph));
    Some(
        animator
            .playing_animations()
            .filter_map(|(ix, active)| {
                let (urn, _) = named.named.iter().find(|(_, (node, _))| node == ix)?;
                let duration = graph
                    .and_then(|graph| graph.get(*ix))
                    .and_then(|node| match &node.node_type {
                        AnimationNodeType::Clip(clip) => clips.get(clip),
                        _ => None,
                    })
                    .map_or(0.0, AnimationClip::duration);
                Some(PlayingClip {
                    clip: clip_name(urn, names),
                    weight: active.weight(),
                    seek: active.seek_time(),
                    duration,
                    speed: if active.is_paused() {
                        0.0
                    } else {
                        active.speed()
                    },
                })
            })
            .collect(),
    )
}

/// Record the player and the ghost as this frame draws them.
#[allow(clippy::too_many_arguments)]
fn record_frame(
    mut replica: ResMut<SelfReplica>,
    real: Res<Time<Real>>,
    playback: Res<RemotePlayback>,
    player: Query<
        (
            &GlobalTransform,
            &AvatarDynamicState,
            Option<&ActiveEmote>,
            Option<&AvatarAnimPlayer>,
            Option<&SceneDrivenAnim>,
        ),
        With<PrimaryUser>,
    >,
    ghosts: Query<
        (
            &GlobalTransform,
            &AvatarDynamicState,
            Option<&ActiveEmote>,
            Option<&AvatarAnimPlayer>,
            &RemoteTimeline,
        ),
        With<SelfReplicaGhost>,
    >,
    animators: Animators,
    graphs: Res<Assets<AnimationGraph>>,
    clips: Res<Assets<AnimationClip>>,
) {
    let SelfReplica { run, recording, .. } = &mut *replica;
    let Some(run) = run.as_mut() else {
        return;
    };
    if *playback != run.playback {
        run.playback = *playback;
        recording.push(
            json!({
                "type": "playback",
                "t": run.now_ms(&real) / 1000.0,
                "playback": playback.json(),
            })
            .to_string(),
        );
    }
    let Ok((transform, dynamics, emote, anim_player, scene_anim)) = player.single() else {
        return;
    };
    if let Some(request) = scene_anim
        .and_then(|anim| anim.active.as_ref())
        .filter(|request| !request.src.is_empty())
    {
        if !run.clip_names.contains_key(&request.urn) {
            run.clip_names
                .insert(request.urn.clone(), record::src_stem(&request.src));
        }
    }
    let names = &run.clip_names;
    let side = |transform: &GlobalTransform,
                dynamics: &AvatarDynamicState,
                emote: Option<&ActiveEmote>,
                anim_player: Option<&AvatarAnimPlayer>,
                offset: Vec3| Side {
        pos: transform.translation() - offset,
        yaw: transform.rotation().to_euler(EulerRot::YXZ).0.to_degrees(),
        vel: dynamics.velocity,
        kind: move_kind_name(dynamics.move_kind),
        grounded: landed(dynamics.ground_height),
        jump: dynamics.jump_time > 0.0,
        selection: emote.and_then(|emote| selection(emote, names)),
        clips: playing_clips(anim_player, &animators, &graphs, &clips, names),
    };
    let player_side = side(transform, dynamics, emote, anim_player, Vec3::ZERO);
    let ghost =
        ghosts
            .get(run.ghost)
            .ok()
            .map(|(transform, dynamics, emote, anim_player, timeline)| {
                (
                    side(
                        transform,
                        dynamics,
                        emote,
                        anim_player,
                        Vec3::X * run.offset_east,
                    ),
                    timeline.probe(),
                )
            });
    if let Some((_, probe)) = &ghost {
        let counts = &mut run.counts;
        counts.jumps += u64::from(probe.hard_reset);
        if let Some(t_play) = probe.t_play {
            counts.steps_back += u64::from(counts.last_t_play.is_some_and(|last| t_play < last));
            counts.last_t_play = Some(t_play);
        }
    }
    let line = record::frame_line(
        recording.frames,
        run.now_ms(&real) / 1000.0,
        real.delta_secs_f64(),
        &player_side,
        ghost
            .as_ref()
            .map(|(side, probe)| (side, probe, t_sent(&run.loopback, probe))),
        &run.io,
    );
    recording.push(line);
    recording.frames += 1;
    run.io = FrameIo::default();
}

#[cfg(test)]
mod tests {
    use bevy::{ecs::system::RunSystemOnce, time::TimeUpdateStrategy, transform::TransformPlugin};
    use common::structs::{CameraHold, CameraOverride, HidePlayerAvatar, PlayerAddress};
    use comms::global_crdt::ForeignPlayer;

    use bevy::ecs::event::{EventCursor, Events};
    use clap::Parser as _;
    use comms::pulse::plugin::SilenceProbe;

    use super::*;
    use crate::{
        foreign_dynamics::{add_playback_systems, PlaybackProbe},
        link_sim::{LinkSpec, Net},
    };

    /// 60 frames a second.
    const FRAME: Duration = Duration::from_micros(16_667);
    /// How fast the player walks east, metres per second.
    const SPEED: f32 = 2.0;

    /// The scene animation events handed on, in order: whose, and the animation.
    #[derive(Resource, Default)]
    struct HandedAnims(Vec<(Entity, Option<String>)>);

    /// The remote avatar playback with the self replica, and a player standing at the origin. The
    /// send set runs after the propagation, as `scene_runner` configures it.
    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
            .configure_sets(
                PostUpdate,
                PostUpdateSets::Broadcast.after(TransformSystem::TransformPropagate),
            )
            .init_resource::<Wallet>()
            .init_resource::<HandedAnims>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Assets<AnimationGraph>>()
            .init_resource::<Assets<AnimationClip>>()
            .add_event::<PlayerPositionEvent>()
            .add_event::<PlayerSceneAnimEvent>()
            .add_systems(
                Update,
                |mut events: EventReader<PlayerSceneAnimEvent>, mut handed: ResMut<HandedAnims>| {
                    handed.0.extend(
                        events
                            .read()
                            .map(|ev| (ev.player, ev.anim.as_ref().map(|a| a.urn.clone()))),
                    );
                },
            );
        add_playback_systems(&mut app);
        add_replica_systems(&mut app);
        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                Transform::default(),
                GlobalTransform::default(),
                AvatarDynamicState::default(),
                AvatarShape(Default::default()),
            ))
            .id();
        app.update();
        (app, player)
    }

    fn options(offset_east: f32) -> StartOptions {
        StartOptions {
            offset_east,
            seed: 1,
        }
    }

    /// Start the self replica under `net`, and reply as `/self_replica start` does.
    fn try_start(app: &mut App, net: Net, options: StartOptions) -> Result<Value, String> {
        app.insert_resource(Impairment {
            label: net.name.to_owned(),
            net,
        });
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut replica: ResMut<SelfReplica>,
                      impairment: Res<Impairment>,
                      playback: Res<RemotePlayback>,
                      player: Query<(&GlobalTransform, &AvatarShape), With<PrimaryUser>>,
                      real: Res<Time<Real>>| {
                    start(
                        &mut commands,
                        &mut replica,
                        player.single().unwrap(),
                        &impairment,
                        &playback,
                        &real,
                        None,
                        options.clone(),
                    )
                },
            )
            .unwrap()
    }

    fn start_run(app: &mut App, net: Net, offset_east: f32) {
        try_start(app, net, options(offset_east)).unwrap();
    }

    fn stop_run(app: &mut App) {
        app.world_mut()
            .run_system_once(
                |mut commands: Commands,
                 mut replica: ResMut<SelfReplica>,
                 players: Query<Entity, With<PrimaryUser>>| {
                    stop(&mut commands, &mut replica, players.single().ok()).unwrap();
                },
            )
            .unwrap();
        app.update();
    }

    /// Walk the player east for `secs` from `from_x` metres east of where it would have walked to
    /// by now, a frame an update.
    fn walk_from(app: &mut App, player: Entity, secs: f64, from_x: f32) {
        for _ in 0..(secs / FRAME.as_secs_f64()).round() as usize {
            app.update();
            let t = app.world().resource::<Time<Real>>().elapsed_secs();
            let x = from_x + SPEED * t;
            let mut entity = app.world_mut().entity_mut(player);
            entity.get_mut::<Transform>().unwrap().translation.x = x;
            entity.get_mut::<AvatarDynamicState>().unwrap().velocity = Vec3::X * SPEED;
        }
    }

    /// Walk the player east for `secs`, a frame an update.
    fn walk(app: &mut App, player: Entity, secs: f64) {
        walk_from(app, player, secs, 0.0);
    }

    fn ghost(app: &mut App) -> Entity {
        app.world_mut()
            .query_filtered::<Entity, With<SelfReplicaGhost>>()
            .single(app.world())
            .unwrap()
    }

    /// Every line the recording holds, drained.
    fn drain_all(app: &mut App) -> Vec<Value> {
        app.world_mut()
            .resource_mut::<SelfReplica>()
            .recording
            .drain(usize::MAX)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn frames(lines: &[Value]) -> Vec<&Value> {
        lines.iter().filter(|l| l["type"] == "frame").collect()
    }

    /// what the player sends comes back to the ghost through the remote avatars' playback: the
    /// ghost follows the player's path a playback delay behind, drawn beside it
    #[test]
    fn the_ghost_follows_the_player_through_the_remote_avatar_playback() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N1, 1.0);
        walk(&mut app, player, 3.0);

        let ghost = ghost(&mut app);
        let world = app.world();
        let player_x = world
            .get::<GlobalTransform>(player)
            .unwrap()
            .translation()
            .x;
        let ghost_x = world.get::<Transform>(ghost).unwrap().translation.x - 1.0;
        let probe = world.get::<RemoteTimeline>(ghost).unwrap().probe();
        let behind = (player_x - ghost_x) / SPEED;
        // both hops of N1 (80 ms), the wait for the server's tick and the playback delay, under
        // half a second in all
        assert!(
            (0.1..0.5).contains(&behind),
            "the ghost is {behind} s behind the player, playing {probe:?}"
        );
        assert!(probe.rate.is_some() && !probe.hard_reset, "{probe:?}");
    }

    /// the delta that stops the player is lost on its way to the ghost: the ghost asks once for the
    /// subject's state after the silence and stands where the player stopped
    #[test]
    fn the_ghost_asks_for_a_lost_stop_and_stands_where_the_player_stopped() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N0, 1.0);
        app.world_mut()
            .resource_mut::<SelfReplica>()
            .run
            .as_mut()
            .unwrap()
            .loopback
            .lose_stops();
        walk(&mut app, player, 2.0);
        app.world_mut()
            .get_mut::<AvatarDynamicState>(player)
            .unwrap()
            .velocity = Vec3::ZERO;
        for _ in 0..(2.5 / FRAME.as_secs_f64()) as usize {
            app.update();
        }

        let replica = app.world().resource::<SelfReplica>();
        let loopback = &replica.run.as_ref().unwrap().loopback;
        assert_eq!(loopback.stops_lost(), 1);
        assert_eq!(loopback.probes_sent(), 1);
        let ghost = ghost(&mut app);
        let world = app.world();
        let player_x = world.get::<Transform>(player).unwrap().translation.x;
        let ghost_x = world.get::<Transform>(ghost).unwrap().translation.x - 1.0;
        assert!(
            (player_x - ghost_x).abs() < 0.05,
            "the ghost stands at {ghost_x}, the player at {player_x}"
        );
    }

    /// the ghost is a remote avatar to the playback and nobody to comms and scenes: no entity
    /// carries what they know a player by, while the ghost plays
    #[test]
    fn the_ghost_is_nobody_comms_or_scenes_know() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N0, 1.0);
        walk(&mut app, player, 1.0);
        let ghost = ghost(&mut app);
        assert!(app.world().get::<RemoteTimeline>(ghost).is_some());
        let known = app
            .world_mut()
            .query_filtered::<Entity, Or<(With<ForeignPlayer>, With<PlayerAddress>)>>()
            .iter(app.world())
            .count();
        assert_eq!(known, 0);
    }

    /// the ghost's states play on a clock of their own: the Pulse connection's clock, which real
    /// remote avatars share, never takes them
    #[test]
    fn the_ghost_leaves_the_pulse_clock_to_real_players() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N0, 0.0);
        walk(&mut app, player, 2.0);
        let ghost = ghost(&mut app);
        assert!(app.world().get::<RemoteTimeline>(ghost).is_some());
        assert_eq!(
            crate::foreign_dynamics::playback_probe::shared_pulse_theta(app.world()),
            None
        );
    }

    /// the ghost turns its head and points as the player does, from every movement that comes
    /// back, as comms sets a remote player's: not only as it was when the ghost was spawned
    #[test]
    fn the_ghost_takes_the_head_and_pointing_of_every_movement() {
        let (mut app, player) = app();
        app.world_mut().entity_mut(player).insert((
            HeadSync {
                yaw_deg: 40.0,
                pitch_deg: 0.0,
                yaw_enabled: true,
                pitch_enabled: false,
            },
            PointAtSync::default(),
        ));
        start_run(&mut app, Net::N1, 1.0);
        walk(&mut app, player, 1.0);
        let ghost = ghost(&mut app);
        let head = *app.world().get::<HeadSync>(ghost).unwrap();
        assert!(
            head.yaw_enabled && (head.yaw_deg - 40.0).abs() < 3.0,
            "yaw {} ({})",
            head.yaw_deg,
            head.yaw_enabled
        );

        app.world_mut().entity_mut(player).insert((
            HeadSync {
                yaw_deg: 90.0,
                ..head
            },
            PointAtSync {
                target_world: Vec3::new(5.0, 1.0, -3.0),
                is_pointing: true,
            },
        ));
        walk(&mut app, player, 1.0);
        let head = *app.world().get::<HeadSync>(ghost).unwrap();
        assert!(
            (head.yaw_deg - 90.0).abs() < 3.0,
            "yaw {} ({})",
            head.yaw_deg,
            head.yaw_enabled
        );
        let point = *app.world().get::<PointAtSync>(ghost).unwrap();
        assert!(
            point.is_pointing,
            "{} ({})",
            point.target_world, point.is_pointing
        );
        // pointed at from beside the player: the target drawn as far east as the ghost
        let target = point.target_world;
        assert!(
            (target.x - 6.0).abs() < 0.1 && (target.z - -3.0).abs() < 0.1,
            "{} ({})",
            point.target_world,
            point.is_pointing
        );
    }

    /// at a delay set in the remote playback settings the ghost plays that far behind from its
    /// first state on, not from the frame after, and the recording's header says so
    #[test]
    fn the_ghost_plays_at_the_settings_delay_from_its_first_state() {
        let (mut app, player) = app();
        set_playback(&mut app, "delay-ms", "300");
        set_playback(&mut app, "measured-delay", "off");
        try_start(&mut app, Net::N1, options(1.0)).unwrap();
        walk(&mut app, player, 1.5);
        let lines = drain_all(&mut app);
        assert_eq!(lines[0]["playback"]["delayMs"], 300.0);
        let delays: Vec<&Value> = frames(&lines)
            .into_iter()
            .filter(|frame| !frame["ghost"].is_null())
            .map(|frame| &frame["ghost"]["play"]["d"])
            .collect();
        assert!(delays.len() > 30, "{} frames with the ghost", delays.len());
        assert!(delays.iter().all(|delay| *delay == 0.3), "{delays:?}");
    }

    /// a scene animation reaches the ghost from the wallet that sent it, which the packet names,
    /// whatever wallet the client had when the replica started
    #[test]
    fn the_ghost_takes_an_animation_from_the_wallet_that_sent_it() {
        let (mut app, player) = app();
        // no wallet at the start
        start_run(&mut app, Net::N0, 1.0);
        walk(&mut app, player, 0.5);
        let sender = Address::repeat_byte(0xbb);
        let movement = rfc4::Movement {
            position_x: 1.0,
            position_z: 1.0,
            ..Default::default()
        };
        let anim = rfc4::SceneDrivenAnimation {
            scene_hash: Some("bafyscene".into()),
            content_hash: Some("bafywalk".into()),
            speed: Some(1.0),
            origin_address: Some(format!("{sender:#x}")),
            sequence: Some(1),
            ..Default::default()
        };
        app.world_mut()
            .resource_mut::<SelfReplica>()
            .run
            .as_mut()
            .unwrap()
            .outbox
            .push(SentFrame {
                movement,
                scene_driven_animation: Some(anim),
            });
        walk(&mut app, player, 0.5);
        let ghost = ghost(&mut app);
        let handed = &app.world().resource::<HandedAnims>().0;
        let to_ghost: Vec<_> = handed.iter().filter(|(to, _)| *to == ghost).collect();
        assert_eq!(to_ghost.len(), 1, "{handed:?}");
        let urn = to_ghost[0].1.as_ref().expect("the animation, not a clear");
        assert!(urn.contains("bafywalk"), "{urn}");
        // a packet that names no sender is dropped, as from another player
        assert_eq!(
            anim_sender(&rfc4::SceneDrivenAnimation::default()),
            Address::ZERO
        );
    }

    /// a teleport of the player goes to the server model as the client sends one, comes back to
    /// the ghost as a teleport, and is marked in the recording
    #[test]
    fn a_teleport_reaches_the_ghost_as_one_and_is_marked() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N1, 1.0);
        walk(&mut app, player, 1.0);
        let to = Vec3::new(10.0, 0.0, 0.0);
        app.world_mut()
            .entity_mut(player)
            .get_mut::<Transform>()
            .unwrap()
            .translation = to;
        app.world_mut()
            .send_event(PlayerTeleported { position: to })
            .unwrap();
        walk_from(&mut app, player, 1.0, 10.0 - SPEED * 1.0);
        let lines = drain_all(&mut app);
        let marks: Vec<&Value> = lines.iter().filter(|l| l["type"] == "teleport").collect();
        assert_eq!(marks.len(), 1, "{marks:?}");
        assert_eq!(marks[0]["pos"], json!([10.0, 0.0, 0.0]));
        assert_eq!(marks[0]["sent"], true);
        // after the mark: the join may come flagged as one too
        let marked = marks[0]["t"].as_f64().unwrap();
        let teleports: u64 = frames(&lines)
            .iter()
            .filter(|f| f["t"].as_f64().unwrap() > marked)
            .map(|f| f["io"]["teleports"].as_u64().unwrap())
            .sum();
        assert_eq!(teleports, 1, "teleports reaching the ghost");
        let stats = app
            .world()
            .resource::<SelfReplica>()
            .run
            .as_ref()
            .map(|run| run.loopback.stats().pulse_up);
        assert!(stats.is_some_and(|up| up.sent > 0));
    }

    /// `/net_impair` mid-run changes the loopback from then on, its stall timed from the change,
    /// and marks the change in the recording
    #[test]
    fn a_change_of_conditions_mid_run_applies_from_then() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N0, 1.0);
        walk(&mut app, player, 1.0);
        app.insert_resource(Impairment {
            label: "n4".into(),
            net: Net::N4,
        });
        app.world_mut()
            .run_system_once(
                |mut replica: ResMut<SelfReplica>,
                 impairment: Res<Impairment>,
                 real: Res<Time<Real>>| {
                    change_net(&mut replica, &impairment, &real);
                },
            )
            .unwrap();
        walk(&mut app, player, 4.0);
        let lines = drain_all(&mut app);
        let marks: Vec<&Value> = lines.iter().filter(|l| l["type"] == "net").collect();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0]["net"]["name"], Net::N4.name);
        let changed = marks[0]["t"].as_f64().unwrap();
        assert!((0.9..1.1).contains(&changed), "{changed}");
        // N4's observer stall, 2 s to 2.5 s after the change: nothing reaches the ghost inside
        // it, which a stall timed from the start (2 s to 2.5 s into the run) would not hold
        let reached = |from: f64, to: f64| -> u64 {
            frames(&lines)
                .iter()
                .filter(|f| (from..to).contains(&f["t"].as_f64().unwrap()))
                .map(|f| f["io"]["movements"].as_u64().unwrap())
                .sum()
        };
        assert!(reached(changed + 0.3, changed + 2.0) > 10);
        assert_eq!(reached(changed + 2.1, changed + 2.5), 0);
        // what the stall held comes out at its end, a resync's round trip later where the
        // uniform jitter reordered the deltas it held
        assert!(reached(changed + 2.5, changed + 2.8) > 0);
    }

    /// The value at a debug panel field's path, as the panel reads it, and the reason it gives
    /// when there is none.
    fn field<'a>(status: &'a Value, path: &str) -> (Option<&'a Value>, Option<&'a str>) {
        let value = path
            .split('.')
            .try_fold(status, |value, key| value.get(key))
            .filter(|value| !value.is_null());
        let mut prefix = path;
        let reason = loop {
            if let Some(reason) = status["unavailable"][prefix].as_str() {
                break Some(reason);
            }
            match prefix.rfind('.') {
                Some(dot) => prefix = &prefix[..dot],
                None => break None,
            }
        };
        (value, reason)
    }

    fn status_now(app: &mut App) -> Value {
        app.world_mut()
            .run_system_once(
                |replica: Res<SelfReplica>,
                 impairment: Res<Impairment>,
                 playback: Res<RemotePlayback>,
                 ghosts: Query<
                    (&GlobalTransform, Option<&RemoteTimeline>),
                    With<SelfReplicaGhost>,
                >,
                 keys: Res<ButtonInput<KeyCode>>| {
                    status(&replica, &impairment, &playback, &ghosts, shift_held(&keys))
                },
            )
            .unwrap()
    }

    /// Every field the debug panel reads: its readings, then the values its controls show.
    fn panel_fields() -> impl Iterator<Item = (&'static str, &'static str)> {
        STATUS_FIELDS.iter().copied().chain(
            INPUTS
                .iter()
                .filter(|input| !input.field.is_empty())
                .map(|input| (input.label, input.field)),
        )
    }

    /// the status carries every field the debug panel shows and every value its controls show
    /// while the ghost plays, and names why one is missing when it is stopped
    #[test]
    fn the_status_has_every_field_the_panel_shows() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N3, DEFAULT_OFFSET_EAST);
        walk(&mut app, player, 2.0);
        let running = status_now(&mut app);
        for (label, path) in panel_fields() {
            let (value, _) = field(&running, path);
            assert!(value.is_some(), "{label} ({path}): {running}");
        }
        assert!(running["ghost"]["play"]["d"].as_f64().unwrap() > 0.0);
        assert!(running["links"]["pulseUp"]["lost"].as_u64().unwrap() > 0);
        assert!(running["ghost"]["play"]["tSent"].as_f64().is_some());
        // the states around the playhead, where the player walked east
        let (past, next) = (&running["ghost"]["past"], &running["ghost"]["next"]);
        assert!(past["t"].as_f64() < next["t"].as_f64(), "{past} {next}");
        assert!(past["kind"].is_string() && past["kind"] != "idle", "{past}");
        assert!((past["vel"][0].as_f64().unwrap() - f64::from(SPEED)).abs() < 0.1);
        assert_eq!(running["tuning"], GhostSettings::default().json());
        assert_eq!(running["playback"], RemotePlayback::default().json());
        assert_eq!(running["shiftLoss"]["held"], false);

        stop_run(&mut app);
        let stopped = status_now(&mut app);
        for (label, path) in panel_fields() {
            let (value, reason) = field(&stopped, path);
            assert!(
                value.is_some() || reason.is_some(),
                "{label} ({path}): {stopped}"
            );
        }
    }

    /// the recording holds the header, then one frame a frame with the player and, once a state
    /// reached it, the ghost and its playback, on one clock; stopping removes the ghost and ends
    /// the recording with its footer
    #[test]
    fn the_recording_has_both_sides_on_one_clock_until_the_stop() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N1, 1.0);
        walk(&mut app, player, 2.0);
        let ghost = ghost(&mut app);
        stop_run(&mut app);
        assert!(app.world().get_entity(ghost).is_err());

        let lines = drain_all(&mut app);
        assert_eq!(lines[0]["type"], "header");
        assert_eq!(lines[0]["format"], record::FORMAT);
        assert_eq!(lines[0]["net"]["name"], Net::N1.name);
        let footer = lines.last().unwrap();
        assert_eq!(footer["type"], "footer");
        let frames = frames(&lines);
        assert_eq!(footer["frames"], frames.len());
        assert!(footer["links"]["pulseUp"]["sent"].as_u64().unwrap() > 10);
        assert!(frames
            .windows(2)
            .all(|w| w[0]["t"].as_f64() < w[1]["t"].as_f64()));
        let last = frames.last().unwrap();
        let play = &last["ghost"]["play"];
        assert!(play["tSrc"].as_f64().unwrap() < last["t"].as_f64().unwrap());
        // the ghost is recorded where it plays, beside the player's path, not offset from it
        let ghost_x = last["ghost"]["pos"][0].as_f64().unwrap();
        let player_x = last["player"]["pos"][0].as_f64().unwrap();
        assert!(ghost_x < player_x && ghost_x > player_x - 1.0, "{last}");
        assert!(frames.iter().any(|f| f["io"]["sent"] == 1));
        assert!(frames
            .iter()
            .any(|f| f["io"]["movements"].as_u64() > Some(0)));
    }

    /// the playhead's send time is when the player sent what it plays: an uplink hop of N1
    /// (40 ± 10 ms) before the server model took it
    #[test]
    fn the_playhead_is_timed_from_when_the_player_sent_it() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N1, 1.0);
        walk(&mut app, player, 2.0);
        let lines = drain_all(&mut app);
        let uplinks: Vec<f64> = frames(&lines)
            .iter()
            .filter_map(|f| {
                let play = &f["ghost"]["play"];
                Some(play["tSrc"].as_f64()? - play["tSent"].as_f64()?)
            })
            .collect();
        assert!(uplinks.len() > 60, "{} frames", uplinks.len());
        assert!(
            uplinks.iter().all(|up| (0.029..=0.051).contains(up)),
            "{uplinks:?}"
        );
    }

    /// a second start is refused while the ghost runs, naming what holds it
    #[test]
    fn a_second_start_is_refused_naming_its_holder() {
        let (mut app, _) = app();
        start_run(&mut app, Net::N0, 1.0);
        let refused = try_start(&mut app, Net::N0, options(1.0)).unwrap_err();
        let refused: Value = serde_json::from_str(&refused).unwrap();
        assert!(refused["refused"].as_str().unwrap().contains("running"));
        assert_eq!(refused["cause"]["holder"], HOLDER);
    }

    /// a drain replies at most the lines asked, oldest first, the header first; the header
    /// outlasts the lines dropped past the limit
    #[test]
    fn a_drain_replies_its_lines_in_parts_the_header_first() {
        let mut recording = Recording::default();
        recording.begin("header".into());
        for i in 0..MAX_WAITING_LINES + 2 {
            recording.push(i.to_string());
        }
        assert_eq!(recording.dropped, 2);
        assert_eq!(recording.waiting(), MAX_WAITING_LINES + 1);
        assert_eq!(recording.drain(3), "header\n2\n3");
        assert_eq!(recording.drain(2), "4\n5");
        assert_eq!(recording.drain(0), "");
        recording.drain(MAX_WAITING_LINES);
        assert_eq!(recording.drain(5), "");
        assert_eq!(recording.waiting(), 0);
    }

    /// A remote avatar beside the ghost that is handed every state the ghost is handed and plays
    /// them as every real remote avatar does. `pulse` hands them on the Pulse connection's clock,
    /// as a real player's come, rather than on the ghost's own.
    #[derive(Resource)]
    struct Twin {
        entity: Entity,
        pulse: bool,
    }

    fn mirror_to_twin(world: &mut World, mut cursor: Local<EventCursor<PlayerPositionEvent>>) {
        let Some((twin, pulse)) = world
            .get_resource::<Twin>()
            .map(|twin| (twin.entity, twin.pulse))
        else {
            return;
        };
        let copies: Vec<PlayerPositionEvent> = cursor
            .read(world.resource::<Events<PlayerPositionEvent>>())
            .filter(|ev| ev.player != twin)
            .map(|ev| PlayerPositionEvent {
                player: twin,
                receipt: ev.receipt.map(|receipt| PulseReceipt {
                    clock_epoch: if pulse { 0 } else { receipt.clock_epoch },
                    ..receipt
                }),
                ..ev.clone()
            })
            .collect();
        for copy in copies {
            world.send_event(copy);
        }
    }

    /// The silence probes the playback raised, by address.
    #[derive(Resource, Default)]
    struct RaisedProbes(Vec<Address>);

    /// [`app`] with a [`Twin`] of the ghost, a real remote avatar of wallet `TWIN_WALLET`.
    fn app_with_twin(pulse: bool) -> (App, Entity, Entity) {
        let (mut app, player) = app();
        app.init_resource::<RaisedProbes>()
            .add_systems(PreUpdate, mirror_to_twin.after(deliver_to_ghost))
            .add_systems(
                Update,
                |mut probes: EventReader<SilenceProbe>, mut raised: ResMut<RaisedProbes>| {
                    raised.0.extend(probes.read().map(|probe| probe.address));
                },
            );
        let twin = app
            .world_mut()
            .spawn((
                ForeignAvatar,
                PlayerAddress(TWIN_WALLET),
                Transform::default(),
            ))
            .id();
        app.insert_resource(Twin {
            entity: twin,
            pulse,
        });
        (app, player, twin)
    }

    const TWIN_WALLET: Address = Address::repeat_byte(0x7e);

    /// One avatar as a frame draws it.
    #[derive(Debug, Clone, Copy)]
    struct Drawn {
        pos: Vec3,
        /// The path's own velocity, which the animation reads.
        vel: Vec3,
        probe: PlaybackProbe,
        snaps: u64,
    }

    fn drawn(app: &App, entity: Entity) -> Option<Drawn> {
        let world = app.world();
        let timeline = world.get::<RemoteTimeline>(entity)?;
        Some(Drawn {
            pos: world.get::<Transform>(entity)?.translation,
            vel: world.get::<AvatarDynamicState>(entity)?.velocity,
            probe: timeline.probe(),
            snaps: timeline.view().snaps,
        })
    }

    /// Move the player along `motion` (its position and velocity at a real time) for `secs`, a
    /// frame an update, and give the ghost and the twin as each frame drew them once both play.
    fn play(
        app: &mut App,
        player: Entity,
        twin: Entity,
        secs: f64,
        motion: impl Fn(f32) -> (Vec3, Vec3),
    ) -> Vec<(Drawn, Drawn)> {
        let ghost = ghost(app);
        let mut frames = Vec::new();
        for _ in 0..(secs / FRAME.as_secs_f64()).round() as usize {
            app.update();
            let t = app.world().resource::<Time<Real>>().elapsed_secs();
            let (position, velocity) = motion(t);
            let mut entity = app.world_mut().entity_mut(player);
            entity.get_mut::<Transform>().unwrap().translation = position;
            entity.get_mut::<AvatarDynamicState>().unwrap().velocity = velocity;
            if let (Some(ghost), Some(twin)) = (drawn(app, ghost), drawn(app, twin)) {
                frames.push((ghost, twin));
            }
        }
        frames
    }

    /// East at [`SPEED`].
    fn east(t: f32) -> (Vec3, Vec3) {
        (Vec3::X * SPEED * t, Vec3::X * SPEED)
    }

    const RADIUS: f32 = 1.0;
    const CIRCLE_SPEED: f32 = 4.0;

    /// Round a circle of [`RADIUS`] about `(RADIUS, 0, 0)` from the origin at [`CIRCLE_SPEED`].
    fn circle(t: f32) -> (Vec3, Vec3) {
        let w = CIRCLE_SPEED / RADIUS;
        let (sin, cos) = (w * t).sin_cos();
        (
            Vec3::new(RADIUS * (1.0 - cos), 0.0, RADIUS * sin),
            Vec3::new(RADIUS * w * sin, 0.0, RADIUS * w * cos),
        )
    }

    /// Set one of the remote playback settings, as `/remote_playback <key> <value>` does.
    fn set_playback(app: &mut App, key: &str, value: &str) {
        app.world_mut()
            .resource_mut::<RemotePlayback>()
            .set(key, value)
            .unwrap();
    }

    /// Set one of the ghost's settings as `/self_replica <action> <value>` does.
    fn set(app: &mut App, action: &'static str, value: &'static str) -> Result<Value, String> {
        app.world_mut()
            .run_system_once(
                move |mut replica: ResMut<SelfReplica>, real: Res<Time<Real>>| {
                    tune(&mut replica, action, Some(value), &real)
                },
            )
            .unwrap()
    }

    /// as shipped, the ghost plays what reaches it exactly as a real remote avatar plays the same
    /// states: the comparison the settings' tests stand on
    #[test]
    fn as_shipped_the_ghost_plays_as_a_real_remote_avatar() {
        let (mut app, player, twin) = app_with_twin(false);
        start_run(&mut app, Net::N1, 0.0);
        let frames = play(&mut app, player, twin, 3.0, east);
        assert!(frames.len() > 150, "{} frames", frames.len());
        for (ghost, twin) in &frames {
            assert_eq!(ghost.pos, twin.pos);
            assert_eq!(ghost.probe, twin.probe);
        }
    }

    /// a delay set mid-run reaches every remote avatar, the real one beside the ghost as much as
    /// the ghost, which is not spawned again: both move to it without a jump of the playhead and
    /// keep drawing the same frames, and the recording marks the change
    #[test]
    fn a_playback_setting_reaches_every_remote_avatar_the_ghost_among_them() {
        let (mut app, player, twin) = app_with_twin(false);
        start_run(&mut app, Net::N1, 0.0);
        let before = play(&mut app, player, twin, 2.0, east);
        let ghost_before = ghost(&mut app);
        set_playback(&mut app, "delay-ms", "300");
        set_playback(&mut app, "measured-delay", "off");
        let frames = play(&mut app, player, twin, 2.0, east);
        assert_eq!(ghost(&mut app), ghost_before);
        for (ghost, twin) in &frames {
            assert_eq!(ghost.probe.target_delay, Some(0.3));
            assert_eq!(twin.probe.target_delay, Some(0.3));
            assert_eq!(ghost.pos, twin.pos);
            // the longer delay is reached by slowing down, not by a jump back
            assert!(
                !ghost.probe.hard_reset && !twin.probe.hard_reset,
                "{twin:?}"
            );
        }
        let (shorter, longer) = (&before.last().unwrap().1, &frames.last().unwrap().1);
        assert!(
            longer.probe.target_delay > shorter.probe.target_delay,
            "{shorter:?} {longer:?}"
        );
        assert!(frames
            .iter()
            .any(|(_, twin)| twin.probe.rate.is_some_and(|rate| rate < 1.0)));
        let lines = drain_all(&mut app);
        let marks: Vec<&Value> = lines.iter().filter(|l| l["type"] == "playback").collect();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0]["playback"]["delayMs"], 300.0);
        assert_eq!(marks[0]["playback"]["measuredDelay"], false);
    }

    /// a delay set holds every remote avatar, which then plays that far behind; `reset` brings
    /// the shipped one back to both
    #[test]
    fn a_delay_set_holds_every_remote_avatar() {
        let (mut app, player, twin) = app_with_twin(false);
        start_run(&mut app, Net::N1, 0.0);
        // how far behind the player the twin was drawn at the end of `frames`, s
        let lag = |app: &App, frames: &[(Drawn, Drawn)]| {
            let player_x = app.world().get::<Transform>(player).unwrap().translation.x;
            (player_x - frames.last().unwrap().1.pos.x) / SPEED
        };
        let frames = play(&mut app, player, twin, 1.5, east);
        let shipped = frames.last().unwrap().1.probe.target_delay;
        let shipped = shipped.expect("the walk measured a delay");
        let shipped_lag = lag(&app, &frames);
        set_playback(&mut app, "delay-ms", "300");
        set_playback(&mut app, "measured-delay", "off");
        let frames = play(&mut app, player, twin, 3.0, east);
        let (ghost, twin_drawn) = frames.last().unwrap();
        assert_eq!(ghost.probe.target_delay, Some(0.3));
        assert_eq!(twin_drawn.probe.target_delay, Some(0.3));
        assert_eq!(ghost.pos, twin_drawn.pos);
        // the playhead, ahead of its goal, slowed down to it: 3 s on it plays the delay set
        let later = lag(&app, &frames) - shipped_lag;
        let expected = 0.3 - shipped as f32;
        assert!((later - expected).abs() < 0.04, "{later} s, {expected} s");
        *app.world_mut().resource_mut::<RemotePlayback>() = RemotePlayback::default();
        let frames = play(&mut app, player, twin, 0.5, east);
        let (ghost, twin) = frames.last().unwrap();
        assert_eq!(ghost.probe.target_delay, twin.probe.target_delay);
        assert!(
            ghost.probe.target_delay.is_some_and(|delay| delay < 0.3),
            "{ghost:?}"
        );
    }

    /// without dilation every remote avatar's playhead plays at rate 1 every frame, where with it
    /// they dilate toward their measured delay
    #[test]
    fn without_dilation_every_remote_avatar_plays_at_rate_one() {
        let (mut app, player, twin) = app_with_twin(false);
        start_run(&mut app, Net::N1, 0.0);
        let dilated = play(&mut app, player, twin, 3.0, east);
        assert!(dilated
            .iter()
            .any(|(ghost, twin)| ghost.probe.rate != Some(1.0) && twin.probe.rate != Some(1.0)));
        set_playback(&mut app, "dilation", "off");
        let frames = play(&mut app, player, twin, 3.0, east);
        assert!(frames.len() > 150);
        assert!(frames
            .iter()
            .all(|(ghost, twin)| ghost.probe.rate == Some(1.0) && twin.probe.rate == Some(1.0)));
    }

    /// without the spring every remote avatar's corrections snap, none left under its pose
    #[test]
    fn without_the_spring_every_remote_avatars_corrections_snap() {
        let (mut app, player, twin) = app_with_twin(false);
        // the stall leaves both extrapolating, and their paths corrected after it
        start_run(&mut app, Net::N4, 0.0);
        set_playback(&mut app, "spring", "off");
        let frames = play(&mut app, player, twin, 4.0, circle);
        assert!(frames
            .iter()
            .all(|(ghost, twin)| ghost.probe.correction.unwrap_or(0.0) == 0.0
                && twin.probe.correction.unwrap_or(0.0) == 0.0));
        let (ghost, twin) = frames.last().unwrap();
        assert!(ghost.snaps > 0 && twin.snaps > 0, "{ghost:?} {twin:?}");
    }

    /// with the spring, as shipped, the same stall leaves corrections under the poses
    #[test]
    fn with_the_spring_the_same_corrections_settle() {
        let (mut app, player, twin) = app_with_twin(false);
        start_run(&mut app, Net::N4, 0.0);
        let frames = play(&mut app, player, twin, 4.0, circle);
        assert!(frames
            .iter()
            .any(|(ghost, twin)| ghost.probe.correction.unwrap_or(0.0) > 0.05
                && twin.probe.correction.unwrap_or(0.0) > 0.05));
    }

    /// without extrapolation every remote avatar holds its newest state through a stall, standing
    #[test]
    fn without_extrapolation_every_remote_avatar_holds_its_newest_state() {
        let (mut app, player, twin) = app_with_twin(false);
        start_run(&mut app, Net::N4, 0.0);
        set_playback(&mut app, "extrapolation", "off");
        let frames = play(&mut app, player, twin, 3.5, east);
        // past it, not on it: an avatar without a delay yet is drawn on its newest state
        let past_newest = |drawn: &Drawn| {
            drawn.probe.extrapolating == Some(true)
                && drawn.probe.t_play > drawn.probe.newest_server_secs
        };
        let picks: [fn(&(Drawn, Drawn)) -> Drawn; 2] = [|f| f.0, |f| f.1];
        for pick in picks {
            let held: Vec<Drawn> = frames.iter().map(pick).filter(|d| past_newest(d)).collect();
            assert!(
                held.len() > 10,
                "{} frames past the newest state",
                held.len()
            );
            assert!(held.iter().all(|drawn| drawn.vel == Vec3::ZERO), "{held:?}");
        }
    }

    /// linear interpolation cuts every remote avatar's path inside a circle its curves follow
    #[test]
    fn linear_interpolation_cuts_every_remote_avatars_path_inside_the_curve() {
        let (mut app, player, twin) = app_with_twin(false);
        // a set delay keeps both between two states: a measured one lets the playhead run a
        // step of the grid past the newest, off either path
        set_playback(&mut app, "measured-delay", "off");
        start_run(&mut app, Net::N0, 0.0);
        let curves = play(&mut app, player, twin, 3.0, circle);
        set_playback(&mut app, "edges", "linear");
        let lines = play(&mut app, player, twin, 3.0, circle);
        let centre = Vec3::X * RADIUS;
        // how far inside the circle each one is drawn on average, once it plays in motion
        let inside = |frames: &[(Drawn, Drawn)], pick: fn(&(Drawn, Drawn)) -> &Drawn| {
            let late = &frames[frames.len() / 3..];
            late.iter()
                .map(|frame| RADIUS - (pick(frame).pos - centre).length())
                .sum::<f32>()
                / late.len() as f32
        };
        let picks: [fn(&(Drawn, Drawn)) -> &Drawn; 2] = [|f| &f.0, |f| &f.1];
        // how far inside the chords fall depends on where the sends land on the circle, which the
        // run's own sender times from the run's start; compared as a share, not a fixed margin
        for pick in picks {
            let (curved, straight) = (inside(&curves, pick), inside(&lines, pick));
            assert!(
                straight > 1.5 * curved,
                "linear {straight} m inside, curves {curved} m"
            );
        }
    }

    /// without the silence probe the ghost does not ask after a lost stop and runs past it; a
    /// real avatar silent the same way still raises its probe
    #[test]
    fn without_the_silence_probe_the_ghost_does_not_ask() {
        let (mut app, player, twin) = app_with_twin(true);
        start_run(&mut app, Net::N0, 0.0);
        set(&mut app, "silence-probe", "off").unwrap();
        app.world_mut()
            .resource_mut::<SelfReplica>()
            .run
            .as_mut()
            .unwrap()
            .loopback
            .lose_stops();
        play(&mut app, player, twin, 2.0, east);
        let stop_x = app.world().get::<Transform>(player).unwrap().translation.x;
        play(&mut app, player, twin, 2.5, |_| {
            (Vec3::X * stop_x, Vec3::ZERO)
        });

        let ghost = ghost(&mut app);
        let replica = app.world().resource::<SelfReplica>();
        let loopback = &replica.run.as_ref().unwrap().loopback;
        assert_eq!(loopback.stops_lost(), 1);
        assert_eq!(loopback.probes_sent(), 0);
        let ghost_x = drawn(&app, ghost).unwrap().pos.x;
        assert!(
            ghost_x - stop_x > 0.1,
            "the ghost at {ghost_x}, the stop at {stop_x}"
        );
        let raised = &app.world().resource::<RaisedProbes>().0;
        assert!(raised.contains(&TWIN_WALLET), "{raised:?}");
    }

    /// with `shift-loss` on and its `full` mode, what the player sends unreliable while Shift is
    /// held is lost on its own hop, and nothing of it reaches the ghost, though the client sent
    /// it; a teleport, which goes reliable, still does; off, Shift loses nothing
    #[test]
    fn shift_loses_the_players_unreliable_sends_while_held() {
        let (mut app, player) = app();
        app.init_resource::<ButtonInput<KeyCode>>();
        start_run(&mut app, Net::N0, 1.0);
        let press = |app: &mut App, held: bool| {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            if held {
                keys.press(KeyCode::ShiftLeft);
            } else {
                keys.release(KeyCode::ShiftLeft);
            }
        };
        let lost = |app: &App| {
            let run = app.world().resource::<SelfReplica>().run.as_ref().unwrap();
            (run.counts.shift_lost, run.loopback.stats().pulse_up.lost)
        };
        walk(&mut app, player, 1.0);
        // off: held Shift loses nothing
        press(&mut app, true);
        walk_from(&mut app, player, 0.5, 0.0);
        assert_eq!(lost(&app), (0, 0));

        set(&mut app, "shift-loss", "on").unwrap();
        set(&mut app, "shift-loss-mode", "full").unwrap();
        drain_all(&mut app);
        walk_from(&mut app, player, 0.5, 0.0);
        let to = Vec3::new(10.0, 0.0, 0.0);
        app.world_mut()
            .entity_mut(player)
            .get_mut::<Transform>()
            .unwrap()
            .translation = to;
        app.world_mut()
            .send_event(PlayerTeleported { position: to })
            .unwrap();
        let held_from = app.world().resource::<Time<Real>>().elapsed_secs_f64();
        walk_from(&mut app, player, 1.0, 10.0 - SPEED * held_from as f32);
        let (shift_lost, pulse_lost) = lost(&app);
        assert!(shift_lost >= 10, "{shift_lost} sends lost");
        assert_eq!(pulse_lost, shift_lost, "only Pulse inputs were sent");
        let lines = drain_all(&mut app);
        let frames = frames(&lines);
        let sum = |key: &str, from: f64| -> u64 {
            frames
                .iter()
                .filter(|f| f["t"].as_f64().unwrap() > from)
                .map(|f| f["io"][key].as_u64().unwrap())
                .sum()
        };
        let t0 = frames[0]["t"].as_f64().unwrap();
        // the client sent as ever; past what was on its way, the teleport arrived, and at most
        // what the ghost asked for as after any loss, not the moving deltas
        assert_eq!(sum("sent", t0 - 1.0), shift_lost);
        assert_eq!(sum("teleports", t0), 1);
        assert!(
            sum("movements", t0 + 0.2) <= 3,
            "{}",
            sum("movements", t0 + 0.2)
        );
        assert_eq!(status_now(&mut app)["shiftLoss"]["held"], true);

        press(&mut app, false);
        walk_from(&mut app, player, 0.5, 10.0 - SPEED * held_from as f32);
        assert_eq!(lost(&app).0, shift_lost);
    }

    /// the panel's numbers change the current conditions one parameter at a time, as the label
    /// names them, and the conditions reach the ghost from then on
    #[test]
    fn the_panels_numbers_change_one_parameter_of_the_current_conditions() {
        let parse = |args: &[&str]| {
            let command = NetImpairCommand::try_parse_from(
                std::iter::once("/net_impair").chain(args.iter().copied()),
            )
            .unwrap();
            net_changes(&command)
        };
        let n2 = impair::impairment("n2", &Changes::default()).unwrap();
        let delayed = net_conditions("current", &parse(&["--delay", "100"]), &n2).unwrap();
        assert_eq!(delayed.label, "n2 --delay 100");
        assert_eq!(delayed.net.pulse.one_way_ms, 100.0);
        assert_eq!(
            LinkSpec {
                one_way_ms: Net::N2.pulse.one_way_ms,
                ..delayed.net.livekit
            },
            Net::N2.livekit
        );
        let lossy = net_conditions("current", &parse(&["--loss-pct", "10"]), &delayed).unwrap();
        assert_eq!(lossy.net.pulse.loss, 0.1);
        assert_eq!(impairment_json(&lossy)["pulse"]["lossPct"], 10.0);
        let again = net_conditions("current", &parse(&["--delay", "120"]), &lossy).unwrap();
        assert_eq!(again.label, "n2 --delay 120 --loss 0.1");
        assert_eq!(again.net.pulse.jitter_ms, Net::N2.pulse.jitter_ms);
        assert!(NetImpairCommand::try_parse_from([
            "/net_impair",
            "current",
            "--loss",
            "0.1",
            "--loss-pct",
            "5"
        ])
        .is_err());

        // a longer delay mid-run: the ghost plays further behind the player from then on
        let (mut app, player) = app();
        start_run(&mut app, Net::N0, 0.0);
        let lag = |app: &mut App| {
            let player_x = app.world().get::<Transform>(player).unwrap().translation.x;
            let ghost = ghost(app);
            (player_x - app.world().get::<Transform>(ghost).unwrap().translation.x) / SPEED
        };
        walk(&mut app, player, 2.0);
        let before = lag(&mut app);
        let current = app.world().resource::<Impairment>().clone();
        let slower = net_conditions("current", &parse(&["--delay", "105"]), &current).unwrap();
        app.insert_resource(slower);
        app.world_mut()
            .run_system_once(
                |mut replica: ResMut<SelfReplica>,
                 impairment: Res<Impairment>,
                 real: Res<Time<Real>>| {
                    change_net(&mut replica, &impairment, &real)
                },
            )
            .unwrap();
        walk(&mut app, player, 12.0);
        // both Pulse hops 100 ms longer; the downlink's shows once the clock floor's window passed
        let after = lag(&mut app);
        assert!(after - before > 0.15, "{before} s, then {after} s");
    }

    /// a setting takes only the values it names; the playback settings are no longer the ghost's
    #[test]
    fn settings_refuse_what_they_do_not_take() {
        let mut settings = GhostSettings::default();
        assert!(settings
            .set("offset", "500")
            .unwrap_err()
            .contains("within"));
        assert!(settings
            .set("silence-probe", "maybe")
            .unwrap_err()
            .contains("on or off"));
        assert!(settings
            .set("warp", "on")
            .unwrap_err()
            .contains("shift-loss"));
        for moved in ["measured-delay", "spring", "delay-ms", "linear"] {
            assert!(settings
                .set(moved, "on")
                .unwrap_err()
                .contains("/remote_playback"));
        }
        settings.set("silence-probe", "OFF").unwrap();
        settings.set("shift-loss", "on").unwrap();
        assert!(!settings.silence_probe && settings.shift_loss);
    }

    #[test]
    fn profiles_are_named() {
        assert!(impair::profiles().any(|(name, _)| name == "n4"));
        assert_eq!(
            label(
                "n1",
                &Changes {
                    delay_ms: Some(60.0),
                    path: Some("pulse".into()),
                    ..Default::default()
                }
            ),
            "n1 --delay 60 --path pulse"
        );
    }

    /// Hold the camera or hide the avatar as `/self_replica <action> <value>` does.
    fn view(app: &mut App, action: &'static str, value: &'static str) -> Result<Value, String> {
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut replica: ResMut<SelfReplica>,
                      cameras: Query<
                    (Entity, &GlobalTransform, &Projection),
                    With<PrimaryCamera>,
                >,
                      players: Query<Entity, With<PrimaryUser>>| {
                    set_view(
                        &mut commands,
                        &mut replica,
                        cameras.single().ok(),
                        players.single().ok(),
                        action,
                        Some(value),
                    )
                },
            )
            .unwrap()
    }

    fn scene_override(app: &mut App) -> Option<CameraOverride> {
        app.world_mut()
            .query::<&PrimaryCamera>()
            .single(app.world())
            .unwrap()
            .scene_override
            .clone()
    }

    fn camera_hold(app: &mut App) -> Option<CameraOverride> {
        app.world_mut()
            .query_filtered::<Option<&CameraHold>, With<PrimaryCamera>>()
            .single(app.world())
            .unwrap()
            .map(|hold| hold.0.clone())
    }

    /// the held camera is held at the pose it had when it was held, as a cinematic camera that
    /// cannot be turned, until it is let go; the hold is a reason the camera mode areas write over
    /// any scene's camera, so the replica leaves the scene's override to them
    #[test]
    fn a_held_camera_stays_where_it_was_until_let_go() {
        let (mut app, _) = app();
        let pose = Transform::from_xyz(3.0, 2.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y);
        let camera = app
            .world_mut()
            .spawn((
                PrimaryCamera::default(),
                pose,
                Projection::Perspective(PerspectiveProjection {
                    fov: 1.0,
                    ..default()
                }),
            ))
            .id();
        app.update();
        assert!(camera_hold(&mut app).is_none());

        assert_eq!(
            view(&mut app, "freeze-camera", "on").unwrap()["freezeCamera"],
            true
        );
        // the camera moves on; what it is held at does not
        app.world_mut()
            .get_mut::<Transform>(camera)
            .unwrap()
            .translation = Vec3::splat(9.0);
        app.update();
        app.update();
        let Some(CameraOverride::Cinematic(held)) = camera_hold(&mut app) else {
            panic!("not held: {:?}", camera_hold(&mut app));
        };
        assert!(!held.allow_manual_rotation);
        assert_eq!(held.fov, 1.0);
        let anchor = app
            .world()
            .get::<GlobalTransform>(held.origin)
            .unwrap()
            .compute_transform();
        assert!(
            anchor.translation.distance(pose.translation) < 1e-5,
            "{anchor:?}"
        );
        assert!(
            anchor.rotation.angle_between(pose.rotation) < 1e-5,
            "{anchor:?}"
        );
        assert!(scene_override(&mut app).is_none());
        assert_eq!(status_now(&mut app)["view"]["freezeCamera"], true);

        assert_eq!(
            view(&mut app, "freeze-camera", "off").unwrap()["freezeCamera"],
            false
        );
        app.update();
        assert!(camera_hold(&mut app).is_none());
        assert!(app.world().get_entity(held.origin).is_err());
        assert!(view(&mut app, "freeze-camera", "maybe")
            .unwrap_err()
            .contains("on or off"));
    }

    /// hiding the player's avatar is a reason the player's own visibility hides it for, and
    /// changes nothing else: the player moves and sends as before, and the ghost, which plays what
    /// it sends, is drawn
    #[test]
    fn a_hidden_avatar_is_not_drawn_and_its_ghost_is() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N0, 1.0);
        assert_eq!(
            view(&mut app, "hide-avatar", "on").unwrap()["hideAvatar"],
            true
        );
        walk(&mut app, player, 2.0);
        assert!(app.world().get::<HidePlayerAvatar>(player).is_some());
        let ghost = ghost(&mut app);
        assert!(app.world().get::<HidePlayerAvatar>(ghost).is_none());
        assert_ne!(
            app.world().get::<Visibility>(ghost),
            Some(&Visibility::Hidden)
        );
        // the ghost played the walk the player sent while hidden
        let ghost_x = app
            .world()
            .get::<GlobalTransform>(ghost)
            .unwrap()
            .translation()
            .x;
        assert!(ghost_x > 1.0 + SPEED, "{ghost_x}");

        view(&mut app, "hide-avatar", "off").unwrap();
        assert!(app.world().get::<HidePlayerAvatar>(player).is_none());
        assert_eq!(status_now(&mut app)["view"]["hideAvatar"], false);
    }

    /// stopping the run lets the view go: the camera is no longer held, its anchor is gone, the
    /// player's avatar is drawn and the trajectory is not
    #[test]
    fn a_stop_lets_the_view_go() {
        let (mut app, player) = app();
        let camera = app
            .world_mut()
            .spawn((
                PrimaryCamera::default(),
                Transform::default(),
                Projection::Perspective(PerspectiveProjection::default()),
            ))
            .id();
        app.update();
        start_run(&mut app, Net::N0, 1.0);
        for action in ["freeze-camera", "hide-avatar", "gizmos"] {
            view(&mut app, action, "on").unwrap();
        }
        app.update();
        let Some(CameraOverride::Cinematic(held)) = camera_hold(&mut app) else {
            panic!("not held: {:?}", camera_hold(&mut app));
        };
        assert!(app.world().get::<HidePlayerAvatar>(player).is_some());

        stop_run(&mut app);
        assert!(app.world().get::<CameraHold>(camera).is_none());
        assert!(app.world().get_entity(held.origin).is_err());
        assert!(app.world().get::<HidePlayerAvatar>(player).is_none());
        assert_eq!(
            status_now(&mut app)["view"],
            json!({"freezeCamera": false, "hideAvatar": false, "gizmos": false})
        );
    }

    /// Let the frames of `secs` pass, the player as it is.
    fn stand(app: &mut App, secs: f64) {
        for _ in 0..(secs / FRAME.as_secs_f64()).round() as usize {
            app.update();
        }
    }

    /// with the gizmos on, the poses the ghost was drawn at over the last second and the states
    /// that reached it are traced, where the ghost is drawn; the playback's path at the playhead
    /// and the correction under the pose put the pose where it is drawn; off, nothing is traced
    #[test]
    fn the_gizmos_trace_the_ghosts_last_second_and_its_states() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N1, 1.0);
        walk(&mut app, player, 1.0);
        let traced = |app: &App| {
            let run = app.world().resource::<SelfReplica>().run.as_ref().unwrap();
            (run.trace.trail().count(), run.trace.marks().len())
        };
        assert_eq!(traced(&app), (0, 0));
        assert_eq!(view(&mut app, "gizmos", "on").unwrap()["gizmos"], true);
        walk_from(&mut app, player, 2.0, 0.0);

        let (trail, marks) = traced(&app);
        // a second of frames at 60 a second
        assert!((55..=62).contains(&trail), "{trail} poses");
        assert!(marks >= 10, "{marks} states");
        let ghost = ghost(&mut app);
        let world = app.world();
        let drawn = world.get::<GlobalTransform>(ghost).unwrap().translation();
        let run = world.resource::<SelfReplica>().run.as_ref().unwrap();
        assert_eq!(run.trace.trail().last(), Some(drawn));
        // the states where the ghost is drawn, a metre east of the player's path, behind it
        let player_x = world.get::<Transform>(player).unwrap().translation.x;
        let newest = run.trace.marks().back().unwrap().position;
        assert!(
            newest.x > player_x && newest.x < player_x + 1.05,
            "newest state at {newest}, the player at {player_x}"
        );
        let timeline = world.get::<RemoteTimeline>(ghost).unwrap();
        let t_play = timeline.probe().t_play.unwrap();
        let on_path = timeline.path_at(t_play).unwrap() + timeline.correction_offset().unwrap();
        assert!(
            (on_path.x - drawn.x).abs() < 0.05 && (on_path.z - drawn.z).abs() < 0.05,
            "the path and its correction at {on_path}, the ghost at {drawn}"
        );
        assert!(!timeline.points().is_empty());

        assert_eq!(view(&mut app, "gizmos", "off").unwrap()["gizmos"], false);
        walk_from(&mut app, player, 0.5, 0.0);
        assert_eq!(traced(&app), (0, 0));
    }

    /// in its default `fields` mode, Shift loses by the conditions' Loss % and burst only while it
    /// is held: with Shift up nothing is lost, held some is, and none of it is counted as Shift's
    /// full outage
    #[test]
    fn shift_applies_the_loss_fields_only_while_held() {
        let (mut app, player) = app();
        app.init_resource::<ButtonInput<KeyCode>>();
        let tuning = set(&mut app, "shift-loss", "on").unwrap();
        assert_eq!(tuning["shiftLossMode"], "fields");
        let lossy = Net::both(
            "half lost",
            LinkSpec {
                loss: 0.5,
                ..LinkSpec::delay(5.0)
            },
        );
        start_run(&mut app, lossy, 1.0);
        let up = |app: &App| {
            let run = app.world().resource::<SelfReplica>().run.as_ref().unwrap();
            (run.loopback.stats().pulse_up, run.counts.shift_lost)
        };
        walk(&mut app, player, 1.0);
        let (before, _) = up(&app);
        assert!(before.sent >= 5 && before.lost == 0, "{before:?}");

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ShiftLeft);
        walk_from(&mut app, player, 2.0, 0.0);
        let (held, shift_lost) = up(&app);
        let (sent, lost) = (held.sent - before.sent, held.lost - before.lost);
        assert!(lost >= 3 && lost < sent, "{lost} of {sent} lost");
        assert_eq!(shift_lost, 0);

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::ShiftLeft);
        walk_from(&mut app, player, 1.0, 0.0);
        assert_eq!(up(&app).0.lost, held.lost);
        assert!(set(&mut app, "shift-loss-mode", "half")
            .unwrap_err()
            .contains("fields or full"));
    }

    /// the offset moves a running ghost: the ghost of a standing player, drawn a metre east of
    /// it, stands where the player stands once the offset is 0, and the panel shows it; the
    /// console takes a negative offset and refuses one past 100 m
    #[test]
    fn the_offset_moves_the_running_ghost() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N0, 1.0);
        walk(&mut app, player, 1.0);
        app.world_mut()
            .get_mut::<AvatarDynamicState>(player)
            .unwrap()
            .velocity = Vec3::ZERO;
        stand(&mut app, 1.5);
        let player_x = app.world().get::<Transform>(player).unwrap().translation.x;
        let ghost_x = |app: &mut App| {
            let ghost = ghost(app);
            app.world().get::<Transform>(ghost).unwrap().translation.x
        };
        let beside = ghost_x(&mut app);
        assert!(
            (beside - player_x - 1.0).abs() < 0.05,
            "{beside}, {player_x}"
        );

        assert_eq!(set(&mut app, "offset", "0").unwrap()["offsetEast"], 0.0);
        stand(&mut app, 1.5);
        let moved = ghost_x(&mut app);
        assert!((moved - player_x).abs() < 0.1, "{moved}, {player_x}");
        assert_eq!(status_now(&mut app)["tuning"]["offsetEast"], 0.0);
        let run_offset = app
            .world()
            .resource::<SelfReplica>()
            .run
            .as_ref()
            .unwrap()
            .offset_east;
        assert_eq!(run_offset, 0.0);

        let negative =
            SelfReplicaCommand::try_parse_from(["/self_replica", "offset", "-1.5"]).unwrap();
        assert_eq!(negative.value.as_deref(), Some("-1.5"));
        let drain =
            SelfReplicaCommand::try_parse_from(["/self_replica", "drain", "--max-lines", "5"])
                .unwrap();
        assert_eq!(drain.max_lines, Some(5));
        assert!(set(&mut app, "offset", "101")
            .unwrap_err()
            .contains("within"));
    }

    /// the conditions' select always shows one of its options: the profile that set them, or
    /// Custom once the numbers changed them; every profile but `custom` is an option, Custom keeps
    /// the conditions, the select stands above the numbers and reads while the ghost is stopped
    #[test]
    fn the_conditions_select_shows_a_preset_or_custom() {
        let select = INPUTS
            .iter()
            .find(|input| input.field == "net.preset")
            .expect("the conditions' select");
        let DebugInputKind::Select(options) = &select.kind else {
            panic!("the conditions are not a select");
        };
        let values: Vec<&str> = options.iter().map(|(_, value)| *value).collect();
        for (name, _) in impair::profiles().filter(|(name, _)| *name != "custom") {
            assert!(values.contains(&name), "{name} has no option");
        }
        let none = Changes::default();
        let shown = |impairment: &Impairment| {
            impairment_json(impairment)["preset"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let n2 = impair::impairment("n2", &none).unwrap();
        assert_eq!(shown(&n2), "n2");
        let changed = net_conditions(
            "current",
            &Changes {
                delay_ms: Some(100.0),
                ..Default::default()
            },
            &n2,
        )
        .unwrap();
        assert_eq!(shown(&changed), impair::CURRENT);
        let custom = impair::impairment("custom", &none).unwrap();
        assert_eq!(shown(&custom), impair::CURRENT);
        for impairment in [&n2, &changed, &custom, &Impairment::default()] {
            assert!(values.contains(&shown(impairment).as_str()));
        }
        // Custom keeps the conditions as they are
        assert_eq!(
            net_conditions(impair::CURRENT, &none, &changed).unwrap(),
            changed
        );
        let at = |field: &str| {
            INPUTS
                .iter()
                .position(|input| input.field == field)
                .unwrap()
        };
        assert!(at("net.preset") < at("net.pulse.oneWayMs"));
        let (mut app, _) = app();
        let stopped = status_now(&mut app);
        assert_eq!(stopped["running"], false);
        assert_eq!(stopped["net"]["preset"], "clean");
    }

    /// the states around the playhead carry their heading, in degrees within a turn
    #[test]
    fn the_states_around_the_playhead_show_their_yaw() {
        let (mut app, player) = app();
        start_run(&mut app, Net::N1, 1.0);
        walk(&mut app, player, 2.0);
        let status = status_now(&mut app);
        assert!(!status["ghost"]["past"].is_null(), "{status}");
        for side in ["past", "next"] {
            if status["ghost"][side].is_null() {
                // past the newest state there is no next one
                continue;
            }
            let yaw = status["ghost"][side]["yaw"]
                .as_f64()
                .unwrap_or_else(|| panic!("{side}: {status}"));
            assert!((-180.0..180.0).contains(&yaw), "{side} {yaw}");
        }
    }

    /// a weak sender sends on 10 to 20 of its own frames a second, each time the newest movement
    /// sent since the last one with the newest animation packet among them; without one, every
    /// send goes as it is made
    #[test]
    fn a_weak_sender_sends_the_newest_on_its_own_frames() {
        let frame = |i: usize, anim: bool| SentFrame {
            movement: rfc4::Movement {
                position_x: i as f32,
                ..Default::default()
            },
            scene_driven_animation: anim.then(rfc4::SceneDrivenAnimation::default),
        };
        let mut every = WeakSender::new(None, 1);
        assert_eq!(
            every
                .pass(0.0, vec![frame(0, false), frame(1, false)])
                .len(),
            2
        );
        let mut weak = WeakSender::new(Net::WEAK_SENDER.sender_fps, 1);
        let mut out = Vec::new();
        for i in 0..600usize {
            let now_ms = i as f64 * 1000.0 / 60.0;
            for sent in weak.pass(now_ms, vec![frame(i, i == 7)]) {
                out.push((i, sent));
            }
        }
        // 10 s at 10 to 20 frames a second
        assert!((100..=200).contains(&out.len()), "{}", out.len());
        assert!(out
            .iter()
            .all(|(i, sent)| sent.movement.position_x == *i as f32));
        let first_after = out.iter().find(|(i, _)| *i >= 7).unwrap();
        assert!(first_after.1.scene_driven_animation.is_some());
        let with_anim = out
            .iter()
            .filter(|(_, sent)| sent.scene_driven_animation.is_some())
            .count();
        assert_eq!(with_anim, 1);
        // without a weak sender from now on, every send goes
        weak.set_fps(None, 1);
        let last = weak.pass(20_000.0, vec![frame(1000, false)]);
        assert_eq!(last.last().unwrap().movement.position_x, 1000.0);
    }
}
