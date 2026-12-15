//! Read-only statistics projections from complete Pulse snapshots.
use crate::gatekeeper::bus::{NatsBus, NatsSubscription};
use crate::protocol::bus::statistics::{
    Assembler, Change, Member, SNAPSHOTS_SUBJECT, Snapshot, Update,
};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::Arc;

pub mod content;
pub mod http;
pub mod render;
pub mod runtime;

/// Last complete snapshot. A subscription never clears it on link interruption.
#[derive(Default)]
pub struct Reader {
    transfer: Mutex<Replica>,
    visible: RwLock<Arc<Snapshot>>,
    /// Fed from the same updates by the one subscription below.
    population: Arc<crate::population::View>,
}
#[derive(Default)]
struct Replica {
    assembler: Assembler,
    producer: Option<uuid::Uuid>,
    revision: u64,
    gap: bool,
    peer_indexes: HashMap<String, usize>,
    member_indexes: HashMap<Arc<str>, usize>,
}
impl Replica {
    fn index_peers(&mut self, state: &Snapshot) {
        self.peer_indexes.clear();
        for (index, peer) in state.peers.iter().enumerate() {
            // Keep the same first-match behavior even for a duplicate input identifier.
            self.peer_indexes
                .entry(peer.address.clone())
                .or_insert(index);
        }
    }
    fn index_members(&mut self, state: &Snapshot) {
        self.member_indexes.clear();
        for (index, member) in state.members.iter().enumerate() {
            // The first record of a wallet wins, as in `index_peers`.
            self.member_indexes
                .entry(member.wallet.clone())
                .or_insert(index);
        }
    }
    /// Removals first, then upserts; a change never names one wallet in both lists.
    /// A removal moves the last record into the freed slot, so member order is not stable:
    /// unlike peers, whose order readers see, members are looked up by wallet only.
    fn apply_members(&mut self, state: &mut Snapshot, upserts: Vec<Member>, removes: &[String]) {
        for wallet in removes {
            let Some(index) = self.member_indexes.remove(wallet.as_str()) else {
                continue;
            };
            state.members.swap_remove(index);
            if let Some(moved) = state.members.get(index) {
                self.member_indexes.insert(moved.wallet.clone(), index);
            }
        }
        for member in upserts {
            if let Some(&index) = self.member_indexes.get(&member.wallet) {
                state.members[index] = member;
            } else {
                self.member_indexes
                    .insert(member.wallet.clone(), state.members.len());
                state.members.push(member);
            }
        }
    }
}
impl Reader {
    /// The population view this reader feeds: the one view a `serve` holds.
    pub fn population(&self) -> Arc<crate::population::View> {
        self.population.clone()
    }
    /// A reader that feeds `population`, a view built for the node's Genesis realm name.
    #[cfg(test)]
    pub(crate) fn with_population(population: Arc<crate::population::View>) -> Self {
        Self {
            population,
            ..Self::default()
        }
    }
    /// Subscribe on serve's existing bus. The caller retains the guard for the reader lifetime.
    pub fn subscribe(self: &Arc<Self>, bus: &dyn NatsBus) -> NatsSubscription {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let reader = Arc::downgrade(self);
            crate::shared::task::spawn_on(&runtime, async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    interval.tick().await;
                    let Some(reader) = reader.upgrade() else {
                        break;
                    };
                    reader
                        .transfer
                        .lock()
                        .assembler
                        .expire(std::time::Instant::now());
                    reader.population.publish_metrics();
                }
            });
        }
        let reader = self.clone();
        bus.subscribe(
            SNAPSHOTS_SUBJECT,
            None,
            Arc::new(move |_, bytes| reader.receive(bytes, std::time::Instant::now())),
        )
    }
    /// Applies one frame received at `now`, which stamps the population view's receipt time as
    /// well as feeding the assembler. `subscribe` is the only production caller.
    pub(crate) fn receive(&self, bytes: &[u8], now: std::time::Instant) {
        let reader = self;
        let mut replica = reader.transfer.lock();
        let Some((producer, update)) = replica.assembler.receive_update(bytes, now) else {
            return;
        };
        let revision = update.revision();
        match update {
            Update::Snapshot { state, .. } => {
                if replica.producer == Some(producer) && revision < replica.revision {
                    return;
                }
                replica.index_peers(&state);
                replica.index_members(&state);
                reader.population.replace(&state, now);
                *reader.visible.write() = Arc::new(state);
                replica.producer = Some(producer);
                replica.revision = revision;
                replica.gap = false;
            }
            Update::Change { change, .. } => {
                if replica.producer != Some(producer) || revision <= replica.revision {
                    return;
                }
                if replica.gap || replica.revision.checked_add(1) != Some(revision) {
                    if !replica.gap {
                        reader.population.open_gap();
                    }
                    replica.gap = true;
                    return;
                }
                // The view is updated before taking the lock that `snapshot()` callers wait
                // on, so its index copy and swap never run under it (they do run under `transfer`, about once a second).
                match &change {
                    Change::Members {
                        taken_at_ms,
                        upserts,
                        removes,
                    } => reader
                        .population
                        .apply_members(*taken_at_ms, upserts, removes, now),
                    Change::Peer(_)
                    | Change::Remove(_)
                    | Change::Islands(_)
                    | Change::Discovery(_) => reader.population.touch(now),
                }
                let mut visible = reader.visible.write();
                let state = Arc::make_mut(&mut visible);
                match change {
                    Change::Peer(peer) => {
                        if let Some(&index) = replica.peer_indexes.get(&peer.address) {
                            state.peers[index] = peer;
                        } else {
                            replica
                                .peer_indexes
                                .insert(peer.address.clone(), state.peers.len());
                            state.peers.push(peer);
                        }
                    }
                    Change::Remove(address) => {
                        state.peers.retain(|p| p.address != address);
                        replica.peer_indexes.remove(&address);
                        for (index, peer) in state.peers.iter().enumerate() {
                            if let Some(previous) = replica.peer_indexes.get_mut(&peer.address) {
                                // Shift left without replacing keys; duplicates keep their first match.
                                *previous = (*previous).min(index);
                            }
                        }
                    }
                    Change::Islands(bytes) => {
                        state.islands = bytes;
                    }
                    Change::Discovery(bytes) => {
                        state.discovery = bytes;
                    }
                    Change::Members {
                        taken_at_ms,
                        upserts,
                        removes,
                    } => {
                        replica.apply_members(state, upserts, &removes);
                        state.taken_at_ms = taken_at_ms;
                    }
                }
                replica.revision = revision;
            }
        }
    }
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.visible.read().clone()
    }
}
#[cfg(test)]
mod tests;

impl crate::content::about_comms::CommsCore for Reader {
    fn core_status(&self) -> (bool, u64) {
        let snapshot = self.snapshot();
        let core = render::core(&snapshot, chrono::Utc::now().timestamp_millis());
        (core.healthy, core.user_count as u64)
    }
    fn parcel_counts(&self) -> Vec<((i32, i32), u32)> {
        self.realm_view().1
    }
    fn realm_view(&self) -> (u64, Vec<((i32, i32), u32)>) {
        let snapshot = self.snapshot();
        let core = render::core(&snapshot, chrono::Utc::now().timestamp_millis());
        let mut counts = std::collections::BTreeMap::new();
        for peer in &snapshot.peers {
            let [x, y] = render::parcel(peer);
            if x.is_finite()
                && y.is_finite()
                && x >= i32::MIN as f64
                && x <= i32::MAX as f64
                && y >= i32::MIN as f64
                && y <= i32::MAX as f64
            {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "x and y are finite and range-checked against i32 above"
                )]
                let parcel = (x as i32, y as i32);
                *counts.entry(parcel).or_insert(0) += 1;
            }
        }
        (core.user_count as u64, counts.into_iter().collect())
    }
}
