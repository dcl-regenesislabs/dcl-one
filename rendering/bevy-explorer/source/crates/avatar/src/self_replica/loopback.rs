//! The network between a sending client and an observing one, as both the replication rig and the
//! self replica run it: the sender's Pulse inputs cross its hop of the Pulse path to a model of the
//! Pulse server ([`Server`]), whose ticks cross the observer's hop to the Pulse decoder; its
//! scene-driven animation packets cross both hops of the LiveKit path; the observer's resync
//! requests go back up its own hop. Each hop is a [`Link`] of the [`Net`]'s conditions. What comes
//! out is what the observer's transports hand on ([`Arrival`]), each with its arrival time.
//!
//! The caller drives the clock: [`Loopback::send`] at each sent frame (and [`Loopback::teleport`]
//! at each teleport), [`Loopback::tick`] at each server tick and [`Loopback::deliver`] at each
//! observer frame, all in time order. Times are milliseconds on the caller's clock;
//! [`Loopback::new`]'s `clock` is the instant that clock reads zero at, from which the decoder's
//! receipts are stamped.

use std::{collections::VecDeque, time::Duration};

use alloy_core::primitives::Address;
use bevy::platform::time::Instant;
use comms::pulse::{PulseDecoder, PulseEvent, PulseParcelGrid, PulseReceipt};
use dcl_component::proto_components::{kernel::comms::rfc4, pulse};

use super::server::Server;
use crate::link_sim::{Delivery, Link, LinkSpec, LinkStats, Net};

/// What reaches the observer's avatar from the network. The transports have done their own
/// decoding (the Pulse decoder has rebuilt the state from its deltas); nothing of the avatar's
/// receive path has run.
#[derive(Debug, Clone)]
pub enum Arrival {
    /// A movement state of the source, as the Pulse decoder hands it on: `timestamp` is the server
    /// tick in seconds, and `teleport` marks a discontinuity.
    Movement {
        movement: Box<rfc4::Movement>,
        timestamp: f64,
        teleport: bool,
        /// How and when the decoder took the state in: its kind, sequence, clock epoch and the
        /// instant it was read.
        receipt: PulseReceipt,
    },
    /// A scene-driven animation packet of the source, as LiveKit delivers it.
    SceneAnim(rfc4::SceneDrivenAnimation),
}

/// What each hop did with its sends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoopbackStats {
    /// The sender's Pulse inputs, up to the server.
    pub pulse_up: LinkStats,
    /// The server's messages, down to the observer.
    pub pulse_down: LinkStats,
    /// The observer's resync requests, up to the server.
    pub resyncs_up: LinkStats,
    pub livekit_up: LinkStats,
    pub livekit_down: LinkStats,
}

/// `spec` as the observer's own connection has it: with its stall, and the stall's repeats.
fn observer_hop(net: &Net, spec: LinkSpec) -> LinkSpec {
    LinkSpec {
        stall: net.observer_stall,
        stall_every_ms: net.observer_stall_every_ms,
        ..spec
    }
}

/// What the sender sends up its Pulse connection.
enum Input {
    /// A movement input, unreliable and sequenced.
    State(pulse::PlayerState),
    /// A teleport, reliable.
    Teleport(pulse::TeleportRequest),
    /// A scene file its inputs name by index, reliable.
    Registration(pulse::SceneContentRegistration),
}

/// How many of the server's newest states [`Loopback::sent_ms_at`] remembers the send time of:
/// tens of seconds of a moving sender's, far more than a playback delay.
const PUBLISHED_KEPT: usize = 1024;

/// What reaches the observer on one of its connections.
enum Delivered {
    /// A Pulse message, and whether it went reliably.
    Pulse(pulse::ServerMessage, bool),
    LiveKit(rfc4::SceneDrivenAnimation),
}

pub struct Loopback {
    /// The sender's inputs, each with the time it was sent.
    inputs: Link<(f64, Input)>,
    /// The server's messages on the observer's connection, whose channels share its losses, each
    /// with whether it goes reliably.
    down: Link<(pulse::ServerMessage, bool)>,
    /// The observer's resync requests, back up that same connection.
    resyncs: Link<pulse::ResyncRequest>,
    livekit_up: Link<rfc4::SceneDrivenAnimation>,
    livekit_down: Link<rfc4::SceneDrivenAnimation>,
    server: Server,
    /// The subject's wallet.
    wallet: Address,
    decoder: PulseDecoder,
    clock: Instant,
    /// The server time of each state the server took (seconds) and when the sender sent it
    /// (milliseconds), oldest first.
    published: VecDeque<(f64, f64)>,
    /// Whether the delta that stops the subject is lost on the observer's hop, whatever the
    /// link's own losses ([`Self::lose_stops`]).
    #[cfg(test)]
    lose_stops: bool,
    /// The deltas lost so.
    #[cfg(test)]
    stops_lost: u64,
    /// The probes sent up the observer's hop ([`Self::probe`]).
    probes_sent: u64,
}

impl Loopback {
    /// The network of `net` between the sender of wallet `wallet` and the observer, with its
    /// draws from `seed`.
    pub fn new(net: &Net, seed: u64, wallet: Address, clock: Instant) -> Self {
        let draws = seed.wrapping_mul(16);
        Self {
            inputs: Link::new(net.pulse, draws + 1),
            down: Link::new(observer_hop(net, net.pulse), draws + 2),
            resyncs: Link::new(observer_hop(net, net.pulse), draws + 4),
            livekit_up: Link::new(net.livekit, draws + 5),
            livekit_down: Link::new(observer_hop(net, net.livekit), (draws + 5) ^ 0x5555),
            server: Server::new(wallet),
            wallet,
            decoder: PulseDecoder::new(PulseParcelGrid::default()),
            clock,
            published: VecDeque::new(),
            #[cfg(test)]
            lose_stops: false,
            #[cfg(test)]
            stops_lost: 0,
            probes_sent: 0,
        }
    }

    /// From now on, lose every delta that stops the subject on its way down to the observer, as
    /// an unreliable send the path lost: the server sends nothing after it while the subject
    /// stands.
    #[cfg(test)]
    pub fn lose_stops(&mut self) {
        self.lose_stops = true;
    }

    /// The deltas that stopped the subject and were lost ([`Self::lose_stops`]).
    #[cfg(test)]
    pub fn stops_lost(&self) -> u64 {
        self.stops_lost
    }

    /// The probes sent so far ([`Self::probe`]).
    pub fn probes_sent(&self) -> u64 {
        self.probes_sent
    }

    /// The observer's playback finds the subject silent in motion at `now_ms`, its newest state
    /// at `seq`: one resync request up its hop when the decoder lets the probe go
    /// ([`PulseDecoder::probe_at`]). Whether one went.
    pub fn probe(&mut self, now_ms: f64, seq: u32) -> bool {
        let now = self.instant(now_ms);
        let Some(request) = self.decoder.probe_at(self.wallet, seq, now) else {
            return false;
        };
        self.decoder.probe_sent(request.subject_id, now);
        self.probes_sent += 1;
        self.resyncs
            .send(now_ms, Delivery::ReliableOrdered, request);
        true
    }

    /// Change the network from the next transmission on; sends on their way keep their arrival.
    pub fn set_net(&mut self, net: &Net) {
        self.inputs.set_spec(net.pulse);
        self.down.set_spec(observer_hop(net, net.pulse));
        self.resyncs.set_spec(observer_hop(net, net.pulse));
        self.livekit_up.set_spec(net.livekit);
        self.livekit_down.set_spec(observer_hop(net, net.livekit));
    }

    /// What the sender sends at `now_ms`: its Pulse input (`None` off the Pulse grid, where the
    /// sender drops it) and its scene-driven animation packet, if any.
    pub fn send(
        &mut self,
        now_ms: f64,
        state: Option<pulse::PlayerState>,
        anim: Option<rfc4::SceneDrivenAnimation>,
    ) {
        if let Some(state) = state {
            self.inputs.send(
                now_ms,
                Delivery::UnreliableSequenced,
                (now_ms, Input::State(state)),
            );
        }
        if let Some(anim) = anim {
            self.livekit_up.send(now_ms, Delivery::Unreliable, anim);
        }
    }

    /// A scene file the sender registers at `now_ms`, reliable on its Pulse connection, for the
    /// inputs it sends from then on to name by index.
    pub fn register(&mut self, now_ms: f64, registration: pulse::SceneContentRegistration) {
        self.inputs.send(
            now_ms,
            Delivery::ReliableOrdered,
            (now_ms, Input::Registration(registration)),
        );
    }

    /// What the sender sends at `now_ms`, lost on the sender's own hop whatever that hop's
    /// conditions: its Pulse input when it has one (`state`) and its scene-driven animation packet
    /// when it has one (`anim`). Both go unreliable, so the observer sees an ordinary loss; a
    /// teleport, which goes reliable, is never lost so.
    pub fn lose(&mut self, now_ms: f64, state: bool, anim: bool) {
        if state {
            self.inputs.send_lost(now_ms);
        }
        if anim {
            self.livekit_up.send_lost(now_ms);
        }
    }

    /// A teleport the sender sends at `now_ms`, reliable on its Pulse connection, as the client
    /// sends one when its player is moved at once.
    pub fn teleport(&mut self, now_ms: f64, request: pulse::TeleportRequest) {
        self.inputs.send(
            now_ms,
            Delivery::ReliableOrdered,
            (now_ms, Input::Teleport(request)),
        );
    }

    /// One server tick at `now_ms`: the server takes the inputs and resync requests that arrived,
    /// and sends the observer what changed.
    pub fn tick(&mut self, now_ms: f64) {
        for (at, (sent_ms, input)) in self.inputs.deliver(now_ms) {
            let published = match input {
                Input::State(state) => self.server.input(at, state),
                Input::Teleport(request) => Some(self.server.teleport(at, request)),
                Input::Registration(registration) => self.server.register(at, registration),
            };
            if let Some(server_secs) = published {
                if self.published.len() == PUBLISHED_KEPT {
                    self.published.pop_front();
                }
                self.published.push_back((server_secs, sent_ms));
            }
        }
        for (_, request) in self.resyncs.deliver(now_ms) {
            self.server.resync(request);
        }
        #[cfg(test)]
        let stop = self.lose_stops && self.server.stops();
        for (message, reliable) in self.server.tick() {
            #[cfg(test)]
            if stop && !reliable {
                self.stops_lost += 1;
                continue;
            }
            let delivery = if reliable {
                Delivery::ReliableOrdered
            } else {
                Delivery::UnreliableSequenced
            };
            self.down.send(now_ms, delivery, (message, reliable));
        }
    }

    /// Everything that has reached the observer by `now_ms`, in arrival order, each with its
    /// arrival in milliseconds. The Pulse decoder reads each message at its arrival; the resync
    /// requests it makes go back up at `now_ms`, the observer's frame.
    pub fn deliver(&mut self, now_ms: f64) -> Vec<(f64, Arrival)> {
        // the relay forwards each send as it arrives
        for (at, anim) in self.livekit_up.deliver(now_ms) {
            self.livekit_down.send(at, Delivery::Unreliable, anim);
        }
        let mut arrived: Vec<(f64, Delivered)> = self
            .down
            .deliver(now_ms)
            .into_iter()
            .map(|(at, (message, reliable))| (at, Delivered::Pulse(message, reliable)))
            .chain(
                self.livekit_down
                    .deliver(now_ms)
                    .into_iter()
                    .map(|(at, anim)| (at, Delivered::LiveKit(anim))),
            )
            .collect();
        arrived.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut arrivals = Vec::with_capacity(arrived.len());
        for (at_ms, delivered) in arrived {
            let (message, reliable) = match delivered {
                Delivered::LiveKit(anim) => {
                    arrivals.push((at_ms, Arrival::SceneAnim(anim)));
                    continue;
                }
                Delivered::Pulse(message, reliable) => (message, reliable),
            };
            let at = self.instant(at_ms);
            for event in self.decoder.handle_received(message, at, at, reliable) {
                match event {
                    PulseEvent::Movement {
                        movement,
                        timestamp,
                        teleport,
                        receipt,
                        ..
                    } => arrivals.push((
                        at_ms,
                        Arrival::Movement {
                            movement,
                            timestamp,
                            teleport,
                            receipt,
                        },
                    )),
                    // the observer sends what it handles this frame, in time order with the
                    // retries below
                    PulseEvent::Resync(request) => {
                        self.resyncs
                            .send(now_ms, Delivery::ReliableOrdered, request)
                    }
                    _ => {}
                }
            }
        }
        for event in self.decoder.retry_resyncs(self.instant(now_ms)) {
            if let PulseEvent::Resync(request) = event {
                self.resyncs
                    .send(now_ms, Delivery::ReliableOrdered, request);
            }
        }
        arrivals
    }

    /// When the sender sent what the server holds at `server_secs`, milliseconds: between two
    /// states the server took, in proportion; before the first or past the last it remembers, at
    /// that one's offset. `None` before the server took any.
    pub fn sent_ms_at(&self, server_secs: f64) -> Option<f64> {
        let after = self
            .published
            .partition_point(|(secs, _)| *secs <= server_secs);
        let at_offset = |(secs, sent_ms): (f64, f64)| sent_ms + (server_secs - secs) * 1000.0;
        match (
            after.checked_sub(1).map(|i| self.published[i]),
            self.published.get(after).copied(),
        ) {
            (Some((secs_a, sent_a)), Some((secs_b, sent_b))) => {
                let share = (server_secs - secs_a) / (secs_b - secs_a);
                Some(sent_a + share * (sent_b - sent_a))
            }
            (Some(one), None) | (None, Some(one)) => Some(at_offset(one)),
            (None, None) => None,
        }
    }

    pub fn stats(&self) -> LoopbackStats {
        LoopbackStats {
            pulse_up: self.inputs.stats(),
            pulse_down: self.down.stats(),
            resyncs_up: self.resyncs.stats(),
            livekit_up: self.livekit_up.stats(),
            livekit_down: self.livekit_down.stats(),
        }
    }

    fn instant(&self, ms: f64) -> Instant {
        self.clock + Duration::try_from_secs_f64(ms / 1000.0).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use comms::pulse::PulseSampleKind;

    use super::*;

    const WALLET: Address = Address::repeat_byte(0xbb);

    /// A Pulse input at `x` metres east of the grid's origin parcel, moving east.
    fn state(x: f32) -> pulse::PlayerState {
        let movement = rfc4::Movement {
            position_x: x,
            position_y: 0.0,
            position_z: 8.0,
            velocity_x: 2.0,
            is_grounded: true,
            ..Default::default()
        };
        comms::pulse::from_movement(&movement, &PulseParcelGrid::default())
            .expect("on the Pulse grid")
    }

    fn anim(sequence: u32) -> rfc4::SceneDrivenAnimation {
        rfc4::SceneDrivenAnimation {
            scene_hash: Some("scene".into()),
            content_hash: Some("Walk".into()),
            speed: Some(1.0),
            origin_address: Some(format!("{WALLET:#x}")),
            sequence: Some(sequence),
            ..Default::default()
        }
    }

    /// Run the loopback for `secs`, sending an input every 100 ms and an animation packet with the
    /// first one, ticking every 50 ms and delivering every 10 ms.
    fn run(net: &Net, secs: f64) -> (Loopback, Vec<(f64, Arrival)>) {
        let mut loopback = Loopback::new(net, 1, WALLET, Instant::now());
        let mut arrivals = Vec::new();
        let mut t = 0.0;
        while t <= secs * 1000.0 {
            if t % 50.0 == 0.0 {
                loopback.tick(t);
            }
            arrivals.extend(loopback.deliver(t));
            if t % 100.0 == 0.0 {
                let sent = t / 100.0;
                loopback.send(
                    t,
                    Some(state(sent as f32 * 0.2)),
                    (sent == 0.0).then(|| anim(1)),
                );
            }
            t += 10.0;
        }
        (loopback, arrivals)
    }

    /// A clip the sender names in its Pulse inputs, by a file it registered, reaches the observer
    /// with its movements: its key first, so the join that names it resolves, and a clip changed
    /// between two ticks as a state of its own, stamped when the server took the change in.
    #[test]
    fn a_clip_in_the_pulse_inputs_reaches_the_observer_with_its_movements() {
        let mut loopback = Loopback::new(&Net::N0, 1, WALLET, Instant::now());
        let playing = |x: f32, clip: u32| pulse::PlayerState {
            scene_animation: Some(pulse::SceneAnimation {
                clip: Some(clip),
                ..Default::default()
            }),
            ..state(x)
        };
        for (index, clip) in [(1, "Walk"), (2, "Run")] {
            loopback.register(
                0.0,
                pulse::SceneContentRegistration {
                    index,
                    scene_hash: "scene".into(),
                    content_hash: clip.into(),
                },
            );
        }
        loopback.send(0.0, Some(playing(0.0, 1)), None);
        loopback.tick(50.0);
        // between two ticks: the clip changes, then the player moves on with it
        loopback.send(60.0, Some(playing(0.2, 2)), None);
        loopback.send(80.0, Some(playing(0.4, 2)), None);
        loopback.tick(100.0);

        let states: Vec<(PulseSampleKind, f64, Option<String>)> = loopback
            .deliver(200.0)
            .into_iter()
            .filter_map(|(_, arrival)| match arrival {
                Arrival::Movement {
                    movement,
                    timestamp,
                    receipt,
                    ..
                } => Some((
                    receipt.kind,
                    // when the server took the state in, on the sender's clock, milliseconds
                    (timestamp * 1000.0).round() - super::super::server::CLOCK_START_MS,
                    movement
                        .scene_driven_animation
                        .and_then(|animation| animation.content_hash),
                )),
                Arrival::SceneAnim(_) => None,
            })
            .collect();
        assert_eq!(
            states,
            [
                (PulseSampleKind::Join, 5.0, Some("Walk".to_owned())),
                (PulseSampleKind::Change, 65.0, Some("Run".to_owned())),
                (PulseSampleKind::Delta, 85.0, None),
            ]
        );
    }

    /// A clip the sender's inputs name before its file's registration reaches the server, with a
    /// sound registered after it, plays once the last of those registrations arrives, as a change
    /// made when the first of those inputs arrived and where the player was then.
    #[test]
    fn a_clip_named_before_its_registration_arrives_keeps_the_time_it_was_named() {
        let mut loopback = Loopback::new(&Net::N0, 1, WALLET, Instant::now());
        let playing = |x: f32, clip: u32| pulse::PlayerState {
            scene_animation: Some(pulse::SceneAnimation {
                clip: Some(clip),
                ..Default::default()
            }),
            ..state(x)
        };
        let registration = |index, clip: &str| pulse::SceneContentRegistration {
            index,
            scene_hash: "scene".into(),
            content_hash: clip.into(),
        };
        loopback.register(0.0, registration(1, "Walk"));
        loopback.send(0.0, Some(playing(0.0, 1)), None);
        loopback.tick(50.0);
        // the inputs that name the new clip reach the server ahead of its registration, the
        // first with the clip's sound
        let mut with_sound = playing(0.2, 2);
        with_sound.scene_animation.as_mut().unwrap().sounds = vec![3];
        loopback.send(60.0, Some(with_sound), None);
        loopback.send(80.0, Some(playing(0.4, 2)), None);
        loopback.register(90.0, registration(2, "Run"));
        loopback.register(90.0, registration(3, "Splash"));
        loopback.tick(100.0);

        let states: Vec<(PulseSampleKind, f64, f32, Option<(String, Vec<String>)>)> = loopback
            .deliver(200.0)
            .into_iter()
            .filter_map(|(_, arrival)| match arrival {
                Arrival::Movement {
                    movement,
                    timestamp,
                    receipt,
                    ..
                } => Some((
                    receipt.kind,
                    (timestamp * 1000.0).round() - super::super::server::CLOCK_START_MS,
                    (movement.position_x * 10.0).round() / 10.0,
                    movement.scene_driven_animation.and_then(|animation| {
                        Some((animation.content_hash?, animation.sound_content_hashes))
                    }),
                )),
                Arrival::SceneAnim(_) => None,
            })
            .collect();
        assert_eq!(
            states,
            [
                (
                    PulseSampleKind::Join,
                    5.0,
                    0.0,
                    Some(("Walk".to_owned(), Vec::new()))
                ),
                (
                    PulseSampleKind::Change,
                    65.0,
                    0.2,
                    Some(("Run".to_owned(), vec!["Splash".to_owned()]))
                ),
                (PulseSampleKind::Delta, 95.0, 0.4, None),
            ]
        );
    }

    /// what the player sends comes back as another player's movement and animation, the first
    /// state as a join, the rest as deltas, after both hops and the wait for the server's tick
    #[test]
    fn what_the_sender_sends_reaches_the_observer_as_a_remote_players() {
        let (loopback, arrivals) = run(&Net::N0, 1.0);
        let movements: Vec<(f64, &PulseReceipt, f32)> = arrivals
            .iter()
            .filter_map(|(at, arrival)| match arrival {
                Arrival::Movement {
                    receipt, movement, ..
                } => Some((*at, receipt, movement.position_x)),
                _ => None,
            })
            .collect();
        assert!(movements.len() >= 8, "{} movements", movements.len());
        assert_eq!(movements[0].1.kind, PulseSampleKind::Join);
        assert!(movements[1..]
            .iter()
            .all(|(_, receipt, _)| receipt.kind == PulseSampleKind::Delta));
        // positions come back in order, quantized to the grid
        assert!(movements.windows(2).all(|w| w[0].2 < w[1].2));
        // the first input, sent at 0, reaches the server at 5 ms, waits for the tick at 50 ms and
        // takes 5 ms more down
        assert_eq!(movements[0].0, 55.0);
        let anims: Vec<f64> = arrivals
            .iter()
            .filter_map(|(at, arrival)| matches!(arrival, Arrival::SceneAnim(_)).then_some(*at))
            .collect();
        assert_eq!(anims, vec![10.0]);
        let stats = loopback.stats();
        assert_eq!(stats.pulse_up.sent, 11);
        assert_eq!(stats.livekit_down.delivered, 1);
        assert_eq!(stats.resyncs_up.sent, 0);
    }

    /// an impaired path delays what comes back by its delay, and a later change of conditions
    /// applies from the next send on
    #[test]
    fn a_new_net_applies_from_the_next_send() {
        let mut loopback = Loopback::new(&Net::CLEAN, 1, WALLET, Instant::now());
        loopback.send(0.0, None, Some(anim(1)));
        loopback.set_net(&Net::both("slow", LinkSpec::delay(100.0)));
        loopback.send(1.0, None, Some(anim(2)));
        let at: Vec<f64> = loopback
            .deliver(10_000.0)
            .into_iter()
            .map(|(at, _)| at)
            .collect();
        // the first packet crossed the sender's hop before the change and the observer's after it;
        // the second crossed both slow hops
        assert_eq!(at, vec![100.0, 201.0]);
    }

    /// Run the loopback for `secs` with seed `seed`, as [`run`] does, and give what reached the
    /// observer as one line a delivery: its arrival, then the movement's sequence, kind, server
    /// tick, position and teleport flag, or the animation packet's sequence.
    fn deliveries(net: &Net, seed: u64, secs: f64) -> Vec<String> {
        let mut loopback = Loopback::new(net, seed, WALLET, Instant::now());
        let mut lines = Vec::new();
        let mut t = 0.0;
        while t <= secs * 1000.0 {
            if t % 50.0 == 0.0 {
                loopback.tick(t);
            }
            for (at, arrival) in loopback.deliver(t) {
                lines.push(match arrival {
                    Arrival::Movement {
                        movement,
                        timestamp,
                        teleport,
                        receipt,
                    } => format!(
                        "{at} m {} {:?} {timestamp} {} {teleport}",
                        receipt.seq, receipt.kind, movement.position_x
                    ),
                    Arrival::SceneAnim(anim) => format!("{at} a {}", anim.sequence()),
                });
            }
            if t % 100.0 == 0.0 {
                let sent = t / 100.0;
                loopback.send(
                    t,
                    Some(state((sent as f32 * 0.2) % 15.0)),
                    Some(anim(sent as u32 + 1)),
                );
            }
            t += 10.0;
        }
        lines
    }

    /// FNV-1a over the lines, so a snapshot of thousands of deliveries fits in a test.
    fn digest(lines: &[String]) -> u64 {
        lines
            .iter()
            .flat_map(|line| line.bytes().chain(*b"\n"))
            .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            })
    }

    /// The same seed under the same conditions delivers the same, as recorded: the replication
    /// rig's cells replay through this loopback, so a change to what it draws or delivers would
    /// change every cell's recorded values. A change that means to must record these again.
    #[test]
    fn the_deliveries_of_a_seed_are_as_recorded() {
        let recorded: [(&Net, u64, usize, u64); 4] = [
            (&Net::N1, 1, 200, 8060780293596321232),
            (&Net::N2, 7, 181, 16892605241087558035),
            (&Net::N3, 2, 153, 7155731098186326524),
            (&Net::N4, 3, 197, 13981445260359750671),
        ];
        let mut got = Vec::new();
        for (net, seed, _, _) in recorded {
            let lines = deliveries(net, seed, 10.0);
            got.push((net.name, seed, lines.len(), digest(&lines)));
        }
        let expected: Vec<_> = recorded
            .iter()
            .map(|(net, seed, len, digest)| (net.name, *seed, *len, *digest))
            .collect();
        assert_eq!(got, expected);
    }

    /// a teleport goes up reliable and comes back as the server's teleport, standing at the
    /// new place, and the movements after it as deltas from there; the send time of what the
    /// server took is remembered by its server time
    #[test]
    fn a_teleport_comes_back_as_one() {
        let mut loopback = Loopback::new(&Net::N0, 1, WALLET, Instant::now());
        let mut arrivals = Vec::new();
        let mut t = 0.0;
        while t <= 1000.0 {
            if t % 50.0 == 0.0 {
                loopback.tick(t);
            }
            arrivals.extend(loopback.deliver(t));
            if t % 100.0 == 0.0 {
                let x = if t < 500.0 { t as f32 / 500.0 } else { 9.0 };
                if t == 500.0 {
                    let parcel = PulseParcelGrid::default()
                        .encode_to_parcel(bevy::math::Vec3::new(9.0, 0.0, 8.0))
                        .unwrap();
                    loopback.teleport(
                        t,
                        pulse::TeleportRequest {
                            parcel_index: parcel.0,
                            position_x: pulse::TeleportRequest::position_x_quantized(parcel.1.x),
                            position_y: pulse::TeleportRequest::position_y_quantized(parcel.1.y),
                            position_z: pulse::TeleportRequest::position_z_quantized(parcel.1.z),
                            realm: String::new(),
                        },
                    );
                }
                loopback.send(t, Some(state(x)), None);
            }
            t += 10.0;
        }
        let movements: Vec<(f64, bool, PulseSampleKind, f32)> = arrivals
            .iter()
            .filter_map(|(at, arrival)| match arrival {
                Arrival::Movement {
                    movement,
                    teleport,
                    receipt,
                    ..
                } => Some((*at, *teleport, receipt.kind, movement.position_x)),
                _ => None,
            })
            .collect();
        let teleports: Vec<_> = movements[1..].iter().filter(|m| m.1).collect();
        assert_eq!(teleports.len(), 1, "{movements:?}");
        let (at, _, kind, x) = *teleports[0];
        // sent at 500, 5 ms up, the tick at 550 and 5 ms down
        assert_eq!(at, 555.0);
        assert_eq!(kind, PulseSampleKind::Teleport);
        assert!((x - 9.0).abs() < 0.1, "{x}");
        assert!(movements
            .iter()
            .filter(|m| m.0 > at)
            .all(|m| m.2 == PulseSampleKind::Delta));
        // the teleport reached the server at 505 ms, sent at 500
        let server_secs = (super::super::server::CLOCK_START_MS + 505.0) / 1000.0;
        assert_eq!(loopback.sent_ms_at(server_secs), Some(500.0));
    }

    /// A resync request crosses the observer's connection, so the observer's stall holds it.
    #[test]
    fn the_observers_stall_holds_its_resync_requests() {
        let net = Net::N4;
        let (stall_start, stall_end) = net.observer_stall.expect("N4 stalls");
        let mut loopback = Loopback::new(&net, 0, WALLET, Instant::now());
        loopback.resyncs.send(
            stall_start + 100.0,
            Delivery::ReliableOrdered,
            pulse::ResyncRequest::default(),
        );
        assert!(loopback.resyncs.deliver(stall_end - 1.0).is_empty());
        let delivered = loopback.resyncs.deliver(f64::INFINITY);
        assert_eq!(delivered.len(), 1);
        assert!(delivered[0].0 >= stall_end, "{}", delivered[0].0);
    }

    /// N9's observer hop is out for 2 s every 10 s: nothing reaches the observer inside an
    /// outage, and the subject's state comes again within a resync of its end. The hop's jitter
    /// reorders the deltas the outage released together, the sequenced channel drops the ones
    /// overtaken, and the decoder asks for the full state across the gap
    #[test]
    fn a_handover_holds_the_observer_every_ten_seconds() {
        let net = Net::N9;
        let (_, arrivals) = run(&net, 15.0);
        let at: Vec<f64> = arrivals.iter().map(|(at, _)| *at).collect();
        let hop = net.pulse.one_way_ms + net.pulse.jitter_ms;
        // the release, the request up at the next delivery, the server's next tick, the reply
        // down
        let resync = hop + 10.0 + hop + 50.0 + hop;
        for (start, end) in [(2000.0, 4000.0), (12_000.0, 14_000.0)] {
            assert!(!at.iter().any(|t| (start..end).contains(t)), "{at:?}");
            assert!(at.iter().any(|t| (end..end + resync).contains(t)), "{at:?}");
        }
        assert!(at.iter().any(|t| (5000.0..11_000.0).contains(t)));
    }
}
