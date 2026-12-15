//! The very bad networks, N7 to N10 and a weak sender, through the client's own receive path,
//! held to how gracefully the avatar degrades rather than to how closely it follows: the cells of
//! `cells` hold accuracy, which such networks cannot give. Each cell runs at 60, 30 and 144
//! observer frames a second with a different draw of the network each, and its worst run counts.
//!
//! A cell holds three measures ([`Degradation`]):
//! - no frame jump: no frame moves the avatar further than it may move in that frame by more than
//!   [`FRAME_JUMP_M`];
//! - a bounded catch-up: the avatar never crosses the ground faster than [`catch_up_bound`]: the
//!   source's top speed and a correction closing on top of it as fast as the playback lets one
//!   close, 1.7 times the speed together, or 5 m/s for a source that stands;
//! - no hang in the air: the avatar stays off the ground at a stretch no longer than the source
//!   ever does, but for [`HANG_S`].
//!
//! As in `cells`, a cell lists the measures the current receiver misses with their recorded worst
//! values ([`Known`]): a new miss, a listed one grown worse by more than [`ON_THE_BAR`] and a
//! listed one now met all fail it, so the list stays true. Run with `--nocapture` for every
//! cell's numbers.

use bevy::math::{Vec3, Vec3Swizzles};

use super::{
    current::CurrentReceiver,
    rig::{run, Frames, Recording, SOURCE_WALLET},
    source::{Scenario, START},
    Net,
};

/// The most a frame may move the avatar past what it may move in a frame, metres.
const FRAME_JUMP_M: f32 = 0.25;
/// How much longer than the source's longest stretch in the air the avatar may stay off the
/// ground at a stretch, seconds.
const HANG_S: f64 = 0.5;
/// Above the ground by more than this, the avatar is off it, metres: past the ground clamp's
/// pelvis drop.
const OFF_THE_GROUND_M: f32 = 0.15;
/// The share of the sender's speed a correction closes at, the speed below which the sender
/// stands, and how fast a correction closes for a sender that stands, m/s: the playback's
/// `CLOSING_SHARE`, `REST_SPEED` and `CLOSING_FLOOR`.
const CLOSING_SHARE: f32 = 0.7;
const REST_SPEED: f32 = 0.05;
const CLOSING_FLOOR: f32 = 5.0;
/// How far past [`catch_up_bound`] a frame may read, as a share of it. The playback closes a
/// correction at that bound exactly, and a frame's step is read from `f32` positions some 650 m
/// from the origin, a unit in the last place 6e-5 m, up to 0.2 % of a step at 144 frames a
/// second, and against a speed read from the source's own `f32` positions.
const CATCH_UP_ROUNDING: f64 = 0.005;
/// How far a listed measure may move from its recorded value, as a share of it, before the cell
/// fails as worse.
const ON_THE_BAR: f64 = 0.15;

/// How the avatar degraded over a run.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Degradation {
    /// The largest step of one frame past what the avatar may move in it at the catch-up bound,
    /// metres.
    frame_jump_m: f32,
    /// The fastest the avatar crossed the ground over a frame, as a share of [`catch_up_bound`].
    catch_up: f32,
    /// How much longer the avatar stayed off the ground at a stretch than the source did,
    /// seconds.
    hang_s: f64,
}

/// A measure of [`Degradation`] a cell misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Known {
    FrameJump,
    CatchUp,
    Hang,
}

/// The source's top speed across the ground and in all, m/s.
fn source_speeds(recording: &Recording) -> (f32, f32) {
    recording
        .source
        .windows(2)
        .map(|pair| {
            let dt = (pair[1].t - pair[0].t) as f32;
            let step = pair[1].pos - pair[0].pos;
            (step.xz().length() / dt, step.length() / dt)
        })
        .fold((0.0f32, 0.0f32), |(ground, all), (g, a)| {
            (ground.max(g), all.max(a))
        })
}

/// The fastest the avatar may move for a source whose top speed is `speed`: 1.7 times that
/// speed, path and a closing correction together, or the closing speed for a source that stands.
fn catch_up_bound(speed: f32) -> f32 {
    if speed < REST_SPEED {
        CLOSING_FLOOR
    } else {
        (1.0 + CLOSING_SHARE) * speed
    }
}

/// The longest stretch of `samples` (time, position) off the ground, seconds.
fn longest_off_the_ground(samples: impl Iterator<Item = (f64, Vec3)>) -> f64 {
    let mut longest = 0.0f64;
    let mut since: Option<f64> = None;
    for (t, pos) in samples {
        if pos.y - START.y > OFF_THE_GROUND_M {
            let from = *since.get_or_insert(t);
            longest = longest.max(t - from);
        } else {
            since = None;
        }
    }
    longest
}

fn degradation(recording: &Recording) -> Degradation {
    let (ground_speed, speed) = source_speeds(recording);
    let (ground_bound, bound) = (catch_up_bound(ground_speed), catch_up_bound(speed));
    let (mut frame_jump_m, mut fastest) = (0.0f32, 0.0f32);
    for pair in recording.observer.windows(2) {
        let dt = (pair[1].t - pair[0].t) as f32;
        let step = pair[1].pos - pair[0].pos;
        frame_jump_m = frame_jump_m.max(step.length() - bound * dt);
        fastest = fastest.max(step.xz().length() / dt);
    }
    let observer = recording.observer.iter().map(|s| (s.t, s.pos));
    let source = recording.source.iter().map(|s| (s.t, s.pos));
    Degradation {
        frame_jump_m: frame_jump_m.max(0.0),
        catch_up: fastest / ground_bound,
        hang_s: (longest_off_the_ground(observer) - longest_off_the_ground(source)).max(0.0),
    }
}

/// The worse of two runs' measures.
fn worse(a: Degradation, b: Degradation) -> Degradation {
    Degradation {
        frame_jump_m: a.frame_jump_m.max(b.frame_jump_m),
        catch_up: a.catch_up.max(b.catch_up),
        hang_s: a.hang_s.max(b.hang_s),
    }
}

/// Each measure of `d`, the bound it is held to and its words.
fn measures(d: &Degradation) -> [(Known, f64, f64, String); 3] {
    [
        (
            Known::FrameJump,
            f64::from(d.frame_jump_m),
            f64::from(FRAME_JUMP_M),
            format!("frame jump {:.2} m", d.frame_jump_m),
        ),
        (
            Known::CatchUp,
            f64::from(d.catch_up),
            1.0 + CATCH_UP_ROUNDING,
            format!("catch-up at {:.2} of the bound", d.catch_up),
        ),
        (
            Known::Hang,
            d.hang_s,
            HANG_S,
            format!("{:.2} s longer off the ground", d.hang_s),
        ),
    ]
}

/// What fails `d` for a cell that lists `known`: the new misses, the listed ones grown worse than
/// recorded and the listed ones now met.
fn verdict(d: &Degradation, known: &[(Known, f64)]) -> Vec<String> {
    let mut failures = Vec::new();
    for (measure, value, bound, words) in measures(d) {
        let listed = known.iter().find(|(listed, _)| *listed == measure);
        match listed {
            None if value > bound => failures.push(format!("new miss: {words}")),
            Some((_, recorded)) if value <= bound => failures.push(format!(
                "{measure:?} is met now ({words}): take it off the cell's list (recorded {recorded})"
            )),
            Some((_, recorded)) if value > recorded * (1.0 + ON_THE_BAR) => {
                failures.push(format!("worse than recorded {recorded}: {words}"))
            }
            _ => {}
        }
    }
    failures
}

const RUNS: [(u64, Frames); 3] = [
    (1, Frames::at(60.0)),
    (2, Frames::at(30.0)),
    (3, Frames::at(144.0)),
];

fn hold(name: &str, scenario: Scenario, net: Net, known: &[(Known, f64)]) {
    let d = RUNS
        .iter()
        .map(|(seed, frames)| {
            degradation(&run(
                &scenario,
                &net,
                *frames,
                *seed,
                &mut CurrentReceiver::new(SOURCE_WALLET),
            ))
        })
        .reduce(worse)
        .expect("a cell has runs");
    let words: Vec<String> = measures(&d).into_iter().map(|m| m.3).collect();
    println!(
        "bad network cell {name} | {} | {} | {}",
        scenario.name,
        net.name,
        words.join(", ")
    );
    let failures = verdict(&d, known);
    assert!(failures.is_empty(), "{}", failures.join("; "));
}

macro_rules! bad_network_cells {
    ($($name:ident: $scenario:expr, $net:expr => [$($known:ident($worst:expr)),*];)*) => {
        $(
            #[test]
            fn $name() {
                hold(stringify!($name), $scenario, $net, &[$((Known::$known, $worst)),*]);
            }
        )*
    };
}

// Each cell but `jump_n9` lists no miss, so each is held to the bounds. A start after a gap (jog, zigzag and
// jump under N7, N8 and N10) runs the travel the gap hid no faster than 1.7 times the sender's
// speed by its packets, the gap's chord over its length at least, and starts no earlier than the
// gap began (`buffer::start_secs`). Path and correction together are drawn no faster than the
// same bound (`curve::drawn_cap`): a correction closing on top of a start, a dilated playhead, and
// a pair whose receive stamps N7's queue packed into milliseconds leave the rest behind. An
// avatar placed by a late teleport that the playhead then jumps past (N8, N10) runs to the path
// instead of snapping there (`curve::crosses_teleport`). An avatar in the air through an outage
// (`jump_n9`) stays where its run-on ends until states come again.
bad_network_cells! {
    jog_n7: Scenario::jog_start_stop(false), Net::N7 => [];
    jog_n8: Scenario::jog_start_stop(false), Net::N8 => [];
    jog_n9: Scenario::jog_start_stop(false), Net::N9 => [];
    jog_n10: Scenario::jog_start_stop(false), Net::N10 => [];
    jog_weak_sender: Scenario::jog_start_stop(false), Net::WEAK_SENDER => [];

    zigzag_n8: Scenario::zigzag(), Net::N8 => [];
    zigzag_n10: Scenario::zigzag(), Net::N10 => [];

    jump_n7: Scenario::jump_running(false), Net::N7 => [];
    jump_n8: Scenario::jump_running(false), Net::N8 => [];
    jump_n9: Scenario::jump_running(false), Net::N9 => [Hang(2.77)];
    jump_n10: Scenario::jump_running(false), Net::N10 => [];
    jump_weak_sender: Scenario::jump_running(false), Net::WEAK_SENDER => [];
}

mod tests {
    use super::*;
    use crate::replication_sim::rig::Sample;

    fn sample(t: f64, pos: Vec3) -> Sample {
        Sample {
            t,
            pos,
            yaw: 0.0,
            selection: None,
            t_play: None,
            playback: None,
        }
    }

    /// A source walking north at 2 m/s for 2 s, on the ground, at 60 frames a second.
    fn source() -> Vec<Sample> {
        (0..=120)
            .map(|i| {
                let t = f64::from(i) / 60.0;
                sample(t, START + Vec3::NEG_Z * 2.0 * t as f32)
            })
            .collect()
    }

    fn recording(observer: Vec<Sample>) -> Recording {
        Recording {
            source: source(),
            observer,
            path_delay: 0.0,
        }
    }

    /// an observer that follows the source late degrades not at all; one that snaps half a
    /// metre in a frame jumps; one that runs faster than the bound catches up too fast; one that
    /// hangs a second in the air hangs, and the lists hold what they record
    #[test]
    fn the_measures_find_a_jump_a_fast_catch_up_and_a_hang() {
        let follows = recording(
            source()
                .into_iter()
                .map(|s| sample(s.t + 0.2, s.pos))
                .collect(),
        );
        let d = degradation(&follows);
        assert!(verdict(&d, &[]).is_empty(), "{d:?}");
        // as fast as the source, 1/1.7 of the bound
        assert!(d.frame_jump_m == 0.0 && d.catch_up < 0.6, "{d:?}");

        let mut snapped = source();
        for s in &mut snapped[60..] {
            s.pos += Vec3::NEG_Z * 0.6;
        }
        let d = degradation(&recording(snapped));
        assert!(d.frame_jump_m > FRAME_JUMP_M, "{d:?}");

        // 8 m/s across the ground against a bound of 1.7 × 2
        let fast: Vec<Sample> = (0..=60)
            .map(|i| {
                let t = f64::from(i) / 60.0;
                sample(t, START + Vec3::NEG_Z * 8.0 * t as f32)
            })
            .collect();
        let d = degradation(&recording(fast));
        assert!(d.catch_up > 1.0 && d.frame_jump_m < FRAME_JUMP_M, "{d:?}");

        let mut hung = source();
        for s in &mut hung[30..90] {
            s.pos.y = START.y + 1.0;
        }
        let d = degradation(&recording(hung));
        assert!((d.hang_s - 1.0).abs() < 0.05, "{d:?}");
        assert_eq!(verdict(&d, &[]).len(), 2, "{:?}", verdict(&d, &[]));
        // listed at its value it holds; listed and met, or grown worse, it fails
        assert!(verdict(&d, &[(Known::Hang, 1.0), (Known::FrameJump, 1.2)]).is_empty());
        assert_eq!(
            verdict(&d, &[(Known::Hang, 0.5), (Known::FrameJump, 1.2)]).len(),
            1
        );
        let met = degradation(&follows);
        assert_eq!(verdict(&met, &[(Known::Hang, 1.0)]).len(), 1);
        // 1.7 times a sender's speed, fast or slow; 5 m/s for one that stands
        assert!((catch_up_bound(10.0) - 17.0).abs() < 1e-4);
        assert!((catch_up_bound(2.0) - 3.4).abs() < 1e-4);
        assert!((catch_up_bound(0.0) - 5.0).abs() < 1e-4);
    }
}
