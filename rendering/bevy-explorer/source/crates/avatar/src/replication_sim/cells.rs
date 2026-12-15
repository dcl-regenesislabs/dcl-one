//! The cells: each scenario under each network condition, through the client's own receive path,
//! held to the thresholds a remote avatar should meet. Each cell runs three times, at 60, 30 and
//! 144 observer frames a second with a different draw of the network each, and its worst run
//! counts: the largest of each measure over the runs.
//!
//! Each cell lists the measures the current receiver misses ([`Miss`]), each with its recorded
//! worst value. A cell fails when it misses a measure it does not list by more than its band,
//! meets one it lists by more than that, or lets a listed one move past its recorded value by more
//! than that, up or down, so a regression, an improvement and a fix all show, and each updates the
//! list. A measure within the band of its bar, or of its recorded value, may go either way: a run
//! on another platform can land it on the other side. The band is [`ON_THE_BAR`] of the value; at
//! least [`OBSERVER_FRAME_MS`] for the clip offset, which moves in whole observer frames;
//! [`COUNT_SLACK`] for jerks and extra clip changes; and none for missed clip changes, which are
//! held exactly. Run with `--nocapture` for every cell's numbers ("clip … ahead of" or "behind
//! the body" is `anim_offset_ms`); each cell's `misses […]` is its list as the run recorded it.
//!
//! Every scenario but two stands first, and a standing source sends nothing past its join, so
//! the receiver starts cold once it moves. The `*_from_the_start` cells move from the first frame
//! instead. Every cell prints its lag second by second: how the receiver starts and how far its
//! lag moves before it settles. The lag by second, the position error and the clip offset at the
//! one shift, the velocity jumps, the playback's hard resets and extrapolation and how its playhead
//! moved are printed, not held.

use std::f32::consts::{PI, TAU};

use crate::{foreign_dynamics::PlaybackProbe, self_replica::server::CLOCK_START_MS};

use super::{
    current::CurrentReceiver,
    metrics::{measure, Metrics, Playhead},
    rig::{run, Frames, SOURCE_WALLET},
    source::{Scenario, SourceFrame, SOURCE_FRAME},
    Arrival, Net, Receiver, RemotePose,
};

/// What a cell must meet: under clean conditions ([`Net::clean`]) or poor ones.
struct Bar {
    latency_past_network_ms: f64,
    pos_p50_cm: f64,
    pos_p95_cm: f64,
    yaw_p95_deg: f64,
    peak_cm: f64,
    jerks: f64,
    clip_mismatch_pct: f64,
    weights_p50: f64,
    weights_p95: f64,
    anim_offset_ms: f64,
    extra_changes: f64,
}

const CLEAN: Bar = Bar {
    latency_past_network_ms: 150.0,
    pos_p50_cm: 4.0,
    pos_p95_cm: 10.0,
    yaw_p95_deg: 6.0,
    peak_cm: 5.0,
    jerks: 0.0,
    clip_mismatch_pct: 3.0,
    weights_p50: 0.05,
    weights_p95: 0.25,
    anim_offset_ms: 50.0,
    extra_changes: 0.0,
};

const POOR: Bar = Bar {
    latency_past_network_ms: 170.0,
    pos_p50_cm: f64::INFINITY,
    pos_p95_cm: 25.0,
    yaw_p95_deg: 12.0,
    peak_cm: 10.0,
    jerks: 1.0,
    clip_mismatch_pct: 7.0,
    weights_p50: f64::INFINITY,
    weights_p95: 0.35,
    anim_offset_ms: 80.0,
    extra_changes: 1.0,
};

/// A measure a cell misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Miss {
    Latency,
    PosP50,
    PosP95,
    Yaw,
    Peak,
    Jerks,
    ClipMismatch,
    WeightsP50,
    WeightsP95,
    ClipOffset,
    MissedChanges,
    ExtraChanges,
}

/// The worst of two runs' measures. A measure that is not a number in either run stays one, so
/// [`misses`] still fails it.
fn worst(a: Metrics, b: Metrics) -> Metrics {
    Metrics {
        latency_ms: keep_nan(a.latency_ms, b.latency_ms, f64::max),
        latency_past_network_ms: match (a.latency_past_network_ms, b.latency_past_network_ms) {
            (Some(a), Some(b)) => Some(keep_nan(a, b, f64::max)),
            (a, b) => a.or(b),
        },
        lag_windows_ms: (0..a.lag_windows_ms.len().max(b.lag_windows_ms.len()))
            .map(|i| {
                let (a, b) = (a.lag_windows_ms.get(i), b.lag_windows_ms.get(i));
                match (a, b) {
                    (Some(a), Some(b)) => keep_nan(*a, *b, f64::max),
                    (Some(one), None) | (None, Some(one)) => *one,
                    (None, None) => f64::NAN,
                }
            })
            .collect(),
        pos_p50_cm: keep_nan(a.pos_p50_cm, b.pos_p50_cm, f32::max),
        pos_p95_cm: keep_nan(a.pos_p95_cm, b.pos_p95_cm, f32::max),
        pos_max_cm: keep_nan(a.pos_max_cm, b.pos_max_cm, f32::max),
        pos_p95_at_latency_cm: keep_nan(a.pos_p95_at_latency_cm, b.pos_p95_at_latency_cm, f32::max),
        yaw_p95_deg: keep_nan(a.yaw_p95_deg, b.yaw_p95_deg, f32::max),
        peak_cm: keep_nan(a.peak_cm, b.peak_cm, f32::max),
        jerks: a.jerks.max(b.jerks),
        velocity_jump_p99: keep_nan(a.velocity_jump_p99, b.velocity_jump_p99, f32::max),
        velocity_jump_max: keep_nan(a.velocity_jump_max, b.velocity_jump_max, f32::max),
        hard_resets: a.hard_resets.max(b.hard_resets),
        playhead: a.playhead.worst(b.playhead),
        extrapolating: match (a.extrapolating.is_nan(), b.extrapolating.is_nan()) {
            // a receiver without a playhead has no share to give, which is no miss
            (true, _) => b.extrapolating,
            (_, true) => a.extrapolating,
            _ => a.extrapolating.max(b.extrapolating),
        },
        clip_match: keep_nan(a.clip_match, b.clip_match, f32::min),
        weights_p50: keep_nan(a.weights_p50, b.weights_p50, f32::max),
        weights_p95: keep_nan(a.weights_p95, b.weights_p95, f32::max),
        anim_offset_ms: keep_nan(a.anim_offset_ms, b.anim_offset_ms, further),
        anim_offset_at_latency_ms: keep_nan(
            a.anim_offset_at_latency_ms,
            b.anim_offset_at_latency_ms,
            further,
        ),
        missed_changes: a.missed_changes.max(b.missed_changes),
        extra_changes: a.extra_changes.max(b.extra_changes),
    }
}

/// Whichever of two clip offsets is further from zero.
fn further(a: f64, b: f64) -> f64 {
    if a.abs() >= b.abs() {
        a
    } else {
        b
    }
}

/// `pick` of `a` and `b`, or whichever is not a number: `f32::max` and its kin drop a NaN.
fn keep_nan<T: Copy + Into<f64>>(a: T, b: T, pick: impl Fn(T, T) -> T) -> T {
    if a.into().is_nan() {
        a
    } else if b.into().is_nan() {
        b
    } else {
        pick(a, b)
    }
}

/// How far from its bar or its recorded value, as a share of it, a measure may land either side
/// without failing its cell.
const ON_THE_BAR: f64 = 0.15;
/// The least band of a clip offset, either side: one frame at 30 frames a second, the slowest of
/// [`RUNS`]. The offset moves in whole observer frames, so a clip change that lands one frame
/// earlier or later on another platform stays within it, where 15 % of a few frames is less than
/// one.
const OBSERVER_FRAME_MS: f64 = 1000.0 / 30.0;
/// How far a count of jerks or extra clip changes may land either side of its bar or its recorded
/// value without failing its cell. These counts come from float thresholds on `atan2`, `asin` and
/// `to_euler`, whose last bit can differ between the platforms' maths libraries, so a count on its
/// bar could flip between them. A missed clip change takes no slack: it is a source clip change the
/// observer never makes within a second of it, a discrete event that does not hang on a last bit.
const COUNT_SLACK: f64 = 1.0;

fn is_count(miss: Miss) -> bool {
    matches!(miss, Miss::Jerks | Miss::MissedChanges | Miss::ExtraChanges)
}

/// `limit` for `miss` moved `side` bands: up for 1, down for -1, not at all for 0. A count's limit
/// stops at 0, so a count of 0 meets a bar of 0; a missed clip change's does not move.
fn widen(miss: Miss, limit: f64, side: f64) -> f64 {
    match miss {
        Miss::MissedChanges => limit,
        Miss::Jerks | Miss::ExtraChanges => (limit + side * COUNT_SLACK).max(0.0),
        Miss::ClipOffset => limit + side * (limit * ON_THE_BAR).max(OBSERVER_FRAME_MS),
        _ => limit * (1.0 + side * ON_THE_BAR),
    }
}

/// What `m` misses of `bar` with every limit moved `side` bands ([`widen`]), each with the value
/// held to the limit and its number in words. A measure that is not a number misses.
fn misses(m: &Metrics, bar: &Bar, side: f64) -> Vec<(Miss, f64, String)> {
    measures(m, bar)
        .into_iter()
        .filter(|(miss, value, limit, _)| value.is_nan() || *value > widen(*miss, *limit, side))
        .map(|(miss, value, _, words)| (miss, value, words))
        .collect()
}

/// Each measure of `m`: the value held to `bar`, the limit `bar` sets it and its number in words.
/// Latency is left out when the source never moves.
fn measures(m: &Metrics, bar: &Bar) -> Vec<(Miss, f64, f64, String)> {
    let mut measures = Vec::new();
    let mut add = |miss: Miss, value: f64, limit: f64, words: String| {
        measures.push((miss, value, limit, words));
    };
    if let Some(past) = m.latency_past_network_ms {
        add(
            Miss::Latency,
            past,
            bar.latency_past_network_ms,
            format!("latency {past:.0} ms past the network"),
        );
    }
    let mismatch = (1.0 - f64::from(m.clip_match)) * 100.0;
    let offset = m.anim_offset_ms;
    let side = if offset < 0.0 { "ahead of" } else { "behind" };
    add(
        Miss::PosP50,
        m.pos_p50_cm.into(),
        bar.pos_p50_cm,
        format!("pos p50 {:.1} cm", m.pos_p50_cm),
    );
    add(
        Miss::PosP95,
        m.pos_p95_cm.into(),
        bar.pos_p95_cm,
        format!("pos p95 {:.0} cm", m.pos_p95_cm),
    );
    add(
        Miss::Yaw,
        m.yaw_p95_deg.into(),
        bar.yaw_p95_deg,
        format!("yaw p95 {:.0}°", m.yaw_p95_deg),
    );
    add(
        Miss::Peak,
        m.peak_cm.into(),
        bar.peak_cm,
        format!("jump peak off {:.0} cm", m.peak_cm),
    );
    add(
        Miss::Jerks,
        m.jerks as f64,
        bar.jerks,
        format!("jerks {}", m.jerks),
    );
    add(
        Miss::ClipMismatch,
        mismatch,
        bar.clip_mismatch_pct,
        format!("clip mismatch {mismatch:.0}%"),
    );
    add(
        Miss::WeightsP50,
        m.weights_p50.into(),
        bar.weights_p50,
        format!("weights p50 {:.2}", m.weights_p50),
    );
    add(
        Miss::WeightsP95,
        m.weights_p95.into(),
        bar.weights_p95,
        format!("weights p95 {:.2}", m.weights_p95),
    );
    add(
        Miss::ClipOffset,
        offset.abs(),
        bar.anim_offset_ms,
        format!("clip {:.0} ms {side} the body", offset.abs()),
    );
    add(
        Miss::MissedChanges,
        m.missed_changes as f64,
        0.0,
        format!("clip changes missed {}", m.missed_changes),
    );
    add(
        Miss::ExtraChanges,
        m.extra_changes as f64,
        bar.extra_changes,
        format!("extra clip changes {}", m.extra_changes),
    );
    measures
}

fn report(m: &Metrics) -> String {
    let windows: Vec<String> = m
        .lag_windows_ms
        .iter()
        .map(|lag| {
            if lag.is_nan() {
                "-".to_owned()
            } else {
                format!("{lag:.0}")
            }
        })
        .collect();
    let p = &m.playhead;
    let playhead = format!(
        "playhead {:.1} s in motion: slowed {:.1}% ({:.1}% at its lowest rate), \
         sped up {:.1}% ({:.1}% at its highest), {:.2}% off rate 1 on average, \
         {:.1}% over 2% off, at most {:.1}% off, largest change in a frame {:.2}%, \
         {} stretches off rate 1 (longest {:.2} s), \
         jumps {} starting / {} other / {} far",
        p.moving_secs,
        p.slowed * 100.0,
        p.slowest * 100.0,
        p.sped_up * 100.0,
        p.fastest * 100.0,
        p.off_rate * 100.0,
        p.well_off * 100.0,
        p.peak_off * 100.0,
        p.largest_step * 100.0,
        p.stretches,
        p.longest_stretch_secs,
        p.jumps_starting,
        p.jumps_other,
        p.jumps_far,
    );
    format!(
        "latency {:.0} ms ({} past the network), lag by second [{}] ms, \
         pos p50/p95/max {:.1}/{:.1}/{:.1} cm, pos p95 at the latency {:.1} cm, \
         yaw p95 {:.1}°, peak {:.1} cm, jerks {}, velocity jump p99/max {:.2}/{:.2} m/s, \
         hard resets {}, {playhead}, extrapolating {:.1}%, clip match {:.1}%, \
         weights p50/p95 {:.2}/{:.2}, anim offset {:.0} ms ({:.0} ms at the latency), \
         missed changes {}, extra changes {}",
        m.latency_ms,
        m.latency_past_network_ms
            .map_or("-".to_owned(), |past| format!("{past:.0} ms")),
        windows.join(" "),
        m.pos_p50_cm,
        m.pos_p95_cm,
        m.pos_max_cm,
        m.pos_p95_at_latency_cm,
        m.yaw_p95_deg,
        m.peak_cm,
        m.jerks,
        m.velocity_jump_p99,
        m.velocity_jump_max,
        m.hard_resets,
        m.extrapolating * 100.0,
        m.clip_match * 100.0,
        m.weights_p50,
        m.weights_p95,
        m.anim_offset_ms,
        m.anim_offset_at_latency_ms,
        m.missed_changes,
        m.extra_changes,
    )
}

/// The worst of the cell's runs, through `receiver`.
fn measure_cell<R: Receiver>(
    scenario: &Scenario,
    net: &Net,
    runs: &[(u64, Frames)],
    receiver: impl Fn() -> R,
) -> Metrics {
    runs.iter()
        .map(|(seed, frames)| measure(&run(scenario, net, *frames, *seed, &mut receiver())))
        .reduce(worst)
        .expect("a cell has runs")
}

fn bar(net: &Net) -> &'static Bar {
    if net.clean() {
        &CLEAN
    } else {
        &POOR
    }
}

/// How a cell's measures stand against its bar and the misses it lists.
#[derive(Debug)]
struct Verdict {
    /// Missed by more than the band, and not listed.
    new: Vec<Miss>,
    /// Listed, and met by more than the band.
    fixed: Vec<Miss>,
    /// Listed, and grown past its recorded value by more than the band, or no longer a number.
    worse: Vec<Miss>,
    /// Listed, still missed by more than the band, and fallen below its recorded value by more
    /// than the band. A listed measure that falls within the band of its bar is on the bar.
    improved: Vec<Miss>,
    /// Within the band of the bar, either way.
    on_the_bar: Vec<Miss>,
}

impl Verdict {
    fn passes(&self) -> bool {
        self.new.is_empty()
            && self.fixed.is_empty()
            && self.worse.is_empty()
            && self.improved.is_empty()
    }
}

/// `m` against `bar`, for a cell that lists `expected`: each listed miss with its recorded worst
/// value.
fn judge(m: &Metrics, bar: &Bar, expected: &[(Miss, f64)]) -> Verdict {
    let clearly_missed = misses(m, bar, 1.0);
    let nearly_missed = misses(m, bar, -1.0);
    let listed = |miss: &Miss| expected.iter().find(|(listed, _)| listed == miss);
    let nearly = |miss: &Miss| nearly_missed.iter().any(|(nearly, _, _)| nearly == miss);
    let clearly = |miss: &Miss| clearly_missed.iter().any(|(missed, _, _)| missed == miss);
    let measures = measures(m, bar);
    let value = |miss: &Miss| {
        measures
            .iter()
            .find(|(measure, _, _, _)| measure == miss)
            .map(|(_, value, _, _)| *value)
    };
    Verdict {
        new: clearly_missed
            .iter()
            .map(|(miss, _, _)| *miss)
            .filter(|miss| listed(miss).is_none())
            .collect(),
        fixed: expected
            .iter()
            .map(|(miss, _)| *miss)
            .filter(|miss| !nearly(miss))
            .collect(),
        worse: nearly_missed
            .iter()
            .filter(|(miss, value, _)| {
                listed(miss).is_some_and(|(_, recorded)| {
                    (value.is_nan() && !recorded.is_nan()) || *value > widen(*miss, *recorded, 1.0)
                })
            })
            .map(|(miss, _, _)| *miss)
            .collect(),
        improved: expected
            .iter()
            .filter(|(miss, recorded)| {
                clearly(miss)
                    && value(miss).is_some_and(|value| value < widen(*miss, *recorded, -1.0))
            })
            .map(|(miss, _)| *miss)
            .collect(),
        on_the_bar: nearly_missed
            .iter()
            .map(|(miss, _, _)| *miss)
            .filter(|miss| !clearly(miss))
            .collect(),
    }
}

/// A miss as a cell lists it: its measure and its value, as Rust.
fn listed_miss(miss: Miss, value: f64) -> String {
    if value.is_nan() {
        format!("{miss:?}(f64::NAN)")
    } else if is_count(miss) {
        format!("{miss:?}({value:.1})")
    } else {
        // three significant figures, well inside the band, and a float literal
        let decimals = (2 - value.abs().log10().floor() as i32).max(1) as usize;
        format!("{miss:?}({value:.decimals$})")
    }
}

/// Runs the cell `name` through the current receiver and prints its line: what it misses, as a
/// cell lists it and in words, and its report. Returns its measures and the misses in words.
fn print_cell(
    name: &str,
    scenario: &Scenario,
    net: &Net,
    runs: &[(u64, Frames)],
) -> (Metrics, String) {
    let m = measure_cell(scenario, net, runs, || {
        let receiver = CurrentReceiver::new(SOURCE_WALLET);
        if scenario.clips_over_pulse {
            receiver.with_pulse_clips()
        } else {
            receiver
        }
    });
    let bar = bar(net);
    let mut missed = misses(&m, bar, 0.0);
    missed.sort_by_key(|(miss, _, _)| *miss);
    let list: Vec<String> = missed
        .iter()
        .map(|(miss, value, _)| listed_miss(*miss, *value))
        .collect();
    let words: Vec<&str> = missed.iter().map(|(_, _, words)| words.as_str()).collect();
    let (list, words) = (list.join(", "), words.join(", "));
    println!(
        "cell {name} | {} | {} | misses [{list}] | {words} | on the bar {:?} | {}",
        scenario.name,
        net.name,
        judge(&m, bar, &[]).on_the_bar,
        report(&m)
    );
    (m, words)
}

/// Hold the cell `name` through the current receiver: it misses `expected`, each within the band
/// of its recorded value, and nothing else, but for measures within the band of their bar.
fn hold(
    name: &str,
    scenario: Scenario,
    net: Net,
    runs: &[(u64, Frames)],
    expected: &[(Miss, f64)],
) {
    let (m, words) = print_cell(name, &scenario, &net, runs);
    let verdict = judge(&m, bar(&net), expected);
    assert!(
        verdict.passes(),
        "new misses {:?}, fixed {:?}, worse than listed {:?}, better than listed {:?}; \
         misses: {words}",
        verdict.new,
        verdict.fixed,
        verdict.worse,
        verdict.improved
    );
}

const RUNS: [(u64, Frames); 3] = [
    (1, Frames::at(60.0)),
    (2, Frames::at(30.0)),
    (3, Frames::at(144.0)),
];

/// N0's clean link from a sender that renders 15 frames a second: it sends every 133 ms, on its
/// first frame 100 ms after the last, so its states meet the server's 50 ms tick at three phases
/// in turn and wait up to 33 ms longer for it from one state to the next. Every other cell's
/// sender sends every 100 ms and meets the tick at one phase throughout.
const DRIFTING_SENDER: Net = Net {
    name: "N0 clean, a state every 133 ms",
    // a frame time of 59 ms falls on every fourth of the source's frames
    sender_fps: Some((17.0, 17.0)),
    ..Net::N0
};

/// How many times over a looped cell plays its scenario's script.
const LOOPS: usize = 10;

/// Prints the cell `name` with its scenario's script played [`LOOPS`] times over, and holds it to
/// nothing. A stall the conditions set once comes again in every play.
fn print_looped(name: &str, scenario: Scenario, net: Net) {
    let net = Net {
        observer_stall_every_ms: net
            .observer_stall_every_ms
            .or(net.observer_stall.map(|_| scenario.duration * 1000.0)),
        ..net
    };
    print_cell(name, &scenario.repeated(LOOPS), &net, &RUNS);
}

/// Each cell is a test that holds it, and under `looped` an ignored test of the same name that
/// prints it with its script played [`LOOPS`] times over: the report of a long session, which
/// takes ten times as long to run.
macro_rules! cells {
    ($($(#[$attr:meta])* $name:ident: $scenario:expr, $net:expr
        => [$($miss:ident($worst:expr)),*];)*) => {
        $(
            #[test]
            $(#[$attr])*
            fn $name() {
                hold(stringify!($name), $scenario, $net, &RUNS, &[$((Miss::$miss, $worst)),*]);
            }
        )*

        mod looped {
            use super::*;

            $(
                #[test]
                #[ignore = "a report of a long session: run it by name"]
                $(#[$attr])*
                fn $name() {
                    print_looped(stringify!($name), $scenario, $net);
                }
            )*
        }
    };
}

cells! {
    walk_clean: Scenario::walk(), Net::N0 => [WeightsP95(0.333), ClipOffset(183.3)];
    walk_n1: Scenario::walk(), Net::N1 => [Latency(220.0), WeightsP95(0.347), ClipOffset(200.0)];
    walk_n2: Scenario::walk(), Net::N2 => [WeightsP95(0.375), ClipOffset(200.0)];
    walk_n3: Scenario::walk(), Net::N3 => [Latency(245.0), WeightsP95(0.458), ClipOffset(183.3), MissedChanges(1.0)];
    walk_n4: Scenario::walk(), Net::N4 => [Latency(205.0), PosP95(43.6), ClipOffset(173.6)];
    walk_n6: Scenario::walk(), Net::N6 => [WeightsP95(0.375), ClipOffset(200.0)];

    jog_clean: Scenario::jog_start_stop(false), Net::N0 => [Latency(185.0), WeightsP95(0.434), ClipOffset(333.3), MissedChanges(1.0)];
    jog_n1: Scenario::jog_start_stop(false), Net::N1 => [Latency(160.0), WeightsP95(0.434), ClipOffset(291.7)];
    jog_n2: Scenario::jog_start_stop(false), Net::N2 => [Latency(220.0), WeightsP95(0.542), ClipOffset(333.3), MissedChanges(1.0)];
    jog_n3: Scenario::jog_start_stop(false), Net::N3 => [Latency(205.0), WeightsP95(0.500), ClipOffset(305.6)];
    jog_n4: Scenario::jog_start_stop(false), Net::N4 => [Latency(220.0), PosP95(155.6), WeightsP95(0.458), ClipOffset(333.3), MissedChanges(1.0)];
    jog_n6: Scenario::jog_start_stop(false), Net::N6 => [PosP95(77.3), WeightsP95(0.458), ClipOffset(283.3)];

    jog_scene_clean: Scenario::jog_start_stop(true), Net::N0 => [Latency(185.0), WeightsP95(0.410), ClipOffset(145.8)];
    jog_scene_n1: Scenario::jog_start_stop(true), Net::N1 => [Latency(175.0), WeightsP95(0.333), ClipOffset(133.3)];
    jog_scene_n2: Scenario::jog_start_stop(true), Net::N2 => [ClipOffset(138.9)];
    jog_scene_n3: Scenario::jog_start_stop(true), Net::N3 => [Latency(200.0), WeightsP95(0.500), ClipOffset(200.0)];
    jog_scene_n4: Scenario::jog_start_stop(true), Net::N4 => [Latency(215.0), PosP95(172.8), WeightsP95(0.417), ClipOffset(116.7)];
    jog_scene_n5_livekit_late: Scenario::jog_start_stop(true), Net::N5_LIVEKIT_LATE => [Latency(160.0), ClipOffset(104.2)];
    jog_scene_n5_pulse_late: Scenario::jog_start_stop(true), Net::N5_PULSE_LATE => [Latency(175.0), ClipMismatch(5.60), WeightsP95(0.757), ClipOffset(284.7)];
    jog_scene_n6: Scenario::jog_start_stop(true), Net::N6 => [ClipOffset(208.3)];

    jog_scene_pulse_clean: Scenario::jog_start_stop(true).over_pulse(), Net::N0 => [Latency(185.0)];
    jog_scene_pulse_n1: Scenario::jog_start_stop(true).over_pulse(), Net::N1 => [Latency(160.0)];
    jog_scene_pulse_n2: Scenario::jog_start_stop(true).over_pulse(), Net::N2 => [WeightsP95(0.625), ClipOffset(283.3)];
    jog_scene_pulse_n3: Scenario::jog_start_stop(true).over_pulse(), Net::N3 => [Latency(190.0), ClipOffset(200.0)];
    jog_scene_pulse_n4: Scenario::jog_start_stop(true).over_pulse(), Net::N4 => [Latency(200.0), PosP95(207.5)];
    jog_scene_pulse_n5_livekit_late: Scenario::jog_start_stop(true).over_pulse(), Net::N5_LIVEKIT_LATE => [Latency(160.0)];
    jog_scene_pulse_n5_pulse_late: Scenario::jog_start_stop(true).over_pulse(), Net::N5_PULSE_LATE => [Latency(175.0)];
    jog_scene_pulse_n6: Scenario::jog_start_stop(true).over_pulse(), Net::N6 => [Latency(175.0), PosP95(75.2)];

    start_after_standing_clean: Scenario::start_after_standing(), Net::N0 => [Latency(185.0), WeightsP95(0.375), ClipOffset(333.3), MissedChanges(1.0)];
    start_after_standing_n1: Scenario::start_after_standing(), Net::N1 => [Latency(160.0), WeightsP95(0.375), ClipOffset(333.3), MissedChanges(1.0)];
    start_after_standing_n2: Scenario::start_after_standing(), Net::N2 => [Latency(180.0), ClipMismatch(11.8), WeightsP95(0.583), ClipOffset(300.0), MissedChanges(1.0)];
    start_after_standing_n3: Scenario::start_after_standing(), Net::N3 => [Latency(200.0), WeightsP95(0.444), ClipOffset(333.3), MissedChanges(1.0)];
    start_after_standing_n6: Scenario::start_after_standing(), Net::N6 => [Latency(175.0), WeightsP95(0.389), ClipOffset(300.0), MissedChanges(1.0)];

    reverse_clean: Scenario::reverse(), Net::N0 => [Latency(185.0), ClipMismatch(6.47), WeightsP95(0.511), ClipOffset(333.3), MissedChanges(1.0)];
    reverse_n1: Scenario::reverse(), Net::N1 => [Latency(160.0), ClipMismatch(9.27), WeightsP95(0.540), ClipOffset(300.0), ExtraChanges(2.0)];
    reverse_n2: Scenario::reverse(), Net::N2 => [ClipMismatch(10.1), WeightsP95(0.583), ClipOffset(300.0), MissedChanges(1.0)];
    reverse_n3: Scenario::reverse(), Net::N3 => [Latency(185.0), ClipMismatch(8.44), WeightsP95(0.542), ClipOffset(316.7), MissedChanges(1.0)];
    reverse_n6: Scenario::reverse(), Net::N6 => [PosP95(118.4), ClipMismatch(8.21), WeightsP95(0.583), ClipOffset(333.3)];

    zigzag_clean: Scenario::zigzag(), Net::N0 => [Latency(185.0), Yaw(6.52), ClipMismatch(3.01), WeightsP95(0.500), ClipOffset(333.3), MissedChanges(1.0)];
    zigzag_n1: Scenario::zigzag(), Net::N1 => [Latency(160.0), Yaw(7.94), ClipMismatch(3.03), WeightsP95(0.462), ClipOffset(300.0)];
    zigzag_n2: Scenario::zigzag(), Net::N2 => [Yaw(16.7), WeightsP95(0.542), ClipOffset(300.0), MissedChanges(1.0)];
    zigzag_n3: Scenario::zigzag(), Net::N3 => [Latency(205.0), Yaw(22.0), WeightsP95(0.542), ClipOffset(316.7), MissedChanges(1.0)];
    zigzag_n6: Scenario::zigzag(), Net::N6 => [PosP95(73.9), Yaw(41.7), WeightsP95(0.479), ClipOffset(291.7)];

    jog_from_the_start_clean: Scenario::jog_from_the_start(), Net::N0 => [Latency(185.0), ClipMismatch(5.85), WeightsP95(0.521), ClipOffset(333.3), MissedChanges(1.0)];
    jog_from_the_start_n1: Scenario::jog_from_the_start(), Net::N1 => [Latency(160.0), ClipMismatch(6.01), WeightsP95(0.542), ClipOffset(291.7)];
    jog_from_the_start_n2: Scenario::jog_from_the_start(), Net::N2 => [ClipMismatch(8.13), WeightsP95(0.903), ClipOffset(466.7), MissedChanges(1.0)];
    walk_from_the_start_clean: Scenario::walk_from_the_start(), Net::N0 => [WeightsP95(0.458), ClipOffset(183.3), MissedChanges(1.0)];

    walk_drifting_sender: Scenario::walk(), DRIFTING_SENDER => [WeightsP95(0.417), ClipOffset(233.3)];
    jog_drifting_sender: Scenario::jog_start_stop(false), DRIFTING_SENDER => [Latency(195.0), WeightsP95(0.417), ClipOffset(266.7)];

    stand_clean: Scenario::stand(), Net::N0 => [];
    stand_n2: Scenario::stand(), Net::N2 => [];
    stand_n4: Scenario::stand(), Net::N4 => [];

    jump_standing_clean: Scenario::jump_standing(), Net::N0 => [Latency(210.0), Jerks(1.0)];
    jump_standing_n1: Scenario::jump_standing(), Net::N1 => [Latency(205.0), ClipOffset(66.7)];
    jump_standing_n2: Scenario::jump_standing(), Net::N2 => [Latency(235.0)];
    jump_standing_n3: Scenario::jump_standing(), Net::N3 => [Latency(215.0)];
    jump_standing_n6: Scenario::jump_standing(), Net::N6 => [Latency(200.0)];

    jump_running_clean: Scenario::jump_running(false), Net::N0 => [Latency(180.0), ClipMismatch(3.78), WeightsP95(0.521), ClipOffset(291.7)];
    jump_running_n1: Scenario::jump_running(false), Net::N1 => [Latency(160.0), ClipMismatch(3.62), WeightsP95(0.503), ClipOffset(270.8)];
    jump_running_n2: Scenario::jump_running(false), Net::N2 => [Latency(185.0), WeightsP95(0.583), ClipOffset(316.7), MissedChanges(1.0)];
    jump_running_n3: Scenario::jump_running(false), Net::N3 => [Latency(185.0), Peak(11.7), ClipMismatch(9.09), WeightsP95(0.590), ClipOffset(266.7), MissedChanges(1.0)];
    jump_running_n6: Scenario::jump_running(false), Net::N6 => [Latency(175.0), PosP95(79.9), WeightsP95(0.514), ClipOffset(270.8)];

    jump_running_scene_clean: Scenario::jump_running(true), Net::N0 => [Latency(180.0), WeightsP95(0.514), ClipOffset(145.8)];
    jump_running_scene_n1: Scenario::jump_running(true), Net::N1 => [Latency(160.0), WeightsP95(0.417), ClipOffset(133.3)];
    jump_running_scene_n2: Scenario::jump_running(true), Net::N2 => [Peak(13.9), WeightsP95(0.618), ClipOffset(138.9)];
    jump_running_scene_n5_livekit_late: Scenario::jump_running(true), Net::N5_LIVEKIT_LATE => [Latency(160.0), WeightsP95(0.500), ClipOffset(133.3)];
    jump_running_scene_n5_pulse_late: Scenario::jump_running(true), Net::N5_PULSE_LATE => [Latency(170.0), ClipMismatch(15.5), WeightsP95(1.00), ClipOffset(284.7)];

    jump_running_scene_pulse_clean: Scenario::jump_running(true).over_pulse(), Net::N0 => [Latency(180.0)];
    jump_running_scene_pulse_n1: Scenario::jump_running(true).over_pulse(), Net::N1 => [Latency(160.0)];
    jump_running_scene_pulse_n2: Scenario::jump_running(true).over_pulse(), Net::N2 => [Latency(175.0), WeightsP95(0.625)];
    jump_running_scene_pulse_n5_livekit_late: Scenario::jump_running(true).over_pulse(), Net::N5_LIVEKIT_LATE => [Latency(160.0)];
    jump_running_scene_pulse_n5_pulse_late: Scenario::jump_running(true).over_pulse(), Net::N5_PULSE_LATE => [Latency(170.0)];

    double_jump_clean: Scenario::double_jump(), Net::N0 => [Latency(170.0), Peak(15.3), Jerks(1.0), WeightsP95(0.694), ClipOffset(145.8)];
    double_jump_n1: Scenario::double_jump(), Net::N1 => [Latency(170.0), Peak(9.00), Jerks(3.0), WeightsP95(0.667), ClipOffset(133.3)];
    double_jump_n2: Scenario::double_jump(), Net::N2 => [Jerks(3.0), ClipMismatch(8.82), WeightsP95(1.00), ClipOffset(138.9), MissedChanges(2.0)];
    double_jump_n3: Scenario::double_jump(), Net::N3 => [Latency(225.0), Peak(15.6), WeightsP95(0.667), ClipOffset(166.7)];

    glide_clean: Scenario::glide(), Net::N0 => [Latency(165.0), Peak(15.3), Jerks(1.0), WeightsP95(0.556), ClipOffset(145.8)];
    glide_n1: Scenario::glide(), Net::N1 => [Latency(175.0), Peak(9.00), Jerks(2.0), WeightsP95(0.667), ClipOffset(133.3)];
    glide_n2: Scenario::glide(), Net::N2 => [Latency(180.0), Jerks(3.0), WeightsP95(1.00), ClipOffset(166.7), MissedChanges(1.0)];
    glide_n3: Scenario::glide(), Net::N3 => [Latency(195.0), Peak(15.6), Jerks(2.0), WeightsP95(0.667), ClipOffset(166.7)];
    glide_n4: Scenario::glide(), Net::N4 => [Latency(190.0), PosP95(168.4), WeightsP95(0.667), ClipOffset(133.3)];
}

fn every_scenario() -> [Scenario; 14] {
    [
        Scenario::jog_from_the_start(),
        Scenario::walk_from_the_start(),
        Scenario::walk(),
        Scenario::jog_start_stop(false),
        Scenario::jog_start_stop(true),
        Scenario::start_after_standing(),
        Scenario::reverse(),
        Scenario::zigzag(),
        Scenario::stand(),
        Scenario::jump_standing(),
        Scenario::jump_running(false),
        Scenario::jump_running(true),
        Scenario::double_jump(),
        Scenario::glide(),
    ]
}

/// A jog seen at 60 frames a second with a 200 ms frame every second.
const HICCUPS: Frames = Frames {
    fps: 60.0,
    hiccup: Some((1.0, 0.2)),
};

/// The N1 jog, seen through frame hiccups.
#[test]
fn jog_n1_with_frame_hiccups() {
    hold(
        "jog_n1_with_frame_hiccups",
        Scenario::jog_start_stop(false),
        Net::N1,
        &[(4, HICCUPS), (5, HICCUPS)],
        &[
            (Miss::Latency, 170.0),
            (Miss::ClipMismatch, 4.10),
            (Miss::WeightsP95, 0.500),
            (Miss::ClipOffset, 283.3),
            (Miss::ExtraChanges, 1.0),
        ],
    );
}

/// A receiver that shows the source exactly, a fixed time late, whatever arrives: its pose and
/// clip at each frame are the source's at that frame less the delay, and its playhead the server
/// time of that moment.
struct ExactCopy {
    frames: Vec<SourceFrame>,
    delay: f64,
    /// The server time of the source's first frame, seconds: the server's clock start and the
    /// sender's hop.
    server_zero: f64,
}

impl Receiver for ExactCopy {
    fn receive(&mut self, _at: f64, _arrival: Arrival) {}

    fn frame(&mut self, now: f64) -> Option<RemotePose> {
        let t = now - self.delay;
        if t < 0.0 {
            return None;
        }
        // the source's frames are where the rig puts them, and it stands as it ended past them
        let at = |i: usize| i as f64 * SOURCE_FRAME;
        let last = self.frames.len() - 1;
        let i = (0..=last).take_while(|i| at(*i) <= t).last().unwrap_or(0);
        let (a, b) = (&self.frames[i], &self.frames[(i + 1).min(last)]);
        let along = if i == last {
            0.0
        } else {
            ((t - at(i)) / SOURCE_FRAME) as f32
        };
        let turn = (b.yaw - a.yaw + PI).rem_euclid(TAU) - PI;
        Some(RemotePose {
            pos: a.pos.lerp(b.pos, along),
            yaw: a.yaw + turn * along,
            anim: Some((a.clip, a.transition)),
            playback: Some(PlaybackProbe {
                target_delay: self.delay,
                t_play: Some(self.server_zero + t),
                rate: Some(1.0),
                hard_reset: false,
                extrapolating: Some(false),
                correction: Some(0.0),
                buffered: 0,
                far_tier: false,
                newest_server_secs: None,
            }),
        })
    }
}

/// A receiver that copies the source exactly scores next to nothing on every scenario at every
/// frame rate: its lag, and no position, peak, facing or clip error, jerk or clip change of its own
/// beyond one frame. The measures count only what a receiver adds, never what the source does
/// itself or what the frame rate makes of it.
#[test]
fn an_exact_copy_scores_next_to_nothing() {
    let delay = Net::N0.pulse_delay() + 0.1;
    let runs = [
        (1, Frames::at(60.0)),
        (2, Frames::at(30.0)),
        (3, Frames::at(144.0)),
        (4, HICCUPS),
    ];
    for scenario in every_scenario() {
        for (seed, frames) in runs {
            let mut copy = ExactCopy {
                frames: scenario.frames.clone(),
                delay,
                server_zero: (CLOCK_START_MS + Net::N0.pulse.one_way_ms) / 1000.0,
            };
            let m = measure(&run(&scenario, &Net::N0, frames, seed, &mut copy));
            let frame_ms = 1000.0 / frames.fps;
            // a source that never moves has no lag to find
            let lag_found =
                m.latency_past_network_ms.is_none() || (m.latency_ms - delay * 1000.0).abs() <= 1.0;
            let near_zero = lag_found
                && m.pos_p95_cm <= 0.1
                && m.pos_max_cm <= 0.1
                && m.peak_cm <= 0.1
                && m.yaw_p95_deg <= 0.1
                && m.jerks == 0
                && m.velocity_jump_max <= 0.01
                && m.lag_windows_ms
                    .iter()
                    .all(|lag| (lag - delay * 1000.0).abs() <= 1.0)
                && m.clip_match >= 0.999
                && m.weights_p95 <= 0.01
                && m.anim_offset_ms.abs() <= frame_ms
                && m.missed_changes == 0
                && m.extra_changes == 0;
            assert!(
                near_zero,
                "{} at {} fps: {}",
                scenario.name,
                frames.fps,
                report(&m)
            );
        }
    }
}

/// Measures that meet the clean bar, every one.
fn meets_the_clean_bar() -> Metrics {
    Metrics {
        latency_ms: 100.0,
        latency_past_network_ms: Some(50.0),
        lag_windows_ms: vec![100.0],
        pos_p50_cm: 1.0,
        pos_p95_cm: 2.0,
        pos_max_cm: 3.0,
        pos_p95_at_latency_cm: 2.0,
        yaw_p95_deg: 1.0,
        peak_cm: 1.0,
        jerks: 0,
        velocity_jump_p99: 0.0,
        velocity_jump_max: 0.0,
        hard_resets: 0,
        playhead: Playhead::default(),
        extrapolating: 0.0,
        clip_match: 1.0,
        weights_p50: 0.0,
        weights_p95: 0.0,
        anim_offset_ms: 10.0,
        anim_offset_at_latency_ms: 10.0,
        missed_changes: 0,
        extra_changes: 0,
    }
}

/// A measure that is not a number in one run stays one in the cell's worst, whichever run it
/// comes from, and fails the cell.
#[test]
fn the_worst_of_runs_keeps_a_measure_that_is_not_a_number() {
    let finite = meets_the_clean_bar();
    let broken = Metrics {
        latency_past_network_ms: Some(f64::NAN),
        pos_p95_cm: f32::NAN,
        clip_match: f32::NAN,
        anim_offset_ms: f64::NAN,
        ..finite.clone()
    };
    for m in [
        worst(finite.clone(), broken.clone()),
        worst(broken, finite.clone()),
    ] {
        assert!(m.latency_past_network_ms.is_some_and(f64::is_nan), "{m:?}");
        assert!(m.pos_p95_cm.is_nan(), "{m:?}");
        assert!(m.clip_match.is_nan(), "{m:?}");
        assert!(m.anim_offset_ms.is_nan(), "{m:?}");
        let missed: Vec<Miss> = misses(&m, &CLEAN, 0.0)
            .into_iter()
            .map(|(miss, _, _)| miss)
            .collect();
        assert!(missed.contains(&Miss::PosP95), "{missed:?}");
    }
    assert!(misses(&worst(finite.clone(), finite), &CLEAN, 0.0).is_empty());
}

/// A measure a cell lists may not grow past its recorded value by more than the band, or by more
/// than one for a count, nor stop being a number.
#[test]
fn a_listed_miss_worse_than_recorded_fails_its_cell() {
    let listed = [(Miss::Jerks, 3.0), (Miss::ClipOffset, 100.0)];
    let held = Metrics {
        jerks: 4,
        anim_offset_ms: -110.0,
        ..meets_the_clean_bar()
    };
    let verdict = judge(&held, &CLEAN, &listed);
    assert!(verdict.passes(), "{verdict:?}");
    let worse = Metrics {
        jerks: 5,
        anim_offset_ms: -140.0,
        ..held.clone()
    };
    let verdict = judge(&worse, &CLEAN, &listed);
    assert_eq!(
        verdict.worse,
        [Miss::Jerks, Miss::ClipOffset],
        "{verdict:?}"
    );
    assert!(!verdict.passes());
    let broken = Metrics {
        anim_offset_ms: f64::NAN,
        ..held
    };
    assert_eq!(judge(&broken, &CLEAN, &listed).worse, [Miss::ClipOffset]);
}

/// A count of jerks or extra clip changes within one of its bar may go either way: one past it is
/// no new miss, two are, and a listed count fixes only once it is below its bar, or at 0 for a bar
/// of 0.
#[test]
fn a_count_within_one_of_its_bar_may_go_either_way() {
    let jerks = |jerks| Metrics {
        jerks,
        ..meets_the_clean_bar()
    };
    let verdict = judge(&jerks(1), &CLEAN, &[]);
    assert!(verdict.passes(), "{verdict:?}");
    assert!(verdict.on_the_bar.contains(&Miss::Jerks), "{verdict:?}");
    assert_eq!(judge(&jerks(2), &CLEAN, &[]).new, [Miss::Jerks]);
    // the poor bar allows one jerk
    let listed = [(Miss::Jerks, 2.0)];
    assert!(judge(&jerks(1), &POOR, &listed).passes());
    assert_eq!(judge(&jerks(0), &POOR, &listed).fixed, [Miss::Jerks]);
    // the clean bar allows none, so a listed count fixes at 0 and holds at 1
    let listed = [
        (Miss::Jerks, 1.0),
        (Miss::MissedChanges, 1.0),
        (Miss::ExtraChanges, 1.0),
    ];
    let verdict = judge(&meets_the_clean_bar(), &CLEAN, &listed);
    assert_eq!(
        verdict.fixed,
        [Miss::Jerks, Miss::MissedChanges, Miss::ExtraChanges],
        "{verdict:?}"
    );
    let one = Metrics {
        jerks: 1,
        missed_changes: 1,
        extra_changes: 1,
        ..meets_the_clean_bar()
    };
    let verdict = judge(&one, &CLEAN, &listed);
    assert!(verdict.passes(), "{verdict:?}");
    // as the jog lists its jerks
    assert_eq!(
        judge(&meets_the_clean_bar(), &CLEAN, &[(Miss::Jerks, 8.0)]).fixed,
        [Miss::Jerks]
    );
}

/// A measure a cell lists may not fall below its recorded value by more than the band, or by more
/// than one for a count, while it still misses its bar by more than the band: the list then holds
/// it to the better value.
#[test]
fn a_listed_miss_better_than_recorded_fails_its_cell() {
    let listed = [(Miss::PosP95, 267.9), (Miss::Jerks, 8.0)];
    let held = Metrics {
        pos_p95_cm: 240.0,
        jerks: 7,
        ..meets_the_clean_bar()
    };
    let verdict = judge(&held, &POOR, &listed);
    assert!(verdict.passes(), "{verdict:?}");
    let better = Metrics {
        pos_p95_cm: 30.0,
        jerks: 6,
        ..held.clone()
    };
    let verdict = judge(&better, &POOR, &listed);
    assert_eq!(verdict.improved, [Miss::PosP95, Miss::Jerks], "{verdict:?}");
    assert!(verdict.fixed.is_empty(), "{verdict:?}");
    assert!(!verdict.passes());
}

/// A listed measure that falls within the band of its bar may go either way, however far below its
/// recorded value: it is on the bar, neither fixed nor better than listed.
#[test]
fn a_listed_miss_that_falls_onto_its_bar_holds() {
    let listed = [(Miss::PosP95, 267.9)];
    let on_the_bar = Metrics {
        pos_p95_cm: 24.0,
        ..meets_the_clean_bar()
    };
    let verdict = judge(&on_the_bar, &POOR, &listed);
    assert!(verdict.passes(), "{verdict:?}");
    assert_eq!(verdict.on_the_bar, [Miss::PosP95], "{verdict:?}");
}

/// A missed clip change is held exactly: one the cell does not list is a new miss, and a listed
/// count that moves by one is worse, better or fixed.
#[test]
fn a_missed_clip_change_is_held_exactly() {
    let missed = |missed_changes| Metrics {
        missed_changes,
        ..meets_the_clean_bar()
    };
    assert_eq!(judge(&missed(1), &CLEAN, &[]).new, [Miss::MissedChanges]);
    let listed = [(Miss::MissedChanges, 1.0)];
    assert!(judge(&missed(1), &CLEAN, &listed).passes());
    assert_eq!(
        judge(&missed(2), &CLEAN, &listed).worse,
        [Miss::MissedChanges]
    );
    assert_eq!(
        judge(&missed(0), &CLEAN, &listed).fixed,
        [Miss::MissedChanges]
    );
    let listed = [(Miss::MissedChanges, 2.0)];
    assert_eq!(
        judge(&missed(1), &CLEAN, &listed).improved,
        [Miss::MissedChanges]
    );
}

/// A clip offset moves in whole observer frames, so its band is at least one frame of the slowest
/// run: a listed offset one frame past its recorded value holds, two frames past is worse.
#[test]
fn a_clip_offset_one_frame_off_holds() {
    for (_, frames) in RUNS {
        assert!(1000.0 / frames.fps <= OBSERVER_FRAME_MS);
    }
    let offset = |anim_offset_ms| Metrics {
        anim_offset_ms,
        ..meets_the_clean_bar()
    };
    let listed = [(Miss::ClipOffset, 66.7)];
    for held in [100.0, -100.0, 66.7, 33.4] {
        let verdict = judge(&offset(held), &CLEAN, &listed);
        assert!(verdict.passes(), "{held}: {verdict:?}");
    }
    assert_eq!(
        judge(&offset(133.4), &CLEAN, &listed).worse,
        [Miss::ClipOffset]
    );
}
