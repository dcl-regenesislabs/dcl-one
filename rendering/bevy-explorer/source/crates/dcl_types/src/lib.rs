#![forbid(unsafe_code)]

use bevy::{platform::collections::HashSet, prelude::Entity};
use common::rpc::{CompareSnapshot, RpcCall, RpcOverloaded};

use dcl_component::{SceneComponentId, SceneEntityId};
use serde::{Deserialize, Serialize};
use std::sync::{atomic::AtomicBool, Arc};
pub use system_bridge::ClearableColor3;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

use self::interface::CrdtStore;

pub mod crdt;
pub mod interface;

#[derive(PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SceneId(pub Entity);

impl SceneId {
    pub const DUMMY: SceneId = SceneId(Entity::PLACEHOLDER);
}

// message from scene describing new and deleted entities
#[derive(Debug, Serialize, Deserialize)]
pub struct SceneCensus {
    pub born: HashSet<SceneEntityId>,
    pub died: HashSet<SceneEntityId>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SceneElapsedTime(pub f64);

// data from renderer to scene
#[derive(Debug, Serialize, Deserialize)]
pub enum RendererResponse {
    /// Component updates plus an engine-initiated census: `died` entities are
    /// deleted scene-side, `born` are reserved for engine-created entities. The
    /// census is sourced from the engine context's `death_row`/`nascent` at the
    /// send point (before the scene's own census is merged in), so it never
    /// echoes the scene's own born/died back to it. The `f64` is the engine time in
    /// seconds since this scene's previous dispatch (0 for the first), which the scene
    /// uses as its next tick's dt.
    Ok(CrdtStore, SceneCensus, f64),
    /// Request the scene thread to send back a full clone of its current CRDT state.
    GetCrdtSnapshot,
    /// Allocate `count` fresh entity ids from the scene's allocator (collision-free, correctly
    /// generationed) and instantiate each scene-side by injecting `put_component(id, component_id,
    /// data)` into the receive results — the only way to make the scene's `@dcl/ecs` adopt the
    /// entity. Replies with [`SceneResponse::EntityAllocated`].
    ///
    /// When `explicit_ids` is `Some`, those exact ids (proto-u32 form) are instantiated instead of
    /// freshly allocated — used to recreate entities at their original ids on a freshly-reloaded
    /// scene (where the id sits at its original generation and is free). `count` is ignored in that
    /// case. A requested id that is currently alive is a collision and fails the request.
    AllocateEntity {
        component_id: SceneComponentId,
        data: Vec<u8>,
        count: usize,
        explicit_ids: Option<Vec<u32>>,
    },
}

/// Maximum open reply channels for one scene in the native host and web relay.
pub const MAX_SCENE_IPC_CHANNELS: usize = 4096;
/// Ceiling on the RpcCalls a scene may enqueue in one tick. RpcCalls are drained into the
/// outbound `SceneResponse` at the crdt_send flush, so an unbounded count means an unbounded
/// frame (and unbounded engine-side work for side-effectful calls) — none of it requiring
/// scene-side retention. A well-behaved scene issues a handful per tick.
pub const MAX_RPC_CALLS_PER_TICK: usize = 1000;

/// Per-tick queue of scene-issued RpcCalls. `push` is bounded: the queue is drained (via
/// `std::mem::take`) each tick at the flush, so its current length is exactly this tick's
/// count, and no separate budget/reset is needed.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RpcCalls(Vec<RpcCall>);

impl RpcCalls {
    /// Enqueue a call for the next flush. Over the per-tick ceiling it returns an error the op
    /// propagates to its caller (`push(..)?`), so a scene spamming RPCs sees its own call fail
    /// rather than growing an unbounded outbound frame.
    pub fn push(&mut self, call: RpcCall) -> Result<(), anyhow::Error> {
        if self.0.len() >= MAX_RPC_CALLS_PER_TICK {
            anyhow::bail!("exceeded the per-tick RPC call limit ({MAX_RPC_CALLS_PER_TICK})");
        }
        self.0.push(call);
        Ok(())
    }
}

impl std::ops::Deref for RpcCalls {
    type Target = Vec<RpcCall>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for RpcCalls {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl IntoIterator for RpcCalls {
    type Item = RpcCall;
    type IntoIter = std::vec::IntoIter<RpcCall>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

#[cfg(target_arch = "wasm32")]
mod response_channel {
    use crate::{SceneId, SceneResponse};

    // wasm randomly freezes if we use tokio channels here. no idea why.
    pub type TaggedSceneResponseSender = std::sync::mpsc::SyncSender<(SceneId, SceneResponse)>;
    pub type SceneResponseReceiver = std::sync::mpsc::Receiver<(SceneId, SceneResponse)>;
    pub type TryRecvError = std::sync::mpsc::TryRecvError;
    pub type TrySendError = std::sync::mpsc::TrySendError<(SceneId, SceneResponse)>;

    pub fn scene_response_channel() -> (TaggedSceneResponseSender, SceneResponseReceiver) {
        std::sync::mpsc::sync_channel(1000)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod response_channel {
    use crate::{SceneId, SceneResponse};

    // we can't use std channels here because the IPC layer wants to select on multiple tokio sources
    pub type TaggedSceneResponseSender = tokio::sync::mpsc::Sender<(SceneId, SceneResponse)>;
    pub type SceneResponseReceiver = tokio::sync::mpsc::Receiver<(SceneId, SceneResponse)>;
    pub type TryRecvError = tokio::sync::mpsc::error::TryRecvError;
    pub type TrySendError = tokio::sync::mpsc::error::TrySendError<(SceneId, SceneResponse)>;

    pub fn scene_response_channel() -> (TaggedSceneResponseSender, SceneResponseReceiver) {
        tokio::sync::mpsc::channel(1000)
    }
}

pub use response_channel::*;

/// A scene's end of the response channel. It tags each response with the id it was built
/// with, so the receiver learns which scene sent it from the transport, not the payload.
#[derive(Clone)]
pub struct SceneResponseSender {
    scene_id: SceneId,
    channel: TaggedSceneResponseSender,
    native_rpc: Option<NativeRpcTransport>,
}

/// A native subscription registration and its outstanding per-scene ingress charge.
pub struct SceneRegistration {
    scene_id: SceneId,
    call: RpcCall,
    _permit: OwnedSemaphorePermit,
}

impl SceneRegistration {
    /// Transfers the request to the writer, freeing a slot in the scene's ingress budget.
    pub fn into_response(self) -> (SceneId, SceneResponse) {
        (self.scene_id, SceneResponse::ImmediateRpcCall(self.call))
    }
}

const MAX_PENDING_REGISTRATIONS_PER_SCENE: usize = 32;

#[derive(Clone)]
struct NativeRpcTransport {
    registrations: mpsc::Sender<SceneRegistration>,
    registration_slots: Arc<Semaphore>,
    live: Arc<AtomicBool>,
}

impl SceneResponseSender {
    pub fn new(scene_id: SceneId, channel: TaggedSceneResponseSender) -> Self {
        Self {
            scene_id,
            channel,
            native_rpc: None,
        }
    }

    pub fn for_native_ipc(
        scene_id: SceneId,
        channel: TaggedSceneResponseSender,
        registrations: mpsc::Sender<SceneRegistration>,
        live: Arc<AtomicBool>,
    ) -> Self {
        Self {
            scene_id,
            channel,
            native_rpc: Some(NativeRpcTransport {
                registrations,
                registration_slots: Arc::new(Semaphore::new(MAX_PENDING_REGISTRATIONS_PER_SCENE)),
                live,
            }),
        }
    }

    pub fn native_rpc_liveness(&self) -> Option<&Arc<AtomicBool>> {
        self.native_rpc.as_ref().map(|transport| &transport.live)
    }

    pub fn supports_native_rpc_admission(&self) -> bool {
        self.native_rpc.is_some()
    }

    /// The native writer receives subscription registrations on a dedicated bounded lane.
    pub fn try_send_registration(&self, call: RpcCall) -> anyhow::Result<()> {
        let transport = self
            .native_rpc
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("scene response sender has no registration lane"))?;
        let permit = transport
            .registration_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| RpcOverloaded)?;
        transport
            .registrations
            .try_send(SceneRegistration {
                scene_id: self.scene_id,
                call,
                _permit: permit,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => RpcOverloaded.into(),
                mpsc::error::TrySendError::Closed(_) => {
                    anyhow::anyhow!("scene subscription closed before admission")
                }
            })
    }

    pub fn channel(&self) -> &TaggedSceneResponseSender {
        &self.channel
    }

    #[allow(clippy::result_large_err)] // the channel's own error, as its try_send returns
    pub fn try_send(&self, response: SceneResponse) -> Result<(), TrySendError> {
        self.channel.try_send((self.scene_id, response))
    }
}

/// Whether the engine wakes a scene's runtime when it sends the scene something, rather than the
/// runtime finding it on its next poll: the engine sets it each frame (scene_runner
/// `update_scene_priority`) and, on the web, the scene's relay reads it before each pump
/// (dcl_wasm `inner::relay`). Nothing reads it natively. Shared between the engine's handle to the
/// scene and the runtime, like the kill flag.
#[derive(Clone, Debug, Default)]
pub struct SceneWake(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl SceneWake {
    /// Engine: whether the engine wakes the scene; written only when that changes. A runtime
    /// that reads a stale value keeps its poll, or waits at most its timeout, until the next
    /// read, so no ordering with other memory is needed.
    pub fn set(&self, wakes: bool) {
        if self.get() != wakes {
            self.0.store(wakes, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Runtime: whether the engine wakes the scene.
    pub fn get(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum CommsMessageType {
    String = 1,
    Binary = 2,
    /// A `CommsApi` topic message: `[u16 LE topic length][topic UTF-8][data UTF-8]`.
    CommsData = 3,
}

/// Longest `CommsApi` topic, in UTF-8 bytes.
pub const MAX_TOPIC_BYTES: usize = 512;
/// Longest `CommsApi` topic message, including the type byte and the topic length prefix.
pub const MAX_TOPIC_MESSAGE_BYTES: usize = 13 * 1024;

pub const MAX_COMMS_MESSAGE_BYTES: usize = 30_000;
/// A binary receiver's 13 KiB buffer includes a length byte and a 42-byte wallet address.
pub const MAX_BINARY_MESSAGE_BYTES: usize = 13 * 1024 - 1 - 42;

/// Tagged frames reserve the Explorer routing byte; legacy strings use the whole frame.
pub fn scene_message_fits(data: &[u8]) -> bool {
    match data.split_first() {
        Some((&kind, payload)) if kind == CommsMessageType::Binary as u8 => {
            payload.len() <= MAX_BINARY_MESSAGE_BYTES
        }
        Some((&kind, _)) if kind == CommsMessageType::CommsData as u8 => {
            data.len() <= MAX_TOPIC_MESSAGE_BYTES
        }
        Some((&kind, payload)) if kind == CommsMessageType::String as u8 => {
            payload.len() <= MAX_COMMS_MESSAGE_BYTES
        }
        Some(_) => data.len() <= MAX_COMMS_MESSAGE_BYTES,
        None => false,
    }
}

#[cfg(test)]
mod comms_message_tests {
    use super::*;

    #[test]
    fn scene_string_limits_include_the_legacy_first_byte() {
        for (size, accepted) in [
            (MAX_COMMS_MESSAGE_BYTES, true),
            (MAX_COMMS_MESSAGE_BYTES + 1, false),
        ] {
            let legacy = vec![b'x'; size];
            assert_eq!(scene_message_fits(&legacy), accepted, "legacy {size}");
            let mut framed = vec![CommsMessageType::String as u8];
            framed.extend_from_slice(&legacy);
            assert_eq!(scene_message_fits(&framed), accepted, "framed {size}");
        }
    }
}

#[allow(clippy::large_enum_variant)] // we don't care since the error case is very rare
// data from scene to renderer
#[derive(Debug, Serialize, Deserialize)]
pub enum SceneResponse {
    Error(String),
    Ok(
        SceneCensus,
        CrdtStore,
        SceneElapsedTime,
        Vec<SceneLogMessage>,
        RpcCalls,
    ),
    ImmediateRpcCall(RpcCall),
    WaitingForInspector,
    CompareSnapshot(CompareSnapshot),
    /// Response to [`RendererResponse::GetCrdtSnapshot`]: the full scene-side CRDT state.
    CrdtSnapshot(CrdtStore),
    /// Response to [`RendererResponse::AllocateEntity`]: one result per requested slot, in order —
    /// `Ok(id)` for an instantiated entity, `Err` for a slot that couldn't be allocated (an explicit
    /// id that was already live, or no free id for a fresh allocation).
    EntityAllocated(Vec<Result<SceneEntityId, AllocError>>),
    /// Advisory periodic snapshot of the scene's cumulative resource counters. Dropped
    /// (never blocks) when the channel is full.
    Stats(SceneResourceCounters),
}

/// Cumulative per-scene resource counters, incremented by the scene-side ops and flushed
/// to the renderer via [`SceneResponse::Stats`]. All fields are monotonic totals except
/// gauges and sampling metadata. Native snapshots are taken after completed updates.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct SceneResourceCounters {
    pub fetch_started: u64,
    pub fetch_completed: u64,
    pub fetch_failed: u64,
    pub fetch_bytes_down: u64,
    /// Fetches whose URL host is the world-storage service (`storage.decentraland.*`).
    /// Counted in addition to the generic `fetch_*` counters.
    pub storage_requests: u64,
    pub storage_completed: u64,
    pub storage_failed: u64,
    /// Storage responses that came back 401/403 (also counted in `storage_completed`).
    pub storage_unauthorized: u64,
    pub ws_opened: u64,
    pub comms_msgs_out: u64,
    pub comms_bytes_out: u64,
    pub log_lines: u64,
    pub log_bytes: u64,
    pub log_dropped: u64,
    pub crdt_bytes: u64,
    pub ipc_responses: u64,
    pub tick_count: u64,
    /// Microseconds of thread CPU time spent in onStart + onUpdate (Unix).
    pub run_us: u64,
    pub heap_used: u64,
    pub heap_limit: u64,
    pub external_memory: u64,
    pub crdt_store_bytes: u64,
    pub crdt_entities: u64,
    pub crdt_components: u64,
    /// Outstanding native Fetch calls, including permission and slot waits.
    pub fetch_in_flight: u64,
    pub fetch_duration_us: u64,
    pub fetch_status_2xx: u64,
    pub fetch_status_3xx: u64,
    pub fetch_status_4xx: u64,
    pub fetch_status_5xx: u64,
    /// Scene sockets held: connecting, open, and closing until the connection is dropped.
    pub ws_open: u64,
    /// Sockets refused by policy: URL or scheme, address, socket cap or the user.
    pub ws_refused: u64,
    /// Sockets that passed policy and failed to connect: resolution, TCP, TLS, handshake, timeout.
    pub ws_failed: u64,
    pub ws_msgs_in: u64,
    pub ws_bytes_in: u64,
    pub ws_msgs_out: u64,
    pub ws_bytes_out: u64,
    pub comms_msgs_in: u64,
    pub comms_bytes_in: u64,
    pub updates_completed: u64,
    pub update_errors: u64,
    /// Disjoint CPU duration buckets for completed onUpdate calls.
    pub update_cpu_le_1ms: u64,
    pub update_cpu_1_5ms: u64,
    pub update_cpu_5_16ms: u64,
    pub update_cpu_16_50ms: u64,
    pub update_cpu_gt_50ms: u64,
    pub sample_seq: u64,
    pub sample_elapsed_us: u64,
    pub sample_timestamp_ms: u64,
}

impl SceneResourceCounters {
    /// Count a completed update in exactly one thread-CPU duration bucket.
    pub fn record_update_cpu(&mut self, cpu_us: u64) {
        match cpu_us {
            0..=1000 => self.update_cpu_le_1ms += 1,
            1001..=5000 => self.update_cpu_1_5ms += 1,
            5001..=16000 => self.update_cpu_5_16ms += 1,
            16001..=50000 => self.update_cpu_16_50ms += 1,
            _ => self.update_cpu_gt_50ms += 1,
        }
    }
}

/// Why an [`RendererResponse::AllocateEntity`] slot couldn't be allocated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AllocError {
    /// The requested explicit id was already live (a collision).
    Collision(SceneEntityId),
    /// No free id was available for a fresh allocation.
    NoFreeId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SceneLogLevel {
    Log,
    SceneError,
    SystemError,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SceneLogMessage {
    pub timestamp: f64, // scene local time
    pub level: SceneLogLevel,
    pub message: String,
}

#[cfg(test)]
mod rpc_calls_tests {
    use super::*;
    use bevy::prelude::Quat;

    fn a_call() -> RpcCall {
        RpcCall::MoveCamera {
            facing: Quat::IDENTITY,
        }
    }

    // push accepts up to the per-tick ceiling then rejects, without enqueuing the rejected call;
    // draining (the flush) resets the count so the next tick accepts again.
    #[test]
    fn push_is_bounded_and_resets_on_drain() {
        let mut calls = RpcCalls::default();
        for _ in 0..MAX_RPC_CALLS_PER_TICK {
            calls.push(a_call()).unwrap();
        }
        assert_eq!(calls.len(), MAX_RPC_CALLS_PER_TICK);

        assert!(
            calls.push(a_call()).is_err(),
            "over-budget push is rejected"
        );
        assert_eq!(
            calls.len(),
            MAX_RPC_CALLS_PER_TICK,
            "a rejected call must not be enqueued"
        );

        let drained = std::mem::take(&mut calls);
        assert_eq!(drained.len(), MAX_RPC_CALLS_PER_TICK);
        assert!(
            calls.push(a_call()).is_ok(),
            "a fresh tick accepts calls again"
        );
    }
}
