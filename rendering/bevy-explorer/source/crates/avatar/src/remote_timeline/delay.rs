use std::collections::VecDeque;

use bevy::math::Vec3;

use super::Sample;

/// How far behind the server's clock a remote avatar plays when its delay is set instead of
/// measured, seconds: the 100 ms between a sender's regular states plus the 100 ms a state waits
/// at most for the server's tick on the tiers that carry that cadence.
pub(crate) const DELAY_SECS: f64 = 0.200;
/// How many of an avatar's newest needs set its delay: four seconds of movement at ten states a
/// second.
const NEEDS: usize = 40;
/// What a need weighs against the one that came after it: the newest weighs this, the one before
/// it this squared, and so on, over the sum of the weights. With one need the delay is that need;
/// with two, 51% the newer.
const NEED_WEIGHT: f64 = 0.95;
/// The longest need counted, seconds. A longer one is an outage, not how the link delivers, and
/// counts as this much.
const NEED_CAP_SECS: f64 = 0.600;
/// A frame longer than this is a hitch of the receiver: whatever it decoded arrived at some
/// point during it, so its receive time says nothing of the link, and no need is measured.
const HITCH_FRAME_SECS: f64 = 0.100;
/// Deviations of the needs the delay stays above their mean: none. A lost state lifts the
/// deviation far more than the mean, and a delay that follows it moves with every loss.
const DELAY_DEVIATIONS: f64 = 0.0;
/// What the delay adds to the mean need, seconds. The wait for the server's tick spreads the
/// needs of a sender that drifts against it over the tick's length, so their mean sits half a
/// tick under the longest: 25 ms on the near tier's 50 ms tick, 50 ms on the middle tier's.
const DELAY_MARGIN_SECS: f64 = 0.050;

/// How an avatar's delay follows from its needs: the shipped values are the constants above, and
/// the remote playback settings change them at run time for every remote avatar at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DelayRule {
    /// The delay is measured: the weighted mean of the avatar's needs, `deviations` of their
    /// weighted mean deviation and `margin`. Without, it is `set`.
    pub(crate) measured: bool,
    /// The delay when it is not measured, seconds ([`DELAY_SECS`]).
    pub(crate) set: f64,
    pub(crate) deviations: f64,
    /// Seconds.
    pub(crate) margin: f64,
}

impl Default for DelayRule {
    fn default() -> Self {
        Self {
            measured: true,
            set: DELAY_SECS,
            deviations: DELAY_DEVIATIONS,
            margin: DELAY_MARGIN_SECS,
        }
    }
}

/// How long a body moving at `velocity`, m/s, takes to cross one step of the position's grid,
/// `half_step` being half of it on each axis, seconds: the soonest of the axes it moves on.
/// `None` for a body that does not move.
fn step_time(velocity: Vec3, half_step: Vec3) -> Option<f64> {
    (0..3)
        .filter(|&axis| velocity[axis] != 0.0)
        .map(|axis| f64::from(2.0 * half_step[axis] / velocity[axis].abs()))
        .min_by(f64::total_cmp)
}

/// One avatar's newest needs, newest first. A need is how long after its position was due to
/// change the state that changed it arrived, seconds: what the delay has to cover.
#[derive(Default)]
struct Needs {
    recent: VecDeque<f64>,
    /// Their weighted mean and weighted mean deviation, seconds; `None` without a need.
    spread: Option<(f64, f64)>,
}

impl Needs {
    fn push(&mut self, need: f64) {
        self.recent.push_front(need.min(NEED_CAP_SECS));
        self.recent.truncate(NEEDS);
        let weights = || std::iter::successors(Some(NEED_WEIGHT), |w| Some(w * NEED_WEIGHT));
        let weighted = |of: &dyn Fn(f64) -> f64| -> f64 {
            let (sum, total) = self
                .recent
                .iter()
                .zip(weights())
                .fold((0.0, 0.0), |(sum, total), (need, w)| {
                    (sum + w * of(*need), total + w)
                });
            sum / total
        };
        let mean = weighted(&|need| need);
        self.spread = Some((mean, weighted(&|need| (need - mean).abs())));
    }

    /// The delay `rule` makes of the needs, seconds; `None` without a need.
    fn delay(&self, rule: &DelayRule) -> Option<f64> {
        let (mean, deviation) = self.spread?;
        Some(mean + rule.deviations * deviation + rule.margin)
    }
}

/// The newest regular delta taken in: the next one's need is measured from it.
#[derive(Clone, Copy)]
struct Anchor {
    server_secs: f64,
    clock_epoch: u32,
    velocity: Option<Vec3>,
}

/// Playback rate bounds. Slowing down is allowed more than speeding up: a delay has to grow
/// quickly to stop underruns and can shrink slowly. Ten percent is below what the eye reads as
/// a tempo change in a walk cycle.
const RATE_MIN: f64 = 0.90;
const RATE_MAX: f64 = 1.06;
/// How a playhead moves toward its goal: the shipped values are the constants above, and the remote
/// playback settings change them at run time for every remote avatar at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pace {
    /// The playhead dilates toward its goal; without, it plays at rate 1 and reaches a moved goal
    /// only by a jump, from more than [`HARD_RESET_SECS`] behind it.
    pub(crate) dilation: bool,
    /// The dilation's rate bounds ([`RATE_MIN`], [`RATE_MAX`]).
    pub(crate) rate_min: f64,
    pub(crate) rate_max: f64,
    /// The rate a playhead far behind in motion catches up at ([`RATE_CATCH_UP`]).
    pub(crate) catch_up_rate: f64,
    /// How far behind its goal in motion a playhead starts catching up, seconds
    /// ([`HARD_RESET_SECS`]).
    pub(crate) catch_up_after: f64,
    /// How far behind its goal in motion a playhead jumps forward to it instead, seconds
    /// ([`CATCH_UP_BEHIND_SECS`]).
    pub(crate) jump_ahead: f64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            dilation: true,
            rate_min: RATE_MIN,
            rate_max: RATE_MAX,
            catch_up_rate: RATE_CATCH_UP,
            catch_up_after: HARD_RESET_SECS,
            jump_ahead: CATCH_UP_BEHIND_SECS,
        }
    }
}

/// Rate change per second of playhead error. At this gain a 30 ms error, what a new avatar
/// starts with in a settled session, is worked off in about 0.6 s; within 5 ms of steady
/// jitter of the delay the rate moves by under 1.5 %.
const DILATION_GAIN_PER_SEC: f64 = 3.0;
/// Playhead errors below this play at rate 1.
const DILATION_DEAD_ZONE_SECS: f64 = 0.005;
/// A playhead this far behind its goal stops dilating, in motion: within the rate bounds a 250 ms
/// error takes over 4 s to work off speeding up, and the avatar would play off tempo for that
/// long. Past it the playhead catches up at [`RATE_CATCH_UP`] instead, or jumps forward to its
/// goal past [`CATCH_UP_BEHIND_SECS`]; without dilation (the self replica's ghost) and on a new
/// clock it jumps. A playhead ahead of its goal never jumps back in motion, however far: that
/// would replay the path the avatar has just walked, so it slows down at [`RATE_MIN`] instead.
/// Where the path is at rest any error past the dead zone jumps, either way: the jump draws the
/// same pose.
const HARD_RESET_SECS: f64 = 0.250;
/// Rate a playhead more than [`HARD_RESET_SECS`] behind its goal plays at, in motion, until it
/// reaches the goal (a goal moved on: the clock floor falling as late deliveries end, or the
/// delay falling). The avatar runs along the received path at most 1.7 times as fast as its
/// sender went, the bound a correction is run over within as well: faster reads as a different
/// motion rather than the sender's own hurried. It runs there instead of jumping and closing the
/// jump as an offset.
const RATE_CATCH_UP: f64 = 1.7;
/// Longest catch-up at [`RATE_CATCH_UP`], real seconds. A playhead further behind than it works
/// off in this time, [`CATCH_UP_BEHIND_SECS`], jumps to its goal instead. 700 ms of backlog
/// covers the 500 ms stall the replication cells hold (N4); a longer one is an outage, not a
/// late burst, and a second of the avatar
/// running at 1.7 times its sender's pace already reads as another motion rather than a catch-up,
/// which a single jump disturbs less. A starting value, to calibrate on recorded stalls.
const CATCH_UP_MAX_SECS: f64 = 1.0;
/// How far behind its goal a playhead in motion may be and still catch up, seconds.
const CATCH_UP_BEHIND_SECS: f64 = CATCH_UP_MAX_SECS * (RATE_CATCH_UP - 1.0);

/// The server's interest tier for this avatar, by the observer's distance: it sends the
/// avatar's deltas every 100, 100 or 200 ms, on a 50, 100 or 200 ms tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tier {
    /// Playback tells the tiers apart by their cadence, which the near and middle tiers share, and
    /// plays both as the middle tier; only the tests drive the near tier.
    #[cfg(test)]
    Near,
    Mid,
    Far,
}

impl Tier {
    /// Longest server-time gap between two deltas that is still the regular stream. A longer
    /// pair is a pause or a loss, not a measure of the network.
    pub(crate) fn interval_cap(self) -> f64 {
        match self {
            #[cfg(test)]
            Tier::Near => 0.25,
            Tier::Mid => 0.25,
            Tier::Far => 0.45,
        }
    }
}

/// One frame's advance of the playhead.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlayheadStep {
    /// Server time to sample the avatar at.
    pub(crate) t_play: f64,
    /// Server seconds played per real second this frame.
    pub(crate) rate: f64,
    /// The playhead jumped to its goal: the first frame, a playhead more than
    /// [`CATCH_UP_BEHIND_SECS`] behind its goal in motion ([`HARD_RESET_SECS`] without dilation,
    /// and either way on a new clock's first frame), an error past the dead zone where the
    /// path is at rest, or a newer state for an avatar without a delay yet. The pose jumps with
    /// it unless the sampler smooths it.
    pub(crate) hard_reset: bool,
}

/// One remote avatar's playback delay and playhead.
#[derive(Default)]
pub(crate) struct DelayController {
    rule: DelayRule,
    needs: Needs,
    previous: Option<Anchor>,
    playhead: Option<f64>,
    /// A new clock came since the last frame: the playhead's server time and the goal's may be
    /// any distance apart, either way.
    new_clock: bool,
    /// The playhead runs at [`RATE_CATCH_UP`] until it reaches its goal.
    catching_up: bool,
}

impl DelayController {
    /// Makes the delay of the needs as `rule` says from now on: the playhead reaches the new goal
    /// as it reaches any moved goal.
    pub(crate) fn tune(&mut self, rule: DelayRule) {
        self.rule = rule;
    }

    /// The delay behind the server's clock, seconds. `None` for a measured delay with no need
    /// measured yet: the avatar is then drawn at its newest state.
    pub(crate) fn target_delay(&self) -> Option<f64> {
        if self.rule.measured {
            self.needs.delay(&self.rule)
        } else {
            Some(self.rule.set)
        }
    }

    /// Takes in one of this avatar's samples; `theta` is the offset of the [`ClockFloor`] of that
    /// sample's clock after it, and `frame_dt_real` the real length of the frame that decoded it.
    ///
    /// A regular delta that follows one sent with a velocity measures a need: the position was
    /// due to change once the body had crossed one step of its grid at that velocity, and the
    /// need is how long after that, on the server's clock as this client reads it, the delta
    /// arrived. A delta that arrived before its position was due measures a need of zero: the
    /// margin alone covers it. One after a state that stood still or carried no velocity (the far
    /// tier) measures nothing.
    ///
    /// [`ClockFloor`]: super::clock::ClockFloor
    pub(crate) fn observe(&mut self, sample: &Sample, theta: f64, frame_dt_real: f64) {
        if !sample.feeds_statistics() {
            return;
        }
        let anchor = Anchor {
            server_secs: sample.server_secs,
            clock_epoch: sample.clock_epoch,
            velocity: sample.pose.velocity,
        };
        let Some(previous) = self
            .previous
            .filter(|previous| previous.clock_epoch == sample.clock_epoch)
        else {
            self.previous = Some(anchor);
            return;
        };
        if sample.server_secs <= previous.server_secs {
            return;
        }
        self.previous = Some(anchor);
        if frame_dt_real > HITCH_FRAME_SECS {
            return;
        }
        let Some(due) = previous
            .velocity
            .and_then(|velocity| step_time(velocity, sample.pose.half_step))
        else {
            return;
        };
        let need = sample.received_secs - theta - (previous.server_secs + due);
        self.needs.push(need.max(0.0));
    }

    /// A new clock: its server times need not follow the playhead's. On the next frame the
    /// playhead jumps to its goal past [`HARD_RESET_SECS`] either way, back too; a clock that
    /// runs on where the old one did keeps dilating. The needs stay: the link did not change.
    pub(crate) fn restart(&mut self) {
        self.new_clock = true;
        self.catching_up = false;
        self.previous = None;
    }

    /// [`Self::advance_to`] at the shipped [`Pace`], for a controller with a delay.
    #[cfg(test)]
    pub(crate) fn advance(
        &mut self,
        now_real: f64,
        theta: f64,
        dt_real: f64,
        at_rest: impl FnOnce(f64, f64) -> bool,
    ) -> PlayheadStep {
        self.advance_to(now_real, theta, dt_real, 0.0, at_rest, &Pace::default())
    }

    /// Draws the avatar at its newest state, of server time `newest`: it has no delay yet. A
    /// newer state moves the playhead there at once.
    fn hold(&mut self, newest: f64) -> PlayheadStep {
        self.new_clock = false;
        self.catching_up = false;
        let moved = self.playhead != Some(newest);
        self.playhead = Some(newest);
        PlayheadStep {
            t_play: newest,
            rate: 1.0,
            hard_reset: moved,
        }
    }

    /// Moves the playhead by a frame of `dt_real` real seconds toward its goal,
    /// `now_real − theta − target`, all in seconds, at `pace`. `at_rest(a, b)` tells whether the
    /// avatar's path holds still between the server times `a` and `b`: then the playhead jumps to
    /// its goal at any error past the dead zone, as the pose drawn does not change. In motion it
    /// dilates, catches up at the pace's catch-up rate from more than its catch-up threshold
    /// behind, and only jumps forward, from more than its jump-ahead behind. Without dilation it
    /// plays at rate 1 throughout and reaches a moved goal only by jumps (more than
    /// [`HARD_RESET_SECS`] behind it, at rest, on a new clock), and never catches up.
    ///
    /// Without a delay yet the playhead stays on the newest state, of server time `newest`, and
    /// its velocity carries the avatar nowhere. The first need then starts the playhead from
    /// there: it puts the goal where that state's position was due to change, less the margin.
    pub(crate) fn advance_to(
        &mut self,
        now_real: f64,
        theta: f64,
        dt_real: f64,
        newest: f64,
        at_rest: impl FnOnce(f64, f64) -> bool,
        pace: &Pace,
    ) -> PlayheadStep {
        let Some(delay) = self.target_delay() else {
            return self.hold(newest);
        };
        let goal = now_real - theta - delay;
        let dilate = pace.dilation;
        let new_clock = std::mem::take(&mut self.new_clock);
        let jumps = self.playhead.is_none_or(|t_play| {
            let error = goal - (t_play + dt_real);
            let too_far = if new_clock {
                error.abs() > HARD_RESET_SECS
            } else if dilate {
                error > pace.jump_ahead
            } else {
                error > HARD_RESET_SECS
            };
            too_far || (error.abs() >= DILATION_DEAD_ZONE_SECS && at_rest(t_play + dt_real, goal))
        });
        let step = match self.playhead {
            Some(t_play) if !jumps => {
                let error = goal - (t_play + dt_real);
                // Far behind in motion the playhead runs along the path until it reaches its goal.
                self.catching_up =
                    dilate && error > 0.0 && (self.catching_up || error > pace.catch_up_after);
                let rate = if self.catching_up {
                    pace.catch_up_rate
                } else if dilate {
                    dilation_rate(error, pace)
                } else {
                    1.0
                };
                let catch_up = dt_real * (rate - 1.0);
                if catch_up.abs() > error.abs() {
                    // A frame longer than 1 / gain would carry the playhead past its goal, as
                    // would the last frame of a catch-up.
                    self.catching_up = false;
                    PlayheadStep {
                        t_play: goal,
                        rate: 1.0 + error / dt_real,
                        hard_reset: false,
                    }
                } else {
                    PlayheadStep {
                        t_play: t_play + dt_real + catch_up,
                        rate,
                        hard_reset: false,
                    }
                }
            }
            _ => {
                self.catching_up = false;
                PlayheadStep {
                    t_play: goal,
                    rate: 1.0,
                    hard_reset: true,
                }
            }
        };
        self.playhead = Some(step.t_play);
        step
    }
}

/// Playback rate for a playhead `error` seconds behind its goal (negative: ahead), within the
/// rate bounds of `pace`.
fn dilation_rate(error: f64, pace: &Pace) -> f64 {
    if error.abs() < DILATION_DEAD_ZONE_SECS {
        return 1.0;
    }
    1.0 + (error * DILATION_GAIN_PER_SEC).clamp(pace.rate_min - 1.0, pace.rate_max - 1.0)
}

#[cfg(test)]
mod tests {
    use rand::{rngs::StdRng, Rng, SeedableRng};

    use super::*;
    use crate::remote_timeline::{buffer::tests::HALF_STEP, Pose, SampleKind};

    /// The session's clock floor, held fixed: these tests are about the delay alone.
    const THETA: f64 = 7.0;
    /// The receiver's frame, 60 Hz.
    const FRAME: f64 = 1.0 / 60.0;

    /// A path in motion everywhere, for the playhead tests.
    fn in_motion(_: f64, _: f64) -> bool {
        false
    }

    /// A controller whose delay is set to `secs` instead of measured.
    fn set_to(secs: f64) -> DelayController {
        let mut delay = DelayController::default();
        delay.tune(DelayRule {
            measured: false,
            set: secs,
            ..DelayRule::default()
        });
        delay
    }

    /// A regular delta stamped `server` and received `received`, both seconds, of a body moving
    /// at `velocity` on the wire's grid.
    fn delta(server: f64, received: f64, velocity: Option<Vec3>) -> Sample {
        Sample {
            server_secs: server,
            received_secs: received,
            kind: SampleKind::Delta,
            clock_epoch: 0,
            pose: Pose {
                velocity,
                half_step: HALF_STEP,
                ..Pose::default()
            },
        }
    }

    const WALK: Vec3 = Vec3::new(1.5, 0.0, 0.0);

    /// How long [`WALK`] takes to cross one step of the grid, seconds.
    fn walk_step_secs() -> f64 {
        f64::from(2.0 * HALF_STEP.x) / 1.5
    }

    /// Feeds `delay` deltas of a walk 100 ms apart from the stamp `from`, each arriving
    /// `lateness(k)` seconds after its stamp plus [`THETA`].
    fn walk(delay: &mut DelayController, from: f64, count: usize, lateness: impl Fn(usize) -> f64) {
        for k in 0..count {
            let s = from + 0.1 * k as f64;
            delay.observe(&delta(s, s + THETA + lateness(k), Some(WALK)), THETA, FRAME);
        }
    }

    /// A need is counted from when the previous state's position was due to change: one step of
    /// the grid at its velocity after its stamp. The first need is the delay, with the margin.
    #[test]
    fn a_need_runs_from_when_the_position_was_due_to_change() {
        let mut delay = DelayController::default();
        assert_eq!(delay.target_delay(), None);
        delay.observe(&delta(10.0, 10.0 + THETA, Some(WALK)), THETA, FRAME);
        assert_eq!(delay.target_delay(), None, "one state measures nothing");
        delay.observe(&delta(10.1, 10.15 + THETA, Some(WALK)), THETA, FRAME);
        let need = 0.15 - walk_step_secs();
        let target = delay.target_delay().unwrap();
        assert!(
            (target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6,
            "{target} s for a need of {need} s"
        );
        // A fall crosses the height's finer step first.
        let mut delay = DelayController::default();
        let fall = Vec3::new(1.5, -5.0, 0.0);
        delay.observe(&delta(10.0, 10.0 + THETA, Some(fall)), THETA, FRAME);
        delay.observe(&delta(10.1, 10.15 + THETA, Some(fall)), THETA, FRAME);
        let need = 0.15 - f64::from(2.0 * HALF_STEP.y) / 5.0;
        let target = delay.target_delay().unwrap();
        assert!((target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6);
    }

    /// Nothing is measured after a state that stood still or carried no velocity, from a state
    /// that is no regular delta, on a hitch of the receiver or across two clocks. A delta that
    /// arrived before its position was due to change measures a need of zero.
    #[test]
    fn only_a_delta_after_a_moving_one_measures_a_need() {
        let late = |previous: Sample, next: Sample, frame: f64| {
            let mut delay = DelayController::default();
            delay.observe(&previous, THETA, FRAME);
            delay.observe(&next, THETA, frame);
            delay.target_delay()
        };
        let first = delta(10.0, 10.0 + THETA, Some(WALK));
        let next = delta(10.1, 10.15 + THETA, Some(WALK));
        assert!(late(first, next, FRAME).is_some());

        let still = delta(10.0, 10.0 + THETA, Some(Vec3::ZERO));
        assert_eq!(late(still, next, FRAME), None, "after a state at rest");
        let far = delta(10.0, 10.0 + THETA, None);
        assert_eq!(
            late(far, next, FRAME),
            None,
            "after a state without velocity"
        );
        let full = Sample {
            kind: SampleKind::Full,
            ..next
        };
        assert_eq!(late(first, full, FRAME), None, "a full state");
        assert_eq!(late(first, next, 0.15), None, "a hitch");
        let other_clock = Sample {
            clock_epoch: 1,
            ..next
        };
        assert_eq!(late(first, other_clock, FRAME), None, "another clock");
        let slow = Some(Vec3::new(0.2, 0.0, 0.0));
        let early = late(
            delta(10.0, 10.0 + THETA, slow),
            delta(10.1, 10.15 + THETA, slow),
            FRAME,
        );
        assert_eq!(
            early,
            Some(DELAY_MARGIN_SECS),
            "0.2 m/s crosses a step in 312 ms"
        );
    }

    /// The newest need weighs 0.95, the one before it 0.95², and so on over the newest forty:
    /// two needs count 51% the newer, and the forty-first is forgotten.
    #[test]
    fn the_newest_needs_weigh_the_most() {
        let rule = DelayRule {
            deviations: 0.0,
            margin: 0.0,
            ..DelayRule::default()
        };
        let mut needs = Needs::default();
        assert_eq!(needs.delay(&rule), None);
        needs.push(0.100);
        assert!((needs.delay(&rule).unwrap() - 0.100).abs() < 1e-12);
        needs.push(0.200);
        let newer = 1.0 / (1.0 + NEED_WEIGHT);
        let mean = needs.delay(&rule).unwrap();
        assert!((mean - (0.200 * newer + 0.100 * (1.0 - newer))).abs() < 1e-12);
        assert!((0.151..0.152).contains(&mean), "{mean}");

        // An outage counts as the cap, and leaves with the fortieth need after it.
        let mut needs = Needs::default();
        needs.push(5.0);
        assert!((needs.delay(&rule).unwrap() - NEED_CAP_SECS).abs() < 1e-12);
        for _ in 0..NEEDS - 1 {
            needs.push(0.100);
        }
        assert!(needs.delay(&rule).unwrap() > 0.100);
        needs.push(0.100);
        assert!((needs.delay(&rule).unwrap() - 0.100).abs() < 1e-12);
    }

    /// A sender whose states drift against the server's tick has needs that cycle over the tick's
    /// length. On a 50 ms tick the delay covers the top of the cycle with 20 to 40 ms to spare;
    /// on a 100 ms tick it sits within 15 ms of the top. A sender locked to the tick plays at its
    /// need plus the margin.
    #[test]
    fn the_delay_reaches_the_top_of_a_senders_cycle() {
        for (tick, spare) in [(0.05, 0.020..0.040), (0.1, -0.015..0.015)] {
            let mut delay = DelayController::default();
            // The wait for the tick walks through its length every seven states.
            let wait = |k: usize| tick * (k % 7) as f64 / 7.0;
            walk(&mut delay, 10.0, 80, wait);
            let top = 0.1 + tick * 6.0 / 7.0 - walk_step_secs();
            let target = delay.target_delay().unwrap();
            assert!(
                spare.contains(&(target - top)),
                "a {tick} s tick: {target} s for needs up to {top} s"
            );
        }
        let mut delay = DelayController::default();
        walk(&mut delay, 10.0, 80, |_| 0.005);
        let target = delay.target_delay().unwrap();
        let need = 0.105 - walk_step_secs();
        assert!((target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6);
    }

    /// Without a need the playhead sits on the newest state, jumping to each newer one as it
    /// comes. The first need starts it from there without a jump: the goal is where that state's
    /// position was due to change, less the margin.
    #[test]
    fn an_avatar_without_a_delay_is_drawn_at_its_newest_state() {
        let mut delay = DelayController::default();
        let pace = Pace::default();
        let mut now = 10.0 + THETA;
        let step = delay.advance_to(now, THETA, FRAME, 10.0, in_motion, &pace);
        assert_eq!((step.t_play, step.hard_reset), (10.0, true));
        now += FRAME;
        let step = delay.advance_to(now, THETA, FRAME, 10.0, in_motion, &pace);
        assert_eq!((step.t_play, step.hard_reset), (10.0, false));
        // A newer state of a body at rest measures nothing: the playhead jumps to it.
        delay.observe(&delta(10.0, 10.0 + THETA, Some(Vec3::ZERO)), THETA, FRAME);
        delay.observe(&delta(11.0, 11.0 + THETA, Some(WALK)), THETA, FRAME);
        now = 11.0 + THETA;
        let step = delay.advance_to(now, THETA, FRAME, 11.0, in_motion, &pace);
        assert_eq!((step.t_play, step.hard_reset), (11.0, true));

        // The walk's second state arrives 150 ms after the first's stamp, and measures.
        now = 11.15 + THETA;
        delay.observe(&delta(11.1, now, Some(WALK)), THETA, FRAME);
        let step = delay.advance_to(now, THETA, FRAME, 11.1, in_motion, &pace);
        assert!(!step.hard_reset, "the first need jumped the playhead");
        let due = 11.0 + walk_step_secs();
        assert!(
            (11.0..due).contains(&step.t_play),
            "the playhead at {} starts from the state at 11 s toward {due}",
            step.t_play
        );
    }

    /// A delay set longer moves the goal back: the playhead slows into it instead of jumping
    /// back to it, so the avatar never replays its path.
    #[test]
    fn a_delay_set_longer_never_moves_the_playhead_back() {
        let mut delay = set_to(DELAY_SECS);
        assert_eq!(delay.target_delay(), Some(DELAY_SECS));
        // A delay that is set does not follow the needs.
        walk(&mut delay, 10.0, 20, |_| 0.3);
        assert_eq!(delay.target_delay(), Some(DELAY_SECS));
        let mut now = 100.0;
        let mut previous = delay.advance(now, THETA, FRAME, in_motion).t_play;
        delay.tune(DelayRule {
            measured: false,
            set: DELAY_SECS + 0.4,
            ..DelayRule::default()
        });
        loop {
            now += FRAME;
            let step = delay.advance(now, THETA, FRAME, in_motion);
            assert!(step.t_play > previous, "the playhead went back at {now}");
            assert!(!step.hard_reset, "the playhead jumped at {now}");
            assert!(
                (RATE_MIN..=1.0).contains(&step.rate),
                "rate {} at {now}",
                step.rate
            );
            previous = step.t_play;
            let goal = now - THETA - delay.target_delay().unwrap();
            if (step.t_play - goal).abs() < DILATION_DEAD_ZONE_SECS {
                break;
            }
            assert!(now < 110.0, "the playhead did not reach its goal");
        }
    }

    #[test]
    fn the_rate_stays_within_its_bounds() {
        assert_eq!(dilation_rate(0.2, &Pace::default()), RATE_MAX);
        assert_eq!(dilation_rate(-0.2, &Pace::default()), RATE_MIN);
        assert_eq!(dilation_rate(0.003, &Pace::default()), 1.0);
        assert!((dilation_rate(0.01, &Pace::default()) - 1.03).abs() < 1e-12);

        let mut rng = StdRng::seed_from_u64(11);
        let mut delay = set_to(DELAY_SECS);
        let mut theta = THETA;
        let mut now = 0.0;
        let (mut lowest, mut highest) = (f64::MAX, f64::MIN);
        delay.advance(now, theta, 0.0, in_motion);
        for frame in 0..20_000 {
            let dt = rng.gen_range(1.0 / 144.0..1.0 / 20.0);
            now += dt;
            if frame % 300 == 0 {
                // The floor steps, short of a hard reset.
                theta += rng.gen_range(-0.2..0.2);
            }
            let step = delay.advance(now, theta, dt, in_motion);
            assert!(!step.hard_reset, "frame {frame}");
            assert!(
                (RATE_MIN..=RATE_MAX).contains(&step.rate),
                "rate {}",
                step.rate
            );
            lowest = lowest.min(step.rate);
            highest = highest.max(step.rate);
        }
        assert_eq!((lowest, highest), (RATE_MIN, RATE_MAX));
    }

    /// A new avatar in a settled session starts within about 30 ms of its delay: the playhead
    /// works that off within 0.7 s, either way, without stepping back and only toward the goal.
    #[test]
    fn the_playhead_dilates_to_a_new_goal_within_0_7s() {
        for shift in [0.03, -0.03] {
            let mut delay = set_to(DELAY_SECS);
            let dt = 1.0 / 60.0;
            let mut now = 100.0;
            delay.advance(now, THETA, dt, in_motion);
            let mut previous = f64::MIN;
            // The goal moves 30 ms later (earlier), as a delay 30 ms shorter (longer) moves it.
            let theta = THETA - shift;
            for frame in 0..42 {
                now += dt;
                let step = delay.advance(now, theta, dt, in_motion);
                assert!(
                    step.t_play > previous,
                    "shift {shift}, frame {frame}: the playhead went back"
                );
                assert!(
                    (step.rate - 1.0) * shift >= 0.0,
                    "shift {shift}, frame {frame}: rate {}",
                    step.rate
                );
                previous = step.t_play;
            }
            let error = now - theta - delay.target_delay().unwrap() - previous;
            assert!(
                error.abs() < DILATION_DEAD_ZONE_SECS,
                "shift {shift}: error {error} after 0.7 s"
            );
        }
    }

    #[test]
    fn a_frame_longer_than_the_gain_stops_the_playhead_at_its_goal() {
        // A 2 s frame at a 30 ms error: the bounded rate alone would carry it 120 ms or more,
        // past the goal.
        for shift in [0.03, -0.03] {
            let mut delay = set_to(DELAY_SECS);
            delay.advance(100.0, THETA, FRAME, in_motion);
            let theta = THETA - shift;
            let step = delay.advance(102.0, theta, 2.0, in_motion);
            let goal = 102.0 - theta - delay.target_delay().unwrap();
            assert!(!step.hard_reset, "shift {shift}");
            assert!(
                (step.t_play - goal).abs() < 1e-9,
                "shift {shift}: playhead {} past its goal {goal}",
                step.t_play
            );
            assert!(
                (step.rate - (1.0 + shift / 2.0)).abs() < 1e-9,
                "shift {shift}: rate {}",
                step.rate
            );
        }
    }

    /// A playhead more than 250 ms behind its goal catches up at 1.7, and jumps to the goal only
    /// from more than 700 ms behind; any other error dilates, and one ahead of the goal slows the
    /// playhead down however far it is.
    #[test]
    fn a_playhead_error_past_250ms_catches_up_past_700ms_resets_and_below_dilates() {
        let dt = 1.0 / 60.0;
        for (shift, reset, rate) in [
            (0.24, false, RATE_MAX),
            (0.26, false, RATE_CATCH_UP),
            (0.69, false, RATE_CATCH_UP),
            (0.71, true, 1.0),
            (-0.24, false, RATE_MIN),
            (-0.26, false, RATE_MIN),
            (-2.0, false, RATE_MIN),
        ] {
            let mut delay = set_to(DELAY_SECS);
            assert!(
                delay.advance(100.0, THETA, dt, in_motion).hard_reset,
                "the first frame starts at the goal"
            );
            // The goal moves by `shift` on top of the frame.
            let theta = THETA - shift;
            let step = delay.advance(100.0 + dt, theta, dt, in_motion);
            assert_eq!(step.hard_reset, reset, "shift {shift}");
            if reset {
                let goal = 100.0 + dt - theta - delay.target_delay().unwrap();
                assert_eq!(step.t_play, goal, "shift {shift}");
            }
            assert_eq!(step.rate, rate, "shift {shift}");
        }
    }

    /// A playhead 400 ms behind its goal in motion, as when the goal moves on after a burst of
    /// late states, runs along the path at 1.7 until it reaches the goal, in 0.4 / 0.7 s, without
    /// a jump; then it plays at rate 1.
    #[test]
    fn a_playhead_far_behind_in_motion_runs_to_its_goal_at_1_7() {
        let dt = 1.0 / 60.0;
        let mut delay = set_to(DELAY_SECS);
        delay.advance(100.0, THETA, dt, in_motion);
        let theta = THETA - 0.4;
        let mut now = 100.0;
        let mut previous = f64::MIN;
        let mut frames = 0u32;
        loop {
            now += dt;
            frames += 1;
            let step = delay.advance(now, theta, dt, in_motion);
            assert!(!step.hard_reset, "frame {frames}: the playhead jumped");
            assert!(
                step.t_play > previous,
                "frame {frames}: the playhead went back"
            );
            previous = step.t_play;
            let goal = now - theta - delay.target_delay().unwrap();
            if (step.t_play - goal).abs() < 1e-9 {
                break;
            }
            assert_eq!(step.rate, RATE_CATCH_UP, "frame {frames}");
            assert!(frames < 120, "the playhead did not reach its goal");
        }
        let secs = f64::from(frames) * dt;
        let expected = 0.4 / (RATE_CATCH_UP - 1.0);
        assert!(
            (secs - expected).abs() < 2.0 * dt,
            "{secs} s, not {expected} s"
        );
        let step = delay.advance(now + dt, theta, dt, in_motion);
        assert_eq!(step.rate, 1.0);
        assert!(!step.hard_reset);
    }

    /// On a new clock the goal may be anywhere: past 250 ms the playhead jumps to it once,
    /// back too; a clock that runs on where the old one did keeps dilating.
    #[test]
    fn a_new_clock_jumps_the_playhead_back_once() {
        let dt = 1.0 / 60.0;
        for (shift, reset) in [(-0.24, false), (-0.26, true), (-100.0, true), (0.26, true)] {
            let mut delay = set_to(DELAY_SECS);
            delay.advance(100.0, THETA, dt, in_motion);
            delay.restart();
            let theta = THETA - shift;
            let step = delay.advance(100.0 + dt, theta, dt, in_motion);
            assert_eq!(step.hard_reset, reset, "shift {shift}");
            // The frame after plays by the usual rule: no jump back.
            let step = delay.advance(100.0 + 2.0 * dt, theta + 1.0, dt, in_motion);
            assert!(!step.hard_reset, "shift {shift}: jumped back a second time");
        }
    }

    /// Where the path is at rest the playhead jumps to its goal at any error past the dead
    /// zone, asked about the span it would jump; in motion the same error dilates.
    #[test]
    fn at_rest_the_playhead_jumps_to_its_goal() {
        let dt = 1.0 / 60.0;
        for (shift, resting, reset) in [
            (0.03, true, true),
            (-0.03, true, true),
            (0.003, true, false),
            (0.03, false, false),
        ] {
            let mut delay = set_to(DELAY_SECS);
            let first = delay.advance(100.0, THETA, dt, in_motion).t_play;
            let theta = THETA - shift;
            let goal = 100.0 + dt - theta - delay.target_delay().unwrap();
            let mut asked = None;
            let step = delay.advance(100.0 + dt, theta, dt, |a, b| {
                asked = Some((a, b));
                resting
            });
            assert_eq!(step.hard_reset, reset, "shift {shift}, at rest {resting}");
            if reset {
                assert_eq!(step.t_play, goal, "shift {shift}");
                assert_eq!(asked, Some((first + dt, goal)));
            }
        }
    }
}
