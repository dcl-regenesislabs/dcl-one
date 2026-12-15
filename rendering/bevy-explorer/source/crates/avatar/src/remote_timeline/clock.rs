use std::collections::VecDeque;

use super::Sample;

/// How far back the floor looks, local seconds. Every avatar heard on one Pulse connection is
/// stamped by the server's clock, so one floor takes them all: at 10 Hz each the window holds
/// hundreds of probes and almost always one that met no queueing. A route change that raises the one-way delay is followed within this time; clock
/// drift over it is about a millisecond.
const CLOCK_WINDOW_SECS: f64 = 10.0;

/// Probes newer than the oldest one before age may evict it. After a silence longer than the
/// window (no subject moved), the first probes back would otherwise each be the whole window,
/// and a single far-tier probe can sit 200 ms above the floor; the old minimum, a few seconds of
/// clock drift off, is the better estimate until the window refills. At 10 Hz for five subjects
/// this is 0.6 s; for one far subject at 5 Hz, 6 s.
const CLOCK_MIN_PROBES: u64 = 30;

/// A server time this far behind the newest regular delta is a server restart (its tick counts
/// from ~0 again), not a late datagram.
pub(crate) const CLOCK_ROLLBACK_SECS: f64 = 60.0;

/// One regular delta's offset in the floor's window.
#[derive(Clone, Copy)]
struct Probe {
    received_secs: f64,
    /// `received_secs − server_secs`.
    offset: f64,
    /// Count of regular deltas observed before it.
    index: u64,
}

/// The offset of local real time from one clock's time, `θ̂ = min(received − server)` over
/// the regular deltas of the last [`CLOCK_WINDOW_SECS`], or of the last [`CLOCK_MIN_PROBES`] if
/// that is longer. It reads as the true offset plus the fastest downlink; delays measured against
/// it are queueing and jitter alone, which is what the playback delay has to cover. The minimum
/// ignores jitter that a mean would absorb.
///
/// Playback keeps one floor for the Pulse clock, shared by every remote avatar, so an avatar first
/// heard in a settled session starts on the settled offset; a new clock epoch starts it over.
/// States without a receipt carry their sender's own clock, which no other avatar shares, and get
/// a floor of their own.
#[derive(Default)]
pub(crate) struct ClockFloor {
    /// Increasing in time and in offset, so the front is the minimum of the window.
    window: VecDeque<Probe>,
    probes: u64,
    epoch: Option<u32>,
    newest_server_secs: Option<f64>,
}

impl ClockFloor {
    /// Takes in one decoded sample of any subject. Returns whether it started a new clock: a
    /// new epoch, or a server time that rolled back past [`CLOCK_ROLLBACK_SECS`]. After a new
    /// clock the floor holds only samples of that clock.
    pub(crate) fn observe(&mut self, sample: &Sample) -> bool {
        let mut new_clock = false;
        if self.epoch != Some(sample.clock_epoch) {
            new_clock = self.epoch.is_some();
            self.epoch = Some(sample.clock_epoch);
            self.clear();
        }
        if !sample.feeds_statistics() {
            return new_clock;
        }
        if self
            .newest_server_secs
            .is_some_and(|newest| sample.server_secs < newest - CLOCK_ROLLBACK_SECS)
        {
            new_clock = true;
            self.clear();
        }
        self.newest_server_secs = Some(
            self.newest_server_secs
                .map_or(sample.server_secs, |newest| newest.max(sample.server_secs)),
        );

        let offset = sample.received_secs - sample.server_secs;
        while self
            .window
            .back()
            .is_some_and(|probe| probe.offset >= offset)
        {
            self.window.pop_back();
        }
        self.window.push_back(Probe {
            received_secs: sample.received_secs,
            offset,
            index: self.probes,
        });
        while self.window.front().is_some_and(|oldest| {
            oldest.received_secs < sample.received_secs - CLOCK_WINDOW_SECS
                && self.probes - oldest.index >= CLOCK_MIN_PROBES
        }) {
            self.window.pop_front();
        }
        self.probes += 1;
        new_clock
    }

    /// Local real time minus server time, seconds; `None` before the first regular delta of the
    /// current clock.
    pub(crate) fn theta(&self) -> Option<f64> {
        self.window.front().map(|probe| probe.offset)
    }

    /// [`Self::theta`] for a sample on the floor's clock: of its epoch, and not rolled back past
    /// [`CLOCK_ROLLBACK_SECS`] behind its newest regular delta. `None` for a sample of another
    /// clock, such as the first states of a restarted server before any of its deltas.
    pub(crate) fn theta_for(&self, sample: &Sample) -> Option<f64> {
        let same_clock = self.epoch == Some(sample.clock_epoch)
            && self
                .newest_server_secs
                .is_none_or(|newest| sample.server_secs >= newest - CLOCK_ROLLBACK_SECS);
        self.theta().filter(|_| same_clock)
    }

    fn clear(&mut self) {
        self.window.clear();
        self.newest_server_secs = None;
    }
}

#[cfg(test)]
mod tests {
    use rand::{rngs::StdRng, Rng, SeedableRng};

    use super::*;
    use crate::remote_timeline::{Pose, SampleKind};

    /// Local time minus server time.
    const THETA: f64 = 7.0;
    /// The fastest downlink: no delivery is quicker.
    const DOWNLINK_FLOOR: f64 = 0.030;
    /// Rounding of `received − server` at a floor delivery.
    const EPS: f64 = 1e-9;

    /// The subjects a session hears and how the server sends them.
    #[derive(Clone, Copy)]
    struct Senders {
        subjects: usize,
        /// Server seconds between two deltas of a subject.
        interval: f64,
        /// The tier's tick: a delta waits U[0, tick] for it.
        tick: f64,
    }

    /// Five subjects on tier 0: 10 Hz, 50 ms tick.
    const NEAR: Senders = Senders {
        subjects: 5,
        interval: 0.1,
        tick: 0.050,
    };
    /// Five subjects on tier 2: 5 Hz, 200 ms tick.
    const FAR: Senders = Senders {
        subjects: 5,
        interval: 0.2,
        tick: 0.200,
    };

    fn sample(server_secs: f64, received_secs: f64, kind: SampleKind, clock_epoch: u32) -> Sample {
        Sample {
            server_secs,
            received_secs,
            kind,
            clock_epoch,
            pose: Pose::default(),
        }
    }

    fn gaussian(rng: &mut StdRng, sigma: f64) -> f64 {
        let u1: f64 = 1.0 - rng.gen::<f64>();
        let u2: f64 = rng.gen();
        sigma * (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }

    /// Queueing on top of the floor: the wait for the tier's tick, U[0, tick], plus network
    /// jitter, |N(0, 10)| ms. Folded rather than clamped: no delivery beats the floor, and none
    /// lands exactly on it either, so the floor is found only as closely as the window's
    /// fastest probe comes.
    fn queueing(rng: &mut StdRng, tick: f64) -> f64 {
        rng.gen_range(0.0..tick) + gaussian(rng, 0.010).abs()
    }

    /// Feeds the senders' subjects, each with its own phase, in arrival order, for the server
    /// times `[from, to)`. Calls `check` after every sample.
    fn feed(
        clock: &mut ClockFloor,
        rng: &mut StdRng,
        senders: Senders,
        (from, to): (f64, f64),
        floor: impl Fn(f64) -> f64,
        mut check: impl FnMut(&ClockFloor, f64),
    ) {
        let mut arrivals = Vec::new();
        for subject in 0..senders.subjects {
            let mut s = from + subject as f64 * senders.interval / senders.subjects as f64;
            while s < to {
                arrivals.push((s + THETA + floor(s) + queueing(rng, senders.tick), s));
                s += senders.interval;
            }
        }
        arrivals.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (r, s) in arrivals {
            clock.observe(&sample(s, r, SampleKind::Delta, 0));
            check(clock, s);
        }
    }

    /// How far θ̂ sits above the offset plus the fastest downlink over two minutes, once the
    /// window has filled: `(mean, worst)`.
    fn steady_excess(senders: Senders, seed: u64) -> (f64, f64) {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut clock = ClockFloor::default();
        let truth = THETA + DOWNLINK_FLOOR;
        let mut excess = Vec::new();
        feed(
            &mut clock,
            &mut rng,
            senders,
            (0.0, 120.0),
            |_| DOWNLINK_FLOOR,
            |clock, s| {
                if s >= CLOCK_WINDOW_SECS {
                    excess.push(clock.theta().unwrap() - truth);
                }
            },
        );
        assert!(excess.len() > 1000);
        let lowest = excess.iter().copied().fold(f64::MAX, f64::min);
        assert!(lowest > -EPS, "θ̂ below the floor by {lowest}");
        let mean = excess.iter().sum::<f64>() / excess.len() as f64;
        (mean, excess.iter().copied().fold(0.0, f64::max))
    }

    #[test]
    fn floor_stays_within_5ms_of_the_offset_plus_the_fastest_downlink() {
        let (mean, worst) = steady_excess(NEAR, 1);
        assert!(mean < 0.0015 && worst < 0.005, "mean {mean}, worst {worst}");
    }

    #[test]
    fn a_far_tier_floor_stays_within_10ms() {
        // 250 probes in the window, each with up to 200 ms of tick wait above the floor.
        let (mean, worst) = steady_excess(FAR, 12);
        assert!(mean < 0.004 && worst < 0.010, "mean {mean}, worst {worst}");
    }

    #[test]
    fn floor_follows_a_slower_route_after_the_window() {
        let mut rng = StdRng::seed_from_u64(2);
        let mut clock = ClockFloor::default();
        let slower = DOWNLINK_FLOOR + 0.040;
        let floor = |s: f64| if s < 30.0 { DOWNLINK_FLOOR } else { slower };
        feed(
            &mut clock,
            &mut rng,
            NEAR,
            (0.0, 60.0),
            floor,
            |clock, s| {
                let theta = clock.theta().unwrap();
                if (30.0..39.0).contains(&s) {
                    assert!(theta < THETA + DOWNLINK_FLOOR + 0.005, "θ̂ {theta} at {s}");
                }
                if s > 41.0 {
                    assert!(
                        (THETA + slower - EPS..=THETA + slower + 0.005).contains(&theta),
                        "θ̂ {theta} at {s}"
                    );
                }
            },
        );
    }

    #[test]
    fn a_silence_past_the_window_keeps_the_last_30_probes() {
        // The session hears nobody move for 15 s, then a single subject comes back. The floor
        // reads its last 30 probes, most of them from before the silence, rather than the
        // first probe back alone, which can sit 50 ms above it on tier 0 and 200 ms on tier 2.
        for (senders, seed, within) in [(NEAR, 13, 0.025), (FAR, 14, 0.050)] {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut clock = ClockFloor::default();
            feed(
                &mut clock,
                &mut rng,
                senders,
                (0.0, 30.0),
                |_| DOWNLINK_FLOOR,
                |_, _| {},
            );
            let one = Senders {
                subjects: 1,
                ..senders
            };
            let mut probes = 0;
            feed(
                &mut clock,
                &mut rng,
                one,
                (45.0, 75.0),
                |_| DOWNLINK_FLOOR,
                |clock, s| {
                    probes += 1;
                    let excess = clock.theta().unwrap() - (THETA + DOWNLINK_FLOOR);
                    assert!(
                        excess < within,
                        "θ̂ {excess} s above the floor at {s}, probe {probes}"
                    );
                },
            );
            assert!(probes > 2 * CLOCK_MIN_PROBES);
        }
    }

    #[test]
    fn a_new_epoch_drops_the_old_floor() {
        let mut rng = StdRng::seed_from_u64(3);
        let mut clock = ClockFloor::default();
        feed(
            &mut clock,
            &mut rng,
            NEAR,
            (0.0, 20.0),
            |_| DOWNLINK_FLOOR,
            |_, _| {},
        );
        // A reconnect: the new server's clock is five seconds behind the old one.
        let r = 20.0 + THETA + DOWNLINK_FLOOR + 0.02;
        assert!(clock.observe(&sample(15.0, r, SampleKind::Delta, 1)));
        assert_eq!(clock.theta(), Some(r - 15.0));
        assert!(!clock.observe(&sample(15.1, r + 0.1, SampleKind::Delta, 1)));
    }

    #[test]
    fn a_server_time_rolling_back_past_a_minute_starts_a_new_clock() {
        let mut clock = ClockFloor::default();
        assert!(!clock.observe(&sample(500.0, 507.0, SampleKind::Delta, 0)));
        // Late or reordered: still the same clock.
        assert!(!clock.observe(&sample(499.0, 507.1, SampleKind::Delta, 0)));
        assert_eq!(clock.theta(), Some(7.0));
        // A standing player's full state stamped minutes ago is not a restart.
        assert!(!clock.observe(&sample(300.0, 507.2, SampleKind::Full, 0)));
        // The server restarted and counts from zero.
        assert!(clock.observe(&sample(0.5, 507.3, SampleKind::Delta, 0)));
        assert_eq!(clock.theta(), Some(507.3 - 0.5));
    }

    #[test]
    fn a_sample_of_another_clock_reads_no_offset() {
        let mut clock = ClockFloor::default();
        clock.observe(&sample(500.0, 507.0, SampleKind::Delta, 0));
        let on = |s, epoch| clock.theta_for(&sample(s, 508.0, SampleKind::Full, epoch));
        assert_eq!(on(499.0, 0), Some(7.0));
        assert_eq!(on(445.0, 0), Some(7.0));
        // A restarted server's first state, before any of its deltas.
        assert_eq!(on(0.5, 0), None);
        assert_eq!(on(500.0, 1), None);
    }

    #[test]
    fn only_regular_deltas_feed_the_floor() {
        let mut clock = ClockFloor::default();
        clock.observe(&sample(10.0, 17.05, SampleKind::Delta, 0));
        for kind in [
            SampleKind::ResyncReply,
            SampleKind::Full,
            SampleKind::Teleport,
            SampleKind::Join,
            SampleKind::Replay,
        ] {
            // Below the floor: it would lower θ̂ if it counted.
            assert!(!clock.observe(&sample(10.1, 17.0, kind, 0)));
            assert_eq!(clock.theta(), Some(17.05 - 10.0), "{kind:?}");
        }
    }
}
