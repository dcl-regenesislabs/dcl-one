//! How closely the observer's avatar follows the source's, from a [`Recording`] alone.
//!
//! The observer shows the source late, so the two are compared after a shift: the latency `L` is
//! the shift that best lines the observer's positions up with the source's while it moves (the
//! smallest median distance over shifts up to [`MAX_LATENCY`]). Every other measure compares the
//! observer at `t` with the source at `t - L`.
//!
//! The clip measures compare the observer's clips with a reference: the shifted source's clip
//! selections played on the observer's own frames by the same clip player stand-in ([`Crossfade`]),
//! which is what a receiver that copied the source exactly would show. A clip starts only on a
//! frame, so the reference keeps each frame rate's own steps out of the clip measures, as the jerk
//! tests keep the source's own motion out of the jerks.

use std::collections::BTreeMap;

use bevy::math::Vec3;

use super::{
    rig::{Recording, Sample},
    Clip, Crossfade,
};

/// The longest latency searched, seconds.
const MAX_LATENCY: f64 = 1.5;
const LATENCY_STEP: f64 = 0.005;
/// The source moves for the latency search at this speed or more, m/s.
const MOVING: f32 = 0.5;
/// Observer frames this soon after the avatar is placed are left out, seconds.
const SETTLE: f64 = 0.25;
/// A clip change of the source leaves the frames this close to it out of the clip match, seconds.
const CHANGE_WINDOW: f64 = 0.1;
/// A clip change of the observer matches one of the source's to the same clip, past `L`, within
/// this; each change matches at most one, nearest pairs first.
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
/// A take-off of the source, a jump or an air jump: its vertical speed grows upward by more than
/// this from one frame to the next, m/s. Gravity only slows a climb, and the glider's brake and a
/// landing leave it at zero or below.
const TAKE_OFF: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// The observer's lag behind the source, ms.
    pub latency_ms: f64,
    /// `latency_ms` less the Pulse path's mean network delay over both hops, ms: the sender's
    /// spacing of its sends, the wait for the server's tick, and the receiver's own buffering and
    /// interpolation. `None` when the source never moves; not a number when it moves but the
    /// observer shows too little of that, as when it places the avatar late.
    pub latency_past_network_ms: Option<f64>,
    /// Distance between the observer and the shifted source, cm.
    pub pos_p50_cm: f32,
    pub pos_p95_cm: f32,
    pub pos_max_cm: f32,
    /// Difference of facing, degrees.
    pub yaw_p95_deg: f32,
    /// Difference of the highest point reached, cm, from the shifted source's at the observer's
    /// frames: the worst of the source's rises, each from its start to the next one's, so an air
    /// jump's first apex counts as well as its second.
    pub peak_cm: f32,
    /// Frames whose step, velocity change or turn no smooth motion makes.
    pub jerks: usize,
    /// Share of frames whose dominant clip is the reference's, away from its clip changes.
    pub clip_match: f32,
    /// Total variation distance between the observer's clip weights and the reference's.
    pub weights_p50: f32,
    pub weights_p95: f32,
    /// The largest gap between a clip change of the observer and the reference's, ms.
    pub anim_offset_ms: f64,
    /// Clip changes of the reference the observer never made.
    pub missed_changes: usize,
    /// Clip changes of the observer that match none of the reference's: a clip that flickers.
    pub extra_changes: usize,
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
    let mut best: Option<(f64, f32)> = None;
    for step in 0..=(MAX_LATENCY / LATENCY_STEP) as usize {
        let shift = step as f64 * LATENCY_STEP;
        let mut gaps: Vec<f32> = observer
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
    let latency = best.map_or(recording.path_delay, |(shift, _)| shift);

    // the clip shares on the observer's frames, its own and the reference's, from its first frame
    let all = &recording.observer;
    let observed = play(all.iter().map(|o| (o.t, o.selection)));
    let reference = play(
        all.iter()
            .map(|o| (o.t, source_at(source, o.t - latency).selection)),
    );
    let times: Vec<f64> = observer.iter().map(|o| o.t).collect();
    let (observed, reference) = (&observed[settled..], &reference[settled..]);

    let mut pos = Vec::new();
    let mut yaw = Vec::new();
    let mut weights = Vec::new();
    let (mut matched, mut compared) = (0usize, 0usize);
    let source_changes = changes(&times, reference);
    for (i, o) in observer.iter().enumerate() {
        let s_t = o.t - latency;
        pos.push((o.pos - source_pos(source, s_t)).length() * 100.0);
        yaw.push(angle_deg(o.yaw, source_at(source, s_t).yaw).abs());
        weights.push(weights_distance(&observed[i], &reference[i]));
        let near_change = source_changes
            .iter()
            .any(|(t, _)| (t - o.t).abs() <= CHANGE_WINDOW);
        if !near_change {
            compared += 1;
            matched += usize::from(dominant(&observed[i]) == dominant(&reference[i]));
        }
    }

    // each clip change of the reference, made by the observer: one to one, nearest pairs first
    let observer_changes = changes(&times, observed);
    let mut pairs: Vec<(f64, usize, usize)> = source_changes
        .iter()
        .enumerate()
        .flat_map(|(i, (t, clip))| {
            observer_changes
                .iter()
                .enumerate()
                .filter(move |(_, (_, o_clip))| o_clip == clip)
                .map(move |(j, (o_t, _))| (o_t - t, i, j))
        })
        .filter(|(gap, _, _)| gap.abs() <= CHANGE_SEARCH)
        .collect();
    pairs.sort_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
    let mut source_matched = vec![false; source_changes.len()];
    let mut observer_matched = vec![false; observer_changes.len()];
    let mut anim_offset_ms: f64 = 0.0;
    for (gap, i, j) in pairs {
        if source_matched[i] || observer_matched[j] {
            continue;
        }
        source_matched[i] = true;
        observer_matched[j] = true;
        if gap.abs() * 1000.0 > anim_offset_ms.abs() {
            anim_offset_ms = gap * 1000.0;
        }
    }
    let missed_changes = source_matched.iter().filter(|m| !**m).count();
    let extra_changes = observer_matched.iter().filter(|m| !**m).count();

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
            source_at(source, w[1].t - latency).yaw - source_at(source, w[0].t - latency).yaw;
        let turned = angle_deg(w[1].yaw - w[0].yaw, source_turn).abs() > JERK_TURN;
        jerks += usize::from(jumped || lurched || turned);
    }

    // each rise of the source, from its take-off to the next one's, and the observer's frames over
    // the same stretch, shifted: the highest points of the two compared, worst first
    let climb = |a: &Sample, b: &Sample| (b.pos.y - a.pos.y) / (b.t - a.t) as f32;
    let rises: Vec<f64> = source
        .windows(3)
        .filter(|w| {
            let (before, after) = (climb(&w[0], &w[1]), climb(&w[1], &w[2]));
            after > 0.0 && after - before > TAKE_OFF
        })
        .map(|w| w[1].t)
        .collect();
    let stretch = |o: &Sample| rises.partition_point(|start| *start <= o.t - latency);
    let mut peaks: BTreeMap<usize, (f32, f32)> = BTreeMap::new();
    for o in observer {
        let (observed, own) = peaks
            .entry(stretch(o))
            .or_insert((f32::NEG_INFINITY, f32::NEG_INFINITY));
        *observed = observed.max(o.pos.y);
        *own = own.max(shifted(o.t).y);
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
        pos_p50_cm: quantile(&mut pos, 0.5),
        pos_p95_cm: quantile(&mut pos, 0.95),
        pos_max_cm: quantile(&mut pos, 1.0),
        yaw_p95_deg: quantile(&mut yaw, 0.95),
        peak_cm,
        jerks,
        clip_match: if compared == 0 {
            f32::NAN
        } else {
            matched as f32 / compared as f32
        },
        weights_p50: quantile(&mut weights, 0.5),
        weights_p95: quantile(&mut weights, 0.95),
        anim_offset_ms,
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
