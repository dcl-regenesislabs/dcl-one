//! One run: a scenario played through the sender, the network, the Pulse server and decoder into a
//! [`Receiver`], on one virtual clock. Records the source's avatar at each of its frames and the
//! observer's at each of its own.

use std::time::Duration;

use alloy_core::primitives::Address;
use bevy::{math::Vec3, platform::time::Instant};
use comms::pulse::{PulseDecoder, PulseEvent, PulseParcelGrid};
use dcl_component::proto_components::{kernel::comms::rfc4, pulse};

use super::{
    link_sim::{Delivery, Link, LinkSpec},
    sender::Sender,
    server::Server,
    source::{Scenario, SOURCE_FRAME},
    Arrival, Clip, Net, Receiver,
};

/// The source player's wallet.
pub const SOURCE_WALLET: Address = Address::repeat_byte(0xaa);
/// The Pulse server's tick for the source's tier as the observer sees it, seconds.
pub(super) const TICK: f64 = 0.05;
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
}

pub struct Recording {
    /// At the source's frames, `SOURCE_FRAME` apart.
    pub source: Vec<Sample>,
    /// At the observer's frames, from the first the avatar is placed in.
    pub observer: Vec<Sample>,
    /// The mean time the Pulse path takes, seconds.
    pub path_delay: f64,
}

/// What reaches the observer on one of its connections.
enum Delivered {
    Pulse(pulse::ServerMessage),
    LiveKit(rfc4::SceneDrivenAnimation),
}

/// One direction of one path, as two hops: the source's and the observer's.
struct Path<T> {
    up: Link<T>,
    down: Link<T>,
    delivery: Delivery,
}

impl<T> Path<T> {
    fn new(up: LinkSpec, down: LinkSpec, delivery: Delivery, seed: u64) -> Self {
        Self {
            up: Link::new(up, seed),
            down: Link::new(down, seed ^ 0x5555),
            delivery,
        }
    }

    /// The relay forwards each send as it arrives.
    fn relay(&mut self, now_ms: f64) {
        for (at, payload) in self.up.deliver(now_ms) {
            self.down.send(at, self.delivery, payload);
        }
    }
}

/// `spec` as the observer's own connection has it: with its stall.
fn observer_hop(net: &Net, spec: LinkSpec) -> LinkSpec {
    LinkSpec {
        stall: net.observer_stall,
        ..spec
    }
}

/// The Pulse path's links: the source's inputs up, the server's ticks down on the observer's
/// connection, whose two channels share its losses, and the observer's resync requests back up
/// that same connection.
struct PulseLinks {
    inputs: Link<pulse::PlayerState>,
    down: Link<pulse::ServerMessage>,
    resyncs: Link<pulse::ResyncRequest>,
}

impl PulseLinks {
    fn new(net: &Net, draws: u64) -> Self {
        Self {
            inputs: Link::new(net.pulse, draws + 1),
            down: Link::new(observer_hop(net, net.pulse), draws + 2),
            resyncs: Link::new(observer_hop(net, net.pulse), draws + 4),
        }
    }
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
    let grid = PulseParcelGrid::default();
    let mut tick_t = first_tick(seed);
    let draws = seed.wrapping_mul(16);
    let PulseLinks {
        mut inputs,
        mut down,
        mut resyncs,
    } = PulseLinks::new(net, draws);
    let mut livekit = Path::new(
        net.livekit,
        observer_hop(net, net.livekit),
        Delivery::Unreliable,
        draws + 5,
    );

    let mut sender = Sender::new(SOURCE_WALLET, grid);
    let mut server = Server::new(SOURCE_WALLET);
    let mut decoder = PulseDecoder::new(grid);
    let clock = Instant::now();
    let instant = |t: f64| clock + Duration::from_secs_f64(t);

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
            if let Some(sent) = sender.frame(&frame) {
                if let Some(state) = sent.state {
                    inputs.send(now_ms, Delivery::UnreliableSequenced, state);
                }
                if let Some(anim) = sent.anim {
                    livekit.up.send(now_ms, livekit.delivery, anim);
                }
            }
            source.push(Sample {
                t: source_t,
                pos: frame.pos,
                yaw: frame.yaw,
                selection: Some((frame.clip, frame.transition)),
            });
            source_i += 1;
        } else if now == tick_t {
            for (at, state) in inputs.deliver(now_ms) {
                server.input(at, state);
            }
            for (_, request) in resyncs.deliver(now_ms) {
                server.resync(request);
            }
            if let Some((message, reliable)) = server.tick() {
                let delivery = if reliable {
                    Delivery::ReliableOrdered
                } else {
                    Delivery::UnreliableSequenced
                };
                down.send(now_ms, delivery, message);
            }
            tick_t += TICK;
        } else {
            livekit.relay(now_ms);
            let mut arrived: Vec<(f64, Delivered)> = down
                .deliver(now_ms)
                .into_iter()
                .map(|(at, message)| (at, Delivered::Pulse(message)))
                .chain(
                    livekit
                        .down
                        .deliver(now_ms)
                        .into_iter()
                        .map(|(at, anim)| (at, Delivered::LiveKit(anim))),
                )
                .collect();
            arrived.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (at_ms, delivered) in arrived {
                let at = at_ms / 1000.0;
                let message = match delivered {
                    Delivered::LiveKit(anim) => {
                        receiver.receive(at, Arrival::SceneAnim(anim));
                        continue;
                    }
                    Delivered::Pulse(message) => message,
                };
                for event in decoder.handle_at(message, instant(at)) {
                    match event {
                        PulseEvent::Movement {
                            movement,
                            timestamp,
                            teleport,
                            ..
                        } => receiver.receive(
                            at,
                            Arrival::Movement {
                                movement,
                                timestamp,
                                teleport,
                            },
                        ),
                        // the observer sends what it handles this frame, in time order with
                        // the retries below
                        PulseEvent::Resync(request) => {
                            resyncs.send(now_ms, Delivery::ReliableOrdered, request)
                        }
                        _ => {}
                    }
                }
            }
            for event in decoder.retry_resyncs(instant(now)) {
                if let PulseEvent::Resync(request) = event {
                    resyncs.send(now_ms, Delivery::ReliableOrdered, request);
                }
            }

            if let Some(pose) = receiver.frame(now) {
                observer.push(Sample {
                    t: now,
                    pos: pose.pos,
                    yaw: pose.yaw,
                    selection: pose.anim,
                });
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
    Recording {
        source,
        observer,
        path_delay: net.pulse_delay(),
    }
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

    /// A resync request crosses the observer's connection, so the observer's stall holds it.
    #[test]
    fn the_observers_stall_holds_its_resync_requests() {
        let net = Net::N4;
        let (stall_start, stall_end) = net.observer_stall.expect("N4 stalls");
        let mut resyncs = PulseLinks::new(&net, 0).resyncs;
        resyncs.send(
            stall_start + 100.0,
            Delivery::ReliableOrdered,
            pulse::ResyncRequest::default(),
        );
        assert!(resyncs.deliver(stall_end - 1.0).is_empty());
        let delivered = resyncs.deliver(f64::INFINITY);
        assert_eq!(delivered.len(), 1);
        assert!(delivered[0].0 >= stall_end, "{}", delivered[0].0);
    }
}
