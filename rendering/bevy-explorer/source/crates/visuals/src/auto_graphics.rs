//! Auto Graphics: while the frame is longer than its target and the CPU does not account for
//! it, the session's graphics are lowered one rung of a ladder at a time (`ladder`), and a rung
//! is kept only when the frame got shorter and stayed shorter for a second reading. Rungs are
//! tried again upwards from time to time and kept only when the frame did not get longer and is
//! not left over its target; where lowering was not possible when the climb started (the frame
//! is CPU-bound, or lowering is on hold), a climb is kept when the frame did not get longer. The
//! rungs, in the order measured to buy the most frame time on the web: shadows off (the sun's
//! and the scene lights'), the render scale down to the player's floor (50%) in Render
//! Resolution steps, bloom off. The player's saved settings never change: the lowered ones live
//! in `SessionGraphics::auto`.
//!
//! It decides on the frame's wall time and the CPU timers of [`FrameTimeBreakdown`], never on a
//! GPU time: a GPU time is not available, or not reliable, on every platform. A trial that did
//! not help is undone and not repeated for a hold that doubles each time, so a frame that is long
//! for another reason costs a bounded share of the session at lower graphics.

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use common::{
    perf::{FrameTimeBreakdown, SamplingPause, SamplingPausedReason},
    structs::{
        AppConfig, AutoGraphics, BloomSetting, GraphicsSettings, SessionGraphics, ShadowSetting,
        UNCAPPED_FPS,
    },
};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use scene_runner::SceneLoopTiming;

use crate::auto_graphics_stream::{
    AutoGraphicsRaised, AutoGraphicsStreamPlugin, AutoGraphicsStreams,
};

/// After a change of rung, the time left out of the next reading: the scene target is resized,
/// pipelines may compile (the compositor's, the first time away from 100%).
const SETTLE_SECONDS: f64 = 1.0;
/// The length of one reading. Its frame time is the median, so the long frames of a scene load
/// do not move it.
const WINDOW_SECONDS: f64 = 2.0;
/// A reading needs this many frames, however long it takes.
const MIN_WINDOW_FRAMES: usize = 20;
/// A frame this long is a stall (a hidden tab, a blocked thread), not a rendering cost: it
/// discards the reading in progress.
const STALL_MS: f32 = 250.0;
/// The frame is over its target, and worth a lower rung, past this multiple of the target.
const OVER_TARGET: f32 = 1.1;
/// The frame is at its target up to this multiple of it. Between the two nothing changes.
const AT_TARGET: f32 = 1.05;
/// With the CPU side at this share of the frame or more, a lower rung is not tried.
const CPU_BOUND_SHARE: f32 = 0.85;
/// A lower rung is kept when the frame got shorter by the larger of these, in two readings.
const MIN_GAIN_MS: f32 = 1.5;
const MIN_GAIN_SHARE: f32 = 0.06;
/// A higher rung is kept when the frame got longer by no more than the larger of these.
const MAX_LOSS_MS: f32 = 0.75;
const MAX_LOSS_SHARE: f32 = 0.03;
/// The first hold after a trial that was undone; each further one doubles, up to the longest.
const FIRST_HOLD_SECONDS: f64 = 30.0;
const LONGEST_HOLD_SECONDS: f64 = 600.0;
/// How long the controller stays on a lower rung before the player is told: a descent stops on
/// several rungs on its way down, and the message names where it ended.
const ANNOUNCE_AFTER_SECONDS: f64 = 10.0;
/// A reading over the target on a rung a climb was just kept on, within this long of that climb,
/// takes the climb for a quiet stretch and not for a rung that fits: when the descent that
/// follows is kept with no headroom, the climb is undone and its hold doubles. Twice the first
/// hold, so the readings around a band of frame times between the two thresholds all fall inside.
const UNDONE_CLIMB_WINDOW_SECONDS: f64 = 2.0 * FIRST_HOLD_SECONDS;
/// How long the top rung must stay steady before a later descent is announced again. A rung
/// reached by a climb that is soon undone does not start the announcements over.
const ANNOUNCE_RESET_SECONDS: f64 = 60.0;
/// The wait between higher rungs while each one is kept.
const CLIMB_SECONDS: f64 = 5.0;
/// A kept lower rung with the frame under this share of its target has headroom: the next hold
/// before climbing back is at most [`CLIMB_SECONDS`], so a rung kept on a misleading reading is
/// left again quickly.
const HEADROOM: f32 = 0.9;
/// Where the display's refresh is not known (the web), frames pinned at one of these periods
/// (60, 75, 90, 100, 120, 144, 165 and 240 Hz), within [`REFRESH_TOLERANCE`] and with a spread
/// of at most [`PINNED_SPREAD`] of the median, are taken to be at the display's rate once a full
/// descent of the ladder in which no rung shortened the frame has left them there.
const REFRESH_PERIODS_HZ: [f32; 8] = [60.0, 75.0, 90.0, 100.0, 120.0, 144.0, 165.0, 240.0];
const REFRESH_TOLERANCE: f32 = 0.05;
const PINNED_SPREAD: f32 = 0.12;

/// What the controller is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// Reading the frame at the rung it has settled on.
    Steady,
    /// Trying lower rungs, from this rung and frame time, until one shortens the frame.
    TryingLower { from_steps: i32, from_ms: f32 },
    /// A lower rung shortened the frame once; one more reading decides whether it is kept, so a
    /// single quiet stretch does not settle the session on lower graphics.
    Confirming { from_steps: i32, from_ms: f32 },
    /// Trying one rung higher than the one that gave this frame time. `lowering_blocked`: the
    /// frame was over its target when the climb started, yet lowering was not possible (the CPU
    /// side is most of the frame, or a hold is running), so the rung says nothing about it.
    TryingHigher {
        from_ms: f32,
        lowering_blocked: bool,
    },
}

impl Phase {
    fn name(&self) -> &'static str {
        match self {
            Phase::Steady => "steady",
            Phase::TryingLower { .. } => "trying lower",
            Phase::Confirming { .. } => "confirming",
            Phase::TryingHigher { .. } => "trying higher",
        }
    }
}

/// A climb kept on its own merit: the rung it reached, when, and the higher hold as it was
/// before the climb reset it, so a climb undone later doubles from that hold.
#[derive(Clone, Copy, Debug)]
struct KeptClimb {
    rung: i32,
    at: f64,
    prior_hold_seconds: f64,
}

/// The top rung (the ladder's length less one; 0 is the lowest graphics) and the frame time to
/// reach.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Limits {
    ceiling_steps: i32,
    target_ms: f32,
    /// The display's refresh is known, so `target_ms` is already capped by it.
    refresh_known: bool,
}

/// The decisions, apart from the engine so a test can drive them with a clock and frame times.
#[derive(Debug)]
struct Controller {
    steps: i32,
    phase: Phase,
    frame_ms: Vec<f32>,
    cpu_ms: Vec<f32>,
    window_started: Option<f64>,
    settle_until: f64,
    lower_hold_until: f64,
    lower_hold_seconds: f64,
    higher_hold_until: f64,
    higher_hold_seconds: f64,
    /// The frame time the display is taken to hold frames to, learned where its refresh is not
    /// known; 0 until then.
    display_ms: f32,
    /// The spread of the reading a lowering trial started from.
    trial_spread: f32,
    /// A rung of the descent in progress shortened the frame at least once.
    descent_helped: bool,
    /// The highest rung reached by climbs kept only because lowering was blocked, which say
    /// nothing about whether the rung is affordable; cleared by a climb kept on its own merit.
    provisional_top: Option<i32>,
    /// The last climb kept on its own merit.
    kept_climb: Option<KeptClimb>,
    /// While a descent that started on the rung of a recent kept climb is under way: that climb.
    undoing_climb: Option<KeptClimb>,
    /// The target and the medians of the last completed reading; 0 before the first.
    last_target_ms: f32,
    last_frame_ms: f32,
    last_cpu_ms: f32,
}

impl Controller {
    /// Starts at the ceiling.
    fn new(ceiling_steps: i32) -> Self {
        Self {
            steps: ceiling_steps,
            phase: Phase::Steady,
            frame_ms: Vec::new(),
            cpu_ms: Vec::new(),
            window_started: None,
            settle_until: 0.0,
            lower_hold_until: 0.0,
            lower_hold_seconds: FIRST_HOLD_SECONDS,
            higher_hold_until: 0.0,
            higher_hold_seconds: FIRST_HOLD_SECONDS,
            display_ms: 0.0,
            trial_spread: 0.0,
            descent_helped: false,
            provisional_top: None,
            kept_climb: None,
            undoing_climb: None,
            last_target_ms: 0.0,
            last_frame_ms: 0.0,
            last_cpu_ms: 0.0,
        }
    }

    fn steps(&self) -> i32 {
        self.steps
    }

    fn phase(&self) -> Phase {
        self.phase
    }

    /// The frames of a pause (not in the world, the loading screen, an inactive viewport, an
    /// unfocused window) are not a measurement:
    /// the reading in progress is dropped and the next one waits for the frames to settle. A trial
    /// in progress ends on the rung it started from: its readings would compare two places.
    fn pause(&mut self, now: f64) {
        self.clear_window();
        match self.phase {
            Phase::Steady => {}
            Phase::TryingLower { from_steps, .. } | Phase::Confirming { from_steps, .. } => {
                self.steps = from_steps;
            }
            Phase::TryingHigher { .. } => self.steps -= 1,
        }
        self.phase = Phase::Steady;
        // the interrupted descent is not a verdict on the climb: a later one still undoes it
        if let Some(climb) = self.undoing_climb.take() {
            self.kept_climb = Some(climb);
        }
        self.settle_until = now + SETTLE_SECONDS;
    }

    /// Takes one frame's wall time and CPU time at `now` (seconds) and returns the rung to use.
    /// `cpu_ms` is the longer of the main world's and the render world's busy time. The ladder's
    /// length stays the same for the controller's life: a new ladder is a new controller.
    fn frame(&mut self, now: f64, frame_ms: f32, cpu_ms: f32, limits: Limits) -> i32 {
        if frame_ms > STALL_MS {
            self.clear_window();
            return self.steps;
        }
        if now < self.settle_until {
            return self.steps;
        }
        let started = *self.window_started.get_or_insert(now);
        self.frame_ms.push(frame_ms);
        self.cpu_ms.push(cpu_ms);
        if now - started < WINDOW_SECONDS || self.frame_ms.len() < MIN_WINDOW_FRAMES {
            return self.steps;
        }
        let frame = median(&mut self.frame_ms);
        // sorted by `median`
        let last = self.frame_ms.len() - 1;
        let spread = (self.frame_ms[last * 9 / 10] - self.frame_ms[last / 10]) / frame;
        let cpu = median(&mut self.cpu_ms);
        self.clear_window();
        self.last_target_ms = limits.target_ms;
        self.last_frame_ms = frame;
        self.last_cpu_ms = cpu;
        self.decide(now, frame, cpu, spread, limits);
        self.steps
    }

    fn decide(&mut self, now: f64, frame_ms: f32, cpu_ms: f32, spread: f32, limits: Limits) {
        if !limits.refresh_known {
            self.clear_display_rate(frame_ms);
        }
        // a target the display cannot reach is not one to lower graphics for
        let limits = Limits {
            target_ms: limits.target_ms.max(self.display_ms),
            ..limits
        };
        let at_target = frame_ms <= limits.target_ms * AT_TARGET;
        match self.phase {
            Phase::Steady => {
                let over_target = frame_ms > limits.target_ms * OVER_TARGET;
                let cpu_bound = cpu_ms >= frame_ms * CPU_BOUND_SHARE;
                if over_target && !cpu_bound && self.steps > 0 && now >= self.lower_hold_until {
                    let steps = self.steps;
                    self.undoing_climb = self.kept_climb.take().filter(|climb| {
                        climb.rung == steps && now - climb.at <= UNDONE_CLIMB_WINDOW_SECONDS
                    });
                    self.phase = Phase::TryingLower {
                        from_steps: self.steps,
                        from_ms: frame_ms,
                    };
                    self.trial_spread = spread;
                    self.descent_helped = false;
                    self.set_steps(self.steps - 1, now);
                } else if self.steps < limits.ceiling_steps && now >= self.higher_hold_until {
                    self.phase = Phase::TryingHigher {
                        from_ms: frame_ms,
                        lowering_blocked: over_target && (cpu_bound || now < self.lower_hold_until),
                    };
                    self.set_steps(self.steps + 1, now);
                }
            }
            Phase::TryingLower {
                from_steps,
                from_ms,
            } => {
                if helped(from_ms, frame_ms) || at_target {
                    self.descent_helped = true;
                    self.phase = Phase::Confirming {
                        from_steps,
                        from_ms,
                    };
                } else if self.lower_further(now, from_steps, from_ms)
                    && !limits.refresh_known
                    && !self.descent_helped
                {
                    self.learn_display_rate(from_ms, limits.target_ms);
                }
            }
            Phase::Confirming {
                from_steps,
                from_ms,
            } => {
                if helped(from_ms, frame_ms) || at_target {
                    self.phase = Phase::Steady;
                    self.lower_hold_seconds = FIRST_HOLD_SECONDS;
                    let provisional_top = self.provisional_top.take();
                    let undone_climb = self.undoing_climb.take();
                    let no_headroom = frame_ms > limits.target_ms * HEADROOM;
                    if (provisional_top.is_some_and(|top| self.steps < top) && no_headroom)
                        || undone_climb.is_some()
                    {
                        // lowering worked below a rung a climb had kept: with no headroom for a
                        // provisional climb, or at all for a climb kept on its own merit (it
                        // already failed within the window), that climb is undone, and the hold
                        // doubles from what it was before the climb reset it
                        let hold = undone_climb
                            .map_or(0.0, |climb| climb.prior_hold_seconds)
                            .max(self.higher_hold_seconds);
                        self.higher_hold_until = now + hold;
                        self.higher_hold_seconds = (hold * 2.0).min(LONGEST_HOLD_SECONDS);
                    } else {
                        let hold = if frame_ms <= limits.target_ms * HEADROOM {
                            self.higher_hold_seconds.min(CLIMB_SECONDS)
                        } else {
                            self.higher_hold_seconds
                        };
                        self.higher_hold_until = now + hold;
                    }
                } else {
                    // Confirming follows a rung that helped, so this descent cannot show the
                    // display's rate
                    self.lower_further(now, from_steps, from_ms);
                }
            }
            Phase::TryingHigher {
                from_ms,
                lowering_blocked,
            } => {
                self.phase = Phase::Steady;
                // A climb that leaves the frame over its target is not kept, however small its
                // loss: kept climbs would otherwise walk up to the ceiling and back down forever.
                // Where lowering was blocked the frame is long for a reason the rungs do not
                // change, so a small loss is enough; else the session would stay lowered.
                let loss_small = frame_ms - from_ms <= MAX_LOSS_MS.max(from_ms * MAX_LOSS_SHARE);
                let kept_on_merit =
                    at_target || (loss_small && frame_ms <= limits.target_ms * OVER_TARGET);
                if kept_on_merit {
                    let prior_hold_seconds = self
                        .kept_climb
                        .filter(|climb| now - climb.at <= UNDONE_CLIMB_WINDOW_SECONDS)
                        .map_or(self.higher_hold_seconds, |climb| {
                            climb.prior_hold_seconds.max(self.higher_hold_seconds)
                        });
                    self.kept_climb = Some(KeptClimb {
                        rung: self.steps,
                        at: now,
                        prior_hold_seconds,
                    });
                    self.higher_hold_seconds = FIRST_HOLD_SECONDS;
                    self.higher_hold_until = now + CLIMB_SECONDS;
                    self.provisional_top = None;
                } else if loss_small && lowering_blocked {
                    // Kept for now: the hold is not reset, and a later descent that ends below
                    // this rung undoes the climb.
                    self.higher_hold_until = now + CLIMB_SECONDS;
                    self.provisional_top = Some(self.provisional_top.unwrap_or(0).max(self.steps));
                    self.kept_climb = None;
                } else {
                    self.kept_climb = None;
                    self.set_steps(self.steps - 1, now);
                    self.higher_hold_until = now + self.higher_hold_seconds;
                    self.higher_hold_seconds =
                        (self.higher_hold_seconds * 2.0).min(LONGEST_HOLD_SECONDS);
                }
            }
        }
    }

    /// Where the display's refresh is not known: a frame pinned at a common refresh period and
    /// over the target, that a full descent of the ladder did not shorten, is taken as the
    /// display's rate, which lowering graphics cannot beat. (A frame on every second refresh of a
    /// faster display looks the same until a lower rung moves it, so the descent comes first.)
    fn learn_display_rate(&mut self, frame_ms: f32, target_ms: f32) {
        let pinned = REFRESH_PERIODS_HZ
            .iter()
            .any(|hz| (frame_ms * hz / 1000.0 - 1.0).abs() <= REFRESH_TOLERANCE);
        if self.display_ms == 0.0
            && frame_ms > target_ms * OVER_TARGET
            && pinned
            && self.trial_spread <= PINNED_SPREAD
        {
            self.display_ms = frame_ms;
        }
    }

    /// A later frame clearly shorter than the learned period shows the display is faster.
    fn clear_display_rate(&mut self, frame_ms: f32) {
        if self.display_ms > 0.0 && frame_ms < self.display_ms * (1.0 - REFRESH_TOLERANCE) {
            self.display_ms = 0.0;
        }
    }

    /// The rung on trial did not help: the next lower one, or back to where the trial started
    /// at the bottom of the ladder, with a hold before the next trial. Returns whether the trial
    /// went back, having tried every rung.
    fn lower_further(&mut self, now: f64, from_steps: i32, from_ms: f32) -> bool {
        if self.steps > 0 {
            self.phase = Phase::TryingLower {
                from_steps,
                from_ms,
            };
            self.set_steps(self.steps - 1, now);
            false
        } else {
            self.phase = Phase::Steady;
            self.undoing_climb = None;
            self.set_steps(from_steps, now);
            self.lower_hold_until = now + self.lower_hold_seconds;
            self.lower_hold_seconds = (self.lower_hold_seconds * 2.0).min(LONGEST_HOLD_SECONDS);
            true
        }
    }

    fn set_steps(&mut self, steps: i32, now: f64) {
        self.steps = steps;
        self.settle_until = now + SETTLE_SECONDS;
    }

    fn clear_window(&mut self) {
        self.frame_ms.clear();
        self.cpu_ms.clear();
        self.window_started = None;
    }
}

/// Measured from the rung the trial started at: with frames that snap to the display's refresh,
/// one rung alone may change nothing.
fn helped(from_ms: f32, frame_ms: f32) -> bool {
    from_ms - frame_ms >= MIN_GAIN_MS.max(from_ms * MIN_GAIN_SHARE)
}

fn median(values: &mut [f32]) -> f32 {
    values.sort_unstable_by(f32::total_cmp);
    values[values.len() / 2]
}

pub(crate) struct AutoGraphicsPlugin;

impl Plugin for AutoGraphicsPlugin {
    fn build(&self, app: &mut App) {
        // `SamplingPause` is written by the frame inputs; without them nothing pauses
        app.init_resource::<AutoGraphicsState>()
            .init_resource::<SamplingPause>()
            .add_plugins(AutoGraphicsStreamPlugin)
            .add_systems(Update, auto_adjust_graphics)
            .add_console_command::<AutoGraphicsStateCommand, _>(auto_graphics_state)
            .add_console_command::<AutoGraphicsNoticeCommand, _>(auto_graphics_notice)
            .add_debug_section(DebugSection {
                title: "Auto Graphics",
                query: "/auto_graphics_state",
                fields: &[
                    ("Enabled", "enabled"),
                    ("Stopped by", "stopped"),
                    ("Phase", "phase"),
                    ("Rung", "rung"),
                    ("Rungs", "rungs"),
                    ("Shadows", "shadows"),
                    ("Render scale", "renderScale"),
                    ("Bloom", "bloom"),
                    ("Target frame ms", "targetMs"),
                    ("Frame ms (median)", "frameMs"),
                    ("CPU ms (median)", "cpuMs"),
                    ("Display ms (0: not learned)", "displayMs"),
                    ("Lower hold left (s)", "lowerHoldSeconds"),
                    ("Higher hold left (s)", "higherHoldSeconds"),
                    ("Messages raised", "notices"),
                ],
                actions: &[("Raise sample message", "/auto_graphics_notice")],
                inputs: &[],
            });
    }
}

/// The rungs from the lowest graphics (index 0) to the player's own settings (the last), for the
/// player's settings: only what the player has on is turned off, and the render scale goes down
/// from the player's Render Resolution.
fn ladder(graphics: &GraphicsSettings) -> Vec<AutoGraphics> {
    let mut rungs = vec![AutoGraphics::default()];
    let mut rung = AutoGraphics::default();
    if graphics.shadow_settings != ShadowSetting::Off {
        rung.shadows = Some(ShadowSetting::Off);
        rungs.push(rung);
    }
    let floor = GraphicsSettings::MIN_PLAYER_RENDER_SCALE_STEPS;
    for steps in (floor..graphics.render_scale_steps()).rev() {
        rung.render_scale = Some(steps as f32 / GraphicsSettings::RENDER_SCALE_STEPS as f32);
        rungs.push(rung);
    }
    if graphics.bloom != BloomSetting::Off {
        rung.bloom = Some(BloomSetting::Off);
        rungs.push(rung);
    }
    rungs.reverse();
    rungs
}

/// Auto Graphics while it runs: the controller over the ladder built from the player's settings.
#[derive(Resource, Default)]
struct AutoGraphicsState {
    running: Option<Running>,
}

/// The player's settings the ladder and the rungs in effect are built from.
#[derive(Clone, Copy, PartialEq)]
struct LadderInputs {
    shadows: ShadowSetting,
    render_scale_steps: i32,
    bloom: BloomSetting,
}

impl LadderInputs {
    fn of(graphics: &GraphicsSettings) -> Self {
        Self {
            shadows: graphics.shadow_settings,
            render_scale_steps: graphics.render_scale_steps(),
            bloom: graphics.bloom,
        }
    }
}

struct Running {
    inputs: LadderInputs,
    ladder: Vec<AutoGraphics>,
    controller: Controller,
    /// The lowest rung announced since the player's own settings were last in effect.
    announced: i32,
    /// When the controller last settled, and on which rung.
    settled: Option<(f64, i32)>,
}

impl AutoGraphicsState {
    fn phase(&self) -> Option<Phase> {
        self.running
            .as_ref()
            .map(|running| running.controller.phase())
    }

    /// The rung in use and the number of rungs, while running.
    fn rung(&self) -> Option<(usize, usize)> {
        self.running
            .as_ref()
            .map(|running| (running.controller.steps() as usize, running.ladder.len()))
    }
}

/// The frame time the controller aims for: the paced frame rate's, and with no cap (Max, or 0)
/// the monitor's when it is known, else 60 fps.
fn target_frame_ms(
    session: &SessionGraphics,
    config: &AppConfig,
    refresh_hz: Option<usize>,
) -> f32 {
    let shown = SessionGraphics::shown_fps(Some(session), config, refresh_hz);
    let fps = if shown == 0 || shown >= UNCAPPED_FPS {
        // `refresh_hz` is the monitor's rate rounded up past it
        refresh_hz.map_or(60, |hz| hz.saturating_sub(1))
    } else {
        shown
    };
    1000.0 / fps.max(1) as f32
}

/// Whether to tell the player of a lower rung, and the lowest rung announced afterwards. The
/// message is raised once the controller has stayed on a rung below the last announced one for
/// [`ANNOUNCE_AFTER_SECONDS`]. The top rung starts over (the player's own settings are back in
/// effect) once it has stayed steady for [`ANNOUNCE_RESET_SECONDS`]; the trial of the top rung
/// does not, nor does a short stay on it, since those only return to a rung that was already
/// announced.
fn announce_rule(
    announced: i32,
    steps: i32,
    ceiling_steps: i32,
    phase: Phase,
    settled_seconds: Option<f64>,
) -> (bool, i32) {
    if steps == ceiling_steps && phase == Phase::Steady {
        let held = settled_seconds.is_some_and(|seconds| seconds >= ANNOUNCE_RESET_SECONDS);
        return (false, if held { steps } else { announced });
    }
    if steps < announced && settled_seconds.is_some_and(|seconds| seconds >= ANNOUNCE_AFTER_SECONDS)
    {
        (true, steps)
    } else {
        (false, announced)
    }
}

/// Keeps when the controller settled on its rung: unset while it is trying, restarted when the
/// rung changes. Returns the seconds it has been settled.
fn track_settled(
    settled: &mut Option<(f64, i32)>,
    phase: Phase,
    steps: i32,
    now: f64,
) -> Option<f64> {
    if phase != Phase::Steady {
        *settled = None;
    } else if settled.is_none_or(|(_, rung)| rung != steps) {
        *settled = Some((now, steps));
    }
    settled.map(|(since, _)| now - since)
}

/// Feeds the controller the previous frame and writes its rung into `SessionGraphics::auto`. The
/// setting being off, or a host's session render scale, stops it and gives the player's settings
/// back; it starts again from the top of the ladder.
fn auto_adjust_graphics(
    time: Res<Time<Real>>,
    config: Res<AppConfig>,
    mut session: ResMut<SessionGraphics>,
    breakdown: Res<FrameTimeBreakdown>,
    scene_loop: Option<Res<SceneLoopTiming>>,
    sampling_pause: Res<SamplingPause>,
    mut state: ResMut<AutoGraphicsState>,
    mut notices: EventWriter<AutoGraphicsRaised>,
) {
    if !config.graphics.auto_graphics || session.render_scale.is_some() {
        if state.running.is_some() {
            state.running = None;
        }
        if session.auto.is_adjusted() {
            session.auto = AutoGraphics::default();
        }
        return;
    }
    if sampling_pause.0 == Some(SamplingPausedReason::NotInWorld) {
        // signed out, held before the world or without a realm: what shows there (the lobby
        // stage) has the player's graphics, and the next world starts from them
        if state.running.is_some() {
            state.running = None;
        }
        if session.auto.is_adjusted() {
            session.auto = AutoGraphics::default();
        }
        return;
    }
    if state.running.is_none() || config.is_changed() {
        let inputs = LadderInputs::of(&config.graphics);
        if state
            .running
            .as_ref()
            .is_none_or(|running| running.inputs != inputs)
        {
            // the player changed a setting the ladder is built from: start from their settings
            let ladder = ladder(&config.graphics);
            let top = ladder.len() as i32 - 1;
            let mut controller = Controller::new(top);
            // the frames where the player's graphics come back are not a measurement
            controller.pause(time.elapsed_secs_f64());
            state.running = Some(Running {
                inputs,
                ladder,
                controller,
                announced: top,
                settled: None,
            });
            // the player's settings are in effect from here, also while a pause skips the rest
            if session.auto.is_adjusted() {
                session.auto = AutoGraphics::default();
            }
        }
    }
    let now = time.elapsed_secs_f64();
    if sampling_pause.0.is_some() {
        let running = state.running.as_mut().unwrap();
        running.controller.pause(now);
        // a trial the pause ended leaves its rung
        let rung = running.ladder[running.controller.steps() as usize];
        if session.auto != rung {
            session.auto = rung;
        }
        return;
    }
    let refresh_hz = scene_loop.and_then(|timing| timing.refresh_hz);
    let target_ms = target_frame_ms(&session, &config, refresh_hz);
    // The longer of the main world's schedules less the limiter's sleep (which is inside them and
    // is not work) and the render world's CPU time: how long the busiest thread works in a
    // frame, from the last frame's timers. The breakdown's `cpu_busy_ms` is another figure, used
    // only to classify the bottleneck: the smoothed whole frame less the waits that pace it (the
    // limiter's sleep, or on the web the app loop's idle time and the render handoff wait), so it
    // also counts main-thread time outside the schedules.
    let cpu_ms = (breakdown.main_world_schedules_ms - breakdown.frame_limiter_sleep_ms)
        .max(breakdown.render_world_cpu_ms);
    let frame_ms = time.delta_secs_f64() as f32 * 1000.0;
    let running = state.running.as_mut().unwrap();
    let limits = Limits {
        ceiling_steps: running.ladder.len() as i32 - 1,
        target_ms,
        refresh_known: refresh_hz.is_some(),
    };
    let steps = running.controller.frame(now, frame_ms, cpu_ms, limits);
    let rung = running.ladder[steps as usize];
    let settled_seconds =
        track_settled(&mut running.settled, running.controller.phase(), steps, now);
    let (announce, announced) = announce_rule(
        running.announced,
        steps,
        limits.ceiling_steps,
        running.controller.phase(),
        settled_seconds,
    );
    running.announced = announced;
    if announce {
        notices.write(AutoGraphicsRaised {
            adjusted: rung,
            sample: false,
        });
    }
    if session.auto != rung {
        session.auto = rung;
    }
}

/// Read Auto Graphics: `enabled`, `phase` (`off`, `steady`, `trying lower`, `confirming`,
/// `trying higher`), `rung` and `rungs` (0 is the lowest graphics, the last the player's own), what
/// is lowered (`shadows`, `renderScale`, `bloom`: `null` while the player's own setting is in
/// effect), the last reading (`targetMs`, `frameMs` and `cpuMs`, the frame and CPU medians, and
/// `displayMs`, the display's frame time, 0 until learned), `stopped` (`"hostRenderScale"` while a
/// host's session render scale keeps the controller off with the setting on, else `null`), the
/// seconds left of the holds before another lower or higher trial (`lowerHoldSeconds`,
/// `higherHoldSeconds`) and `notices`, the number of messages the controller raised this session
/// (the sample message is not counted).
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/auto_graphics_state")]
struct AutoGraphicsStateCommand;

fn auto_graphics_state(
    mut cmd: ConsoleCommand<AutoGraphicsStateCommand>,
    time: Res<Time<Real>>,
    config: Res<AppConfig>,
    session: Res<SessionGraphics>,
    state: Res<AutoGraphicsState>,
    streams: Res<AutoGraphicsStreams>,
) {
    let Some(Ok(_)) = cmd.take() else { return };
    let (rung, rungs) = state.rung().unzip();
    let controller = state.running.as_ref().map(|running| &running.controller);
    let now = time.elapsed_secs_f64();
    let remaining = |until: f64| (until - now).max(0.0);
    cmd.reply_ok(
        serde_json::json!({
            "enabled": config.graphics.auto_graphics,
            "stopped": (config.graphics.auto_graphics && session.render_scale.is_some())
                .then_some("hostRenderScale"),
            "phase": state.phase().map_or("off", |phase| phase.name()),
            "rung": rung,
            "rungs": rungs,
            "shadows": session.auto.shadows.map(|s| format!("{s:?}")),
            "renderScale": session.auto.render_scale,
            "bloom": session.auto.bloom.map(|b| format!("{b:?}")),
            "targetMs": controller.map(|c| c.last_target_ms),
            "frameMs": controller.map(|c| c.last_frame_ms),
            "cpuMs": controller.map(|c| c.last_cpu_ms),
            "displayMs": controller.map(|c| c.display_ms),
            "lowerHoldSeconds": controller.map(|c| remaining(c.lower_hold_until)),
            "higherHoldSeconds": controller.map(|c| remaining(c.higher_hold_until)),
            "notices": streams.raised,
        })
        .to_string(),
    );
}

/// Raise the Auto Graphics message without changing any setting, as if graphics had been lowered
/// to shadows off and 70% render resolution, for checking the HUD.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/auto_graphics_notice")]
struct AutoGraphicsNoticeCommand;

fn auto_graphics_notice(
    mut cmd: ConsoleCommand<AutoGraphicsNoticeCommand>,
    mut notices: EventWriter<AutoGraphicsRaised>,
) {
    let Some(Ok(_)) = cmd.take() else { return };
    notices.write(AutoGraphicsRaised {
        adjusted: AutoGraphics {
            shadows: Some(ShadowSetting::Off),
            render_scale: Some(0.7),
            bloom: None,
        },
        sample: true,
    });
    cmd.reply_ok("raised");
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        ceiling_steps: 10,
        target_ms: 1000.0 / 60.0,
        refresh_known: true,
    };

    /// Runs the controller until `until` seconds with the frame and CPU time `cost` gives each
    /// scale, and returns the lowest scale it used.
    fn run(
        controller: &mut Controller,
        now: &mut f64,
        until: f64,
        cost: impl Fn(i32) -> (f32, f32),
    ) -> i32 {
        let mut lowest = controller.steps();
        while *now < until {
            let (frame_ms, cpu_ms) = cost(controller.steps());
            *now += f64::from(frame_ms) / 1000.0;
            lowest = lowest.min(controller.frame(*now, frame_ms, cpu_ms, LIMITS));
        }
        lowest
    }

    #[test]
    fn settles_on_the_highest_scale_that_reaches_the_target() {
        // 8 ms that do not depend on the scale, 24 ms of pixels at 100%: 60% is the first
        // scale at the target (16.6 ms), 70% is not (19.8 ms)
        let cost = |steps: i32| (8.0 + 24.0 * (steps as f32 / 10.0).powi(2), 8.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        run(&mut controller, &mut now, 40.0, cost);
        assert_eq!((controller.steps(), controller.phase()), (6, Phase::Steady));
        // the trial of 70% that follows is undone
        run(&mut controller, &mut now, 70.0, cost);
        assert_eq!((controller.steps(), controller.phase()), (6, Phase::Steady));
    }

    #[test]
    fn small_climbs_that_leave_the_frame_over_target_do_not_oscillate() {
        // each rung is worth 0.5 ms, under the loss a climb may cost: 6 is the last rung under
        // 1.1 times the target, and a climb to 7 is undone with a doubling hold
        let cost = |steps: i32| (20.0 - 0.5 * (10 - steps) as f32, 4.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let mut changes = 0;
        let mut previous = controller.steps();
        while now < 600.0 {
            let (frame_ms, cpu_ms) = cost(controller.steps());
            now += f64::from(frame_ms) / 1000.0;
            let steps = controller.frame(now, frame_ms, cpu_ms, LIMITS);
            if steps != previous {
                changes += 1;
                previous = steps;
            }
        }
        // the descent and a climb take about ten changes, and the undone trials at 30, 60, 120,
        // 240 and 480 s two each; kept climbs over the target would change a rung every few
        // seconds
        assert!(changes <= 40, "{changes} changes of rung");
        let mut guard = 0;
        while controller.phase() != Phase::Steady && guard < 1000 {
            let (frame_ms, cpu_ms) = cost(controller.steps());
            now += f64::from(frame_ms) / 1000.0;
            controller.frame(now, frame_ms, cpu_ms, LIMITS);
            guard += 1;
        }
        assert_eq!(controller.phase(), Phase::Steady);
        assert!(controller.steps() < 10);
    }

    #[test]
    fn a_session_lowered_for_the_gpu_returns_to_the_ceiling_when_the_frame_turns_cpu_bound() {
        let heavy = |steps: i32| (8.0 + 24.0 * (steps as f32 / 10.0).powi(2), 8.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        run(&mut controller, &mut now, 40.0, heavy);
        assert_eq!(controller.steps(), 6);
        // long for a reason the rungs do not change: climbs are kept, not undone
        run(&mut controller, &mut now, 200.0, |_| (30.0, 28.0));
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
    }

    #[test]
    fn a_frame_that_is_cpu_bound_only_on_the_lowest_rungs_does_not_cycle() {
        // 17 ms of CPU and 19 ms plus half a millisecond a rung: the lowest rungs are CPU-bound,
        // so the climbs from them are kept on a small loss, and the descent that follows from
        // the first rung that is not CPU-bound undoes them with a doubling hold
        let cost = |steps: i32| (19.0 + 0.5 * steps as f32, 17.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let mut changes = 0;
        let mut previous = controller.steps();
        while now < 1200.0 {
            let (frame_ms, cpu_ms) = cost(controller.steps());
            now += f64::from(frame_ms) / 1000.0;
            let steps = controller.frame(now, frame_ms, cpu_ms, LIMITS);
            if steps != previous {
                changes += 1;
                previous = steps;
            }
        }
        // the first descent about a dozen changes, then a cycle of about six at holds of 30, 60,
        // 120, 240 and 480 s; without the doubling there is a cycle every minute or so
        assert!(changes <= 80, "{changes} changes of rung");
    }

    #[test]
    fn leaves_a_cpu_bound_frame_alone() {
        let mut controller = Controller::new(10);
        let lowest = run(&mut controller, &mut 0.0, 120.0, |_| (30.0, 28.0));
        assert_eq!(lowest, 10);
    }

    #[test]
    fn undoes_a_trial_that_did_not_shorten_the_frame() {
        // long for a reason the CPU timers do not show and the scale does not change
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let lowest = run(&mut controller, &mut now, 40.0, |_| (30.0, 10.0));
        assert_eq!(lowest, 0);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
    }

    #[test]
    fn follows_frames_that_snap_to_the_refresh() {
        // four refreshes of a 120 Hz display above 50%, three at it: no single step from 100%
        // changes the frame
        let cost = |steps: i32| (if steps > 5 { 33.3 } else { 25.0 }, 10.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        run(&mut controller, &mut now, 40.0, cost);
        assert_eq!((controller.steps(), controller.phase()), (5, Phase::Steady));
        // the rungs below 50% do not shorten the frame either: trials of them are undone, so
        // whenever the controller is steady it is back at 50%
        while now < 300.0 {
            let until = now + 0.1;
            run(&mut controller, &mut now, until, cost);
            if controller.phase() == Phase::Steady {
                assert_eq!(controller.steps(), 5, "steady at {now:.1} s");
            }
        }
    }

    #[test]
    fn climbs_back_when_the_frame_gets_cheap() {
        let heavy = |steps: i32| (8.0 + 24.0 * (steps as f32 / 10.0).powi(2), 8.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        run(&mut controller, &mut now, 40.0, heavy);
        assert_eq!(controller.steps(), 6);
        run(&mut controller, &mut now, 200.0, |_| (16.6, 8.0));
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
    }

    #[test]
    fn ignores_stalls() {
        let mut controller = Controller::new(10);
        let lowest = run(&mut controller, &mut 0.0, 60.0, |_| (300.0, 10.0));
        assert_eq!(lowest, 10);
    }

    #[test]
    fn a_pause_drops_the_reading_in_progress() {
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let mut unpaused = Controller::new(10);
        let mut unpaused_now = 0.0;
        // 1.9 s of a slow reading, then a pause: the window starts again afterwards
        let slow = |_| (30.0, 10.0);
        run(&mut controller, &mut now, 1.9, slow);
        run(&mut unpaused, &mut unpaused_now, 1.9, slow);
        controller.pause(now);
        // past the point where the reading would have closed without the pause
        run(&mut controller, &mut now, 2.6, slow);
        run(&mut unpaused, &mut unpaused_now, 2.6, slow);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
        assert!(matches!(unpaused.phase(), Phase::TryingLower { .. }));
    }

    #[test]
    fn a_pause_ends_a_descent_on_the_rung_it_started_from() {
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        run(&mut controller, &mut now, 3.5, |_| (30.0, 10.0));
        assert!(matches!(controller.phase(), Phase::TryingLower { .. }));
        assert!(controller.steps() < 10);
        controller.pause(now);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
    }

    #[test]
    fn a_pause_ends_a_confirmation_on_the_rung_the_trial_started_from() {
        let heavy = |steps: i32| (8.0 + 24.0 * (steps as f32 / 10.0).powi(2), 8.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let from_steps = loop {
            let until = now + 0.1;
            run(&mut controller, &mut now, until, heavy);
            if let Phase::Confirming { from_steps, .. } = controller.phase() {
                break from_steps;
            }
            assert!(now < 60.0, "no confirmation");
        };
        assert!(controller.steps() < from_steps);
        controller.pause(now);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (from_steps, Phase::Steady)
        );
    }

    #[test]
    fn a_pause_ends_a_climb_trial_on_the_rung_below() {
        let heavy = |steps: i32| (8.0 + 24.0 * (steps as f32 / 10.0).powi(2), 8.0);
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        run(&mut controller, &mut now, 40.0, heavy);
        while !matches!(controller.phase(), Phase::TryingHigher { .. }) {
            let until = now + 0.1;
            run(&mut controller, &mut now, until, |_| (14.0, 8.0));
            assert!(now < 400.0, "no climb trial");
        }
        let trial = controller.steps();
        controller.pause(now);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (trial - 1, Phase::Steady)
        );
    }

    #[test]
    fn a_pause_keeps_the_climb_a_descent_was_undoing() {
        let mut controller = Controller::new(10);
        controller.steps = 6;
        controller.kept_climb = Some(KeptClimb {
            rung: 6,
            at: 0.0,
            prior_hold_seconds: 60.0,
        });
        let mut now = 0.0;
        // slow frames on the climbed rung start a descent that undoes the climb
        while !matches!(controller.phase(), Phase::TryingLower { .. }) {
            let until = now + 0.1;
            run(&mut controller, &mut now, until, |_| (30.0, 8.0));
            assert!(now < 20.0, "no descent");
        }
        assert!(controller.kept_climb.is_none());
        controller.pause(now);
        let climb = controller.kept_climb.expect("the climb is kept");
        assert_eq!((climb.rung, climb.prior_hold_seconds), (6, 60.0));
    }

    #[test]
    fn a_top_rung_that_reads_across_the_band_does_not_cycle_or_repeat_notices() {
        // the top rung reads 17.4 ms (at the 60 fps target) or 18.5 ms (over it) in turn, every
        // rung below it 15.5 ms (no headroom) or 14.0 ms (headroom): a kept climb is followed by
        // a descent each time, with a hold that doubles, and the player is told once
        for lower_ms in [15.5, 14.0] {
            top_rung_across_the_band(lower_ms);
        }
    }

    fn top_rung_across_the_band(lower_ms: f32) {
        let cost = |steps: i32, now: f64| {
            let top = if (now / 20.0) as i64 % 2 == 0 {
                17.4
            } else {
                18.5
            };
            (if steps == 10 { top } else { lower_ms }, 4.0)
        };
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let mut changes = 0;
        let mut previous = controller.steps();
        let mut announced = 10;
        let mut settled = None;
        let mut notices = 0;
        while now < 1200.0 {
            let (frame_ms, cpu_ms) = cost(controller.steps(), now);
            now += f64::from(frame_ms) / 1000.0;
            let steps = controller.frame(now, frame_ms, cpu_ms, LIMITS);
            if steps != previous {
                changes += 1;
                previous = steps;
            }
            let settled_seconds = track_settled(&mut settled, controller.phase(), steps, now);
            let (announce, now_announced) = announce_rule(
                announced,
                steps,
                LIMITS.ceiling_steps,
                controller.phase(),
                settled_seconds,
            );
            announced = now_announced;
            notices += usize::from(announce);
        }
        // a cycle of two changes at holds of 30, 60, 120, 240 and 480 s; without the doubling
        // there is one about every 45 s
        assert!(
            changes <= 30,
            "{changes} changes of rung with the lower rungs at {lower_ms} ms"
        );
        assert!(
            notices <= 2,
            "{notices} notices with the lower rungs at {lower_ms} ms"
        );
    }

    #[test]
    fn frames_pinned_at_an_unknown_display_rate_are_at_target_after_a_descent_that_did_not_help() {
        // a 60 Hz display behind a target of 144 fps, refresh not known: every rung is tried
        // once, none shortens the frame, and nothing is tried again after
        let web = Limits {
            target_ms: 1000.0 / 144.0,
            refresh_known: false,
            ..LIMITS
        };
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let mut lowest = 10;
        while now < 60.0 {
            now += 1.0 / 60.0;
            lowest = lowest.min(controller.frame(now, 16.67, 8.0, web));
        }
        assert_eq!(lowest, 0);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
        while now < 300.0 {
            now += 1.0 / 60.0;
            assert_eq!(controller.frame(now, 16.67, 8.0, web), 10, "at {now:.1} s");
            assert_eq!(controller.phase(), Phase::Steady);
        }
    }

    #[test]
    fn a_descent_in_which_a_rung_helped_once_learns_no_display_rate() {
        // a 120 Hz display at a steady 16.67 ms: the lowest rung reads 8.4 ms once, then 16.67 ms
        // again, so the descent fails, but the period is not the display's and later trials go on
        let web = Limits {
            target_ms: 1000.0 / 120.0,
            refresh_known: false,
            ..LIMITS
        };
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        let mut at_lowest = 0.0;
        let mut back_at_top = None;
        let mut tried_again = false;
        while now < 200.0 {
            let frame_ms = if controller.steps() == 0 && at_lowest < 3.5 {
                8.4
            } else {
                16.67
            };
            if controller.steps() == 0 {
                at_lowest += f64::from(frame_ms) / 1000.0;
            }
            now += f64::from(frame_ms) / 1000.0;
            let steps = controller.frame(now, frame_ms, 4.0, web);
            if at_lowest > 0.0 && steps == 10 && back_at_top.is_none() {
                back_at_top = Some(now);
            }
            if back_at_top.is_some() && steps < 10 {
                tried_again = true;
            }
        }
        assert!(at_lowest > 0.0, "the descent reached the lowest rung");
        assert!(
            back_at_top.is_some(),
            "the failed descent went back to the top"
        );
        assert!(tried_again, "a later trial lowered graphics again");
    }

    #[test]
    fn a_frame_on_every_second_refresh_of_a_faster_display_is_lowered_for() {
        // 33.3 ms on a 120 Hz display falls to 16.67 ms once the scale is low enough
        let web = Limits {
            target_ms: 1000.0 / 120.0,
            refresh_known: false,
            ..LIMITS
        };
        let mut controller = Controller::new(10);
        let mut now = 0.0;
        while now < 40.0 {
            let frame_ms = if controller.steps() > 5 { 16.67 } else { 8.33 };
            now += f64::from(frame_ms) / 1000.0;
            controller.frame(now, frame_ms, 4.0, web);
        }
        assert_eq!((controller.steps(), controller.phase()), (5, Phase::Steady));
    }

    #[test]
    fn a_failed_trial_of_the_top_rung_raises_no_second_notice() {
        let top = 5;
        let steady = Phase::Steady;
        let trying = Phase::TryingHigher {
            from_ms: 20.0,
            lowering_blocked: false,
        };
        // settled on the rung below the top: announced once
        assert_eq!(
            announce_rule(top, 4, top, steady, Some(ANNOUNCE_AFTER_SECONDS)),
            (true, 4)
        );
        // the trial of the top rung, which fails and returns to the rung announced already
        assert_eq!(announce_rule(4, top, top, trying, None), (false, 4));
        assert_eq!(
            announce_rule(4, 4, top, steady, Some(ANNOUNCE_AFTER_SECONDS)),
            (false, 4)
        );
    }

    #[test]
    fn a_kept_climb_to_the_top_rung_and_a_later_drop_raise_a_notice() {
        let top = 5;
        // a short stay on the top rung leaves what was announced
        assert_eq!(
            announce_rule(
                4,
                top,
                top,
                Phase::Steady,
                Some(ANNOUNCE_RESET_SECONDS - 1.0)
            ),
            (false, 4)
        );
        assert_eq!(
            announce_rule(4, top, top, Phase::Steady, Some(ANNOUNCE_RESET_SECONDS)),
            (false, top)
        );
        assert_eq!(
            announce_rule(top, 4, top, Phase::Steady, Some(ANNOUNCE_AFTER_SECONDS)),
            (true, 4)
        );
        // not before the rung has held
        assert_eq!(
            announce_rule(top, 4, top, Phase::Steady, Some(1.0)),
            (false, top)
        );
    }

    #[test]
    fn the_ladder_turns_off_shadows_then_lowers_the_scale_then_turns_off_bloom() {
        let graphics = GraphicsSettings {
            shadow_settings: ShadowSetting::Low,
            render_scale: 1.0,
            bloom: BloomSetting::On,
            ..Default::default()
        };
        let rungs = ladder(&graphics);
        assert_eq!(rungs.len(), 8);
        assert_eq!(rungs[7], AutoGraphics::default());
        let shadows_off = AutoGraphics {
            shadows: Some(ShadowSetting::Off),
            ..Default::default()
        };
        assert_eq!(rungs[6], shadows_off);
        assert_eq!(
            rungs[5],
            AutoGraphics {
                render_scale: Some(0.9),
                ..shadows_off
            }
        );
        assert_eq!(
            rungs[0],
            AutoGraphics {
                shadows: Some(ShadowSetting::Off),
                render_scale: Some(0.5),
                bloom: Some(BloomSetting::Off),
            }
        );
    }

    #[test]
    fn the_ladder_only_lowers_what_the_player_has_on() {
        let graphics = GraphicsSettings {
            shadow_settings: ShadowSetting::Off,
            render_scale: 0.6,
            bloom: BloomSetting::Off,
            ..Default::default()
        };
        assert_eq!(
            ladder(&graphics),
            vec![
                AutoGraphics {
                    render_scale: Some(0.5),
                    ..Default::default()
                },
                AutoGraphics::default(),
            ]
        );
    }

    /// An app with Auto Graphics on, all the graphics a ladder lowers on, and a rung lowered.
    fn lowered_app() -> App {
        use bevy::time::{TimePlugin, TimeUpdateStrategy};
        use std::time::Duration;

        let mut config = AppConfig::default();
        config.graphics.auto_graphics = true;
        config.graphics.shadow_settings = ShadowSetting::Low;
        config.graphics.bloom = BloomSetting::On;
        config.graphics.render_scale = 1.0;
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                40,
            )))
            .insert_resource(config)
            .init_resource::<SessionGraphics>()
            .init_resource::<SamplingPause>()
            .init_resource::<AutoGraphicsState>()
            .insert_resource(FrameTimeBreakdown {
                whole_frame_wall_ms: 0.0,
                main_world_schedules_ms: 0.0,
                scene_runtime_loop_ms: 0.0,
                frame_limiter_sleep_ms: 0.0,
                render_world_cpu_ms: 0.0,
                swapchain_present_wait_ms: None,
                gpu_frame_time_ms: None,
                scene_ticks_run_count: 0,
                scene_jobs_left_count: 0,
                bottleneck: None,
            })
            .add_event::<AutoGraphicsRaised>()
            .add_systems(Update, auto_adjust_graphics);
        // frames of 40 ms, over the 60 fps target and not CPU-bound, until a rung is lowered
        for _ in 0..200 {
            app.update();
            if app.world().resource::<SessionGraphics>().auto.is_adjusted() {
                break;
            }
        }
        assert!(app.world().resource::<SessionGraphics>().auto.is_adjusted());
        app
    }

    #[test]
    fn turning_the_setting_off_or_a_hosts_render_scale_gives_the_players_graphics_back() {
        let mut app = lowered_app();
        app.world_mut()
            .resource_mut::<SessionGraphics>()
            .render_scale = Some(0.8);
        app.update();
        let session = app.world().resource::<SessionGraphics>();
        assert!(!session.auto.is_adjusted());
        assert_eq!(session.render_scale, Some(0.8));
        assert!(app
            .world()
            .resource::<AutoGraphicsState>()
            .running
            .is_none());

        let mut app = lowered_app();
        app.world_mut()
            .resource_mut::<AppConfig>()
            .graphics
            .auto_graphics = false;
        app.update();
        assert!(!app.world().resource::<SessionGraphics>().auto.is_adjusted());
        assert!(app
            .world()
            .resource::<AutoGraphicsState>()
            .running
            .is_none());
    }

    #[test]
    fn changing_a_setting_the_ladder_is_built_from_starts_again_at_the_top() {
        let mut app = lowered_app();
        app.world_mut()
            .resource_mut::<AppConfig>()
            .graphics
            .shadow_settings = ShadowSetting::Off;
        app.update();
        let rungs = ladder(&app.world().resource::<AppConfig>().graphics).len();
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.rung(), Some((rungs - 1, rungs)));
        assert!(!app.world().resource::<SessionGraphics>().auto.is_adjusted());
        // the frames are still slow, but the restart leaves them out of the first reading: the
        // session keeps the player's graphics while the settle period runs
        let mut updates = 1;
        for _ in 0..(SETTLE_SECONDS / 0.04) as usize - 2 {
            app.update();
            updates += 1;
            let state = app.world().resource::<AutoGraphicsState>();
            assert_eq!(state.rung(), Some((rungs - 1, rungs)));
            assert!(!app.world().resource::<SessionGraphics>().auto.is_adjusted());
        }
        // then a full reading of slow frames lowers a rung
        while !app.world().resource::<SessionGraphics>().auto.is_adjusted() && updates < 400 {
            app.update();
            updates += 1;
        }
        assert!(app.world().resource::<SessionGraphics>().auto.is_adjusted());
        let before_reading = ((SETTLE_SECONDS + WINDOW_SECONDS) / 0.04) as usize - 2;
        assert!(updates >= before_reading, "lowered after {updates} updates");
    }

    #[test]
    fn changing_the_shadow_quality_while_shadows_are_off_starts_again_at_the_top() {
        let mut app = lowered_app();
        // the shadows-off rung is in use; Low to High builds the same ladder
        app.world_mut()
            .resource_mut::<AppConfig>()
            .graphics
            .shadow_settings = ShadowSetting::High;
        app.update();
        let rungs = ladder(&app.world().resource::<AppConfig>().graphics).len();
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.rung(), Some((rungs - 1, rungs)));
        assert!(!app.world().resource::<SessionGraphics>().auto.is_adjusted());
    }

    #[test]
    fn a_pause_writes_the_rung_a_trial_started_from() {
        let mut app = lowered_app();
        assert!(matches!(
            app.world()
                .resource::<AutoGraphicsState>()
                .running
                .as_ref()
                .unwrap()
                .controller
                .phase(),
            Phase::TryingLower { .. }
        ));
        app.world_mut().resource_mut::<SamplingPause>().0 =
            Some(common::perf::SamplingPausedReason::LoadingScreen);
        app.update();
        assert!(!app.world().resource::<SessionGraphics>().auto.is_adjusted());
    }

    #[test]
    fn rebuilding_the_ladder_while_paused_gives_the_players_graphics_back() {
        let mut app = lowered_app();
        app.world_mut().resource_mut::<SamplingPause>().0 =
            Some(common::perf::SamplingPausedReason::LoadingScreen);
        app.world_mut().resource_mut::<AppConfig>().graphics.bloom = BloomSetting::Off;
        app.update();
        assert!(!app.world().resource::<SessionGraphics>().auto.is_adjusted());
    }
}
