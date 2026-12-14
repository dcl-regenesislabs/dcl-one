//! A seeded model of one network path, for replaying the movement and animation of another player
//! under chosen network conditions: delay, jitter, loss in bursts, reordering and a stall. It knows
//! nothing of Bevy or of what it carries, and draws from its own generator, so the same seed gives
//! the same deliveries on every run and platform.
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

/// The conditions of one direction of a path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinkSpec {
    /// The delay every send takes, before jitter.
    pub one_way_ms: f64,
    /// Each send's delay is off by up to this, either way, drawn uniformly.
    pub jitter_ms: f64,
    /// The share of sends lost, in `[0, 1)`.
    pub loss: f64,
    /// The mean number of sends a loss lasts. `1` or less loses each send on its own; more loses
    /// them in runs of that mean length (a two-state Gilbert-Elliott chain), at the same share.
    pub burst_len: f64,
    /// The share of sends held back by an extra [`Self::reorder_delay_ms`], so that later sends
    /// overtake them.
    pub reorder: f64,
    /// The path is blocked from the first time to the second: sends made then, and sends on their
    /// way that would arrive then, wait in it and leave together at its end.
    pub stall: Option<(f64, f64)>,
}

impl LinkSpec {
    /// A path that delivers everything after `one_way_ms`.
    pub const fn delay(one_way_ms: f64) -> Self {
        Self {
            one_way_ms,
            jitter_ms: 0.0,
            loss: 0.0,
            burst_len: 1.0,
            reorder: 0.0,
            stall: None,
        }
    }

    /// How long a reordered send is held back beyond its delay: long enough to land behind the
    /// next send at a 10 Hz cadence or faster.
    pub fn reorder_delay_ms(&self) -> f64 {
        self.jitter_ms.max(20.0)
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
            in_flight: Vec::new(),
            stats: LinkStats::default(),
        }
    }

    pub fn stats(&self) -> LinkStats {
        self.stats
    }

    /// Sends still in the path.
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

    /// When a transmission at `sent_ms` that the path does not lose arrives.
    fn arrival(&mut self, sent_ms: f64) -> f64 {
        let jitter = (self.draw() * 2.0 - 1.0) * self.spec.jitter_ms;
        let mut delay = (self.spec.one_way_ms + jitter).max(0.0);
        if self.spec.reorder > 0.0 && self.draw() < self.spec.reorder {
            delay += self.spec.reorder_delay_ms();
        }
        match self.spec.stall {
            Some((start, end))
                if (start..end).contains(&sent_ms) || (start..end).contains(&(sent_ms + delay)) =>
            {
                end + delay
            }
            _ => sent_ms + delay,
        }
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
}
