//! The legacy per-scene log budget (`scene-telemetry/rate-limiter.ts`) for the pod's one
//! scene: a line bucket and a byte bucket, refilled continuously up to their bursts. A line
//! passes only when both cover it; a dropped line consumes nothing and joins the pending drop
//! summary, reported at most once per notice interval.

/// Rates and bursts. Defaults: 50 lines/s, burst 500; 64 KiB/s, burst 512 KiB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub lines_per_second: u64,
    pub burst_lines: u64,
    pub bytes_per_second: u64,
    pub burst_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            lines_per_second: 50,
            burst_lines: 500,
            bytes_per_second: 64 * 1024,
            burst_bytes: 512 * 1024,
        }
    }
}

/// Lines dropped since the previous notice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropSummary {
    pub lines: u64,
    pub bytes: u64,
    pub window_ms: u64,
}

impl DropSummary {
    /// The synthetic WARN record's body, as legacy `formatDropNotice`.
    pub fn notice(&self) -> String {
        let seconds = ((self.window_ms + 500) / 1000).max(1);
        let lines = if self.lines == 1 {
            "log line"
        } else {
            "log lines"
        };
        format!(
            "Rate limit: dropped {} {lines} ({} bytes) in the last {seconds}s",
            self.lines, self.bytes
        )
    }
}

#[derive(Debug)]
pub struct Limiter {
    limits: Limits,
    notice_interval_ms: u64,
    lines: f64,
    bytes: f64,
    refilled_at: u64,
    dropped_lines: u64,
    dropped_bytes: u64,
    window_start: Option<u64>,
}

#[allow(
    clippy::cast_precision_loss,
    reason = "budgets and elapsed milliseconds are far below 2^53"
)]
fn f(n: u64) -> f64 {
    n as f64
}

impl Limiter {
    pub fn new(limits: Limits, notice_interval_ms: u64, now_ms: u64) -> Self {
        Self {
            limits,
            notice_interval_ms,
            lines: f(limits.burst_lines),
            bytes: f(limits.burst_bytes),
            refilled_at: now_ms,
            dropped_lines: 0,
            dropped_bytes: 0,
            window_start: None,
        }
    }

    fn refill(&mut self, now_ms: u64) {
        // a clock that steps back refills nothing
        if now_ms <= self.refilled_at {
            return;
        }
        let seconds = f(now_ms - self.refilled_at) / 1000.0;
        self.lines = (self.lines + seconds * f(self.limits.lines_per_second))
            .min(f(self.limits.burst_lines));
        self.bytes = (self.bytes + seconds * f(self.limits.bytes_per_second))
            .min(f(self.limits.burst_bytes));
        self.refilled_at = now_ms;
    }

    fn take_summary(&mut self, now_ms: u64) -> Option<DropSummary> {
        let start = self.window_start.take()?;
        let summary = DropSummary {
            lines: self.dropped_lines,
            bytes: self.dropped_bytes,
            window_ms: now_ms.saturating_sub(start),
        };
        self.dropped_lines = 0;
        self.dropped_bytes = 0;
        Some(summary)
    }

    fn notice_due(&self, now_ms: u64) -> bool {
        self.window_start
            .is_some_and(|start| now_ms.saturating_sub(start) >= self.notice_interval_ms)
    }

    /// Charges one line of `bytes`; a line over the byte burst costs the whole burst.
    pub fn take(&mut self, bytes: u64, now_ms: u64) -> (bool, Option<DropSummary>) {
        self.refill(now_ms);
        let cost = f(bytes.min(self.limits.burst_bytes));
        let allowed = self.lines >= 1.0 && self.bytes >= cost;
        if allowed {
            self.lines -= 1.0;
            self.bytes -= cost;
        } else {
            self.dropped_lines += 1;
            self.dropped_bytes += bytes;
            self.window_start.get_or_insert(now_ms);
        }
        let notice = if self.notice_due(now_ms) {
            self.take_summary(now_ms)
        } else {
            None
        };
        (allowed, notice)
    }

    /// The pending notice once its interval has passed.
    pub fn sweep(&mut self, now_ms: u64) -> Option<DropSummary> {
        if self.notice_due(now_ms) {
            self.take_summary(now_ms)
        } else {
            None
        }
    }

    /// Any pending notice (shutdown).
    pub fn drain(&mut self, now_ms: u64) -> Option<DropSummary> {
        self.take_summary(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Limits {
        Limits {
            lines_per_second: 2,
            burst_lines: 3,
            bytes_per_second: 1024,
            burst_bytes: 4096,
        }
    }

    #[test]
    fn allows_the_burst_then_refills_at_the_rate() {
        let mut limiter = Limiter::new(small(), 10_000, 0);
        for _ in 0..3 {
            assert!(limiter.take(10, 0).0);
        }
        assert!(!limiter.take(10, 0).0);
        assert!(!limiter.take(10, 499).0);
        assert!(limiter.take(10, 500).0);
        assert!(!limiter.take(10, 500).0);
    }

    #[test]
    fn byte_budget_and_oversized_lines() {
        let mut limiter = Limiter::new(small(), 10_000, 0);
        // a line bigger than the byte burst passes a full bucket, then nothing does
        assert!(limiter.take(100_000, 0).0);
        assert!(!limiter.take(1, 0).0);
        assert!(limiter.take(1024, 1000).0);
    }

    #[test]
    fn reports_drops_once_per_interval() {
        let mut limiter = Limiter::new(small(), 10_000, 0);
        for _ in 0..3 {
            limiter.take(1, 0);
        }
        assert_eq!(limiter.take(7, 100), (false, None));
        assert_eq!(limiter.take(5, 200), (false, None));
        assert_eq!(limiter.sweep(5_000), None);
        let summary = limiter.sweep(10_100).unwrap();
        assert_eq!(
            summary,
            DropSummary {
                lines: 2,
                bytes: 12,
                window_ms: 10_000
            }
        );
        assert_eq!(
            summary.notice(),
            "Rate limit: dropped 2 log lines (12 bytes) in the last 10s"
        );
        assert_eq!(limiter.sweep(30_000), None);
        // the notice can also ride on the take that finds it due
        let mut limiter = Limiter::new(small(), 10_000, 0);
        for _ in 0..3 {
            limiter.take(1, 0);
        }
        limiter.take(1, 0);
        let (_, notice) = limiter.take(1, 10_000);
        assert_eq!(notice.map(|n| n.lines), Some(1));
        assert_eq!(
            DropSummary {
                lines: 1,
                bytes: 3,
                window_ms: 0
            }
            .notice(),
            "Rate limit: dropped 1 log line (3 bytes) in the last 1s"
        );
        assert_eq!(limiter.drain(20_000), None);
    }
}
