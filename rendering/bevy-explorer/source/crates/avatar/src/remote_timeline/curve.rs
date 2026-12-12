use bevy::math::{DVec3, Vec3};

use super::{
    buffer::{Point, SampleBuffer, REST_POSITION, REST_SPEED},
    delay::PlayheadStep,
    wrap_angle,
};

/// A velocity change larger than this between two samples is an edge (a stop, a turn round, a
/// take-off, a landing, a jump impulse) rather than acceleration the cubic can follow, m/s: across
/// the ground of the whole horizontal velocity, so a stop or a turn reads the same in any
/// direction, and in height apart, only off the air ([`EdgeMode::OneSidedHermite`] reads it on
/// each axis, the air's height included). Gravity changes the vertical velocity by 2 m/s over a
/// 100 ms pair and more across a loss, and the cubic through the sent velocities draws its arc.
const EDGE_SPEED_CHANGE: f32 = 3.0;
/// A pair across a pause or a loss is drawn from its velocities only while their trapezoid,
/// `Δs·(v0 + v1)/2`, lands within this much of its end, m, plus [`HOLE_MISMATCH_SHARE`] of the
/// longer of the two. Further off, the sender stopped, turned or started again in the silence,
/// and the cubic through the velocities would loop.
const HOLE_MISMATCH: f32 = 0.1;
const HOLE_MISMATCH_SHARE: f32 = 0.25;
/// The shortest span of the regular stream whose chord is read as the speed of a sender the ground
/// carries while it walks, seconds ([`carried_walk_speed`]): three pairs at the 10 Hz cadence.
const CARRY_SPAN_SECS: f64 = 0.3;
/// The shortest pair of the regular stream a carry is read over, seconds ([`carried_walk_speed`]):
/// the 100 ms interval of the tiers that send velocities over 1.7, the catch-up's bound. A queue
/// the sender's uplink drains steadily packs states sent 100 ms apart closer, and each of their
/// pairs runs further than its sent velocities, the same way, as a walk on moving ground does.
/// Drained no faster than 1.7 times the pace, a pair's chord reads no more than 1.7 times the
/// sender's speed. A drained queue the server thins to its tier's tick, every other state, keeps
/// its pairs 100 ms apart and still reads as a carry.
const CARRY_PAIR_MIN_SECS: f64 = 0.1 / (1.0 + CLOSING_SHARE);
/// Past the newest sample the avatar keeps its velocity for half this, then slows to a halt over
/// the other half as a time constant: it never goes further than `v·0.2 s`, 200 ms of travel.
/// Braking and a rise only shorten that. An avatar in the air at the newest sample hangs there
/// once this window has passed; from then on it comes down to the ground ([`descent`]). And an
/// offset across the ground no longer than this many seconds of the sender's speed is what an
/// extrapolation alone leaves when the sender stopped or turned: the avatar is not run to it facing
/// its course ([`PoseSampler::turn_to_course`]). A stop drawn past by up to `v·0.2 s` closes
/// backwards, and the avatar would turn round for it.
const EXTRAPOLATE_REACH_SECS: f64 = 0.2;
/// How fast the avatar turns to its course and back, rad/s: the fastest the sender turned between
/// its regular samples, no slower than half a turn a second and no faster than a whole one. Half a
/// turn a second turns back from a running catch-up's course, `atan(0.7)`, 35° off the path's, in
/// 0.19 s, before the offset closes the extrapolation's reach at its cap, `0.2/0.7` s. A sender
/// turned round between two samples 100 ms apart reads 31 rad/s; a whole turn a second keeps that a
/// turn instead of a pop.
const COURSE_TURN_MIN: f64 = std::f64::consts::PI;
const COURSE_TURN_MAX: f64 = std::f64::consts::TAU;
/// Rate of the critically damped spring a correction offset settles on, 1/s. From rest an offset
/// falls to 53% of itself in 0.1 s and to 5% in 0.3 s, and moves at most 5.8 times its size a
/// second, 63 ms after the correction. Doubled while the path is at rest, and for a height above
/// the ground under an avatar whose path is on the ground: 5% in 0.15 s, at most 11.6 times its
/// size a second.
const OFFSET_RATE: f64 = 15.8;
/// While the path stands on the ground the avatar is drawn at most this far above the ground under
/// it, m: as far as the hips drop by default to plant the feet.
const GROUND_HEIGHT_MAX: f64 = crate::foot_ik::MAX_PELVIS_DROP as f64;
/// A body is braking when the newest pair lost more than this much horizontal speed, m/s. A
/// smaller loss is a turn's slowdown or a sent speed's rounding.
const BRAKING_SPEED_LOSS: f32 = 0.5;
/// A braking pair's deceleration points back along the course within 30°, as the cosine: a turn
/// also loses speed while the velocity swings round, but keeps moving.
const BRAKING_CONE_COS: f32 = 0.866_025_4;
/// A correction past this, m, snaps when neither the avatar where it is drawn nor where its path
/// is lies in the camera's view: nobody sees it jump, and running there would show it late. Only
/// a correction this large is checked, in the frame it happens.
const OFFSET_UNSEEN_SNAP: f64 = 4.0;
/// A correction past this snaps even in view, m: running 100 m at a catch-up's pace takes
/// seconds, during which the avatar shows somewhere its sender left long ago. A nearer one in
/// view is run over.
const OFFSET_SNAP: f64 = 100.0;
/// An offset closes no faster than this many times the sender's recent speed (see
/// [`closing_cap`]), so the avatar catching its path is drawn at most 1.7 times the sender's
/// speed, path and offset together ([`drawn_cap`]): a walk caught up at that pace still reads as
/// the sender's walk hurried, while a faster one reads as a different motion. Valve's
/// `cl_smoothtime` and Unreal's smoothing close in a fixed 0.1 s, unbounded in speed, and snap
/// past a few metres instead. A start after a gap runs the path the gap hid within the same 1.7
/// times (`buffer::start_secs`).
pub(super) const CLOSING_SHARE: f64 = 0.7;
/// How fast a correction closes, m/s, for a sender that stands: by its packets it moves slower
/// than [`REST_SPEED`], the speed the buffer reads a sample at rest below, so 1.7 times its speed
/// would never reach it. 5 m/s is a jog, a pace a standing avatar plausibly covers ground at. A
/// sender that moves, however slowly, is caught at 1.7 times its speed and no faster. Below
/// 0.3 m a correction from rest never reaches it.
const CLOSING_FLOOR: f64 = 5.0;
/// While an offset may close at its cap, its spring is stepped at least this often a second.
const CAPPED_STEPS_PER_SEC: f64 = 480.0;
/// The longest a frame settles the offsets, seconds: a longer one (a hidden tab, a dragged window)
/// settles this long, as its capped steps would otherwise run by the hundred thousand. What is left
/// of an offset closes over the next frames.
const SETTLE_MAX_SECS: f64 = 0.5;
/// An offset below this is dropped, m.
const OFFSET_NEGLIGIBLE: f64 = 1e-6;
/// Fritsch–Carlson: a cubic segment is monotone when its end slopes, as multiples of the
/// chord's, lie within this radius.
const MONOTONE_RADIUS_SQ: f64 = 9.0;
/// Fritsch–Carlson: a cubic segment is also monotone when each end slope, as a multiple of the
/// chord's, lies within `[0, 3]`.
const MONOTONE_SIDE: f64 = 3.0;
/// A chord shorter than this is flat for the monotone clamp, m or radians.
const FLAT_CHORD: f64 = 1e-6;

/// How the pose is drawn from the path and how its corrections close: the shipped values are the
/// constants above, and the remote playback settings change them at run time for every remote
/// avatar at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shaping {
    pub(crate) edge: EdgeMode,
    /// Corrections settle on the springs; without, each one snaps.
    pub(crate) spring: bool,
    /// Past the newest point the path runs on ([`extrapolate`]); without, it holds there.
    pub(crate) extrapolate: bool,
    /// How long past the newest point the path runs on, seconds ([`EXTRAPOLATE_REACH_SECS`]):
    /// the first half at the newest velocity, the second fading it out. An avatar in the air
    /// comes down once it has passed ([`descent`]).
    pub(crate) reach: f64,
    /// A correction past this snaps even in view, m ([`OFFSET_SNAP`]).
    pub(crate) snap: f64,
    /// A correction past [`OFFSET_UNSEEN_SNAP`] snaps while neither the avatar nor its path is in
    /// the camera's view.
    pub(crate) unseen_snap: bool,
    /// An offset closes no faster than this share of the sender's speed ([`CLOSING_SHARE`]).
    pub(crate) closing_share: f64,
    /// How fast a correction closes for a sender that stands, m/s ([`CLOSING_FLOOR`]).
    pub(crate) closing_floor: f64,
    /// The avatar turns to face its drawn course while a correction is run over
    /// ([`PoseSampler::turn_to_course`]).
    pub(crate) turn_to_course: bool,
}

impl Default for Shaping {
    fn default() -> Self {
        Self {
            edge: EdgeMode::default(),
            spring: true,
            extrapolate: true,
            reach: EXTRAPOLATE_REACH_SECS,
            snap: OFFSET_SNAP,
            unseen_snap: true,
            closing_share: CLOSING_SHARE,
            closing_floor: CLOSING_FLOOR,
            turn_to_course: true,
        }
    }
}

impl Shaping {
    /// Whether a path drawn as `other` stands elsewhere than drawn as this: its segments, or what
    /// it draws past the newest point.
    fn draws_otherwise(&self, other: &Shaping) -> bool {
        self.edge != other.edge
            || self.extrapolate != other.extrapolate
            || self.reach != other.reach
    }

    /// The avatar turns to face its drawn course while the offset closes faster than this share
    /// of the speed it is drawn at: the share a catch-up at its cap has of the drawn speed when it
    /// runs along the path, `0.7 / 1.7` as shipped. A smaller share turns the drawn course less
    /// than `asin(0.41)`, 24°, off the path's, which reads as a run rather than a sidestep.
    fn course_share(&self) -> f64 {
        self.closing_share / (1.0 + self.closing_share)
    }

    /// `share` times the sender's `speed`, m/s, or the closing floor for a sender that stands.
    fn catch_up(&self, speed: f32, share: f64) -> f64 {
        if speed < REST_SPEED {
            self.closing_floor
        } else {
            share * f64::from(speed)
        }
    }
}

/// How a segment that crosses an edge is drawn. An edge is a take-off or a landing (the grounded
/// state changes), a jump impulse (the jump count changes), or a velocity change larger than
/// [`EDGE_SPEED_CHANGE`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum EdgeMode {
    /// One slope at each point, which both segments meeting there share, so the drawn velocity
    /// does not step at a point: a segment starts on the slope the one before it ended on, unless
    /// a snap, a hole drawn straight, or a step of the sender's own velocity (a take-off, a
    /// landing, a jump impulse, a glide opening or closing) lies between them. A segment ends on
    /// the sent velocity,
    /// except across an edge, where the sender's velocity changed in the frame of the edge and the
    /// end slope is the one just before it under constant acceleration, `2·Δp/Δs − v_start` from
    /// the sent start velocity, and at a point at rest (sent slower than [`REST_SPEED`], and not
    /// carried by the ground it stands on: see [`carried`]), where it is zero. On an edge segment
    /// or one ending at rest only the end slope is clamped monotone
    /// (Fritsch–Carlson's square), and a start slope steeper than that square allows eases out to
    /// its rest along `1 − (1 − u)^α` instead of overshooting: a take-off does not dip under the
    /// ground, a landing does not sink under it, and a stop arrives at rest without passing its
    /// point. Only the vertical axis between two airborne samples is left unclamped, so a jump arc
    /// keeps its apex. The remote playback settings switch to it, to compare against
    /// [`Self::TwoPiece`].
    SharedTangent,
    /// Each segment starts on the sent velocity, and on an axis whose velocity changed by more
    /// than [`EDGE_SPEED_CHANGE`], or across a take-off, landing or jump impulse, ends on
    /// `2·Δp/Δs − v_start`, with both end slopes clamped monotone: the velocity steps at the
    /// points of an edge. The remote playback settings switch to it, to compare against
    /// [`Self::SharedTangent`].
    OneSidedHermite,
    /// A straight line across every segment, edge or not: plain linear interpolation between the
    /// received states, which ignores their velocities. The remote playback settings switch to it,
    /// to compare against the curves.
    Straight,
    /// Each pair is drawn from its own two states alone ([`fitted`]): one cubic through both sent
    /// velocities where quantization alone explains the pair's travel; else the first velocity up
    /// to the moment a step to the second would give that travel, and the second after it; else a
    /// straight line. No flag of the states is read.
    #[default]
    TwoPiece,
}

/// The velocities that are sent as `v` on `axis`, m/s: the wire's quantization cell.
fn velocity_cell(axis: usize, v: f32) -> (f32, f32) {
    use dcl_component::proto_components::pulse::PlayerStateDeltaTier0 as Wire;
    [
        Wire::velocity_x_cell,
        Wire::velocity_y_cell,
        Wire::velocity_z_cell,
    ][axis](v)
}

/// How [`EdgeMode::TwoPiece`] draws a pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Fitted {
    /// One cubic through both sent velocities: a velocity that changed evenly from the first to
    /// the second gives the pair's travel, within the quantization of both states.
    Smooth,
    /// The first sent velocity up to `share` of the pair, the second after it: a step from one to
    /// the other at that moment gives the pair's travel.
    Stepped { share: f32 },
    /// A straight line: the pair's travel is not one a step between the two velocities gives, or
    /// a state carries no velocity.
    Line,
}

/// How the pair `a`–`b` is drawn from its own two states. On each axis the mean of the two sent
/// velocities, each anywhere in its quantization cell, carries the pair some distance within an
/// interval, and the sent positions, each anywhere in its box, lie some distance apart within
/// another; where the two intervals meet on every axis the pair is [`Fitted::Smooth`]. Else, where
/// the travel's mean velocity lies between the two sent ones (within half their difference of
/// their mean), a step between them explains it, at the share of the pair that gives the travel.
pub(crate) fn fitted(a: &Point, b: &Point) -> Fitted {
    let (Some(va), Some(vb)) = (a.velocity, b.velocity) else {
        return Fitted::Line;
    };
    let span = (b.s - a.s) as f32;
    let moved = b.observed - a.observed;
    let reach = a.half_step + b.half_step;
    let explained = (0..3).all(|axis| {
        let (low_a, high_a) = velocity_cell(axis, va[axis]);
        let (low_b, high_b) = velocity_cell(axis, vb[axis]);
        let (low, high) = (0.5 * span * (low_a + low_b), 0.5 * span * (high_a + high_b));
        moved[axis] + reach[axis] >= low - 1e-4 && moved[axis] - reach[axis] <= high + 1e-4
    });
    if explained {
        return Fitted::Smooth;
    }
    let mean = (b.position - a.position) / span;
    let change = va - vb;
    if change.length_squared() < 1e-9 || (mean - 0.5 * (va + vb)).length() > 0.5 * change.length() {
        return Fitted::Line;
    }
    let share = ((mean - vb).dot(change) / change.length_squared()).clamp(0.0, 1.0);
    Fitted::Stepped { share }
}

/// Position on the pair `a`–`b` at `u ∈ [0, 1)` and its derivative in `u`, as
/// [`EdgeMode::TwoPiece`] draws it.
fn fitted_segment(a: &Point, b: &Point, u: f64) -> (Vec3, Vec3) {
    let span = (b.s - a.s) as f32;
    let chord = b.position - a.position;
    let u = u as f32;
    let (offset, slope) = match (fitted(a, b), a.velocity, b.velocity) {
        (Fitted::Smooth, Some(va), Some(vb)) => {
            let chord = chord.to_array().map(f64::from);
            let (m0, m1) = (va * span, vb * span);
            let mut offset = [0.0f32; 3];
            let mut slope = [0.0f32; 3];
            for axis in 0..3 {
                let (value, derivative) = hermite(
                    chord[axis],
                    f64::from(m0[axis]),
                    f64::from(m1[axis]),
                    f64::from(u),
                );
                offset[axis] = value as f32;
                slope[axis] = derivative as f32;
            }
            (Vec3::from(offset), Vec3::from(slope))
        }
        (Fitted::Stepped { share }, Some(va), Some(vb)) => {
            // What the two pieces leave of the travel, spread along the pair.
            let left = chord - span * (share * va + (1.0 - share) * vb);
            let offset = span * (u.min(share) * va + (u - share).max(0.0) * vb) + u * left;
            let slope = span * if u < share { va } else { vb } + left;
            (offset, slope)
        }
        _ => (chord * u, chord),
    };
    (a.position + offset, slope)
}

/// The pose of a path at one server time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CurvePose {
    pub(crate) position: Vec3,
    /// The path's own derivative, m/s: the speed the body is seen to move at.
    pub(crate) velocity: Vec3,
    /// Radians, in `[−π, π)`.
    pub(crate) yaw: f32,
    /// Past the newest point.
    pub(crate) extrapolating: bool,
}

/// The pose of the path through `points` at server time `t`: before the first point, the first
/// point; between two points, their segment; past the last, a bounded extrapolation. `behind` is
/// the height the avatar stood at before the first point, if it is known
/// ([`SampleBuffer::floor_behind`]), and `reach` how long past the last point it runs on, seconds.
pub(crate) fn evaluate(
    points: &[Point],
    t: f64,
    edge: EdgeMode,
    behind: Option<f32>,
    reach: f64,
) -> Option<CurvePose> {
    let first = points.first()?;
    if t <= first.s {
        return Some(hold(first));
    }
    let i = points.partition_point(|p| p.s <= t) - 1;
    if i + 1 == points.len() {
        return Some(extrapolate(points, t, behind, reach));
    }
    let (a, b) = (&points[i], &points[i + 1]);
    if b.snap {
        return Some(hold(a));
    }
    let span = b.s - a.s;
    let u = (t - a.s) / span;
    let (position, velocity) = segment_position(points, i, u, edge);
    // The heading: a Catmull-Rom curve through the samples' headings, clamped monotone, so a turn
    // arriving in coarse steps neither stairs nor overshoots.
    let chord = f64::from(b.yaw - a.yaw);
    let mut m0 = catmull_rom(points, i, i, |p| f64::from(p.yaw));
    let mut m1 = catmull_rom(points, i + 1, i, |p| f64::from(p.yaw));
    monotone(&mut m0, &mut m1, chord);
    let yaw = (f64::from(a.yaw) + hermite(chord, m0, m1, u).0) as f32;
    Some(CurvePose {
        position,
        velocity: velocity / span as f32,
        yaw: wrap_angle(yaw),
        extrapolating: false,
    })
}

fn hold(point: &Point) -> CurvePose {
    CurvePose {
        position: point.position,
        velocity: Vec3::ZERO,
        yaw: wrap_angle(point.yaw),
        extrapolating: false,
    }
}

/// Position on segment `i` at `u ∈ [0, 1)` and its derivative in `u`.
fn segment_position(points: &[Point], i: usize, u: f64, edge: EdgeMode) -> (Vec3, Vec3) {
    let (a, b) = (&points[i], &points[i + 1]);
    if edge == EdgeMode::TwoPiece {
        return fitted_segment(a, b, u);
    }
    let span = b.s - a.s;
    let chord = (b.position - a.position).to_array().map(f64::from);
    if edge == EdgeMode::SharedTangent && !unexplained_hole(a, b) {
        return shared_segment(points, i, u, chord);
    }
    let mut m0 = [0.0; 3];
    let mut m1 = [0.0; 3];
    for axis in 0..3 {
        m0[axis] = tangent(points, i, i, span, axis);
        m1[axis] = tangent(points, i + 1, i, span, axis);
    }
    let edge_pair = edge_pair(a, b);
    if unexplained_hole(a, b) {
        // A straight line: the silence says nothing of how the sender got there.
        m0 = chord;
        m1 = chord;
    } else {
        match edge {
            EdgeMode::OneSidedHermite => {
                let keeps_apex = |axis| axis == 1 && !a.grounded && !b.grounded;
                for axis in 0..3 {
                    let speed_edge = match (a.velocity, b.velocity) {
                        (Some(va), Some(vb)) => (vb[axis] - va[axis]).abs() > EDGE_SPEED_CHANGE,
                        _ => false,
                    };
                    if !(edge_pair || speed_edge) {
                        continue;
                    }
                    m1[axis] = 2.0 * chord[axis] - m0[axis];
                    if !keeps_apex(axis) {
                        monotone(&mut m0[axis], &mut m1[axis], chord[axis]);
                    }
                }
            }
            EdgeMode::Straight => {
                m0 = chord;
                m1 = chord;
            }
            // Drawn by `shared_segment` and `fitted_segment` above.
            EdgeMode::SharedTangent | EdgeMode::TwoPiece => {}
        }
    }
    if a.synthetic {
        // A start from rest whose length is clamped: the sent speed can ask for more slope than
        // the cubic takes without stepping back first.
        for axis in 0..3 {
            monotone(&mut m0[axis], &mut m1[axis], chord[axis]);
        }
    }
    let mut offset = [0.0f32; 3];
    let mut slope = [0.0f32; 3];
    for axis in 0..3 {
        let (value, derivative) = hermite(chord[axis], m0[axis], m1[axis], u);
        offset[axis] = value as f32;
        slope[axis] = derivative as f32;
    }
    (a.position + Vec3::from(offset), Vec3::from(slope))
}

/// Position on segment `i` at `u ∈ [0, 1)` and its derivative in `u`, drawn as
/// [`EdgeMode::SharedTangent`] draws a pair whose velocities explain it.
fn shared_segment(points: &[Point], i: usize, u: f64, chord: [f64; 3]) -> (Vec3, Vec3) {
    let m0 = start_slope(points, i);
    let (m1, clamped) = end_slope(points, i);
    let mut offset = [0.0f32; 3];
    let mut slope = [0.0f32; 3];
    for axis in 0..3 {
        let (value, derivative) = if clamped[axis] {
            eased(chord[axis], m0[axis], m1[axis], u)
        } else {
            hermite(chord[axis], m0[axis], m1[axis], u)
        };
        offset[axis] = value as f32;
        slope[axis] = derivative as f32;
    }
    (points[i].position + Vec3::from(offset), Vec3::from(slope))
}

/// The slope segment `i` starts on, per unit of its parameter: the one segment `i − 1` ended on
/// ([`end_slope`]), as a velocity, when that segment is a curve up to the shared point (no snap,
/// no hole drawn straight); else the sent velocity, or without one a Catmull-Rom slope. A
/// take-off, a landing, a jump impulse or an announced move (a glide opening or closing) in
/// segment `i − 1` is a step of the sender's own velocity, which the point after it carries: the
/// segment starts on the sent velocity there, and a jump arc keeps its height.
fn start_slope(points: &[Point], i: usize) -> [f64; 3] {
    let span = points[i + 1].s - points[i].s;
    if i > 0
        && !points[i].snap
        && !unexplained_hole(&points[i - 1], &points[i])
        && !stepped(&points[i - 1], &points[i])
    {
        let before = points[i].s - points[i - 1].s;
        return end_slope(points, i - 1).0.map(|m| m / before * span);
    }
    std::array::from_fn(|axis| tangent(points, i, i, span, axis))
}

/// The slope segment `i` ends on, per unit of its parameter, and the axes on which the segment is
/// clamped monotone ([`eased`]): the sent velocity ([`tangent`]); on an edge axis
/// `2·Δp/Δs − v_start` from the sent start velocity, so this stays a function of the pair alone;
/// at rest (sent at rest and not [`carried`]) zero. Its end slope is clamped into
/// Fritsch–Carlson's square on an edge axis, at rest and after a synthetic start, except on the
/// vertical axis between two airborne points.
fn end_slope(points: &[Point], i: usize) -> ([f64; 3], [bool; 3]) {
    let (a, b) = (&points[i], &points[i + 1]);
    let span = b.s - a.s;
    let chord = (b.position - a.position).to_array().map(f64::from);
    // The velocity's change across the ground, in any direction, and in height apart: in the air
    // gravity changes the height's, which the sent velocities follow.
    let (across, height) = match (a.velocity, b.velocity) {
        (Some(va), Some(vb)) => {
            let change = vb - va;
            (horizontal(change).length(), change.y.abs())
        }
        _ => (0.0, 0.0),
    };
    let contact = edge_pair(a, b);
    let rest = b.velocity.is_some_and(|v| v.length() < REST_SPEED) && !carried(points, i + 1);
    let airborne = !a.grounded && !b.grounded;
    let mut m1 = [0.0; 3];
    let mut clamped = [false; 3];
    for axis in 0..3 {
        let change = if axis == 1 { height } else { across };
        let edge = contact || (change > EDGE_SPEED_CHANGE && !(axis == 1 && airborne));
        m1[axis] = if rest {
            0.0
        } else if edge {
            2.0 * chord[axis] - tangent(points, i, i, span, axis)
        } else {
            tangent(points, i + 1, i, span, axis)
        };
        clamped[axis] = a.synthetic || ((edge || rest) && !(axis == 1 && airborne));
        if clamped[axis] {
            m1[axis] = if chord[axis].abs() < FLAT_CHORD {
                0.0
            } else {
                (m1[axis] / chord[axis]).clamp(0.0, MONOTONE_SIDE) * chord[axis]
            };
        }
    }
    (m1, clamped)
}

/// A segment clamped monotone from 0 to `chord` at `u`, its value and its derivative in `u`: the
/// cubic, unless its start slope is steeper than three chords and it ends at rest, which the cubic
/// would only reach by overshooting and coming back. That segment eases out along
/// `chord·(1 − (1 − u)^α)`, `α = m0/chord`: it starts on the same slope, never passes its end and
/// arrives there at rest. A flat chord holds.
fn eased(chord: f64, m0: f64, m1: f64, u: f64) -> (f64, f64) {
    if chord.abs() < FLAT_CHORD {
        return (0.0, 0.0);
    }
    let alpha = m0 / chord;
    if alpha > MONOTONE_SIDE && m1 == 0.0 {
        let left = (1.0 - u).powf(alpha - 1.0);
        return (chord * (1.0 - left * (1.0 - u)), m0 * left);
    }
    hermite(chord, m0, m1, u)
}

/// A take-off, a landing, a jump impulse or an announced move between `a` and `b`: the sender's
/// own velocity steps there.
fn stepped(a: &Point, b: &Point) -> bool {
    edge_pair(a, b) || a.announced != b.announced
}

/// A take-off, a landing or a jump impulse between `a` and `b`. A count changed on the ground is a
/// jump clip ending or a count kept after landing, not an impulse.
fn edge_pair(a: &Point, b: &Point) -> bool {
    a.grounded != b.grounded || (a.jump_count != b.jump_count && !(a.grounded && b.grounded))
}

/// Whether the pair `a`–`b` spans a pause or a loss its velocities do not account for: a
/// velocity is missing, or their trapezoid misses the chord by more than [`HOLE_MISMATCH`].
fn unexplained_hole(a: &Point, b: &Point) -> bool {
    if b.continuous {
        return false;
    }
    let (Some(v0), Some(v1)) = (a.velocity, b.velocity) else {
        return true;
    };
    let chord = b.position - a.position;
    let trapezoid = (v0 + v1) * (0.5 * (b.s - a.s) as f32);
    let tolerance = HOLE_MISMATCH + HOLE_MISMATCH_SHARE * chord.length().max(trapezoid.length());
    (chord - trapezoid).length() > tolerance
}

/// Slope at point `k` of segment `i`, per unit of the segment's parameter, on one axis of the
/// position: the sent velocity, or without one, or at a [`carried`] point, a Catmull-Rom slope.
fn tangent(points: &[Point], k: usize, i: usize, span: f64, axis: usize) -> f64 {
    match points[k].velocity {
        Some(velocity) if !carried(points, k) => f64::from(velocity[axis]) * span,
        _ => catmull_rom(points, k, i, |p| f64::from(p.position[axis])),
    }
}

/// Whether point `k` was carried rather than at rest: it and the two points before it were sent
/// slower than [`REST_SPEED`], while both pairs of the regular stream ending at it moved further
/// than [`REST_POSITION`]. A player on a moving platform, a lift or a vehicle sends the velocity
/// of its own walk, zero while it stands, and the position the ground carries it to. One such
/// pair is no carry yet: a push or a correction of a standing player sends the same. A sender
/// whose velocity is how the body moves ([`Point::full_velocity`]) sends the ground's in it, and
/// is never read as carried.
fn carried(points: &[Point], k: usize) -> bool {
    if k < 2 || points[k].full_velocity {
        return false;
    }
    let still = |p: &Point| p.velocity.is_some_and(|v| v.length() < REST_SPEED);
    let moved = |a: &Point, b: &Point| {
        b.continuous && !b.snap && b.position.distance(a.position) >= REST_POSITION
    };
    let (a, b, c) = (&points[k - 2], &points[k - 1], &points[k]);
    still(a) && still(b) && still(c) && moved(a, b) && moved(b, c)
}

/// Slope at point `k` of segment `i` from its neighbours, `Δs·(x_{k+1} − x_{k−1})/(s_{k+1} −
/// s_{k−1})`, which handles uneven spacing. At the buffer's ends or next to a snap there is no
/// neighbour to look past, and the slope is the segment's chord.
fn catmull_rom(points: &[Point], k: usize, i: usize, value: impl Fn(&Point) -> f64) -> f64 {
    let span = points[i + 1].s - points[i].s;
    let before = k > 0 && !points[k].snap;
    let after = k + 1 < points.len() && !points[k + 1].snap;
    if before && after {
        let (p, n) = (&points[k - 1], &points[k + 1]);
        span * (value(n) - value(p)) / (n.s - p.s)
    } else {
        value(&points[i + 1]) - value(&points[i])
    }
}

/// Fritsch–Carlson: clamps the end slopes of a segment so the cubic stays between its ends.
fn monotone(m0: &mut f64, m1: &mut f64, chord: f64) {
    if chord.abs() < FLAT_CHORD {
        *m0 = 0.0;
        *m1 = 0.0;
        return;
    }
    let alpha = (*m0 / chord).max(0.0);
    let beta = (*m1 / chord).max(0.0);
    let radius_sq = alpha * alpha + beta * beta;
    let scale = if radius_sq > MONOTONE_RADIUS_SQ {
        (MONOTONE_RADIUS_SQ / radius_sq).sqrt()
    } else {
        1.0
    };
    *m0 = alpha * scale * chord;
    *m1 = beta * scale * chord;
}

/// The cubic Hermite segment from 0 to `chord` with end slopes `m0`, `m1`, at `u`: its value and
/// its derivative in `u`.
fn hermite(chord: f64, m0: f64, m1: f64, u: f64) -> (f64, f64) {
    let u2 = u * u;
    let u3 = u2 * u;
    let value = (u3 - 2.0 * u2 + u) * m0 + (3.0 * u2 - 2.0 * u3) * chord + (u3 - u2) * m1;
    let derivative =
        (3.0 * u2 - 4.0 * u + 1.0) * m0 + (6.0 * u - 6.0 * u2) * chord + (3.0 * u2 - 2.0 * u) * m1;
    (value, derivative)
}

/// Past the newest point: its velocity for half the `reach` ([`EXTRAPOLATE_REACH_SECS`] as
/// shipped), then slowing to a halt, so the offset never exceeds `v·reach`. Without a velocity, or at a [`carried`] point, the
/// chord of a regular last pair.
/// No horizontal velocity the newest pair's own travel does not confirm, across a pause too (see
/// [`overstated`]).
/// A grounded avatar does not extrapolate vertically unless its velocity is how the body moves
/// (a slope or a lift under it: see [`Point::full_velocity`]), and a falling one stops at the
/// height it last stood at ([`last_floor`], `behind` the points), unless it is already below
/// that (off a ledge).
///
/// A player can turn, stop or jump again at any instant, so the path only ever shortens that
/// line, and only where the newest regular pair shows the body slowing down:
/// - braking (it lost more than [`BRAKING_SPEED_LOSS`] of horizontal speed to a deceleration
///   straight back along its course): it keeps slowing at the pair's rate, under the same fade,
///   and halts at zero instead of turning back;
/// - rising (both points airborne, rising and slowing): it slows at the pair's rate, under the
///   same fade, and holds its height there, at or under the apex.
fn extrapolate(points: &[Point], t: f64, behind: Option<f32>, reach: f64) -> CurvePose {
    let n = points.len() - 1;
    let last = &points[n];
    let mut velocity = match last.velocity {
        Some(velocity) if !carried(points, n) => velocity,
        _ if n > 0 && last.continuous && !last.snap => {
            let previous = &points[n - 1];
            (last.position - previous.position) / (last.s - previous.s) as f32
        }
        _ => Vec3::ZERO,
    };
    if overstated(points) {
        velocity = Vec3::Y * velocity.y;
    }
    if last.grounded && !last.full_velocity {
        velocity.y = 0.0;
    }
    let ahead = t - last.s;
    let (braking, rising) =
        regular_last_pair(points).map_or((0.0, 0.0), |(previous, current, span)| {
            (
                braking_rate(previous, current, span),
                rise_rate(previous, current, span),
            )
        });
    let (travel, speed) = braked_travel(ahead, braking, reach);
    let (rise, rise_speed) = braked_travel(ahead, rising, reach);
    let (travel, rise) = (travel as f32, rise as f32);
    let mut position = last.position + horizontal(velocity) * travel + Vec3::Y * velocity.y * rise;
    let mut velocity =
        horizontal(velocity) * speed as f32 + Vec3::Y * velocity.y * rise_speed as f32;
    if !last.grounded && velocity.y < 0.0 {
        if let Some(floor) = last_floor(points, behind).filter(|&floor| last.position.y >= floor) {
            if position.y <= floor {
                position.y = floor;
                velocity.y = 0.0;
            }
        }
    }
    CurvePose {
        position,
        velocity,
        yaw: wrap_angle(last.yaw),
        extrapolating: true,
    }
}

/// The velocities of the [`last_regular`] pair and its length in seconds.
///
/// The length is the longer of the server times' gap and the chord over the mean of the two
/// velocities, exact under a constant acceleration. A sample held up on its way to the server
/// shortens the server's gap and would inflate the acceleration. The buffer resolves a quantized
/// position along the mean velocity over the server gap, within half a grid step of the sent one,
/// so the chord then matches the server gap to within `half_step / |v̄|` and restores a held-up
/// gap only by that much. What inflation remains only shortens the path, as does the longer gap
/// where the chord is too short to tell (a body almost at rest).
fn regular_last_pair(points: &[Point]) -> Option<(Vec3, Vec3, f32)> {
    let (a, b) = last_regular(points)?;
    let (previous, current) = (a.velocity?, b.velocity?);
    let mean = 0.5 * (previous + current);
    let sent = if mean.length_squared() > 0.0 {
        (b.position - a.position).dot(mean) / mean.length_squared()
    } else {
        0.0
    };
    Some((previous, current, ((b.s - a.s) as f32).max(sent)))
}

/// The newest pair, when it is the regular stream (no pause, no snap) with no take-off, landing,
/// jump impulse or announced move (a glide opening or closing) between its points.
fn last_regular(points: &[Point]) -> Option<(&Point, &Point)> {
    last_unbroken(points).filter(|(_, b)| b.continuous)
}

/// The newest pair, across a pause or not, when no snap, take-off, landing, jump impulse or
/// announced move (a glide opening or closing) lies between its points.
fn last_unbroken(points: &[Point]) -> Option<(&Point, &Point)> {
    let [.., a, b] = points else {
        return None;
    };
    let edge = a.grounded != b.grounded
        || (a.jump_count != b.jump_count && !b.grounded)
        || a.announced != b.announced;
    (!edge && !b.snap).then_some((a, b))
}

/// Whether the horizontal velocities of the newest [`last_unbroken`] pair carry it further along
/// their course than it went, by more than a hole's mismatch ([`HOLE_MISMATCH`] plus
/// [`HOLE_MISMATCH_SHARE`] of their trapezoid): the body stopped while the velocity it was sent
/// with did not, as when a tier that leaves the velocity out of its deltas keeps the one from
/// before the stop, or when a wall stops the body early in the pair. The pair may span a pause:
/// a stop sent later than the tier's interval carries the same stale velocity, and the check only
/// drops a velocity, it never takes a rate from the pair. A pair leaving rest is exempt: a speed
/// set outright covers less than its trapezoid. The height is left out: across an apex the fall
/// is not a constant acceleration, and a rise and a fall past the newest point have their own
/// bounds.
pub(super) fn overstated(points: &[Point]) -> bool {
    let Some((a, b)) = last_unbroken(points) else {
        return false;
    };
    let (Some(v0), Some(v1)) = (a.velocity, b.velocity) else {
        return false;
    };
    if v0.length() < REST_SPEED {
        return false;
    }
    let trapezoid = horizontal(v0 + v1) * (0.5 * (b.s - a.s) as f32);
    let length = trapezoid.length();
    let along = horizontal(b.position - a.position).dot(trapezoid) / length.max(f32::EPSILON);
    length - along > HOLE_MISMATCH + HOLE_MISMATCH_SHARE * length
}

fn horizontal(velocity: Vec3) -> Vec3 {
    Vec3::new(velocity.x, 0.0, velocity.z)
}

/// How fast a braking pair slows past its end, as a share of the newest speed per second: the
/// pair's deceleration along the newest course over that speed. Zero unless it is braking.
fn braking_rate(previous: Vec3, current: Vec3, span: f32) -> f64 {
    let (previous, current) = (horizontal(previous), horizontal(current));
    let speed = current.length();
    if speed == 0.0 || speed >= previous.length() - BRAKING_SPEED_LOSS {
        return 0.0;
    }
    let accel = (current - previous) / span;
    let along = accel.dot(current) / speed;
    if -along < BRAKING_CONE_COS * accel.length() {
        return 0.0;
    }
    f64::from(-along / speed)
}

/// Distance covered past the newest point per unit of its velocity, and the share of that
/// velocity left, `ahead` seconds on: the velocity slowing linearly at `rate` (a share of itself
/// per second) to a halt, under the extrapolation's fade, `1` for half the `reach` and then
/// `e^{−t/FADE}`, `FADE` the other half.
fn braked_travel(ahead: f64, rate: f64, reach: f64) -> (f64, f64) {
    let (linear_secs, fade) = (0.5 * reach, 0.5 * reach);
    let stop = if rate > 0.0 {
        1.0 / rate
    } else {
        f64::INFINITY
    };
    let moving = ahead.min(stop);
    let linear = moving.min(linear_secs);
    let fading = (moving - linear_secs).max(0.0);
    let decay = (-fading / fade).exp();
    // The integrals of the fade and of time times the fade over the time it moves.
    let travel = linear + fade * (1.0 - decay);
    let moment = 0.5 * linear * linear
        + linear_secs * fade * (1.0 - decay)
        + fade * fade * (1.0 - decay * (1.0 + fading / fade));
    let speed = if ahead < stop {
        (1.0 - rate * ahead) * decay
    } else {
        0.0
    };
    (travel - rate * moment, speed)
}

/// How fast a rise slows past its end, as a share of the newest vertical speed per second: the
/// pair's deceleration, both points rising. Zero otherwise.
fn rise_rate(previous: Vec3, current: Vec3, span: f32) -> f64 {
    let accel = (current.y - previous.y) / span;
    if current.y > 0.0 && accel < 0.0 {
        f64::from(-accel / current.y)
    } else {
        0.0
    }
}

/// Height of the newest point the avatar stood at ([`stood`]) after the newest snap; past the
/// first point with neither, `behind`, the height the avatar stood at before it.
fn last_floor(points: &[Point], behind: Option<f32>) -> Option<f32> {
    for (i, point) in points.iter().enumerate().rev() {
        if stood(
            point.grounded,
            point.velocity,
            points.get(i + 1).map(|next| next.grounded),
        ) {
            return Some(point.position.y);
        }
        if point.snap {
            return None;
        }
    }
    behind
}

/// Whether a state on the ground with `velocity`, followed by one `next_grounded` or by none,
/// stands at its height: a take-off does not, the last state on the ground before one in the air
/// and already rising, sent from the frame of the jump's impulse above the ground it left.
pub(super) fn stood(grounded: bool, velocity: Option<Vec3>, next_grounded: Option<bool>) -> bool {
    grounded && (next_grounded != Some(false) || velocity.is_none_or(|v| v.y <= REST_SPEED))
}

/// Whether an avatar on a path through `points` hangs in the air at `t`: in the air at the newest
/// point, and past it by more than the extrapolation's window, `reach` seconds, unless it
/// [`hovers`] there.
fn hangs_at(points: &[Point], t: f64, reach: f64) -> bool {
    points
        .last()
        .is_some_and(|last| !last.grounded && t - last.s > reach)
        && !hovers(points)
}

/// Whether the newest pair of `points` holds still in the air: both points off the ground, sent
/// slower than [`REST_SPEED`] and within [`REST_POSITION`] of each other, with no snap between
/// them. Its sender stands in the air (a scene's controller, no gravity, an edge the ground probe
/// misses) and sends nothing more until it moves; a falling body is sent falling.
fn hovers(points: &[Point]) -> bool {
    let [.., a, b] = points else {
        return false;
    };
    let still = |p: &Point| !p.grounded && p.velocity.is_some_and(|v| v.length() < REST_SPEED);
    still(a) && still(b) && !b.snap && b.position.distance(a.position) < REST_POSITION
}

/// How far below its extrapolation an avatar in the air at the newest of `points` is drawn
/// `ahead` seconds past it, m, and how fast it comes down there, m/s. Nothing within the
/// extrapolation's window; `τ` seconds past its end, the fall of a body sent falling at `v` and
/// speeding up downward at `g`, `v·(τ − F·(1 − e^(−τ/F))) + g·τ²/2`, `F` being the window's fade:
/// `v` ramps in over the fade as the extrapolation's own speed fades out, so the descent starts
/// without a step in speed. `g` is the avatar's own downward acceleration, measured on its newest
/// airborne pair ([`measured_fall`]): no gravity is assumed, as a scene may move its player
/// otherwise. An avatar sent neither falling nor speeding up downward (no velocities, or a rise
/// held at its apex with no acceleration measured) comes down at the closing floor
/// ([`CLOSING_FLOOR`] as shipped), the slowest a correction closes at. The window is `shaping`'s
/// reach ([`EXTRAPOLATE_REACH_SECS`] as shipped).
fn descent(points: &[Point], ahead: f64, shaping: &Shaping) -> (f32, f32) {
    let Some(last) = points.last() else {
        return (0.0, 0.0);
    };
    let tau = ahead - shaping.reach;
    if last.grounded || tau <= 0.0 {
        return (0.0, 0.0);
    }
    let gravity = f64::from(measured_fall(points));
    let sent = f64::from(last.velocity.map_or(0.0, |v| -v.y).max(0.0));
    let fall = if sent < f64::from(REST_SPEED) && gravity <= 0.0 {
        shaping.closing_floor
    } else {
        sent
    };
    let fade = 0.5 * shaping.reach;
    let ramp = 1.0 - (-tau / fade).exp();
    let depth = fall * (tau - fade * ramp) + 0.5 * gravity * tau * tau;
    let speed = fall * ramp + gravity * tau;
    (depth as f32, speed as f32)
}

/// How fast the newest regular airborne pair of `points` speeds up downward, m/s²: a pair of the
/// regular stream with no landing, jump impulse or snap between its points, after the newest
/// announced move (a glide opening or closing changes how a body falls). 0 without one, or when
/// it does not speed up downward.
fn measured_fall(points: &[Point]) -> f32 {
    points
        .windows(2)
        .rev()
        .take_while(|pair| {
            !pair[1].grounded && !pair[1].snap && pair[0].announced == pair[1].announced
        })
        .find_map(|pair| {
            let (a, b) = (&pair[0], &pair[1]);
            let regular = !a.grounded && b.continuous && a.jump_count == b.jump_count;
            match (regular, a.velocity, b.velocity) {
                (true, Some(va), Some(vb)) => Some((va.y - vb.y) / (b.s - a.s) as f32),
                _ => None,
            }
        })
        .map_or(0.0, |fall| fall.max(0.0))
}

/// What one remote avatar shows this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RenderedPose {
    /// The path's position plus the correction offset.
    pub(crate) position: Vec3,
    /// The path's own velocity, without the offset's motion: the gait does not react to a
    /// correction.
    pub(crate) velocity: Vec3,
    /// The path's heading plus [`Self::yaw_offset`], radians in `[−π, π)`.
    pub(crate) yaw: f32,
    pub(crate) offset: Vec3,
    /// The heading's correction offset plus the turn to the drawn course during a catch-up.
    pub(crate) yaw_offset: f32,
    pub(crate) extrapolating: bool,
}

/// Reads one avatar's path at its playhead, frame by frame, and hides the path's corrections.
///
/// A path changes under the drawn avatar when a sample arrives for a segment already being shown
/// (the end of an extrapolation, a late sample) or when the playhead jumps (a hard reset). The
/// sampler then takes the offset `o` between where the old path and playhead would have drawn
/// the avatar now and where the new ones do, and the difference of their velocities as the
/// offset's velocity, and draws `new + o` while `o` settles on a critically damped spring (see
/// [`Settling`]). The avatar keeps its position through the correction, and its speed but for the
/// part a clamp drops: a velocity away from the path. The offset across the ground and its height
/// settle apart, so the ground can hold the height. The heading gets an offset of its own, the
/// short way round, on the same spring; a correction gives it no rate of turn. While the path is
/// at rest the position's offset settles twice as fast: an avatar sliding without steps shows
/// most.
///
/// While the path stands on the ground the avatar is kept between the ground under it and
/// [`GROUND_HEIGHT_MAX`] above it, and a height above it settles twice as fast. On level ground the
/// ground under it is the path's height. On a slope an avatar drawn ahead of the path or behind it
/// may also stand on the line the path's velocity climbs, so it follows the slope instead of
/// rising off it. The springs are solved in closed form, so how much of a correction is left
/// depends on the time since it, not on the frames drawn in between.
///
/// The position's offset closes no faster than [`closing_cap`], from the speeds the sender sent:
/// a large correction is run over at that speed, not snapped. A jump the path cannot draw (a snap
/// point that is no teleport) is such a correction once the playhead passes it. A correction
/// snaps instead past [`OFFSET_SNAP`], past [`OFFSET_UNSEEN_SNAP`] while neither the drawn avatar
/// nor its path is in view, and at a teleport passed or arriving behind the playhead. Path and
/// offset together are drawn no faster across the ground than [`drawn_cap`]: what a frame would
/// move past it, a path run faster than its sender went, stays behind as an offset.
///
/// An avatar left in the air past the newest point does not hang there once the extrapolation's
/// window is over: it comes down ([`descent`]) to the ground under it, the ground the caller
/// found there or else the height it last stood at, and stops on it; one sent holding still in the
/// air stays there ([`hovers`]). When samples come again the path's change is a correction like
/// any other, closed at the cap, not snapped.
///
/// While a correction is run over (see [`Self::turn_to_course`]) the avatar turns to face the way
/// it is drawn moving across the ground, at the sender's own rate of turn, and turns back to the
/// sender's heading at that rate as the offset closes: the gait follows the path's speed, and an
/// avatar run aside facing its path would read as a sidestep. A snap turns nothing.
pub(crate) struct PoseSampler {
    /// How the path is drawn and its corrections close, from the remote playback settings.
    shaping: Shaping,
    /// How the last frame drew the path: a change of the segments or of what is drawn past the
    /// newest point is a correction like any other.
    drawn_shaping: Shaping,
    /// Corrections snapped rather than settled, since the sampler was made.
    snaps: u64,
    /// The position's offset across the ground, x and z.
    across: Settling,
    /// The position's offset in height, y.
    height: Settling,
    /// The heading's offset as x, radians in `[−π, π)`.
    heading: Settling,
    /// The turn to the drawn course on top of the heading and its offset, radians in `[−π, π)`.
    course: f64,
    /// Playhead and buffer revision of the last frame drawn.
    last: Option<(f64, u64)>,
    /// The points the last frame was drawn from.
    path: Vec<Point>,
    /// The height the avatar stood at before the first point of `path`
    /// ([`SampleBuffer::floor_behind`]).
    path_behind: Option<f32>,
    /// The height the last frame's avatar, hanging in the air, came down to; `None` while it did
    /// not hang or knew no ground.
    floor: Option<f32>,
    /// Where the last frame drew the avatar, path and offset.
    drawn: Option<Vec3>,
    /// The sender's speeds over the points of the buffer revision they were read for.
    speeds: Option<(u64, SenderSpeeds)>,
}

impl PoseSampler {
    pub(crate) fn new(edge: EdgeMode) -> Self {
        let shaping = Shaping {
            edge,
            ..Shaping::default()
        };
        Self {
            shaping,
            drawn_shaping: shaping,
            snaps: 0,
            across: Settling::default(),
            height: Settling::default(),
            heading: Settling::default(),
            course: 0.0,
            last: None,
            path: Vec::new(),
            path_behind: None,
            floor: None,
            drawn: None,
            speeds: None,
        }
    }

    /// Whether the avatar on `buffer`'s path hangs in the air at the playhead `t`, past the newest
    /// point and the extrapolation's window: then it comes down to the ground, which
    /// [`Self::sample_on`] takes.
    pub(crate) fn hangs(&self, buffer: &SampleBuffer, t: f64) -> bool {
        self.shaping.extrapolate && hangs_at(buffer.points(), t, self.shaping.reach)
    }

    /// Draws and corrects the path as `shaping` says from the next frame drawn on. A change of
    /// how the path is drawn (its segments, what it draws past the newest point) moves the path
    /// under the avatar, which that frame takes as a correction: it closes on the springs, or
    /// snaps without them.
    pub(crate) fn tune(&mut self, shaping: Shaping) {
        self.shaping = shaping;
    }

    /// How the path is drawn and its corrections close.
    pub(crate) fn shaping(&self) -> &Shaping {
        &self.shaping
    }

    /// Corrections snapped rather than settled so far: past the snap distance ([`OFFSET_SNAP`]),
    /// past [`OFFSET_UNSEEN_SNAP`] out of view, at a teleport, and every correction once the
    /// springs are off.
    pub(crate) fn snaps(&self) -> u64 {
        self.snaps
    }

    /// The path through `points`, with the height `behind` them ([`evaluate`]), at `t`, drawn as
    /// `shaping` says: held at the newest point past it when it does not extrapolate. Past the
    /// newest point an avatar in the air comes down to `floor`, when one is given and it is above
    /// it ([`descent`]).
    fn evaluate(
        &self,
        shaping: &Shaping,
        points: &[Point],
        behind: Option<f32>,
        t: f64,
        floor: Option<f32>,
    ) -> Option<CurvePose> {
        if !shaping.extrapolate {
            if let Some(last) = points.last().filter(|last| t > last.s) {
                return Some(CurvePose {
                    extrapolating: true,
                    ..hold(last)
                });
            }
        }
        let mut pose = evaluate(points, t, shaping.edge, behind, shaping.reach)?;
        if let (Some(floor), Some(last)) = (floor, points.last()) {
            if pose.extrapolating && pose.position.y > floor {
                let (depth, speed) = descent(points, t - last.s, shaping);
                let y = (pose.position.y - depth).max(floor);
                pose.velocity.y = if y > floor {
                    pose.velocity.y - speed
                } else {
                    0.0
                };
                pose.position.y = y;
            }
        }
        Some(pose)
    }

    /// [`Self::sample_on`] knowing no ground: an avatar hanging in the air comes down to the
    /// height it last stood at.
    #[cfg(test)]
    pub(crate) fn sample(
        &mut self,
        buffer: &SampleBuffer,
        step: &PlayheadStep,
        dt_real: f64,
        in_view: impl Fn(Vec3) -> bool,
    ) -> Option<RenderedPose> {
        self.sample_on(buffer, step, dt_real, in_view, None)
    }

    /// The pose to draw for a frame of `dt_real` real seconds that moved the playhead by `step`;
    /// `None` while the buffer is empty. `in_view` tells whether a position is in the camera's
    /// view; it is asked only in a frame with a correction over [`OFFSET_UNSEEN_SNAP`]. `ground`
    /// is the height of the ground under the avatar where it was last drawn, if the caller looked
    /// for it ([`Self::hangs`]): an avatar hanging in the air comes down to it, or without one to
    /// the height it last stood at, which the buffer keeps once it has dropped the points there
    /// ([`SampleBuffer::floor_behind`]).
    pub(crate) fn sample_on(
        &mut self,
        buffer: &SampleBuffer,
        step: &PlayheadStep,
        dt_real: f64,
        in_view: impl Fn(Vec3) -> bool,
        ground: Option<f32>,
    ) -> Option<RenderedPose> {
        let points = buffer.points();
        let behind = buffer.floor_behind();
        let floor = if self.hangs(buffer, step.t_play) {
            ground.or_else(|| last_floor(points, behind))
        } else {
            None
        };
        // The old path is drawn on as the last frame drew it, down to its floor.
        let old_floor = std::mem::replace(&mut self.floor, floor);
        let shaping = self.shaping;
        let drawn_shaping = std::mem::replace(&mut self.drawn_shaping, shaping);
        let now = self.evaluate(&shaping, points, behind, step.t_play, floor)?;
        let revision = buffer.revision();
        let speeds = match self.speeds {
            Some((seen, speeds)) if seen == revision => speeds,
            _ => {
                let speeds = SenderSpeeds::of(points);
                self.speeds = Some((revision, speeds));
                speeds
            }
        };
        let grounded = grounded_at(points, step.t_play);
        // The pose starts here this frame, its step from the last frame not held to the cap.
        let mut snapped = self.last.is_none();
        // How much the offset across the ground closed this frame, m.
        let mut closed = 0.0f64;
        match self.last {
            None => self.clear(),
            Some((t_last, seen)) => {
                let before = self.across.offset.length();
                self.settle(&speeds, now.velocity, grounded, dt_real);
                closed = before - self.across.offset.length();
                // The largest correction this frame, m.
                let mut corrected = 0.0f64;
                if seen != revision || step.hard_reset || drawn_shaping.draws_otherwise(&shaping) {
                    // Where the old path would have been drawn this frame.
                    let t_old = if step.hard_reset {
                        t_last + dt_real
                    } else {
                        step.t_play
                    };
                    if let Some(old) = self.evaluate(
                        &drawn_shaping,
                        &self.path,
                        self.path_behind,
                        t_old,
                        old_floor,
                    ) {
                        let jump = (old.position - now.position).as_dvec3();
                        self.correct(
                            jump,
                            (old.velocity - now.velocity).as_dvec3(),
                            old.yaw - now.yaw,
                        );
                        corrected = corrected.max(jump.length());
                    }
                }
                if !step.hard_reset {
                    // A jump the path cannot draw, passed by the playhead, becomes an offset. A
                    // hard reset's correction holds it already, as does one for a jump the old
                    // path lacked.
                    for (a, b) in jumps_crossed(points, t_last, step.t_play) {
                        if seen == revision || self.path.iter().any(|q| q.snap && q.s == b.s) {
                            let jump = (a.position - b.position).as_dvec3();
                            self.correct(jump, DVec3::ZERO, a.yaw - b.yaw);
                            corrected = corrected.max(jump.length());
                        }
                    }
                }
                let offset = self.across.offset + self.height.offset;
                let unsprung = !shaping.spring
                    && (offset.length() > OFFSET_NEGLIGIBLE
                        || self.heading.offset.x.abs() > OFFSET_NEGLIGIBLE);
                let unseen = shaping.unseen_snap
                    && corrected > OFFSET_UNSEEN_SNAP
                    && offset.length() > OFFSET_UNSEEN_SNAP
                    && !in_view(now.position + offset.as_vec3())
                    && !in_view(now.position);
                if offset.length() > shaping.snap
                    || unseen
                    || crosses_teleport(points, t_last, step.t_play)
                    || (seen != revision
                        && teleport_arrived_behind(&self.path, points, step.t_play))
                    || unsprung
                {
                    self.snaps += 1;
                    self.clear();
                    snapped = true;
                }
                if grounded {
                    let (low, high) = ground_under(now.velocity, self.across.offset);
                    let height = &mut self.height;
                    if height.offset.y < low {
                        *height = Settling {
                            offset: DVec3::Y * low,
                            ..Settling::default()
                        };
                    } else if height.offset.y > high + GROUND_HEIGHT_MAX {
                        height.offset.y = high + GROUND_HEIGHT_MAX;
                    }
                }
            }
        }
        if self.last.map(|(_, seen)| seen) != Some(revision) {
            self.path.clear();
            self.path.extend_from_slice(points);
            self.path_behind = behind;
        }
        self.last = Some((step.t_play, revision));
        if let Some(drawn) = self.drawn.filter(|_| shaping.spring && !snapped) {
            // The path itself may run faster than the cap: a playhead dilated or catching up, a
            // start after a gap, a pair whose receive stamps the sender's uplink packed close.
            // What the frame would move past the cap stays behind as an offset, which closes on
            // the next frames within the same cap.
            let step = horizontal(
                now.position + (self.across.offset + self.height.offset).as_vec3() - drawn,
            );
            let reach = drawn_cap(&speeds, &shaping) * dt_real;
            let length = f64::from(step.length());
            if length > reach {
                self.across.offset -= step.as_dvec3() * (1.0 - reach / length);
            }
        }
        let offset = (self.across.offset + self.height.offset).as_vec3();
        let drawn = self.drawn.replace(now.position + offset);
        let heading = now.yaw + self.heading.offset.x as f32;
        match drawn.filter(|_| !snapped && dt_real > 0.0) {
            Some(drawn) => {
                let course = horizontal(now.position + offset - drawn) / dt_real as f32;
                let closing = closed / dt_real;
                self.turn_to_course(points, &speeds, heading, course, closing, dt_real);
            }
            None => self.course = 0.0,
        }
        let yaw_offset = wrap_angle(self.heading.offset.x as f32 + self.course as f32);
        Some(RenderedPose {
            position: now.position + offset,
            velocity: now.velocity,
            yaw: wrap_angle(now.yaw + yaw_offset),
            offset,
            yaw_offset,
            extrapolating: now.extrapolating,
        })
    }

    /// Adds a correction: the old path drawn `jump` away from the new one, moving `change` faster,
    /// turned `turn` radians from it.
    fn correct(&mut self, jump: DVec3, change: DVec3, turn: f32) {
        let level = DVec3::new(1.0, 0.0, 1.0);
        self.across.correct(jump * level, change * level);
        self.height.correct(jump * DVec3::Y, change * DVec3::Y);
        let turn = f64::from(wrap_angle(turn));
        let heading = self.heading.offset.x;
        let turn = wrap_angle_f64(heading + turn) - heading;
        self.heading.correct(DVec3::X * turn, DVec3::ZERO);
    }

    fn clear(&mut self) {
        self.across = Settling::default();
        self.height = Settling::default();
        self.heading = Settling::default();
        self.course = 0.0;
    }

    /// Turns `dt` seconds' worth toward the drawn course, `course` being the velocity the avatar
    /// is drawn at across the ground, while a correction is run over: the offset across the ground
    /// is longer than an extrapolation alone leaves (the reach, [`EXTRAPOLATE_REACH_SECS`] as
    /// shipped, of the sender's speed across the ground in `speeds`, or of the closing floor for a
    /// sender that stands) and closes, at `closing` m/s, faster than the course share
    /// ([`Shaping::course_share`]) of the drawn speed. Otherwise, or with the turn to the course
    /// off, it turns back to `heading`, the path's and its correction's. Either way at
    /// [`course_turn_rate`] over `points`.
    fn turn_to_course(
        &mut self,
        points: &[Point],
        speeds: &SenderSpeeds,
        heading: f32,
        course: Vec3,
        closing: f64,
        dt: f64,
    ) {
        let shaping = &self.shaping;
        let speed = f64::from(course.length());
        let offset = self.across.offset.length();
        let running = shaping.turn_to_course
            && speed > f64::from(REST_SPEED)
            && closing > shaping.course_share() * speed
            && offset > shaping.catch_up(speeds.across, 1.0) * shaping.reach;
        let target = if running {
            wrap_angle_f64(f64::from((-course.x).atan2(-course.z) - heading))
        } else {
            0.0
        };
        if target == self.course {
            return;
        }
        let step = course_turn_rate(points) * dt;
        let left = wrap_angle_f64(target - self.course);
        self.course = wrap_angle_f64(self.course + left.clamp(-step, step));
    }

    /// Moves the offsets `dt` seconds along their springs, for a path its sender moved over at
    /// `speeds`, moving at `path_velocity`, that stands on the ground or not. Each of the
    /// position's offsets closes no faster than [`closing_cap`].
    fn settle(&mut self, speeds: &SenderSpeeds, path_velocity: Vec3, grounded: bool, dt: f64) {
        let dt = dt.min(SETTLE_MAX_SECS);
        let negligible = OFFSET_NEGLIGIBLE * OFFSET_NEGLIGIBLE;
        let cap = if self.across.offset.length_squared() < negligible
            && self.height.offset.length_squared() < negligible
        {
            f64::INFINITY
        } else {
            closing_cap(speeds, &self.shaping)
        };
        let rate = if path_velocity.length() < REST_SPEED {
            2.0 * OFFSET_RATE
        } else {
            OFFSET_RATE
        };
        let above_ground = grounded && {
            let (_, high) = ground_under(path_velocity, self.across.offset);
            self.height.offset.y > high + OFFSET_NEGLIGIBLE
        };
        let height_rate = if above_ground {
            2.0 * OFFSET_RATE
        } else {
            rate
        };
        let steps = settle_steps(dt, cap.is_finite());
        let h = dt / f64::from(steps);
        for _ in 0..steps {
            let (across, height) = (self.across.offset, self.height.offset);
            self.across.settle(rate, cap, h);
            self.height.settle(height_rate, cap, h);
            // One cap on the whole position, so its height keeps its share: an avatar on a slope
            // stays on it.
            let moved = (self.across.offset - across) + (self.height.offset - height);
            let reach = cap * h;
            if moved.length() > reach {
                let share = reach / moved.length();
                self.across.offset = across + (self.across.offset - across) * share;
                self.height.offset = height + (self.height.offset - height) * share;
            }
            let speed = (self.across.velocity + self.height.velocity).length();
            if speed > cap {
                self.across.velocity *= cap / speed;
                self.height.velocity *= cap / speed;
            }
        }
        self.heading.settle(OFFSET_RATE, f64::INFINITY, dt);
    }
}

/// The steps a settle of `dt` seconds takes: while the cap may hold (`capped`), steps of at most
/// 1/[`CAPPED_STEPS_PER_SEC`], so that a frame of any length enters and leaves the capped run at
/// nearly the same time; one otherwise. `dt` past [`SETTLE_MAX_SECS`] counts as that.
fn settle_steps(dt: f64, capped: bool) -> u32 {
    if capped {
        (dt.min(SETTLE_MAX_SECS) * CAPPED_STEPS_PER_SEC)
            .ceil()
            .max(1.0) as u32
    } else {
        1
    }
}

/// An offset settling onto its path on a critically damped spring (Holden, "Spring-It-On"), with
/// its velocity. Its law is the same in every direction, so it does not depend on how the world's
/// axes lie.
#[derive(Clone, Copy, Debug, Default)]
struct Settling {
    offset: DVec3,
    velocity: DVec3,
    /// The lowest rate the spring runs at until the next correction, 1/s: high enough to keep the
    /// speed the offset closes on the path at.
    floor: f64,
}

impl Settling {
    /// Adds a correction of `offset` moving at `velocity`. Two clamps (Bollo, "Inertialization",
    /// GDC 2018) on the velocity's part along the offset keep the avatar from passing its path: a
    /// part away from the path is dropped, and a part toward it faster than the spring returns
    /// raises the rate to `closing speed / |o|`, an exponential that keeps that speed and never
    /// reaches the path. The part across the offset is kept: it carries the avatar beside the
    /// path, not through it.
    fn correct(&mut self, offset: DVec3, velocity: DVec3) {
        self.offset += offset;
        self.velocity += velocity;
        self.floor = 0.0;
        let length_sq = self.offset.length_squared();
        if length_sq < OFFSET_NEGLIGIBLE * OFFSET_NEGLIGIBLE {
            *self = Self::default();
            return;
        }
        let away = self.velocity.dot(self.offset);
        if away > 0.0 {
            self.velocity -= self.offset * (away / length_sq);
        }
        self.floor = -self.velocity.dot(self.offset) / length_sq;
    }

    /// Moves the offset `dt` seconds along a spring of `rate`, or of the floor if that is higher:
    /// `o(t) = e^(−r·t)·(o + (v + r·o)·t)`. At a constant rate the offset never closes faster
    /// than the spring returns it, so the floor stays and a frame of `a + b` seconds moves it
    /// exactly as a frame of `a` and one of `b`. A rate lower than the last frame's raises the
    /// floor to the speed the offset closes at, but no higher than closes it at `cap`, m/s: the
    /// caller holds the offset's speed to that cap.
    fn settle(&mut self, rate: f64, cap: f64, dt: f64) {
        let length_sq = self.offset.length_squared();
        if length_sq < OFFSET_NEGLIGIBLE * OFFSET_NEGLIGIBLE {
            *self = Self::default();
            return;
        }
        self.floor = self
            .floor
            .max(-self.velocity.dot(self.offset) / length_sq)
            .min(cap / length_sq.sqrt());
        let rate = rate.max(self.floor);
        let j = self.velocity + self.offset * rate;
        let dt = dt.max(0.0);
        let decay = (-rate * dt).exp();
        self.offset = (self.offset + j * dt) * decay;
        self.velocity = (self.velocity - j * (rate * dt)) * decay;
    }
}

/// Where the ground under an avatar drawn `across` off a path on the ground, moving at `velocity`,
/// lies relative to the path's height: between that height and the line the path climbs along,
/// `velocity.y / |velocity across|` times the part of `across` along the path, as the low and the
/// high of the two. A path that barely moves across the ground climbs along no line, and the line
/// is no steeper than one in one: a platform that rises or sinks while it drifts a little is no
/// slope to draw an avatar metres off its floor along.
fn ground_under(velocity: Vec3, across: DVec3) -> (f64, f64) {
    let velocity = velocity.as_dvec3();
    let level = DVec3::new(velocity.x, 0.0, velocity.z);
    if level.length() < f64::from(REST_SPEED) {
        return (0.0, 0.0);
    }
    let reach = across.length();
    let slope = (velocity.y * across.dot(level) / level.length_squared()).clamp(-reach, reach);
    (slope.min(0.0), slope.max(0.0))
}

/// Whether the path stands on the ground at `t`: the point at or before it is grounded, and so
/// is the next one if there is one. A take-off segment is in the air from its start, a landing
/// segment until its end.
fn grounded_at(points: &[Point], t: f64) -> bool {
    let i = points.partition_point(|p| p.s <= t).saturating_sub(1);
    points.get(i).is_some_and(|p| p.grounded) && points.get(i + 1).is_none_or(|p| p.grounded)
}

/// The fastest the sender moved over a path's points by its packets, m/s, as the caps read it.
/// The points change only with the buffer's revision, so the sampler reads them once for each.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SenderSpeeds {
    /// Over each point, [`sender_speed`] and no less than the ground's carry while the sender
    /// walks on it ([`carried_walk_speed`]): what [`closing_cap`] reads.
    top: f32,
    /// Across the ground, as [`drawn_cap`] reads it.
    across: f32,
}

impl SenderSpeeds {
    /// The speeds over `points`. The buffer keeps a handful of points, so this is a few lengths
    /// and a few short runs back.
    fn of(points: &[Point]) -> Self {
        (0..points.len()).fold(Self::default(), |speeds, i| {
            let carry = carried_walk_speed(points, i);
            let across = match points[i].velocity {
                Some(velocity) if !carried(points, i) => horizontal(velocity).length(),
                _ => sender_speed(points, i),
            };
            Self {
                top: speeds.top.max(sender_speed(points, i).max(carry)),
                across: speeds.across.max(across.max(carry)),
            }
        })
    }
}

/// The fastest a correction's offset closes at for a path its sender moved over at `speeds`, m/s:
/// the closing share ([`CLOSING_SHARE`] as shipped) times the fastest the sender moved, the
/// ground's carry under a walk included, or the closing floor ([`CLOSING_FLOOR`] as shipped) when
/// it stood throughout. A walk on a platform that starts or turns round falls behind its path
/// until a whole run shows the new carry, and closes that at the carry's pace, not the walk's.
fn closing_cap(speeds: &SenderSpeeds, shaping: &Shaping) -> f64 {
    shaping.catch_up(speeds.top, shaping.closing_share)
}

/// The fastest the avatar is drawn across the ground on a path its sender moved over at `speeds`,
/// m/s: 1.7 times the sender's speed across the ground, path and a correction closing on top of it
/// together: a backlog played faster than that reads as another motion rather than the sender's
/// own; [`CLOSING_FLOOR`] when it stood throughout. A point's speed is its sent velocity across
/// the ground, or without one, or at a [`carried`] point, the chord [`sender_speed`] reads, and no
/// less than the ground's carry while the sender walks on it ([`carried_walk_speed`]). Where a
/// velocity was sent and no carry shows, a gap's chord is not taken: it reads the server's receive
/// stamps, which carry the jitter of the sender's uplink, so a queue that fills and drains packs
/// states 100 ms apart into a few milliseconds and stretches the gaps around them.
fn drawn_cap(speeds: &SenderSpeeds, shaping: &Shaping) -> f64 {
    shaping.catch_up(speeds.across, 1.0 + shaping.closing_share)
}

/// How fast a sender that walks on moving ground went across it at point `i`, m/s: the chord's
/// speed across the ground over the shortest run of the regular stream (no pause, no snap) ending
/// at `i` that spans [`CARRY_SPAN_SECS`], when each of its pairs, two at least and none shorter
/// than [`CARRY_PAIR_MIN_SECS`], went further the same way than its sent velocities carry it,
/// together by more than a hole's mismatch ([`HOLE_MISMATCH`] plus [`HOLE_MISMATCH_SHARE`] of the
/// sent travel); zero otherwise. A player on a moving platform sends the velocity of its own walk
/// and the position the platform carries it to ([`carried`] reads one that stands). A jump the
/// path cannot draw moves one pair, and a state the uplink held up moves one pair further and the
/// next one less, so neither reads as a carry. Nor does a sender whose velocity is how the body
/// moves ([`Point::full_velocity`]).
fn carried_walk_speed(points: &[Point], i: usize) -> f32 {
    let end = &points[i];
    if end.full_velocity {
        return 0.0;
    }
    let mut j = i;
    while end.s - points[j].s < CARRY_SPAN_SECS {
        let regular = j > 0
            && points[j].continuous
            && !points[j].snap
            && points[j].s - points[j - 1].s >= CARRY_PAIR_MIN_SECS
            && points[j].velocity.is_some()
            && points[j - 1].velocity.is_some();
        if !regular {
            return 0.0;
        }
        j -= 1;
    }
    if i - j < 2 {
        return 0.0;
    }
    // Each pair across the ground: its chord past its sent velocities' trapezoid, the trapezoid and
    // its length in seconds.
    let pairs = || {
        points[j..=i].windows(2).map(|w| {
            let (a, b) = (&w[0], &w[1]);
            let sent = horizontal(a.velocity.unwrap_or_default() + b.velocity.unwrap_or_default())
                * (0.5 * (b.s - a.s) as f32);
            (horizontal(b.position - a.position) - sent, sent, b.s - a.s)
        })
    };
    let (excess, sent) = pairs().fold((Vec3::ZERO, Vec3::ZERO), |(excess, sent), pair| {
        (excess + pair.0, sent + pair.1)
    });
    let course = excess.normalize_or_zero();
    // The carry every pair shares, m/s.
    let shared = pairs()
        .map(|(excess, _, span)| excess.dot(course) / span as f32)
        .fold(f32::INFINITY, f32::min);
    let span = (end.s - points[j].s) as f32;
    if shared * span > HOLE_MISMATCH + HOLE_MISMATCH_SHARE * sent.length() {
        horizontal(end.position - points[j].position).length() / span
    } else {
        0.0
    }
}

/// How fast a drawn avatar turns to its course and back, rad/s: the fastest the sender turned
/// between two samples of its regular stream over `points`, within [`COURSE_TURN_MIN`] and
/// [`COURSE_TURN_MAX`].
fn course_turn_rate(points: &[Point]) -> f64 {
    points
        .windows(2)
        .filter(|pair| pair[1].continuous && !pair[1].snap && pair[1].s > pair[0].s)
        .map(|pair| {
            f64::from(wrap_angle(pair[1].yaw - pair[0].yaw)).abs() / (pair[1].s - pair[0].s)
        })
        .fold(COURSE_TURN_MIN, f64::max)
        .min(COURSE_TURN_MAX)
}

/// How fast the sender moved at point `i` of `points` by its packets, m/s: the larger of its sent
/// velocity and, at the end of a gap (a pair longer than the regular stream's interval: samples
/// lost, or a pause), the gap's chord over its length: the sender covered that ground in that
/// time, so running it over no faster than that keeps it its own pace. Without a velocity, or at a
/// [`carried`] point, a regular pair's chord stands for it. A regular pair that is a snap moves
/// nobody, nor does a teleport.
pub(super) fn sender_speed(points: &[Point], i: usize) -> f32 {
    let p = &points[i];
    let sent = p.velocity.map_or(0.0, Vec3::length);
    let chord = match i.checked_sub(1) {
        Some(j)
            if !p.teleport
                && p.s > points[j].s
                && (!p.continuous || ((p.velocity.is_none() || carried(points, i)) && !p.snap)) =>
        {
            (p.position - points[j].position).length() / (p.s - points[j].s) as f32
        }
        _ => 0.0,
    };
    sent.max(chord)
}

/// The pairs `(a, b)` the playhead passed moving from `from` to `to` whose end `b` is a snap but
/// no teleport: the path held `a` and jumps to `b`. Passed backwards, `(b, a)`.
fn jumps_crossed(
    points: &[Point],
    from: f64,
    to: f64,
) -> impl Iterator<Item = (Point, Point)> + '_ {
    let (low, high) = if from <= to { (from, to) } else { (to, from) };
    points.windows(2).filter_map(move |pair| {
        let (a, b) = (pair[0], pair[1]);
        (b.snap && !b.teleport && b.s > low && b.s <= high).then_some(if from <= to {
            (a, b)
        } else {
            (b, a)
        })
    })
}

/// Whether the playhead passed a teleport moving from `from` to `to`, in either direction. The
/// first point is passed by no one: the path holds it before it, so the pose stands there already
/// (an avatar placed by a teleport that arrived before any state after it).
fn crosses_teleport(points: &[Point], from: f64, to: f64) -> bool {
    let (low, high) = if from <= to { (from, to) } else { (to, from) };
    points
        .iter()
        .skip(1)
        .any(|p| p.teleport && p.s > low && p.s <= high)
}

/// Whether `points` draws a teleport at `t` that `old` did not: one at or before `t`, or the first
/// point, which the path holds before it, that arrived after the playhead passed it or found the
/// pose elsewhere.
fn teleport_arrived_behind(old: &[Point], points: &[Point], t: f64) -> bool {
    let drawn = |path: &[Point], i: usize| i == 0 || path[i].s <= t;
    (0..points.len()).any(|i| {
        let p = &points[i];
        p.teleport
            && drawn(points, i)
            && !(0..old.len()).any(|j| old[j].teleport && old[j].s == p.s && drawn(old, j))
    })
}

/// `angle` brought into `[−π, π)`, radians.
fn wrap_angle_f64(angle: f64) -> f64 {
    (angle + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use super::*;
    use crate::remote_timeline::{
        buffer::{
            tests::{moving, quantize, sample, HALF_STEP},
            Inserted,
        },
        delay::Tier,
        state::Announced,
        Pose, SampleKind,
    };

    const GRAVITY: f32 = -20.0;

    /// A camera that sees everything.
    fn in_view(_: Vec3) -> bool {
        true
    }
    const JUMP_SPEED: f32 = 8.9;
    /// The edge modes that draw curves; [`EdgeMode::Straight`] draws none.
    const MODES: [EdgeMode; 2] = [EdgeMode::SharedTangent, EdgeMode::OneSidedHermite];

    /// Position and velocity `t` seconds into a free flight from `p0` at `v0`.
    fn ballistic(t: f64, p0: Vec3, v0: Vec3) -> (Vec3, Vec3) {
        let t = t as f32;
        let gravity = Vec3::new(0.0, GRAVITY, 0.0);
        (p0 + v0 * t + 0.5 * gravity * t * t, v0 + gravity * t)
    }

    fn airborne(position: Vec3, velocity: Vec3, jump_count: u32) -> Pose {
        Pose {
            jump_count,
            ..moving(position, velocity, false)
        }
    }

    fn buffer_of(samples: impl IntoIterator<Item = (f64, Pose)>) -> SampleBuffer {
        let mut buffer = SampleBuffer::new(Tier::Near);
        for (s, pose) in samples {
            buffer.insert(sample(s, SampleKind::Delta, pose));
        }
        buffer
    }

    fn pose_at(buffer: &SampleBuffer, t: f64, edge: EdgeMode) -> CurvePose {
        evaluate(buffer.points(), t, edge, None, EXTRAPOLATE_REACH_SECS).unwrap()
    }

    /// Times from `from` to `to` in 1 ms steps.
    fn millis(from: f64, to: f64) -> impl Iterator<Item = f64> {
        let steps = ((to - from) * 1000.0).round() as usize;
        (0..=steps).map(move |k| from + k as f64 * 0.001)
    }

    #[test]
    fn the_two_piece_mode_draws_each_pair_from_its_own_two_states() {
        let run = Vec3::X * 6.0;
        let pair = |end: Pose| buffer_of([(0.0, moving(Vec3::ZERO, run, true)), (0.1, end)]);
        let fit = |buffer: &SampleBuffer| fitted(&buffer.points()[0], &buffer.points()[1]);

        // a steady run: its velocities give its travel
        let steady = pair(moving(run * 0.1, run, true));
        assert_eq!(fit(&steady), Fitted::Smooth);

        // a stop 30 ms into the pair: the run up to there, then standing
        let stopped = pair(moving(run * 0.03, Vec3::ZERO, true));
        let Fitted::Stepped { share } = fit(&stopped) else {
            panic!("{:?}", fit(&stopped));
        };
        assert!((share - 0.3).abs() < 0.01, "{share}");
        let at = |t| pose_at(&stopped, t, EdgeMode::TwoPiece).position;
        assert!((at(0.015) - run * 0.015).length() < 1e-3, "{}", at(0.015));
        assert!((at(0.06) - run * 0.03).length() < 1e-3, "{}", at(0.06));

        // moved further than either velocity carries it: no step explains it
        let carried = pair(moving(run * 0.2, run, true));
        assert_eq!(fit(&carried), Fitted::Line);
        let midway = pose_at(&carried, 0.05, EdgeMode::TwoPiece).position;
        assert!((midway - run * 0.1).length() < 1e-3, "{midway}");
    }

    #[test]
    fn a_jump_arc_between_airborne_samples_is_exact() {
        let launch = Vec3::new(3.0, JUMP_SPEED, -1.0);
        for edge in MODES {
            for quantized in [false, true] {
                let mut buffer = SampleBuffer::new(Tier::Near);
                for k in 1..=8 {
                    let s = 0.1 * k as f64;
                    let (position, velocity) = ballistic(s, Vec3::ZERO, launch);
                    let (kind, pose) = if quantized && k > 1 {
                        let pose = Pose {
                            half_step: HALF_STEP,
                            ..airborne(quantize(position), velocity, 1)
                        };
                        (SampleKind::Delta, pose)
                    } else {
                        (SampleKind::Full, airborne(position, velocity, 1))
                    };
                    buffer.insert(sample(s, kind, pose));
                }
                let worst = millis(0.1, 0.8)
                    .map(|t| {
                        let truth = ballistic(t, Vec3::ZERO, launch).0;
                        (pose_at(&buffer, t, edge).position - truth).length()
                    })
                    .fold(0.0f32, f32::max);
                assert!(worst <= 1e-3, "{edge:?} quantized {quantized}: {worst} m");
            }
        }
    }

    /// The lowest height of the path over `[from, to]`.
    fn lowest(buffer: &SampleBuffer, from: f64, to: f64, edge: EdgeMode) -> f32 {
        millis(from, to)
            .map(|t| pose_at(buffer, t, edge).position.y)
            .fold(f32::MAX, f32::min)
    }

    /// The lowest height over `[from, to]` of the cubics with the sent velocities as their slopes,
    /// edges included: the control the edge modes are measured against.
    fn lowest_through_velocities(buffer: &SampleBuffer, from: f64, to: f64) -> f32 {
        let points = buffer.points();
        millis(from, to)
            .map(|t| {
                let i = points
                    .partition_point(|p| p.s <= t)
                    .clamp(1, points.len() - 1)
                    - 1;
                let (a, b) = (&points[i], &points[i + 1]);
                let span = b.s - a.s;
                let slope = |p: &Point| f64::from(p.velocity.unwrap().y) * span;
                let chord = f64::from(b.position.y - a.position.y);
                let u = ((t - a.s) / span).clamp(0.0, 1.0);
                a.position.y + hermite(chord, slope(a), slope(b), u).0 as f32
            })
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn a_take_off_does_not_dip_under_the_ground() {
        let run = Vec3::new(4.0, 0.0, 0.0);
        // The take-off sample sent in the frame of the jump, and one frame after it.
        for late in [0.0, 1.0 / 60.0] {
            let take_off = Vec3::new(0.4 - 4.0 * late as f32, 0.0, 0.0);
            let launch = run + Vec3::Y * JUMP_SPEED;
            let mut samples = vec![(0.0, moving(Vec3::ZERO, run, true))];
            for k in 1..=3 {
                let s = 0.1 * k as f64;
                let (position, velocity) = ballistic(s - 0.1 + late, take_off, launch);
                samples.push((s, airborne(position, velocity, 1)));
            }
            let buffer = buffer_of(samples);
            for edge in MODES {
                let lowest = lowest(&buffer, 0.0, 0.3, edge);
                assert!(lowest >= -1e-3, "{edge:?} late {late}: {lowest} m");
            }
            if late == 0.0 {
                // Through the sent velocities alone the same take-off goes 13 cm under.
                let plain = lowest_through_velocities(&buffer, 0.0, 0.3);
                assert!(plain < -0.12, "{plain}");
            }
        }
    }

    #[test]
    fn a_landing_does_not_sink_under_the_ground() {
        // Five centimetres up, falling at 9 m/s: it lands early in the pair.
        let fall = Vec3::new(4.0, -9.0, 0.0);
        let samples = [
            (0.0, airborne(Vec3::new(0.0, 0.05, 0.0), fall, 1)),
            (0.1, moving(Vec3::new(0.4, 0.0, 0.0), Vec3::X * 4.0, true)),
            (0.2, moving(Vec3::new(0.8, 0.0, 0.0), Vec3::X * 4.0, true)),
        ];
        let buffer = buffer_of(samples);
        for edge in MODES {
            let lowest = lowest(&buffer, 0.0, 0.2, edge);
            assert!(lowest >= -1e-3, "{edge:?}: {lowest} m");
        }
        // Through the sent velocities alone it sinks 10 cm under.
        let plain = lowest_through_velocities(&buffer, 0.0, 0.2);
        assert!(plain < -0.09, "{plain}");
    }

    #[test]
    fn a_stop_does_not_overshoot_and_come_back() {
        // Running at 6 m/s into a wall a quarter of the way into the pair.
        let stop = Vec3::new(6.0 * 0.025, 0.0, 0.0);
        let samples = [
            (0.0, moving(Vec3::ZERO, Vec3::X * 6.0, true)),
            (0.1, moving(stop, Vec3::ZERO, true)),
            (0.2, moving(stop, Vec3::ZERO, true)),
        ];
        let buffer = buffer_of(samples);
        for edge in MODES {
            let furthest = millis(0.0, 0.2)
                .map(|t| pose_at(&buffer, t, edge).position.x)
                .fold(f32::MIN, f32::max);
            assert!(furthest <= stop.x + 1e-6, "{edge:?}: {furthest} m");
        }
    }

    /// How much the drawn velocity steps at server time `s`, m/s.
    fn velocity_step(buffer: &SampleBuffer, s: f64) -> f32 {
        let before = pose_at(buffer, s - 1e-6, EdgeMode::default()).velocity;
        let at = pose_at(buffer, s, EdgeMode::default()).velocity;
        (at - before).length()
    }

    #[test]
    fn a_turn_round_keeps_the_velocity_continuous_at_every_point() {
        // Running at 6 m/s along x, turned round between two samples 10 cm apart.
        let run = Vec3::X * 6.0;
        let buffer = buffer_of([
            (0.0, moving(Vec3::ZERO, run, true)),
            (0.1, moving(Vec3::X * 0.6, run, true)),
            (0.2, moving(Vec3::X * 0.7, -run, true)),
            (0.3, moving(Vec3::X * 0.1, -run, true)),
            (0.4, moving(Vec3::X * -0.5, -run, true)),
        ]);
        for s in [0.1, 0.2, 0.3] {
            let step = velocity_step(&buffer, s);
            assert!(step <= 0.01, "at {s}: {step} m/s");
        }
    }

    #[test]
    fn a_stop_comes_to_rest_on_its_point_without_passing_it() {
        // A walk at 2.5 m/s, under an edge's change, and a run at 6 m/s, each stopped early in
        // the pair: the sent speed is four and five times the stop's chord.
        for (speed, stop) in [(2.5f32, 0.3f32), (6.0, 0.75)] {
            let moving_at = |x: f32| moving(Vec3::X * x, Vec3::X * speed, true);
            let at_rest = moving(Vec3::X * stop, Vec3::ZERO, true);
            let buffer = buffer_of([
                (0.0, moving_at(0.0)),
                (0.1, moving_at(0.1 * speed)),
                (0.2, at_rest),
                (0.3, at_rest),
            ]);
            let furthest = millis(0.0, 0.3)
                .map(|t| pose_at(&buffer, t, EdgeMode::default()).position.x)
                .fold(f32::MIN, f32::max);
            assert!(
                furthest <= stop + 1e-6,
                "{speed} m/s: {furthest} m past {stop}"
            );
            // The last frame at 60 Hz before the point.
            let last = pose_at(&buffer, 0.2 - 1.0 / 60.0, EdgeMode::default());
            let arriving = last.velocity.length();
            assert!(
                arriving <= REST_SPEED,
                "{speed} m/s: arrives at {arriving} m/s"
            );
            let step = velocity_step(&buffer, 0.1);
            assert!(step <= 0.01, "{speed} m/s: {step} m/s step into the stop");
        }
    }

    #[test]
    fn a_stop_draws_the_same_speeds_along_an_axis_and_across_one() {
        // A jog at 4 m/s stopped 10 cm into a pair: an edge along x, and per axis under one
        // across the diagonal.
        let speeds = |direction: Vec3| {
            let buffer = buffer_of([
                (0.0, moving(Vec3::ZERO, direction * 4.0, true)),
                (0.1, moving(direction * 0.4, direction * 4.0, true)),
                (0.2, moving(direction * 0.5, Vec3::ZERO, true)),
                (0.3, moving(direction * 0.5, Vec3::ZERO, true)),
            ]);
            millis(0.0, 0.3)
                .map(|t| pose_at(&buffer, t, EdgeMode::default()).velocity.length())
                .collect::<Vec<_>>()
        };
        let along = speeds(Vec3::X);
        let across = speeds(Vec3::new(1.0, 0.0, 1.0).normalize());
        let worst = along
            .iter()
            .zip(&across)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(worst <= 1e-3, "{worst} m/s apart");
    }

    #[test]
    fn a_hole_the_velocities_do_not_explain_is_crossed_without_a_loop() {
        // The stop and the restart were lost: five seconds, 4 m/s at both ends, 2 m apart.
        let end = Vec3::new(2.0, 0.0, 0.0);
        let samples = [
            (0.0, moving(Vec3::ZERO, Vec3::X * 4.0, true)),
            (5.0, moving(end, Vec3::X * 4.0, true)),
        ];
        let buffer = buffer_of(samples);
        for edge in MODES {
            let mut previous = 0.0f32;
            for t in millis(0.0, 5.0) {
                let x = pose_at(&buffer, t, edge).position.x;
                assert!(
                    x >= previous - 1e-6 && x <= end.x + 1e-6,
                    "{edge:?} t {t}: {x}"
                );
                previous = x;
            }
        }
    }

    #[test]
    fn a_hole_the_velocities_explain_stays_exact() {
        // 400 ms lost from a steady walk and from a jump arc: the trapezoid of the velocities
        // lands on the far sample, so the cubic through them is the true path.
        let walk = Vec3::new(3.0, 0.0, -1.0);
        let launch = Vec3::new(3.0, JUMP_SPEED, -1.0);
        let truths: [(Box<dyn Fn(f64) -> (Vec3, Vec3)>, bool); 2] = [
            (Box::new(move |t| (walk * t as f32, walk)), true),
            (Box::new(move |t| ballistic(t, Vec3::ZERO, launch)), false),
        ];
        for (truth, grounded) in truths {
            let samples = [0.0, 0.4].map(|s| {
                let (position, velocity) = truth(s);
                let pose = Pose {
                    jump_count: u32::from(!grounded),
                    ..moving(position, velocity, grounded)
                };
                (s, pose)
            });
            let buffer = buffer_of(samples);
            for edge in MODES {
                let worst = millis(0.0, 0.4)
                    .map(|t| (pose_at(&buffer, t, edge).position - truth(t).0).length())
                    .fold(0.0f32, f32::max);
                assert!(worst <= 1e-4, "{edge:?} grounded {grounded}: {worst} m");
            }
        }
    }

    /// A double jump just past the apex of the first: the apex lies inside the edge segment.
    fn double_jump() -> (SampleBuffer, f32) {
        let launch = Vec3::new(2.0, JUMP_SPEED, 0.0);
        let second_at = 0.48;
        let (second, _) = ballistic(second_at, Vec3::ZERO, launch);
        let mut samples = Vec::new();
        for s in [0.3, 0.4] {
            let (position, velocity) = ballistic(s, Vec3::ZERO, launch);
            samples.push((s, airborne(position, velocity, 1)));
        }
        samples.push((second_at, airborne(second, launch, 2)));
        let (position, velocity) = ballistic(0.1, second, launch);
        samples.push((second_at + 0.1, airborne(position, velocity, 2)));
        let apex = JUMP_SPEED * JUMP_SPEED / (2.0 * -GRAVITY);
        (buffer_of(samples), apex)
    }

    #[test]
    fn straight_segments_cut_the_apex_that_the_curves_keep() {
        let (buffer, apex) = double_jump();
        let peak = |edge| {
            millis(0.4, 0.48)
                .map(|t| pose_at(&buffer, t, edge).position.y)
                .fold(f32::MIN, f32::max)
        };
        for edge in [EdgeMode::SharedTangent, EdgeMode::OneSidedHermite] {
            let one_sided = peak(edge);
            assert!(
                (one_sided - apex).abs() <= 1e-3,
                "{edge:?}: {one_sided} vs {apex}"
            );
        }
        let straight = peak(EdgeMode::Straight);
        assert!(
            apex - straight >= 0.01,
            "straight peaks at {straight}, apex {apex}"
        );
    }

    #[test]
    fn extrapolation_stops_after_200_ms_of_travel() {
        let velocity = Vec3::new(4.0, 1.0, 3.0);
        let samples = (0..3).map(|k| {
            (
                0.1 * k as f64,
                airborne(velocity * 0.1 * k as f32, velocity, 1),
            )
        });
        let buffer = buffer_of(samples);
        let last = buffer.points().last().unwrap().position;
        let limit = velocity.length() * 0.2;
        for t in millis(0.2, 3.0) {
            let pose = pose_at(&buffer, t, EdgeMode::default());
            assert!(pose.extrapolating);
            assert!((pose.position - last).length() <= limit + 1e-4, "t {t}");
        }
        let settled = pose_at(&buffer, 1.2, EdgeMode::default());
        assert!((settled.position - last).length() >= 0.99 * limit);
        assert!(settled.velocity.length() < 0.01 * velocity.length());

        // A grounded avatar does not extrapolate off its floor.
        let walking = Vec3::new(2.0, 0.5, 0.0);
        let buffer = buffer_of([(0.0, moving(Vec3::ZERO, walking, true))]);
        assert_eq!(pose_at(&buffer, 0.5, EdgeMode::default()).position.y, 0.0);

        // Unless its velocity is how the body moves: on a lift it rides on past its newest state.
        let riding = Pose {
            full_velocity: true,
            ..moving(Vec3::ZERO, Vec3::Y * 5.0, true)
        };
        let buffer = buffer_of([(0.0, riding)]);
        let height = pose_at(&buffer, 0.05, EdgeMode::default()).position.y;
        assert!((height - 0.25).abs() < 1e-4, "{height} m");
    }

    #[test]
    fn a_late_landing_does_not_extrapolate_under_the_ground() {
        // A jump from a floor at 2 m whose landing is late: the last sample is 0.7 m up, falling
        // at 7 m/s, and 200 ms of travel would take it 0.7 m under.
        let floor = Vec3::new(0.0, 2.0, 0.0);
        let launch = Vec3::new(4.0, JUMP_SPEED, 0.0);
        let mut samples = vec![(0.0, moving(floor, Vec3::X * 4.0, true))];
        for k in 1..=8 {
            let s = 0.1 * k as f64;
            let (position, velocity) = ballistic(s, floor, launch);
            samples.push((s, airborne(position, velocity, 1)));
        }
        let buffer = buffer_of(samples);
        let lowest = lowest(&buffer, 0.8, 3.0, EdgeMode::default());
        assert!(lowest >= floor.y - 1e-6, "{lowest} m");
        assert!(
            lowest <= floor.y + 1e-3,
            "it still falls to the floor: {lowest} m"
        );

        // Off a ledge, already below where it stood: the fall goes on.
        let samples = [
            (0.0, moving(floor, Vec3::X * 4.0, true)),
            (
                0.1,
                airborne(
                    floor + Vec3::new(0.4, -0.1, 0.0),
                    Vec3::new(4.0, -2.0, 0.0),
                    0,
                ),
            ),
        ];
        let buffer = buffer_of(samples);
        assert!(pose_at(&buffer, 0.3, EdgeMode::default()).position.y < floor.y - 0.4);
    }

    /// Seconds of travel at the newest velocity `ahead` seconds past it with no acceleration
    /// carried on: 100 ms, then the fade.
    fn first_order_travel(ahead: f64) -> f32 {
        let fading = (ahead - 0.1).max(0.0);
        (ahead.min(0.1) + 0.1 * (1.0 - (-fading / 0.1).exp())) as f32
    }

    /// A jog braking at 20 m/s² from 6 m/s, `x = 6t − 10t²`, sampled at 0, 0.1 and 0.2 s.
    fn braking_jog() -> SampleBuffer {
        buffer_of((0..3).map(|k| {
            let s = 0.1 * k as f64;
            let t = s as f32;
            let position = Vec3::X * (6.0 * t - 10.0 * t * t);
            (s, moving(position, Vec3::X * (6.0 - 20.0 * t), true))
        }))
    }

    #[test]
    fn a_braking_jog_whose_stop_is_lost_halts_at_the_stop() {
        // The sample at 0.3 s, standing 0.9 m on, is lost: the last one is 2 m/s at 0.8 m.
        let buffer = braking_jog();
        let stop = 0.9;
        let furthest = millis(0.2, 3.0)
            .map(|t| pose_at(&buffer, t, EdgeMode::default()).position.x)
            .fold(f32::MIN, f32::max);
        assert!(furthest <= stop + 0.02, "{furthest} m, stop at {stop} m");
        let settled = pose_at(&buffer, 0.4, EdgeMode::default());
        assert!(
            (settled.position.x - stop).abs() <= 0.02 && settled.velocity.length() < 1e-6,
            "{settled:?}"
        );
    }

    #[test]
    fn a_reversal_right_after_the_newest_sample_is_no_further_off_than_without_braking() {
        // The braking jog turns back at 20 m/s² once the samples stop, and a steady jog turns
        // back at once.
        let braking = (
            braking_jog(),
            Box::new(|t: f64| {
                let t = t as f32;
                Vec3::X * (6.0 * t - 10.0 * t * t)
            }) as Box<dyn Fn(f64) -> Vec3>,
        );
        let steady = (
            buffer_of((0..3).map(|k| {
                let s = 0.1 * k as f64;
                (s, moving(Vec3::X * 6.0 * s as f32, Vec3::X * 6.0, true))
            })),
            Box::new(|t: f64| Vec3::X * 6.0 * (0.4 - t as f32)) as Box<dyn Fn(f64) -> Vec3>,
        );
        for (name, (buffer, truth)) in [("braking", braking), ("steady", steady)] {
            let last = *buffer.points().last().unwrap();
            let sent = last.velocity.unwrap();
            for t in millis(0.2, 1.0) {
                let without = last.position + sent * first_order_travel(t - 0.2);
                let error = (pose_at(&buffer, t, EdgeMode::default()).position - truth(t)).length();
                let before = (without - truth(t)).length();
                assert!(
                    error <= before + 1e-4,
                    "{name} t {t}: {error} m vs {before} m"
                );
            }
        }
    }

    const LAUNCH: Vec3 = Vec3::new(4.0, JUMP_SPEED, 0.0);

    /// A jump from the floor at 0 sampled every 100 ms up to `last`·0.1 s.
    fn jump(last: usize) -> SampleBuffer {
        let mut samples = vec![(0.0, moving(Vec3::ZERO, Vec3::X * LAUNCH.x, true))];
        for k in 1..=last {
            let s = 0.1 * k as f64;
            let (position, velocity) = ballistic(s, Vec3::ZERO, LAUNCH);
            samples.push((s, airborne(position, velocity, 1)));
        }
        buffer_of(samples)
    }

    /// Height at `t` with no acceleration carried on past the newest point: its vertical
    /// velocity for 100 ms, then the fade, not under `floor`.
    fn first_order_height(buffer: &SampleBuffer, t: f64, floor: f32) -> f32 {
        let last = buffer.points().last().unwrap();
        let rise = last.velocity.unwrap().y * first_order_travel(t - last.s);
        (last.position.y + rise).max(floor)
    }

    #[test]
    fn a_stalled_rise_slows_to_its_apex_and_holds_it() {
        // The jump's rise stalled after the sample at 0.3 s, rising at 2.9 m/s, 145 ms under its
        // apex.
        let buffer = jump(3);
        let apex = JUMP_SPEED * JUMP_SPEED / (2.0 * -GRAVITY);
        let truth = |t: f64| ballistic(t, Vec3::ZERO, LAUNCH).0.y;
        let mut previous = f32::MIN;
        for t in millis(0.3, 1.5) {
            let y = pose_at(&buffer, t, EdgeMode::default()).position.y;
            assert!(y <= apex + 1e-4, "t {t}: {y} m over the apex at {apex} m");
            assert!(y >= previous, "t {t}: sinks from {previous} m to {y} m");
            assert!(y <= first_order_height(&buffer, t, 0.0) + 1e-5, "t {t}");
            if t <= 0.4 {
                assert!((y - truth(t)).abs() <= 1e-3, "t {t}: {y} m vs {}", truth(t));
            }
            previous = y;
        }

        // Early in a slower rise, 8 then 7 m/s up, 3.2 m under its apex: the fade still holds it
        // under the velocity alone.
        let buffer = buffer_of([
            (0.0, airborne(Vec3::ZERO, Vec3::Y * 8.0, 1)),
            (0.1, airborne(Vec3::Y * 0.75, Vec3::Y * 7.0, 1)),
        ]);
        let mut previous = f32::MIN;
        for t in millis(0.1, 1.5) {
            let y = pose_at(&buffer, t, EdgeMode::default()).position.y;
            assert!(
                y <= first_order_height(&buffer, t, 0.0) + 1e-5,
                "t {t}: {y} m"
            );
            assert!(y >= previous, "t {t}: sinks from {previous} m to {y} m");
            previous = y;
        }
    }

    #[test]
    fn a_double_jump_at_the_apex_of_a_stalled_rise_is_not_drawn_under_the_newest_sample() {
        // The rise of `a_stalled_rise_slows_to_its_apex_and_holds_it`, whose player jumps again
        // at the apex.
        let buffer = jump(3);
        let last = *buffer.points().last().unwrap();
        let at_apex = 0.3 + f64::from(last.velocity.unwrap().y / -GRAVITY);
        let (apex, _) = ballistic(at_apex, Vec3::ZERO, LAUNCH);
        let truth = |t: f64| {
            if t < at_apex {
                ballistic(t, Vec3::ZERO, LAUNCH).0.y
            } else {
                ballistic(t - at_apex, apex, LAUNCH).0.y
            }
        };
        for t in millis(0.3, 1.0) {
            let y = pose_at(&buffer, t, EdgeMode::default()).position.y;
            let without = first_order_height(&buffer, t, 0.0);
            // Between the newest sample and the velocity alone, so no further off the new jump
            // than the hold at the apex.
            assert!(last.position.y <= y && y <= without + 1e-5, "t {t}: {y} m");
            if t <= at_apex {
                assert!((y - truth(t)).abs() <= 0.01, "t {t}: {y} m vs {}", truth(t));
            }
        }
    }

    #[test]
    fn a_sample_held_up_on_its_way_does_not_inflate_the_pair_s_acceleration() {
        // The braking jog, its positions on the position grid, whose middle sample reaches the
        // server 50 ms late, halving the newest pair's server gap. The buffer resolves the
        // positions along that gap within half a grid step, so the chord restores only part of
        // it: the jog halts within half a grid step of its stop, 10 cm on, not 5 cm short.
        let buffer = buffer_of((0..3).map(|k| {
            let s = 0.1 * k as f64;
            let t = s as f32;
            let position = quantize(Vec3::X * (6.0 * t - 10.0 * t * t));
            let stamp = if k == 1 { s + 0.05 } else { s };
            let pose = Pose {
                half_step: HALF_STEP,
                ..moving(position, Vec3::X * (6.0 - 20.0 * t), true)
            };
            (stamp, pose)
        }));
        let last = buffer.points().last().unwrap().position.x;
        let halt = pose_at(&buffer, 0.6, EdgeMode::default()).position.x - last;
        assert!(
            (0.1 - HALF_STEP.x..=0.1).contains(&halt),
            "{halt} m on, the stop 0.1 m on"
        );
    }

    #[test]
    fn a_turn_or_a_rounding_is_not_carried_on_as_braking() {
        // Losing 1.1 m/s while swinging 31° round, and losing 0.4 m/s straight back, a sent
        // speed's rounding: the velocity alone, then the fade.
        for (name, previous, current) in [
            ("turn", Vec3::new(4.0, 0.0, 0.0), Vec3::new(2.5, 0.0, 1.5)),
            (
                "rounding",
                Vec3::new(6.0, 0.0, 0.0),
                Vec3::new(5.6, 0.0, 0.0),
            ),
        ] {
            let end = (previous + current) * 0.05;
            let buffer = buffer_of([
                (0.0, moving(Vec3::ZERO, previous, true)),
                (0.1, moving(end, current, true)),
            ]);
            for t in millis(0.1, 1.0) {
                let position = pose_at(&buffer, t, EdgeMode::default()).position;
                let without = end + current * first_order_travel(t - 0.1);
                assert!(
                    (position - without).length() <= 1e-5,
                    "{name} t {t}: {position} vs {without}"
                );
            }
        }
    }

    /// The newest pair of a velocity `previous` then `current` 100 ms apart, on the ground or
    /// in the air, its chord under a constant acceleration.
    fn pair(previous: Vec3, current: Vec3, grounded: bool) -> SampleBuffer {
        let pose = |position, velocity| {
            if grounded {
                moving(position, velocity, true)
            } else {
                airborne(position, velocity, 1)
            }
        };
        buffer_of([
            (0.0, pose(Vec3::ZERO, previous)),
            (0.1, pose((previous + current) * 0.05, current)),
        ])
    }

    #[test]
    fn a_hard_brake_or_a_sharply_slowing_rise_halts_at_its_stop() {
        // A run braking at 90 m/s², 12 then 3 m/s, whose stop 5 cm on is lost, and a jump whose
        // rise slows at 60 m/s², 9 then 3 m/s up, stalled 7.5 cm under its apex: neither goes on
        // at the sent speed for 0.2 s.
        for (name, previous, current, grounded, stop) in [
            ("run", Vec3::X * 12.0, Vec3::X * 3.0, true, 0.05),
            ("rise", Vec3::Y * 9.0, Vec3::Y * 3.0, false, 0.075),
        ] {
            let buffer = pair(previous, current, grounded);
            let last = buffer.points().last().unwrap().position;
            let course = current.normalize();
            for t in millis(0.1, 1.0) {
                let on = (pose_at(&buffer, t, EdgeMode::default()).position - last).dot(course);
                assert!(
                    on <= stop + 1e-4,
                    "{name} t {t}: {on} m on, stop {stop} m on"
                );
            }
            let settled = (pose_at(&buffer, 0.5, EdgeMode::default()).position - last).dot(course);
            assert!((settled - stop).abs() <= 1e-4, "{name}: {settled} m on");
        }
    }

    #[test]
    fn a_speed_set_outright_goes_no_further_than_the_line_and_lags_it_by_at_most_v_0_2() {
        // A run set from 6 to 1 m/s and a rise set from 9 to 2 m/s up in 100 ms, each of which
        // then keeps its new speed: the pair reads as braking, so the body halts early instead,
        // between the newest point and the line, behind it by no more than the line's 0.2 s.
        for (name, previous, current, grounded) in [
            ("run", Vec3::X * 6.0, Vec3::X, true),
            ("rise", Vec3::Y * 9.0, Vec3::Y * 2.0, false),
        ] {
            let buffer = pair(previous, current, grounded);
            let last = buffer.points().last().unwrap().position;
            let course = current.normalize();
            for t in millis(0.1, 1.0) {
                let on = (pose_at(&buffer, t, EdgeMode::default()).position - last).dot(course);
                let line = current.length() * first_order_travel(t - 0.1);
                assert!(
                    (-1e-6..=line + 1e-5).contains(&on),
                    "{name} t {t}: {on} m vs {line} m"
                );
                assert!(line - on <= current.length() * 0.2 + 1e-5, "{name} t {t}");
            }
        }
    }

    #[test]
    fn a_pair_across_a_landing_a_jump_a_glide_a_pause_or_a_teleport_is_not_carried_on() {
        // Each newest pair travels its trapezoid and loses 3 m/s straight back, which a regular
        // pair carries on as braking. A pair across a pause that does not travel its trapezoid
        // drops its velocity instead (see the stop sent late below).
        let pose = |x: f32, velocity: Vec3, grounded: bool, jump_count: u32, announced| Pose {
            jump_count,
            announced,
            ..moving(Vec3::new(x, 1.0, 0.0), velocity, grounded)
        };
        let (falling, running, slow) = (Vec3::new(6.0, -3.0, 0.0), Vec3::X * 6.0, Vec3::X * 3.0);
        let (air, glide) = (Announced::Jump, Announced::Glide);
        let none = Announced::None;
        let delta = SampleKind::Delta;
        let cases = [
            ("landing", falling, false, air, true, 1, none, 0.1, delta),
            ("jump", falling, false, air, false, 2, air, 0.1, delta),
            (
                "glide opening",
                falling,
                false,
                air,
                false,
                1,
                glide,
                0.1,
                delta,
            ),
            (
                "glide closing",
                falling,
                false,
                glide,
                false,
                1,
                air,
                0.1,
                delta,
            ),
            ("pause", running, true, none, true, 0, none, 0.5, delta),
            (
                "teleport",
                running,
                true,
                none,
                true,
                0,
                none,
                0.1,
                SampleKind::Teleport,
            ),
        ];
        for (
            name,
            first,
            first_grounded,
            first_announced,
            grounded,
            jump_count,
            announced,
            s,
            kind,
        ) in cases
        {
            let mut buffer = SampleBuffer::new(Tier::Near);
            let travel = 0.5 * (first.x + slow.x) * s as f32;
            let first = pose(0.0, first, first_grounded, 1, first_announced);
            buffer.insert(sample(0.0, SampleKind::Delta, first));
            let newest = pose(travel, slow, grounded, jump_count, announced);
            buffer.insert(sample(s, kind, newest));
            let last = *buffer.points().last().unwrap();
            for t in millis(s, s + 1.0) {
                let x = pose_at(&buffer, t, EdgeMode::default()).position.x;
                let without = last.position.x + slow.x * first_order_travel(t - s);
                assert!(
                    (x - without).abs() <= 1e-5,
                    "{name} t {t}: {x} m vs {without} m"
                );
            }
        }
    }

    #[test]
    fn a_stop_sent_with_a_velocity_it_does_not_travel_is_not_carried_on() {
        // A run at 6.56 m/s along −z sampled at 0 and 0.1 s, then standing 0.9 m on from 0.2 s
        // with samples at 0.2 and 0.4 s that still carry the run's velocity, as a tier that leaves
        // the velocity out of its deltas sends them. The newest pair stands still while its
        // velocities ask for 1.31 m: the body stays where it stopped instead of running on for
        // v·0.2 s.
        let run = Vec3::Z * -6.56;
        let stop = Vec3::Z * -0.9;
        let buffer = buffer_of([
            (0.0, moving(Vec3::ZERO, run, true)),
            (0.1, moving(run * 0.1, run, true)),
            (0.2, moving(stop, run, true)),
            (0.4, moving(stop, run, true)),
        ]);
        for t in millis(0.4, 1.0) {
            let pose = pose_at(&buffer, t, EdgeMode::default());
            assert!(
                (pose.position - stop).length() < 0.01,
                "t {t}: {} m from the stop",
                (pose.position - stop).length()
            );
            assert_eq!(pose.velocity, Vec3::ZERO, "t {t}");
        }
    }

    #[test]
    fn a_stop_sent_late_with_a_velocity_it_does_not_travel_is_not_carried_on() {
        // A run at 7 m/s along −z sampled every 0.1 s, then the stop 0.3 s later, longer than the
        // tier's interval, 0.7 m on and with the run's velocity still on it. The pair spans a
        // pause and asks for 2.1 m: the body stays where it stopped instead of running on.
        let run = Vec3::Z * -7.0;
        let stop = run * 0.4;
        let buffer = buffer_of(
            (0..4)
                .map(|k| {
                    let s = 0.1 * k as f64;
                    (s, moving(run * s as f32, run, true))
                })
                .chain([(0.6, moving(stop, run, true))]),
        );
        assert!(!buffer.points().last().unwrap().continuous);
        for t in millis(0.6, 2.0) {
            let pose = pose_at(&buffer, t, EdgeMode::default());
            assert!(
                (pose.position - stop).length() <= 0.02,
                "t {t}: {} m from the stop",
                (pose.position - stop).length()
            );
        }
    }

    #[test]
    fn a_start_after_a_stop_sent_late_starts_from_the_stop() {
        // The stop sent late as above, then a start 0.3 m on after a pause of 1.2 to 1.7 s,
        // played 0.1 to 0.3 s behind: the body still stands at the stop instead of sliding along
        // a straight line across the pause.
        let run = Vec3::Z * -7.0;
        let stop = run * 0.4;
        for (pause, behind) in [(1.2, 0.1), (1.5, 0.2), (1.7, 0.3)] {
            let start = 0.6 + pause;
            let buffer = buffer_of(
                (0..4)
                    .map(|k| {
                        let s = 0.1 * k as f64;
                        (s, moving(run * s as f32, run, true))
                    })
                    .chain([
                        (0.6, moving(stop, run, true)),
                        (start, moving(stop + Vec3::Z * -0.3, run, true)),
                    ]),
            );
            for t in millis(0.6, start - behind) {
                let position = pose_at(&buffer, t, EdgeMode::default()).position;
                assert!(
                    (position - stop).length() <= 0.02,
                    "pause {pause} t {t}: {} m from the stop",
                    (position - stop).length()
                );
            }
        }
    }

    #[test]
    fn a_steady_run_across_lost_samples_is_carried_on() {
        // A run at 7 m/s along −z sampled every 0.1 s, then 0.4 s of lost samples: the pair spans
        // a pause, travels its trapezoid and goes on at the newest velocity, then the fade.
        let run = Vec3::Z * -7.0;
        let buffer =
            buffer_of([0.0, 0.1, 0.2, 0.6].map(|s| (s, moving(run * s as f32, run, true))));
        let last = *buffer.points().last().unwrap();
        assert!(!last.continuous);
        for t in millis(0.6, 1.6) {
            let position = pose_at(&buffer, t, EdgeMode::default()).position;
            let without = last.position + run * first_order_travel(t - 0.6);
            assert!(
                (position - without).length() <= 1e-5,
                "t {t}: {position} vs {without}"
            );
        }
    }

    #[test]
    fn a_steady_run_or_a_speed_set_outright_from_rest_is_carried_on() {
        // A steady run, and a start from a sample at rest whose 6 m/s is set at once and covers
        // 5 cm of the pair's 30 cm trapezoid: both go on at the newest velocity, then the fade.
        let run = Vec3::new(4.0, 0.0, -5.0);
        let steady = buffer_of((0..3).map(|k| {
            let s = 0.1 * k as f64;
            (s, moving(run * s as f32, run, true))
        }));
        let start = buffer_of([
            (0.0, moving(Vec3::ZERO, Vec3::ZERO, true)),
            (0.1, moving(Vec3::X * 0.05, Vec3::X * 6.0, true)),
        ]);
        for (name, buffer) in [("steady", steady), ("start", start)] {
            let last = *buffer.points().last().unwrap();
            let sent = last.velocity.unwrap();
            for t in millis(last.s, last.s + 1.0) {
                let position = pose_at(&buffer, t, EdgeMode::default()).position;
                let without = last.position + sent * first_order_travel(t - last.s);
                assert!(
                    (position - without).length() <= 1e-5,
                    "{name} t {t}: {position} vs {without}"
                );
            }
        }
    }

    #[test]
    fn a_fall_against_a_wall_keeps_falling_without_running_on() {
        // Falling with 3 m/s sent across the ground while a wall holds the body in place: the
        // pair goes nowhere across the ground. Past it the avatar stays at the wall and goes on
        // falling at the newest vertical speed.
        let buffer = buffer_of([
            (0.0, airborne(Vec3::Y * 3.0, Vec3::new(3.0, -2.0, 0.0), 1)),
            (0.2, airborne(Vec3::Y * 2.4, Vec3::new(3.0, -4.0, 0.0), 1)),
        ]);
        let last = *buffer.points().last().unwrap();
        let fall = Vec3::Y * last.velocity.unwrap().y;
        for t in millis(0.2, 1.0) {
            let position = pose_at(&buffer, t, EdgeMode::default()).position;
            let without = last.position + fall * first_order_travel(t - 0.2);
            assert!(
                (position - without).length() <= 1e-5,
                "t {t}: {position} vs {without}"
            );
        }
    }

    #[test]
    fn a_pair_across_an_apex_that_falls_faster_than_its_trapezoid_keeps_falling() {
        // 200 ms across the apex, 4.24 m/s up then 1.24 m/s down, rising 5 cm where a constant
        // acceleration would rise 30 cm, standing and jogging at 3 m/s: the fall and the jog go
        // on.
        for jog in [0.0, 3.0] {
            let buffer = buffer_of([
                (0.0, airborne(Vec3::Y * 0.745, Vec3::new(jog, 4.24, 0.0), 1)),
                (
                    0.2,
                    airborne(
                        Vec3::new(jog * 0.2, 0.795, 0.0),
                        Vec3::new(jog, -1.24, 0.0),
                        1,
                    ),
                ),
            ]);
            let last = *buffer.points().last().unwrap();
            for t in millis(0.2, 1.0) {
                let position = pose_at(&buffer, t, EdgeMode::default()).position;
                let without = last.position + last.velocity.unwrap() * first_order_travel(t - 0.2);
                assert!(
                    (position - without).length() <= 1e-5,
                    "jog {jog} t {t}: {position} vs {without}"
                );
            }
        }
    }

    #[test]
    fn the_extrapolation_never_goes_further_than_the_velocity_alone() {
        // Every pair of velocities on a grid, on the ground and in the air, the newest sample on
        // time or held up 50 ms on its predecessor: on each axis the body stays between the
        // newest point and where the velocity alone takes it, its path is no longer, and its
        // velocity is its path's slope. Pairs such as 4 then 3 or 3 then 2 m/s halt after the
        // first 100 ms, under the fade.
        let values = [-8.0, -3.0, 0.0, 2.0, 3.0, 4.0, 6.0];
        let mut grid = Vec::new();
        for x in values {
            for y in values {
                for z in [0.0, 2.5] {
                    grid.push(Vec3::new(x, y, z));
                }
            }
        }
        let pose = |position: Vec3, velocity: Vec3, grounded: bool| {
            if grounded {
                moving(position, velocity, true)
            } else {
                airborne(position, velocity, 1)
            }
        };
        let start = Vec3::Y * 5.0;
        for &previous in &grid {
            for &current in &grid {
                for grounded in [true, false] {
                    for s in [0.1, 0.05] {
                        let end = start + (previous + current) * 0.05;
                        let buffer = buffer_of([
                            (0.0, pose(start, previous, grounded)),
                            (s, pose(end, current, grounded)),
                        ]);
                        let last = *buffer.points().last().unwrap();
                        let mut sent = current;
                        if grounded {
                            sent.y = 0.0;
                        }
                        let (mut walked, mut from) = (0.0, last.position);
                        let mut was = sent;
                        let case = format!("{previous} to {current}, grounded {grounded}, s {s}");
                        for t in millis(s, s + 1.0) {
                            let CurvePose {
                                position, velocity, ..
                            } = pose_at(&buffer, t, EdgeMode::default());
                            let off = position - last.position;
                            let without = sent * first_order_travel(t - s);
                            let slope = (position - from) / 0.001;
                            if t > s {
                                assert!(
                                    (slope - 0.5 * (was + velocity)).length() <= 0.1,
                                    "{case}, t {t}: slope {slope}, velocity {velocity}"
                                );
                                was = velocity;
                            }
                            for axis in 0..3 {
                                assert!(
                                    off[axis] * without[axis] >= -1e-6
                                        && off[axis].abs() <= without[axis].abs() + 1e-5,
                                    "{case}, t {t}: {off} vs {without}"
                                );
                            }
                            walked += (position - from).length();
                            from = position;
                            assert!(walked <= without.length() + 1e-4, "{case}, t {t}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_start_after_rest_does_not_step_back_first() {
        // The first moving sample 5 mm from the rest spot at a 2 m/s walk, too slow a change to
        // be an edge: the start's length is clamped to a frame, longer than the 5 ms the sent
        // speed asks for.
        let first = Vec3::new(0.005, 0.0, 0.0);
        let samples = [
            (0.0, moving(Vec3::ZERO, Vec3::ZERO, true)),
            (5.0, moving(first, Vec3::X * 2.0, true)),
            (5.1, moving(first + Vec3::X * 0.2, Vec3::X * 2.0, true)),
        ];
        let buffer = buffer_of(samples);
        let mut previous = 0.0f32;
        for k in 0..=2000 {
            let t = 4.98 + 1e-5 * f64::from(k);
            let x = pose_at(&buffer, t, EdgeMode::default()).position.x;
            assert!(x >= previous - 1e-7, "t {t}: {x} after {previous}");
            previous = x;
        }
    }

    #[test]
    fn a_start_after_rest_does_not_crawl() {
        let speed = 3.0;
        // The first moving sample 50 ms after the sender started.
        let first = Vec3::new(speed * 0.05, 0.0, 0.0);
        let mut samples = vec![(0.0, moving(Vec3::ZERO, Vec3::ZERO, true))];
        for k in 0..6 {
            let position = first + Vec3::X * speed * 0.1 * k as f32;
            samples.push((
                5.0 + 0.1 * k as f64,
                moving(position, Vec3::X * speed, true),
            ));
        }
        let buffer = buffer_of(samples);
        for edge in MODES {
            let at = |t| pose_at(&buffer, t, edge).position.x;
            assert_eq!(at(4.8), 0.0, "{edge:?} stands until the start");
            let start = millis(0.0, 5.0).find(|&t| at(t) > 0.01).unwrap();
            assert!(start > 4.85, "{edge:?} left at {start}");
            let mean = (at(start + 0.3) - at(start)) / 0.3;
            assert!((mean - speed).abs() <= 0.2 * speed, "{edge:?} {mean} m/s");
        }
    }

    /// The first moving state after a rest, on the position grid: the sender started 7 mm along
    /// -z at 0.4 m/s, and the grid puts it half a step off on both axes. The start is not read
    /// from the grid's error: the avatar leaves the spot it stood on no earlier than the sender
    /// did and does not slide across its course.
    #[test]
    fn a_start_after_rest_on_the_grid_does_not_start_early_or_sideways() {
        let rest = quantize(Vec3::new(14.9, 0.0, -25.13));
        let observed = rest + Vec3::new(HALF_STEP.x, 0.0, -HALF_STEP.z);
        let on_grid = |position, velocity| Pose {
            half_step: HALF_STEP,
            ..moving(position, velocity, true)
        };
        let s_b = 1.0;
        let buffer = buffer_of([
            (0.0, on_grid(rest, Vec3::ZERO)),
            (s_b, on_grid(observed, Vec3::new(0.0, 0.0, -0.4))),
        ]);
        for edge in MODES {
            let at = |t| pose_at(&buffer, t, edge).position;
            let moved = at(s_b - 0.034).distance(rest);
            assert!(moved < 0.005, "{edge:?} left {moved} m early");
            for t in millis(s_b - 0.1, s_b) {
                let sideways = (at(t).x - rest.x).abs();
                assert!(sideways < 0.005, "{edge:?} at {t}: {sideways} m across");
            }
        }
    }

    /// The fastest the path moves over `[from, to]`, m/s.
    fn fastest(buffer: &SampleBuffer, from: f64, to: f64) -> f32 {
        millis(from, to)
            .map(|t| pose_at(buffer, t, EdgeMode::default()).velocity.length())
            .fold(0.0f32, f32::max)
    }

    #[test]
    fn a_start_after_a_gap_runs_the_hidden_path_at_most_1_7_times_the_sender_s_speed() {
        // A jog at 5 m/s along x, its stop sent at 0.4 s, and nothing more until a state 8 m on
        // at 2.4 s, jogging again: the start the buffer adds runs those 8 m at most 1.7 × 5 m/s,
        // not in 0.1 s, and starts after the stop.
        let jog = Vec3::X * 5.0;
        let stop = Vec3::X * 1.75;
        let buffer = buffer_of(
            (0..4)
                .map(|k| {
                    let s = 0.1 * k as f64;
                    (s, moving(jog * s as f32, jog, true))
                })
                .chain([
                    (0.4, moving(stop, Vec3::ZERO, true)),
                    (2.4, moving(stop + Vec3::X * 8.0, jog, true)),
                ]),
        );
        let start = buffer.points().iter().find(|p| p.synthetic).unwrap().s;
        assert!(start >= 0.4, "starts at {start}, before the stop");
        let drawn = fastest(&buffer, 0.4, 2.4);
        assert!(drawn <= 1.7 * 5.0 + 0.01, "drawn at {drawn} m/s");

        // Standing, then a state 8 m on 2 s later sent at 1 m/s: the gap's chord, 4 m/s, is the
        // sender's speed, and a start from rest within 1.7 times it would begin before the gap
        // did, so the pair is drawn across the whole gap.
        let buffer = buffer_of([
            (0.0, moving(Vec3::ZERO, Vec3::ZERO, true)),
            (2.0, moving(Vec3::X * 8.0, Vec3::X, true)),
        ]);
        assert!(buffer.points().iter().all(|p| !p.synthetic && p.s >= 0.0));
        let drawn = fastest(&buffer, 0.0, 2.0);
        assert!(drawn <= 1.7 * 4.0 + 0.01, "drawn at {drawn} m/s");
    }

    /// A jump count that changes between two grounded samples (a sender's jump clip ending) is
    /// no edge: the walk is drawn as it is without the change.
    #[test]
    fn a_count_changed_on_the_ground_is_no_edge() {
        // Slowing from 2 to 1 m/s over a pair whose chord is shorter than the speeds say: an
        // edge would end the segment on the slope `2·chord − v0`, not the sent one.
        let walk = |counts: [u32; 2]| {
            buffer_of([
                (
                    0.0,
                    Pose {
                        jump_count: counts[0],
                        ..moving(Vec3::ZERO, Vec3::X * 2.0, true)
                    },
                ),
                (
                    0.1,
                    Pose {
                        jump_count: counts[1],
                        ..moving(Vec3::X * 0.1, Vec3::X, true)
                    },
                ),
            ])
        };
        let (kept, ended) = (walk([2, 2]), walk([2, 0]));
        for t in millis(0.0, 0.099) {
            for edge in [EdgeMode::SharedTangent, EdgeMode::OneSidedHermite] {
                assert_eq!(pose_at(&ended, t, edge), pose_at(&kept, t, edge), "{t}");
            }
        }
    }

    #[test]
    fn the_heading_follows_a_steady_turn_without_steps() {
        // A steady turn at 90°/s, sampled at 10 Hz.
        let rate = FRAC_PI_2;
        let samples = (0..=10).map(|k| {
            let s = 0.1 * k as f64;
            let pose = Pose {
                yaw: rate * s as f32,
                ..moving(Vec3::X * s as f32, Vec3::X, true)
            };
            (s, pose)
        });
        let buffer = buffer_of(samples);
        let yaw = |t: f64| {
            evaluate(
                buffer.points(),
                t,
                EdgeMode::default(),
                None,
                EXTRAPOLATE_REACH_SECS,
            )
            .unwrap()
            .yaw
        };
        let worst_error = millis(0.0, 1.0)
            .map(|t| (yaw(t) - rate * t as f32).abs())
            .fold(0.0f32, f32::max)
            .to_degrees();
        let worst_jump = (1..10)
            .map(|k| {
                let s = 0.1 * k as f64;
                (yaw(s + 1e-4) - yaw(s - 1e-4)).abs()
            })
            .fold(0.0f32, f32::max)
            .to_degrees();
        assert!(worst_error < 0.1, "{worst_error}°");
        assert!(worst_jump < 0.1, "{worst_jump}°");
    }

    #[test]
    fn smooth_yaw_does_not_overshoot_a_stepped_turn() {
        let step = 2.83f32.to_radians();
        let yaws = [0.0, step, 2.0 * step, 2.0 * step, 2.0 * step];
        let samples = yaws.iter().enumerate().map(|(k, &yaw)| {
            let pose = Pose {
                yaw,
                ..moving(Vec3::ZERO, Vec3::ZERO, true)
            };
            (0.1 * k as f64, pose)
        });
        let buffer = buffer_of(samples);
        for t in millis(0.0, 0.4) {
            let yaw = pose_at(&buffer, t, EdgeMode::default()).yaw;
            let k = ((t / 0.1) as usize).min(3);
            let (low, high) = (yaws[k].min(yaws[k + 1]), yaws[k].max(yaws[k + 1]));
            assert!(yaw >= low - 1e-6 && yaw <= high + 1e-6, "t {t}: {yaw}");
        }
    }

    #[test]
    fn smooth_yaw_turns_the_short_way_across_the_back() {
        let samples = [170.0f32, -170.0]
            .into_iter()
            .enumerate()
            .map(|(k, degrees)| {
                let pose = Pose {
                    yaw: degrees.to_radians(),
                    ..moving(Vec3::ZERO, Vec3::ZERO, true)
                };
                (0.1 * k as f64, pose)
            });
        let buffer = buffer_of(samples);
        let midway = pose_at(&buffer, 0.05, EdgeMode::default()).yaw;
        assert!(
            midway.abs() > 179f32.to_radians(),
            "{}",
            midway.to_degrees()
        );
    }

    #[test]
    fn without_velocities_the_path_runs_through_the_samples() {
        let velocity = Vec3::new(2.0, 0.0, 1.0);
        let samples = (0..5).map(|k| {
            let pose = Pose {
                position: velocity * 0.2 * k as f32,
                ..Pose::default()
            };
            (0.2 * k as f64, pose)
        });
        let mut buffer = SampleBuffer::new(Tier::Far);
        for (s, pose) in samples {
            buffer.insert(sample(s, SampleKind::Delta, pose));
        }
        for t in millis(0.0, 0.8) {
            let pose = pose_at(&buffer, t, EdgeMode::default());
            assert!(
                (pose.position - velocity * t as f32).length() < 1e-4,
                "t {t}"
            );
        }
        // Past the end it goes on at the last chord.
        let ahead = pose_at(&buffer, 0.85, EdgeMode::default());
        assert!((ahead.velocity - velocity).length() < 1e-4);
    }

    #[test]
    fn a_discontinuity_holds_and_then_snaps() {
        let mut buffer = SampleBuffer::new(Tier::Near);
        let here = Vec3::new(1.0, 0.0, 1.0);
        let there = Vec3::new(41.0, 0.0, 1.0);
        let nearby = Vec3::new(43.0, 0.0, 1.0);
        buffer.insert(sample(
            0.0,
            SampleKind::Delta,
            moving(here, Vec3::ZERO, true),
        ));
        buffer.insert(sample(
            0.1,
            SampleKind::Delta,
            moving(there, Vec3::ZERO, true),
        ));
        buffer.insert(sample(
            0.2,
            SampleKind::Teleport,
            moving(nearby, Vec3::ZERO, true),
        ));
        let at = |t| pose_at(&buffer, t, EdgeMode::default()).position;
        assert_eq!(at(0.099), here);
        assert_eq!(at(0.1), there);
        assert_eq!(at(0.199), there);
        assert_eq!(at(0.2), nearby);
    }

    // The visual offset.

    struct Arrival {
        r: f64,
        sample: crate::remote_timeline::Sample,
    }

    /// A walker on a curve, `x = 4·s`, `z = sin(2·s)`, sent at 10 Hz and received 20 ms later,
    /// except that the samples of `[1.0, 1.6]` are held up and all arrive at `5/3` s.
    fn walker() -> Vec<Arrival> {
        (0..=35)
            .map(|k| {
                let s = 0.1 * k as f64;
                let position = Vec3::new(4.0 * s as f32, 0.0, (2.0 * s).sin() as f32);
                let velocity = Vec3::new(4.0, 0.0, 2.0 * (2.0 * s).cos() as f32);
                let held = (1.0 - 1e-9..=1.6 + 1e-9).contains(&s);
                let r = if held { 10.0 / 6.0 } else { s + 0.02 };
                Arrival {
                    r,
                    sample: sample(s, SampleKind::Delta, moving(position, velocity, true)),
                }
            })
            .collect()
    }

    /// Plays `arrivals` at `fps` with a fixed delay of 150 ms that becomes 350 ms at `2.5` s (a
    /// hard reset), returning the frame times and poses.
    fn play(fps: u32, arrivals: &[Arrival], until: f64) -> Vec<(f64, RenderedPose)> {
        let mut buffer = SampleBuffer::new(Tier::Near);
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let mut pending = arrivals.iter().peekable();
        let dt = 1.0 / f64::from(fps);
        let mut delay = 0.15;
        let mut frames = Vec::new();
        for k in 0..=(until * f64::from(fps)).round() as u32 {
            let now = f64::from(k) / f64::from(fps);
            while let Some(arrival) = pending.next_if(|a| a.r <= now + 1e-9) {
                buffer.insert(arrival.sample);
            }
            let reset = now >= 2.5 - 1e-9 && delay < 0.3;
            if reset {
                delay = 0.35;
            }
            let step = PlayheadStep {
                t_play: now - delay,
                rate: 1.0,
                hard_reset: reset,
            };
            if let Some(pose) = sampler.sample(&buffer, &step, dt, in_view) {
                frames.push((now, pose));
            }
        }
        frames
    }

    #[test]
    fn the_offset_moves_the_same_at_30_60_and_144_fps() {
        let arrivals = walker();
        let runs: Vec<_> = [30, 60, 144]
            .into_iter()
            .map(|fps| (fps, play(fps, &arrivals, 3.5)))
            .collect();
        let largest = runs[1]
            .1
            .iter()
            .map(|(_, pose)| pose.offset.length())
            .fold(0.0f32, f32::max);
        assert!(
            largest > 0.5,
            "the stall and the reset move the path: {largest} m"
        );
        // Times every run draws a frame at.
        let common = |frames: &[(f64, RenderedPose)]| -> Vec<(f64, Vec3)> {
            frames
                .iter()
                .filter(|(now, _)| ((now * 6.0).round() - now * 6.0).abs() < 1e-9)
                .map(|&(now, pose)| (now, pose.position))
                .collect()
        };
        let reference = common(runs[0].1.as_slice());
        assert!(reference.len() > 15);
        for (fps, frames) in &runs[1..] {
            let other = common(frames.as_slice());
            assert_eq!(other.len(), reference.len());
            // Exact but where an offset closes at its cap, which is stepped at 480 Hz: there
            // within a millimetre.
            for ((now, a), (_, b)) in reference.iter().zip(&other) {
                assert!((*a - *b).length() < 1e-3, "{fps} fps at {now}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn leaving_an_extrapolation_does_not_jump_and_converges() {
        let arrivals = walker();
        let frames = play(60, &arrivals, 2.49);
        let burst = frames
            .iter()
            .position(|(now, _)| *now >= 10.0 / 6.0 - 1e-9)
            .unwrap();
        let (before, after) = (frames[burst - 1].1, frames[burst].1);
        assert!(before.extrapolating && !after.extrapolating);
        let walk = 4.5 / 60.0;
        assert!(
            (after.position - before.position).length() <= walk + 1e-3,
            "jumped {} m",
            (after.position - before.position).length()
        );
        assert!(after.offset.length() > 0.5);
        // The gait follows the path, not the correction.
        let truth = Vec3::new(4.0, 0.0, 2.0 * (2.0 * (10.0 / 6.0 - 0.15f64)).cos() as f32);
        assert!(
            (after.velocity - truth).length() < 0.05,
            "{}",
            after.velocity
        );
        assert!(after.yaw.is_finite());
        // The offset closes at 0.7 times the walker's speed, some 3 m/s: by the last frame before
        // the hard reset, 0.82 s on, its spring's tail is under a centimetre.
        let settled = frames.last().unwrap().1;
        assert!(settled.offset.length() < 1e-2, "{}", settled.offset);
    }

    /// Switching how the path is drawn mid-segment moves the path under the avatar: the frame of
    /// the switch draws the avatar where the old segments would have, the difference becomes a
    /// correction, and the avatar settles onto the new segments on the spring.
    #[test]
    fn switching_the_segments_mid_path_settles_instead_of_popping() {
        let arrivals: Vec<Arrival> = walker()
            .into_iter()
            .map(|a| Arrival {
                r: a.sample.server_secs + 0.02,
                ..a
            })
            .collect();
        let mut buffer = SampleBuffer::new(Tier::Near);
        let mut kept = PoseSampler::new(EdgeMode::default());
        let mut switched = PoseSampler::new(EdgeMode::default());
        let mut pending = arrivals.iter().peekable();
        let dt = 1.0 / 60.0;
        let switch_at = 60;
        for k in 0..=120 {
            let now = f64::from(k) * dt;
            while let Some(arrival) = pending.next_if(|a| a.r <= now + 1e-9) {
                buffer.insert(arrival.sample);
            }
            if k == switch_at {
                switched.tune(Shaping {
                    edge: EdgeMode::Straight,
                    ..Shaping::default()
                });
            }
            let step = PlayheadStep {
                t_play: now - 0.15,
                rate: 1.0,
                hard_reset: false,
            };
            let (Some(a), Some(b)) = (
                kept.sample(&buffer, &step, dt, in_view),
                switched.sample(&buffer, &step, dt, in_view),
            ) else {
                continue;
            };
            let straight = pose_at(&buffer, step.t_play, EdgeMode::Straight).position;
            if k == switch_at {
                // the segments differ here by more than a pop would hide
                assert!((a.position - straight).length() > 2e-3, "{k}");
                assert!(
                    (a.position - b.position).length() < 1e-5,
                    "the switch moved the avatar {} m at once",
                    (a.position - b.position).length()
                );
                assert!(b.offset.length() > 2e-3, "{}", b.offset);
            }
            if k == 120 {
                // 1 s on the spring has settled it onto the straight segments
                assert!((b.position - straight).length() < 1e-3, "{}", b.offset);
                assert_eq!(switched.snaps(), 0);
            }
        }
    }

    /// A spring holding a correction of `offset` moving at `velocity`.
    fn settling(offset: DVec3, velocity: DVec3) -> Settling {
        let mut spring = Settling::default();
        spring.correct(offset, velocity);
        spring
    }

    /// A frame of 300 s (a hidden tab) settles an offset as a frame of half a second does, in a
    /// half second's capped steps rather than 144 000 of them; the rest closes over the next
    /// frames.
    #[test]
    fn a_long_frame_settles_as_half_a_second() {
        let settled = |dt: f64| {
            let mut sampler = PoseSampler::new(EdgeMode::default());
            sampler.correct(DVec3::X * 20.0, DVec3::ZERO, 0.0);
            sampler.settle(&SenderSpeeds::default(), Vec3::ZERO, false, dt);
            sampler.across.offset
        };
        assert_eq!(settled(300.0), settled(SETTLE_MAX_SECS));
        // still closing at its cap
        assert!(settled(300.0).x > 10.0, "{}", settled(300.0));
        assert_eq!(settle_steps(300.0, true), 240);
    }

    #[test]
    fn the_spring_settles_in_0_3_s_and_splits_exactly() {
        // From rest: 53% left after 0.1 s, 5% after 0.3 s, and at its fastest, 63 ms in, it moves
        // 5.8 times its size a second.
        let after = |t: f64| {
            let mut spring = settling(DVec3::X, DVec3::ZERO);
            spring.settle(OFFSET_RATE, f64::INFINITY, t);
            spring
        };
        assert!((after(0.1).offset.x - 0.531).abs() < 1e-3);
        assert!((after(0.3).offset.x - 0.050).abs() < 1e-3);
        assert!((after(1.0 / OFFSET_RATE).velocity.x + 5.81).abs() < 0.01);
        // At rest, toward the path, closing faster than the spring returns, away from it, across
        // it, and closing fast with a fast drift across it.
        for (x, v) in [
            (DVec3::X * 0.3, DVec3::ZERO),
            (DVec3::X, DVec3::X * -2.0),
            (DVec3::X * 0.1, DVec3::X * -8.0),
            (DVec3::X * -0.5, DVec3::X * -3.0),
            (DVec3::X * 0.5, DVec3::Z * 3.0),
            (DVec3::X * 0.3, DVec3::new(-6.0, 0.0, 4.0)),
        ] {
            for split in [0.001, 0.01, 0.05, 0.083, 0.2] {
                let mut whole = settling(x, v);
                whole.settle(OFFSET_RATE, f64::INFINITY, 0.3);
                let mut parts = settling(x, v);
                parts.settle(OFFSET_RATE, f64::INFINITY, split);
                parts.settle(OFFSET_RATE, f64::INFINITY, 0.3 - split);
                assert!(
                    (whole.offset - parts.offset).length() < 1e-9
                        && (whole.velocity - parts.velocity).length() < 1e-9,
                    "{x} at {v} split {split}: {whole:?} vs {parts:?}"
                );
            }
        }
    }

    #[test]
    fn the_offset_does_not_pass_the_path() {
        // Closing faster than the spring returns, drifting away from the path, closing slowly,
        // and closing with a drift across the path.
        for (x0, v0) in [
            (DVec3::X * 0.1, DVec3::X * -8.0),
            (DVec3::X * 0.1, DVec3::X * 3.0),
            (DVec3::X * -0.5, DVec3::X * 0.2),
            (DVec3::X * 0.3, DVec3::new(-6.0, 0.0, 4.0)),
            (DVec3::new(0.2, 0.0, -0.2), DVec3::new(-9.0, 0.0, -1.0)),
        ] {
            let mut spring = settling(x0, v0);
            for _ in 0..120 {
                let previous = spring.offset;
                spring.settle(OFFSET_RATE, f64::INFINITY, 1.0 / 120.0);
                assert!(
                    spring.offset.dot(x0) >= 0.0,
                    "{x0} at {v0}: {previous} to {}",
                    spring.offset
                );
                if v0.cross(x0) == DVec3::ZERO {
                    assert!(spring.offset.length() <= previous.length());
                }
            }
        }
        // Started at twice the rate, as on a path at rest, and going on at the rate once the path
        // moves: the offset now closes faster than the slower spring returns.
        let mut spring = settling(DVec3::X, DVec3::ZERO);
        for frame in 0..120 {
            let rate = if frame < 6 { 2.0 } else { 1.0 } * OFFSET_RATE;
            spring.settle(rate, f64::INFINITY, 1.0 / 120.0);
            assert!(spring.offset.x >= 0.0, "{frame}: {}", spring.offset);
        }
        // Closing fast keeps its speed at the start.
        let mut spring = settling(DVec3::X * 0.1, DVec3::X * -8.0);
        spring.settle(OFFSET_RATE, f64::INFINITY, 1e-6);
        assert!(
            (spring.velocity.x + 8.0).abs() < 1e-3,
            "{}",
            spring.velocity
        );
    }

    #[test]
    fn the_spring_does_not_depend_on_how_the_axes_lie() {
        // An offset along x moving along z keeps the motion across it, and the same correction
        // turned about the vertical moves the same way, turned.
        let (x, v) = (DVec3::X * 0.5, DVec3::new(-2.0, 0.0, 3.0));
        let mut plain = settling(x, v);
        assert_eq!(plain.velocity, v);
        let turn = bevy::math::DQuat::from_rotation_y(0.7);
        let mut turned = settling(turn * x, turn * v);
        for frame in 0..30 {
            plain.settle(OFFSET_RATE, f64::INFINITY, 1.0 / 60.0);
            turned.settle(OFFSET_RATE, f64::INFINITY, 1.0 / 60.0);
            assert!(
                (turn * plain.offset - turned.offset).length() < 1e-12,
                "{frame}: {} vs {}",
                turn * plain.offset,
                turned.offset
            );
        }
    }

    #[test]
    fn the_offset_starts_without_a_jump_in_speed() {
        // A 4 m/s run whose playhead jumps 100 ms back: a 0.4 m offset over a path of the same
        // speed. The avatar goes on at the run's speed and slows down over several frames.
        let buffer = run_at(4.0);
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        let mut t = 0.3;
        let mut drawn = Vec::new();
        for k in 0..30 {
            let reset = k == 10;
            if reset {
                t -= 0.1;
            }
            let pose = sampler
                .sample(&buffer, &step(t, reset), dt, in_view)
                .unwrap();
            if reset {
                assert!((pose.offset.x - 0.4).abs() < 1e-4, "{}", pose.offset);
            }
            drawn.push(pose.position.x);
            t += dt;
        }
        let speeds: Vec<f32> = drawn
            .windows(2)
            .map(|w| (w[1] - w[0]) / dt as f32)
            .collect();
        let worst = speeds
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            worst < 1.5,
            "{worst} m/s from one frame to the next: {speeds:?}"
        );
    }

    /// A jump from a floor at 0 that lands at 0.8 s on `landing` and runs on there, sampled at
    /// 10 Hz and received 20 ms later, except that from the landing on the samples are held up
    /// and arrive at `held_until`.
    fn jump_onto(landing: f32, held_until: f64) -> Vec<Arrival> {
        let launch = Vec3::new(4.0, JUMP_SPEED, 0.0);
        (0..=14)
            .map(|k| {
                let s = 0.1 * k as f64;
                let pose = match k {
                    0 => moving(Vec3::ZERO, Vec3::X * 4.0, true),
                    1..=7 => {
                        let (position, velocity) = ballistic(s, Vec3::ZERO, launch);
                        airborne(position, velocity, 1)
                    }
                    _ => Pose {
                        jump_count: 1,
                        ..moving(Vec3::new(4.0 * s as f32, landing, 0.0), Vec3::X * 4.0, true)
                    },
                };
                Arrival {
                    r: if k >= 8 { held_until } else { s + 0.02 },
                    sample: sample(s, SampleKind::Delta, pose),
                }
            })
            .collect()
    }

    #[test]
    fn a_late_landing_on_a_ledge_is_not_drawn_inside_it() {
        // Landing a metre up, the landing 350 ms late: the fall extrapolates down to the floor it
        // left, 60 cm inside the ledge, by the time the landing arrives.
        let held_until = 1.15;
        let frames = play(60, &jump_onto(1.0, held_until), 1.6);
        let arrival = frames
            .iter()
            .position(|(now, _)| *now >= held_until - 1e-9)
            .unwrap();
        assert!(frames[arrival - 1].1.position.y < 0.5);
        for (now, pose) in &frames[arrival..] {
            assert!(
                pose.offset.y >= 0.0,
                "{now}: {} m below the path",
                -pose.offset.y
            );
            assert!(
                pose.position.y >= 1.0 - 1e-4,
                "{now}: at {} m",
                pose.position.y
            );
        }
    }

    #[test]
    fn a_late_landing_is_drawn_within_the_feet_reach_of_the_ground() {
        // Jumping a metre down off a ledge, the landing 400 ms late: with no ground known under
        // it, the fall comes down only to the ledge it left and stands there, and the landing
        // arrives with the path on the floor. The avatar comes down to 40 cm above the floor and
        // settles from there.
        let ledge = Vec3::Y;
        let arrivals: Vec<Arrival> = jump_onto(-1.0, 1.3)
            .into_iter()
            .map(|a| {
                let mut sample = a.sample;
                sample.pose.position += ledge;
                Arrival { r: a.r, sample }
            })
            .collect();
        let frames = play(60, &arrivals, 1.6);
        let arrival = frames
            .iter()
            .position(|(now, _)| *now >= 1.3 - 1e-9)
            .unwrap();
        let ledge_y = frames[arrival - 1].1.position.y;
        assert!((ledge_y - 1.0).abs() < 1e-4, "{ledge_y}");
        let landed = frames[arrival].1;
        assert!(
            (landed.position.y - 0.4).abs() < 1e-4,
            "{}",
            landed.position
        );
        for w in frames[arrival..].windows(2) {
            let (now, height) = (w[1].0, w[1].1.offset.y);
            assert!((0.0..=w[0].1.offset.y).contains(&height), "{now}: {height}");
        }
    }

    /// A jump straight up from the ground at the origin whose samples stop 0.4 s in, 1.96 m up
    /// and still rising at 0.9 m/s, each received 20 ms after it was sent; then the sender
    /// standing where it landed, sent from `resume` s on for 0.2 s and all received at
    /// `resume + 0.4` s.
    fn jump_cut_off(resume: f64) -> Vec<Arrival> {
        let launch = Vec3::Y * JUMP_SPEED;
        let flight = (0..=4).map(|k| {
            let s = 0.1 * f64::from(k);
            let pose = if k == 0 {
                moving(Vec3::ZERO, Vec3::ZERO, true)
            } else {
                let (position, velocity) = ballistic(s, Vec3::ZERO, launch);
                airborne(position, velocity, 1)
            };
            Arrival {
                r: s + 0.02,
                sample: sample(s, SampleKind::Delta, pose),
            }
        });
        let standing = (0..=2).map(|k| {
            let s = resume + 0.1 * f64::from(k);
            let pose = Pose {
                jump_count: 1,
                ..moving(Vec3::ZERO, Vec3::ZERO, true)
            };
            Arrival {
                r: resume + 0.4,
                sample: sample(s, SampleKind::Delta, pose),
            }
        });
        flight.chain(standing).collect()
    }

    #[test]
    fn an_avatar_left_in_the_air_comes_down_to_the_ground_and_resumes_without_a_jump() {
        // Nothing comes from 0.4 s, near the apex, until the sender stands where it landed. Past
        // the extrapolation's window the avatar falls at the 20 m/s² its own samples measured,
        // onto the ground it took off from, instead of hanging in the air; when the samples come
        // again it is where they say, and nothing jumps.
        let frames = play(60, &jump_cut_off(1.5), 2.4);
        let dt = 1.0 / 60.0;
        let delay = 0.15;
        let hanging = frames.iter().find(|(now, _)| *now - delay >= 0.6).unwrap();
        assert!(hanging.1.position.y > 1.9, "{hanging:?}");
        for w in frames.windows(2) {
            let ((_, a), (now, b)) = (w[0], w[1]);
            if now - delay < 0.4 {
                continue;
            }
            let moved = (b.position - a.position).length();
            assert!(
                moved <= 12.0 * dt as f32,
                "{now}: moved {moved} m in a frame"
            );
        }
        // On the ground within 0.8 s of the last sample, and from there on.
        for (now, pose) in &frames {
            if now - delay >= 1.2 {
                assert!(pose.position.y.abs() < 1e-4, "{now}: {pose:?}");
                assert!(pose.offset.length() < 1e-4, "{now}: {pose:?}");
            }
        }
    }

    #[test]
    fn an_avatar_left_in_the_air_comes_down_to_the_ground_found_under_it() {
        // The same jump over ground 3 m below the one it took off from, as off a ledge: it comes
        // down to the ground the caller found under it, past the height it last stood at.
        let mut buffer = SampleBuffer::new(Tier::Near);
        for arrival in jump_cut_off(10.0) {
            if arrival.r < 1.0 {
                buffer.insert(arrival.sample);
            }
        }
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt: f64 = 1.0 / 60.0;
        let mut previous: Option<RenderedPose> = None;
        for k in 0..=(2.0 / dt).round() as u32 {
            let t = 0.3 + dt * f64::from(k);
            let ground = sampler.hangs(&buffer, t).then_some(-3.0);
            let pose = sampler
                .sample_on(&buffer, &step(t, false), dt, in_view, ground)
                .unwrap();
            if let Some(previous) = previous {
                let moved = (pose.position - previous.position).length();
                assert!(moved <= 16.0 * dt as f32, "{t}: moved {moved} m in a frame");
            }
            previous = Some(pose);
        }
        let last = previous.unwrap();
        assert!((last.position.y + 3.0).abs() < 1e-4, "{last:?}");
    }

    #[test]
    fn an_avatar_left_in_the_air_comes_down_after_the_point_it_stood_on_is_pruned() {
        // The same jump with no ground found under it, its buffer pruned as the receiver prunes
        // it, 0.6 s behind the playhead: the point it took off from is dropped while it comes
        // down, and it still comes down to that height, never moving back up.
        let mut buffer = SampleBuffer::new(Tier::Near);
        for arrival in jump_cut_off(10.0) {
            if arrival.r < 1.0 {
                buffer.insert(arrival.sample);
            }
        }
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt: f64 = 1.0 / 60.0;
        let mut previous: Option<RenderedPose> = None;
        for k in 0..=(2.0 / dt).round() as u32 {
            let t = 0.3 + dt * f64::from(k);
            let pose = sampler
                .sample(&buffer, &step(t, false), dt, in_view)
                .unwrap();
            if let Some(previous) = previous.filter(|_| t > 0.4 + EXTRAPOLATE_REACH_SECS) {
                assert!(
                    pose.position.y <= previous.position.y + 1e-5,
                    "{t}: rose from {} to {} m",
                    previous.position.y,
                    pose.position.y
                );
            }
            previous = Some(pose);
            buffer.prune(t - 0.6);
        }
        assert!(
            buffer.points().iter().all(|p| !p.grounded),
            "the point it stood on is pruned"
        );
        let last = previous.unwrap();
        assert!(last.position.y.abs() < 1e-4, "{last:?}");
    }

    #[test]
    fn a_body_with_no_fall_measured_comes_down_at_its_sent_sink_or_the_floor_speed() {
        // Sinking steadily at 2 m/s, as under a glider: no acceleration to measure, so a second
        // past the window it sinks on at 2 m/s.
        let sinking = |velocity: Option<Vec3>| {
            buffer_of((0..=3).map(move |k| {
                let s = 0.1 * f64::from(k);
                let position = Vec3::Y * (10.0 - 2.0 * s as f32);
                let pose = Pose {
                    velocity,
                    ..airborne(position, Vec3::ZERO, 1)
                };
                (s, pose)
            }))
        };
        let gliding = sinking(Some(Vec3::Y * -2.0));
        assert_eq!(
            descent(gliding.points(), 0.1, &Shaping::default()),
            (0.0, 0.0)
        );
        let (_, speed) = descent(
            gliding.points(),
            EXTRAPOLATE_REACH_SECS + 1.0,
            &Shaping::default(),
        );
        assert!((speed - 2.0).abs() < 1e-3, "{speed}");
        // Sent no velocity at all (the far tier): it comes down at the floor speed.
        let unknown = sinking(None);
        let (_, speed) = descent(
            unknown.points(),
            EXTRAPOLATE_REACH_SECS + 1.0,
            &Shaping::default(),
        );
        assert!((speed - CLOSING_FLOOR as f32).abs() < 1e-3, "{speed}");
    }

    #[test]
    fn an_avatar_held_still_in_the_air_stays_there() {
        // Held 2 m up over ground at 0 and sent at rest there, then nothing: neither a fall sent
        // nor one measured, so a second on it is still drawn where it was held.
        let held = Vec3::Y * 2.0;
        let buffer =
            buffer_of((0..=2).map(|k| (0.1 * f64::from(k), airborne(held, Vec3::ZERO, 0))));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt: f64 = 1.0 / 60.0;
        for k in 0..=(1.0 / dt).round() as u32 {
            let t = 0.2 + dt * f64::from(k);
            let ground = sampler.hangs(&buffer, t).then_some(0.0);
            let pose = sampler
                .sample_on(&buffer, &step(t, false), dt, in_view, ground)
                .unwrap();
            assert!((pose.position.y - held.y).abs() < 1e-4, "{t}: {pose:?}");
        }
    }

    /// Offsets on `buffer` from a hard reset of `back` seconds at `t`, for `frames` frames at
    /// 60 fps after it.
    fn after_reset(buffer: &SampleBuffer, t: f64, back: f64, frames: usize) -> Vec<Vec3> {
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        sampler.sample(buffer, &step(t, false), dt, in_view);
        let mut t = t + dt - back;
        let mut offsets = Vec::new();
        for k in 0..=frames {
            offsets.push(
                sampler
                    .sample(buffer, &step(t, k == 0), dt, in_view)
                    .unwrap()
                    .offset,
            );
            t += dt;
        }
        offsets
    }

    /// What a spring left of an offset `x0` that started at rest, after `t` seconds.
    fn settled(x0: f32, rate: f64, t: f64) -> f32 {
        x0 * ((-rate * t).exp() * (1.0 + rate * t)) as f32
    }

    /// A run at 4 m/s along x on a floor at `y`, sampled at 10 Hz for a second.
    fn run_on(y: f32) -> impl Iterator<Item = (f64, Pose)> {
        (0..=10).map(move |k| {
            let s = 0.1 * k as f64;
            let position = Vec3::new(4.0 * s as f32, y, 0.0);
            (s, moving(position, Vec3::X * 4.0, true))
        })
    }

    #[test]
    fn height_above_the_ground_settles_twice_as_fast() {
        // A run on a floor 10 cm up turns out, with the playhead at 0.5 s, to be on the floor at
        // 0: the avatar is 10 cm above the ground and comes down twice as fast as the spring.
        let mut buffer = buffer_of(run_on(0.1));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        sampler.sample(&buffer, &step(0.5, false), dt, in_view);
        for (s, pose) in run_on(0.0) {
            assert_eq!(
                buffer.insert(sample(s, SampleKind::Delta, pose)),
                Inserted::Duplicate
            );
        }
        for k in 0..=12 {
            let offset = sampler
                .sample(
                    &buffer,
                    &step(0.5 + dt * f64::from(k + 1), false),
                    dt,
                    in_view,
                )
                .unwrap()
                .offset;
            let up = settled(0.1, 2.0 * OFFSET_RATE, dt * f64::from(k));
            assert!(offset.x.abs() < 1e-6, "{k}: {offset}");
            assert!((offset.y - up).abs() < 1e-5, "{k}: {offset} vs {up}");
        }
    }

    #[test]
    fn a_hard_reset_on_a_slope_keeps_the_avatar_on_it() {
        // Running up and down a 1:3 slope at 6 m/s along and 2 m/s up or down, the playhead
        // jumping 300 ms back: the avatar, 1.8 m along the path from it, stays on the slope.
        for climb in [2.0f32, -2.0] {
            let velocity = Vec3::new(6.0, climb, 0.0);
            let buffer = buffer_of((0..=10).map(|k| {
                let s = 0.1 * k as f64;
                (s, moving(velocity * s as f32, velocity, true))
            }));
            let offsets = after_reset(&buffer, 0.6, 0.3, 30);
            assert!(offsets[0].x > 1.7, "{}", offsets[0]);
            for (k, offset) in offsets.iter().enumerate() {
                let above_slope = offset.y - offset.x * climb / 6.0;
                assert!(
                    above_slope.abs() < 0.05,
                    "{climb} m/s up, frame {k}: {above_slope} m off the slope"
                );
            }
        }
    }

    #[test]
    fn a_sinking_platform_that_drifts_keeps_the_avatar_on_its_floor() {
        // A platform sinking at 2 m/s while it drifts 10 cm/s along x; with the playhead at 0.5 s
        // its samples turn out to be 5 cm further back and a metre higher. The avatar, drawn
        // 5 cm ahead of the path and a metre under it, is lifted to within those 5 cm of the
        // floor instead of staying under it.
        let velocity = Vec3::new(0.1, -2.0, 0.0);
        let platform = move |shift: Vec3| {
            (0..=10).map(move |k| {
                let s = 0.1 * k as f64;
                (s, moving(velocity * s as f32 + shift, velocity, true))
            })
        };
        let mut buffer = buffer_of(platform(Vec3::ZERO));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        sampler.sample(&buffer, &step(0.5, false), dt, in_view);
        for (s, pose) in platform(Vec3::new(-0.05, 1.0, 0.0)) {
            buffer.insert(sample(s, SampleKind::Delta, pose));
        }
        for k in 0..=12 {
            let offset = sampler
                .sample(
                    &buffer,
                    &step(0.5 + dt * f64::from(k + 1), false),
                    dt,
                    in_view,
                )
                .unwrap()
                .offset;
            assert!(offset.y >= -0.05 - 1e-4, "{k}: {offset}");
        }
    }

    #[test]
    fn an_offset_at_rest_settles_twice_as_fast() {
        // Standing still; the sample of 1.0 s, 30 cm aside, arrives with the playhead at 1.2 s.
        let mut buffer =
            buffer_of((0..10).map(|k| (0.1 * k as f64, moving(Vec3::ZERO, Vec3::ZERO, true))));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        sampler.sample(&buffer, &step(1.2, false), dt, in_view);
        buffer.insert(sample(
            1.0,
            SampleKind::Delta,
            moving(Vec3::X * 0.3, Vec3::ZERO, true),
        ));
        for k in 0..=12 {
            let offset = sampler
                .sample(
                    &buffer,
                    &step(1.2 + dt * f64::from(k + 1), false),
                    dt,
                    in_view,
                )
                .unwrap()
                .offset;
            let left = settled(-0.3, 2.0 * OFFSET_RATE, dt * f64::from(k));
            assert!((offset.x - left).abs() < 1e-5, "{k}: {offset} vs {left}");
        }
    }

    #[test]
    fn a_late_step_up_on_the_ground_is_not_drawn_inside_it() {
        // Running onto a step 30 cm up at 0.8 s, the samples from there on held up until 1.15 s:
        // the run extrapolates along the floor, under the step, and the path stays on the ground
        // throughout.
        let arrivals: Vec<Arrival> = (0..=14)
            .map(|k| {
                let s = 0.1 * k as f64;
                let up = if k >= 8 { 0.3 } else { 0.0 };
                let position = Vec3::new(4.0 * s as f32, up, 0.0);
                Arrival {
                    r: if k >= 8 { 1.15 } else { s + 0.02 },
                    sample: sample(s, SampleKind::Delta, moving(position, Vec3::X * 4.0, true)),
                }
            })
            .collect();
        let frames = play(60, &arrivals, 1.6);
        let arrival = frames
            .iter()
            .position(|(now, _)| *now >= 1.15 - 1e-9)
            .unwrap();
        assert!(frames[arrival - 1].1.position.y < 0.1);
        for (now, pose) in &frames[arrival..] {
            assert!(pose.offset.y >= 0.0, "{now}: {}", pose.offset);
            assert!(pose.position.y >= 0.3 - 1e-4, "{now}: {}", pose.position);
        }
    }

    #[test]
    fn a_late_take_off_rises_from_where_the_avatar_is_drawn() {
        // A run that jumps at 0.8 s, its flight held up until 1 s: the run extrapolates along the
        // floor, and the flight arrives with the playhead 50 ms into the take-off. The path there
        // is in the air, so the avatar rises from the floor instead of jumping up to the path.
        let launch = Vec3::new(4.0, JUMP_SPEED, 0.0);
        let arrivals: Vec<Arrival> = (0..=14)
            .map(|k| {
                let s = 0.1 * k as f64;
                let pose = if k <= 8 {
                    moving(Vec3::X * 4.0 * s as f32, Vec3::X * 4.0, true)
                } else {
                    let (position, velocity) = ballistic(s - 0.8, Vec3::X * 3.2, launch);
                    airborne(position, velocity, 1)
                };
                Arrival {
                    r: if k >= 9 { 1.0 } else { s + 0.02 },
                    sample: sample(s, SampleKind::Delta, pose),
                }
            })
            .collect();
        let frames = play(60, &arrivals, 1.3);
        let arrival = frames
            .iter()
            .position(|(now, _)| *now >= 1.0 - 1e-9)
            .unwrap();
        assert!(frames[arrival - 1].1.position.y.abs() < 1e-4);
        let pose = frames[arrival].1;
        assert!(pose.position.y - pose.offset.y > 0.1, "{pose:?}");
        assert!(pose.position.y.abs() < 1e-3, "{}", pose.position);
    }

    /// A buffer of a straight run at `speed` along x for a second, sampled at 10 Hz.
    fn run_at(speed: f32) -> SampleBuffer {
        buffer_of((0..=10).map(|k| {
            let s = 0.1 * k as f64;
            (s, moving(Vec3::X * speed * s as f32, Vec3::X * speed, true))
        }))
    }

    fn step(t_play: f64, hard_reset: bool) -> PlayheadStep {
        PlayheadStep {
            t_play,
            rate: 1.0,
            hard_reset,
        }
    }

    #[test]
    fn a_hard_reset_is_smoothed_unless_it_is_large_and_out_of_view() {
        // The playhead jumps 200 ms back: 0.3 m at a walk, smoothed in view or not; 6 m at
        // 30 m/s, smoothed in view and snapped out of it.
        for (speed, seen, smoothed) in [
            (1.5, true, true),
            (1.5, false, true),
            (30.0, true, true),
            (30.0, false, false),
        ] {
            let buffer = run_at(speed);
            let mut sampler = PoseSampler::new(EdgeMode::default());
            let dt = 1.0 / 60.0;
            let camera = |_: Vec3| seen;
            sampler.sample(&buffer, &step(0.5, true), dt, camera);
            let pose = sampler
                .sample(&buffer, &step(0.5 + dt - 0.2, true), dt, camera)
                .unwrap();
            let path = speed * (0.5 + dt - 0.2) as f32;
            if smoothed {
                assert!((pose.position.x - (0.5 + dt) as f32 * speed).abs() < 1e-4);
                assert!((pose.offset.x - 0.2 * speed).abs() < 1e-4);
            } else {
                assert_eq!(pose.offset, Vec3::ZERO);
                assert!((pose.position.x - path).abs() < 1e-4);
            }
        }
    }

    /// A run at `speed` along x, sampled at 10 Hz for 10 s, that is `jump` further on from 1.0 s
    /// than its velocities carry it: a jump the path cannot draw, and no teleport.
    fn run_with_jump(speed: f32, jump: f32) -> Vec<(f64, Pose)> {
        (0..=100)
            .map(|k| {
                let s = 0.1 * k as f64;
                let x = speed * s as f32 + if k >= 10 { jump } else { 0.0 };
                (s, moving(Vec3::X * x, Vec3::X * speed, true))
            })
            .collect()
    }

    /// Plays `samples` at 60 fps from 0.5 s to 9.9 s, each received 150 ms ahead of the playhead,
    /// seen by `camera`. Returns the frames, the sampler and how often the camera was asked.
    fn play_jump(
        samples: &[(f64, Pose)],
        camera: impl Fn(Vec3) -> bool,
    ) -> (Vec<(f64, RenderedPose)>, PoseSampler, usize) {
        let mut buffer = SampleBuffer::new(Tier::Near);
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let mut pending = samples.iter().peekable();
        let asked = std::cell::Cell::new(0);
        let dt: f64 = 1.0 / 60.0;
        let mut frames = Vec::new();
        for k in 0..=(9.4 / dt).round() as u32 {
            let t = 0.5 + dt * f64::from(k);
            while let Some((s, pose)) = pending.next_if(|(s, _)| *s <= t + 0.15 + 1e-9) {
                buffer.insert(sample(*s, SampleKind::Delta, *pose));
            }
            let looked = |position| {
                asked.set(asked.get() + 1);
                camera(position)
            };
            let pose = sampler
                .sample(&buffer, &step(t, false), dt, looked)
                .unwrap();
            frames.push((t, pose));
        }
        (frames, sampler, asked.get())
    }

    #[test]
    fn a_jump_in_view_is_run_over_at_most_1_7_times_the_sender_s_speed() {
        // 30 m in one pair at 8 m/s: the offset closes at 0.7 × 8 = 5.6 m/s, so the avatar is
        // drawn at most 1.7 × 8 = 13.6 m/s, the catch-up's bound. A pair of the regular
        // stream that jumps is no speed of the sender's.
        let speed = 8.0;
        let samples = run_with_jump(speed, 30.0);
        let cap = closing_cap(
            &SenderSpeeds::of(buffer_of(samples.iter().take(20).copied()).points()),
            &Shaping::default(),
        );
        assert!((cap - 5.6).abs() < 1e-6, "{cap}");
        let (frames, sampler, asked) = play_jump(&samples, in_view);
        assert_eq!(sampler.snaps(), 0);
        let largest = frames
            .iter()
            .map(|(_, pose)| pose.offset.length())
            .fold(0.0f32, f32::max);
        assert!(
            largest > 30.0,
            "the jump is drawn as an offset: {largest} m"
        );
        let dt = 1.0 / 60.0;
        for w in frames.windows(2) {
            let ((_, a), (now, b)) = (w[0], w[1]);
            let drawn = (b.position - a.position).length() / dt as f32;
            assert!(drawn <= 1.7 * speed + 0.01, "{now}: drawn at {drawn} m/s");
            // The frame of the correction moves the offset onto the jump, not the avatar.
            if b.offset.length() > a.offset.length() {
                continue;
            }
            let closing = (b.offset - a.offset).length() / dt as f32;
            assert!(
                closing <= cap as f32 + 0.01,
                "{now}: closing at {closing} m/s"
            );
        }
        let (now, last) = frames.last().unwrap();
        assert!(last.offset.length() < 1e-3, "{now}: {}", last.offset);
        // The camera is asked in the frame of the correction only.
        assert_eq!(asked, 1);
    }

    /// The fastest `frames` draw the avatar, m/s, and its offset in the last frame, m.
    fn fastest_and_left(frames: &[(f64, RenderedPose)]) -> (f32, f32) {
        let dt = 1.0 / 60.0;
        let fastest = frames
            .windows(2)
            .map(|w| (w[1].1.position - w[0].1.position).length() / dt)
            .fold(0.0f32, f32::max);
        (fastest, frames.last().unwrap().1.offset.length())
    }

    #[test]
    fn a_walk_s_correction_is_run_over_no_faster_than_1_7_times_the_walk() {
        // A walk at 2 m/s that jumps 5 m in view: path and offset together are drawn no faster
        // than 1.7 × 2 = 3.4 m/s, with no floor raising it, and the avatar reaches the path.
        let (frames, sampler, _) = play_jump(&run_with_jump(2.0, 5.0), in_view);
        assert_eq!(sampler.snaps(), 0);
        let (fastest, left) = fastest_and_left(&frames);
        assert!(fastest <= 1.7 * 2.0 + 0.01, "drawn at {fastest} m/s");
        assert!(left < 1e-3, "{left} m left");
    }

    #[test]
    fn a_standing_target_is_run_to_at_the_floor_speed() {
        // A sender standing still whose position jumps 5 m in view: 1.7 times no speed would
        // never reach it, so it is run to at the floor speed, no faster.
        let (frames, sampler, _) = play_jump(&run_with_jump(0.0, 5.0), in_view);
        assert_eq!(sampler.snaps(), 0);
        let (fastest, left) = fastest_and_left(&frames);
        assert!(
            fastest <= CLOSING_FLOOR as f32 + 0.01,
            "drawn at {fastest} m/s"
        );
        assert!(
            fastest > 0.9 * CLOSING_FLOOR as f32,
            "drawn at {fastest} m/s"
        );
        assert!(left < 1e-3, "{left} m left");
    }

    /// A player standing on a platform that carries it along x at `speed`, sampled at 10 Hz for
    /// 2 s: the sent velocity leaves the ground's motion out, so every state is sent at rest.
    fn carried_at(speed: f32) -> SampleBuffer {
        buffer_of((0..=20).map(|k| {
            let s = 0.1 * k as f64;
            (s, moving(Vec3::X * speed * s as f32, Vec3::ZERO, true))
        }))
    }

    #[test]
    fn a_carried_player_does_not_stop_at_each_state() {
        // Carried at 3 m/s: from the third state on the path keeps the platform's speed through
        // every state and past the newest, instead of coming to rest at each one.
        let buffer = carried_at(3.0);
        for t in millis(0.2, 2.1) {
            let velocity = pose_at(&buffer, t, EdgeMode::default()).velocity;
            let speed = horizontal(velocity).length();
            assert!((speed - 3.0).abs() < 0.01, "at {t}: {speed} m/s");
        }
    }

    #[test]
    fn a_sender_of_its_whole_velocity_is_never_read_as_carried() {
        // The same states from a sender whose velocity is how the body moves: at rest by a
        // velocity that would hold the ground's, so no platform is guessed under it.
        let buffer = buffer_of((0..=20).map(|k| {
            let s = 0.1 * k as f64;
            let pose = Pose {
                full_velocity: true,
                ..moving(Vec3::X * 3.0 * s as f32, Vec3::ZERO, true)
            };
            (s, pose)
        }));
        let points = buffer.points();
        let last = points.len() - 1;
        assert!(carried(carried_at(3.0).points(), last));
        assert!(!carried(points, last));
        assert_eq!(carried_walk_speed(points, last), 0.0);
    }

    #[test]
    fn a_carried_player_faster_than_the_floor_speed_is_not_left_behind() {
        // Carried at 8 m/s, past the 5 m/s a standing sender is caught up at: the cap reads the
        // platform's speed from the states' chords, so the avatar is drawn on its path and no
        // offset builds up behind it.
        let speed = 8.0;
        let buffer = carried_at(speed);
        let cap = drawn_cap(&SenderSpeeds::of(buffer.points()), &Shaping::default());
        assert!(cap >= 1.7 * f64::from(speed) - 1e-3, "{cap}");
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt: f64 = 1.0 / 60.0;
        for k in 0..=(1.6 / dt).round() as u32 {
            let t = 0.3 + dt * f64::from(k);
            let pose = sampler
                .sample(&buffer, &step(t, false), dt, in_view)
                .unwrap();
            assert!(pose.offset.length() < 1e-3, "{t}: {pose:?}");
        }
        assert_eq!(sampler.snaps(), 0);
    }

    /// A player walking along x at `walk` by the velocity it sends, on a platform that carries it
    /// along x at `carrier`, m/s, sampled at 10 Hz for 10 s.
    fn walk_on_carrier(walk: f32, carrier: f32) -> Vec<(f64, Pose)> {
        (0..=100)
            .map(|k| {
                let s = 0.1 * k as f64;
                let position = Vec3::X * (walk + carrier) * s as f32;
                (s, moving(position, Vec3::X * walk, true))
            })
            .collect()
    }

    #[test]
    fn a_walk_on_a_moving_platform_keeps_up_with_its_path() {
        // A 2 m/s walk on a platform at 3 m/s, and on one at 10 m/s: the sent velocity leaves the
        // platform out, and at 1.7 times the walk the avatar would trail its path until the
        // offset snapped. The cap reads the platform from the chord, and no offset builds up.
        for carrier in [3.0, 10.0] {
            let (frames, sampler, _) = play_jump(&walk_on_carrier(2.0, carrier), in_view);
            assert_eq!(sampler.snaps(), 0, "{carrier} m/s");
            let largest = frames
                .iter()
                .map(|(_, pose)| pose.offset.length())
                .fold(0.0f32, f32::max);
            assert!(largest < 0.01, "{carrier} m/s: {largest} m behind");
        }
    }

    /// A player walking along x at 2 m/s by the velocity it sends, on a platform that has carried
    /// it `carried(s)` m along x by `s`, sampled at 10 Hz for 10 s.
    fn walk_on_platform(carried: impl Fn(f64) -> f32) -> Vec<(f64, Pose)> {
        (0..=100)
            .map(|k| {
                let s = 0.1 * k as f64;
                let position = Vec3::X * (2.0 * s as f32 + carried(s));
                (s, moving(position, Vec3::X * 2.0, true))
            })
            .collect()
    }

    /// Plays `samples` at 60 fps from 0.5 s to 9.9 s, each received 150 ms ahead of the playhead,
    /// the buffer pruned 0.6 s behind it as the playback prunes it. Returns the frames and the
    /// snaps.
    fn play_pruned(samples: &[(f64, Pose)]) -> (Vec<(f64, RenderedPose)>, u64) {
        let mut buffer = SampleBuffer::new(Tier::Near);
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let mut pending = samples.iter().peekable();
        let dt: f64 = 1.0 / 60.0;
        let mut frames = Vec::new();
        for k in 0..=(9.4 / dt).round() as u32 {
            let t = 0.5 + dt * f64::from(k);
            while let Some((s, pose)) = pending.next_if(|(s, _)| *s <= t + 0.15 + 1e-9) {
                buffer.insert(sample(*s, SampleKind::Delta, *pose));
            }
            let pose = sampler.sample(&buffer, &step(t, false), dt, in_view);
            frames.push((t, pose.unwrap()));
            buffer.prune(t - 0.6);
        }
        (frames, sampler.snaps())
    }

    #[test]
    fn a_walk_on_a_platform_that_starts_or_turns_round_catches_up_at_the_carry_s_pace() {
        // A 2 m/s walk on a platform that starts at 10 m/s at 3 s; on one that runs at 10 m/s,
        // stops at 3 s and runs back from 4 s; and on one that turns round at 5 s without
        // stopping. Until a whole run shows the new carry the drawn cap is still 1.7 times the
        // walk, unless the old carry is still in the buffer, and the avatar falls about a metre
        // behind its path. It closes that at the carry's pace: half a second on it is within a
        // quarter of a metre, where closing at the walk's pace would leave more than half.
        let starts = |s: f64| 10.0 * (s - 3.0).max(0.0) as f32;
        let returns = |s: f64| 10.0 * (s.min(3.0) - (s - 4.0).max(0.0)) as f32;
        let turns = |s: f64| 10.0 * (s.min(5.0) - (s - 5.0).max(0.0)) as f32;
        // Per platform: the snaps, the largest offset, and the largest from half a second on, m.
        let lags: Vec<_> = [
            (walk_on_platform(starts), 3.0),
            (walk_on_platform(returns), 4.0),
            (walk_on_platform(turns), 5.0),
        ]
        .into_iter()
        .map(|(samples, at)| {
            let (frames, snaps) = play_pruned(&samples);
            let behind = |from: f64| {
                frames
                    .iter()
                    .filter(|(t, _)| *t >= from)
                    .map(|(_, pose)| pose.offset.length())
                    .fold(0.0f32, f32::max)
            };
            (snaps, behind(0.0), behind(at + 0.5))
        })
        .collect();
        for (snaps, largest, after) in &lags {
            assert!(*snaps == 0 && *largest < 2.0 && *after < 0.25, "{lags:?}");
        }
    }

    #[test]
    fn a_queue_drained_at_twice_the_pace_is_drawn_no_faster_than_1_7_times_the_run() {
        // A run at 4 m/s along x whose states, sent 100 ms apart, the uplink's queue lets go 50 ms
        // apart for 0.4 s. Each of those pairs runs 0.2 m further than its sent velocities, the
        // same way, as a walk on a moving platform does; the chord reads 8 m/s. Pairs that close
        // are no measure of a carry, and the avatar is drawn no faster than 1.7 times the run.
        let speed = 4.0;
        let samples: Vec<_> = (0..=110)
            .map(|k| {
                let s = match k {
                    0..=20 => 0.1 * k as f64,
                    21..=28 => 2.0 + 0.05 * (k - 20) as f64,
                    _ => 2.4 + 0.1 * (k - 28) as f64,
                };
                let x = speed * 0.1 * k as f32;
                (s, moving(Vec3::X * x, Vec3::X * speed, true))
            })
            .collect();
        let (frames, sampler, _) = play_jump(&samples, in_view);
        assert_eq!(sampler.snaps(), 0);
        let (fastest, left) = fastest_and_left(&frames);
        assert!(fastest <= 1.7 * speed + 0.01, "drawn at {fastest} m/s");
        assert!(left < 1e-3, "{left} m left");
    }

    #[test]
    fn the_sender_s_speeds_kept_for_a_revision_match_its_points() {
        // A walk on a platform that starts at 3 s, its states arriving 150 ms ahead of the playhead
        // and pruned behind it: every frame draws with the speeds of the buffer as it stands, the
        // carry's included, and the carry shows in them once a whole run has it.
        let samples = walk_on_platform(|s| 10.0 * (s - 3.0).max(0.0) as f32);
        let mut buffer = SampleBuffer::new(Tier::Near);
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let mut pending = samples.iter().peekable();
        let dt: f64 = 1.0 / 60.0;
        let mut carried = false;
        for k in 0..=(5.0 / dt).round() as u32 {
            let t = 0.5 + dt * f64::from(k);
            while let Some((s, pose)) = pending.next_if(|(s, _)| *s <= t + 0.15 + 1e-9) {
                buffer.insert(sample(*s, SampleKind::Delta, *pose));
            }
            sampler.sample(&buffer, &step(t, false), dt, in_view);
            let fresh = SenderSpeeds::of(buffer.points());
            assert_eq!(sampler.speeds, Some((buffer.revision(), fresh)), "{t}");
            carried |= fresh.across > 10.0;
            buffer.prune(t - 0.6);
        }
        assert!(carried, "the carry never showed");
    }

    /// A run north, the way a yaw of zero faces, at `speed` for 10 s at 10 Hz, that is `aside` m
    /// east of where its velocities carry it from 1.0 s: samples lost while the sender stepped
    /// aside, and no teleport.
    fn run_north_with_jump_aside(speed: f32, aside: f32) -> Vec<(f64, Pose)> {
        (0..=100)
            .map(|k| {
                let s = 0.1 * k as f64;
                let east = if k >= 10 { aside } else { 0.0 };
                let position = Vec3::new(east, 0.0, -speed * s as f32);
                (s, moving(position, Vec3::NEG_Z * speed, true))
            })
            .collect()
    }

    /// The yaw that faces `velocity` across the ground: zero faces north, `−z`.
    fn facing(velocity: Vec3) -> f32 {
        (-velocity.x).atan2(-velocity.z)
    }

    #[test]
    fn a_catch_up_aside_faces_its_course_and_then_the_sender_s_heading() {
        // A jog north at 6 m/s that jumps 10 m east in view: the offset closes at 0.7 × 6 =
        // 4.2 m/s, and the avatar is drawn 35° east of north. It faces that course while it runs,
        // and north again once it has caught up.
        let (frames, sampler, _) = play_jump(&run_north_with_jump_aside(6.0, 10.0), in_view);
        assert_eq!(sampler.snaps(), 0);
        let dt = 1.0 / 60.0;
        for w in frames.windows(2) {
            let ((_, a), (now, b)) = (w[0], w[1]);
            // It turns no faster than a whole turn a second.
            let turned = wrap_angle(b.yaw - a.yaw).abs();
            assert!(
                turned <= COURSE_TURN_MAX as f32 * dt as f32 + 1e-4,
                "{now}: turned {}° in a frame",
                turned.to_degrees()
            );
            if (1.6..2.4).contains(&now) {
                let course = facing(b.position - a.position);
                assert!(
                    course.to_degrees().abs() > 30.0,
                    "{now}: drawn {}° off north",
                    course.to_degrees()
                );
                let off = wrap_angle(b.yaw - course).to_degrees();
                assert!(off.abs() < 2.0, "{now}: {off}° off the course");
            }
            if now >= 4.0 {
                assert!(b.offset.length() < 1e-3, "{now}: {}", b.offset);
                assert!(
                    b.yaw.abs() < 1e-4,
                    "{now}: {}° off north",
                    b.yaw.to_degrees()
                );
            }
        }
    }

    #[test]
    fn without_a_correction_the_avatar_keeps_the_sender_s_heading() {
        // A run north at 6 m/s, a sender standing facing east, and a run turning at 90°/s on a
        // circle at 4 m/s: no correction to run over, so the drawn heading is the sender's.
        let rate = std::f32::consts::FRAC_PI_2;
        let circle = |s: f64| {
            let yaw = rate * s as f32;
            let position = Vec3::new(yaw.cos() - 1.0, 0.0, -yaw.sin()) * (4.0 / rate);
            let velocity = Vec3::new(-yaw.sin(), 0.0, -yaw.cos()) * 4.0;
            Pose {
                yaw: wrap_angle(yaw),
                ..moving(position, velocity, true)
            }
        };
        let east = -FRAC_PI_2;
        let runs: [(Box<dyn Fn(f64) -> Pose>, Box<dyn Fn(f64) -> f32>); 3] = [
            (
                Box::new(|s| moving(Vec3::NEG_Z * 6.0 * s as f32, Vec3::NEG_Z * 6.0, true)),
                Box::new(|_| 0.0),
            ),
            (
                Box::new(move |_| Pose {
                    yaw: east,
                    ..moving(Vec3::ZERO, Vec3::ZERO, true)
                }),
                Box::new(move |_| east),
            ),
            (Box::new(circle), Box::new(move |t| rate * t as f32)),
        ];
        for (k, (pose, heading)) in runs.iter().enumerate() {
            let samples: Vec<_> = (0..=100)
                .map(|i| (0.1 * i as f64, pose(0.1 * i as f64)))
                .collect();
            let (frames, sampler, _) = play_jump(&samples, in_view);
            assert_eq!(sampler.snaps(), 0);
            for (t, frame) in &frames {
                let off = wrap_angle(frame.yaw - heading(*t)).to_degrees();
                assert!(
                    off.abs() < 0.01,
                    "run {k} at {t}: {off}° off the sender's heading"
                );
            }
        }
    }

    #[test]
    fn a_gap_s_chord_raises_the_closing_cap() {
        // A run at 4 m/s whose samples from 1.0 s to 3.0 s are lost, and which the sender left
        // 22 m further on than its velocities carry it: 30 m over the 2 s gap, 15 m/s.
        let run = |from: u32, to: u32, ahead: f32| {
            (from..=to).map(move |k| {
                let s = 0.1 * f64::from(k);
                let x = 4.0 * s as f32 + ahead;
                (s, moving(Vec3::X * x, Vec3::X * 4.0, true))
            })
        };
        let buffer = buffer_of(run(0, 10, 0.0).chain(run(30, 35, 22.0)));
        let gap = buffer.points().iter().find(|p| p.s > 2.9).unwrap();
        assert!(gap.snap && !gap.continuous, "{gap:?}");
        let cap = closing_cap(&SenderSpeeds::of(buffer.points()), &Shaping::default());
        assert!((cap - 0.7 * 15.0).abs() < 1e-3, "{cap}");
        // Without the gap, the sender's own 4 m/s, with no floor raising it.
        let cap = closing_cap(
            &SenderSpeeds::of(buffer_of(run(0, 10, 0.0)).points()),
            &Shaping::default(),
        );
        assert!((cap - 0.7 * 4.0).abs() < 1e-3, "{cap}");
    }

    #[test]
    fn a_jump_out_of_view_snaps_in_its_frame() {
        let (frames, sampler, _) = play_jump(&run_with_jump(8.0, 30.0), |_| false);
        assert_eq!(sampler.snaps(), 1);
        let crossing = frames.iter().position(|(t, _)| *t >= 1.0).unwrap();
        let (t, pose) = frames[crossing];
        assert_eq!(pose.offset, Vec3::ZERO);
        assert!(
            (pose.position.x - (8.0 * t as f32 + 30.0)).abs() < 1e-3,
            "{t}: {pose:?}"
        );
        assert!(frames.iter().all(|(_, pose)| pose.offset == Vec3::ZERO));
    }

    #[test]
    fn a_jump_past_100_m_snaps_in_view() {
        let (frames, sampler, _) = play_jump(&run_with_jump(8.0, 120.0), in_view);
        assert_eq!(sampler.snaps(), 1);
        let crossing = frames.iter().position(|(t, _)| *t >= 1.0).unwrap();
        let (t, pose) = frames[crossing];
        assert_eq!(pose.offset, Vec3::ZERO);
        assert!(
            (pose.position.x - (8.0 * t as f32 + 120.0)).abs() < 1e-3,
            "{t}: {pose:?}"
        );
    }

    #[test]
    fn passing_a_teleport_clears_the_offset() {
        let speed = 4.0;
        let mut buffer = run_at(speed);
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        // Extrapolating past the run's end at 1.0 s.
        let mut t = 1.0;
        while t < 1.1 {
            sampler.sample(&buffer, &step(t, false), dt, in_view);
            t += dt;
        }
        let target = Vec3::new(10.0, 0.0, 2.0);
        buffer.insert(sample(
            1.2,
            SampleKind::Teleport,
            moving(target, Vec3::ZERO, true),
        ));
        let pose = sampler
            .sample(&buffer, &step(t, false), dt, in_view)
            .unwrap();
        assert!(pose.offset.length() > 0.1, "{}", pose.offset);
        while t < 1.2 {
            t += dt;
            let pose = sampler
                .sample(&buffer, &step(t, false), dt, in_view)
                .unwrap();
            if t >= 1.2 {
                assert_eq!(pose.offset, Vec3::ZERO);
                assert_eq!(pose.position, target);
            }
        }
    }

    #[test]
    fn a_teleport_arriving_behind_the_playhead_snaps() {
        let speed = 4.0;
        let mut buffer = buffer_of((0..=5).map(|k| {
            let s = 0.1 * k as f64;
            (s, moving(Vec3::X * speed * s as f32, Vec3::X * speed, true))
        }));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        let mut t = 0.5;
        while t < 0.65 {
            sampler.sample(&buffer, &step(t, false), dt, in_view);
            t += dt;
        }
        // Two metres aside, at a time the playhead has already passed.
        let target = Vec3::new(2.4, 0.0, 2.0);
        buffer.insert(sample(
            0.6,
            SampleKind::Teleport,
            moving(target, Vec3::ZERO, true),
        ));
        let pose = sampler
            .sample(&buffer, &step(t, false), dt, in_view)
            .unwrap();
        assert_eq!(pose.offset, Vec3::ZERO);
        assert_eq!(pose.position, target);
    }

    #[test]
    fn a_hard_reset_turns_the_heading_smoothly_the_short_way() {
        // A turn at 180°/s through the back, ±180°.
        let rate = std::f32::consts::PI;
        let start = 150f32.to_radians();
        let buffer = buffer_of((0..=10).map(|k| {
            let s = 0.1 * k as f64;
            let pose = Pose {
                yaw: wrap_angle(start + rate * s as f32),
                ..moving(Vec3::X * s as f32, Vec3::X, true)
            };
            (s, pose)
        }));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 60.0;
        sampler.sample(&buffer, &step(0.3, true), dt, in_view);
        // The playhead jumps 200 ms back, 36° of the turn: from 207° to 171°.
        let pose = sampler
            .sample(&buffer, &step(0.3 + dt - 0.2, true), dt, in_view)
            .unwrap();
        let shown = start + rate * (0.3 + dt) as f32;
        assert!(
            wrap_angle(pose.yaw - shown).abs() < 0.1f32.to_radians(),
            "{}° vs {}°",
            pose.yaw.to_degrees(),
            wrap_angle(shown).to_degrees()
        );
        assert!(
            (pose.yaw_offset.to_degrees() - 36.0).abs() < 0.1,
            "{}",
            pose.yaw_offset
        );
        // It settles onto the path within a second.
        let mut t = 0.3 + dt - 0.2;
        for _ in 0..60 {
            t += dt;
            sampler.sample(&buffer, &step(t, false), dt, in_view);
        }
        let settled = sampler
            .sample(&buffer, &step(t + dt, false), dt, in_view)
            .unwrap();
        assert!(settled.yaw_offset.abs() < 1e-3, "{}", settled.yaw_offset);
    }

    #[test]
    fn a_reordered_sample_moves_the_path_under_a_continuous_avatar() {
        // A straight walk at 4 m/s whose sample at 1.0 s stepped 30 cm aside and arrives after
        // the one at 1.1 s, while the playhead is between the two.
        let mut arrivals: Vec<Arrival> = (0..=20)
            .map(|k| {
                let s = 0.1 * k as f64;
                let aside = if k == 10 { 0.3 } else { 0.0 };
                let position = Vec3::new(4.0 * s as f32, 0.0, aside);
                let r = if k == 10 { 1.13 } else { s + 0.02 };
                Arrival {
                    r,
                    sample: sample(s, SampleKind::Delta, moving(position, Vec3::X * 4.0, true)),
                }
            })
            .collect();
        arrivals.sort_by(|a, b| a.r.total_cmp(&b.r));
        let mut buffer = SampleBuffer::new(Tier::Near);
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 120.0;
        let mut pending = arrivals.iter().peekable();
        let mut previous: Option<RenderedPose> = None;
        let mut reordered = None;
        for k in 0..=240 {
            let now = f64::from(k) * dt;
            while let Some(arrival) = pending.next_if(|a| a.r <= now + 1e-9) {
                if buffer.insert(arrival.sample) == Inserted::Reordered {
                    reordered = Some(now);
                }
            }
            let Some(pose) = sampler.sample(&buffer, &step(now - 0.08, false), dt, in_view) else {
                continue;
            };
            if let Some(previous) = previous {
                let moved = (pose.position - previous.position).length();
                if reordered == Some(now) {
                    // The frame of the change goes on along the old path, the new one 15 cm
                    // aside; the millimetres are the previous frame's correction (the end of
                    // an extrapolation) decaying.
                    assert!(
                        moved <= 4.0 * dt as f32 + 5e-3,
                        "{now}: {moved} m in a frame"
                    );
                    assert!(pose.offset.length() > 0.1, "{}", pose.offset);
                } else {
                    assert!(moved <= 8.0 * dt as f32, "{now}: {moved} m in a frame");
                }
            }
            previous = Some(pose);
        }
        assert!(reordered.is_some());
    }

    #[test]
    fn an_avatar_left_in_the_air_comes_down_to_where_it_stood_not_to_its_take_off() {
        // A client sends the frame of the jump's impulse on the ground and already rising, here
        // 0.15 m above where it stood. Cut off near the apex with no ground found under it, the
        // avatar comes down to the height it stood at, before and after the buffer is pruned
        // past both, as the receiver prunes it 0.6 s behind the playhead.
        let launch = Vec3::Y * JUMP_SPEED;
        let take_off = Vec3::Y * 0.15;
        for pruned in [false, true] {
            let mut buffer = SampleBuffer::new(Tier::Near);
            buffer.insert(sample(
                -0.1,
                SampleKind::Delta,
                moving(Vec3::ZERO, Vec3::ZERO, true),
            ));
            buffer.insert(sample(
                0.0,
                SampleKind::Delta,
                moving(take_off, launch, true),
            ));
            for k in 1..=4 {
                let s = 0.1 * f64::from(k);
                let (position, velocity) = ballistic(s, take_off, launch);
                buffer.insert(sample(
                    s,
                    SampleKind::Delta,
                    airborne(position, velocity, 1),
                ));
            }
            let mut sampler = PoseSampler::new(EdgeMode::default());
            let dt: f64 = 1.0 / 60.0;
            let mut last = None;
            for k in 0..=(2.0 / dt).round() as u32 {
                let t = 0.3 + dt * f64::from(k);
                last = sampler.sample(&buffer, &step(t, false), dt, in_view);
                if pruned {
                    buffer.prune(t - 0.6);
                }
            }
            assert_eq!(buffer.points().iter().all(|p| !p.grounded), pruned);
            let last = last.unwrap();
            assert!(
                last.position.y.abs() < 1e-4,
                "pruned {pruned}: came down to {} m",
                last.position.y
            );
        }
    }

    #[test]
    fn a_pair_the_receive_stamps_packed_close_is_drawn_no_faster_than_the_catch_up() {
        // A jog at 6 m/s along x, each state stamped as the server received it: the uplink's queue
        // held the one sent at 0.5 s for 89 ms and let it go 11 ms before the next. The path
        // covers that pair's 0.6 m in 11 ms; the avatar is drawn across the ground no faster than
        // 1.7 times 6 m/s, and reaches the path again.
        let speed = 6.0;
        let buffer = buffer_of((0..=20).map(|k| {
            let s = 0.1 * f64::from(k);
            let stamped = if k == 5 { s + 0.089 } else { s };
            (
                stamped,
                moving(Vec3::X * speed * s as f32, Vec3::X * speed, true),
            )
        }));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt: f64 = 1.0 / 60.0;
        let mut previous: Option<RenderedPose> = None;
        for k in 0..=(1.2 / dt).round() as u32 {
            let t = 0.2 + dt * f64::from(k);
            let pose = sampler
                .sample(&buffer, &step(t, false), dt, in_view)
                .unwrap();
            if let Some(previous) = previous {
                let drawn = (pose.position - previous.position).length() / dt as f32;
                assert!(drawn <= 1.7 * speed + 1e-3, "{t}: drawn at {drawn} m/s");
            }
            previous = Some(pose);
        }
        assert!(previous.unwrap().offset.length() < 1e-3);
    }

    #[test]
    fn a_hard_reset_past_the_teleport_an_avatar_stands_at_runs_over_rather_than_snaps() {
        // The first state is a teleport, which the avatar is placed at; the next, 3 s on, is
        // 12 m further at a jog. The playhead jumps past the teleport onto that path: the pose
        // stood at the teleport already, so the way to the path is a correction run over, not
        // a snap.
        let mut buffer = SampleBuffer::new(Tier::Near);
        buffer.insert(sample(
            0.0,
            SampleKind::Teleport,
            moving(Vec3::ZERO, Vec3::ZERO, true),
        ));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        let dt = 1.0 / 30.0;
        sampler.sample(&buffer, &step(-0.1, false), dt, in_view);
        let jog = Vec3::X * 6.0;
        buffer.insert(sample(
            3.0,
            SampleKind::Full,
            moving(Vec3::X * 12.0, jog, true),
        ));
        let pose = sampler
            .sample(&buffer, &step(2.8, true), dt, in_view)
            .unwrap();
        assert_eq!(sampler.snaps(), 0);
        assert!(pose.position.x <= 11.0 * dt as f32 + 1e-4, "{pose:?}");

        // A teleport that arrives ahead of the playhead older than every kept point is the first
        // one, which the path holds before it: the pose snaps to it as it arrives.
        let mut buffer = SampleBuffer::new(Tier::Near);
        buffer.insert(sample(
            1.0,
            SampleKind::Delta,
            moving(Vec3::ZERO, Vec3::ZERO, true),
        ));
        let mut sampler = PoseSampler::new(EdgeMode::default());
        sampler.sample(&buffer, &step(0.5, false), dt, in_view);
        let far = Vec3::X * 50.0;
        buffer.insert(sample(
            0.8,
            SampleKind::Teleport,
            moving(far, Vec3::ZERO, true),
        ));
        let pose = sampler
            .sample(&buffer, &step(0.5 + dt, false), dt, in_view)
            .unwrap();
        assert_eq!(sampler.snaps(), 1);
        assert!((pose.position - far).length() < 1e-4, "{pose:?}");
    }
}
