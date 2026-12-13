//! Inclusive chain ranges bounded by a durable signed block cursor.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanRange {
    pub from: u64,
    pub to: u64,
}

impl ScanRange {
    /// Recompute from the last commit on every iteration. A provider can
    /// shorten a request and a member can leave before its commit succeeds.
    pub fn after(committed: i64, target: u64, width: u64) -> Option<Self> {
        let from = u64::try_from(committed.checked_add(1)?).ok()?;
        if from > target {
            return None;
        }
        let to = from.saturating_add(width.saturating_sub(1)).min(target);
        Some(Self { from, to })
    }

    /// An empty log set can prove coverage. A missing or overextended
    /// prefix cannot, even when the source returns a valid header for it.
    pub fn check_prefix(self, reached: u64) -> anyhow::Result<()> {
        anyhow::ensure!(
            (self.from..=self.to).contains(&reached),
            "source ended at {reached} outside requested range [{}..={}]",
            self.from,
            self.to
        );
        Ok(())
    }
}

/// What a logical pass may still spend on log reads, and whether its first
/// window (which runs even over the budget, so every pass progresses) was
/// already read. A member of a shared walk carries it into its fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub remaining: usize,
    pub first_window_used: bool,
}

impl Budget {
    /// A pass that must be able to start its first read.
    pub fn fresh(limit: usize) -> Self {
        Self {
            remaining: limit.max(1),
            first_window_used: false,
        }
    }

    /// A hard cap includes earlier work and never grants a free first read.
    pub fn strict(limit: usize, spent: usize) -> Self {
        Self {
            remaining: limit.saturating_sub(spent),
            first_window_used: true,
        }
    }

    /// Even empty filters need a remaining slot after the first paid read.
    pub fn admits(self, estimate: usize) -> bool {
        !self.first_window_used || estimate.max(1) <= self.remaining
    }

    /// A solo walk pays the actual charge (possibly zero). A shared walk
    /// reserves each member's estimate before dispatch, even on fallback.
    pub fn charge(&mut self, amount: usize) {
        self.remaining = self.remaining.saturating_sub(amount);
        self.first_window_used |= amount > 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, ScanRange};

    #[test]
    fn strict_budget_counts_earlier_work_and_never_overspends() {
        let mut budget = Budget::strict(4, 3);
        assert!(budget.admits(1));
        assert!(!budget.admits(2));
        budget.charge(1);
        assert!(!budget.admits(0));
        assert!(!Budget::strict(1, usize::MAX).admits(1));
        assert!(Budget::fresh(1).admits(2));
    }

    #[test]
    fn fallback_never_replenishes_the_first_window_allowance() {
        let mut budget = Budget {
            remaining: 1,
            first_window_used: false,
        };
        budget.charge(0);
        assert!(budget.admits(usize::MAX));
        budget.charge(usize::MAX);
        assert_eq!(budget.remaining, 0);
        assert!(!budget.admits(1));
        budget.charge(0);
        assert!(!budget.admits(0));
    }

    #[test]
    fn paid_lanes_and_windows_leave_only_the_unspent_budget() {
        let mut budget = Budget {
            remaining: 5,
            first_window_used: false,
        };
        budget.charge(2);
        assert!(budget.admits(3));
        assert!(!budget.admits(4));
        assert!(!budget.admits(usize::MAX));
        budget.charge(3);
        assert!(!budget.admits(1));
    }

    #[test]
    fn shortened_windows_resume_from_the_committed_prefix() {
        let request = ScanRange::after(4, 20, 10).unwrap();
        assert_eq!(request, ScanRange { from: 5, to: 14 });
        assert!(request.check_prefix(4).is_err());
        assert!(request.check_prefix(15).is_err());
        for end in [5, 9, 14] {
            request.check_prefix(end).unwrap();
            let next = ScanRange::after(i64::try_from(end).unwrap(), 20, 10).unwrap();
            assert_eq!(next.from, end + 1);
            assert_eq!(next.to, (end + 10).min(20));
        }
        assert!(ScanRange::after(20, 20, 10).is_none());
        assert!(ScanRange::after(21, 20, 10).is_none());
    }

    #[test]
    fn zero_width_and_large_windows_do_not_skip_or_wrap_blocks() {
        assert_eq!(
            ScanRange::after(-1, 100, 0),
            Some(ScanRange { from: 0, to: 0 })
        );
        assert_eq!(
            ScanRange::after(19, 25, u64::MAX),
            Some(ScanRange { from: 20, to: 25 })
        );
        assert!(ScanRange::after(i64::MAX, u64::MAX, 1).is_none());
    }
}
