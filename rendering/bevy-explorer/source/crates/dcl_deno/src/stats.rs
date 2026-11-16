//! The resource figures a scene thread reports to the engine, whichever engine runs the scene.

use std::time::{Duration, Instant};

use dcl_js::{FilteredCrdtStore, State};
use dcl_types::{interface::CrdtStore, SceneResourceCounters, SceneResponse, SceneResponseSender};

use crate::js::fetch;

/// How often a scene reports. The walks in `report` run no more often than this.
pub(crate) const INTERVAL: Duration = Duration::from_secs(5);

/// The memory of what runs the scene's code.
pub(crate) struct Memory {
    pub used: u64,
    pub limit: u64,
    pub external: u64,
}

/// Samples the scene's memory, what its stores retain and what it has outstanding, and sends
/// the engine its counters. `started` is when the scene's first interval began.
pub(crate) fn report(state: &mut impl State, memory: Memory, ws_open: u64, started: Instant) {
    let stores = [
        state.borrow::<CrdtStore>(),
        &state.borrow::<FilteredCrdtStore>().0,
    ];
    let store_bytes = stores
        .iter()
        .map(|store| store.retained_data_bytes() as u64)
        .sum();
    let mut entities = std::collections::HashSet::new();
    let mut components = 0u64;
    for store in stores {
        for component in store.lww.values() {
            entities.extend(component.last_write.keys().copied());
            components += component.last_write.len() as u64;
        }
        for component in store.go.values() {
            entities.extend(component.0.keys().copied());
            components += component.0.len() as u64;
        }
    }
    let outstanding = fetch::outstanding_calls(state);
    let counters = state.borrow_mut::<SceneResourceCounters>();
    counters.heap_used = memory.used;
    counters.heap_limit = memory.limit;
    counters.external_memory = memory.external;
    counters.crdt_store_bytes = store_bytes;
    counters.crdt_entities = entities.len() as u64;
    counters.crdt_components = components;
    counters.fetch_in_flight = outstanding;
    counters.ws_open = ws_open;
    counters.sample_seq += 1;
    counters.sample_elapsed_us = started.elapsed().as_micros() as u64;
    counters.sample_timestamp_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let snapshot = counters.clone();
    let _ = state
        .borrow::<SceneResponseSender>()
        .try_send(SceneResponse::Stats(snapshot));
}
