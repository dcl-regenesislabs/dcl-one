//! A seeded model of one network path, for replaying the movement and animation of another player
//! under chosen network conditions: delay, jitter, rare long delays, loss in bursts, reordering and
//! a stall. It knows nothing of Bevy or of what it carries, and draws from its own generator, so
//! the same seed gives the same deliveries on every run and platform. The replication rig's tests
//! replay scripted players through it, and the self replica (`crate::self_replica`) sends this
//! client's own player through it.
//!
//! A [`Link`] is one direction of one connection, and each send names the delivery of its channel:
//! Pulse inputs and deltas go unreliable and sequenced, Pulse joins, full states, emotes and
//! resyncs go reliable and ordered, and LiveKit data goes unreliable. The channels of a link share
//! its path: one chain of losses, one generator of delays and one stall, so a burst that loses a
//! delta also holds back the reliable send beside it. The loss chain steps once a transmission, in
//! time order. A reliable channel loses nothing: a lost send is sent again after a retransmission
//! timeout that doubles on each retry, and what follows it on that channel waits for it, as ENet's
//! reliable channel does. A retry is a transmission of its own when its timeout runs out, so it
//! meets the chain as the transmissions made meanwhile left it, not still inside the burst that
//! lost the first try.
//!
//! It models each channel's delivery rather than running ENet's own wire, as the Pulse transport's
//! seeded tests in `comms` do: a model is fast enough to replay many runs in a unit test, and it
//! delivers the same in every build.
//!
//! Times are milliseconds on the caller's clock, as `f64`.

use std::collections::VecDeque;

/// How far a non-reordering jitter's draws may fall from the mean, in standard deviations.
pub(crate) const TRUNCATION_STD: f64 = 3.0;

/// How each send's delay varies around [`LinkSpec::one_way_ms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Jitter {
    /// Off by up to [`LinkSpec::jitter_ms`] either way, drawn uniformly and independently: a send
    /// can overtake the one before it.
    #[default]
    Uniform,
    /// RFC 8868's non-reordering bounded delay variation: off by a Gaussian of standard deviation
    /// [`LinkSpec::jitter_ms`], cut at three of them, and no send arrives before the one sent
    /// before it on the link. A send held back holds back the ones behind it, which then arrive
    /// together. Only [`LinkSpec::reorder`] reorders.
    NonReordering,
}

/// Rare long delays on top of the jitter, as a congested or wireless hop adds them: this share of
/// sends takes an extra delay drawn from an exponential distribution of this mean, cut at the
/// maximum. Under [`Jitter::NonReordering`] the sends behind a delayed one wait for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tail {
    /// The share of sends delayed, in `[0, 1]`.
    pub share: f64,
    pub mean_ms: f64,
    pub max_ms: f64,
}

/// The conditions of one direction of a path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinkSpec {
    /// The delay every send takes, before jitter.
    pub one_way_ms: f64,
    /// How far each send's delay varies: the bound either way under [`Jitter::Uniform`], the
    /// standard deviation under [`Jitter::NonReordering`].
    pub jitter_ms: f64,
    pub jitter_shape: Jitter,
    pub tail: Option<Tail>,
    /// The share of sends lost, in `[0, 1)`.
    pub loss: f64,
    /// The mean number of sends a loss lasts. `1` or less loses each send on its own; more loses
    /// them in runs of that mean length (a two-state Gilbert-Elliott chain), at the same share.
    pub burst_len: f64,
    /// The share of sends held back by an extra [`Self::reorder_delay_ms`], so that later sends
    /// overtake them.
    pub reorder: f64,
    /// How long a reordered send is held back; `None` for [`Self::reorder_delay_ms`]'s default.
    pub reorder_ms: Option<f64>,
    /// The path is blocked from the first time to the second: sends made then, and sends on their
    /// way that would arrive then, wait in it and leave together at its end.
    pub stall: Option<(f64, f64)>,
    /// The stall comes back this often from its start, milliseconds, as a mobile link's handovers
    /// do; `None` stalls once.
    pub stall_every_ms: Option<f64>,
}

impl LinkSpec {
    /// A path that delivers everything after `one_way_ms`.
    pub const fn delay(one_way_ms: f64) -> Self {
        Self {
            one_way_ms,
            jitter_ms: 0.0,
            jitter_shape: Jitter::Uniform,
            tail: None,
            loss: 0.0,
            burst_len: 1.0,
            reorder: 0.0,
            reorder_ms: None,
            stall: None,
            stall_every_ms: None,
        }
    }

    /// How long a reordered send is held back beyond its delay: [`Self::reorder_ms`], or by
    /// default the jitter, and no less than 20 ms.
    pub fn reorder_delay_ms(&self) -> f64 {
        self.reorder_ms.unwrap_or(self.jitter_ms.max(20.0))
    }

    /// How long a reliable channel waits before sending a lost send again the first time: the
    /// round trip plus four times its spread, as ENet estimates it, and no less than 30 ms. Each
    /// further retry waits twice as long as the one before, as ENet's backoff does.
    pub fn retransmit_timeout_ms(&self) -> f64 {
        (2.0 * self.one_way_ms + 4.0 * self.jitter_ms).max(30.0)
    }
}

/// How a channel delivers. A link carries at most one channel of each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Each send arrives once or not at all, in whatever order the path leaves them.
    Unreliable,
    /// As [`Self::Unreliable`], and a send older than one already delivered is dropped.
    UnreliableSequenced,
    /// Every send arrives, in the order sent.
    ReliableOrdered,
}

/// What a link did with its sends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkStats {
    pub sent: u64,
    /// Sends the path lost and that never arrived (unreliable channels only).
    pub lost: u64,
    /// Lost transmissions a reliable channel sent again.
    pub retransmits: u64,
    /// Sends handed over by [`Link::deliver`].
    pub delivered: u64,
    /// Sends the sequenced channel dropped because a newer one arrived first.
    pub dropped_stale: u64,
}

struct InFlight<T> {
    arrival_ms: f64,
    index: u64,
    delivery: Delivery,
    payload: T,
}

/// A reliable send the path has not yet got through, or one waiting for an earlier one to.
struct Reliable<T> {
    index: u64,
    payload: T,
    /// When its next transmission goes, and the timeout after that one; `None` once one got
    /// through.
    next_attempt: Option<(f64, f64)>,
    /// When the transmission that got through arrives, before it waits for the sends ahead.
    arrival_ms: f64,
}

/// One direction of one connection, with its channels.
pub struct Link<T> {
    spec: LinkSpec,
    random: u64,
    /// Whether the Gilbert-Elliott chain is in its losing state.
    losing: bool,
    next_index: u64,
    /// The arrival of the last reliable send, which every later one waits for.
    last_reliable_arrival_ms: f64,
    /// Reliable sends, in order, from the oldest one not yet through.
    reliable: VecDeque<Reliable<T>>,
    /// The newest send the sequenced channel delivered.
    newest_sequenced: Option<u64>,
    /// The latest arrival so far, which no later send may come before under
    /// [`Jitter::NonReordering`].
    clump_floor_ms: f64,
    in_flight: Vec<InFlight<T>>,
    stats: LinkStats,
}

impl<T> Link<T> {
    pub fn new(spec: LinkSpec, seed: u64) -> Self {
        Self {
            spec,
            // xorshift never leaves zero
            random: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            losing: false,
            next_index: 0,
            last_reliable_arrival_ms: f64::NEG_INFINITY,
            reliable: VecDeque::new(),
            newest_sequenced: None,
            clump_floor_ms: f64::NEG_INFINITY,
            in_flight: Vec::new(),
            stats: LinkStats::default(),
        }
    }

    /// Change the conditions from the next transmission on. Sends already on their way keep the
    /// arrival they were given.
    pub fn set_spec(&mut self, spec: LinkSpec) {
        self.spec = spec;
    }

    pub fn stats(&self) -> LinkStats {
        self.stats
    }

    /// Sends still in the path.
    #[cfg(test)]
    pub fn in_flight(&self) -> usize {
        self.in_flight.len() + self.reliable.len()
    }

    /// A uniform draw in `[0, 1)`.
    fn draw(&mut self) -> f64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        (self.random >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Whether the path loses the next transmission.
    fn lose(&mut self) -> bool {
        let loss = self.spec.loss.clamp(0.0, 0.999);
        if loss <= 0.0 {
            return false;
        }
        if self.spec.burst_len <= 1.0 {
            return self.draw() < loss;
        }
        // Leave the losing state after a mean of `burst_len` sends; enter it at the rate that keeps
        // the long-run share at `loss`.
        let leave = 1.0 / self.spec.burst_len;
        let enter = loss * leave / (1.0 - loss);
        let roll = self.draw();
        self.losing = if self.losing {
            roll >= leave
        } else {
            roll < enter
        };
        self.losing
    }

    /// A standard normal draw cut at [`TRUNCATION_STD`]: a draw past it is drawn again.
    fn truncated_gaussian(&mut self) -> f64 {
        loop {
            // Box-Muller; `1 - draw` is in (0, 1], so its logarithm is finite
            let radius = (-2.0 * (1.0 - self.draw()).ln()).sqrt();
            let z = radius * (std::f64::consts::TAU * self.draw()).cos();
            if z.abs() <= TRUNCATION_STD {
                return z;
            }
        }
    }

    /// When a transmission at `sent_ms` that the path does not lose arrives. Transmissions come
    /// in time order.
    fn arrival(&mut self, sent_ms: f64) -> f64 {
        let jitter = match self.spec.jitter_shape {
            Jitter::Uniform => (self.draw() * 2.0 - 1.0) * self.spec.jitter_ms,
            Jitter::NonReordering => self.truncated_gaussian() * self.spec.jitter_ms,
        };
        // A draw below a zero delay is held at zero, which lengthens the mean once the jitter
        // reaches that far (`/net_impair` refuses a non-reordering jitter past a third of the
        // delay for it).
        let mut delay = (self.spec.one_way_ms + jitter).max(0.0);
        if let Some(tail) = self.spec.tail.filter(|tail| tail.share > 0.0) {
            if self.draw() < tail.share {
                let extra = -tail.mean_ms * (1.0 - self.draw()).ln();
                delay += extra.clamp(0.0, tail.max_ms.max(0.0));
            }
        }
        let reordered = self.spec.reorder > 0.0 && self.draw() < self.spec.reorder;
        if reordered {
            delay += self.spec.reorder_delay_ms();
        }
        let arrival = match self
            .stall_end(sent_ms)
            .or_else(|| self.stall_end(sent_ms + delay))
        {
            Some(end) => end + delay,
            None => sent_ms + delay,
        };
        // A reordered send is overtaken: the sends behind it wait neither for it nor, on its
        // account, for each other.
        if self.spec.jitter_shape == Jitter::NonReordering && !reordered {
            let arrival = arrival.max(self.clump_floor_ms);
            self.clump_floor_ms = arrival;
            arrival
        } else {
            arrival
        }
    }

    /// The end of the stall that blocks the path at `at_ms`, if one does: the stall, or the
    /// repeat of it ([`LinkSpec::stall_every_ms`]) that `at_ms` falls in.
    fn stall_end(&self, at_ms: f64) -> Option<f64> {
        let (start, end) = self.spec.stall?;
        let shift = match self.spec.stall_every_ms {
            Some(every) if every > end - start && at_ms >= start => {
                ((at_ms - start) / every).floor() * every
            }
            _ => 0.0,
        };
        (start + shift..end + shift)
            .contains(&at_ms)
            .then_some(end + shift)
    }

    /// Make every reliable transmission due by `now_ms`, earliest first, and hand the reliable
    /// sends that got through, and every one before them, to the path.
    fn advance(&mut self, now_ms: f64) {
        loop {
            // the earliest due transmission; on a tie, the older send's
            let due = self
                .reliable
                .iter()
                .enumerate()
                .filter_map(|(i, sent)| sent.next_attempt.map(|attempt| (i, attempt)))
                .filter(|(_, (at, _))| *at <= now_ms)
                .min_by(|a, b| a.1 .0.total_cmp(&b.1 .0));
            let Some((i, (at, timeout))) = due else {
                break;
            };
            if self.lose() {
                self.stats.retransmits += 1;
                self.reliable[i].next_attempt = Some((at + timeout, timeout * 2.0));
            } else {
                let arrival_ms = self.arrival(at);
                let sent = &mut self.reliable[i];
                sent.next_attempt = None;
                sent.arrival_ms = arrival_ms;
            }
        }
        while self
            .reliable
            .front()
            .is_some_and(|sent| sent.next_attempt.is_none())
        {
            let sent = self.reliable.pop_front().expect("a front send");
            let arrival_ms = sent.arrival_ms.max(self.last_reliable_arrival_ms);
            self.last_reliable_arrival_ms = arrival_ms;
            self.in_flight.push(InFlight {
                arrival_ms,
                index: sent.index,
                delivery: Delivery::ReliableOrdered,
                payload: sent.payload,
            });
        }
    }

    /// Put `payload` in the path at `now_ms`, on the channel that delivers as `delivery`. Sends
    /// come in time order.
    pub fn send(&mut self, now_ms: f64, delivery: Delivery, payload: T) {
        // the retries due by now go first
        self.advance(now_ms);
        self.stats.sent += 1;
        let index = self.next_index;
        self.next_index += 1;
        match delivery {
            Delivery::Unreliable | Delivery::UnreliableSequenced => {
                if self.lose() {
                    self.stats.lost += 1;
                    return;
                }
                let arrival_ms = self.arrival(now_ms);
                self.in_flight.push(InFlight {
                    arrival_ms,
                    index,
                    delivery,
                    payload,
                });
            }
            Delivery::ReliableOrdered => {
                self.reliable.push_back(Reliable {
                    index,
                    payload,
                    next_attempt: Some((now_ms, self.spec.retransmit_timeout_ms())),
                    arrival_ms: f64::NAN,
                });
                self.advance(now_ms);
            }
        }
    }

    /// An unreliable send at `now_ms` that the path loses whatever its draws: counted as sent and
    /// lost, and taking its place in the channel's order as a lost send does. The draws are left
    /// as they were.
    pub fn send_lost(&mut self, now_ms: f64) {
        self.advance(now_ms);
        self.stats.sent += 1;
        self.stats.lost += 1;
        self.next_index += 1;
    }

    /// Everything that has arrived by `now_ms`, with its arrival time, in arrival order.
    pub fn deliver(&mut self, now_ms: f64) -> Vec<(f64, T)> {
        self.advance(now_ms);
        let mut due = Vec::new();
        let mut remaining = Vec::with_capacity(self.in_flight.len());
        for sent in self.in_flight.drain(..) {
            if sent.arrival_ms <= now_ms {
                due.push(sent);
            } else {
                remaining.push(sent);
            }
        }
        self.in_flight = remaining;
        due.sort_by(|a, b| {
            a.arrival_ms
                .total_cmp(&b.arrival_ms)
                .then(a.index.cmp(&b.index))
        });
        let mut delivered = Vec::with_capacity(due.len());
        for sent in due {
            if sent.delivery == Delivery::UnreliableSequenced {
                if self
                    .newest_sequenced
                    .is_some_and(|newest| sent.index < newest)
                {
                    self.stats.dropped_stale += 1;
                    continue;
                }
                self.newest_sequenced = Some(sent.index.max(self.newest_sequenced.unwrap_or(0)));
            }
            self.stats.delivered += 1;
            delivered.push((sent.arrival_ms, sent.payload));
        }
        delivered
    }
}

/// The network between the source player and the observer. Each path is two hops, the source's
/// connection and the observer's, and `pulse` and `livekit` set each hop of their own path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Net {
    pub name: &'static str,
    pub pulse: LinkSpec,
    pub livekit: LinkSpec,
    /// Only the observer's hop stalls: everything sent to it from the first time to the second, in
    /// milliseconds of the run, and everything on its way that would arrive then, leaves together
    /// at its end (see [`LinkSpec::stall`]).
    pub observer_stall: Option<(f64, f64)>,
    /// The observer's stall comes back this often from its start, milliseconds
    /// ([`LinkSpec::stall_every_ms`]).
    pub observer_stall_every_ms: Option<f64>,
    /// Not the network's but the sender's: a client that renders only this many frames a second,
    /// each frame drawn between the two, sends only on those frames ([`SenderFrames`]). `None`
    /// sends on every frame.
    pub sender_fps: Option<(f64, f64)>,
}

impl Net {
    pub const fn both(name: &'static str, spec: LinkSpec) -> Self {
        Self {
            name,
            pulse: spec,
            livekit: spec,
            observer_stall: None,
            observer_stall_every_ms: None,
            sender_fps: None,
        }
    }

    /// Whether the conditions are clean enough for the stricter thresholds.
    #[cfg(test)]
    pub fn clean(&self) -> bool {
        let quiet = |spec: &LinkSpec| spec.jitter_ms <= 10.0 && spec.loss == 0.0;
        quiet(&self.pulse)
            && quiet(&self.livekit)
            && self.observer_stall.is_none()
            && self.sender_fps.is_none()
    }

    /// The mean time the Pulse path takes over both hops, seconds.
    #[cfg(test)]
    pub fn pulse_delay(&self) -> f64 {
        2.0 * self.pulse.one_way_ms / 1000.0
    }

    /// No delay, jitter or loss on either path.
    pub const CLEAN: Net = Net::both("clean", LinkSpec::delay(0.0));
    /// N0: a clean path, 5 ms each hop.
    pub const N0: Net = Net::both("N0 clean", LinkSpec::delay(5.0));
    /// N1: 40 ± 10 ms each hop.
    pub const N1: Net = Net::both(
        "N1 40±10 ms",
        LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(40.0)
        },
    );
    /// N2, poor Wi-Fi: 80 ± 40 ms each hop, some reordering, 2 % lost in bursts.
    pub const N2: Net = Net::both(
        "N2 80±40 ms, reorder, 2% burst loss",
        LinkSpec {
            jitter_ms: 40.0,
            loss: 0.02,
            burst_len: 3.0,
            reorder: 0.05,
            ..LinkSpec::delay(80.0)
        },
    );
    /// N3: 30 ms each hop, 10 % of unreliable sends lost.
    pub const N3: Net = Net::both(
        "N3 30 ms, 10% loss",
        LinkSpec {
            loss: 0.1,
            ..LinkSpec::delay(30.0)
        },
    );
    /// N4: N1 with the observer's hop stalled for 500 ms mid-run.
    pub const N4: Net = Net {
        observer_stall: Some((2000.0, 2500.0)),
        ..Net::both(
            "N4 500 ms stall",
            LinkSpec {
                jitter_ms: 10.0,
                ..LinkSpec::delay(40.0)
            },
        )
    };
    /// N5: N1 with LiveKit 150 ms slower than Pulse over both hops.
    pub const N5_LIVEKIT_LATE: Net = Net {
        name: "N5 LiveKit +150 ms",
        pulse: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(40.0)
        },
        livekit: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(115.0)
        },
        observer_stall: None,
        observer_stall_every_ms: None,
        sender_fps: None,
    };
    /// N5: N1 with Pulse 150 ms slower than LiveKit over both hops.
    pub const N5_PULSE_LATE: Net = Net {
        name: "N5 Pulse +150 ms",
        pulse: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(115.0)
        },
        livekit: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(40.0)
        },
        observer_stall: None,
        observer_stall_every_ms: None,
        sender_fps: None,
    };
    /// N6: 150 ± 30 ms each hop.
    pub const N6: Net = Net::both(
        "N6 150±30 ms",
        LinkSpec {
            jitter_ms: 30.0,
            ..LinkSpec::delay(150.0)
        },
    );

    /// N7, bufferbloat: a queue that fills and drains, 250 ± 150 ms each hop (a non-reordering
    /// jitter of σ 50 ms, cut at 3σ), and one send in ten held a further 200 ms on average, up to
    /// a second.
    pub const N7: Net = Net::both("N7 bufferbloat 250±150 ms, delay tail", BUFFERBLOAT);
    /// N8, congested Wi-Fi: 60 ± 20 ms each hop and a fifth of the unreliable sends lost, in bursts
    /// of four on average (15 to 25 % over a few seconds).
    pub const N8: Net = Net::both("N8 congested Wi-Fi, 20% loss in bursts", CONGESTED_WIFI);
    /// N9, a mobile handover: N1's good link with the observer's hop out for 2 s every 10 s, from
    /// 2 s in; what it holds leaves together at the end of each outage.
    pub const N9: Net = Net {
        observer_stall: Some((2000.0, 4000.0)),
        observer_stall_every_ms: Some(10_000.0),
        ..Net::both(
            "N9 mobile handover, 2 s out every 10 s",
            LinkSpec {
                jitter_ms: 10.0,
                ..LinkSpec::delay(40.0)
            },
        )
    };
    /// N10, everything bad at once: N7's queue, N8's losses, N9's outages and a weak sender.
    pub const N10: Net = Net {
        name: "N10 bufferbloat, burst loss, handovers, weak sender",
        observer_stall: Self::N9.observer_stall,
        observer_stall_every_ms: Self::N9.observer_stall_every_ms,
        sender_fps: WEAK_SENDER_FPS,
        ..Net::both(
            "",
            LinkSpec {
                loss: CONGESTED_WIFI.loss,
                burst_len: CONGESTED_WIFI.burst_len,
                ..BUFFERBLOAT
            },
        )
    };
    /// A weak sender: N1's network, from a client that renders 10 to 20 frames a second and so
    /// sends no more often than that.
    pub const WEAK_SENDER: Net = Net {
        sender_fps: WEAK_SENDER_FPS,
        ..Net::both(
            "weak sender 10-20 fps, N1 network",
            LinkSpec {
                jitter_ms: 10.0,
                ..LinkSpec::delay(40.0)
            },
        )
    };
}

/// N7's queue on each hop.
const BUFFERBLOAT: LinkSpec = LinkSpec {
    jitter_ms: 50.0,
    jitter_shape: Jitter::NonReordering,
    tail: Some(Tail {
        share: 0.1,
        mean_ms: 200.0,
        max_ms: 1000.0,
    }),
    ..LinkSpec::delay(250.0)
};

/// N8's hop.
const CONGESTED_WIFI: LinkSpec = LinkSpec {
    jitter_ms: 20.0,
    loss: 0.2,
    burst_len: 4.0,
    ..LinkSpec::delay(60.0)
};

/// The frame rates of a weak sender: 10 to 20 frames a second.
const WEAK_SENDER_FPS: Option<(f64, f64)> = Some((10.0, 20.0));

/// When a sender gets to send: every frame of its client, or for a weak sender
/// ([`Net::sender_fps`]) only on the frames it renders, each one a frame time drawn between its
/// rates after the one before. Seeded, so the same seed sends on the same frames.
pub struct SenderFrames {
    fps: Option<(f64, f64)>,
    /// When the sender renders its next frame, milliseconds.
    next_ms: f64,
    random: u64,
}

impl SenderFrames {
    pub fn new(fps: Option<(f64, f64)>, seed: u64) -> Self {
        Self {
            fps,
            next_ms: f64::NEG_INFINITY,
            random: seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1,
        }
    }

    /// Whether the sender renders a frame by `now_ms` that it has not sent on yet: then it sends
    /// what it has now. Times come in order.
    pub fn frame(&mut self, now_ms: f64) -> bool {
        let Some((low, high)) = self.fps else {
            return true;
        };
        if now_ms < self.next_ms {
            return false;
        }
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        let draw = (self.random >> 11) as f64 / (1u64 << 53) as f64;
        let fps = low + (high - low) * draw;
        self.next_ms = now_ms + 1000.0 / fps;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Send one numbered payload every `every_ms` until `until_ms` on the channel that delivers
    /// as `delivery`, then deliver everything.
    fn run(
        link: &mut Link<u32>,
        delivery: Delivery,
        every_ms: f64,
        until_ms: f64,
    ) -> Vec<(f64, u32)> {
        let mut t = 0.0;
        let mut n = 0;
        while t < until_ms {
            link.send(t, delivery, n);
            n += 1;
            t += every_ms;
        }
        link.deliver(f64::INFINITY)
    }

    #[test]
    fn a_clean_path_delivers_everything_after_the_delay_in_order() {
        let mut link = Link::new(LinkSpec::delay(40.0), 1);
        let delivered = run(&mut link, Delivery::Unreliable, 10.0, 1000.0);
        assert_eq!(delivered.len(), 100);
        for (i, (at, n)) in delivered.iter().enumerate() {
            assert_eq!(*n, i as u32);
            assert_eq!(*at, i as f64 * 10.0 + 40.0);
        }
    }

    #[test]
    fn nothing_arrives_before_its_time() {
        let mut link = Link::new(LinkSpec::delay(40.0), 1);
        link.send(0.0, Delivery::Unreliable, 7);
        assert!(link.deliver(39.9).is_empty());
        assert_eq!(link.deliver(40.0), vec![(40.0, 7)]);
        assert_eq!(link.in_flight(), 0);
    }

    #[test]
    fn jitter_stays_inside_its_bounds() {
        let spec = LinkSpec {
            jitter_ms: 15.0,
            ..LinkSpec::delay(50.0)
        };
        let mut link = Link::new(spec, 3);
        for i in 0..1000 {
            link.send(i as f64, Delivery::Unreliable, i);
        }
        let delivered = link.deliver(f64::INFINITY);
        assert_eq!(delivered.len(), 1000);
        let delays: Vec<f64> = delivered.iter().map(|(at, n)| at - *n as f64).collect();
        assert!(delays.iter().all(|d| (35.0..=65.0).contains(d)));
        let mean = delays.iter().sum::<f64>() / delays.len() as f64;
        assert!((mean - 50.0).abs() < 1.5, "mean delay {mean}");
    }

    #[test]
    fn losses_keep_their_share_and_come_in_runs_of_the_burst_length() {
        for burst_len in [1.0, 4.0] {
            let spec = LinkSpec {
                loss: 0.1,
                burst_len,
                ..LinkSpec::delay(10.0)
            };
            let mut link = Link::new(spec, 11);
            let delivered = run(&mut link, Delivery::Unreliable, 1.0, 100_000.0);
            let mut got = vec![false; 100_000];
            for (_, n) in &delivered {
                got[*n as usize] = true;
            }
            let lost = got.iter().filter(|g| !**g).count();
            let share = lost as f64 / got.len() as f64;
            assert!(
                (share - 0.1).abs() < 0.01,
                "burst {burst_len}: share {share}"
            );
            let runs = got.windows(2).filter(|w| w[0] && !w[1]).count().max(1);
            let mean_run = lost as f64 / runs as f64;
            let expected = burst_len.max(1.0 / 0.9);
            assert!(
                (mean_run - expected).abs() < 0.25 * expected,
                "burst {burst_len}: mean run {mean_run}"
            );
            assert_eq!(link.stats().lost as usize, lost);
        }
    }

    #[test]
    fn a_sequenced_channel_drops_what_a_newer_send_overtook() {
        let spec = LinkSpec {
            reorder: 0.3,
            ..LinkSpec::delay(30.0)
        };
        let mut link = Link::new(spec, 5);
        let delivered = run(&mut link, Delivery::UnreliableSequenced, 10.0, 2000.0);
        let order: Vec<u32> = delivered.iter().map(|(_, n)| *n).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        let stats = link.stats();
        assert!(stats.dropped_stale > 0);
        assert_eq!(stats.delivered + stats.dropped_stale, stats.sent);

        let mut plain = Link::new(spec, 5);
        let order: Vec<u32> = run(&mut plain, Delivery::Unreliable, 10.0, 2000.0)
            .iter()
            .map(|(_, n)| *n)
            .collect();
        assert!(order.windows(2).any(|w| w[0] > w[1]));
    }

    #[test]
    fn a_reliable_channel_loses_nothing_and_a_retransmit_holds_back_what_follows() {
        let spec = LinkSpec {
            loss: 0.2,
            jitter_ms: 10.0,
            ..LinkSpec::delay(40.0)
        };
        let mut link = Link::new(spec, 9);
        let delivered = run(&mut link, Delivery::ReliableOrdered, 10.0, 5000.0);
        assert_eq!(delivered.len(), 500);
        let order: Vec<u32> = delivered.iter().map(|(_, n)| *n).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]));
        let stats = link.stats();
        assert!(stats.retransmits > 50);
        let late = delivered
            .iter()
            .filter(|(at, n)| at - *n as f64 * 10.0 > 50.0)
            .count();
        // a retransmit delays its own send and, head of line, the sends behind it
        assert!(late > stats.retransmits as usize, "{late} late sends");
        let timeout = spec.retransmit_timeout_ms();
        assert_eq!(timeout, 120.0);
    }

    #[test]
    fn a_stall_holds_its_sends_and_releases_them_together() {
        let spec = LinkSpec {
            stall: Some((100.0, 600.0)),
            ..LinkSpec::delay(20.0)
        };
        let mut link = Link::new(spec, 2);
        let delivered = run(&mut link, Delivery::Unreliable, 50.0, 1000.0);
        for (at, n) in delivered {
            let sent = n as f64 * 50.0;
            let expected = if (100.0..600.0).contains(&sent) {
                620.0
            } else {
                sent + 20.0
            };
            assert_eq!(at, expected, "send {n}");
        }
    }

    /// a send on its way when the stall starts, due to arrive inside it, waits with the rest
    #[test]
    fn a_stall_also_holds_what_is_on_its_way() {
        let spec = LinkSpec {
            stall: Some((100.0, 600.0)),
            ..LinkSpec::delay(20.0)
        };
        let mut link = Link::new(spec, 2);
        for (sent, n) in [(70.0, 0), (85.0, 1), (590.0, 2), (600.0, 3)] {
            link.send(sent, Delivery::Unreliable, n);
        }
        assert_eq!(
            link.deliver(f64::INFINITY),
            vec![(90.0, 0), (620.0, 1), (620.0, 2), (620.0, 3)]
        );
    }

    #[test]
    fn the_same_seed_gives_the_same_deliveries() {
        let spec = LinkSpec {
            jitter_ms: 20.0,
            loss: 0.05,
            burst_len: 3.0,
            reorder: 0.1,
            ..LinkSpec::delay(60.0)
        };
        let deliveries = |seed| {
            run(
                &mut Link::new(spec, seed),
                Delivery::Unreliable,
                7.0,
                3000.0,
            )
        };
        assert_eq!(deliveries(42), deliveries(42));
        assert_ne!(deliveries(42), deliveries(43));
    }

    /// the channels of one link share its losses: a reliable send right beside a lost unreliable
    /// one is mostly lost too, and sent again
    #[test]
    fn a_burst_hits_every_channel_of_its_link() {
        let spec = LinkSpec {
            loss: 0.1,
            burst_len: 5.0,
            ..LinkSpec::delay(40.0)
        };
        let mut link = Link::new(spec, 13);
        let sends = 10_000u32;
        for i in 0..sends {
            let t = f64::from(i) * 50.0;
            link.send(t, Delivery::UnreliableSequenced, 2 * i);
            link.send(t, Delivery::ReliableOrdered, 2 * i + 1);
        }
        let mut got = vec![false; sends as usize];
        let mut resent = vec![false; sends as usize];
        for (at, n) in link.deliver(f64::INFINITY) {
            let i = (n / 2) as usize;
            if n % 2 == 0 {
                got[i] = true;
            } else {
                resent[i] = at > i as f64 * 50.0 + 40.0;
            }
        }
        let lost: Vec<usize> = (0..got.len()).filter(|i| !got[*i]).collect();
        let share = lost.iter().filter(|i| resent[**i]).count() as f64 / lost.len() as f64;
        // the chain stays losing for a mean of five transmissions
        assert!(
            share > 0.6,
            "{share} of the reliable sends beside a loss went again"
        );
    }

    /// a retry goes when its timeout runs out, after the transmissions made meanwhile, so it is
    /// lost about as often as any send is once the chain has moved on (the chain's stationary
    /// share and what is left of the burst), not as often as the next send inside a burst is
    /// (`1 - 1 / burst_len`)
    #[test]
    fn a_retry_meets_the_chain_as_its_timeout_left_it() {
        let burst_len = 3.0;
        let loss = 0.1;
        let spec = LinkSpec {
            loss,
            burst_len,
            ..LinkSpec::delay(100.0)
        };
        let mut link = Link::new(spec, 17);
        // a reliable send every second, beside an unreliable one every 25 ms: the first retry,
        // 200 ms on, is the eighth transmission after the try it repeats
        let (every, reliable_every) = (25.0, 40);
        let sends = 10_000;
        let mut delayed = 0u64;
        for i in 0..sends * reliable_every {
            let t = f64::from(i) * every;
            link.send(t, Delivery::Unreliable, None);
            if i % reliable_every == 0 {
                link.send(t, Delivery::ReliableOrdered, Some(t));
            }
            if i % reliable_every == reliable_every - 1 {
                delayed += link
                    .deliver(t)
                    .into_iter()
                    .filter(|(at, sent)| sent.is_some_and(|sent| *at > sent + 100.0))
                    .count() as u64;
            }
        }
        delayed += link
            .deliver(f64::INFINITY)
            .into_iter()
            .filter(|(at, sent)| sent.is_some_and(|sent| *at > sent + 100.0))
            .count() as u64;
        // each delayed send lost its first try; every retransmission past those lost a retry
        let retransmits = link.stats().retransmits;
        let retry_loss = (retransmits - delayed) as f64 / retransmits as f64;
        // eight steps from the losing state: the stationary share plus what the burst has left
        let leave = 1.0 / burst_len;
        let enter = loss * leave / (1.0 - loss);
        let expected = loss + (1.0 - loss) * (1.0 - leave - enter).powi(8);
        assert!(delayed > 500, "{delayed} sends lost their first try");
        assert!(
            (retry_loss - expected).abs() < 0.05,
            "retries lost {retry_loss}, the chain's {expected}, inside a burst {}",
            1.0 - 1.0 / burst_len
        );
    }

    /// Deliver one numbered send every `every_ms`, `sends` of them, on an unreliable channel, and
    /// give each send's delay, in the order sent; `None` for a lost one.
    fn delays(spec: LinkSpec, seed: u64, every_ms: f64, sends: u32) -> Vec<Option<f64>> {
        let mut link = Link::new(spec, seed);
        for n in 0..sends {
            link.send(f64::from(n) * every_ms, Delivery::Unreliable, n);
        }
        let mut delays = vec![None; sends as usize];
        for (at, n) in link.deliver(f64::INFINITY) {
            delays[n as usize] = Some(at - f64::from(n) * every_ms);
        }
        delays
    }

    fn non_reordering(one_way_ms: f64, jitter_ms: f64) -> LinkSpec {
        LinkSpec {
            jitter_ms,
            jitter_shape: Jitter::NonReordering,
            ..LinkSpec::delay(one_way_ms)
        }
    }

    /// sends far enough apart that none waits for another: the delay is a Gaussian around the
    /// one-way delay with the jitter as its deviation, cut at three deviations
    #[test]
    fn non_reordering_jitter_is_a_truncated_gaussian() {
        let sigma = 10.0;
        let delays: Vec<f64> = delays(non_reordering(100.0, sigma), 21, 1000.0, 20_000)
            .into_iter()
            .map(|d| d.unwrap() - 100.0)
            .collect();
        let n = delays.len() as f64;
        let mean = delays.iter().sum::<f64>() / n;
        let deviation = (delays.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / n).sqrt();
        assert!(mean.abs() < 0.3, "mean {mean}");
        // a normal cut at three deviations keeps 98.7% of its own
        assert!(
            (deviation - 0.987 * sigma).abs() < 0.2,
            "deviation {deviation}"
        );
        assert!(delays.iter().all(|d| d.abs() <= 3.0 * sigma));
        let past_one = delays.iter().filter(|d| d.abs() > sigma).count() as f64 / n;
        assert!(
            (past_one - 0.315).abs() < 0.015,
            "past one deviation {past_one}"
        );
    }

    /// sends closer together than the jitter: none overtakes the one before it, and a late one
    /// holds back the ones behind it, which arrive together with it
    #[test]
    fn non_reordering_jitter_keeps_the_order_and_clumps() {
        let mut link = Link::new(non_reordering(50.0, 10.0), 4);
        for n in 0..5000u32 {
            link.send(f64::from(n) * 5.0, Delivery::Unreliable, n);
        }
        let delivered = link.deliver(f64::INFINITY);
        assert_eq!(delivered.len(), 5000);
        assert!(delivered.windows(2).all(|w| w[0].1 < w[1].1));
        let clumped = delivered.windows(2).filter(|w| w[0].0 == w[1].0).count();
        assert!(clumped > 500, "{clumped} sends arrived with the one before");

        // the same spread drawn independently reorders
        let uniform = LinkSpec {
            jitter_shape: Jitter::Uniform,
            ..non_reordering(50.0, 17.0)
        };
        let mut link = Link::new(uniform, 4);
        for n in 0..5000u32 {
            link.send(f64::from(n) * 5.0, Delivery::Unreliable, n);
        }
        let delivered = link.deliver(f64::INFINITY);
        assert!(delivered.windows(2).any(|w| w[0].1 > w[1].1));
    }

    /// the tail delays its share of sends by an exponential of its mean, cut at its maximum
    #[test]
    fn a_tail_delays_its_share_exponentially() {
        let tail = Tail {
            share: 0.05,
            mean_ms: 80.0,
            max_ms: 10_000.0,
        };
        let spec = LinkSpec {
            tail: Some(tail),
            ..LinkSpec::delay(20.0)
        };
        let extra: Vec<f64> = delays(spec, 8, 20_000.0, 40_000)
            .into_iter()
            .map(|d| d.unwrap() - 20.0)
            .filter(|d| *d > 0.0)
            .collect();
        let share = extra.len() as f64 / 40_000.0;
        assert!((share - 0.05).abs() < 0.005, "share {share}");
        let mean = extra.iter().sum::<f64>() / extra.len() as f64;
        assert!((mean - 80.0).abs() < 6.0, "mean {mean}");
        // memoryless: past the mean, e⁻¹ of them
        let past_mean = extra.iter().filter(|d| **d > 80.0).count() as f64 / extra.len() as f64;
        assert!((past_mean - (-1.0f64).exp()).abs() < 0.04, "{past_mean}");

        let capped = LinkSpec {
            tail: Some(Tail {
                max_ms: 50.0,
                ..tail
            }),
            ..spec
        };
        let delays = delays(capped, 8, 20_000.0, 10_000);
        assert!(delays.iter().all(|d| d.unwrap() <= 70.0));
        assert!(delays.iter().any(|d| d.unwrap() == 70.0));
    }

    /// on a non-reordering link the sends behind a tail-delayed one wait for it
    #[test]
    fn a_tail_holds_back_the_sends_behind_it() {
        let spec = LinkSpec {
            tail: Some(Tail {
                share: 0.01,
                mean_ms: 200.0,
                max_ms: 1000.0,
            }),
            ..non_reordering(40.0, 0.0)
        };
        let delays = delays(spec, 3, 10.0, 20_000);
        let late = delays.iter().filter(|d| d.unwrap() > 40.0).count();
        // each tail delay of about 200 ms holds back about 20 sends behind it
        assert!(late > 20_000 / 100 * 5, "{late} late sends");
        let mut link = Link::new(spec, 3);
        for n in 0..20_000u32 {
            link.send(f64::from(n) * 10.0, Delivery::Unreliable, n);
        }
        let delivered = link.deliver(f64::INFINITY);
        assert!(delivered.windows(2).all(|w| w[0].1 < w[1].1));
    }

    /// on a non-reordering link only the reorder share is overtaken, by the sends behind it
    #[test]
    fn reordering_is_its_own_rare_share() {
        let spec = LinkSpec {
            reorder: 0.01,
            reorder_ms: Some(150.0),
            ..non_reordering(40.0, 5.0)
        };
        let mut link = Link::new(spec, 6);
        let sends = 20_000u32;
        for n in 0..sends {
            link.send(f64::from(n) * 50.0, Delivery::Unreliable, n);
        }
        let order: Vec<u32> = link
            .deliver(f64::INFINITY)
            .into_iter()
            .map(|(_, n)| n)
            .collect();
        // a send overtaken by the next ones comes after a later one
        let overtaken = order.windows(2).filter(|w| w[0] > w[1]).count() as f64 / f64::from(sends);
        assert!((overtaken - 0.01).abs() < 0.003, "{overtaken}");

        let mut link = Link::new(
            LinkSpec {
                reorder: 0.0,
                ..spec
            },
            6,
        );
        for n in 0..sends {
            link.send(f64::from(n) * 50.0, Delivery::Unreliable, n);
        }
        let delivered = link.deliver(f64::INFINITY);
        assert!(delivered.windows(2).all(|w| w[0].1 < w[1].1));
    }

    /// a new spec applies from the next send on; a send on its way keeps its arrival
    #[test]
    fn a_new_spec_applies_from_the_next_send() {
        let mut link = Link::new(LinkSpec::delay(10.0), 1);
        link.send(0.0, Delivery::Unreliable, 0);
        link.set_spec(LinkSpec::delay(100.0));
        link.send(1.0, Delivery::Unreliable, 1);
        assert_eq!(link.deliver(f64::INFINITY), vec![(10.0, 0), (101.0, 1)]);
    }

    /// a repeating stall holds what is sent inside each of its repeats and releases it at that
    /// repeat's end, and leaves the sends between them alone
    #[test]
    fn a_repeating_stall_holds_each_repeat_apart() {
        let spec = LinkSpec {
            stall: Some((100.0, 300.0)),
            stall_every_ms: Some(1000.0),
            ..LinkSpec::delay(20.0)
        };
        let mut link = Link::new(spec, 2);
        let delivered = run(&mut link, Delivery::Unreliable, 50.0, 3000.0);
        assert_eq!(delivered.len(), 60);
        for (at, n) in delivered {
            let sent = n as f64 * 50.0;
            let phase = sent % 1000.0;
            let expected = if (100.0..300.0).contains(&phase) {
                sent - phase + 320.0
            } else {
                sent + 20.0
            };
            assert_eq!(at, expected, "send {n}");
        }
    }

    /// the weak sender's presets hold the network they name: N10 has N7's queue, N8's losses and
    /// N9's outages, from a weak sender
    #[test]
    fn the_worst_network_combines_the_bad_ones() {
        assert_eq!(Net::N10.pulse.one_way_ms, Net::N7.pulse.one_way_ms);
        assert_eq!(Net::N10.pulse.tail, Net::N7.pulse.tail);
        assert_eq!(Net::N10.pulse.loss, Net::N8.pulse.loss);
        assert_eq!(Net::N10.observer_stall, Net::N9.observer_stall);
        assert_eq!(
            Net::N10.observer_stall_every_ms,
            Net::N9.observer_stall_every_ms
        );
        assert_eq!(Net::N10.sender_fps, Net::WEAK_SENDER.sender_fps);
        for net in [Net::N7, Net::N8, Net::N9, Net::N10, Net::WEAK_SENDER] {
            assert!(!net.clean(), "{}", net.name);
            // a non-reordering jitter within a third of its delay
            for spec in [net.pulse, net.livekit] {
                assert!(
                    spec.jitter_shape == Jitter::Uniform
                        || TRUNCATION_STD * spec.jitter_ms <= spec.one_way_ms,
                    "{}",
                    net.name
                );
            }
        }
    }

    /// every frame sends but a weak sender's, which sends on frames 50 to 100 ms apart, the same
    /// ones for the same seed
    #[test]
    fn a_weak_sender_sends_on_its_own_frames() {
        let mut every = SenderFrames::new(None, 1);
        assert!((0..100).all(|i| every.frame(f64::from(i) * 16.0)));
        let sent = |seed| {
            let mut weak = SenderFrames::new(Net::WEAK_SENDER.sender_fps, seed);
            (0..600)
                .map(|i| f64::from(i) * 1000.0 / 60.0)
                .filter(|t| weak.frame(*t))
                .collect::<Vec<f64>>()
        };
        let frames = sent(3);
        assert_eq!(frames, sent(3));
        // 10 s at 10 to 20 frames a second
        assert!((100..=200).contains(&frames.len()), "{}", frames.len());
        let gaps: Vec<f64> = frames.windows(2).map(|w| w[1] - w[0]).collect();
        // a gap is the frame time drawn, rounded up to the source's next frame
        assert!(
            gaps.iter().all(|gap| (49.0..=117.0).contains(gap)),
            "{gaps:?}"
        );
    }
}
