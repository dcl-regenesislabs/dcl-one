//! One run: a scenario played through the sender, the network, the Pulse server and decoder into a
//! [`Receiver`], on one virtual clock. Records the source's avatar at each of its frames and the
//! observer's at each of its own, with the source time the observer's playhead plays.

use alloy_core::primitives::Address;
use bevy::{math::Vec3, platform::time::Instant};
use comms::pulse::PulseParcelGrid;

use super::{
    sender::Sender,
    source::{Scenario, SOURCE_FRAME},
    Clip, Net, Receiver,
};
use crate::{
    foreign_dynamics::PlaybackProbe,
    link_sim::SenderFrames,
    self_replica::{
        loopback::Loopback,
        server::{CLOCK_START_MS, TICK_SECS},
    },
};

/// The source player's wallet.
pub const SOURCE_WALLET: Address = Address::repeat_byte(0xaa);
/// The Pulse server's tick for the source's tier as the observer sees it, seconds.
pub(super) const TICK: f64 = TICK_SECS;
/// How long the observer is recorded past the end of the scenario, seconds.
const TAIL: f64 = 1.0;

/// The Pulse server's first tick for `seed`, seconds: the ticks fall where they will against the
/// source's frames, one of 50 phases. The seed is scrambled first, so neighbouring seeds land
/// far apart in the tick.
fn first_tick(seed: u64) -> f64 {
    TICK * ((seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) % 50) as f64 / 50.0
}

/// When the observer renders its frames.
#[derive(Debug, Clone, Copy)]
pub struct Frames {
    pub fps: f64,
    /// Every this many seconds one frame takes the second number of seconds instead.
    pub hiccup: Option<(f64, f64)>,
}

impl Frames {
    pub const fn at(fps: f64) -> Self {
        Self { fps, hiccup: None }
    }
}

/// One side's avatar at one frame.
#[derive(Debug, Clone)]
pub struct Sample {
    pub t: f64,
    pub pos: Vec3,
    pub yaw: f32,
    /// The clip the avatar plays and the transition it takes into it; `None` while it has none.
    pub selection: Option<(Clip, f32)>,
    /// The observer's: the source's time its playhead plays, seconds on the rig's clock
    /// ([`source_time`]); `None` for the source and for a receiver without a playhead.
    pub t_play: Option<f64>,
    /// The observer's: its playback's account of the frame, from a receiver that gives one.
    pub playback: Option<PlaybackProbe>,
}

/// The source's time a server time stands for, seconds on the rig's clock. The server stamps each
/// input with its arrival, on a clock that starts at [`CLOCK_START_MS`], so it is when the source
/// sent the input plus its time up the sender's hop, taken here at the hop's set delay. The hop's
/// jitter stays in: it misplaces the states in time, and a receiver's path shows it.
fn source_time(server_secs: f64, net: &Net) -> f64 {
    server_secs - (CLOCK_START_MS + net.pulse.one_way_ms) / 1000.0
}

pub struct Recording {
    /// At the source's frames, `SOURCE_FRAME` apart.
    pub source: Vec<Sample>,
    /// At the observer's frames, from the first the avatar is placed in.
    pub observer: Vec<Sample>,
    /// The mean time the Pulse path takes, seconds.
    pub path_delay: f64,
}

/// What the receiver asked for after silences in a run, and the stops it was not told of.
pub struct Probes {
    /// The deltas that stopped the source and were lost on the observer's hop.
    pub stops_lost: u64,
    /// When the receiver asked for the source's state, on the run's clock, seconds.
    pub at: Vec<f64>,
}

/// Play `scenario` under `net` into `receiver`, with the observer's frames at `frames` and the
/// network's draws from `seed`.
pub fn run(
    scenario: &Scenario,
    net: &Net,
    frames: Frames,
    seed: u64,
    receiver: &mut impl Receiver,
) -> Recording {
    play(scenario, net, frames, seed, receiver, false).0
}

/// [`run`], with every delta that stops the source lost on the observer's hop besides the
/// network's own losses: the server sends nothing more while the source stands.
pub fn run_losing_stops(
    scenario: &Scenario,
    net: &Net,
    frames: Frames,
    seed: u64,
    receiver: &mut impl Receiver,
) -> (Recording, Probes) {
    play(scenario, net, frames, seed, receiver, true)
}

fn play(
    scenario: &Scenario,
    net: &Net,
    frames: Frames,
    seed: u64,
    receiver: &mut impl Receiver,
    lose_stops: bool,
) -> (Recording, Probes) {
    let mut tick_t = first_tick(seed);
    let mut sender = Sender::new(
        SOURCE_WALLET,
        PulseParcelGrid::default(),
        scenario.clips_over_pulse,
    );
    // a weak sender's client runs its sender only on the frames it renders
    let mut sender_frames = SenderFrames::new(net.sender_fps, seed);
    let mut loopback = Loopback::new(net, seed, SOURCE_WALLET, Instant::now());
    if lose_stops {
        loopback.lose_stops();
    }
    let mut probes = Vec::new();

    let mut source = Vec::with_capacity(scenario.frames.len());
    let mut observer = Vec::new();

    let end = scenario.duration + TAIL;
    let mut source_i = 0usize;
    let mut frame_t = 1.0 / frames.fps;
    loop {
        let source_t = source_i as f64 * SOURCE_FRAME;
        let now = source_t.min(tick_t).min(frame_t);
        if now > end {
            break;
        }
        let now_ms = now * 1000.0;
        if now == source_t {
            // past its script the source stands as it ended
            let mut frame = scenario.frames[source_i.min(scenario.frames.len() - 1)].clone();
            frame.t = source_t;
            if sender_frames.frame(now_ms) {
                if let Some(sent) = sender.frame(&frame) {
                    for registration in sent.registrations {
                        loopback.register(now_ms, registration);
                    }
                    loopback.send(now_ms, sent.state, sent.anim);
                }
            }
            source.push(Sample {
                t: source_t,
                pos: frame.pos,
                yaw: frame.yaw,
                selection: Some((frame.clip, frame.transition)),
                t_play: None,
                playback: None,
            });
            source_i += 1;
        } else if now == tick_t {
            loopback.tick(now_ms);
            tick_t += TICK;
        } else {
            for (at_ms, arrival) in loopback.deliver(now_ms) {
                receiver.receive(at_ms / 1000.0, arrival);
            }

            if let Some(pose) = receiver.frame(now) {
                observer.push(Sample {
                    t: now,
                    pos: pose.pos,
                    yaw: pose.yaw,
                    selection: pose.anim,
                    t_play: pose
                        .playback
                        .and_then(|playback| playback.t_play)
                        .map(|server_secs| source_time(server_secs, net)),
                    playback: pose.playback,
                });
            }
            for probe in receiver.probes() {
                if probe.address == SOURCE_WALLET && loopback.probe(now_ms, probe.seq) {
                    probes.push(now);
                }
            }
            frame_t = match frames.hiccup {
                Some((every, long))
                    if ((frame_t + 1.0 / frames.fps) / every).floor()
                        > (frame_t / every).floor() =>
                {
                    frame_t + long
                }
                _ => frame_t + 1.0 / frames.fps,
            };
        }
    }
    (
        Recording {
            source,
            observer,
            path_delay: net.pulse_delay(),
        },
        Probes {
            stops_lost: loopback.stops_lost(),
            at: probes,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three runs of a cell, seeds 1, 2 and 3, meet the server's ticks at phases at least a
    /// fifth of a tick apart.
    #[test]
    fn neighbouring_seeds_meet_the_ticks_at_spread_phases() {
        let phases = [1, 2, 3].map(first_tick);
        for (i, a) in phases.iter().enumerate() {
            assert!((0.0..TICK).contains(a), "{phases:?}");
            for b in &phases[i + 1..] {
                assert!((a - b).abs() >= TICK / 5.0, "{phases:?}");
            }
        }
    }

    /// a player standing still keeps sending its unchanged state, and the server sends the
    /// observer nothing of it past the join
    #[test]
    fn a_standing_source_sends_nothing_after_the_join() {
        use crate::self_replica::server::Server;
        use dcl_component::proto_components::pulse;

        let mut sender = Sender::new(SOURCE_WALLET, PulseParcelGrid::default(), false);
        let mut server = Server::new(SOURCE_WALLET);
        let frames_a_tick = (TICK / SOURCE_FRAME).round() as usize;
        let (mut inputs, mut messages) = (0, Vec::new());
        for (i, frame) in Scenario::stand().frames.iter().enumerate() {
            if let Some(sent) = sender.frame(frame) {
                inputs += 1;
                server.input(frame.t * 1000.0, sent.state.expect("on the grid"));
            }
            if i % frames_a_tick == 0 {
                messages.extend(server.tick());
            }
        }
        assert!(inputs > 2, "the sender's keepalives: {inputs} inputs");
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(matches!(
            messages[0].0.message,
            Some(pulse::server_message::Message::PlayerJoined(_))
        ));
    }
}
