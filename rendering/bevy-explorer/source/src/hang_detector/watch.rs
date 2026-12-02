//! The watchdog's state per poll. A stall is measured in polls without a heartbeat, plus the time
//! the watchdog spends capturing, so time the whole process spends suspended (a sleeping laptop)
//! never counts.

use std::time::Duration;

/// The watchdog's poll period.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// The stall lengths at which the watchdog captures the main thread, once each per hang.
pub const CAPTURE_THRESHOLDS: [Duration; 3] = [
    Duration::from_millis(2500),
    Duration::from_millis(3750),
    Duration::from_millis(5000),
];

/// What the watchdog saw since its previous poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    /// The main loop has not run its first frame yet.
    NotStarted,
    /// The heartbeat advanced.
    MainLoopRan,
    /// The heartbeat did not advance.
    NoHeartbeat,
}

/// What the watchdog does after a poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Capture the main thread for this threshold.
    Capture {
        threshold: Duration,
    },
    /// The main loop ran again after a stall that reached the first threshold.
    Ended {
        stalled_for: Duration,
    },
}

#[derive(Default)]
pub struct Watch {
    /// The stall in progress: its length in polls and the thresholds already captured.
    stall: Option<(Duration, usize)>,
}

impl Watch {
    /// Adds `elapsed` to the stall in progress: the time a capture took between two polls.
    pub fn extend_stall(&mut self, elapsed: Duration) {
        if let Some((stalled_for, _)) = &mut self.stall {
            *stalled_for += elapsed;
        }
    }

    pub fn advance(&mut self, poll: Poll) -> Step {
        match poll {
            Poll::NotStarted => Step::Nothing,
            Poll::MainLoopRan => match self.stall.take() {
                Some((stalled_for, captured)) if captured > 0 => Step::Ended { stalled_for },
                _ => Step::Nothing,
            },
            Poll::NoHeartbeat => {
                let (stalled_for, captured) = self.stall.get_or_insert((Duration::ZERO, 0));
                *stalled_for += POLL_INTERVAL;
                match CAPTURE_THRESHOLDS.get(*captured) {
                    Some(&threshold) if *stalled_for >= threshold => {
                        *captured += 1;
                        Step::Capture { threshold }
                    }
                    _ => Step::Nothing,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(watch: &mut Watch, polls: usize, poll: Poll) -> Vec<Step> {
        (0..polls)
            .map(|_| watch.advance(poll))
            .filter(|step| *step != Step::Nothing)
            .collect()
    }

    // A 6 s stall captures at 2.5 s, 3.75 s and 5 s, then nothing more, and is reported once when
    // the main loop runs again.
    #[test]
    fn a_long_stall_captures_each_threshold_once_and_ends_once() {
        let mut watch = Watch::default();
        assert!(run(&mut watch, 4, Poll::MainLoopRan).is_empty());
        let captures = run(&mut watch, 24, Poll::NoHeartbeat);
        assert_eq!(
            captures,
            CAPTURE_THRESHOLDS
                .iter()
                .map(|&threshold| Step::Capture { threshold })
                .collect::<Vec<_>>()
        );
        assert_eq!(
            watch.advance(Poll::MainLoopRan),
            Step::Ended {
                stalled_for: Duration::from_secs(6)
            }
        );
        assert_eq!(watch.advance(Poll::MainLoopRan), Step::Nothing);
    }

    // The time a capture takes counts toward the stall: after a 1 s capture at 2.5 s, the 3.75 s
    // capture comes one poll later instead of five, and the stall ends 1 s longer.
    #[test]
    fn capture_time_counts_toward_the_stall() {
        let mut watch = Watch::default();
        watch.advance(Poll::MainLoopRan);
        assert_eq!(
            run(&mut watch, 10, Poll::NoHeartbeat),
            vec![Step::Capture {
                threshold: CAPTURE_THRESHOLDS[0]
            }]
        );
        watch.extend_stall(Duration::from_secs(1));
        assert_eq!(
            watch.advance(Poll::NoHeartbeat),
            Step::Capture {
                threshold: CAPTURE_THRESHOLDS[1]
            }
        );
        assert_eq!(
            watch.advance(Poll::MainLoopRan),
            Step::Ended {
                stalled_for: Duration::from_millis(3750)
            }
        );
    }

    // A stall shorter than the first threshold is no hang, and the next stall counts from zero.
    #[test]
    fn a_short_stall_is_forgotten() {
        let mut watch = Watch::default();
        assert!(run(&mut watch, 9, Poll::NoHeartbeat).is_empty());
        assert_eq!(watch.advance(Poll::MainLoopRan), Step::Nothing);
        assert!(run(&mut watch, 9, Poll::NoHeartbeat).is_empty());
        assert_eq!(
            watch.advance(Poll::NoHeartbeat),
            Step::Capture {
                threshold: CAPTURE_THRESHOLDS[0]
            }
        );
    }

    // Before the first frame nothing is watched, however long start-up takes.
    #[test]
    fn start_up_is_not_watched() {
        let mut watch = Watch::default();
        assert!(run(&mut watch, 100, Poll::NotStarted).is_empty());
        assert_eq!(watch.advance(Poll::MainLoopRan), Step::Nothing);
    }
}
