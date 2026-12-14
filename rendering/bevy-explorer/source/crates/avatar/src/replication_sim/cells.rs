//! The cells: each scenario under each network condition, through the client's own receive path,
//! held to the thresholds a remote avatar should meet. Each cell runs three times, at 60, 30 and
//! 144 observer frames a second with a different draw of the network each, and its worst run
//! counts: the largest of each measure over the runs.
//!
//! Each cell lists the measures the current receiver misses ([`Miss`]), each with its recorded
//! worst value. A cell fails when it misses a measure it does not list by more than
//! [`ON_THE_BAR`], meets one it lists by more than that, or lets a listed one move past its
//! recorded value by more than that, up or down, so a regression, an improvement and a fix all
//! show, and each updates the list. A measure within that band of its bar, or of its recorded
//! value, may go either way: a run on another platform can land it on the other side. Counts take
//! [`COUNT_SLACK`] instead of the band. Run with `--nocapture` for every cell's numbers ("clip … ahead of" or "behind the body"
//! is `anim_offset_ms`); each cell's `misses […]` is its list as the run recorded it.

use super::{
    current::CurrentReceiver,
    metrics::{measure, Metrics},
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
        pos_p50_cm: keep_nan(a.pos_p50_cm, b.pos_p50_cm, f32::max),
        pos_p95_cm: keep_nan(a.pos_p95_cm, b.pos_p95_cm, f32::max),
        pos_max_cm: keep_nan(a.pos_max_cm, b.pos_max_cm, f32::max),
        yaw_p95_deg: keep_nan(a.yaw_p95_deg, b.yaw_p95_deg, f32::max),
        peak_cm: keep_nan(a.peak_cm, b.peak_cm, f32::max),
        jerks: a.jerks.max(b.jerks),
        clip_match: keep_nan(a.clip_match, b.clip_match, f32::min),
        weights_p50: keep_nan(a.weights_p50, b.weights_p50, f32::max),
        weights_p95: keep_nan(a.weights_p95, b.weights_p95, f32::max),
        anim_offset_ms: keep_nan(a.anim_offset_ms, b.anim_offset_ms, |a, b| {
            if a.abs() >= b.abs() {
                a
            } else {
                b
            }
        }),
        missed_changes: a.missed_changes.max(b.missed_changes),
        extra_changes: a.extra_changes.max(b.extra_changes),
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
/// How far a count (jerks, clip changes) may land either side of its bar or its recorded value
/// without failing its cell. The counts come from float thresholds on `atan2`, `asin` and
/// `to_euler`, whose last bit can differ between the platforms' maths libraries, so a count on its
/// bar could flip between them.
const COUNT_SLACK: f64 = 1.0;

fn is_count(miss: Miss) -> bool {
    matches!(miss, Miss::Jerks | Miss::MissedChanges | Miss::ExtraChanges)
}

/// `limit` for `miss` moved `side` bands: up for 1, down for -1, not at all for 0. A count's limit
/// stops at 0, so a count of 0 meets a bar of 0.
fn widen(miss: Miss, limit: f64, side: f64) -> f64 {
    if is_count(miss) {
        (limit + side * COUNT_SLACK).max(0.0)
    } else {
        limit * (1.0 + side * ON_THE_BAR)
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
    let mut over = |miss: Miss, value: f64, limit: f64, words: String| {
        measures.push((miss, value, limit, words));
    };
    if let Some(past) = m.latency_past_network_ms {
        over(
            Miss::Latency,
            past,
            bar.latency_past_network_ms,
            format!("latency {past:.0} ms past the network"),
        );
    }
    let mismatch = (1.0 - f64::from(m.clip_match)) * 100.0;
    let offset = m.anim_offset_ms;
    let side = if offset < 0.0 { "ahead of" } else { "behind" };
    over(
        Miss::PosP50,
        m.pos_p50_cm.into(),
        bar.pos_p50_cm,
        format!("pos p50 {:.1} cm", m.pos_p50_cm),
    );
    over(
        Miss::PosP95,
        m.pos_p95_cm.into(),
        bar.pos_p95_cm,
        format!("pos p95 {:.0} cm", m.pos_p95_cm),
    );
    over(
        Miss::Yaw,
        m.yaw_p95_deg.into(),
        bar.yaw_p95_deg,
        format!("yaw p95 {:.0}°", m.yaw_p95_deg),
    );
    over(
        Miss::Peak,
        m.peak_cm.into(),
        bar.peak_cm,
        format!("jump peak off {:.0} cm", m.peak_cm),
    );
    over(
        Miss::Jerks,
        m.jerks as f64,
        bar.jerks,
        format!("jerks {}", m.jerks),
    );
    over(
        Miss::ClipMismatch,
        mismatch,
        bar.clip_mismatch_pct,
        format!("clip mismatch {mismatch:.0}%"),
    );
    over(
        Miss::WeightsP50,
        m.weights_p50.into(),
        bar.weights_p50,
        format!("weights p50 {:.2}", m.weights_p50),
    );
    over(
        Miss::WeightsP95,
        m.weights_p95.into(),
        bar.weights_p95,
        format!("weights p95 {:.2}", m.weights_p95),
    );
    over(
        Miss::ClipOffset,
        offset.abs(),
        bar.anim_offset_ms,
        format!("clip {:.0} ms {side} the body", offset.abs()),
    );
    over(
        Miss::MissedChanges,
        m.missed_changes as f64,
        0.0,
        format!("clip changes missed {}", m.missed_changes),
    );
    over(
        Miss::ExtraChanges,
        m.extra_changes as f64,
        bar.extra_changes,
        format!("extra clip changes {}", m.extra_changes),
    );
    measures
}

fn report(m: &Metrics) -> String {
    format!(
        "latency {:.0} ms ({} past the network), pos p50/p95/max {:.1}/{:.1}/{:.1} cm, \
         yaw p95 {:.1}°, peak {:.1} cm, jerks {}, clip match {:.1}%, \
         weights p50/p95 {:.2}/{:.2}, anim offset {:.0} ms, missed changes {}, extra changes {}",
        m.latency_ms,
        m.latency_past_network_ms
            .map_or("-".to_owned(), |past| format!("{past:.0} ms")),
        m.pos_p50_cm,
        m.pos_p95_cm,
        m.pos_max_cm,
        m.yaw_p95_deg,
        m.peak_cm,
        m.jerks,
        m.clip_match * 100.0,
        m.weights_p50,
        m.weights_p95,
        m.anim_offset_ms,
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
    /// Listed, still missed, and fallen below its recorded value by more than the band.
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
                nearly(miss)
                    && value(miss).is_some_and(|value| value < widen(*miss, *recorded, -1.0))
            })
            .map(|(miss, _)| *miss)
            .collect(),
        on_the_bar: nearly_missed
            .iter()
            .map(|(miss, _, _)| *miss)
            .filter(|miss| !clearly_missed.iter().any(|(clearly, _, _)| clearly == miss))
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

/// Hold the cell `name` through the current receiver: it misses `expected`, each within the band
/// of its recorded value, and nothing else, but for measures within the band of their bar.
fn hold(
    name: &str,
    scenario: Scenario,
    net: Net,
    runs: &[(u64, Frames)],
    expected: &[(Miss, f64)],
) {
    let m = measure_cell(&scenario, &net, runs, || {
        CurrentReceiver::new(SOURCE_WALLET)
    });
    let bar = bar(&net);
    let mut missed = misses(&m, bar, 0.0);
    missed.sort_by_key(|(miss, _, _)| *miss);
    let list: Vec<String> = missed
        .iter()
        .map(|(miss, value, _)| listed_miss(*miss, *value))
        .collect();
    let words: Vec<&str> = missed.iter().map(|(_, _, words)| words.as_str()).collect();
    let (list, words) = (list.join(", "), words.join(", "));
    let verdict = judge(&m, bar, expected);
    println!(
        "cell {name} | {} | {} | misses [{list}] | {words} | on the bar {:?} | {}",
        scenario.name,
        net.name,
        verdict.on_the_bar,
        report(&m)
    );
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
    };
}

cells! {
    walk_clean: Scenario::walk(), Net::N0 => [ClipOffset(100.0)];
    walk_n1: Scenario::walk(), Net::N1 => [ClipOffset(100.0)];
    walk_n2: Scenario::walk(), Net::N2 => [ClipOffset(166.7)];
    walk_n3: Scenario::walk(), Net::N3 => [ClipOffset(100.0)];
    walk_n4: Scenario::walk(), Net::N4 => [ClipOffset(100.0)];
    walk_n6: Scenario::walk(), Net::N6 => [];

    jog_clean: Scenario::jog_start_stop(false), Net::N0 => [PosP50(4.36), PosP95(14.8), Jerks(8.0), ClipOffset(66.7), ExtraChanges(1.0)];
    jog_n1: Scenario::jog_start_stop(false), Net::N1 => [PosP50(4.36), PosP95(21.8), Jerks(10.0), ClipOffset(66.7), ExtraChanges(1.0)];
    jog_n2: Scenario::jog_start_stop(false), Net::N2 => [PosP95(40.8), Jerks(20.0), ClipOffset(166.7)];
    jog_n3: Scenario::jog_start_stop(false), Net::N3 => [Jerks(6.0), ClipOffset(100.0)];
    jog_n4: Scenario::jog_start_stop(false), Net::N4 => [PosP95(53.0), Jerks(13.0)];
    jog_n6: Scenario::jog_start_stop(false), Net::N6 => [PosP95(40.4), Jerks(9.0)];

    jog_scene_clean: Scenario::jog_start_stop(true), Net::N0 => [PosP50(4.36), PosP95(14.8), Jerks(8.0), ClipOffset(83.3)];
    jog_scene_n1: Scenario::jog_start_stop(true), Net::N1 => [PosP50(4.36), PosP95(21.3), Jerks(10.0), ClipOffset(66.7)];
    jog_scene_n2: Scenario::jog_start_stop(true), Net::N2 => [PosP95(41.5), Jerks(21.0), ClipOffset(83.3)];
    jog_scene_n3: Scenario::jog_start_stop(true), Net::N3 => [Jerks(4.0), ClipOffset(116.7)];
    jog_scene_n4: Scenario::jog_start_stop(true), Net::N4 => [PosP95(44.1), Jerks(12.0), ClipOffset(97.2)];
    jog_scene_n5_livekit_late: Scenario::jog_start_stop(true), Net::N5_LIVEKIT_LATE => [PosP50(4.36), PosP95(21.3), Jerks(10.0), WeightsP95(0.479), ClipOffset(180.6)];
    jog_scene_n5_pulse_late: Scenario::jog_start_stop(true), Net::N5_PULSE_LATE => [PosP50(4.36), PosP95(31.7), Jerks(11.0), ClipMismatch(4.14), WeightsP95(0.667), ClipOffset(256.9)];
    jog_scene_n6: Scenario::jog_start_stop(true), Net::N6 => [PosP95(41.6), Jerks(16.0), ClipOffset(104.2)];

    start_after_standing_clean: Scenario::start_after_standing(), Net::N0 => [Latency(200.0), PosP95(80.7), WeightsP95(0.253), ClipOffset(215.3), ExtraChanges(1.0)];
    start_after_standing_n1: Scenario::start_after_standing(), Net::N1 => [Latency(180.0), PosP95(86.0), ClipOffset(250.0), ExtraChanges(1.0)];
    start_after_standing_n2: Scenario::start_after_standing(), Net::N2 => [Latency(270.0), PosP95(85.1), Jerks(19.0), ClipOffset(208.3)];
    start_after_standing_n3: Scenario::start_after_standing(), Net::N3 => [Latency(200.0), PosP95(162.3), ClipMismatch(12.3), WeightsP95(0.989), ClipOffset(383.3), MissedChanges(1.0)];
    start_after_standing_n6: Scenario::start_after_standing(), Net::N6 => [Latency(195.0), PosP95(84.0), ClipOffset(200.0)];

    reverse_clean: Scenario::reverse(), Net::N0 => [PosP95(18.0), Yaw(8.50), Jerks(8.0), ClipOffset(66.7), MissedChanges(2.0), ExtraChanges(1.0)];
    reverse_n1: Scenario::reverse(), Net::N1 => [PosP95(21.1), Yaw(8.97), Jerks(9.0), ClipOffset(66.7), MissedChanges(2.0), ExtraChanges(1.0)];
    reverse_n2: Scenario::reverse(), Net::N2 => [PosP95(33.6), Yaw(17.9), Jerks(16.0), ClipOffset(133.3)];
    reverse_n3: Scenario::reverse(), Net::N3 => [Jerks(7.0), ClipOffset(125.0)];
    reverse_n6: Scenario::reverse(), Net::N6 => [PosP95(54.1), Yaw(21.7), Jerks(6.0), WeightsP95(0.465), ClipOffset(366.7), MissedChanges(2.0)];

    zigzag_clean: Scenario::zigzag(), Net::N0 => [PosP50(6.77), PosP95(14.7), Yaw(10.9), Jerks(7.0), ClipOffset(66.7), ExtraChanges(1.0)];
    zigzag_n1: Scenario::zigzag(), Net::N1 => [PosP50(6.77), PosP95(21.3), Yaw(18.3), Jerks(6.0), ClipOffset(66.7), ExtraChanges(1.0)];
    zigzag_n2: Scenario::zigzag(), Net::N2 => [PosP95(36.3), Yaw(34.1), Jerks(18.0), ClipOffset(133.3)];
    zigzag_n3: Scenario::zigzag(), Net::N3 => [PosP95(25.5), Yaw(22.3), Jerks(10.0), ClipOffset(100.0)];
    zigzag_n6: Scenario::zigzag(), Net::N6 => [PosP95(44.4), Yaw(38.6), Jerks(10.0)];

    stand_clean: Scenario::stand(), Net::N0 => [];
    stand_n2: Scenario::stand(), Net::N2 => [];
    stand_n4: Scenario::stand(), Net::N4 => [];

    jump_standing_clean: Scenario::jump_standing(), Net::N0 => [Peak(12.1), Jerks(1.0), ClipOffset(66.7)];
    jump_standing_n1: Scenario::jump_standing(), Net::N1 => [Peak(26.3), Jerks(4.0), ClipOffset(66.7)];
    jump_standing_n2: Scenario::jump_standing(), Net::N2 => [Latency(210.0), PosP95(29.8), Peak(48.0), Jerks(2.0), ClipOffset(133.3)];
    jump_standing_n3: Scenario::jump_standing(), Net::N3 => [Peak(49.1), Jerks(4.0)];
    jump_standing_n6: Scenario::jump_standing(), Net::N6 => [Peak(16.3), Jerks(5.0)];

    jump_running_clean: Scenario::jump_running(false), Net::N0 => [PosP95(40.6), Peak(10.5), Jerks(2.0), ExtraChanges(1.0)];
    jump_running_n1: Scenario::jump_running(false), Net::N1 => [PosP95(33.3), Peak(33.1), Jerks(14.0), ClipOffset(83.3), ExtraChanges(1.0)];
    jump_running_n2: Scenario::jump_running(false), Net::N2 => [PosP95(44.7), Peak(20.3), Jerks(18.0), ClipOffset(100.0)];
    jump_running_n3: Scenario::jump_running(false), Net::N3 => [PosP95(76.1), Jerks(5.0), ClipMismatch(35.3), WeightsP95(1.00), ClipOffset(166.7), MissedChanges(1.0)];
    jump_running_n6: Scenario::jump_running(false), Net::N6 => [PosP95(48.4), Peak(19.5), Jerks(13.0), ClipOffset(83.3)];

    jump_running_scene_clean: Scenario::jump_running(true), Net::N0 => [PosP95(40.1), Peak(10.5), Jerks(4.0), WeightsP95(0.306), ClipOffset(62.5)];
    jump_running_scene_n1: Scenario::jump_running(true), Net::N1 => [PosP95(29.9), Peak(33.2), Jerks(10.0), WeightsP95(0.333), ClipOffset(66.7)];
    jump_running_scene_n2: Scenario::jump_running(true), Net::N2 => [PosP95(39.7), Peak(37.1), Jerks(16.0), ClipOffset(100.0)];
    jump_running_scene_n5_livekit_late: Scenario::jump_running(true), Net::N5_LIVEKIT_LATE => [PosP95(29.9), Peak(33.2), Jerks(10.0), ClipMismatch(3.07), WeightsP95(0.694), ClipOffset(166.7)];
    jump_running_scene_n5_pulse_late: Scenario::jump_running(true), Net::N5_PULSE_LATE => [PosP95(38.3), Peak(10.5), Jerks(2.0), ClipMismatch(10.9), WeightsP95(0.896), ClipOffset(222.2)];

    double_jump_clean: Scenario::double_jump(), Net::N0 => [PosP95(19.2), Peak(44.1), Jerks(6.0), WeightsP95(0.333), ClipOffset(66.7)];
    double_jump_n1: Scenario::double_jump(), Net::N1 => [PosP95(17.2), Peak(17.6), Jerks(6.0), WeightsP95(0.417), ClipOffset(76.4)];
    double_jump_n2: Scenario::double_jump(), Net::N2 => [PosP95(30.2), Peak(20.2), Jerks(9.0), ClipMismatch(10.7), WeightsP95(1.00), ClipOffset(100.0), MissedChanges(1.0)];
    double_jump_n3: Scenario::double_jump(), Net::N3 => [Peak(96.9), Jerks(6.0), WeightsP95(0.417), ClipOffset(83.3)];

    glide_clean: Scenario::glide(), Net::N0 => [PosP50(5.74), PosP95(17.9), Peak(44.1), Jerks(15.0), WeightsP95(0.333), ClipOffset(66.7)];
    glide_n1: Scenario::glide(), Net::N1 => [PosP50(5.74), PosP95(23.0), Peak(34.4), Jerks(17.0), WeightsP95(0.375), ClipOffset(97.2)];
    glide_n2: Scenario::glide(), Net::N2 => [PosP95(267.9), Peak(21.0), Jerks(30.0), WeightsP95(1.00), ClipOffset(100.0)];
    glide_n3: Scenario::glide(), Net::N3 => [PosP95(89.1), Peak(96.9), Jerks(7.0), WeightsP95(0.375), ClipOffset(104.2)];
    glide_n4: Scenario::glide(), Net::N4 => [PosP95(46.8), Peak(45.7), Jerks(16.0), WeightsP95(0.444), ClipOffset(118.1)];
}

fn every_scenario() -> [Scenario; 12] {
    [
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
            (Miss::PosP50, 4.36),
            (Miss::PosP95, 18.0),
            (Miss::Jerks, 1.0),
        ],
    );
}

/// A receiver that shows the source exactly, a fixed time late, whatever arrives: its pose and
/// clip at each frame are the source's at that frame less the delay.
struct ExactCopy {
    frames: Vec<SourceFrame>,
    delay: f64,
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
        Some(RemotePose {
            pos: a.pos.lerp(b.pos, along),
            yaw: a.yaw,
            anim: Some((a.clip, a.transition)),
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
        pos_p50_cm: 1.0,
        pos_p95_cm: 2.0,
        pos_max_cm: 3.0,
        yaw_p95_deg: 1.0,
        peak_cm: 1.0,
        jerks: 0,
        clip_match: 1.0,
        weights_p50: 0.0,
        weights_p95: 0.0,
        anim_offset_ms: 10.0,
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
        ..finite
    };
    for m in [worst(finite, broken), worst(broken, finite)] {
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
    assert!(misses(&worst(finite, finite), &CLEAN, 0.0).is_empty());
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
        anim_offset_ms: -120.0,
        ..held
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

/// A count within one of its bar may go either way: one past it is no new miss, two are, and a
/// listed count fixes only once it is below its bar, or at 0 for a bar of 0.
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
/// than one for a count, while it still misses its bar: the list then holds it to the better value.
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
        ..held
    };
    let verdict = judge(&better, &POOR, &listed);
    assert_eq!(verdict.improved, [Miss::PosP95, Miss::Jerks], "{verdict:?}");
    assert!(verdict.fixed.is_empty(), "{verdict:?}");
    assert!(!verdict.passes());
}
