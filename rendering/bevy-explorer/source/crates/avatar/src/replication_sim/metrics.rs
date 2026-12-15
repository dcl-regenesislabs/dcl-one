//! How closely the observer's avatar follows the source's, from a [`Recording`] alone.
//!
//! The observer shows the source late, and by how much changes as a receiver runs: it starts long
//! and eases in. Two clocks keep the shape of the path apart from its lag:
//! - the latency `L`, the run's summary: the one shift that best lines the observer's positions up
//!   with the source's while it moves (the smallest median distance over shifts up to
//!   [`MAX_LATENCY`]);
//! - the playhead: each observer frame's own source time ([`Sample::t_play`]), from the receiver;
//!   `t - L` for a receiver without one.
//!
//! The position and facing errors compare each frame with the source at its playhead, so a lag
//! that eases is no error of shape; the position error at the one shift `L` is kept beside them,
//! and the lag itself is measured second by second. The velocity jumps compare each frame's change
//! of velocity with the source's own at its playhead, and the jump peaks with the source's over
//! the same stretch of playheads. The jerk measures compare the observer at `t` with the source at
//! `t - L`.
//!
//! The clip measures compare the observer's clips with a reference: the source's clip selections
//! at each frame's playhead, played on the observer's own frames by the same clip player stand-in
//! ([`Crossfade`]), which is what a receiver that started each clip with the body it draws would
//! show. So a lag that eases is no error of the clips either; the clip offset against the source
//! at the one shift `L` is kept beside it. A clip starts only on a frame, so the reference keeps
//! each frame rate's own steps out of the clip measures, as the jerk tests keep the source's own
//! motion out of the jerks.

use std::collections::BTreeMap;

use bevy::math::Vec3;

use super::{
    rig::{Recording, Sample},
    Clip, Crossfade,
};
use crate::remote_timeline::delay::Pace;

/// The longest latency searched, seconds.
const MAX_LATENCY: f64 = 1.5;
const LATENCY_STEP: f64 = 0.005;
/// The source moves for the latency search at this speed or more, m/s.
const MOVING: f32 = 0.5;
/// Observer frames this soon after the avatar is placed are left out, seconds.
const SETTLE: f64 = 0.25;
/// A clip change of the source leaves the frames this close to it out of the clip match, seconds.
const CHANGE_WINDOW: f64 = 0.1;
/// A clip change of the observer matches one of the reference's to the same clip within this;
/// each change matches at most one, nearest pairs first.
const CHANGE_SEARCH: f64 = 1.0;
/// Each jerk test compares a frame of the observer with the shifted source at the same instants,
/// so only what the source does not do itself counts: a take-off or a landing is the source's own,
/// at any frame rate.
///
/// A frame's jump: a step off the source's own by more than this, metres, or than three frames at
/// the source's top speed.
const JERK_STEP: f32 = 0.3;
/// A frame's lurch: the frame off the straight line between its neighbours, as of its own time,
/// by more than this beyond the source's own deviation at those instants, metres. At 60 frames a
/// second it is a change of velocity 15 m/s larger than the source's from one frame to the next.
const JERK_DEVIATION: f32 = 0.125;
/// A frame's turn off the source's own turn by more than this, degrees.
const JERK_TURN: f32 = 45.0;
/// The lag is measured in windows this long, seconds.
const WINDOW: f64 = 1.0;
/// A frame's velocity jump is its change of horizontal velocity over this, seconds: about the
/// shortest time over which a change of speed shows.
const VELOCITY_WINDOW: f64 = 0.1;
/// Each velocity of a velocity jump is taken over this, seconds.
const VELOCITY_SPAN: f64 = 0.05;
/// A take-off of the source, a jump or an air jump: its vertical speed grows upward by more than
/// this from one frame to the next, m/s. Gravity only slows a climb, and the glider's brake and a
/// landing leave it at zero or below.
const TAKE_OFF: f32 = 2.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Metrics {
    /// The observer's lag behind the source, ms: the one shift `L` that lines the run up best.
    pub latency_ms: f64,
    /// `latency_ms` less the Pulse path's mean network delay over both hops, ms: the sender's
    /// spacing of its sends, the wait for the server's tick, and the receiver's own buffering and
    /// interpolation. `None` when the source never moves; not a number when it moves but the
    /// observer shows too little of that, as when it places the avatar late.
    pub latency_past_network_ms: Option<f64>,
    /// The observer's lag in each second of the run from its start, ms: the median of its frames'
    /// lags behind their playheads. Not a number for a second without one, as from a receiver
    /// without a playhead.
    pub lag_windows_ms: Vec<f64>,
    /// Distance between the observer and the source at its playhead: the error of the path's
    /// shape, cm.
    pub pos_p50_cm: f32,
    pub pos_p95_cm: f32,
    pub pos_max_cm: f32,
    /// Distance between the observer and the source at the one shift `L`, cm: a lag that changes
    /// over the run counts here as an error of position.
    pub pos_p95_at_latency_cm: f32,
    /// Difference of facing from the source's at the playhead, degrees.
    pub yaw_p95_deg: f32,
    /// Difference of the highest point reached, cm, from the source's at the observer's frames'
    /// playheads: the worst of the source's rises, each from its start to the next one's, so an
    /// air jump's first apex counts as well as its second.
    pub peak_cm: f32,
    /// Frames whose step, velocity change or turn no smooth motion makes.
    pub jerks: usize,
    /// How far each frame's change of horizontal velocity over [`VELOCITY_WINDOW`] is off the
    /// source's own over the same time at its playhead, m/s.
    pub velocity_jump_p99: f32,
    pub velocity_jump_max: f32,
    /// Frames whose playhead jumped to its goal instead of easing to it, counted over every
    /// observer frame, the ones before the receiver settles included.
    pub hard_resets: usize,
    pub playhead: Playhead,
    /// Share of the frames with a playhead whose pose ran past the newest state received, counted
    /// over the frames after the receiver settles only; not a number for a receiver without a
    /// playhead.
    pub extrapolating: f32,
    /// Share of frames whose dominant clip is the reference's, away from its clip changes.
    pub clip_match: f32,
    /// Total variation distance between the observer's clip weights and the reference's.
    pub weights_p50: f32,
    pub weights_p95: f32,
    /// The largest gap between a clip change of the observer and the reference's, ms: how long
    /// after the body reached the change the clip did, negative when before.
    pub anim_offset_ms: f64,
    /// That gap with the reference taken at the one shift `L`, ms: a lag that changes over the run
    /// counts here as an offset of the clip.
    pub anim_offset_at_latency_ms: f64,
    /// Clip changes of the reference the observer never made.
    pub missed_changes: usize,
    /// Clip changes of the observer that match none of the reference's: a clip that flickers.
    pub extra_changes: usize,
}

/// How the playhead moved over a run, counted over every observer frame, the ones before the
/// receiver settles included; nothing is counted from a receiver that does not tell its rate.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Playhead {
    /// How long the playhead ran behind a delay, without a jump, where the source moves, seconds:
    /// the time the shares and the mean below are of.
    pub moving_secs: f64,
    /// Share of that time played slower than rate 1, and at the pace's lowest rate.
    pub slowed: f64,
    pub slowest: f64,
    /// Share of it played faster than rate 1, and at the pace's highest rate.
    pub sped_up: f64,
    pub fastest: f64,
    /// The rate's mean distance from 1 over it.
    pub off_rate: f64,
    /// Share of it played more than [`WELL_OFF`] off rate 1 either way.
    pub well_off: f64,
    /// The rate's largest distance from 1 over it, and its largest change from one frame to the
    /// next.
    pub peak_off: f64,
    pub largest_step: f64,
    /// Stretches of it played off rate 1 one way, slower or faster, and the longest, seconds.
    pub stretches: usize,
    pub longest_stretch_secs: f64,
    /// Jumps of a playhead on its first frame.
    pub jumps_starting: usize,
    /// Jumps forward by more than the pace's jump-ahead.
    pub jumps_far: usize,
    /// Every other jump. The rig's clock never starts over, so it is one of a playhead without
    /// dilation, from further behind its goal than that plays on at rate 1.
    pub jumps_other: usize,
}

impl Playhead {
    /// The larger of each count, time and share of two runs.
    pub fn worst(self, other: Self) -> Self {
        Self {
            moving_secs: self.moving_secs.max(other.moving_secs),
            slowed: self.slowed.max(other.slowed),
            slowest: self.slowest.max(other.slowest),
            sped_up: self.sped_up.max(other.sped_up),
            fastest: self.fastest.max(other.fastest),
            off_rate: self.off_rate.max(other.off_rate),
            well_off: self.well_off.max(other.well_off),
            peak_off: self.peak_off.max(other.peak_off),
            largest_step: self.largest_step.max(other.largest_step),
            stretches: self.stretches.max(other.stretches),
            longest_stretch_secs: self.longest_stretch_secs.max(other.longest_stretch_secs),
            jumps_starting: self.jumps_starting.max(other.jumps_starting),
            jumps_far: self.jumps_far.max(other.jumps_far),
            jumps_other: self.jumps_other.max(other.jumps_other),
        }
    }
}

/// A rate further than this from 1 is well off it.
const WELL_OFF: f64 = 0.02;

/// How the playhead of `observer`'s frames moved, at the shipped [`Pace`].
fn playhead(source: &[Sample], observer: &[Sample]) -> Playhead {
    /// Rates closer than this are one rate.
    const SAME_RATE: f64 = 1e-9;
    let pace = Pace::default();
    let mut p = Playhead::default();
    // the stretch off rate 1 being played: whether it is faster, and how long it has run
    let mut stretch: Option<(bool, f64)> = None;
    let mut last_rate: Option<f64> = None;
    for (i, o) in observer.iter().enumerate() {
        let Some(playback) = o.playback else { continue };
        let before = i.checked_sub(1).map(|i| &observer[i]);
        let dt = before.map_or(0.0, |before| o.t - before.t);
        if playback.hard_reset {
            (stretch, last_rate) = (None, None);
            let jump = playback
                .t_play
                .zip(before.and_then(|before| before.playback?.t_play))
                .map(|(now, then)| now - then - dt);
            match jump {
                None => p.jumps_starting += 1,
                Some(jump) if jump > pace.jump_ahead => p.jumps_far += 1,
                Some(_) => p.jumps_other += 1,
            }
            continue;
        }
        let Some(rate) = playback.rate else {
            (stretch, last_rate) = (None, None);
            continue;
        };
        let step = last_rate.replace(rate).map(|last| (rate - last).abs());
        if !o
            .t_play
            .is_some_and(|played| source_speed(source, played) >= MOVING)
        {
            stretch = None;
            continue;
        }
        p.moving_secs += dt;
        p.peak_off = p.peak_off.max((rate - 1.0).abs());
        p.largest_step = p.largest_step.max(step.unwrap_or(0.0));
        if (rate - 1.0).abs() > WELL_OFF {
            p.well_off += dt;
        }
        let faster = match rate - 1.0 {
            off if off < -SAME_RATE => {
                p.slowed += dt;
                if rate <= pace.rate_min + SAME_RATE {
                    p.slowest += dt;
                }
                p.off_rate -= off * dt;
                Some(false)
            }
            off if off > SAME_RATE => {
                p.sped_up += dt;
                if rate >= pace.rate_max - SAME_RATE {
                    p.fastest += dt;
                }
                p.off_rate += off * dt;
                Some(true)
            }
            _ => None,
        };
        stretch = faster.map(|faster| match stretch {
            Some((way, secs)) if way == faster => (way, secs + dt),
            _ => {
                p.stretches += 1;
                (faster, dt)
            }
        });
        if let Some((_, secs)) = stretch {
            p.longest_stretch_secs = p.longest_stretch_secs.max(secs);
        }
    }
    if p.moving_secs > 0.0 {
        for share in [
            &mut p.slowed,
            &mut p.slowest,
            &mut p.sped_up,
            &mut p.fastest,
            &mut p.off_rate,
            &mut p.well_off,
        ] {
            *share /= p.moving_secs;
        }
    }
    p
}

/// The value at quantile `q` of `values`, nearest rank: the smallest value with a share `q` of
/// them at or below it. Not a number for none: nothing measured is a miss, not a perfect score.
fn quantile(values: &mut [f32], q: f32) -> f32 {
    if values.is_empty() {
        return f32::NAN;
    }
    values.sort_by(f32::total_cmp);
    let rank = ((q * values.len() as f32).ceil() as usize).clamp(1, values.len());
    values[rank - 1]
}

/// The source's position at `t`, between its frames.
fn source_pos(source: &[Sample], t: f64) -> Vec3 {
    let i = source.partition_point(|s| s.t <= t);
    match (i.checked_sub(1).map(|i| &source[i]), source.get(i)) {
        (Some(a), Some(b)) => a.pos.lerp(b.pos, ((t - a.t) / (b.t - a.t)) as f32),
        (Some(a), None) => a.pos,
        (None, Some(b)) => b.pos,
        (None, None) => Vec3::ZERO,
    }
}

/// The source's facing at `t`, between its frames the shorter way round.
fn source_yaw(source: &[Sample], t: f64) -> f32 {
    let i = source.partition_point(|s| s.t <= t);
    match (i.checked_sub(1).map(|i| &source[i]), source.get(i)) {
        (Some(a), Some(b)) => {
            let turn = angle_deg(b.yaw, a.yaw).to_radians();
            a.yaw + turn * ((t - a.t) / (b.t - a.t)) as f32
        }
        (Some(a), None) => a.yaw,
        (None, Some(b)) => b.yaw,
        (None, None) => 0.0,
    }
}

/// The position at `t` of a path known at the frames `times`, `at(i)` being its position at frame
/// `i`: between frames in a straight line, as a renderer draws it.
fn along(times: &[f64], at: impl Fn(usize) -> Vec3, t: f64) -> Vec3 {
    let i = times.partition_point(|s| *s <= t);
    match (i.checked_sub(1), (i < times.len()).then_some(i)) {
        (Some(a), Some(b)) => at(a).lerp(at(b), ((t - times[a]) / (times[b] - times[a])) as f32),
        (Some(a), None) => at(a),
        (None, Some(b)) => at(b),
        (None, None) => Vec3::ZERO,
    }
}

/// The change of horizontal velocity over [`VELOCITY_WINDOW`] about `t` of the path `pos` draws,
/// each velocity taken over [`VELOCITY_SPAN`].
fn velocity_change(pos: impl Fn(f64) -> Vec3, t: f64) -> Vec3 {
    let velocity = |t: f64| {
        let d = pos(t + VELOCITY_SPAN / 2.0) - pos(t - VELOCITY_SPAN / 2.0);
        Vec3::new(d.x, 0.0, d.z) / VELOCITY_SPAN as f32
    };
    velocity(t + VELOCITY_WINDOW / 2.0) - velocity(t - VELOCITY_WINDOW / 2.0)
}

/// The shift, seconds, that lines `frames` of the observer up best with the source while it moves,
/// with the median distance there; `None` with fewer than ten moving frames at every shift.
fn best_shift(source: &[Sample], frames: &[&Sample]) -> Option<(f64, f32)> {
    let mut best: Option<(f64, f32)> = None;
    for step in 0..=(MAX_LATENCY / LATENCY_STEP) as usize {
        let shift = step as f64 * LATENCY_STEP;
        let mut gaps: Vec<f32> = frames
            .iter()
            .filter(|o| source_speed(source, o.t - shift) >= MOVING)
            .map(|o| (o.pos - source_pos(source, o.t - shift)).length())
            .collect();
        if gaps.len() < 10 {
            continue;
        }
        let median = quantile(&mut gaps, 0.5);
        if best.is_none_or(|(_, b)| median < b) {
            best = Some((shift, median));
        }
    }
    best
}

/// The observer's lag in each [`WINDOW`] of the run from its start, ms: the median lag of the
/// window's frames behind their playheads. Not a number for a window with none: a shift found
/// within one second lines up a standing or slowing avatar as well with a moment far from its own.
fn lag_windows(observer: &[Sample]) -> Vec<f64> {
    let Some(last) = observer.last() else {
        return Vec::new();
    };
    (0..=(last.t / WINDOW) as usize)
        .map(|window| {
            let mut lags: Vec<f32> = observer
                .iter()
                .filter(|o| (o.t / WINDOW) as usize == window)
                .filter_map(|o| Some(((o.t - o.t_play?) * 1000.0) as f32))
                .collect();
            if lags.is_empty() {
                f64::NAN
            } else {
                f64::from(quantile(&mut lags, 0.5))
            }
        })
        .collect()
}

/// The source's frame at `t`: the last at or before it.
fn source_at(source: &[Sample], t: f64) -> &Sample {
    let i = source.partition_point(|s| s.t <= t);
    &source[i.saturating_sub(1)]
}

fn source_speed(source: &[Sample], t: f64) -> f32 {
    let dt = 1.0 / 60.0;
    (source_pos(source, t + dt) - source_pos(source, t)).length() / dt as f32
}

/// Signed difference of two angles in radians, as degrees in `(-180, 180]`.
fn angle_deg(a: f32, b: f32) -> f32 {
    let d = (a - b).to_degrees().rem_euclid(360.0);
    if d > 180.0 {
        d - 360.0
    } else {
        d
    }
}

fn weights_distance(a: &BTreeMap<Clip, f32>, b: &BTreeMap<Clip, f32>) -> f32 {
    Clip::ALL
        .iter()
        .map(|clip| (a.get(clip).unwrap_or(&0.0) - b.get(clip).unwrap_or(&0.0)).abs())
        .sum::<f32>()
        / 2.0
}

/// Each frame's clip shares, as the clip player stand-in plays the selections of frames at their
/// times: a clip selected on a frame starts on that frame.
fn play(frames: impl IntoIterator<Item = (f64, Option<(Clip, f32)>)>) -> Vec<BTreeMap<Clip, f32>> {
    let mut fade = Crossfade::default();
    let mut last = None;
    frames
        .into_iter()
        .map(|(t, selection)| {
            fade.advance(last.map_or(0.0, |last| (t - last) as f32));
            last = Some(t);
            if let Some((clip, transition)) = selection {
                fade.play(clip, transition);
            }
            fade.weights()
        })
        .collect()
}

/// The clip with the largest share.
fn dominant(weights: &BTreeMap<Clip, f32>) -> Option<Clip> {
    weights
        .iter()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(clip, _)| *clip)
}

/// The clip changes of `observer` against the `reference`'s, each matched one to one with a change
/// to the same clip within [`CHANGE_SEARCH`], nearest pairs first: the largest gap of a matched
/// pair, ms, the reference's changes the observer never made and the observer's that match none.
fn pair_changes(reference: &[(f64, Clip)], observer: &[(f64, Clip)]) -> (f64, usize, usize) {
    let mut pairs: Vec<(f64, usize, usize)> = reference
        .iter()
        .enumerate()
        .flat_map(|(i, (t, clip))| {
            observer
                .iter()
                .enumerate()
                .filter(move |(_, (_, o_clip))| o_clip == clip)
                .map(move |(j, (o_t, _))| (o_t - t, i, j))
        })
        .filter(|(gap, _, _)| gap.abs() <= CHANGE_SEARCH)
        .collect();
    pairs.sort_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
    let mut reference_matched = vec![false; reference.len()];
    let mut observer_matched = vec![false; observer.len()];
    let mut offset_ms: f64 = 0.0;
    for (gap, i, j) in pairs {
        if reference_matched[i] || observer_matched[j] {
            continue;
        }
        reference_matched[i] = true;
        observer_matched[j] = true;
        if gap.abs() * 1000.0 > offset_ms.abs() {
            offset_ms = gap * 1000.0;
        }
    }
    (
        offset_ms,
        reference_matched.iter().filter(|m| !**m).count(),
        observer_matched.iter().filter(|m| !**m).count(),
    )
}

/// When the dominant clip changes, of frames at `times` with `weights`, and to which.
fn changes(times: &[f64], weights: &[BTreeMap<Clip, f32>]) -> Vec<(f64, Clip)> {
    (1..times.len())
        .filter_map(|i| {
            let now = dominant(&weights[i])?;
            (dominant(&weights[i - 1]) != Some(now)).then_some((times[i], now))
        })
        .collect()
}

pub fn measure(recording: &Recording) -> Metrics {
    let source = &recording.source;
    let Some(placed) = recording.observer.first().map(|s| s.t) else {
        panic!("the observer never placed the avatar");
    };
    let settled = recording
        .observer
        .partition_point(|s| s.t < placed + SETTLE);
    let observer = &recording.observer[settled..];

    // the latency: the shift that lines up the moving stretches best
    let best = best_shift(source, &observer.iter().collect::<Vec<_>>());
    let latency = best.map_or(recording.path_delay, |(shift, _)| shift);
    // each frame's source time: its playhead's, else the one shift's
    let at = |o: &Sample| o.t_play.unwrap_or(o.t - latency);

    // the clip shares on the observer's frames, its own and the reference's, from its first
    // frame: the reference's at each frame's playhead, and at the one shift for the offset there
    let all = &recording.observer;
    let observed = play(all.iter().map(|o| (o.t, o.selection)));
    let reference = play(
        all.iter()
            .map(|o| (o.t, source_at(source, at(o)).selection)),
    );
    let reference_at_latency = play(
        all.iter()
            .map(|o| (o.t, source_at(source, o.t - latency).selection)),
    );
    let times: Vec<f64> = observer.iter().map(|o| o.t).collect();
    let (observed, reference) = (&observed[settled..], &reference[settled..]);
    let reference_at_latency = &reference_at_latency[settled..];

    let mut pos = Vec::new();
    let mut pos_at_latency = Vec::new();
    let mut yaw = Vec::new();
    let mut weights = Vec::new();
    let (mut matched, mut compared) = (0usize, 0usize);
    let source_changes = changes(&times, reference);
    for (i, o) in observer.iter().enumerate() {
        pos.push((o.pos - source_pos(source, at(o))).length() * 100.0);
        pos_at_latency.push((o.pos - source_pos(source, o.t - latency)).length() * 100.0);
        yaw.push(angle_deg(o.yaw, source_yaw(source, at(o))).abs());
        weights.push(weights_distance(&observed[i], &reference[i]));
        let near_change = source_changes
            .iter()
            .any(|(t, _)| (t - o.t).abs() <= CHANGE_WINDOW);
        if !near_change {
            compared += 1;
            matched += usize::from(dominant(&observed[i]) == dominant(&reference[i]));
        }
    }

    // each clip change of the reference, made by the observer
    let observer_changes = changes(&times, observed);
    let (anim_offset_ms, missed_changes, extra_changes) =
        pair_changes(&source_changes, &observer_changes);
    let (anim_offset_at_latency_ms, _, _) =
        pair_changes(&changes(&times, reference_at_latency), &observer_changes);

    // frames no smooth motion makes, beyond what the source does itself
    let top_speed = source
        .windows(2)
        .map(|w| (w[1].pos - w[0].pos).length() / (w[1].t - w[0].t) as f32)
        .fold(0.0, f32::max);
    let shifted = |t: f64| source_pos(source, t - latency);
    let mut jerks = 0;
    for (i, w) in observer.windows(2).enumerate() {
        let dt = (w[1].t - w[0].t) as f32;
        let step = (w[1].pos - w[0].pos) - (shifted(w[1].t) - shifted(w[0].t));
        let jumped = step.length() > JERK_STEP.max(3.0 * top_speed * dt);
        // the frame before this step, off the line from the one before it to this one
        let lurched = i.checked_sub(1).is_some_and(|before| {
            let before = &observer[before];
            let along = ((w[0].t - before.t) / (w[1].t - before.t)) as f32;
            let observed = w[0].pos - before.pos.lerp(w[1].pos, along);
            let own = shifted(w[0].t) - shifted(before.t).lerp(shifted(w[1].t), along);
            (observed - own).length() > JERK_DEVIATION
        });
        let source_turn =
            source_yaw(source, w[1].t - latency) - source_yaw(source, w[0].t - latency);
        let turned = angle_deg(w[1].yaw - w[0].yaw, source_turn).abs() > JERK_TURN;
        jerks += usize::from(jumped || lurched || turned);
    }

    // each frame's change of velocity over a tenth of a second against the source's own, both drawn
    // at the observer's frames; the source is read at this frame's playhead shift held for the
    // whole window, so only the frame rate's own steps and the source's own changes of pace cancel:
    // a jump of the playhead moves the observer's path alone and counts, as does a receiver's
    // change of pace
    let reach = (VELOCITY_WINDOW + VELOCITY_SPAN) / 2.0;
    let mut velocity_jumps: Vec<f32> = match (times.first(), times.last()) {
        (Some(first), Some(last)) => observer
            .iter()
            .filter(|o| o.t - reach >= *first && o.t + reach <= *last)
            .map(|o| {
                let shift = o.t - at(o);
                let observed = velocity_change(|t| along(&times, |j| observer[j].pos, t), o.t);
                let own = velocity_change(
                    |t| along(&times, |j| source_pos(source, times[j] - shift), t),
                    o.t,
                );
                (observed - own).length()
            })
            .collect(),
        _ => Vec::new(),
    };

    // the playback's own account of itself, from a receiver that gives one
    let hard_resets = recording
        .observer
        .iter()
        .filter(|o| o.playback.is_some_and(|p| p.hard_reset))
        .count();
    let extrapolated: Vec<bool> = observer
        .iter()
        .filter_map(|o| o.playback?.extrapolating)
        .collect();
    let extrapolating = if extrapolated.is_empty() {
        f32::NAN
    } else {
        extrapolated.iter().filter(|e| **e).count() as f32 / extrapolated.len() as f32
    };

    // each rise of the source, from its take-off to the next one's, and the observer's frames over
    // the same stretch at their playheads: the highest points of the two compared, worst first.
    // The frames before the first take-off hold no rise; they count only in a run without one.
    let climb = |a: &Sample, b: &Sample| (b.pos.y - a.pos.y) / (b.t - a.t) as f32;
    let rises: Vec<f64> = source
        .windows(3)
        .filter(|w| {
            let (before, after) = (climb(&w[0], &w[1]), climb(&w[1], &w[2]));
            after > 0.0 && after - before > TAKE_OFF
        })
        .map(|w| w[1].t)
        .collect();
    let first_rise = usize::from(!rises.is_empty());
    let mut peaks: BTreeMap<usize, (f32, f32)> = BTreeMap::new();
    for o in observer {
        let stretch = rises.partition_point(|start| *start <= at(o));
        if stretch < first_rise {
            continue;
        }
        let (observed, own) = peaks
            .entry(stretch)
            .or_insert((f32::NEG_INFINITY, f32::NEG_INFINITY));
        *observed = observed.max(o.pos.y);
        *own = own.max(source_pos(source, at(o)).y);
    }
    let peak_cm = peaks
        .values()
        .map(|(observed, own)| (observed - own).abs() * 100.0)
        .reduce(f32::max)
        .unwrap_or(f32::NAN);
    let source_moves = source.iter().any(|s| source_speed(source, s.t) >= MOVING);

    Metrics {
        latency_ms: latency * 1000.0,
        latency_past_network_ms: match best {
            Some((shift, _)) => Some((shift - recording.path_delay) * 1000.0),
            None if source_moves => Some(f64::NAN),
            None => None,
        },
        lag_windows_ms: lag_windows(&recording.observer),
        pos_p50_cm: quantile(&mut pos, 0.5),
        pos_p95_cm: quantile(&mut pos, 0.95),
        pos_max_cm: quantile(&mut pos, 1.0),
        pos_p95_at_latency_cm: quantile(&mut pos_at_latency, 0.95),
        yaw_p95_deg: quantile(&mut yaw, 0.95),
        peak_cm,
        jerks,
        velocity_jump_p99: quantile(&mut velocity_jumps, 0.99),
        velocity_jump_max: quantile(&mut velocity_jumps, 1.0),
        hard_resets,
        playhead: playhead(source, &recording.observer),
        extrapolating,
        clip_match: if compared == 0 {
            f32::NAN
        } else {
            matched as f32 / compared as f32
        },
        weights_p50: quantile(&mut weights, 0.5),
        weights_p95: quantile(&mut weights, 0.95),
        anim_offset_ms,
        anim_offset_at_latency_ms,
        missed_changes,
        extra_changes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A straight run at 4 m/s from rest, with the clip switching to `Run` at 1 s.
    fn run_at(t: f64) -> Sample {
        let moving = (t - 0.5).max(0.0) as f32;
        let clip = if t < 1.0 { Clip::Idle } else { Clip::Run };
        Sample {
            t,
            pos: Vec3::new(0.0, 0.0, -4.0 * moving),
            yaw: 0.0,
            selection: Some((clip, 0.0)),
            t_play: None,
            playback: None,
        }
    }

    fn samples(fps: f64, from: f64, until: f64, at: impl Fn(f64) -> Sample) -> Vec<Sample> {
        (0..)
            .map(|i| from + i as f64 / fps)
            .take_while(|t| *t <= until)
            .map(at)
            .collect()
    }

    /// an observer that shows the source exactly, 120 ms late, measures that and nothing else
    #[test]
    fn a_late_copy_measures_its_lag_and_no_error() {
        let recording = Recording {
            source: samples(60.0, 0.0, 3.5, run_at),
            observer: samples(144.0, 0.2, 3.5, |t| Sample {
                t,
                ..run_at(t - 0.12)
            }),
            path_delay: 0.02,
        };
        let m = measure(&recording);
        assert!((m.latency_ms - 120.0).abs() <= 5.0, "{m:?}");
        assert!(
            (m.latency_past_network_ms.unwrap() - 100.0).abs() <= 5.0,
            "{m:?}"
        );
        assert!(m.pos_p95_cm < 2.0, "{m:?}");
        assert_eq!(m.jerks, 0, "{m:?}");
        assert_eq!(m.missed_changes, 0, "{m:?}");
        assert_eq!(m.extra_changes, 0, "{m:?}");
        assert!(m.anim_offset_ms.abs() <= 10.0, "{m:?}");
        assert!(m.clip_match > 0.99, "{m:?}");
    }

    /// A jog north at 6 m/s from 1 s to 4.5 s.
    fn jog_at(t: f64) -> Sample {
        let moving = (t.clamp(1.0, 4.5) - 1.0) as f32;
        Sample {
            pos: Vec3::new(0.0, 0.0, -6.0 * moving),
            ..run_at(t)
        }
    }

    /// The lag of a receiver starting cold: 300 ms until 1.5 s, then easing at 6% of real time
    /// down to 100 ms.
    fn easing_lag(t: f64) -> f64 {
        (0.3 - 0.06 * (t - 1.5).max(0.0)).max(0.1)
    }

    /// an observer that plays the source exactly at its playhead, whose lag eases as a cold
    /// receiver's does, draws the path's shape exactly; the one shift over the run calls the eased
    /// lag tens of centimetres of error, and the lag by second shows it ease
    #[test]
    fn a_lag_that_eases_is_no_error_of_shape() {
        let recording = Recording {
            source: samples(60.0, 0.0, 5.5, jog_at),
            observer: samples(60.0, 0.3, 5.5, |t| {
                let played = t - easing_lag(t);
                Sample {
                    t,
                    t_play: Some(played),
                    ..jog_at(played)
                }
            }),
            path_delay: 0.02,
        };
        let m = measure(&recording);
        assert!(m.pos_p95_cm <= 5.0, "{m:?}");
        assert!(m.pos_p95_at_latency_cm > 40.0, "{m:?}");
        assert!((100.0..=300.0).contains(&m.latency_ms), "{m:?}");
        let windows = &m.lag_windows_ms;
        assert_eq!(windows.len(), 6, "{m:?}");
        assert!((windows[0] - 300.0).abs() <= 1.0, "{m:?}");
        assert!((windows[3] - 180.0).abs() <= 1.0, "{m:?}");
        assert!((windows[5] - 100.0).abs() <= 1.0, "{m:?}");
        assert!(windows.windows(2).all(|w| w[1] <= w[0]), "{m:?}");
    }

    /// an observer that plays the source exactly at its playhead, whose lag eases, shows a late
    /// clip change on time against the body; the one shift over the run calls it early
    #[test]
    fn a_lag_that_eases_plays_its_clips_on_time() {
        // the jog, back to `Idle` at 4 s, while the eased lag is still falling (about 140 ms)
        let jog_then_idle = |t: f64| Sample {
            selection: Some((if t < 4.0 { Clip::Run } else { Clip::Idle }, 0.0)),
            ..jog_at(t)
        };
        let recording = Recording {
            source: samples(60.0, 0.0, 5.5, jog_then_idle),
            observer: samples(60.0, 0.3, 5.5, |t| {
                let played = t - easing_lag(t);
                Sample {
                    t,
                    t_play: Some(played),
                    ..jog_then_idle(played)
                }
            }),
            path_delay: 0.02,
        };
        let m = measure(&recording);
        assert!(m.anim_offset_ms.abs() <= 20.0, "{m:?}");
        assert!(m.anim_offset_at_latency_ms <= -80.0, "{m:?}");
        assert_eq!(m.missed_changes, 0, "{m:?}");
        assert_eq!(m.extra_changes, 0, "{m:?}");
    }

    /// The playhead's time off rate 1 is counted where the source moves, and its jumps by kind:
    /// on its first frame, forward past the pace's jump-ahead, or neither.
    #[test]
    fn the_playhead_is_counted_by_rate_and_by_kind_of_jump() {
        use crate::foreign_dynamics::PlaybackProbe;

        let lag = 0.2;
        // the jog moves from 1 s to 4.5 s, so its playhead does from 1.2 s to 4.7 s
        let observer = samples(60.0, 0.3, 5.5, |t| {
            let within = |from: f64, secs: f64| (from..from + secs).contains(&t);
            let frame = |at: f64| within(at, 1.0 / 60.0);
            let (rate, hard_reset, jumped) = match t {
                _ if frame(0.295) => (1.0, true, 0.0),
                _ if within(2.005, 0.5) => (0.75, false, 0.0),
                _ if within(3.005, 0.25) => (1.03, false, 0.0),
                _ if within(3.505, 0.1) => (1.25, false, 0.0),
                _ if frame(4.005) => (1.0, true, 0.8),
                _ if frame(5.005) => (1.0, true, -0.03),
                _ => (1.0, false, 0.0),
            };
            Sample {
                t,
                t_play: Some(t - lag),
                playback: Some(PlaybackProbe {
                    target_delay: lag,
                    t_play: Some(100.0 + t - lag + jumped),
                    rate: Some(rate),
                    hard_reset,
                    extrapolating: Some(false),
                    correction: Some(0.0),
                    buffered: 0,
                    far_tier: false,
                    newest_server_secs: None,
                }),
                ..jog_at(t - lag)
            }
        });
        let p = playhead(&samples(60.0, 0.0, 5.5, jog_at), &observer);
        let near = |a: f64, b: f64| (a - b).abs() <= 0.02;
        assert!(near(p.moving_secs, 3.5), "{p:?}");
        assert!(near(p.slowed * p.moving_secs, 0.5), "{p:?}");
        assert_eq!(p.slowest, p.slowed, "{p:?}");
        assert!(near(p.sped_up * p.moving_secs, 0.35), "{p:?}");
        assert!(near(p.fastest * p.moving_secs, 0.1), "{p:?}");
        let off = (0.5 * 0.25 + 0.25 * 0.03 + 0.1 * 0.25) / 3.5;
        assert!((p.off_rate - off).abs() <= 0.001, "{p:?}");
        assert!(near(p.well_off * p.moving_secs, 0.85), "{p:?}");
        assert!((p.peak_off - 0.25).abs() <= 1e-9, "{p:?}");
        assert!((p.largest_step - 0.25).abs() <= 1e-9, "{p:?}");
        assert_eq!(p.stretches, 3, "{p:?}");
        assert!(near(p.longest_stretch_secs, 0.5), "{p:?}");
        assert_eq!(
            (p.jumps_starting, p.jumps_far, p.jumps_other),
            (1, 1, 1),
            "{p:?}"
        );
    }

    /// A source turning on the spot at 10 rad/s, its facing kept within half a turn of north, so
    /// it wraps.
    fn spin_at(t: f64) -> Sample {
        use std::f32::consts::{PI, TAU};
        Sample {
            pos: Vec3::ZERO,
            yaw: (10.0 * t as f32 + PI).rem_euclid(TAU) - PI,
            ..run_at(t)
        }
    }

    /// an observer that turns exactly as the source does, between the source's frames as well as
    /// on them, faces no error and makes no jerk: the source turns between its frames too, the
    /// shorter way round where its facing wraps
    #[test]
    fn the_source_turns_between_its_frames() {
        for fps in [30.0, 144.0] {
            let m = measure(&Recording {
                source: samples(60.0, 0.0, 3.0, spin_at),
                observer: samples(fps, 0.2, 3.0, |t| Sample {
                    t,
                    t_play: Some(t - 0.12),
                    ..spin_at(t - 0.12)
                }),
                path_delay: 0.12,
            });
            assert!(m.yaw_p95_deg < 0.5, "{fps} fps: {m:?}");
            assert_eq!(m.jerks, 0, "{fps} fps: {m:?}");
        }
    }

    /// a copy that shows a run exactly makes no velocity jump at any frame rate, while one whose
    /// speed steps up by 0.5 m/s at once makes one of 0.5 m/s
    #[test]
    fn a_step_of_speed_is_a_velocity_jump() {
        for fps in [30.0, 60.0, 144.0] {
            let source = samples(60.0, 0.0, 3.5, run_at);
            let copy = |t: f64| Sample {
                t,
                t_play: Some(t - 0.12),
                ..run_at(t - 0.12)
            };
            let m = measure(&Recording {
                source: source.clone(),
                observer: samples(fps, 0.2, 3.5, copy),
                path_delay: 0.02,
            });
            assert!(m.velocity_jump_max < 0.01, "{fps} fps: {m:?}");
            let m = measure(&Recording {
                source,
                observer: samples(fps, 0.2, 3.5, |t| {
                    let mut s = copy(t);
                    s.pos.z -= 0.5 * (t - 2.5).max(0.0) as f32;
                    s
                }),
                path_delay: 0.02,
            });
            assert!((m.velocity_jump_max - 0.5).abs() < 0.02, "{fps} fps: {m:?}");
        }
    }

    /// The run with an air jump's instant take-off at 2 s, 12.6 m/s up.
    fn take_off_at(t: f64) -> Sample {
        let mut s = run_at(t);
        let air = (t - 2.0).max(0.0) as f32;
        s.pos.y = (12.6 * air - 20.0 * air * air).max(0.0);
        s
    }

    /// the source's own take-off is no jerk at any frame rate, even on an observer frame, where a
    /// line between frames misses it most (12.6 m/s × 33 ms / 2 = 21 cm at 30 fps); a pop of the
    /// observer's is one
    #[test]
    fn a_late_copy_of_a_take_off_has_no_jerks() {
        for fps in [30.0, 60.0, 144.0] {
            let source = samples(60.0, 0.0, 3.5, take_off_at);
            let copy = |t: f64| Sample {
                t,
                pos: source_pos(&source, t - 0.12),
                ..take_off_at(t - 0.12)
            };
            let observer = samples(fps, 0.12, 3.5, copy);
            let popped = samples(fps, 0.12, 3.5, |t| {
                let mut s = copy(t);
                if (2.5..2.5 + 1.0 / fps).contains(&t) {
                    s.pos.x += 0.3;
                }
                s
            });
            let m = measure(&Recording {
                source: source.clone(),
                observer,
                path_delay: 0.02,
            });
            assert_eq!(m.jerks, 0, "{fps} fps: {m:?}");
            let m = measure(&Recording {
                source,
                observer: popped,
                path_delay: 0.02,
            });
            assert!(m.jerks > 0, "{fps} fps: {m:?}");
        }
    }

    /// The run with a jump at 1 s, 4 m/s up, and an air jump at its apex, 0.8 m up at 1.4 s, 6 m/s
    /// up.
    fn double_jump_at(t: f64) -> Sample {
        let mut s = run_at(t);
        let (first, second) = ((t - 1.0) as f32, (t - 1.4) as f32);
        s.pos.y = if t < 1.4 {
            (4.0 * first - 5.0 * first * first).max(0.0)
        } else {
            (0.8 + 6.0 * second - 5.0 * second * second).max(0.0)
        };
        s
    }

    /// an observer that cuts an air jump's first apex 20 cm short and reaches its second shows the
    /// first
    #[test]
    fn a_short_first_apex_counts() {
        let recording = Recording {
            source: samples(60.0, 0.0, 3.5, double_jump_at),
            observer: samples(60.0, 0.2, 3.5, |t| {
                let mut s = double_jump_at(t - 0.12);
                s.t = t;
                if t - 0.12 < 1.4 {
                    s.pos.y = s.pos.y.min(0.6);
                }
                s
            }),
            path_delay: 0.0,
        };
        let m = measure(&recording);
        assert!((m.latency_ms - 120.0).abs() <= 5.0, "{m:?}");
        assert!((m.peak_cm - 20.0).abs() <= 2.0, "{m:?}");
    }

    /// A jog north at 6 m/s from 1 s to 4.5 s with a jump at 3 s: 80 cm up, landing at 3.8 s.
    fn jog_jump_at(t: f64) -> Sample {
        let mut s = jog_at(t);
        let up = (t - 3.0).max(0.0) as f32;
        s.pos.y = (4.0 * up - 5.0 * up * up).max(0.0);
        s
    }

    /// an observer that plays the source exactly at its playhead, 300 ms late but 260 ms over the
    /// jump, reaches the source's apex: its take-off, 40 ms earlier than the one shift over the
    /// run, is not a rise before the source's
    #[test]
    fn a_shorter_lag_over_a_jump_is_no_error_of_its_peak() {
        let lag = |t: f64| if (2.9..4.0).contains(&t) { 0.26 } else { 0.30 };
        let recording = Recording {
            source: samples(60.0, 0.0, 5.0, jog_jump_at),
            observer: samples(60.0, 0.2, 5.0, |t| Sample {
                t,
                t_play: Some(t - lag(t)),
                ..jog_jump_at(t - lag(t))
            }),
            path_delay: 0.0,
        };
        let m = measure(&recording);
        assert!((m.latency_ms - 300.0).abs() <= 5.0, "{m:?}");
        assert!(m.peak_cm < 1.0, "{m:?}");
    }

    /// an observer that leaves the ground 50 ms before the source at its playhead and reaches the
    /// same apex has no error of its peak: the rise before the take-off is an error of position
    #[test]
    fn an_early_take_off_to_the_same_apex_is_no_error_of_its_peak() {
        let recording = Recording {
            source: samples(60.0, 0.0, 5.0, jog_jump_at),
            observer: samples(60.0, 0.2, 5.0, |t| {
                let t_play = t - 0.3;
                Sample {
                    t,
                    t_play: Some(t_play),
                    pos: jog_at(t_play).pos.with_y(jog_jump_at(t_play + 0.05).pos.y),
                    ..jog_at(t_play)
                }
            }),
            path_delay: 0.0,
        };
        let m = measure(&recording);
        assert!(m.pos_max_cm > 15.0, "{m:?}");
        assert!(m.peak_cm < 1.0, "{m:?}");
    }

    /// an observer that stops 0.5 m short and plays the clip late shows both
    #[test]
    fn a_short_and_late_copy_shows_its_gap_and_its_late_clip() {
        let recording = Recording {
            source: samples(60.0, 0.0, 3.5, run_at),
            observer: samples(60.0, 0.2, 3.5, |t| {
                let mut s = run_at(t - 0.1);
                s.t = t;
                s.pos.z = s.pos.z.max(-6.0);
                if t < 1.3 {
                    s.selection = Some((Clip::Idle, 0.0));
                }
                s
            }),
            path_delay: 0.0,
        };
        let m = measure(&recording);
        assert!((m.latency_ms - 100.0).abs() <= 5.0, "{m:?}");
        assert!(m.pos_max_cm > 40.0, "{m:?}");
        assert!((m.anim_offset_ms - 200.0).abs() <= 20.0, "{m:?}");
    }

    /// an observer that places the avatar only once the source has stopped has too little of its
    /// motion to find the lag, and one with no frames past settling has nothing to measure: both
    /// are not a number, never a perfect score
    #[test]
    fn a_late_or_empty_observer_scores_not_a_number() {
        // the run stops at 1.2 s and stands; the observer places the avatar at 3 s, further past
        // the stop than the longest latency searched
        let stops = |t: f64| run_at(t.min(1.2));
        let source = samples(60.0, 0.0, 3.5, stops);
        let late = measure(&Recording {
            source: source.clone(),
            observer: samples(60.0, 3.0, 3.5, |t| Sample {
                t,
                ..stops(t - 0.1)
            }),
            path_delay: 0.0,
        });
        assert!(
            late.latency_past_network_ms.is_some_and(f64::is_nan),
            "{late:?}"
        );
        let empty = measure(&Recording {
            source,
            observer: samples(60.0, 3.4, 3.5, |t| Sample {
                t,
                ..stops(t - 0.1)
            }),
            path_delay: 0.0,
        });
        assert!(empty.pos_p95_cm.is_nan(), "{empty:?}");
        assert!(empty.yaw_p95_deg.is_nan(), "{empty:?}");
        assert!(empty.peak_cm.is_nan(), "{empty:?}");
        assert!(empty.clip_match.is_nan(), "{empty:?}");
        assert!(empty.weights_p95.is_nan(), "{empty:?}");
    }

    /// a clip that flickers away and back counts both changes as extra: the source's one change to
    /// `Run` is already matched, so the observer's second change to it matches nothing
    #[test]
    fn a_flickering_clip_counts_its_extra_changes() {
        let recording = Recording {
            source: samples(60.0, 0.0, 3.5, run_at),
            observer: samples(60.0, 0.2, 3.5, |t| {
                let mut s = run_at(t - 0.1);
                s.t = t;
                if (2.0..2.1).contains(&t) {
                    s.selection = Some((Clip::Walk, 0.0));
                }
                s
            }),
            path_delay: 0.0,
        };
        let m = measure(&recording);
        assert_eq!(m.missed_changes, 0, "{m:?}");
        assert_eq!(m.extra_changes, 2, "{m:?}");
        assert!(m.anim_offset_ms.abs() <= 20.0, "{m:?}");
    }
}
