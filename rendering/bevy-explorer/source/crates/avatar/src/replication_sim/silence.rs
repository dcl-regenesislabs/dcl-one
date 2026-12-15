//! A lost stop: the delta that stops the source never reaches the observer, and the Pulse server
//! sends nothing more while the source stands, so only the receiver's silence probe tells it
//! where the source stopped. Each walk or jog that ends standing runs under N3 (10% of
//! unreliable sends lost) with its stop lost besides, at each of [`RUNS`]; the avatar must stand
//! within [`STOP_RESIDUAL`] of where the source stopped [`STOP_SETTLED`] after the stop could have
//! reached the observer, and stay there, on one probe. The source is the only player in view, so
//! the whole connection is silent after its last state and the probe waits a second for it. A
//! source that only stands is never probed.

use bevy::math::Vec3;

use super::{
    current::CurrentReceiver,
    rig::{run_losing_stops, Frames, Recording, SOURCE_WALLET},
    source::Scenario,
    Net,
};

const RUNS: [(u64, Frames); 3] = [
    (1, Frames::at(60.0)),
    (2, Frames::at(30.0)),
    (3, Frames::at(144.0)),
];

/// How long after the stop could have reached the observer (the source's stop plus the Pulse
/// path's delay) the avatar must stand where the source stopped, seconds: the second the probe
/// waits out the connection's silence, the answer's round trip and the playback delay.
const STOP_SETTLED: f64 = 1.6;
/// How far from where the source stopped the avatar may stand then, metres.
const STOP_RESIDUAL: f32 = 0.03;

/// When the source stops for good, seconds: its last frame away from where it ends.
fn stop_time(recording: &Recording) -> (f64, Vec3) {
    let end = recording.source.last().unwrap().pos;
    let t = recording
        .source
        .iter()
        .rev()
        .find(|sample| sample.pos.distance(end) > 0.001)
        .map_or(0.0, |sample| sample.t);
    (t, end)
}

/// The farthest the avatar stands from where the source stopped, metres, from `from` on.
fn residual_from(recording: &Recording, from: f64, end: Vec3) -> f32 {
    recording
        .observer
        .iter()
        .filter(|sample| sample.t >= from)
        .map(|sample| sample.pos.distance(end))
        .fold(f32::NAN, f32::max)
}

/// `scenario` under N3 with its stop lost: no probe while the source moves, one after the stop,
/// and the avatar at the stop [`STOP_SETTLED`] later.
fn holds_a_lost_stop(scenario: Scenario) {
    for (seed, frames) in RUNS {
        let mut receiver = CurrentReceiver::new(SOURCE_WALLET);
        let (recording, probes) =
            run_losing_stops(&scenario, &Net::N3, frames, seed, &mut receiver);
        let (stop, end) = stop_time(&recording);
        let settled = stop + recording.path_delay + STOP_SETTLED;
        let residual = residual_from(&recording, settled, end);
        let since_stop: Vec<f64> = probes.at.iter().map(|at| at - stop).collect();
        println!(
            "lost stop | {} | seed {seed} at {} fps | stops lost {} | probes {:?} s after the \
             stop | residual {:.1} cm from {settled:.2} s",
            scenario.name,
            frames.fps,
            probes.stops_lost,
            since_stop,
            residual * 100.0,
        );
        assert_eq!(
            probes.stops_lost, 1,
            "{}: the stop was not lost",
            scenario.name
        );
        assert!(
            matches!(since_stop.as_slice(), [since] if *since > 0.0),
            "{} at {} fps: probes {:?} s after the stop",
            scenario.name,
            frames.fps,
            since_stop
        );
        assert!(
            residual <= STOP_RESIDUAL,
            "{} at {} fps: {:.1} cm from the stop from {settled:.2} s",
            scenario.name,
            frames.fps,
            residual * 100.0
        );
    }
}

#[test]
fn a_lost_walk_stop_is_probed_and_reached() {
    holds_a_lost_stop(Scenario::walk());
}

#[test]
fn a_lost_jog_stop_is_probed_and_reached() {
    holds_a_lost_stop(Scenario::jog_start_stop(false));
}

#[test]
fn a_lost_jog_stop_under_the_movement_scene_is_probed_and_reached() {
    holds_a_lost_stop(Scenario::jog_start_stop(true));
}

/// A source that stands throughout is never probed, under N3 or N2.
#[test]
fn a_standing_source_is_never_probed() {
    for net in [Net::N3, Net::N2] {
        for (seed, frames) in RUNS {
            let mut receiver = CurrentReceiver::new(SOURCE_WALLET);
            let (_, probes) =
                run_losing_stops(&Scenario::stand(), &net, frames, seed, &mut receiver);
            assert!(
                probes.at.is_empty(),
                "{}: probes at {:?}",
                net.name,
                probes.at
            );
        }
    }
}
