//! Internal legacy statistics observations and atomic full-state transfers.
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

pub const OBSERVATIONS_SUBJECT: &str = "archipelago.statistics.observations.v2";
pub const PRODUCER_SUBJECT: &str = "archipelago.statistics.producer.v2";
pub const SNAPSHOTS_SUBJECT: &str = "archipelago.statistics.snapshots.v1";
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Peer {
    pub address: String,
    #[serde(with = "position_bits")]
    pub position: [f64; 3],
    pub time: i64,
}
/// One online wallet as Pulse knows it: a live native session, however many it holds.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Member {
    /// `0x` followed by 40 lower-case hexadecimal digits.
    pub wallet: Arc<str>,
    /// The realm the session stated; none for a session that has not stated one.
    pub realm: Option<Arc<str>>,
    /// Global position in metres, as the session last reported it.
    #[serde(with = "position_bits")]
    pub position: [f64; 3],
    /// The parcel of the last accepted position; none when the session is not placed.
    pub parcel: Option<(i32, i32)>,
    /// Pulse's wall clock, in milliseconds, when this record was last written.
    pub updated_ms: i64,
}
impl Member {
    /// Whether the record is well formed: the wallet is canonical, a stated realm is
    /// non-empty, and the position is finite. A realm has no length rule here: the
    /// handshake limit is configurable (zero means unlimited), so the stream accepts
    /// every realm the server can admit; the frame size bounds it.
    pub fn valid(&self) -> bool {
        valid_wallet(&self.wallet)
            && self.realm.as_deref().is_none_or(valid_realm)
            && self.position.iter().all(|axis| axis.is_finite())
    }
}
fn valid_wallet(wallet: &str) -> bool {
    wallet.len() == 42
        && wallet.starts_with("0x")
        && wallet[2..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn valid_realm(realm: &str) -> bool {
    !realm.is_empty()
}
/// Keep the well-formed records, and the first of any wallet that repeats.
fn retain_members(members: &mut Vec<Member>) -> usize {
    let before = members.len();
    let mut seen = HashSet::new();
    members.retain(|member| member.valid() && seen.insert(member.wallet.clone()));
    before - members.len()
}
/// Drop the leaves that are not canonical wallets or repeat, then those that an upsert of
/// the same wallet overrides (removals apply first, so the upsert wins). `upserts` is the list
/// as it arrived, before malformed records are dropped: a wallet whose upsert is malformed
/// keeps its last good record instead of being removed by the same change.
fn retain_removes(removes: &mut Vec<String>, upserts: &[Member]) -> usize {
    let before = removes.len();
    let upserted: HashSet<&str> = upserts.iter().map(|member| &*member.wallet).collect();
    let mut seen = HashSet::new();
    removes.retain(|wallet| {
        valid_wallet(wallet) && !upserted.contains(wallet.as_str()) && seen.insert(wallet.clone())
    });
    before - removes.len()
}
const DROP_WARNING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Count member records and removals dropped as malformed, repeated or overridden, and warn at most once per interval on this
/// reader.
fn report_dropped(dropped: usize, last_warning: &mut Option<std::time::Instant>) {
    crate::metrics::declarations::STATISTICS_MEMBER_RECORDS_DROPPED
        .handle([])
        .increment(dropped as u64);
    let now = std::time::Instant::now();
    if last_warning.is_none_or(|last| now.duration_since(last) >= DROP_WARNING_INTERVAL) {
        *last_warning = Some(now);
        tracing::warn!(
            dropped,
            "statistics update carried member records or removals that were dropped"
        );
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Event {
    Heartbeat {
        address: String,
        #[serde(with = "position_bits")]
        position: [f64; 3],
    },
    Disconnect {
        address: String,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Observation {
    pub version: u8,
    pub incarnation: uuid::Uuid,
    pub generation: u64,
    /// One random UUID per connector process lifetime, not a wallet or room authority.
    pub producer: uuid::Uuid,
    /// Strictly increasing across all events from this producer; gaps are allowed.
    pub sequence: u64,
    pub event: Event,
}
impl Observation {
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.version != 2 || self.generation == 0 || self.sequence == 0 {
            return None;
        }
        let bytes = serde_json::to_vec(self).ok()?;
        (bytes.len() <= MAX_FRAME_BYTES).then_some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_FRAME_BYTES {
            return None;
        }
        let message: Self = serde_json::from_slice(bytes).ok()?;
        (message.version == 2 && message.generation > 0 && message.sequence > 0).then_some(message)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProducerGrant {
    pub incarnation: uuid::Uuid,
    pub producer: uuid::Uuid,
    pub generation: u64,
    pub challenge: uuid::Uuid,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProducerRequest {
    Status,
    Begin {
        incarnation: uuid::Uuid,
        producer: uuid::Uuid,
    },
    Confirm(ProducerGrant),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProducerReply {
    Status { incarnation: uuid::Uuid },
    Grant(ProducerGrant),
    Active(ProducerGrant),
    Rejected { incarnation: uuid::Uuid },
}
impl ProducerRequest {
    pub fn encode(&self) -> Option<Vec<u8>> {
        bounded_encode(self)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        bounded_decode(bytes)
    }
}
impl ProducerReply {
    pub fn encode(&self) -> Option<Vec<u8>> {
        bounded_encode(self)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        bounded_decode(bytes)
    }
}
fn bounded_encode(value: &impl Serialize) -> Option<Vec<u8>> {
    let bytes = serde_json::to_vec(value).ok()?;
    (bytes.len() <= MAX_FRAME_BYTES).then_some(bytes)
}
fn bounded_decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    (bytes.len() <= MAX_FRAME_BYTES)
        .then(|| serde_json::from_slice(bytes).ok())
        .flatten()
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub peers: Vec<Peer>,
    /// Exact protobuf topology, including order, unknown peers and geometry.
    pub islands: Vec<u8>,
    /// Exact protobuf discovery; no receipt-time substitution.
    pub discovery: Vec<u8>,
    /// Native Pulse sessions, one record per wallet. A producer that does not publish
    /// members leaves this empty.
    #[serde(default)]
    pub members: Vec<Member>,
    /// Pulse's wall clock, in milliseconds, when `members` was taken; zero when absent.
    #[serde(default)]
    pub taken_at_ms: i64,
}
/// A recovery transfer is all-or-nothing above this supported byte budget.
pub const MAX_TRANSFER_BYTES: usize = 64 * 1024 * 1024;
/// Retired Pulse snapshot incarnation fences per reader; the oldest is forgotten at
/// capacity, so a new incarnation is never *permanently* refused. Connector generations
/// are separate.
pub const MAX_PRODUCERS: usize = 4096;
pub const TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
pub const PRODUCER_QUIET: std::time::Duration = std::time::Duration::from_secs(15);
pub(crate) const HEADER_BYTES: usize = 44;
const MAGIC: &[u8; 4] = b"STS2";

/// A source hint only; callers must obtain authority from a correlated control reply.
pub fn frame_producer(frame: &[u8]) -> Option<uuid::Uuid> {
    if frame.len() <= HEADER_BYTES || frame.len() > MAX_FRAME_BYTES || &frame[..4] != MAGIC {
        return None;
    }
    uuid::Uuid::from_slice(&frame[4..20]).ok()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Change {
    Peer(Peer),
    Remove(String),
    Islands(Vec<u8>),
    Discovery(Vec<u8>),
    /// Joins, realm or parcel changes (`upserts`) and leaves (`removes`) since the last
    /// update, in one step. A wallet is in at most one of the two lists.
    Members {
        taken_at_ms: i64,
        upserts: Vec<Member>,
        removes: Vec<String>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Update {
    Snapshot { revision: u64, state: Snapshot },
    Change { revision: u64, change: Change },
}
impl Update {
    pub fn revision(&self) -> u64 {
        match self {
            Self::Snapshot { revision, .. } | Self::Change { revision, .. } => *revision,
        }
    }
    /// Remove malformed member records, keeping the rest of the update; returns how many
    /// were dropped. One bad record never costs the other members, peers or islands.
    fn sanitize(&mut self) -> usize {
        match self {
            Self::Snapshot { state, .. } => retain_members(&mut state.members),
            Self::Change {
                change: Change::Members {
                    upserts, removes, ..
                },
                ..
            } => {
                let removed = retain_removes(removes, upserts);
                retain_members(upserts) + removed
            }
            Self::Change { .. } => 0,
        }
    }
    fn valid(&self) -> bool {
        use crate::protocol::pulse::decentraland::kernel::comms::v3::{
            IslandStatusMessage, ServiceDiscoveryMessage,
        };
        use prost::Message;
        match self {
            Self::Snapshot { state, .. } => {
                IslandStatusMessage::decode(state.islands.as_slice()).is_ok()
                    && ServiceDiscoveryMessage::decode(state.discovery.as_slice()).is_ok()
            }
            Self::Change {
                change: Change::Islands(bytes),
                ..
            } => IslandStatusMessage::decode(bytes.as_slice()).is_ok(),
            Self::Change {
                change: Change::Discovery(bytes),
                ..
            } => ServiceDiscoveryMessage::decode(bytes.as_slice()).is_ok(),
            _ => true,
        }
    }
}

/// Own one encoded payload and produce one bounded frame at a time.
pub struct Frames {
    payload: Vec<u8>,
    producer: uuid::Uuid,
    sequence: u64,
    size: usize,
    index: usize,
}
struct Payload(Vec<u8>);
fn append_payload(buffer: &mut Vec<u8>, bytes: &[u8]) -> bool {
    let needed = buffer.len().saturating_add(bytes.len());
    if needed > MAX_TRANSFER_BYTES {
        return false;
    }
    if needed > buffer.capacity() {
        let capacity = buffer
            .capacity()
            .saturating_mul(2)
            .max(needed)
            .min(MAX_TRANSFER_BYTES);
        buffer.reserve_exact(capacity - buffer.len());
    }
    buffer.extend_from_slice(bytes);
    true
}
impl std::io::Write for Payload {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if !append_payload(&mut self.0, bytes) {
            return Err(std::io::Error::other(
                "statistics transfer capacity exceeded",
            ));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Frames {
    pub fn new(update: &Update, producer: uuid::Uuid, sequence: u64, limit: usize) -> Option<Self> {
        let size = limit.min(MAX_FRAME_BYTES).checked_sub(HEADER_BYTES)?;
        if size == 0 || sequence == 0 {
            return None;
        }
        let mut payload = Payload(Vec::new());
        serde_json::to_writer(&mut payload, update).ok()?;
        Some(Self {
            payload: payload.0,
            producer,
            sequence,
            size,
            index: 0,
        })
    }
    /// Encoded size of the whole update, before framing.
    pub fn payload_len(&self) -> usize {
        self.payload.len()
    }
}
impl Iterator for Frames {
    type Item = Vec<u8>;
    fn next(&mut self) -> Option<Self::Item> {
        let chunk = self.payload.chunks(self.size).nth(self.index)?;
        let mut bytes = Vec::with_capacity(HEADER_BYTES + chunk.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(self.producer.as_bytes());
        bytes.extend_from_slice(&self.sequence.to_le_bytes());
        bytes.extend_from_slice(&(self.index as u64).to_le_bytes());
        bytes.extend_from_slice(&(self.payload.len().div_ceil(self.size) as u64).to_le_bytes());
        bytes.extend_from_slice(chunk);
        self.index += 1;
        Some(bytes)
    }
}
/// Fixture/test helper. Production streams `Frames` without collecting a second payload.
#[cfg(any(test, feature = "test-support"))]
pub fn frames(
    snapshot: &Snapshot,
    producer: uuid::Uuid,
    sequence: u64,
    limit: usize,
) -> Option<Vec<Vec<u8>>> {
    Some(
        Frames::new(
            &Update::Snapshot {
                revision: sequence,
                state: snapshot.clone(),
            },
            producer,
            sequence,
            limit,
        )?
        .collect(),
    )
}
struct Transfer {
    producer: uuid::Uuid,
    sequence: u64,
    count: u64,
    next: u64,
    bytes: Vec<u8>,
    started: std::time::Instant,
}

/// Two bounded slots isolate an incomplete replacement from the working producer.
/// Retired fences are kept for the last [`MAX_PRODUCERS`] replacements; beyond that the
/// oldest is forgotten, so a new Pulse incarnation is never *permanently* refused for the
/// reader's lifetime.
#[derive(Default)]
pub struct Assembler {
    producer: Option<uuid::Uuid>,
    retired: HashSet<uuid::Uuid>,
    retired_order: VecDeque<uuid::Uuid>,
    sequence: u64,
    last_valid: Option<std::time::Instant>,
    pending: [Option<Transfer>; 2],
    last_drop_warning: Option<std::time::Instant>,
}
impl Assembler {
    pub fn expire(&mut self, now: std::time::Instant) {
        for slot in &mut self.pending {
            if slot
                .as_ref()
                .is_some_and(|t| now.saturating_duration_since(t.started) >= TRANSFER_TIMEOUT)
            {
                *slot = None;
            }
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn receive(&mut self, frame: &[u8]) -> Option<Snapshot> {
        match self.receive_update(frame, std::time::Instant::now())?.1 {
            Update::Snapshot { state, .. } => Some(state),
            _ => None,
        }
    }
    pub fn receive_update(
        &mut self,
        frame: &[u8],
        now: std::time::Instant,
    ) -> Option<(uuid::Uuid, Update)> {
        self.expire(now);
        if frame.len() <= HEADER_BYTES || frame.len() > MAX_FRAME_BYTES || &frame[..4] != MAGIC {
            return None;
        }
        let producer = uuid::Uuid::from_slice(&frame[4..20]).ok()?;
        let sequence = u64::from_le_bytes(frame[20..28].try_into().ok()?);
        let index = u64::from_le_bytes(frame[28..36].try_into().ok()?);
        let count = u64::from_le_bytes(frame[36..44].try_into().ok()?);
        if sequence == 0
            || count == 0
            || count > MAX_TRANSFER_BYTES as u64
            || index >= count
            || self.retired.contains(&producer)
        {
            return None;
        }
        let active = self.producer == Some(producer);
        if active && sequence <= self.sequence {
            return None;
        }
        if !active
            && self.producer.is_some()
            && self
                .last_valid
                .is_some_and(|at| now.saturating_duration_since(at) < PRODUCER_QUIET)
        {
            return None;
        }
        let slot = &mut self.pending[usize::from(!active && self.producer.is_some())];
        let same = slot
            .as_ref()
            .is_some_and(|t| t.producer == producer && t.sequence == sequence);
        if !same {
            if index != 0
                || slot
                    .as_ref()
                    .is_some_and(|t| t.producer == producer && t.sequence > sequence)
            {
                return None;
            }
            *slot = Some(Transfer {
                producer,
                sequence,
                count,
                next: 0,
                bytes: Vec::new(),
                started: now,
            });
        }
        let transfer = slot.as_mut()?;
        if count != transfer.count
            || index > transfer.next
            || transfer
                .bytes
                .len()
                .saturating_add(frame.len() - HEADER_BYTES)
                > MAX_TRANSFER_BYTES
        {
            *slot = None;
            return None;
        }
        if index < transfer.next {
            return None;
        }
        if !append_payload(&mut transfer.bytes, &frame[HEADER_BYTES..]) {
            *slot = None;
            return None;
        }
        transfer.next += 1;
        if transfer.next != count {
            return None;
        }
        let completed = slot.take()?;
        let mut update: Update = serde_json::from_slice(&completed.bytes).ok()?;
        let dropped = update.sanitize();
        if !update.valid() || (!active && !matches!(update, Update::Snapshot { .. })) {
            return None;
        }
        if dropped > 0 {
            report_dropped(dropped, &mut self.last_drop_warning);
        }
        if !active {
            if let Some(previous) = self.producer.replace(producer) {
                self.retire(previous);
            }
            self.pending = [None, None];
        }
        self.sequence = sequence;
        self.last_valid = Some(now);
        Some((producer, update))
    }
    fn retire(&mut self, producer: uuid::Uuid) {
        // Unreachable: `receive_update` rejects fenced producers before they become active.
        if !self.retired.insert(producer) {
            return;
        }
        self.retired_order.push_back(producer);
        // Each call adds at most one fence, so the queue is at most one over capacity.
        if self.retired_order.len() > MAX_PRODUCERS
            && let Some(oldest) = self.retired_order.pop_front()
        {
            self.retired.remove(&oldest);
        }
    }
}

// JSON's null cannot round-trip a non-finite float. This private wire preserves
// all IEEE bits; the HTTP renderer remains responsible for JSON number semantics.
mod position_bits {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(position: &[f64; 3], serializer: S) -> Result<S::Ok, S::Error> {
        position.map(f64::to_bits).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f64; 3], D::Error> {
        Ok(<[u64; 3]>::deserialize(deserializer)?.map(f64::from_bits))
    }
}
#[cfg(test)]
#[path = "statistics_tests.rs"]
mod tests;
