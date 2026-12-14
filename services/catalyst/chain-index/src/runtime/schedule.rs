//! Scheduling within one supervisor. The caller supplies lease health,
//! compatible sources and the checkpoint that proves two jobs can share work.

use std::time::Duration;
use tokio::time::Instant;

/// A projection may slow its polling only after repeated successful idle
/// observations of the same chain head. Any other observation resets it.
#[derive(Default)]
pub struct IdleCadence {
    head: Option<u64>,
    repeats: u8,
}

impl IdleCadence {
    pub fn next_delay(&mut self, base: Duration, idle: Option<(u64, Duration)>) -> Duration {
        let Some((head, cap)) = idle else {
            *self = Self::default();
            return base;
        };
        if self.head.replace(head) != Some(head) {
            self.repeats = 0;
        } else {
            self.repeats = self.repeats.saturating_add(1);
        }
        let factor = match self.repeats {
            0 | 1 => 1,
            2 => 2,
            _ => 4,
        };
        base.saturating_mul(factor).min(cap.max(base))
    }
}

#[derive(PartialEq)]
pub enum Phase {
    /// Waiting for a lease request or the next pass.
    Idle,
    /// A lease request is in flight.
    Requesting,
    /// A solo pass, shared walk or close is in flight.
    Running,
}

/// A failed group spends its remaining budget alone. One full attempt
/// alone must follow, even if the partial attempt reached the target.
enum Next<B> {
    Shareable,
    Solo,
    Fallback(B),
    SpendingRemainder,
}

pub struct Slot<A, C, B> {
    pub acquisition: Option<A>,
    pub phase: Phase,
    /// Next attempt or, without an acquisition, next lease request.
    pub due: Instant,
    pub line: String,
    /// The last request returned without a lease.
    pub stood_by: bool,
    /// Last known durable position used to find compatible companions.
    pub checkpoint: Option<C>,
    /// A job that reached its target can join a group before its due time.
    pub invitable: bool,
    pub cadence: IdleCadence,
    next: Next<B>,
}

impl<A, C, B> Slot<A, C, B> {
    pub fn new(due: Instant) -> Self {
        Self {
            acquisition: None,
            phase: Phase::Idle,
            due,
            line: "asking for the lease".into(),
            stood_by: false,
            checkpoint: None,
            invitable: false,
            cadence: IdleCadence::default(),
            next: Next::Shareable,
        }
    }

    pub fn forget_checkpoint(&mut self) {
        self.checkpoint = None;
        self.invitable = false;
        self.cadence = IdleCadence::default();
    }

    pub fn lose_lease(&mut self, retry: Instant) -> Option<A> {
        self.due = retry;
        self.stood_by = false;
        self.forget_checkpoint();
        self.next = Next::Shareable;
        self.acquisition.take()
    }

    pub fn must_walk_alone(&self) -> bool {
        !matches!(self.next, Next::Shareable)
    }

    pub fn shared_checkpoint(&self) -> Option<&C> {
        if self.must_walk_alone() {
            return None;
        }
        self.checkpoint.as_ref()
    }

    pub fn can_join(&self, at: &C, now: Instant, healthy: impl FnOnce(&A) -> bool) -> bool
    where
        C: PartialEq,
    {
        self.phase == Phase::Idle
            && (self.due <= now || self.invitable)
            && self.shared_checkpoint() == Some(at)
            && self.acquisition.as_ref().is_some_and(healthy)
    }

    pub fn begin_attempt(&mut self, fresh: impl FnOnce() -> B) -> B {
        if matches!(self.next, Next::Fallback(_)) {
            let Next::Fallback(budget) = std::mem::replace(&mut self.next, Next::SpendingRemainder)
            else {
                unreachable!()
            };
            return budget;
        }
        fresh()
    }

    pub fn after_alone(&mut self, alone: bool) {
        self.next = if alone || matches!(self.next, Next::SpendingRemainder) {
            Next::Solo
        } else {
            Next::Shareable
        };
    }

    pub fn regroup(&mut self, checkpoint: Option<C>, solo: bool, now: Instant) {
        self.checkpoint = checkpoint;
        if solo && matches!(self.next, Next::Shareable) {
            self.next = Next::Solo;
        }
        self.invitable = false;
        self.cadence = IdleCadence::default();
        self.due = now;
    }

    pub fn fall_back(&mut self, budget: B, now: Instant) {
        self.next = Next::Fallback(budget);
        self.invitable = false;
        self.cadence = IdleCadence::default();
        self.due = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_repeated_idle_observations_slow_polling() {
        let mut cadence = IdleCadence::default();
        let delay = |head| Some((head, Duration::from_secs(15)));
        let base = Duration::from_secs(5);
        for seconds in [5, 5, 10, 15, 15] {
            assert_eq!(cadence.next_delay(base, delay(42)).as_secs(), seconds);
        }
        assert_eq!(cadence.next_delay(base, delay(43)), base);
        assert_eq!(cadence.next_delay(base, delay(43)), base);
        assert_eq!(cadence.next_delay(base, None), base);
        assert_eq!(cadence.next_delay(base, delay(43)), base);
        assert_eq!(
            cadence.next_delay(Duration::ZERO, delay(43)),
            Duration::ZERO
        );
        assert_eq!(
            cadence
                .next_delay(Duration::from_secs(30), delay(43))
                .as_secs(),
            30
        );
    }

    #[test]
    fn fallback_spends_the_remainder_then_a_full_budget_before_rejoining() {
        let now = Instant::now();
        let mut slot = Slot::new(now);
        slot.acquisition = Some(());
        slot.checkpoint = Some(1);
        slot.invitable = true;
        slot.fall_back(0, now);
        slot.regroup(Some(1), true, now);
        assert!(!slot.invitable);
        assert!(!slot.can_join(&1, now, |_| true));
        assert_eq!(slot.begin_attempt(|| panic!("unexpected refill")), 0);
        slot.regroup(Some(1), true, now);
        slot.after_alone(false);
        assert!(!slot.can_join(&1, now, |_| true));
        assert_eq!(slot.begin_attempt(|| 10), 10);
        slot.after_alone(false);
        assert!(slot.can_join(&1, now, |_| true));
        assert_eq!(slot.begin_attempt(|| 10), 10);
        assert!(!slot.must_walk_alone());
    }

    #[test]
    fn a_new_acquisition_inherits_neither_the_checkpoint_nor_the_budget() {
        let now = Instant::now();
        let mut slot = Slot::new(now);
        slot.acquisition = Some(1);
        slot.checkpoint = Some(42);
        slot.fall_back(3, now);
        assert_eq!(slot.lose_lease(now), Some(1));
        slot.acquisition = Some(2);
        assert!(!slot.can_join(&42, now, |_| true));
        assert_eq!(slot.begin_attempt(|| 10), 10);
        slot.after_alone(false);
        assert!(!slot.must_walk_alone());
    }
}
