use bevy::math::Vec3;

use super::{
    curve::{overstated, sender_speed, stood, CLOSING_SHARE},
    delay::Tier,
    state::Announced,
    wrap_angle, Sample, SampleKind,
};

/// Samples kept: three seconds at 10 Hz, enough for the far tier through a stall.
pub(crate) const CAPACITY: usize = 32;
/// Two samples closer than this in server time are of one server tick (an emote's full state
/// carries the tick of the delta before it): the later to arrive replaces the earlier.
const DUPLICATE_SECS: f64 = 0.0005;
// Below this speed a sample is at rest, m/s: the sender's own bound, so a state it sends as a
// stop is at rest here too.
pub(crate) use comms::pulse::REST_SPEED;
/// Points of a span at rest lie this close to its first one, m.
pub(super) const REST_POSITION: f32 = 0.01;
/// Points of a span at rest head this close to its first one, radians: about half a degree.
const REST_YAW: f32 = 0.01;
/// Bounds of the acceleration a start from rest is given, seconds.
const START_MIN_SECS: f64 = 1.0 / 60.0;
const START_MAX_SECS: f64 = 0.1;
/// A start from rest reaches at most this many times the sender's speed from its packets: the
/// catch-up's bound, so the travel a gap hid is run over as a correction would be, not dashed.
const START_SPEED_SHARE: f64 = 1.0 + CLOSING_SHARE;
/// A pair is a discontinuity, not interpolated, with the pose snapping at its end, when it is
/// longer than this and lands further than this from where its own velocities carry its start,
/// `Δs·(v0 + v1)/2`, m. Motion as fast as its velocities say is not cut, across lost deltas too;
/// a jump they do not explain is, and so is a long pair with no velocities to explain it. A pair
/// of exactly this much is still motion, so one that only rounding puts on the bound (50 m/s over
/// a 200 ms far-tier interval) can fall either side of it. A teleport is cut at any distance: it
/// carries its own flag.
pub(crate) const SNAP_DISTANCE: f32 = 10.0;
/// Pulse sends each axis of a velocity within ±50 m/s. A sent value at or above this may have
/// been cut to that bound, so on that axis the pair's length alone is checked, m/s.
const WIRE_SPEED_TRUSTED: f32 = 49.0;
/// Samples kept before the newest one the playhead has passed: the start of the segment it
/// plays has a neighbour behind it for its tangent, and one more for a playhead that steps back.
const KEPT_BEHIND: usize = 2;

/// A point of an avatar's path: a received sample with its position resolved, or a start from
/// rest the buffer synthesized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Point {
    /// Server time, seconds.
    pub(crate) s: f64,
    /// The sample's position, resolved against its quantization box.
    pub(crate) position: Vec3,
    pub(crate) velocity: Option<Vec3>,
    /// Heading, radians, unwrapped along the buffer: consecutive points differ by at most π.
    pub(crate) yaw: f32,
    pub(crate) grounded: bool,
    pub(crate) jump_count: u32,
    pub(crate) announced: Announced,
    pub(crate) movement_blend: Option<f32>,
    /// The velocity is how the body moves, the ground it stands on included (see
    /// [`Pose::full_velocity`](super::Pose)).
    pub(crate) full_velocity: bool,
    /// The pair ending here is a discontinuity (a teleport, or a long jump its velocities do
    /// not explain): the pose holds the previous point and snaps here.
    pub(crate) snap: bool,
    /// The sender sent this point as a teleport: its snap is drawn as one at any distance, on
    /// screen or not. Another snap is a jump the path cannot draw, which the sampler may run
    /// over instead.
    pub(crate) teleport: bool,
    /// The pair ending here belongs to the regular stream, so its chord is a velocity.
    pub(crate) continuous: bool,
    /// Synthesized by the buffer: the moment an avatar at rest starts moving.
    pub(crate) synthetic: bool,
    /// The position as it was sent, before the quantization box moved it.
    pub(crate) observed: Vec3,
    /// Half the quantization step of the sent position on each axis; zero for an exact one.
    pub(crate) half_step: Vec3,
}

/// What [`SampleBuffer::insert`] did with a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inserted {
    /// Newer than every kept sample.
    Newest,
    /// Older than the newest kept sample: it arrived out of order.
    Reordered,
    /// It replaced a kept sample of the same server time.
    Duplicate,
    /// Older than what the buffer still keeps, or than all of a full buffer: dropped.
    Stale,
}

#[derive(Clone, Copy)]
struct Entry {
    sample: Sample,
    /// The position after the quantization box.
    resolved: Vec3,
}

/// One remote avatar's received samples, ordered by server time, and the path points they
/// resolve into.
///
/// At insertion a quantized position is resolved against its box, `±half_step` around it: the
/// previous resolved position carried forward by the trapezoid of the two velocities, clamped
/// into the box. While the avatar moves as its velocities say, the path rides that prediction
/// instead of the grid, so quantization adds no jitter; a real drift reaches a face of the box
/// and is followed within half a step. The trapezoid is exact for constant acceleration, so a
/// jump arc resolves to its true positions.
///
/// A standing avatar sends nothing (the server drops repeated states), so its first sample after
/// a rest is far from the last one in server time. Interpolating across that silence would crawl
/// for seconds; the buffer adds a point at rest shortly before the first moving sample, so the
/// avatar stands still and then starts at the speed it was sent.
pub(crate) struct SampleBuffer {
    tier: Tier,
    entries: Vec<Entry>,
    points: Vec<Point>,
    /// Server time of the newest sample dropped from the front; nothing at or before it is
    /// taken in again.
    horizon: f64,
    /// Height of the newest grounded sample dropped from the front, unless a snap lies between
    /// it and the first kept one ([`Self::floor_behind`]).
    floor_behind: Option<f32>,
    revision: u64,
}

impl SampleBuffer {
    pub(crate) fn new(tier: Tier) -> Self {
        Self {
            tier,
            entries: Vec::with_capacity(CAPACITY + 1),
            points: Vec::with_capacity(2 * CAPACITY),
            horizon: f64::NEG_INFINITY,
            floor_behind: None,
            revision: 0,
        }
    }

    /// Empties the buffer for a new clock, at `tier`, keeping its storage. The revision still
    /// moves forward: a sampler that drew the old path sees the new one as a change.
    pub(crate) fn reset(&mut self, tier: Tier) {
        self.tier = tier;
        self.entries.clear();
        self.horizon = f64::NEG_INFINITY;
        self.floor_behind = None;
        self.rebuild();
    }

    /// The tier sets which pairs are the regular stream and which a pause.
    pub(crate) fn set_tier(&mut self, tier: Tier) {
        if self.tier != tier {
            self.tier = tier;
            self.rebuild();
        }
    }

    /// The path, ordered by server time.
    pub(crate) fn points(&self) -> &[Point] {
        &self.points
    }

    /// Changes whenever the points do.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// The height the avatar last stood at before the first point: that of the newest grounded
    /// sample the buffer dropped, `None` when a snap lies between it and the first point or none
    /// was dropped on this clock. An avatar left in the air comes down to it once pruning has
    /// dropped every point it stood on.
    pub(crate) fn floor_behind(&self) -> Option<f32> {
        self.floor_behind
    }

    /// Whether the path holds still between the server times `a` and `b`, in either order: every
    /// point from the one at or before the earlier through the one after the later (or the
    /// newest, which the path stays at) is on the ground, at rest, at the first one's position
    /// and heading, with its jump count and announced movement state, and none of them past the
    /// first is a snap. A playhead moved anywhere in that span draws the same pose and passes no
    /// change of the movement state. `false` before the first point.
    pub(crate) fn at_rest(&self, a: f64, b: f64) -> bool {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        let Some(first) = self.points.partition_point(|p| p.s <= from).checked_sub(1) else {
            return false;
        };
        let last = self
            .points
            .partition_point(|p| p.s <= to)
            .min(self.points.len() - 1);
        let anchor = self.points[first];
        self.points[first..=last].iter().enumerate().all(|(i, p)| {
            (i == 0 || !p.snap)
                && p.jump_count == anchor.jump_count
                && p.announced == anchor.announced
                && p.grounded
                && p.velocity.is_some_and(|v| v.length() < REST_SPEED)
                && p.position.distance(anchor.position) < REST_POSITION
                && (p.yaw - anchor.yaw).abs() < REST_YAW
        })
    }

    /// Takes in one of this avatar's samples. A sample of another clock epoch than the kept ones
    /// starts the buffer over: their server times are not comparable.
    pub(crate) fn insert(&mut self, sample: Sample) -> Inserted {
        if self
            .entries
            .first()
            .is_some_and(|e| e.sample.clock_epoch != sample.clock_epoch)
        {
            self.entries.clear();
            self.horizon = f64::NEG_INFINITY;
            self.floor_behind = None;
        }
        if sample.server_secs <= self.horizon {
            return Inserted::Stale;
        }
        let entry = Entry {
            sample,
            resolved: sample.pose.position,
        };
        let index = self
            .entries
            .partition_point(|e| e.sample.server_secs <= sample.server_secs - DUPLICATE_SECS);
        let outcome = if self
            .entries
            .get(index)
            .is_some_and(|e| e.sample.server_secs < sample.server_secs + DUPLICATE_SECS)
        {
            self.entries[index] = entry;
            Inserted::Duplicate
        } else if index == 0 && self.entries.len() >= CAPACITY {
            return Inserted::Stale;
        } else {
            self.entries.insert(index, entry);
            if index + 1 == self.entries.len() {
                Inserted::Newest
            } else {
                Inserted::Reordered
            }
        };
        for k in index..self.entries.len() {
            self.entries[k].resolved = self.resolve(k);
        }
        if self.entries.len() > CAPACITY {
            self.drop_front(1);
        }
        self.rebuild();
        outcome
    }

    /// Drops the samples the playhead at `t_play` no longer needs: all but the newest one at or
    /// before it and [`KEPT_BEHIND`] more. The path from that sample on does not change, nor does
    /// the height it last stood at ([`Self::floor_behind`]).
    pub(crate) fn prune(&mut self, t_play: f64) {
        let passed = self
            .entries
            .partition_point(|e| e.sample.server_secs <= t_play);
        let drop = passed.saturating_sub(1 + KEPT_BEHIND);
        if drop == 0 {
            return;
        }
        self.drop_front(drop);
        self.rebuild();
    }

    /// Drops the `drop` oldest samples, keeping at least one, and keeps the height the newest
    /// one of them stood at (`curve::stood`: on the ground, and no take-off), unless a snap lies
    /// after it: newest first, as the path's own floor is read, each sample's height when it
    /// stood there, else none past a snap that ends at it. Without either among them the floor
    /// behind them stays.
    fn drop_front(&mut self, drop: usize) {
        for k in (0..drop).rev() {
            if self.snaps(k + 1) {
                self.floor_behind = None;
                break;
            }
            let Entry { sample, resolved } = self.entries[k];
            let next = self.entries[k + 1].sample.pose.grounded;
            if stood(sample.pose.grounded, sample.pose.velocity, Some(next)) {
                self.floor_behind = Some(resolved.y);
                break;
            }
        }
        self.horizon = self.entries[drop - 1].sample.server_secs;
        self.entries.drain(..drop);
    }

    /// Whether the pair of samples ending at entry `k` is a discontinuity: a teleport, or a jump
    /// longer than [`SNAP_DISTANCE`] whose velocities leave more than that unexplained.
    fn snaps(&self, k: usize) -> bool {
        let (previous, entry) = (&self.entries[k - 1], &self.entries[k]);
        let jump = entry.resolved - previous.resolved;
        let gap = entry.sample.server_secs - previous.sample.server_secs;
        entry.sample.kind == SampleKind::Teleport
            || (jump.length() > SNAP_DISTANCE
                && unexplained(
                    jump,
                    previous.sample.pose.velocity,
                    entry.sample.pose.velocity,
                    gap,
                )
                .length()
                    > SNAP_DISTANCE)
    }

    /// The position of entry `k` after its quantization box.
    fn resolve(&self, k: usize) -> Vec3 {
        let Entry { sample, .. } = self.entries[k];
        let observed = sample.pose.position;
        // A teleport's position owes nothing to the one before it.
        if k == 0 || sample.kind == SampleKind::Teleport || sample.pose.half_step == Vec3::ZERO {
            return observed;
        }
        let previous = self.entries[k - 1];
        let (Some(v0), Some(v1)) = (previous.sample.pose.velocity, sample.pose.velocity) else {
            return observed;
        };
        let gap = sample.server_secs - previous.sample.server_secs;
        let rested = v0.length() < REST_SPEED;
        if !rested && v1.length() < REST_SPEED {
            // A stop: the velocities do not say where between the two states the body stopped.
            return observed;
        }
        let predicted = if gap <= self.tier.interval_cap() || (rested && v1.length() < REST_SPEED) {
            previous.resolved + (v0 + v1) * (0.5 * gap as f32)
        } else if rested {
            // A start after a pause at rest: its first state is often millimetres from the rest
            // spot, and the grid puts it up to half a step off on each axis. The point of its box
            // nearest the rest spot keeps the grid's error out of the start's length and course.
            previous.resolved
        } else {
            // Across a pause or a loss in motion the velocities say nothing about the path
            // between.
            return observed;
        };
        let half_step = sample.pose.half_step;
        predicted.clamp(observed - half_step, observed + half_step)
    }

    /// Whether entry `k`, the newest point built so far, followed by a pause longer than the tier's
    /// interval, is at rest. Without a velocity the pause itself says so: a moving sender keeps
    /// sending, and a standing one sends its stop once and then nothing. So does a velocity its
    /// pair's travel does not confirm ([`overstated`]): a stop sent with the velocity from before
    /// it.
    fn rests_before_pause(&self, k: usize) -> bool {
        self.entries[k]
            .sample
            .pose
            .velocity
            .is_none_or(|velocity| velocity.length() < REST_SPEED)
            || overstated(&self.points)
    }

    fn rebuild(&mut self) {
        self.points.clear();
        let interval_cap = self.tier.interval_cap();
        // The fastest the sender moved over the points built so far, m/s.
        let mut fastest = 0.0f32;
        for k in 0..self.entries.len() {
            let Entry { sample, resolved } = self.entries[k];
            let mut point = Point {
                s: sample.server_secs,
                position: resolved,
                velocity: sample.pose.velocity,
                yaw: sample.pose.yaw,
                grounded: sample.pose.grounded,
                jump_count: sample.pose.jump_count,
                announced: sample.pose.announced,
                movement_blend: sample.pose.movement_blend,
                full_velocity: sample.pose.full_velocity,
                snap: false,
                teleport: sample.kind == SampleKind::Teleport,
                continuous: false,
                synthetic: false,
                observed: sample.pose.position,
                half_step: sample.pose.half_step,
            };
            if let Some(&previous) = self.points.last() {
                let gap = sample.server_secs - previous.s;
                let jump = resolved - previous.position;
                point.yaw = previous.yaw + wrap_angle(sample.pose.yaw - previous.yaw);
                point.snap = self.snaps(k);
                point.continuous = gap <= interval_cap;
                if !point.snap && !point.continuous && self.rests_before_pause(k - 1) {
                    // The sender's speed by its packets: the points before, this one's velocity
                    // and the gap's chord over its length.
                    let speed = fastest
                        .max(sample.pose.velocity.map_or(0.0, Vec3::length))
                        .max(jump.length() / gap as f32);
                    if let Some(lead) = start_secs(jump, sample.pose.velocity, speed, gap) {
                        self.points.push(Point {
                            s: sample.server_secs - lead,
                            velocity: Some(Vec3::ZERO),
                            snap: false,
                            teleport: false,
                            continuous: false,
                            synthetic: true,
                            ..previous
                        });
                        point.continuous = true;
                    }
                }
            }
            self.points.push(point);
            fastest = fastest.max(sender_speed(&self.points, self.points.len() - 1));
        }
        self.revision += 1;
    }
}

/// The part of `jump`, made over `gap` seconds, that the velocities at its ends do not explain:
/// `jump − gap·(v0 + v1)/2`, per axis, except on an axis where a velocity is missing or may have
/// been cut on the wire, which keeps its whole length.
fn unexplained(jump: Vec3, v0: Option<Vec3>, v1: Option<Vec3>, gap: f64) -> Vec3 {
    let (Some(v0), Some(v1)) = (v0, v1) else {
        return jump;
    };
    let predicted = (v0 + v1) * (0.5 * gap as f32);
    let trusted = v0
        .abs()
        .max(v1.abs())
        .cmplt(Vec3::splat(WIRE_SPEED_TRUSTED));
    Vec3::select(trusted, jump - predicted, jump)
}

/// How long before the first moving sample after a rest, `gap` seconds after the state before
/// it, the avatar starts: the time to cover `jump` from standing to `velocity` at constant
/// acceleration, `2·|Δp|/|v|`, within a frame and 100 ms (100 ms without a velocity), and no
/// less than the same start to [`START_SPEED_SHARE`] times `speed`, the sender's speed by its
/// packets, the gap's chord over its length at least. A start from rest at constant acceleration
/// ends at twice its mean speed, and the cubic drawn through it moves no faster than that or the
/// sent velocity, so the travel the gap hid is drawn no faster than the catch-up's bound. `None`
/// when that takes the whole gap: the start would lie before the gap began, and the pair is
/// drawn across the gap instead.
fn start_secs(jump: Vec3, velocity: Option<Vec3>, speed: f32, gap: f64) -> Option<f64> {
    let length = f64::from(jump.length());
    let sent = velocity.map_or(0.0, Vec3::length);
    let start = if sent < REST_SPEED {
        START_MAX_SECS
    } else {
        (2.0 * length / f64::from(sent)).clamp(START_MIN_SECS, START_MAX_SECS)
    };
    let catch_up = if speed > 0.0 {
        2.0 * length / (START_SPEED_SHARE * f64::from(speed))
    } else {
        0.0
    };
    let lead = start.max(catch_up);
    (lead < gap).then_some(lead)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::remote_timeline::Pose;

    /// Half steps of the Pulse position grid at the near tier, m.
    pub(crate) const HALF_STEP: Vec3 = Vec3::new(0.031, 0.012, 0.031);

    pub(crate) fn sample(s: f64, kind: SampleKind, pose: Pose) -> Sample {
        Sample {
            server_secs: s,
            received_secs: s,
            kind,
            clock_epoch: 0,
            pose,
        }
    }

    pub(crate) fn moving(position: Vec3, velocity: Vec3, grounded: bool) -> Pose {
        Pose {
            position,
            velocity: Some(velocity),
            grounded,
            ..Pose::default()
        }
    }

    /// `position` on the grid of `HALF_STEP`.
    pub(crate) fn quantize(position: Vec3) -> Vec3 {
        (position / (2.0 * HALF_STEP)).round() * (2.0 * HALF_STEP)
    }

    fn times(buffer: &SampleBuffer) -> Vec<f64> {
        buffer.points().iter().map(|p| p.s).collect()
    }

    fn at(s: f64) -> Sample {
        sample(
            s,
            SampleKind::Delta,
            moving(Vec3::new(s as f32, 0.0, 0.0), Vec3::X, true),
        )
    }

    #[test]
    fn keeps_server_time_order_and_replaces_duplicates() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        assert_eq!(buffer.insert(at(0.1)), Inserted::Newest);
        assert_eq!(buffer.insert(at(0.3)), Inserted::Newest);
        assert_eq!(buffer.insert(at(0.2)), Inserted::Reordered);
        assert_eq!(times(&buffer), [0.1, 0.2, 0.3]);

        let mut emote = at(0.2002);
        emote.kind = SampleKind::Full;
        emote.pose.yaw = 1.0;
        assert_eq!(buffer.insert(emote), Inserted::Duplicate);
        assert_eq!(times(&buffer), [0.1, 0.2002, 0.3]);
        assert!((buffer.points()[1].yaw - 1.0).abs() < 1e-6);
    }

    /// The later state of one tick replaces the earlier, whatever kind each is.
    #[test]
    fn a_state_of_the_same_tick_replaces_the_one_kept() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        let first = Vec3::new(1.234, 0.0, 5.678);
        buffer.insert(sample(0.2, SampleKind::Full, moving(first, Vec3::X, true)));
        let second = first + 0.5 * Vec3::X;
        assert_eq!(
            buffer.insert(sample(
                0.2002,
                SampleKind::Delta,
                moving(second, Vec3::X, true)
            )),
            Inserted::Duplicate
        );
        assert_eq!(buffer.points().len(), 1);
        assert_eq!(buffer.points()[0].position, second);
    }

    #[test]
    fn drops_the_oldest_past_capacity_and_refuses_what_it_dropped() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        for k in 0..CAPACITY + 3 {
            buffer.insert(at(0.1 * k as f64));
        }
        assert_eq!(buffer.points().len(), CAPACITY);
        assert!((buffer.points()[0].s - 0.3).abs() < 1e-9);
        assert_eq!(buffer.insert(at(0.2)), Inserted::Stale);
        // Older than every kept sample of a full buffer.
        assert_eq!(buffer.insert(at(0.25)), Inserted::Stale);
        assert_eq!(buffer.points().len(), CAPACITY);
    }

    #[test]
    fn a_new_clock_epoch_starts_over() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        for k in 0..5 {
            buffer.insert(at(10.0 + 0.1 * k as f64));
        }
        buffer.prune(10.35);
        let mut reconnected = at(0.5);
        reconnected.clock_epoch = 1;
        assert_eq!(buffer.insert(reconnected), Inserted::Newest);
        assert_eq!(times(&buffer), [0.5]);
    }

    #[test]
    fn a_reset_empties_the_buffer_and_moves_the_revision_forward() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        buffer.insert(at(10.0));
        buffer.prune(10.5);
        let revision = buffer.revision();
        buffer.reset(Tier::Far);
        assert!(buffer.points().is_empty());
        assert!(buffer.revision() > revision);
        // What was dropped before the reset is taken in again.
        assert_eq!(buffer.insert(at(0.5)), Inserted::Newest);
        assert!(buffer.revision() > revision + 1);
        // A 300 ms pair is the far tier's regular stream.
        buffer.insert(at(0.8));
        assert!(buffer.points()[1].continuous);
    }

    #[test]
    fn pruning_keeps_the_played_segment_and_its_neighbours() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        for k in 0..10 {
            buffer.insert(at(0.1 * k as f64));
        }
        buffer.prune(0.55);
        // 0.5 is the start of the segment played; 0.4 and 0.3 stay behind it.
        assert!((buffer.points()[0].s - 0.3).abs() < 1e-9);
        assert_eq!(buffer.points().len(), 7);
        assert_eq!(buffer.insert(at(0.2)), Inserted::Stale);
    }

    /// `velocity` on the Pulse velocity grid: per axis a sign and `50·(n/127)²` m/s.
    fn quantize_velocity(velocity: Vec3) -> Vec3 {
        velocity.map(|v| {
            let n = (127.0 * (v.abs() / 50.0).sqrt()).round();
            v.signum() * 50.0 * (n / 127.0).powi(2)
        })
    }

    #[test]
    fn the_box_rides_the_velocities_instead_of_the_grid() {
        let velocity = Vec3::new(1.37, 0.0, -0.83);
        let truth = |s: f64| Vec3::new(0.4, 0.0, 2.0) + velocity * s as f32;
        // The velocities as sent, exact and on their grid: 3 and 36 mm/s off on x and z.
        let sent = quantize_velocity(velocity);
        assert!((sent - velocity).abs().max_element() > 0.03);
        // Exact velocities keep the truth; off ones drift the prediction until it meets a face
        // of the box, which holds it within a step of the truth on each axis.
        let within_step = 2.0 * HALF_STEP + 1e-4;
        for (sent, tolerance) in [(velocity, Vec3::splat(1e-4)), (sent, within_step)] {
            let mut boxed = SampleBuffer::new(Tier::Near);
            let mut worst_boxed = Vec3::ZERO;
            let mut worst_grid = 0.0f32;
            for k in 0..30 {
                let s = 0.1 * k as f64;
                let (kind, position) = if k == 0 {
                    (SampleKind::Full, truth(s))
                } else {
                    (SampleKind::Delta, quantize(truth(s)))
                };
                let pose = Pose {
                    half_step: HALF_STEP,
                    ..moving(position, sent, true)
                };
                boxed.insert(sample(s, kind, pose));
                worst_boxed = worst_boxed.max((boxed.points()[k].position - truth(s)).abs());
                worst_grid = worst_grid.max((position - truth(s)).length());
            }
            assert!(
                worst_boxed.cmplt(tolerance).all(),
                "{sent}: boxed {worst_boxed}"
            );
            assert!(worst_grid > 0.02, "the grid alone is off by {worst_grid}");
        }
    }

    #[test]
    fn the_box_holds_a_standing_avatar_still_and_takes_an_exact_position_as_sent() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        let standing = |position: Vec3| Pose {
            half_step: HALF_STEP,
            ..moving(position, Vec3::ZERO, true)
        };
        let origin = Vec3::new(5.0, 0.0, 5.0);
        buffer.insert(sample(0.0, SampleKind::Full, standing(origin)));
        // Seconds apart and a grid step off: still the same spot.
        buffer.insert(sample(
            3.0,
            SampleKind::Delta,
            standing(origin + 0.02 * Vec3::X),
        ));
        buffer.insert(sample(
            6.0,
            SampleKind::Delta,
            standing(origin - 0.03 * Vec3::Z),
        ));
        assert!(buffer.points().iter().all(|p| p.position == origin));

        // A full state is on the grid as a delta is.
        buffer.insert(sample(
            6.1,
            SampleKind::Full,
            standing(origin + 0.02 * Vec3::X),
        ));
        assert_eq!(buffer.points().last().unwrap().position, origin);

        // A position without a box is exact, and taken as sent wherever the prediction is.
        let moved = origin + 0.02 * Vec3::X;
        let exact = moving(moved, Vec3::ZERO, true);
        buffer.insert(sample(6.2, SampleKind::Delta, exact));
        assert_eq!(buffer.points().last().unwrap().position, moved);
    }

    #[test]
    fn a_start_after_rest_gets_a_rest_point_just_before_it() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        let origin = Vec3::ZERO;
        buffer.insert(sample(
            0.0,
            SampleKind::Delta,
            moving(origin, Vec3::ZERO, true),
        ));
        let step = Vec3::new(0.1, 0.0, 0.0);
        buffer.insert(sample(
            5.0,
            SampleKind::Delta,
            moving(step, Vec3::new(4.0, 0.0, 0.0), true),
        ));
        let points = buffer.points();
        assert_eq!(points.len(), 3);
        let rest = points[1];
        assert!(rest.synthetic);
        assert_eq!(rest.position, origin);
        assert_eq!(rest.velocity, Some(Vec3::ZERO));
        // 2·0.1 m / 4 m/s.
        assert!((5.0 - rest.s - 0.05).abs() < 1e-6, "{}", rest.s);
        assert!(points[2].continuous);

        // Without a velocity: a run, the one sample that stops it, seconds of silence, 100 ms.
        let mut far = SampleBuffer::new(Tier::Far);
        let at_x = |x: f32| Pose {
            position: Vec3::new(x, 0.0, 0.0),
            ..Pose::default()
        };
        far.insert(sample(0.0, SampleKind::Delta, at_x(0.0)));
        far.insert(sample(0.2, SampleKind::Delta, at_x(0.8)));
        far.insert(sample(0.4, SampleKind::Delta, at_x(1.2)));
        far.insert(sample(5.0, SampleKind::Delta, at_x(1.3)));
        let points = far.points();
        assert_eq!(points.len(), 5);
        let rest = points[3];
        assert!(rest.synthetic);
        assert_eq!(rest.position, Vec3::new(1.2, 0.0, 0.0));
        assert!((5.0 - rest.s - START_MAX_SECS).abs() < 1e-9);
    }

    #[test]
    fn the_tier_sets_what_is_the_regular_stream() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        buffer.insert(at(0.0));
        buffer.insert(at(0.3));
        assert!(!buffer.points()[1].continuous);
        let revision = buffer.revision();
        buffer.set_tier(Tier::Far);
        assert!(buffer.points()[1].continuous);
        assert_ne!(buffer.revision(), revision);
    }

    fn snaps(buffer: &SampleBuffer) -> Vec<bool> {
        buffer.points().iter().map(|p| p.snap).collect()
    }

    #[test]
    fn a_jump_the_velocities_do_not_explain_snaps() {
        // Walking at 4 m/s, a pair 100 ms long should cover 40 cm: 9.4 m is 9 m off and still
        // drawn, 11.4 m is 11 m off and cut.
        let walk = Vec3::X * 4.0;
        for (off, cut) in [(9.0, false), (11.0, true)] {
            let mut buffer = SampleBuffer::new(Tier::Near);
            buffer.insert(sample(
                0.0,
                SampleKind::Delta,
                moving(Vec3::ZERO, walk, true),
            ));
            let end = Vec3::X * (0.4 + off);
            buffer.insert(sample(0.1, SampleKind::Delta, moving(end, walk, true)));
            assert_eq!(snaps(&buffer), [false, cut], "{off} m off");
        }

        // A teleport is cut at any distance, 11 m or 1 m.
        let mut buffer = SampleBuffer::new(Tier::Near);
        let at_x = |x: f32| moving(Vec3::new(x, 0.0, 0.0), walk, true);
        buffer.insert(sample(0.0, SampleKind::Delta, at_x(0.0)));
        buffer.insert(sample(0.1, SampleKind::Teleport, at_x(11.0)));
        buffer.insert(sample(0.2, SampleKind::Teleport, at_x(12.0)));
        assert_eq!(snaps(&buffer), [false, true, true]);

        // Without velocities, the far tier's, the length decides.
        let mut far = SampleBuffer::new(Tier::Far);
        let still = |x: f32| Pose {
            position: Vec3::new(x, 0.0, 0.0),
            ..Pose::default()
        };
        for (k, x) in [0.0, 9.0, 20.0].into_iter().enumerate() {
            far.insert(sample(0.2 * k as f64, SampleKind::Delta, still(x)));
        }
        assert_eq!(snaps(&far), [false, false, true]);
    }

    #[test]
    fn fast_motion_its_velocities_explain_does_not_snap() {
        // 80 m/s along x, sent as the wire's 50 m/s: 8 m a pair, and the length decides.
        let mut buffer = SampleBuffer::new(Tier::Near);
        for k in 0..10 {
            let s = 0.1 * k as f64;
            let pose = moving(Vec3::X * 80.0 * s as f32, Vec3::X * 50.0, true);
            buffer.insert(sample(s, SampleKind::Delta, pose));
        }
        assert!(snaps(&buffer).iter().all(|snap| !snap));

        // 80 m/s within the wire's bound on each axis, a delta lost in between: 16 m pairs.
        let velocity = Vec3::new(46.0, -46.0, 46.0);
        let mut buffer = SampleBuffer::new(Tier::Near);
        for k in 0..5 {
            let s = 0.2 * k as f64;
            let pose = moving(velocity * s as f32, velocity, false);
            buffer.insert(sample(s, SampleKind::Delta, pose));
        }
        assert!(snaps(&buffer).iter().all(|snap| !snap));

        // A velocity the wire may have cut explains nothing on its axis: 14 m in 100 ms at a sent
        // 50 m/s is cut, although 5 m of it would be explained.
        let mut buffer = SampleBuffer::new(Tier::Near);
        let run = |x: f32| moving(Vec3::new(x, 0.0, 0.0), Vec3::X * 50.0, true);
        buffer.insert(sample(0.0, SampleKind::Delta, run(0.0)));
        buffer.insert(sample(0.1, SampleKind::Delta, run(14.0)));
        assert_eq!(snaps(&buffer), [false, true]);

        // A start after twenty seconds at rest: the velocities would carry the start 40 m, and
        // the metre walked is drawn.
        let mut buffer = SampleBuffer::new(Tier::Near);
        buffer.insert(sample(
            0.0,
            SampleKind::Delta,
            moving(Vec3::ZERO, Vec3::ZERO, true),
        ));
        buffer.insert(sample(
            20.0,
            SampleKind::Delta,
            moving(Vec3::X, Vec3::X * 4.0, true),
        ));
        assert!(snaps(&buffer).iter().all(|snap| !snap));
    }

    #[test]
    fn yaw_is_unwrapped_along_the_buffer() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        for (k, degrees) in [170.0f32, -170.0, -150.0, 170.0].into_iter().enumerate() {
            let pose = Pose {
                yaw: degrees.to_radians(),
                ..moving(Vec3::ZERO, Vec3::X, true)
            };
            buffer.insert(sample(0.1 * k as f64, SampleKind::Delta, pose));
        }
        let yaws: Vec<f32> = buffer
            .points()
            .iter()
            .map(|p| p.yaw.to_degrees().round())
            .collect();
        assert_eq!(yaws, [170.0, 190.0, 210.0, 170.0]);
    }

    /// A walk to a stop at 0.4 s, a pause, and a start again at 2 s: the path holds still from
    /// the stop to the start the buffer adds before the first moving sample, and past a newest
    /// sample at rest.
    #[test]
    fn the_path_is_at_rest_from_a_stop_to_the_next_start() {
        let mut buffer = SampleBuffer::new(Tier::Mid);
        for s in [0.0, 0.1, 0.2, 0.3] {
            buffer.insert(at(s));
        }
        let stop = Vec3::new(0.35, 0.0, 0.0);
        buffer.insert(sample(
            0.4,
            SampleKind::Delta,
            moving(stop, Vec3::ZERO, true),
        ));
        assert!(buffer.at_rest(0.5, 0.9), "past the newest sample at rest");
        assert!(buffer.at_rest(0.4, 0.9), "from the stop");
        assert!(!buffer.at_rest(0.35, 0.9), "from the walk");
        assert!(!buffer.at_rest(-1.0, -0.5), "before the path");

        let start = Vec3::new(0.45, 0.0, 0.0);
        buffer.insert(sample(2.0, SampleKind::Delta, moving(start, Vec3::X, true)));
        let synthetic = buffer.points().iter().find(|p| p.synthetic).unwrap().s;
        assert!(buffer.at_rest(0.5, synthetic - 0.01));
        assert!(buffer.at_rest(synthetic - 0.01, 0.5), "in either order");
        assert!(!buffer.at_rest(0.5, synthetic + 0.01), "into the start");
        assert!(!buffer.at_rest(0.5, 2.5), "past the moving sample");
    }

    /// Standing points that differ in what the pose or the movement state reads are not at
    /// rest together: a drift past a centimetre, a snap, a jump count or an announced state.
    #[test]
    fn a_change_in_place_is_not_at_rest() {
        let still = moving(Vec3::ZERO, Vec3::ZERO, true);
        let changes: [(&str, Pose, SampleKind, bool); 6] = [
            ("the same state", still, SampleKind::Delta, true),
            (
                "half a centimetre",
                Pose {
                    position: Vec3::new(0.005, 0.0, 0.0),
                    ..still
                },
                SampleKind::Delta,
                true,
            ),
            (
                "two centimetres",
                Pose {
                    position: Vec3::new(0.02, 0.0, 0.0),
                    ..still
                },
                SampleKind::Delta,
                false,
            ),
            ("a teleport in place", still, SampleKind::Teleport, false),
            (
                "a jump count",
                Pose {
                    jump_count: 1,
                    ..still
                },
                SampleKind::Delta,
                false,
            ),
            (
                "an announced state",
                Pose {
                    announced: Announced::Glide,
                    ..still
                },
                SampleKind::Delta,
                false,
            ),
        ];
        for (name, pose, kind, resting) in changes {
            let mut buffer = SampleBuffer::new(Tier::Mid);
            buffer.insert(sample(0.0, SampleKind::Delta, still));
            buffer.insert(sample(0.1, kind, pose));
            assert_eq!(buffer.at_rest(0.02, 0.08), resting, "{name}");
        }
    }

    #[test]
    fn a_turn_or_a_hover_in_place_is_not_at_rest() {
        let still = moving(Vec3::ZERO, Vec3::ZERO, true);
        let turned = Pose { yaw: 0.5, ..still };
        let mut buffer = SampleBuffer::new(Tier::Mid);
        buffer.insert(sample(0.0, SampleKind::Delta, still));
        buffer.insert(sample(0.1, SampleKind::Delta, turned));
        assert!(!buffer.at_rest(0.02, 0.08));
        assert!(buffer.at_rest(0.12, 0.5));

        let mut buffer = SampleBuffer::new(Tier::Mid);
        buffer.insert(sample(
            0.0,
            SampleKind::Delta,
            moving(Vec3::Y, Vec3::ZERO, false),
        ));
        assert!(!buffer.at_rest(0.1, 0.5));
    }
}
