//! Auto Graphics: while the median frame time over a long reading stays over its target, the CPU
//! does not account for it and the GPU time, where there is one, is at least the CPU side, the
//! session's graphics are lowered one rung of a ladder at a time (`ladder`). A descent starts when
//! the last two readings are over the target by [`OVER_TARGET_SUM`] of it between them, so one
//! reading that far over starts it alone and one marginal reading does not. Each rung of a
//! descent is read over a short window, and the descent ends on the first rung that shortened the
//! frame, measured from where it started. Nothing waits after a kept rung: its own reading counts
//! as the one before, so the next reading on it can start the next descent. A descent in which no rung helped stays on the lowest
//! rung and none is tried until the next boundary: a trial cannot tell a rung's effect from a
//! change of load, and an unclear result costs quality rather than frame time. It returns to where
//! it started only when it shows the frame pinned at the display's refresh. The rungs, in the order measured to buy the
//! most frame time on the web: shadows off (the sun's and the scene lights'), the render scale
//! down to the player's floor (50%) in Render Resolution steps, bloom off. The lowered values are
//! run overrides of the config (`AppConfig::override_for_run_as`, owned by
//! `OverrideOwner::AutoGraphics`): they are never saved, their settings show disabled while
//! lowered, and the player's own values stay aside until they are given back. The controller ends
//! only the overrides it owns: a host's or the console's override of the render scale stops it, and
//! an outside end of one of its overrides stops it until the next boundary.
//!
//! It never raises graphics before a boundary: a frame held at its cap shows no headroom, so a
//! higher rung could only be tried at the cost of a visible trial. The player's graphics come back
//! at a boundary: a loading screen or teleport, leaving the world, a change of a setting the
//! ladder is built from, the setting turned off or a host's session render scale. Walking into
//! another scene without a loading screen is not a boundary. A new controller takes no reading for
//! a warm-up. A pause of the window or viewport only drops the reading in progress and ends a
//! trial on the rung it started from.
//!
//! It decides on the frame's wall time, the CPU timers and the GPU time of
//! [`FrameTimeBreakdown`]. Where the GPU time is present, a descent needs its median to be at least
//! the CPU side's; where it is absent or unreliable (a browser on macOS) the wall time and the CPU
//! timers decide alone. The breakdown's bottleneck verdict is not used: it names the frame-rate cap
//! or the present wait before it looks at the GPU time, and a GPU-bound frame shows up natively as
//! present wait. Where the display's refresh is not known, a frame pinned at a common refresh
//! period that a full descent did not shorten sets the effective target, which outlives a
//! boundary: it is a property of the display.

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use common::{
    perf::{FrameTimeBreakdown, SamplingPause, SamplingPausedReason},
    structs::{
        AppConfig, BloomSetting, ConfigField, ConfigValue, GraphicsSettings, OverrideOwner,
        ShadowSetting, UNCAPPED_FPS,
    },
};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use scene_runner::SceneLoopTiming;

use crate::auto_graphics_stream::{
    AutoGraphicsRaised, AutoGraphicsStreamPlugin, AutoGraphicsStreams,
};

/// The settings a rung lowers, each one `None` while the player's own value is in force.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(crate) struct AutoGraphics {
    pub shadows: Option<ShadowSetting>,
    pub render_scale: Option<f32>,
    pub bloom: Option<BloomSetting>,
}

/// After a change of rung, the time left out of the next reading: the scene target is resized,
/// pipelines may compile (the compositor's, the first time away from 100%).
const SETTLE_SECONDS: f64 = 1.0;
/// A new controller takes no reading for this long: the scene is still loading.
const WARMUP_SECONDS: f64 = 30.0;
/// The length of the reading that can start a descent. Its frame time is the median, so a short
/// slow spell inside it does not move it.
const WINDOW_SECONDS: f64 = 30.0;
/// The length of the reading of each rung of a descent.
const TRIAL_WINDOW_SECONDS: f64 = 10.0;
/// A reading needs this many frames, however long it takes.
const MIN_WINDOW_FRAMES: usize = 20;
/// A frame this long is a stall (a hidden tab, a blocked thread), not a rendering cost: it
/// discards the reading in progress.
const STALL_MS: f32 = 250.0;
/// A descent starts when the last two readings are over the target by this share of it, summed:
/// one reading this far over starts it alone, one marginal reading does not.
const OVER_TARGET_SUM: f32 = 0.2;
/// A frame pinned at a refresh period sets the display's rate past this multiple of the target.
const OVER_TARGET: f32 = 1.1;
/// With the CPU side at this share of the frame or more, a lower rung is not tried.
const CPU_BOUND_SHARE: f32 = 0.85;
/// A lower rung is kept when the frame got shorter by the larger of these, measured from the rung
/// the descent started from.
const MIN_GAIN_MS: f32 = 1.5;
const MIN_GAIN_SHARE: f32 = 0.06;
/// Where the display's refresh is not known (the web), frames pinned at one of these periods
/// (30, 50, 60, 75, 90, 100, 120, 144, 165 and 240 Hz; a browser saving energy can hold a page to
/// 30), within [`REFRESH_TOLERANCE`] and with a spread
/// of at most [`PINNED_SPREAD`] of the median, are taken to be at the display's rate once a full
/// descent of the ladder in which no rung shortened the frame has left them there.
const REFRESH_PERIODS_HZ: [f32; 10] = [
    30.0, 50.0, 60.0, 75.0, 90.0, 100.0, 120.0, 144.0, 165.0, 240.0,
];
const REFRESH_TOLERANCE: f32 = 0.05;
const PINNED_SPREAD: f32 = 0.12;

/// What the controller is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// Reading the frame at the rung it has settled on.
    Steady,
    /// Trying lower rungs, from this rung and frame time, until one shortens the frame.
    TryingLower { from_steps: i32, from_ms: f32 },
}

impl Phase {
    fn name(&self) -> &'static str {
        match self {
            Phase::Steady => "steady",
            Phase::TryingLower { .. } => "trying lower",
        }
    }
}

/// What a completed reading decided, for the messages.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    /// A descent ended on a rung that shortened the frame.
    Kept,
    /// A reading on the rung in use started no descent.
    Stays,
    /// A descent in which no rung helped ended on the lowest rung.
    HeldLowest,
}

/// The frame time to reach.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Limits {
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
    /// The frames of the window that have a GPU time.
    gpu_ms: Vec<f32>,
    window_started: Option<f64>,
    settle_until: f64,
    warm_until: f64,
    /// What the reading this frame closed decided; `None` on a frame that closed none.
    outcome: Option<Outcome>,
    /// A descent in which no rung helped has ended: none is tried again by this controller.
    gave_up: bool,
    /// How far over the target the reading before the last was, as a share of the target; 0 when
    /// it was not, or when no reading at this rung came right before.
    previous_excess: f32,
    /// The frame time the display is taken to hold frames to, learned where its refresh is not
    /// known; 0 until then.
    display_ms: f32,
    /// The spread of the reading a descent started from.
    trial_spread: f32,
    /// The target and the medians of the last completed reading; 0 before the first.
    last_target_ms: f32,
    last_frame_ms: f32,
    last_cpu_ms: f32,
    /// The median GPU time of the last completed reading; `None` when it had none.
    last_gpu_ms: Option<f32>,
}

impl Controller {
    /// Starts at the ceiling at `now` (seconds), with the display's frame time `display_ms`
    /// learned so far (0 when none).
    fn new(ceiling_steps: i32, now: f64, display_ms: f32) -> Self {
        Self {
            steps: ceiling_steps,
            phase: Phase::Steady,
            frame_ms: Vec::new(),
            cpu_ms: Vec::new(),
            gpu_ms: Vec::new(),
            window_started: None,
            settle_until: 0.0,
            warm_until: now + WARMUP_SECONDS,
            outcome: None,
            gave_up: false,
            previous_excess: 0.0,
            display_ms,
            trial_spread: 0.0,
            last_target_ms: 0.0,
            last_frame_ms: 0.0,
            last_cpu_ms: 0.0,
            last_gpu_ms: None,
        }
    }

    fn steps(&self) -> i32 {
        self.steps
    }

    fn phase(&self) -> Phase {
        self.phase
    }

    /// The frames of a pause (an inactive viewport, an unfocused window) are not a measurement:
    /// the reading in progress is dropped and the next one waits for the frames to settle. A
    /// descent in progress ends on the rung it started from: its readings would compare two
    /// places.
    fn pause(&mut self, now: f64) {
        self.clear_window();
        if let Phase::TryingLower { from_steps, .. } = self.phase {
            self.steps = from_steps;
        }
        self.phase = Phase::Steady;
        self.previous_excess = 0.0;
        self.settle_until = now + SETTLE_SECONDS;
    }

    /// Takes one frame's wall time, CPU time and GPU time at `now` (seconds) and returns the rung
    /// to use. `cpu_ms` is the longer of the main world's and the render world's busy time;
    /// `gpu_ms` is the frame's GPU time, `None` where it is absent or unreliable. The ladder's
    /// length stays the same for the controller's life: a new ladder is a new controller.
    fn frame(
        &mut self,
        now: f64,
        frame_ms: f32,
        cpu_ms: f32,
        gpu_ms: Option<f32>,
        limits: Limits,
    ) -> i32 {
        self.outcome = None;
        if frame_ms > STALL_MS {
            self.clear_window();
            return self.steps;
        }
        if now < self.warm_until || now < self.settle_until {
            return self.steps;
        }
        let window_seconds = match self.phase {
            Phase::Steady => WINDOW_SECONDS,
            Phase::TryingLower { .. } => TRIAL_WINDOW_SECONDS,
        };
        let started = *self.window_started.get_or_insert(now);
        self.frame_ms.push(frame_ms);
        self.cpu_ms.push(cpu_ms);
        self.gpu_ms.extend(gpu_ms);
        if now - started < window_seconds || self.frame_ms.len() < MIN_WINDOW_FRAMES {
            return self.steps;
        }
        let frame = median(&mut self.frame_ms);
        // sorted by `median`
        let last = self.frame_ms.len() - 1;
        let spread = (self.frame_ms[last * 9 / 10] - self.frame_ms[last / 10]) / frame;
        let cpu = median(&mut self.cpu_ms);
        let gpu = (!self.gpu_ms.is_empty()).then(|| median(&mut self.gpu_ms));
        self.clear_window();
        self.last_target_ms = limits.target_ms;
        self.last_frame_ms = frame;
        self.last_cpu_ms = cpu;
        self.last_gpu_ms = gpu;
        self.decide(now, frame, cpu, gpu, spread, limits);
        self.steps
    }

    fn decide(
        &mut self,
        now: f64,
        frame_ms: f32,
        cpu_ms: f32,
        gpu_ms: Option<f32>,
        spread: f32,
        limits: Limits,
    ) {
        if !limits.refresh_known {
            self.clear_display_rate(frame_ms);
        }
        // a target the display cannot reach is not one to lower graphics for
        let target_ms = limits.target_ms.max(self.display_ms);
        match self.phase {
            Phase::Steady => {
                let excess = ((frame_ms - target_ms) / target_ms).max(0.0);
                let over_target = self.previous_excess + excess >= OVER_TARGET_SUM;
                self.previous_excess = excess;
                let cpu_bound = cpu_ms >= frame_ms * CPU_BOUND_SHARE;
                // with no GPU time the wall time and the CPU timers decide alone
                let gpu_bound = gpu_ms.is_none_or(|gpu| gpu >= cpu_ms);
                if over_target && !cpu_bound && gpu_bound && !self.gave_up && self.steps > 0 {
                    self.phase = Phase::TryingLower {
                        from_steps: self.steps,
                        from_ms: frame_ms,
                    };
                    self.trial_spread = spread;
                    self.set_steps(self.steps - 1, now);
                } else {
                    self.outcome = Some(Outcome::Stays);
                }
            }
            Phase::TryingLower {
                from_steps,
                from_ms,
            } => {
                // only a shorter frame keeps a rung: a frame near its target after a descent that
                // started just over it shows the frame eased, not that the rung did it
                if helped(from_ms, frame_ms) {
                    // the rung's own reading is the one before the next: the next reading
                    // on this rung can start the next descent
                    self.phase = Phase::Steady;
                    self.previous_excess = ((frame_ms - target_ms) / target_ms).max(0.0);
                    self.outcome = Some(Outcome::Kept);
                } else if self.steps > 0 {
                    self.set_steps(self.steps - 1, now);
                } else {
                    // every rung was tried and none helped: the load may have risen under the
                    // trial, so the lowest rung stays, unless the frame is pinned at the
                    // display's refresh, which no rung can move
                    self.phase = Phase::Steady;
                    self.previous_excess = 0.0;
                    self.gave_up = true;
                    if !limits.refresh_known && self.learn_display_rate(from_ms, target_ms) {
                        self.set_steps(from_steps, now);
                    } else {
                        self.outcome = Some(Outcome::HeldLowest);
                    }
                }
            }
        }
    }

    /// Where the display's refresh is not known: a frame pinned at a common refresh period and
    /// over the target, that a full descent of the ladder did not shorten, is taken as the
    /// display's rate, which lowering graphics cannot beat. (A frame on every second refresh of a
    /// faster display looks the same until a lower rung moves it, so the descent comes first.)
    /// Returns whether it was.
    fn learn_display_rate(&mut self, frame_ms: f32, target_ms: f32) -> bool {
        let pinned = REFRESH_PERIODS_HZ
            .iter()
            .any(|hz| (frame_ms * hz / 1000.0 - 1.0).abs() <= REFRESH_TOLERANCE);
        let learned = self.display_ms == 0.0
            && frame_ms > target_ms * OVER_TARGET
            && pinned
            && self.trial_spread <= PINNED_SPREAD;
        if learned {
            self.display_ms = frame_ms;
        }
        learned
    }

    /// A later frame clearly shorter than the learned period shows the display is faster.
    fn clear_display_rate(&mut self, frame_ms: f32) {
        if self.display_ms > 0.0 && frame_ms < self.display_ms * (1.0 - REFRESH_TOLERANCE) {
            self.display_ms = 0.0;
        }
    }

    fn set_steps(&mut self, steps: i32, now: f64) {
        self.steps = steps;
        self.settle_until = now + SETTLE_SECONDS;
    }

    fn clear_window(&mut self) {
        self.frame_ms.clear();
        self.cpu_ms.clear();
        self.gpu_ms.clear();
        self.window_started = None;
    }
}

/// Measured from the rung the descent started at: with frames that snap to the display's
/// refresh, one rung alone may change nothing.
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
                    ("GPU ms (median)", "gpuMs"),
                    ("Display ms (0: not learned)", "displayMs"),
                    ("Warm-up left (s)", "warmUpSeconds"),
                    ("Waiting for a boundary", "waitingForBoundary"),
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

/// Auto Graphics while it runs: the controller over the ladder built from the player's settings,
/// and what outlives the controller across a boundary.
#[derive(Resource, Default)]
struct AutoGraphicsState {
    running: Option<Running>,
    /// The display's frame time learned by the controller (0 when none), handed to each new one.
    display_ms: f32,
    /// The lowest rung announced for the ladder these inputs build; absent when none was.
    announced: Option<(LadderInputs, i32)>,
    /// What this controller has overridden in the config: the rung it applied.
    applied: AutoGraphics,
    /// Something other than the controller ended one of its overrides: it stays stopped, with the
    /// player's graphics in effect, until the next boundary or a change of these ladder inputs.
    ended_outside: Option<LadderInputs>,
}

/// The player's shadows, render scale and bloom.
type Players = (ShadowSetting, f32, BloomSetting);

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

/// The player's shadows, render scale and bloom: the config's, except for a field a run
/// overrides, where they are the override's player side.
fn players_graphics(config: &AppConfig) -> Players {
    let mut players = (
        config.graphics.shadow_settings,
        config.graphics.render_scale,
        config.graphics.bloom,
    );
    for (_, player) in config.run_overrides() {
        match player {
            ConfigValue::Shadows(shadows) => players.0 = *shadows,
            ConfigValue::RenderScale(scale) => players.1 = *scale,
            ConfigValue::Bloom(bloom) => players.2 = *bloom,
            _ => {}
        }
    }
    players
}

/// The graphics settings the ladder is built from.
fn players_settings((shadows, render_scale, bloom): Players) -> GraphicsSettings {
    GraphicsSettings {
        shadow_settings: shadows,
        render_scale,
        bloom,
        ..Default::default()
    }
}

/// Something other than this controller holds `field` for the run: a host, the console or a
/// launch flag.
fn held_by_another(config: &AppConfig, field: ConfigField) -> bool {
    config.is_overridden(field) && !config.is_overridden_by(field, OverrideOwner::AutoGraphics)
}

/// The first of the fields the ladder lowers that something else holds for the run, named as
/// `/auto_graphics_state` reports it. Only the render scale has another owner (a host, the
/// console); the shadows and bloom arm is defensive.
fn stopped_by(config: &AppConfig) -> Option<&'static str> {
    if held_by_another(config, ConfigField::RenderScale) {
        Some("hostRenderScale")
    } else if held_by_another(config, ConfigField::Shadows)
        || held_by_another(config, ConfigField::Bloom)
    {
        Some("runOverride")
    } else {
        None
    }
}

/// The controller applied a value for `field` and the override is gone: something other than the
/// controller ended it.
fn ended_outside(config: &AppConfig, applied: &AutoGraphics) -> bool {
    [
        (ConfigField::Shadows, applied.shadows.is_some()),
        (ConfigField::RenderScale, applied.render_scale.is_some()),
        (ConfigField::Bloom, applied.bloom.is_some()),
    ]
    .into_iter()
    .any(|(field, applied)| applied && !config.is_overridden(field))
}

struct Running {
    inputs: LadderInputs,
    ladder: Vec<AutoGraphics>,
    controller: Controller,
    /// The player was told graphics are being lowered and not yet where it ended.
    lowering_told: bool,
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
fn target_frame_ms(config: &AppConfig, refresh_hz: Option<usize>) -> f32 {
    let shown = config.shown_fps(refresh_hz);
    let fps = if shown == 0 || shown >= UNCAPPED_FPS {
        // `refresh_hz` is the monitor's rate rounded up past it
        refresh_hz.map_or(60, |hz| hz.saturating_sub(1))
    } else {
        shown
    };
    1000.0 / fps.max(1) as f32
}

/// What the player is told.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Message {
    /// A first rung was kept: graphics are being lowered.
    Lowering,
    /// The lowering stopped; the message names the rung it ended on.
    Lowered,
}

/// The message a reading's `outcome` raises on rung `steps`, with `announced`, the lowest rung
/// the player was told about, and `lowering_told`, both kept up to date. The player is told
/// once when a rung below `announced` is kept, and once where it ended: a reading on a rung that
/// starts no descent, or the lowest rung. A rung the player was told about is not named again.
fn message_rule(
    lowering_told: &mut bool,
    announced: &mut i32,
    steps: i32,
    outcome: Option<Outcome>,
) -> Option<Message> {
    let outcome = outcome?;
    if steps >= *announced {
        *lowering_told = false;
        None
    } else if steps == 0 || outcome != Outcome::Kept {
        *lowering_told = false;
        *announced = steps;
        Some(Message::Lowered)
    } else if !*lowering_told {
        *lowering_told = true;
        Some(Message::Lowering)
    } else {
        None
    }
}

/// Overrides what `rung` lowers and ends what the controller overrode and `rung` does not lower.
/// It ends an override only while the controller still owns it. It does not run while something
/// else holds one of these fields: that stops the controller first.
/// The config is written only for a value that changes.
fn apply_rung(config: &mut ResMut<AppConfig>, applied: &mut AutoGraphics, rung: AutoGraphics) {
    match rung.shadows {
        Some(shadows) => {
            if config.graphics.shadow_settings != shadows {
                config.override_for_run_as(
                    OverrideOwner::AutoGraphics,
                    ConfigValue::Shadows(shadows),
                );
            }
            applied.shadows = Some(shadows);
        }
        None => {
            if applied.shadows.take().is_some()
                && config.is_overridden_by(ConfigField::Shadows, OverrideOwner::AutoGraphics)
            {
                config.end_override(ConfigField::Shadows);
            }
        }
    }
    match rung.render_scale {
        Some(scale) => {
            if config.graphics.render_scale != scale {
                config.override_for_run_as(
                    OverrideOwner::AutoGraphics,
                    ConfigValue::RenderScale(scale),
                );
            }
            applied.render_scale = Some(scale);
        }
        None => {
            if applied.render_scale.take().is_some()
                && config.is_overridden_by(ConfigField::RenderScale, OverrideOwner::AutoGraphics)
            {
                config.end_override(ConfigField::RenderScale);
            }
        }
    }
    match rung.bloom {
        Some(bloom) => {
            if config.graphics.bloom != bloom {
                config.override_for_run_as(OverrideOwner::AutoGraphics, ConfigValue::Bloom(bloom));
            }
            applied.bloom = Some(bloom);
        }
        None => {
            if applied.bloom.take().is_some()
                && config.is_overridden_by(ConfigField::Bloom, OverrideOwner::AutoGraphics)
            {
                config.end_override(ConfigField::Bloom);
            }
        }
    }
}

/// Ends every override the controller applied: the player's own settings are in force again.
fn give_back(config: &mut ResMut<AppConfig>, applied: &mut AutoGraphics) {
    apply_rung(config, applied, AutoGraphics::default());
}

/// Feeds the controller the previous frame and applies its rung as run overrides of the config.
/// The setting being off, leaving the world and a loading screen stop it and give the player's
/// settings back; it starts again from the top of the ladder. A host's render scale stops it too,
/// and stays the host's. An outside end of one of its overrides stops it until the next boundary.
fn auto_adjust_graphics(
    time: Res<Time<Real>>,
    mut config: ResMut<AppConfig>,
    breakdown: Res<FrameTimeBreakdown>,
    scene_loop: Option<Res<SceneLoopTiming>>,
    sampling_pause: Res<SamplingPause>,
    mut state: ResMut<AutoGraphicsState>,
    mut notices: EventWriter<AutoGraphicsRaised>,
) {
    let state = &mut *state;
    if !config.graphics.auto_graphics {
        state.running = None;
        state.announced = None;
        state.ended_outside = None;
        give_back(&mut config, &mut state.applied);
        return;
    }
    if stopped_by(&config).is_some() {
        // a field the ladder lowers is held by something else: its value stays, and what this
        // controller lowered besides comes back
        state.running = None;
        state.ended_outside = None;
        if held_by_another(&config, ConfigField::Shadows) {
            state.applied.shadows = None;
        }
        if held_by_another(&config, ConfigField::RenderScale) {
            state.applied.render_scale = None;
        }
        if held_by_another(&config, ConfigField::Bloom) {
            state.applied.bloom = None;
        }
        give_back(&mut config, &mut state.applied);
        return;
    }
    if matches!(
        sampling_pause.0,
        Some(SamplingPausedReason::NotInWorld | SamplingPausedReason::LoadingScreen)
    ) {
        // signed out, held before the world or without a realm, or a loading screen (a
        // teleport): what shows there has the player's graphics, and the next scene starts from
        // them
        state.running = None;
        state.ended_outside = None;
        give_back(&mut config, &mut state.applied);
        return;
    }
    let now = time.elapsed_secs_f64();
    let settings = players_settings(players_graphics(&config));
    let inputs = LadderInputs::of(&settings);
    if state.ended_outside.is_some_and(|stopped| stopped != inputs) {
        state.ended_outside = None;
    }
    if state.ended_outside.is_none() && ended_outside(&config, &state.applied) {
        state.ended_outside = Some(inputs);
    }
    if state.ended_outside.is_some() {
        // what the controller still holds comes back, and it stays stopped
        state.running = None;
        give_back(&mut config, &mut state.applied);
        return;
    }
    if state
        .running
        .as_ref()
        .is_none_or(|running| running.inputs != inputs)
    {
        // a new controller: the first start, after a boundary, or after the player changed a
        // setting the ladder is built from
        let ladder = ladder(&settings);
        let top = ladder.len() as i32 - 1;
        if state
            .announced
            .is_none_or(|(announced_inputs, _)| announced_inputs != inputs)
        {
            state.announced = Some((inputs, top));
        }
        let controller = Controller::new(top, now, state.display_ms);
        state.running = Some(Running {
            inputs,
            ladder,
            controller,
            lowering_told: false,
        });
        // the player's settings are in effect from here, also while a pause skips the rest
        give_back(&mut config, &mut state.applied);
    }
    let running = state.running.as_mut().unwrap();
    if sampling_pause.0.is_some() {
        running.controller.pause(now);
        // a trial the pause ended leaves its rung
        let rung = running.ladder[running.controller.steps() as usize];
        apply_rung(&mut config, &mut state.applied, rung);
        return;
    }
    let refresh_hz = scene_loop.and_then(|timing| timing.refresh_hz);
    let target_ms = target_frame_ms(&config, refresh_hz);
    // The longer of the main world's schedules less the limiter's sleep (which is inside them and
    // is not work) and the render world's CPU time: how long the busiest thread works in a
    // frame, from the last frame's timers.
    let cpu_ms = (breakdown.main_world_schedules_ms - breakdown.frame_limiter_sleep_ms)
        .max(breakdown.render_world_cpu_ms);
    let frame_ms = time.delta_secs_f64() as f32 * 1000.0;
    let limits = Limits {
        target_ms,
        refresh_known: refresh_hz.is_some(),
    };
    let steps =
        running
            .controller
            .frame(now, frame_ms, cpu_ms, breakdown.gpu_frame_time_ms, limits);
    state.display_ms = running.controller.display_ms;
    let rung = running.ladder[steps as usize];
    let (_, announced) = state.announced.as_mut().unwrap();
    let message = message_rule(
        &mut running.lowering_told,
        announced,
        steps,
        running.controller.outcome,
    );
    if let Some(message) = message {
        notices.write(AutoGraphicsRaised {
            adjusted: rung,
            lowering: message == Message::Lowering,
            sample: false,
        });
    }
    apply_rung(&mut config, &mut state.applied, rung);
}

/// Read Auto Graphics: `enabled`, `phase` (`off`, `steady`, `trying lower`), `rung` and `rungs` (0
/// is the lowest graphics, the last the player's own), what the controller lowered (`shadows`,
/// `renderScale`, `bloom`: `null` while the player's own setting is in effect), the last reading
/// (`targetMs`, `frameMs`, `cpuMs` and `gpuMs`, the frame, CPU and GPU medians, the last `null` when
/// no frame had a GPU time, and `displayMs`, the display's frame time, 0 until learned), `stopped`
/// (while something else holds a field the ladder lowers and keeps the controller off with the
/// setting on: `"hostRenderScale"` for the render scale, `"runOverride"` for shadows or bloom;
/// else `null`), the seconds left of the warm-up
/// (`warmUpSeconds`, 0 after), `waitingForBoundary` (a descent in which no rung helped ended, or something
/// else ended one of the controller's overrides, and none is tried until the next boundary) and `notices`, the number of messages the controller raised this session (the sample message is
/// not counted).
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/auto_graphics_state")]
struct AutoGraphicsStateCommand;

fn auto_graphics_state(
    mut cmd: ConsoleCommand<AutoGraphicsStateCommand>,
    time: Res<Time<Real>>,
    config: Res<AppConfig>,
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
            "stopped": stopped_by(&config).filter(|_| config.graphics.auto_graphics),
            "phase": state.phase().map_or("off", |phase| phase.name()),
            "rung": rung,
            "rungs": rungs,
            "shadows": state.applied.shadows.map(|s| format!("{s:?}")),
            "renderScale": state.applied.render_scale,
            "bloom": state.applied.bloom.map(|b| format!("{b:?}")),
            "targetMs": controller.map(|c| c.last_target_ms),
            "frameMs": controller.map(|c| c.last_frame_ms),
            "cpuMs": controller.map(|c| c.last_cpu_ms),
            "gpuMs": controller.and_then(|c| c.last_gpu_ms),
            "displayMs": controller.map(|c| c.display_ms),
            "warmUpSeconds": controller.map(|c| remaining(c.warm_until)),
            "waitingForBoundary": if state.ended_outside.is_some() {
                Some(true)
            } else {
                controller.map(|c| c.gave_up)
            },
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
        lowering: false,
        sample: true,
    });
    cmd.reply_ok("raised");
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::{TimePlugin, TimeUpdateStrategy};
    use std::time::Duration;

    const LIMITS: Limits = Limits {
        target_ms: 1000.0 / 60.0,
        refresh_known: true,
    };

    /// The frame time of a capped 60 fps client never goes under the cap.
    const CAP_MS: f32 = 16.67;

    fn controller() -> Controller {
        Controller::new(10, 0.0, 0.0)
    }

    /// Runs the controller until `until` seconds with the frame and CPU time `cost` gives each
    /// rung, and returns the lowest rung it used.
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
            lowest = lowest.min(controller.frame(*now, frame_ms, cpu_ms, None, LIMITS));
        }
        lowest
    }

    /// A frame that loses a millisecond a rung under 22 ms at the top, down to the cap.
    fn ramp(steps: i32) -> (f32, f32) {
        ((22.0 - (10 - steps) as f32).max(CAP_MS), 8.0)
    }

    #[test]
    fn takes_no_reading_during_the_warm_up() {
        let mut controller = controller();
        let mut now = 0.0;
        run(&mut controller, &mut now, WARMUP_SECONDS - 0.1, |_| {
            (30.0, 10.0)
        });
        assert!(controller.frame_ms.is_empty());
        assert!(controller.window_started.is_none());
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
    }

    #[test]
    fn a_slow_frame_for_a_whole_window_after_the_warm_up_starts_a_descent() {
        let mut controller = controller();
        let mut now = 0.0;
        run(
            &mut controller,
            &mut now,
            WARMUP_SECONDS + WINDOW_SECONDS - 1.0,
            |_| (30.0, 10.0),
        );
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
        run(
            &mut controller,
            &mut now,
            WARMUP_SECONDS + WINDOW_SECONDS + 2.0,
            |_| (30.0, 10.0),
        );
        assert_eq!(controller.steps(), 9);
        assert!(matches!(controller.phase(), Phase::TryingLower { .. }));
    }

    #[test]
    fn a_short_slow_spell_inside_a_fine_window_does_not_start_a_descent() {
        let mut controller = controller();
        let mut now = 0.0;
        while now < 300.0 {
            let slow = (40.0..50.0).contains(&now);
            let frame_ms = if slow { 30.0 } else { CAP_MS };
            now += f64::from(frame_ms) / 1000.0;
            assert_eq!(controller.frame(now, frame_ms, 8.0, None, LIMITS), 10);
        }
    }

    #[test]
    fn keeps_the_first_rung_whose_gain_passes_the_threshold_and_the_next_reading_decides_again() {
        let mut controller = controller();
        let mut now = 0.0;
        while !(controller.steps() < 10 && controller.phase() == Phase::Steady) {
            let until = now + 0.1;
            run(&mut controller, &mut now, until, ramp);
            assert!(now < 200.0, "no rung kept");
        }
        // 21 ms is 1 ms under the start, 20 ms is 2
        assert_eq!(controller.steps(), 8);
        let kept_at = now;
        while controller.steps() == 8 {
            let until = now + 0.1;
            run(&mut controller, &mut now, until, ramp);
            assert!(now < 600.0, "no second descent");
        }
        // 20 ms is 20% over the target on the kept rung's own reading and on the next; the
        // keep is seen up to 0.1 s after it happened
        let waited = now - kept_at;
        assert!(
            (WINDOW_SECONDS - 0.2..WINDOW_SECONDS + 3.0).contains(&waited),
            "descended again after {waited:.1} s"
        );
    }

    #[test]
    fn a_descent_in_which_nothing_helps_stays_on_the_lowest_rung_until_a_boundary() {
        let mut controller = controller();
        let mut now = 0.0;
        let mut previous = 10;
        let mut descents = 0;
        while now < 1500.0 {
            now += 0.03;
            let steps = controller.frame(now, 30.0, 10.0, None, LIMITS);
            if previous == 10 && steps < 10 {
                descents += 1;
            }
            previous = steps;
        }
        assert_eq!(descents, 1);
        // the lowest rung stays: the trial cannot rule out a load that rose under it
        assert_eq!((controller.steps(), controller.phase()), (0, Phase::Steady));
        assert!(controller.gave_up);
        // a boundary makes a new controller, which tries again
        let mut next = Controller::new(10, now, 0.0);
        let mut lowered = false;
        while now < 1500.0 + WARMUP_SECONDS + WINDOW_SECONDS + 5.0 {
            now += 0.03;
            lowered |= next.frame(now, 30.0, 10.0, None, LIMITS) < 10;
        }
        assert!(lowered);
    }

    #[test]
    fn one_marginal_reading_does_not_start_a_descent_and_two_in_a_row_do() {
        // 18.4 ms is 10.4% over the 60 fps target
        let marginal = 18.4;
        let mut controller = controller();
        let mut now = 0.0;
        // a marginal reading between readings at the target
        while now < 300.0 {
            let slow = (WARMUP_SECONDS + WINDOW_SECONDS..WARMUP_SECONDS + 2.0 * WINDOW_SECONDS)
                .contains(&now);
            let frame_ms = if slow { marginal } else { CAP_MS };
            now += f64::from(frame_ms) / 1000.0;
            assert_eq!(controller.frame(now, frame_ms, 8.0, None, LIMITS), 10);
        }
        let started = now;
        let lowest = run(&mut controller, &mut now, started + 45.0, |_| {
            (marginal, 8.0)
        });
        assert_eq!(lowest, 10, "lowered on the first marginal reading");
        let lowest = run(&mut controller, &mut now, started + 75.0, |_| {
            (marginal, 8.0)
        });
        assert!(lowest < 10, "not lowered on the second");
    }

    #[test]
    fn leaves_a_cpu_bound_frame_alone() {
        let mut controller = controller();
        let lowest = run(&mut controller, &mut 0.0, 200.0, |_| (30.0, 28.0));
        assert_eq!(lowest, 10);
    }

    #[test]
    fn a_slow_frame_whose_gpu_time_is_under_the_cpu_time_is_left_alone() {
        let mut controller = controller();
        let mut now = 0.0;
        while now < 200.0 {
            now += 0.03;
            assert_eq!(controller.frame(now, 30.0, 10.0, Some(6.0), LIMITS), 10);
        }
        assert_eq!(controller.last_gpu_ms, Some(6.0));
    }

    #[test]
    fn a_slow_frame_whose_gpu_time_is_at_least_the_cpu_time_is_lowered_for() {
        let mut controller = controller();
        let mut now = 0.0;
        let mut lowest = 10;
        while now < 200.0 {
            now += 0.03;
            lowest = lowest.min(controller.frame(now, 30.0, 10.0, Some(10.0), LIMITS));
        }
        assert!(lowest < 10);
    }

    #[test]
    fn never_climbs() {
        let mut controller = controller();
        let mut now = 0.0;
        run(&mut controller, &mut now, 400.0, ramp);
        assert_eq!((controller.steps(), controller.phase()), (6, Phase::Steady));
        while now < 1600.0 {
            now += f64::from(CAP_MS) / 1000.0;
            assert_eq!(controller.frame(now, CAP_MS, 8.0, None, LIMITS), 6);
        }
    }

    #[test]
    fn ignores_stalls() {
        let mut controller = controller();
        let lowest = run(&mut controller, &mut 0.0, 200.0, |_| (300.0, 10.0));
        assert_eq!(lowest, 10);
    }

    #[test]
    fn a_pause_drops_the_reading_in_progress() {
        let mut paused = controller();
        let mut paused_now = 0.0;
        let mut unpaused = controller();
        let mut unpaused_now = 0.0;
        // a slow reading that would close at about 60 s, with a pause just before
        let slow = |_| (30.0, 10.0);
        run(&mut paused, &mut paused_now, 59.0, slow);
        run(&mut unpaused, &mut unpaused_now, 59.0, slow);
        paused.pause(paused_now);
        run(&mut paused, &mut paused_now, 62.0, slow);
        run(&mut unpaused, &mut unpaused_now, 62.0, slow);
        assert_eq!((paused.steps(), paused.phase()), (10, Phase::Steady));
        assert!(matches!(unpaused.phase(), Phase::TryingLower { .. }));
    }

    #[test]
    fn a_pause_ends_a_descent_on_the_rung_it_started_from() {
        let mut controller = controller();
        let mut now = 0.0;
        run(&mut controller, &mut now, 65.0, |_| (30.0, 10.0));
        assert!(matches!(controller.phase(), Phase::TryingLower { .. }));
        assert!(controller.steps() < 10);
        controller.pause(now);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
    }

    #[test]
    fn frames_pinned_at_an_unknown_display_rate_are_at_target_after_a_descent_that_did_not_help() {
        // a 60 Hz display behind a target of 144 fps, refresh not known: every rung is tried
        // once, none shortens the frame, and nothing is tried again after
        let web = Limits {
            target_ms: 1000.0 / 144.0,
            refresh_known: false,
        };
        let mut controller = controller();
        let mut now = 0.0;
        let mut lowest = 10;
        while now < 400.0 {
            now += f64::from(CAP_MS) / 1000.0;
            lowest = lowest.min(controller.frame(now, CAP_MS, 8.0, None, web));
        }
        assert_eq!(lowest, 0);
        assert_eq!(
            (controller.steps(), controller.phase()),
            (10, Phase::Steady)
        );
        assert!((controller.display_ms - CAP_MS).abs() < 0.01);
        while now < 700.0 {
            now += f64::from(CAP_MS) / 1000.0;
            assert_eq!(controller.frame(now, CAP_MS, 8.0, None, web), 10);
            assert_eq!(controller.phase(), Phase::Steady);
        }
        // a frame clearly faster than that period shows the display is faster
        while now < 800.0 {
            now += 0.008;
            controller.frame(now, 8.0, 4.0, None, web);
        }
        assert_eq!(controller.display_ms, 0.0);
    }

    #[test]
    fn a_learned_display_rate_is_handed_to_the_next_controller() {
        let web = Limits {
            target_ms: 1000.0 / 144.0,
            refresh_known: false,
        };
        let mut controller = Controller::new(10, 0.0, CAP_MS);
        let mut now = 0.0;
        while now < 200.0 {
            now += f64::from(CAP_MS) / 1000.0;
            assert_eq!(controller.frame(now, CAP_MS, 8.0, None, web), 10);
        }
    }

    #[test]
    fn a_frame_on_every_second_refresh_of_a_faster_display_is_lowered_for() {
        // 16.67 ms on a 120 Hz display falls to 8.33 ms once the scale is low enough
        let web = Limits {
            target_ms: 1000.0 / 120.0,
            refresh_known: false,
        };
        let mut controller = controller();
        let mut now = 0.0;
        while now < 250.0 {
            let frame_ms = if controller.steps() > 5 { 16.67 } else { 8.33 };
            now += f64::from(frame_ms) / 1000.0;
            controller.frame(now, frame_ms, 4.0, None, web);
        }
        assert_eq!((controller.steps(), controller.phase()), (5, Phase::Steady));
    }

    #[test]
    fn a_walk_is_told_when_its_first_rung_is_kept_and_where_it_ended() {
        let (mut told, mut announced) = (false, 5);
        macro_rules! rule {
            ($steps:expr, $outcome:expr) => {
                message_rule(&mut told, &mut announced, $steps, $outcome)
            };
        }
        // no reading closed, or a reading on the player's own rung
        assert_eq!(rule!(5, None), None);
        assert_eq!(rule!(5, Some(Outcome::Stays)), None);
        // the first kept rung, then further ones in the same walk
        assert_eq!(rule!(4, Some(Outcome::Kept)), Some(Message::Lowering));
        assert_eq!(rule!(3, None), None);
        assert_eq!(rule!(3, Some(Outcome::Kept)), None);
        // a reading that starts no descent ends it
        assert_eq!(rule!(3, Some(Outcome::Stays)), Some(Message::Lowered));
        assert_eq!(announced, 3);
        assert_eq!(rule!(3, Some(Outcome::Stays)), None);
        // a later walk from there
        assert_eq!(rule!(2, Some(Outcome::Kept)), Some(Message::Lowering));
        assert_eq!(rule!(0, Some(Outcome::Kept)), Some(Message::Lowered));
        assert_eq!(announced, 0);
    }

    #[test]
    fn a_descent_that_ends_on_the_lowest_rung_is_told_once_where_it_ended() {
        let (mut told, mut announced) = (false, 5);
        assert_eq!(
            message_rule(&mut told, &mut announced, 0, Some(Outcome::HeldLowest)),
            Some(Message::Lowered)
        );
        assert_eq!((told, announced), (false, 0));
    }

    #[test]
    fn a_rung_the_player_was_told_about_is_not_named_again() {
        let (mut told, mut announced) = (false, 3);
        let mut rule = |steps, outcome| message_rule(&mut told, &mut announced, steps, outcome);
        assert_eq!(rule(4, Some(Outcome::Kept)), None);
        assert_eq!(rule(3, Some(Outcome::Kept)), None);
        assert_eq!(rule(3, Some(Outcome::Stays)), None);
        assert_eq!(rule(2, Some(Outcome::Kept)), Some(Message::Lowering));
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

    #[derive(Resource, Default)]
    struct Raised(u32);

    fn count_raised(mut events: EventReader<AutoGraphicsRaised>, mut raised: ResMut<Raised>) {
        raised.0 += events.read().count() as u32;
    }

    fn set_frame_ms(app: &mut App, ms: u64) {
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            ms,
        )));
    }

    /// An app with Auto Graphics on, all the graphics a ladder lowers on, and a rung lowered.
    fn lowered_app() -> App {
        let mut config = AppConfig::default();
        config.graphics.auto_graphics = true;
        config.graphics.shadow_settings = ShadowSetting::Low;
        config.graphics.bloom = BloomSetting::On;
        config.graphics.render_scale = 1.0;
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .insert_resource(config)
            .init_resource::<SamplingPause>()
            .init_resource::<AutoGraphicsState>()
            .init_resource::<Raised>()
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
            .add_systems(Update, (auto_adjust_graphics, count_raised).chain());
        // frames of 40 ms, over the 60 fps target and not CPU-bound, until a rung is lowered:
        // the warm-up, a reading and the start of the descent
        set_frame_ms(&mut app, 40);
        for _ in 0..3000 {
            app.update();
            if adjusted(&app) {
                break;
            }
        }
        assert!(adjusted(&app));
        app
    }

    /// The controller has lowered something: a run override of shadows, render scale or bloom.
    fn adjusted(app: &App) -> bool {
        let config = app.world().resource::<AppConfig>();
        [
            ConfigField::Shadows,
            ConfigField::RenderScale,
            ConfigField::Bloom,
        ]
        .into_iter()
        .any(|field| config.is_overridden(field))
    }

    /// The number of rungs of the ladder the player's settings build.
    fn rung_count(app: &App) -> usize {
        let players = players_graphics(app.world().resource::<AppConfig>());
        ladder(&players_settings(players)).len()
    }

    /// The player changes a graphics setting.
    fn player_sets(app: &mut App, change: impl FnOnce(&mut GraphicsSettings)) {
        app.world_mut()
            .resource_mut::<AppConfig>()
            .change_players(|players| change(&mut players.graphics));
    }

    fn raised(app: &App) -> u32 {
        app.world().resource::<Raised>().0
    }

    /// Updates with 40 ms frames while the player's graphics are in effect and 16 ms frames (at
    /// the target) while a rung is lowered, until `done`.
    fn drive_until(app: &mut App, max_updates: usize, done: impl Fn(&App) -> bool) {
        for _ in 0..max_updates {
            let ms = if adjusted(app) { 16 } else { 40 };
            set_frame_ms(app, ms);
            app.update();
            if done(app) {
                return;
            }
        }
        panic!("not reached in {max_updates} updates");
    }

    #[test]
    fn lowered_graphics_are_run_overrides_and_the_players_values_are_saved() {
        // the first rung of a descent turns the shadows off
        let app = lowered_app();
        let config = app.world().resource::<AppConfig>();
        assert!(config.is_overridden(ConfigField::Shadows));
        assert!(!config.is_overridden(ConfigField::RenderScale));
        assert!(!config.is_overridden(ConfigField::Bloom));
        assert_eq!(config.graphics.shadow_settings, ShadowSetting::Off);
        let saved = config.saved();
        assert_eq!(saved.graphics.shadow_settings, ShadowSetting::Low);
        assert_eq!(saved.graphics.bloom, BloomSetting::On);
        assert_eq!(saved.graphics.render_scale, 1.0);
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.applied.shadows, Some(ShadowSetting::Off));
        assert_eq!(state.applied.render_scale, None);
    }

    #[test]
    fn turning_the_setting_off_gives_the_players_graphics_back() {
        let mut app = lowered_app();
        player_sets(&mut app, |graphics| graphics.auto_graphics = false);
        app.update();
        assert!(!adjusted(&app));
        let config = app.world().resource::<AppConfig>();
        assert_eq!(config.graphics.shadow_settings, ShadowSetting::Low);
        assert_eq!(config.graphics.bloom, BloomSetting::On);
        assert_eq!(config.graphics.render_scale, 1.0);
        let state = app.world().resource::<AutoGraphicsState>();
        assert!(state.running.is_none());
        assert!(state.announced.is_none());
    }

    #[test]
    fn a_hosts_render_scale_stops_the_controller_and_stays_while_the_rest_comes_back() {
        let mut app = lowered_app();
        // the descent has lowered the shadows; the host takes the render scale
        app.world_mut()
            .resource_mut::<AppConfig>()
            .override_for_run(ConfigValue::RenderScale(0.5));
        app.update();
        let config = app.world().resource::<AppConfig>();
        assert!(config.is_overridden(ConfigField::RenderScale));
        assert_eq!(config.graphics.render_scale, 0.5);
        assert!(!config.is_overridden(ConfigField::Shadows));
        assert!(!config.is_overridden(ConfigField::Bloom));
        assert_eq!(config.graphics.shadow_settings, ShadowSetting::Low);
        assert_eq!(config.graphics.bloom, BloomSetting::On);
        assert_eq!(config.saved().graphics.render_scale, 1.0);
        let state = app.world().resource::<AutoGraphicsState>();
        assert!(state.running.is_none());
        assert_eq!(state.applied, AutoGraphics::default());
        // it stays off while the host holds the render scale
        for _ in 0..100 {
            app.update();
        }
        let config = app.world().resource::<AppConfig>();
        assert_eq!(config.graphics.render_scale, 0.5);
        assert!(!config.is_overridden(ConfigField::Shadows));
    }

    #[test]
    fn a_host_setting_the_value_the_controller_applied_still_stops_it_and_keeps_its_value() {
        let mut app = lowered_app();
        // frames that no rung shortens: the descent goes on down to the render scale
        for _ in 0..6000 {
            app.update();
            let config = app.world().resource::<AppConfig>();
            if config.is_overridden_by(ConfigField::RenderScale, OverrideOwner::AutoGraphics) {
                break;
            }
        }
        let scale = {
            let config = app.world().resource::<AppConfig>();
            assert!(config.is_overridden_by(ConfigField::RenderScale, OverrideOwner::AutoGraphics));
            config.graphics.render_scale
        };
        app.world_mut()
            .resource_mut::<AppConfig>()
            .override_for_run(ConfigValue::RenderScale(scale));
        for _ in 0..100 {
            app.update();
        }
        let config = app.world().resource::<AppConfig>();
        assert!(config.is_overridden_by(ConfigField::RenderScale, OverrideOwner::Run));
        assert!(!config.is_overridden_by(ConfigField::RenderScale, OverrideOwner::AutoGraphics));
        assert_eq!(config.graphics.render_scale, scale);
        assert_eq!(config.saved().graphics.render_scale, 1.0);
        assert!(!config.is_overridden(ConfigField::Shadows));
        assert!(!config.is_overridden(ConfigField::Bloom));
        let state = app.world().resource::<AutoGraphicsState>();
        assert!(state.running.is_none());
        assert_eq!(state.applied, AutoGraphics::default());
    }

    #[test]
    fn an_override_set_over_the_controllers_is_not_ended_when_the_setting_is_turned_off() {
        let mut app = lowered_app();
        // the console sets the value the controller already holds, and the setting goes off in
        // the same frame
        let shadows = app.world().resource::<AppConfig>().graphics.shadow_settings;
        {
            let mut config = app.world_mut().resource_mut::<AppConfig>();
            assert!(config.is_overridden_by(ConfigField::Shadows, OverrideOwner::AutoGraphics));
            config.override_for_run(ConfigValue::Shadows(shadows));
            config.graphics.auto_graphics = false;
        }
        app.update();
        let config = app.world().resource::<AppConfig>();
        assert!(config.is_overridden_by(ConfigField::Shadows, OverrideOwner::Run));
        assert_eq!(config.graphics.shadow_settings, shadows);
    }

    #[test]
    fn another_owners_shadows_stop_the_controller_and_stay() {
        let mut app = lowered_app();
        app.world_mut()
            .resource_mut::<AppConfig>()
            .override_for_run(ConfigValue::Shadows(ShadowSetting::High));
        for _ in 0..100 {
            app.update();
        }
        let config = app.world().resource::<AppConfig>();
        assert!(config.is_overridden_by(ConfigField::Shadows, OverrideOwner::Run));
        assert_eq!(config.graphics.shadow_settings, ShadowSetting::High);
        assert!(app
            .world()
            .resource::<AutoGraphicsState>()
            .running
            .is_none());
    }

    #[test]
    fn an_outside_end_of_an_override_stops_the_controller_until_a_boundary() {
        let mut app = lowered_app();
        app.world_mut()
            .resource_mut::<AppConfig>()
            .end_override(ConfigField::Shadows);
        for _ in 0..100 {
            app.update();
            assert!(!adjusted(&app));
        }
        let config = app.world().resource::<AppConfig>();
        assert_eq!(config.graphics.shadow_settings, ShadowSetting::Low);
        let state = app.world().resource::<AutoGraphicsState>();
        assert!(state.running.is_none());
        assert!(state.ended_outside.is_some());
        assert_eq!(state.applied, AutoGraphics::default());
        // a loading screen is a boundary: a new controller starts
        app.world_mut().resource_mut::<SamplingPause>().0 =
            Some(SamplingPausedReason::LoadingScreen);
        app.update();
        app.world_mut().resource_mut::<SamplingPause>().0 = None;
        app.update();
        let state = app.world().resource::<AutoGraphicsState>();
        assert!(state.running.is_some());
        assert!(state.ended_outside.is_none());
        drive_until(&mut app, 6000, adjusted);
    }

    #[test]
    fn changing_a_setting_the_ladder_is_built_from_starts_again_at_the_top_and_waits_the_warm_up() {
        let mut app = lowered_app();
        player_sets(&mut app, |graphics| {
            graphics.shadow_settings = ShadowSetting::Off
        });
        app.update();
        let rungs = rung_count(&app);
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.rung(), Some((rungs - 1, rungs)));
        assert!(!adjusted(&app));
        // the frames are still slow, but the first reading waits the warm-up and a window
        let before_reading = ((WARMUP_SECONDS + WINDOW_SECONDS) / 0.04) as usize - 10;
        let mut updates = 1;
        while updates < before_reading {
            app.update();
            updates += 1;
            assert!(!adjusted(&app), "lowered after {updates} updates");
        }
        while !adjusted(&app) && updates < 3000 {
            app.update();
            updates += 1;
        }
        assert!(adjusted(&app));
    }

    #[test]
    fn changing_the_shadow_quality_while_shadows_are_off_starts_again_at_the_top() {
        let mut app = lowered_app();
        // the shadows-off rung is in use; Low to High builds the same ladder
        player_sets(&mut app, |graphics| {
            graphics.shadow_settings = ShadowSetting::High
        });
        app.update();
        let rungs = rung_count(&app);
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.rung(), Some((rungs - 1, rungs)));
        assert!(!adjusted(&app));
    }

    fn a_boundary_gives_the_players_graphics_back_and_restarts(reason: SamplingPausedReason) {
        let mut app = lowered_app();
        app.world_mut().resource_mut::<SamplingPause>().0 = Some(reason);
        app.update();
        assert!(!adjusted(&app));
        assert!(app
            .world()
            .resource::<AutoGraphicsState>()
            .running
            .is_none());
        app.world_mut().resource_mut::<SamplingPause>().0 = None;
        app.update();
        let rungs = rung_count(&app);
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.rung(), Some((rungs - 1, rungs)));
        assert_eq!(state.phase(), Some(Phase::Steady));
        // slow frames through the warm-up and most of the first window change nothing
        for _ in 0..((WARMUP_SECONDS + WINDOW_SECONDS) / 0.04) as usize - 100 {
            app.update();
            assert!(!adjusted(&app));
        }
    }

    #[test]
    fn a_loading_screen_gives_the_players_graphics_back_and_restarts() {
        a_boundary_gives_the_players_graphics_back_and_restarts(
            SamplingPausedReason::LoadingScreen,
        );
    }

    #[test]
    fn leaving_the_world_gives_the_players_graphics_back_and_restarts() {
        a_boundary_gives_the_players_graphics_back_and_restarts(SamplingPausedReason::NotInWorld);
    }

    #[test]
    fn the_lowest_announced_rung_survives_a_boundary() {
        let mut app = lowered_app();
        // 16 ms frames: the first rung is kept, and the next reading on it starts no descent:
        // one message for each
        drive_until(&mut app, 6000, |app| raised(app) == 2);
        app.world_mut().resource_mut::<SamplingPause>().0 =
            Some(SamplingPausedReason::LoadingScreen);
        app.update();
        assert!(!adjusted(&app));
        app.world_mut().resource_mut::<SamplingPause>().0 = None;
        // the same depth is reached again after the warm-up and kept, and not announced again
        drive_until(&mut app, 6000, adjusted);
        for _ in 0..2000 {
            set_frame_ms(&mut app, 16);
            app.update();
        }
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.phase(), Some(Phase::Steady));
        assert!(adjusted(&app));
        assert_eq!(raised(&app), 2);
    }

    #[test]
    fn a_focus_pause_mid_trial_writes_the_rung_the_trial_started_from() {
        let mut app = lowered_app();
        assert!(matches!(
            app.world().resource::<AutoGraphicsState>().phase(),
            Some(Phase::TryingLower { .. })
        ));
        app.world_mut().resource_mut::<SamplingPause>().0 =
            Some(SamplingPausedReason::WindowUnfocused);
        app.update();
        assert!(!adjusted(&app));
        let state = app.world().resource::<AutoGraphicsState>();
        assert_eq!(state.phase(), Some(Phase::Steady));
    }

    #[test]
    fn rebuilding_the_ladder_while_paused_gives_the_players_graphics_back() {
        let mut app = lowered_app();
        app.world_mut().resource_mut::<SamplingPause>().0 =
            Some(SamplingPausedReason::WindowUnfocused);
        player_sets(&mut app, |graphics| graphics.bloom = BloomSetting::Off);
        app.update();
        assert!(!adjusted(&app));
    }
}
