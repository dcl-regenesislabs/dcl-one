//! The view's series, declared in `metrics::declarations` and documented in
//! `docs/comms/comms-crate.md`.
use super::{Population, State};
use crate::casts::usize_f64;
use crate::metrics::declarations as families;
use std::time::Duration;

pub(super) fn gap_opened() {
    families::POPULATION_GAPS.handle([]).increment(1);
}

pub(super) fn rebuild_seconds(elapsed: Duration) {
    families::POPULATION_REBUILD_SECONDS
        .handle([])
        .record(elapsed.as_secs_f64());
}

pub(super) fn publish(population: &Population) {
    let state = population.state();
    for candidate in [State::Fresh, State::Stale, State::Unavailable] {
        families::POPULATION_STATE
            .handle([candidate.as_str()])
            .set(if candidate == state { 1.0 } else { 0.0 });
    }
    if let Some(age) = population.received_age() {
        families::POPULATION_AGE_SECONDS
            .handle([])
            .set(age.as_secs_f64());
    }
    let index = &population.index;
    // Past the stale window the held members are not an answer, so the series read 0 instead of
    // repeating the last value; `comms_population_state` says it is unknown, not empty.
    let known = state != State::Unavailable;
    // `other` is a stated realm that is neither Genesis nor a World; `none` stated no realm.
    let other = population
        .total()
        .saturating_sub(index.genesis + index.world + index.none);
    for (class, count) in [
        ("genesis", index.genesis),
        ("world", index.world),
        ("other", other),
        ("none", index.none),
    ] {
        let count = if known { count } else { 0 };
        families::POPULATION_MEMBERS
            .handle([class])
            .set(usize_f64(count));
    }
}
