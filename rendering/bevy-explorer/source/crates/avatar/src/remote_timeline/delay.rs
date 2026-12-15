use std::collections::VecDeque;

use bevy::math::Vec3;

use super::{Sample, SampleKind};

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
    /// weighted mean deviation and `margin`. Without, and until the avatar has a need, it is
    /// `set`.
    pub(crate) measured: bool,
    /// The delay when it is not measured, or not yet, seconds ([`DELAY_SECS`]).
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

/// The newest state taken in: the next one's need is measured from it.
#[derive(Clone, Copy)]
struct Anchor {
    server_secs: f64,
    clock_epoch: u32,
    velocity: Option<Vec3>,
}

/// Playback rate bounds: the playhead closes on its goal at up to a quarter of real time, either
/// way.
const RATE_MIN: f64 = 0.75;
const RATE_MAX: f64 = 1.25;
/// The most the playback rate changes in a second: from rate 1 it reaches a bound in half a
/// second. The rate is never set, only changed by up to this, so the avatar's tempo has no step.
const RATE_CHANGE_PER_SEC: f64 = 0.5;
/// The rate's distance from 1 per second of playhead error, near the goal: the error halves
/// about every 0.35 s, and 5 ms of it moves the rate by 1 %. It applies within
/// `RATE_CHANGE_PER_SEC / LANDING_PER_SEC²` of the goal, 125 ms, where slowing back to rate 1 at
/// this gain asks for no more than [`RATE_CHANGE_PER_SEC`].
const LANDING_PER_SEC: f64 = 2.0;
/// A playhead further behind its goal than this jumps forward to it, seconds (a goal moved on:
/// the clock floor falling as late deliveries end). Within the rate bounds it would run ahead of
/// its sender's pace for three seconds and more, which a single jump disturbs less. It covers
/// the 500 ms stall the replication cells hold (N4); a longer one is an outage, not a late burst.
const JUMP_AHEAD_SECS: f64 = 0.7;
/// How a playhead moves toward its goal: the shipped values are the constants above, and the remote
/// playback settings change them at run time for every remote avatar at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pace {
    /// The playhead eases toward its goal; without, it plays at rate 1 and reaches a moved goal
    /// only by a jump, from more than [`HARD_RESET_SECS`] behind it.
    pub(crate) dilation: bool,
    /// The rate's bounds ([`RATE_MIN`], [`RATE_MAX`]).
    pub(crate) rate_min: f64,
    pub(crate) rate_max: f64,
    /// The most the rate changes in a second ([`RATE_CHANGE_PER_SEC`]).
    pub(crate) rate_change: f64,
    /// The rate's distance from 1 per second of error, near the goal ([`LANDING_PER_SEC`]).
    pub(crate) landing: f64,
    /// How far behind its goal a playhead jumps forward to it instead of easing, seconds
    /// ([`JUMP_AHEAD_SECS`]).
    pub(crate) jump_ahead: f64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            dilation: true,
            rate_min: RATE_MIN,
            rate_max: RATE_MAX,
            rate_change: RATE_CHANGE_PER_SEC,
            landing: LANDING_PER_SEC,
            jump_ahead: JUMP_AHEAD_SECS,
        }
    }
}

impl Pace {
    /// The rate, less 1, a playhead `error` seconds behind its goal (negative: ahead) heads for:
    /// the fastest it can close at and still slow to rate 1 on the goal, changing its rate by no
    /// more than [`Self::rate_change`] a second, within the rate bounds. Near the goal that is
    /// [`Self::landing`] times the error, which fades to rate 1 with no step.
    fn closing(&self, error: f64) -> f64 {
        let near = self.rate_change / (self.landing * self.landing);
        let closing = if error.abs() <= near {
            self.landing * error
        } else {
            error.signum() * (2.0 * self.rate_change * (error.abs() - near / 2.0)).sqrt()
        };
        closing.clamp(self.rate_min - 1.0, self.rate_max - 1.0)
    }
}

/// On a new clock a playhead this far from its goal, either way, jumps to it, seconds: the two
/// clocks' times are not comparable, so the distance is no error to ease off. Without dilation a
/// playhead this far behind its goal jumps forward to it as well. On one clock a playhead ahead
/// of its goal never jumps back, however far: that would replay the path the avatar has just
/// walked, so it slows down instead, or without dilation plays on.
const HARD_RESET_SECS: f64 = 0.250;

/// The server's interest tier for this avatar, by the observer's distance: it sends the
/// avatar's deltas every 100, 100 or 200 ms, on a 50, 100 or 200 ms tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tier {
    /// The near tier too: playback tells the tiers apart by their cadence, which the near and
    /// middle tiers share.
    Mid,
    Far,
}

impl Tier {
    /// Longest server-time gap between two deltas that is still the regular stream. A longer
    /// pair is a pause or a loss, not a measure of the network.
    pub(crate) fn interval_cap(self) -> f64 {
        match self {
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
    /// [`JUMP_AHEAD_SECS`] behind its goal ([`HARD_RESET_SECS`] without dilation, and either way
    /// on a new clock's first frame). The pose jumps with it unless the sampler smooths it.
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
    /// The playhead's rate less 1. Each frame changes it by at most [`Pace::rate_change`] a
    /// second; a jump starts it over at 0.
    closing: f64,
}

impl DelayController {
    /// Makes the delay of the needs as `rule` says from now on: the playhead reaches the new goal
    /// as it reaches any moved goal.
    pub(crate) fn tune(&mut self, rule: DelayRule) {
        self.rule = rule;
    }

    /// The delay behind the server's clock, seconds. A measured delay is the set one until the
    /// avatar has a need to measure it from.
    pub(crate) fn target_delay(&self) -> f64 {
        self.needs
            .delay(&self.rule)
            .filter(|_| self.rule.measured)
            .unwrap_or(self.rule.set)
    }

    /// Takes in one of this avatar's samples; `theta` is the offset of the [`ClockFloor`] of that
    /// sample's clock after it, `None` while that clock has none, and `frame_dt_real` the real
    /// length of the frame that decoded it.
    ///
    /// A regular delta that follows a state sent with a velocity measures a need: the position
    /// was due to change once the body had crossed one step of its grid at that velocity, and the
    /// need is how long after that, on the server's clock as this client reads it, the delta
    /// arrived. A delta that arrived before its position was due measures a need of zero: the
    /// margin alone covers it. One after a state that stood still or carried no velocity (the far
    /// tier) measures nothing.
    ///
    /// A state that stands in for a lost part of the stream (a resync's reply, a full state)
    /// measures a need as a delta does: a stop that was lost is measured when the reply to the
    /// silence probe brings it, not by the pause that follows it. A join or a teleport measures
    /// nothing, since the player was not on its way there, and the next need is measured from it.
    /// So is a state that comes before its clock has an offset: there is nothing to tell how late
    /// it is by. A state a later message brought ([`SampleKind::Change`]) measures nothing and
    /// nothing is measured from it: it arrived with that message, however long before it is
    /// stamped.
    ///
    /// [`ClockFloor`]: super::clock::ClockFloor
    pub(crate) fn observe(&mut self, sample: &Sample, theta: Option<f64>, frame_dt_real: f64) {
        if sample.kind == SampleKind::Change {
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
        let Some(theta) = theta else {
            return;
        };
        if !sample.continues_stream() || frame_dt_real > HITCH_FRAME_SECS {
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
        self.previous = None;
    }

    /// [`Self::advance_to`] at the shipped [`Pace`].
    #[cfg(test)]
    pub(crate) fn advance(&mut self, now_real: f64, theta: f64, dt_real: f64) -> PlayheadStep {
        self.advance_to(now_real, theta, dt_real, &Pace::default())
    }

    /// Moves the playhead by a frame of `dt_real` real seconds toward its goal,
    /// `now_real − theta − target`, all in seconds, at `pace`. Its rate changes by at most the
    /// pace's rate change a second, toward [`Pace::closing`] of its error: it leaves rate 1
    /// gradually, closes within the rate bounds and slows back to rate 1 as it reaches the goal.
    /// It jumps only forward, from more than the pace's jump-ahead behind. Without dilation it
    /// plays at rate 1 throughout and reaches a moved goal only by jumps: from more than
    /// [`HARD_RESET_SECS`] behind it, and on a new clock.
    pub(crate) fn advance_to(
        &mut self,
        now_real: f64,
        theta: f64,
        dt_real: f64,
        pace: &Pace,
    ) -> PlayheadStep {
        let goal = now_real - theta - self.target_delay();
        let dilate = pace.dilation;
        let new_clock = std::mem::take(&mut self.new_clock);
        let jumps = self.playhead.is_none_or(|t_play| {
            let error = goal - (t_play + dt_real);
            if new_clock {
                error.abs() > HARD_RESET_SECS
            } else if dilate {
                error > pace.jump_ahead
            } else {
                error > HARD_RESET_SECS
            }
        });
        let step = match self.playhead {
            Some(t_play) if !jumps => {
                let error = goal - (t_play + dt_real);
                self.closing = if dilate {
                    let wanted = pace.closing(error);
                    let most = pace.rate_change * dt_real;
                    if (wanted - self.closing).abs() <= most {
                        wanted
                    } else {
                        self.closing + most.copysign(wanted - self.closing)
                    }
                } else {
                    0.0
                };
                let closed = dt_real * self.closing;
                if dt_real * pace.landing > 1.0
                    && closed * error > 0.0
                    && closed.abs() > error.abs()
                {
                    // A frame longer than 1 / landing would carry the playhead past its goal.
                    self.closing = 0.0;
                    PlayheadStep {
                        t_play: goal,
                        rate: 1.0 + error / dt_real,
                        hard_reset: false,
                    }
                } else {
                    PlayheadStep {
                        t_play: t_play + dt_real + closed,
                        rate: 1.0 + self.closing,
                        hard_reset: false,
                    }
                }
            }
            _ => {
                self.closing = 0.0;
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

#[cfg(test)]
mod tests {
    use rand::{rngs::StdRng, Rng, SeedableRng};

    use super::*;
    use crate::remote_timeline::{buffer::tests::HALF_STEP, Pose, SampleKind};

    /// The session's clock floor, held fixed: these tests are about the delay alone.
    const THETA: f64 = 7.0;
    /// The receiver's frame, 60 Hz.
    const FRAME: f64 = 1.0 / 60.0;

    /// A playhead within this of its goal has reached it, for these tests, seconds.
    const LANDED: f64 = 0.005;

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
            delay.observe(
                &delta(s, s + THETA + lateness(k), Some(WALK)),
                Some(THETA),
                FRAME,
            );
        }
    }

    /// A need is counted from when the previous state's position was due to change: one step of
    /// the grid at its velocity after its stamp. The first need is the delay, with the margin.
    #[test]
    fn a_need_runs_from_when_the_position_was_due_to_change() {
        let mut delay = DelayController::default();
        assert_eq!(delay.target_delay(), DELAY_SECS);
        delay.observe(&delta(10.0, 10.0 + THETA, Some(WALK)), Some(THETA), FRAME);
        assert_eq!(
            delay.target_delay(),
            DELAY_SECS,
            "one state measures nothing"
        );
        delay.observe(&delta(10.1, 10.15 + THETA, Some(WALK)), Some(THETA), FRAME);
        let need = 0.15 - walk_step_secs();
        let target = delay.target_delay();
        assert!(
            (target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6,
            "{target} s for a need of {need} s"
        );
        // A fall crosses the height's finer step first.
        let mut delay = DelayController::default();
        let fall = Vec3::new(1.5, -5.0, 0.0);
        delay.observe(&delta(10.0, 10.0 + THETA, Some(fall)), Some(THETA), FRAME);
        delay.observe(&delta(10.1, 10.15 + THETA, Some(fall)), Some(THETA), FRAME);
        let need = 0.15 - f64::from(2.0 * HALF_STEP.y) / 5.0;
        let target = delay.target_delay();
        assert!((target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6);
    }

    /// Nothing is measured after a state that stood still or carried no velocity, from a join or
    /// a teleport, on a hitch of the receiver or across two clocks. A delta that arrived before
    /// its position was due to change measures a need of zero.
    #[test]
    fn only_a_delta_after_a_moving_one_measures_a_need() {
        let late = |previous: Sample, next: Sample, frame: f64| {
            let mut delay = DelayController::default();
            delay.observe(&previous, Some(THETA), FRAME);
            delay.observe(&next, Some(THETA), frame);
            delay.needs.delay(&delay.rule)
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
        for kind in [SampleKind::Join, SampleKind::Teleport] {
            let outside = Sample { kind, ..next };
            assert_eq!(late(first, outside, FRAME), None, "{kind:?}");
        }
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

    /// A stop that was lost measures a need when the reply to the silence probe brings it: how
    /// long after the last moving state's position was due to change the reply arrived. The
    /// player's next movement measures nothing, however long it stood.
    #[test]
    fn a_lost_stop_is_measured_by_its_recovery_and_not_by_the_pause() {
        for kind in [SampleKind::ResyncReply, SampleKind::Full] {
            let mut delay = DelayController::default();
            delay.observe(&delta(10.0, 10.0 + THETA, Some(WALK)), Some(THETA), FRAME);
            let recovered = Sample {
                kind,
                ..delta(10.1, 10.45 + THETA, Some(Vec3::ZERO))
            };
            delay.observe(&recovered, Some(THETA), FRAME);
            let need = 0.45 - walk_step_secs();
            let target = delay.target_delay();
            assert!(
                (target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6,
                "{kind:?}: {target} s for a need of {need} s"
            );
            delay.observe(&delta(40.0, 40.0 + THETA, Some(WALK)), Some(THETA), FRAME);
            assert_eq!(
                delay.target_delay(),
                target,
                "{kind:?}: after standing 30 s"
            );
        }
    }

    /// A state that comes before its clock has an offset measures nothing: its own offset would
    /// read the server time since the state before it as lateness. The next need is measured
    /// from it.
    #[test]
    fn a_state_before_its_clock_has_an_offset_measures_nothing() {
        let mut delay = DelayController::default();
        delay.observe(&delta(10.0, 10.0 + THETA, Some(WALK)), None, FRAME);
        let full = Sample {
            kind: SampleKind::Full,
            ..delta(10.5, 10.5 + THETA, Some(WALK))
        };
        delay.observe(&full, None, FRAME);
        assert_eq!(delay.target_delay(), DELAY_SECS);

        delay.observe(&delta(10.6, 10.65 + THETA, Some(WALK)), Some(THETA), FRAME);
        let need = 0.15 - walk_step_secs();
        let target = delay.target_delay();
        assert!(
            (target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6,
            "{target} s for a need of {need} s"
        );
    }

    /// A join or a teleport measures nothing, and the next delta's need is measured from it: a
    /// player announced again moving, 30 s after its last state, measures only how late its next
    /// delta is.
    #[test]
    fn a_join_or_a_teleport_is_measured_from() {
        for kind in [SampleKind::Join, SampleKind::Teleport] {
            let mut delay = DelayController::default();
            delay.observe(&delta(10.0, 10.0 + THETA, Some(WALK)), Some(THETA), FRAME);
            let back = Sample {
                kind,
                ..delta(40.0, 40.0 + THETA, Some(WALK))
            };
            delay.observe(&back, Some(THETA), FRAME);
            assert_eq!(delay.target_delay(), DELAY_SECS, "{kind:?}");
            delay.observe(&delta(40.1, 40.15 + THETA, Some(WALK)), Some(THETA), FRAME);
            let need = 0.15 - walk_step_secs();
            let target = delay.target_delay();
            assert!(
                (target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6,
                "{kind:?}: {target} s for a need of {need} s"
            );
        }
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
            let target = delay.target_delay();
            assert!(
                spare.contains(&(target - top)),
                "a {tick} s tick: {target} s for needs up to {top} s"
            );
        }
        let mut delay = DelayController::default();
        walk(&mut delay, 10.0, 80, |_| 0.005);
        let target = delay.target_delay();
        let need = 0.105 - walk_step_secs();
        assert!((target - (need + DELAY_MARGIN_SECS)).abs() < 1e-6);
    }

    /// Until it has a need an avatar plays the set delay behind the server's clock, from its
    /// first frame: a state that moves is played from the state before it. The first need moves
    /// the goal, and the playhead closes on it without a jump.
    #[test]
    fn an_avatar_without_a_need_plays_the_set_delay_behind() {
        let mut delay = DelayController::default();
        assert_eq!(delay.target_delay(), DELAY_SECS);
        let mut now = 10.0 + THETA;
        let step = delay.advance(now, THETA, FRAME);
        assert_eq!((step.t_play, step.hard_reset), (10.0 - DELAY_SECS, true));
        // A newer state of a body at rest measures nothing: the playhead plays on.
        delay.observe(
            &delta(10.0, 10.0 + THETA, Some(Vec3::ZERO)),
            Some(THETA),
            FRAME,
        );
        delay.observe(&delta(11.0, 11.0 + THETA, Some(WALK)), Some(THETA), FRAME);
        assert_eq!(delay.target_delay(), DELAY_SECS);
        while now < 11.15 + THETA {
            now += FRAME;
            let step = delay.advance(now, THETA, FRAME);
            let goal = now - THETA - DELAY_SECS;
            assert!(!step.hard_reset && (step.t_play - goal).abs() < 1e-9);
        }

        // The walk's second state arrives 150 ms after the first's stamp, and measures.
        delay.observe(&delta(11.1, 11.15 + THETA, Some(WALK)), Some(THETA), FRAME);
        let measured = delay.target_delay();
        assert!(measured < DELAY_SECS, "{measured} s");
        for _ in 0..90 {
            now += FRAME;
            let step = delay.advance(now, THETA, FRAME);
            assert!(!step.hard_reset, "the first need jumped the playhead");
            assert!((1.0..=RATE_MAX).contains(&step.rate), "rate {}", step.rate);
        }
        let landed = delay.advance(now + FRAME, THETA, FRAME).t_play;
        let goal = now + FRAME - THETA - measured;
        assert!((landed - goal).abs() < LANDED, "{landed} s for {goal} s");
    }

    /// A delay set longer moves the goal back: the playhead slows into it instead of jumping
    /// back to it, so the avatar never replays its path.
    #[test]
    fn a_delay_set_longer_never_moves_the_playhead_back() {
        let mut delay = set_to(DELAY_SECS);
        assert_eq!(delay.target_delay(), DELAY_SECS);
        // A delay that is set does not follow the needs.
        walk(&mut delay, 10.0, 20, |_| 0.3);
        assert_eq!(delay.target_delay(), DELAY_SECS);
        let mut now = 100.0;
        let mut previous = delay.advance(now, THETA, FRAME).t_play;
        delay.tune(DelayRule {
            measured: false,
            set: DELAY_SECS + 0.4,
            ..DelayRule::default()
        });
        loop {
            now += FRAME;
            let step = delay.advance(now, THETA, FRAME);
            assert!(step.t_play > previous, "the playhead went back at {now}");
            assert!(!step.hard_reset, "the playhead jumped at {now}");
            assert!(
                (RATE_MIN..=1.0).contains(&step.rate),
                "rate {} at {now}",
                step.rate
            );
            previous = step.t_play;
            let goal = now - THETA - delay.target_delay();
            if (step.t_play - goal).abs() < LANDED {
                break;
            }
            assert!(now < 110.0, "the playhead did not reach its goal");
        }
    }

    /// The rate stays within its bounds and changes by no more than its change a second, however
    /// the goal moves and however long the frames are.
    #[test]
    fn the_rate_stays_within_its_bounds_and_never_steps() {
        let pace = Pace::default();
        assert_eq!(pace.closing(1.0), RATE_MAX - 1.0);
        assert_eq!(pace.closing(-1.0), RATE_MIN - 1.0);
        assert_eq!(pace.closing(0.0), 0.0);
        assert!((pace.closing(0.005) - 0.01).abs() < 1e-12);
        // Where the landing ends, the fastest rate that can still slow onto the goal takes over
        // at the same rate.
        let firm = Pace {
            landing: 4.0,
            ..pace
        };
        let near = firm.rate_change / (firm.landing * firm.landing);
        assert!((firm.closing(near) - 0.125).abs() < 1e-12);
        assert!((firm.closing(near + 1e-9) - firm.closing(near)).abs() < 1e-6);
        let braking = (2.0 * firm.rate_change * (0.07 - near / 2.0)).sqrt();
        assert!((firm.closing(0.07) - braking).abs() < 1e-12);

        let mut rng = StdRng::seed_from_u64(11);
        let mut delay = set_to(DELAY_SECS);
        let mut theta = THETA;
        let mut now = 0.0;
        let (mut lowest, mut highest) = (f64::MAX, f64::MIN);
        let mut previous = delay.advance(now, theta, 0.0).rate;
        for frame in 0..20_000 {
            let dt = rng.gen_range(1.0 / 144.0..1.0 / 20.0);
            now += dt;
            if frame % 300 == 0 {
                // The goal steps, short of a jump.
                theta += rng.gen_range(-0.5..0.5);
            }
            let step = delay.advance(now, theta, dt);
            assert!(!step.hard_reset, "frame {frame}");
            assert!(
                (RATE_MIN..=RATE_MAX).contains(&step.rate),
                "rate {}",
                step.rate
            );
            assert!(
                (step.rate - previous).abs() <= RATE_CHANGE_PER_SEC * dt + 1e-12,
                "frame {frame}: the rate stepped from {previous} to {}",
                step.rate
            );
            previous = step.rate;
            lowest = lowest.min(step.rate);
            highest = highest.max(step.rate);
        }
        assert_eq!((lowest, highest), (RATE_MIN, RATE_MAX));
    }

    /// A new avatar in a settled session starts within about 30 ms of its delay: the playhead
    /// works that off within a second, either way, without stepping back, passing its goal or a
    /// step of its rate.
    #[test]
    fn the_playhead_eases_to_a_new_goal_within_a_second() {
        for shift in [0.03, -0.03] {
            let mut delay = set_to(DELAY_SECS);
            let dt = 1.0 / 60.0;
            let mut now = 100.0;
            delay.advance(now, THETA, dt);
            let (mut previous, mut rate) = (f64::MIN, 1.0);
            // The goal moves 30 ms later (earlier), as a delay 30 ms shorter (longer) moves it.
            let theta = THETA - shift;
            for frame in 0..60 {
                now += dt;
                let step = delay.advance(now, theta, dt);
                assert!(
                    step.t_play > previous,
                    "shift {shift}, frame {frame}: the playhead went back"
                );
                assert!(
                    (step.rate - 1.0) * shift >= 0.0,
                    "shift {shift}, frame {frame}: rate {}",
                    step.rate
                );
                assert!(
                    (step.rate - rate).abs() <= RATE_CHANGE_PER_SEC * dt + 1e-12,
                    "shift {shift}, frame {frame}: the rate stepped to {}",
                    step.rate
                );
                let error = now - theta - DELAY_SECS - step.t_play;
                assert!(
                    error * shift >= -1e-12,
                    "shift {shift}, frame {frame}: the playhead passed its goal"
                );
                (previous, rate) = (step.t_play, step.rate);
            }
            let error = now - theta - delay.target_delay() - previous;
            assert!(
                error.abs() < LANDED,
                "shift {shift}: error {error} after 1 s"
            );
        }
    }

    #[test]
    fn a_frame_longer_than_the_landing_stops_the_playhead_at_its_goal() {
        // A 2 s frame at a 30 ms error: the landing's rate alone would carry it 120 ms, past the
        // goal.
        for shift in [0.03, -0.03] {
            let mut delay = set_to(DELAY_SECS);
            delay.advance(100.0, THETA, FRAME);
            let theta = THETA - shift;
            let step = delay.advance(102.0, theta, 2.0);
            let goal = 102.0 - theta - delay.target_delay();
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

    /// A playhead more than 700 ms behind its goal jumps to it. Any other error eases: the rate
    /// leaves 1 by its change a second, or less near the goal, and one ahead of the goal slows
    /// the playhead down however far it is.
    #[test]
    fn a_playhead_more_than_700ms_behind_jumps_and_any_other_eases() {
        let dt = 1.0 / 60.0;
        let most = RATE_CHANGE_PER_SEC * dt;
        for (shift, reset, rate) in [
            (0.003, false, 1.0 + LANDING_PER_SEC * 0.003),
            (0.24, false, 1.0 + most),
            (0.69, false, 1.0 + most),
            (0.71, true, 1.0),
            (-0.24, false, 1.0 - most),
            (-2.0, false, 1.0 - most),
        ] {
            let mut delay = set_to(DELAY_SECS);
            assert!(
                delay.advance(100.0, THETA, dt).hard_reset,
                "the first frame starts at the goal"
            );
            // The goal moves by `shift` on top of the frame.
            let theta = THETA - shift;
            let step = delay.advance(100.0 + dt, theta, dt);
            assert_eq!(step.hard_reset, reset, "shift {shift}");
            if reset {
                let goal = 100.0 + dt - theta - delay.target_delay();
                assert_eq!(step.t_play, goal, "shift {shift}");
            }
            assert!(
                (step.rate - rate).abs() < 1e-9,
                "shift {shift}: rate {}",
                step.rate
            );
        }
    }

    /// A playhead 400 ms behind its goal, as when the goal moves on after a burst of late states,
    /// leaves rate 1 by its change a second, runs at its highest rate and slows back to rate 1
    /// onto the goal: in under 3.5 s, without a jump, a step of its rate or passing the goal.
    #[test]
    fn a_playhead_far_behind_eases_up_to_its_highest_rate_and_back_onto_its_goal() {
        let dt = 1.0 / 60.0;
        let mut delay = set_to(DELAY_SECS);
        delay.advance(100.0, THETA, dt);
        let theta = THETA - 0.4;
        let mut now = 100.0;
        let (mut rate, mut fastest) = (1.0, 1.0f64);
        let mut frames = 0u32;
        loop {
            now += dt;
            frames += 1;
            let step = delay.advance(now, theta, dt);
            assert!(!step.hard_reset, "frame {frames}: the playhead jumped");
            assert!(
                (1.0..=RATE_MAX).contains(&step.rate),
                "frame {frames}: rate {}",
                step.rate
            );
            assert!(
                (step.rate - rate).abs() <= RATE_CHANGE_PER_SEC * dt + 1e-12,
                "frame {frames}: the rate stepped to {}",
                step.rate
            );
            let error = now - theta - DELAY_SECS - step.t_play;
            assert!(
                error >= -1e-12,
                "frame {frames}: the playhead passed its goal"
            );
            rate = step.rate;
            fastest = fastest.max(rate);
            if error < LANDED {
                break;
            }
            assert!(frames < 210, "the playhead did not reach its goal in 3.5 s");
        }
        assert_eq!(fastest, RATE_MAX);
        // The last frame's rate is the landing's of the error it started from.
        let landing = LANDING_PER_SEC * LANDED / (1.0 - LANDING_PER_SEC * dt);
        assert!(rate < 1.0 + landing, "rate {rate} at the goal");
    }

    /// On a new clock the goal may be anywhere: past 250 ms the playhead jumps to it once,
    /// back too; a clock that runs on where the old one did keeps dilating.
    #[test]
    fn a_new_clock_jumps_the_playhead_back_once() {
        let dt = 1.0 / 60.0;
        for (shift, reset) in [(-0.24, false), (-0.26, true), (-100.0, true), (0.26, true)] {
            let mut delay = set_to(DELAY_SECS);
            delay.advance(100.0, THETA, dt);
            delay.restart();
            let theta = THETA - shift;
            let step = delay.advance(100.0 + dt, theta, dt);
            assert_eq!(step.hard_reset, reset, "shift {shift}");
            // The frame after plays by the usual rule: no jump back.
            let step = delay.advance(100.0 + 2.0 * dt, theta + 1.0, dt);
            assert!(!step.hard_reset, "shift {shift}: jumped back a second time");
        }
    }

    /// Without dilation the playhead plays at rate 1 whatever its error, and jumps forward to its
    /// goal from more than 250 ms behind it.
    #[test]
    fn without_dilation_the_playhead_plays_at_rate_1_and_jumps_from_250ms_behind() {
        let dt = 1.0 / 60.0;
        let undilated = Pace {
            dilation: false,
            ..Pace::default()
        };
        for (shift, reset) in [(0.03, false), (-0.03, false), (0.24, false), (0.26, true)] {
            let mut delay = set_to(DELAY_SECS);
            let first = delay.advance_to(100.0, THETA, dt, &undilated).t_play;
            let theta = THETA - shift;
            let step = delay.advance_to(100.0 + dt, theta, dt, &undilated);
            assert_eq!(step.hard_reset, reset, "shift {shift}");
            assert_eq!(step.rate, 1.0, "shift {shift}");
            let goal = 100.0 + dt - theta - delay.target_delay();
            let played = if reset { goal } else { first + dt };
            assert!(
                (step.t_play - played).abs() < 1e-12,
                "shift {shift}: playhead {}",
                step.t_play
            );
        }
    }
}
