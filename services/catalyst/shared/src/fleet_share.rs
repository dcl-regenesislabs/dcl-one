//! One process's share of a limit that stays in process memory.
//!
//! A node runs `FLEET_API_PROCESSES` API processes behind a gateway that
//! spreads requests over them. A limit on what one identity may do that is
//! not kept in the shared store ([`crate::fleet_limit`]) is divided by that
//! count, so the node's total is about the configured value. It is above it
//! where a share cannot be divided further: a share rounds up and is never
//! below 1 ([`share_among`]), and a floored share is never below its floor
//! ([`share_among_at_least`]), so a limit at or below its floor is whole in
//! every process. The gateway does not pin a client to a process, so the
//! divided value is a ceiling: an uneven spread gives an identity less than
//! the nominal limit, and a process that stops answering takes its share
//! with it until it returns. Limits that bound one process's memory, files
//! or threads are not divided.

use std::sync::atomic::{AtomicU32, Ordering};

/// The most API processes a node may declare.
pub const MAX_API_PROCESSES: u32 = 1024;

static API_PROCESSES: AtomicU32 = AtomicU32::new(1);

/// Declares how many API processes the node runs (`FLEET_API_PROCESSES`),
/// once at start, before any divided limit is built. Out of range values are
/// clamped to `1..=MAX_API_PROCESSES`.
pub fn set_api_processes(count: u32) {
    API_PROCESSES.store(count.clamp(1, MAX_API_PROCESSES), Ordering::Relaxed);
}

/// The declared count of API processes; 1 until [`set_api_processes`].
pub fn api_processes() -> u32 {
    API_PROCESSES.load(Ordering::Relaxed)
}

/// This process's share of `limit` among `processes`: rounded up, and never
/// zero for a positive limit.
pub fn share_among(limit: u64, processes: u32) -> u64 {
    limit.div_ceil(u64::from(processes.max(1)))
}

/// [`share_among`], kept at or above `floor` where the limit allows it: a
/// byte budget that must still fit one whole request. A limit at or below
/// `floor` is returned whole, so the node's total is then `processes` times
/// the limit.
pub fn share_among_at_least(limit: u64, processes: u32, floor: u64) -> u64 {
    share_among(limit, processes).max(floor.min(limit))
}

/// This process's share of `limit` among the declared API processes.
pub fn share(limit: u32) -> u32 {
    u32::try_from(share_among(u64::from(limit), api_processes())).unwrap_or(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_rounds_up_and_is_never_zero() {
        assert_eq!(share_among(120, 1), 120);
        assert_eq!(share_among(120, 3), 40);
        assert_eq!(share_among(4, 3), 2);
        assert_eq!(share_among(4, 8), 1, "fewer tokens than processes");
        assert_eq!(share_among(1, MAX_API_PROCESSES), 1);
        assert_eq!(share_among(0, 4), 0, "a zero limit stays zero");
        assert_eq!(share_among(7, 0), 7, "a count of zero reads as one");
    }

    #[test]
    fn a_floored_share_keeps_one_whole_request() {
        let mib = 1024 * 1024;
        assert_eq!(share_among_at_least(700 * mib, 1, 350 * mib), 700 * mib);
        assert_eq!(share_among_at_least(700 * mib, 2, 350 * mib), 350 * mib);
        assert_eq!(share_among_at_least(700 * mib, 4, 350 * mib), 350 * mib);
        assert_eq!(share_among_at_least(1400 * mib, 2, 350 * mib), 700 * mib);
        assert_eq!(
            share_among_at_least(100 * mib, 4, 350 * mib),
            100 * mib,
            "a limit already below the floor is not raised"
        );
        // A limit at its floor is whole in every process: the node's total
        // is the process count times the limit, not the limit.
        assert_eq!(share_among_at_least(350 * mib, 4, 350 * mib), 350 * mib);
        assert_eq!(share_among_at_least(500 * mib, 4, 350 * mib), 350 * mib);
    }

    #[test]
    fn the_declared_count_is_clamped_and_divides_a_limit() {
        // The one test that writes the process-wide count.
        assert_eq!((api_processes(), share(120)), (1, 120));
        set_api_processes(3);
        assert_eq!((api_processes(), share(120), share(2)), (3, 40, 1));
        set_api_processes(0);
        assert_eq!(api_processes(), 1);
        set_api_processes(u32::MAX);
        assert_eq!(api_processes(), MAX_API_PROCESSES);
        set_api_processes(1);
    }
}
