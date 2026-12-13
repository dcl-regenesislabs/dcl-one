//! The movement state of a remote avatar on its timeline: grounded, the announced jump, air jump
//! or glide, the take-off of the jump in flight and the sender's gait blend, each from the
//! points the playhead has reached. The state changes in the frame the playhead passes a point,
//! the frame the body is drawn there, so the take-off clip starts as the body leaves the ground
//! and the landing ends the jump as the body reaches it.
//!
//! The state picks the clips `animate` chooses from an avatar's own motion: what is shown of a
//! sender that announces no animation, or whose announced clip cannot be played.

use super::{buffer::Point, delay::PlayheadStep};

/// Leaving the ground faster than this, m/s up, is a take-off even when the sender announces no
/// jump. A walk off a ledge or down a slope leaves it without rising.
const LIFT_OFF_SPEED: f32 = 1.0;

/// The share of a frame a point passed in it can lie before the frame's end. A moment exactly at
/// the frame's start reads as the previous frame's to the animation, which restarts the take-off
/// clip only for a take-off after that start.
const WITHIN_FRAME: f64 = 1.0 - 1e-6;

/// The movement state a sample announces, from the sender's jump count, glider state and jump
/// flags (comms' `remote_move_kind`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Announced {
    #[default]
    None,
    Jump,
    DoubleJump,
    Glide,
}

impl Announced {
    /// An air jump or a glide: a clip of its own over the jump.
    fn air_move(self) -> bool {
        matches!(self, Announced::DoubleJump | Announced::Glide)
    }
}

/// The movement state shown on a remote avatar.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Locomotion {
    pub(crate) grounded: bool,
    pub(crate) announced: Announced,
    /// The sender's jump count at the newest point reached.
    jump_count: u32,
    /// Local virtual time the jump in flight took off: the moment the playhead reached the point
    /// that started it. `None` on the ground, except at the point that starts a jump there.
    pub(crate) take_off: Option<f64>,
    /// The sender's `movement_blend` (0 idle, 1 walk, 2 jog, 3 run) at the playhead, between the
    /// two points around it; held at its value on leaving the ground while airborne. `None`
    /// where the points carry none (the far tier).
    pub(crate) movement_blend: Option<f32>,
}

impl Locomotion {
    /// The state before the first point an avatar's path reaches. A sender may keep its jump
    /// count after landing, so a grounded first point lends its count and announcement: they
    /// are not a jump. An airborne first point takes off from the ground.
    fn before(first: &Point) -> Self {
        let mut state = Self {
            grounded: true,
            ..Self::default()
        };
        if first.grounded {
            state.jump_count = first.jump_count;
            state.announced = first.announced;
        }
        state
    }

    /// The state after the playhead reaches `point` at local time `at`.
    ///
    /// A point starts a jump when the jump count rises, when it announces a jump, an air jump
    /// or a glide after a point that announced none, or when it leaves the ground rising. A
    /// count the sender keeps on the ground after landing starts nothing. In the air the jump
    /// in flight takes off at the first such point and keeps that take-off: a sender that walked
    /// off a ledge counts the fall, and a glider closed in the air, as a jump, and that jump
    /// continues the fall. On the ground only a point that starts a jump and announces it holds
    /// a take-off; every other grounded point, a landing included, ends the jump. So the server's
    /// merged ticks lose nothing: a count that goes from 0 to 2 within one tick takes off and
    /// plays the air jump, and a glider that opens or closes between two points still opens or
    /// closes.
    fn reach(self, point: &Point, at: f64) -> Self {
        let lifts_off = self.grounded
            && !point.grounded
            && point.velocity.is_some_and(|v| v.y > LIFT_OFF_SPEED);
        let jumps = point.jump_count > self.jump_count
            || (self.announced == Announced::None && point.announced != Announced::None)
            || lifts_off;
        let take_off = if point.grounded {
            (jumps && point.announced == Announced::Jump).then_some(at)
        } else if self.take_off.is_none() && jumps {
            Some(at)
        } else {
            self.take_off
        };
        Self {
            grounded: point.grounded,
            announced: point.announced,
            jump_count: point.jump_count,
            take_off,
            movement_blend: self.movement_blend,
        }
    }

    /// Whether `next` ends a jump or an air move this state shows.
    fn ended_by(&self, next: &Self) -> bool {
        (self.take_off.is_some() && next.take_off.is_none())
            || (self.announced.air_move() && !next.announced.air_move())
    }

    /// Whether `next` starts a jump or an air move this state does not show.
    fn started_by(&self, next: &Self) -> bool {
        (self.take_off.is_none() && next.take_off.is_some())
            || (!self.announced.air_move() && next.announced.air_move())
    }
}

/// The sender's `movement_blend` at server time `t`: linear between the two points around it,
/// so the gait eases from one sent blend to the next instead of stepping; the first point's
/// before it, the last one's past it and the previous point's up to a snap.
fn blend_at(points: &[Point], t: f64) -> Option<f32> {
    let next = points.partition_point(|p| p.s <= t);
    let Some(a) = next.checked_sub(1).map(|i| &points[i]) else {
        return points.first()?.movement_blend;
    };
    let from = a.movement_blend?;
    match points.get(next) {
        Some(b) if !b.snap => {
            let to = b.movement_blend.unwrap_or(from);
            let u = ((t - a.s) / (b.s - a.s)) as f32;
            Some(from + (to - from) * u)
        }
        _ => Some(from),
    }
}

/// Steps one avatar's movement state along its path as the playhead passes the points.
///
/// The points a frame passes are applied in order, each at the moment the playhead reached it.
/// A long frame, or a hop shorter than one, can pass a take-off and its landing together; the
/// landing then waits for the next frame, so the jump is shown for one frame rather than lost.
/// The same holds for an air jump or a glide passed together with its end.
#[derive(Default)]
pub(crate) struct StateSampler {
    state: Option<Locomotion>,
    /// Server time of the newest point applied; `None` before the first and on a new clock.
    applied: Option<f64>,
}

impl StateSampler {
    /// A new clock: its points are applied from its first, onto the state shown.
    pub(crate) fn restart(&mut self) {
        self.applied = None;
    }

    /// The state for a frame ending at local time `now` that moved the playhead by `step`;
    /// `None` while the path is empty. `frame` is the frame's length, seconds, as both the real
    /// and the virtual clock count it (the shorter): the playhead moves on real time, the
    /// take-off is read on virtual time.
    ///
    /// A playhead that jumped back over points already applied reads the state again from the
    /// last point at or before it, so the state does not stay ahead of the body.
    pub(crate) fn advance(
        &mut self,
        points: &[Point],
        step: &PlayheadStep,
        frame: f64,
        now: f64,
    ) -> Option<Locomotion> {
        let mut start = self
            .applied
            .map_or(0, |applied| points.partition_point(|p| p.s <= applied));
        let mut end = points.partition_point(|p| p.s <= step.t_play);
        let back = step.hard_reset && self.applied.is_some_and(|applied| step.t_play < applied);
        if back {
            start = end.max(1) - 1;
        }
        if self.state.is_none() || back {
            // Before its first point the path holds it, and so does the state.
            end = end.max(1).min(points.len());
        }
        let mut state = match (self.state, points.get(start)) {
            (Some(state), _) => state,
            (None, Some(first)) => Locomotion::before(first),
            (None, None) => return None,
        };
        let mut started = false;
        for point in points.get(start..end).unwrap_or_default() {
            // When the playhead passed the point, within this frame. A playhead that jumped
            // passed it now.
            let at = if step.hard_reset {
                now
            } else {
                now - ((step.t_play - point.s) / step.rate).clamp(0.0, frame * WITHIN_FRAME)
            };
            let next = state.reach(point, at);
            if started && state.ended_by(&next) {
                break;
            }
            started |= state.started_by(&next);
            state = next;
            self.state = Some(state);
            self.applied = Some(point.s);
        }
        let state = self.state.as_mut()?;
        if state.grounded {
            state.movement_blend = blend_at(points, step.t_play);
        }
        Some(*state)
    }
}

#[cfg(test)]
mod tests {
    use bevy::math::Vec3;

    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn point(s: f64, grounded: bool, announced: Announced, velocity_y: f32) -> Point {
        Point {
            s,
            position: Vec3::ZERO,
            velocity: Some(Vec3::new(1.0, velocity_y, 0.0)),
            yaw: 0.0,
            grounded,
            jump_count: 0,
            announced,
            movement_blend: None,
            full_velocity: false,
            snap: false,
            teleport: false,
            continuous: true,
            synthetic: false,
            observed: Vec3::ZERO,
            half_step: Vec3::ZERO,
        }
    }

    fn step(t_play: f64) -> PlayheadStep {
        PlayheadStep {
            t_play,
            rate: 1.0,
            hard_reset: false,
        }
    }

    /// The take-off is the moment the playhead reached the point that started it, not the end
    /// of the frame that drew it.
    #[test]
    fn the_take_off_is_when_the_playhead_reached_it() {
        let points = [
            point(1.0, true, Announced::None, 0.0),
            point(1.1, false, Announced::Jump, 8.9),
        ];
        let mut states = StateSampler::default();
        let shown = states.advance(&points, &step(1.09), FRAME, 10.0).unwrap();
        assert!(shown.grounded && shown.take_off.is_none());
        let shown = states
            .advance(&points, &step(1.105), FRAME, 10.0 + FRAME)
            .unwrap();
        assert!(!shown.grounded);
        let take_off = shown.take_off.unwrap();
        assert!(
            (take_off - (10.0 + FRAME - 0.005)).abs() < 1e-9,
            "{take_off}"
        );
    }

    /// A count from 0 to 2 within one tick is the take-off and the air jump at once.
    #[test]
    fn a_count_from_none_to_two_in_one_tick_takes_off_into_the_air_jump() {
        let points = [
            point(1.0, true, Announced::None, 0.0),
            point(1.1, false, Announced::DoubleJump, 6.0),
        ];
        let mut states = StateSampler::default();
        states.advance(&points, &step(1.05), FRAME, 5.0);
        let shown = states
            .advance(&points, &step(1.11), FRAME, 5.0 + FRAME)
            .unwrap();
        assert_eq!(shown.announced, Announced::DoubleJump);
        assert!(shown.take_off.is_some());
    }

    /// A frame that passes a take-off and its landing shows the jump; the landing follows in the
    /// next frame. An air jump passed together with its end is shown the same way.
    #[test]
    fn a_landing_passed_with_its_take_off_waits_a_frame() {
        let hop = [
            point(1.0, true, Announced::None, 0.0),
            point(1.1, false, Announced::Jump, 5.0),
            point(1.15, true, Announced::None, 0.0),
            point(1.2, true, Announced::None, 0.0),
        ];
        let mut states = StateSampler::default();
        states.advance(&hop, &step(1.05), FRAME, 3.0);
        let shown = states.advance(&hop, &step(1.17), 0.15, 3.15).unwrap();
        assert!(!shown.grounded);
        assert!((shown.take_off.unwrap() - 3.08).abs() < 1e-9);
        let shown = states
            .advance(&hop, &step(1.18), FRAME, 3.15 + FRAME)
            .unwrap();
        assert!(shown.grounded && shown.take_off.is_none());

        let air_jump = [
            point(1.0, false, Announced::Jump, -1.0),
            point(1.1, false, Announced::DoubleJump, 6.0),
            point(1.15, false, Announced::Jump, 2.0),
        ];
        let mut states = StateSampler::default();
        let take_off = states.advance(&air_jump, &step(1.05), FRAME, 3.0).unwrap();
        let shown = states.advance(&air_jump, &step(1.17), 0.15, 3.15).unwrap();
        assert_eq!(shown.announced, Announced::DoubleJump);
        assert_eq!(shown.take_off, take_off.take_off);
        let shown = states.advance(&air_jump, &step(1.18), FRAME, 3.15 + FRAME);
        assert_eq!(shown.unwrap().announced, Announced::Jump);
    }

    /// Leaving the ground rising takes off without an announced jump; walking off a ledge does
    /// not.
    #[test]
    fn leaving_the_ground_rising_takes_off_and_walking_off_does_not() {
        for (velocity_y, takes_off) in [(6.0, true), (-0.5, false)] {
            let points = [
                point(1.0, true, Announced::None, 0.0),
                point(1.1, false, Announced::None, velocity_y),
            ];
            let mut states = StateSampler::default();
            states.advance(&points, &step(1.05), FRAME, 2.0);
            let shown = states.advance(&points, &step(1.11), FRAME, 2.0 + FRAME);
            assert_eq!(shown.unwrap().take_off.is_some(), takes_off, "{velocity_y}");
        }
    }

    /// A new clock's points are applied onto the state shown, from its first point.
    #[test]
    fn a_new_clock_carries_the_state_over() {
        let mut states = StateSampler::default();
        let old = [point(500.0, false, Announced::Jump, 3.0)];
        let take_off = states
            .advance(&old, &step(500.0), FRAME, 1.0)
            .unwrap()
            .take_off;
        assert!(take_off.is_some());
        states.restart();
        let new = [
            point(7.0, false, Announced::Jump, 1.0),
            point(7.1, true, Announced::None, 0.0),
        ];
        let shown = states
            .advance(&new, &step(7.05), FRAME, 1.0 + FRAME)
            .unwrap();
        assert_eq!(
            shown.take_off, take_off,
            "the jump in flight took off again"
        );
        let shown = states
            .advance(&new, &step(7.1), FRAME, 1.0 + 2.0 * FRAME)
            .unwrap();
        assert!(shown.grounded && shown.take_off.is_none());
    }

    /// A sender keeps its jump count on the ground after landing (the scene clip's count stays
    /// at 1). The landing still ends the jump, the kept count starts none, and the next jump
    /// takes off when the playhead reaches it.
    #[test]
    fn a_count_kept_on_the_ground_ends_the_jump_and_the_next_one_takes_off() {
        let kept = |s, grounded, velocity_y| Point {
            jump_count: 1,
            ..point(s, grounded, Announced::Jump, velocity_y)
        };
        let points = [
            point(1.0, true, Announced::None, 0.0),
            kept(1.1, false, 6.0),
            kept(1.2, true, 0.0),
            kept(1.3, true, 0.0),
            kept(1.4, false, 6.0),
        ];
        let mut states = StateSampler::default();
        states.advance(&points, &step(1.05), FRAME, 1.0);
        let first = states.advance(&points, &step(1.15), FRAME, 2.0).unwrap();
        assert!(first.take_off.is_some());
        for (t_play, now) in [(1.25, 3.0), (1.35, 4.0)] {
            let shown = states.advance(&points, &step(t_play), FRAME, now).unwrap();
            assert!(shown.grounded && shown.take_off.is_none(), "{t_play}");
        }
        let second = states.advance(&points, &step(1.4), FRAME, 5.0).unwrap();
        assert_eq!(second.take_off, Some(5.0));

        // Nor does a kept count take off when the avatar is first seen standing.
        let standing = [kept(2.0, true, 0.0), kept(2.1, true, 0.0)];
        let mut states = StateSampler::default();
        for t_play in [2.0, 2.1] {
            let shown = states
                .advance(&standing, &step(t_play), FRAME, 1.0)
                .unwrap();
            assert!(shown.take_off.is_none(), "{t_play}");
        }
    }

    /// A point the playhead passed more than a frame ago takes off inside this frame, after its
    /// start: a take-off at the start reads as the previous frame's and the clip does not restart.
    #[test]
    fn a_take_off_passed_long_before_the_frame_lies_inside_it() {
        let points = [
            point(1.0, true, Announced::None, 0.0),
            point(1.1, false, Announced::Jump, 6.0),
        ];
        let mut states = StateSampler::default();
        states.advance(&points, &step(1.05), FRAME, 10.0);
        let take_off = states
            .advance(&points, &step(1.5), FRAME, 10.0 + FRAME)
            .unwrap()
            .take_off
            .unwrap();
        assert!(
            take_off > 10.0 && take_off < 10.0 + 1e-6,
            "the take-off at {take_off} is not inside the frame from 10"
        );
    }

    /// A playhead that jumped passed its points now.
    #[test]
    fn a_hard_reset_takes_off_now() {
        let points = [
            point(1.0, true, Announced::None, 0.0),
            point(1.1, false, Announced::Jump, 6.0),
        ];
        let mut states = StateSampler::default();
        states.advance(&points, &step(1.05), FRAME, 10.0);
        let reset = PlayheadStep {
            hard_reset: true,
            ..step(1.12)
        };
        let shown = states
            .advance(&points, &reset, FRAME, 10.0 + FRAME)
            .unwrap();
        assert_eq!(shown.take_off, Some(10.0 + FRAME));
    }

    /// A playhead played faster or slower than real time passed a point `(t_play − s)/rate` real
    /// seconds before the frame's end.
    #[test]
    fn the_take_off_reads_the_playhead_rate() {
        let points = [
            point(1.0, true, Announced::None, 0.0),
            point(1.1, false, Announced::Jump, 6.0),
        ];
        for rate in [0.5, 1.25] {
            let mut states = StateSampler::default();
            states.advance(&points, &step(1.09), FRAME, 10.0);
            let played = PlayheadStep {
                rate,
                ..step(1.105)
            };
            let take_off = states
                .advance(&points, &played, FRAME, 10.0 + FRAME)
                .unwrap()
                .take_off
                .unwrap();
            let expected = 10.0 + FRAME - 0.005 / rate;
            assert!((take_off - expected).abs() < 1e-9, "{rate}: {take_off}");
        }
    }

    /// A playhead that jumped back over a take-off it applied shows the state of the point it
    /// now plays, and the take-off again when it reaches it.
    #[test]
    fn a_playhead_reset_back_reads_the_state_where_it_lands() {
        let points = [
            point(1.0, true, Announced::None, 0.0),
            point(1.1, false, Announced::Jump, 6.0),
            point(1.2, false, Announced::Jump, 4.0),
        ];
        let mut states = StateSampler::default();
        states.advance(&points, &step(1.05), FRAME, 1.0);
        let ahead = states.advance(&points, &step(1.25), FRAME, 2.0).unwrap();
        assert!(!ahead.grounded && ahead.take_off.is_some());
        let back = PlayheadStep {
            hard_reset: true,
            ..step(1.05)
        };
        let shown = states.advance(&points, &back, FRAME, 3.0).unwrap();
        assert!(shown.grounded && shown.take_off.is_none());
        let shown = states.advance(&points, &step(1.15), FRAME, 4.0).unwrap();
        assert!(!shown.grounded);
        assert!(shown.take_off.is_some_and(|at| at > 3.0), "{shown:?}");
    }

    /// The gait blend is read between the points around the playhead, held from the take-off
    /// while airborne, and absent where the points carry none.
    #[test]
    fn the_blend_follows_the_playhead_and_holds_in_the_air() {
        let with = |blend: Option<f32>, p: Point| Point {
            movement_blend: blend,
            ..p
        };
        let points = [
            with(Some(1.0), point(1.0, true, Announced::None, 0.0)),
            with(Some(3.0), point(1.1, true, Announced::None, 0.0)),
            with(Some(0.0), point(1.2, false, Announced::Jump, 6.0)),
            with(Some(0.0), point(1.3, false, Announced::Jump, -2.0)),
            with(Some(0.5), point(1.4, true, Announced::None, 0.0)),
            with(Some(1.5), point(1.5, true, Announced::None, 0.0)),
        ];
        let mut states = StateSampler::default();
        let blend = |states: &mut StateSampler, t_play| {
            states
                .advance(&points, &step(t_play), FRAME, t_play)
                .unwrap()
                .movement_blend
                .unwrap()
        };
        assert!((blend(&mut states, 1.05) - 2.0).abs() < 1e-5);
        let held = blend(&mut states, 1.19);
        assert!((held - 0.3).abs() < 1e-4, "{held}");
        for t_play in [1.2, 1.25, 1.35] {
            assert_eq!(blend(&mut states, t_play), held, "{t_play}");
        }
        assert!((blend(&mut states, 1.45) - 1.0).abs() < 1e-5);

        let far = [point(1.0, true, Announced::None, 0.0)];
        let shown = StateSampler::default().advance(&far, &step(1.0), FRAME, 1.0);
        assert_eq!(shown.unwrap().movement_blend, None);
    }
}
