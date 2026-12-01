mod result_sender;
mod stream_sender;
#[cfg(test)]
mod tests;

use crate::{
    profile::{CompactProfile, SerializedProfile},
    structs::{EmoteMask, PermissionType},
};
use alloy_core::primitives::Address;
use bevy::{platform::collections::HashMap, prelude::*};
use dcl_component::proto_components::kernel::apis::VideoTracksActiveStreamsResponse;
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, sync::Arc};
pub use tokio_util::sync::CancellationToken;

pub use result_sender::{RpcReceiveError, RpcResultReceiver, RpcResultSender};
pub use stream_sender::{RpcStreamReceiver, RpcStreamSender};

/// Requests without a body retain the original compact wire layout.
/// A supplied body adds a named SHA-256 digest field that older engines can ignore.
#[derive(Debug, Clone, Deserialize)]
pub struct SignRequest {
    pub method: String,
    pub uri: String,
    pub response: RpcResultSender<Result<Vec<(String, String)>, String>>,
    #[serde(default)]
    pub body_hash: Option<String>,
}

impl Serialize for SignRequest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeTuple};
        if let Some(body_hash) = &self.body_hash {
            let mut map = serializer.serialize_map(Some(4))?;
            map.serialize_entry("method", &self.method)?;
            map.serialize_entry("uri", &self.uri)?;
            map.serialize_entry("response", &self.response)?;
            map.serialize_entry("body_hash", body_hash)?;
            map.end()
        } else {
            let mut tuple = serializer.serialize_tuple(3)?;
            tuple.serialize_element(&self.method)?;
            tuple.serialize_element(&self.uri)?;
            tuple.serialize_element(&self.response)?;
            tuple.end()
        }
    }
}

pub trait IpcEndpoint: Send {
    fn send(&mut self, raw_bytes: Vec<u8>);

    fn caller_cancelled(&self) -> bool {
        false
    }

    fn take_admission(&mut self) -> Option<RpcAdmissionSender> {
        None
    }

    fn reject_overload(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcOverloaded;

pub type RpcAdmissionSender = tokio::sync::oneshot::Sender<Result<(), RpcOverloaded>>;

impl std::fmt::Display for RpcOverloaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("scene host RPC capacity exhausted; retry later")
    }
}

impl std::error::Error for RpcOverloaded {}

pub(crate) fn ipc_register<T: IpcEndpoint + 'static>(
    endpoint: T,
) -> (u64, tokio::sync::mpsc::UnboundedSender<u64>) {
    SCENE_IPC_CONTEXT.with(|cell| {
        let mut ctx = cell.borrow_mut();
        let ctx = ctx.as_mut().unwrap();

        ctx.next_id += 1;
        let id = ctx.next_id;

        ctx.registry.insert(id, Box::new(endpoint));
        (id, ctx.close_sender.clone())
    })
}

type IpcRouter = tokio::sync::mpsc::UnboundedSender<(u64, IpcMessage)>;

pub(crate) fn ipc_router(id: u64) -> Result<(IpcRouter, CancellationToken), &'static str> {
    ENGINE_IPC_CONTEXT
        .try_with(|cell| {
            let mut ctx = cell.try_borrow_mut().map_err(|_| "ipc context in use")?;
            let ctx = ctx.as_mut().ok_or("no ipc context")?;

            if let Some(max) = ctx.max_channels {
                if ctx.ipc_channel_registry.contains_key(&id) {
                    return Err("ipc channel id reused");
                }
                if ctx.ipc_channel_registry.len() >= max {
                    return Err("too many open ipc channels");
                }
            }
            let token = ctx
                .parent_token
                .as_ref()
                .map_or_else(CancellationToken::new, CancellationToken::child_token);
            if ctx.ipc_channel_registry.insert(id, token.clone()).is_some() {
                warn!("ipc channel {id} deserialized twice; the first remote's close will cut off the second");
            }
            Ok((ctx.ipc_router.clone(), token))
        })
        .map_err(|_| "no ipc context")?
}

pub struct RequestContext {
    pub registry: HashMap<u64, Box<dyn IpcEndpoint>>,
    pub close_sender: tokio::sync::mpsc::UnboundedSender<u64>,
    pub next_id: u64,
}

pub struct ResponseContext {
    pub ipc_channel_registry: HashMap<u64, CancellationToken>,
    pub ipc_router: tokio::sync::mpsc::UnboundedSender<(u64, IpcMessage)>,
    /// For an untrusted remote: decoding a channel fails once this many are open, or if its id
    /// is already open.
    pub max_channels: Option<usize>,
    /// Channels decoded here close when this is cancelled, as well as on the remote's close.
    pub parent_token: Option<CancellationToken>,
}

#[derive(Serialize, Deserialize)]
pub enum IpcMessage {
    Data(Vec<u8>),
    Closed,
}

thread_local! {
    // Context for Serialization
    pub static SCENE_IPC_CONTEXT: RefCell<Option<RequestContext>> = const { RefCell::new(None) };
    // Context for Deserialization
    pub static ENGINE_IPC_CONTEXT: RefCell<Option<ResponseContext>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PortableLocation {
    Urn(String),
    Ens(String),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpawnResponse {
    pub pid: String,
    pub parent_cid: String,
    pub name: String,
    pub ens: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareSnapshot {
    pub camera_position: [f32; 3],
    pub camera_target: [f32; 3],
    pub snapshot_size: [u32; 2],
    pub name: String,
    pub response: RpcResultSender<CompareSnapshotResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareSnapshotResult {
    pub error: Option<String>,
    pub found: bool,
    pub similarity: f64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RPCSendableMessage {
    pub method: String,
    pub params: Vec<serde_json::Value>, // Using serde_json::Value for unknown[]
}

impl RPCSendableMessage {
    /// The methods a scene may ask the user's wallet to sign (`RpcCall::SendAsync`).
    pub const SIGNING_METHODS: &[&str] = &["eth_sendTransaction", "eth_signTypedData_v4"];
}

pub type RpcEventSender = RpcStreamSender<String>;

/// `decentraland.kernel.apis.OpenExplorerUiResult` (restricted_actions.proto; the kernel api
/// protos are not compiled, so the wire values are mirrored here).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum OpenExplorerUiResult {
    Unspecified = 0,
    Opened = 1,
    WasAlreadyOpen = 2,
    RejectedNotCurrentScene = 3,
    RejectedFeatureDisabled = 4,
    RejectedNoUserGesture = 5,
}

/// Who issued an [`RpcCall`]. Attached by the engine where it receives the call, never
/// supplied by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcOrigin {
    /// the calling scene: its root entity and its scene hash
    Scene { entity: Entity, hash: Arc<str> },
    /// the engine itself: console and agent commands, system ui, automatic testing
    Engine,
}

impl RpcOrigin {
    pub fn scene(&self) -> Option<Entity> {
        match self {
            Self::Scene { entity, .. } => Some(*entity),
            Self::Engine => None,
        }
    }
}

#[derive(Event, Debug, Clone)]
pub struct RpcCallEvent {
    pub origin: RpcOrigin,
    pub call: RpcCall,
}

impl RpcCallEvent {
    pub fn engine(call: RpcCall) -> Self {
        Self {
            origin: RpcOrigin::Engine,
            call,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RpcCall {
    ChangeRealm {
        to: String,
        message: Option<String>,
        response: RpcResultSender<Result<(), String>>,
    },
    ExternalUrl {
        url: String,
        response: RpcResultSender<Result<(), String>>,
    },
    MovePlayer {
        to: Vec3,
        looking_at: Option<Vec3>,
        duration: Option<f32>,
        camera_rotation: Option<Quat>,
        response: Option<RpcResultSender<bool>>,
    },
    WalkPlayer {
        to: Vec3,
        stop_threshold: f32,
        timeout: Option<f32>,
        response: RpcResultSender<bool>,
    },
    TeleportPlayer {
        /// The parcel to land on; `None` (with a realm) is the realm's default spawn.
        to: Option<IVec2>,
        /// The realm `to` belongs to: a realm change (a full reconnect, as for `ChangeRealm`) happens first.
        realm: Option<String>,
        /// The name of the spawn point of the scene landed in to use, compared in lowercase. The
        /// scene's default spawn points are used without it, and when the scene has none of that
        /// name.
        spawn_point: Option<String>,
        response: RpcResultSender<Result<(), String>>,
    },
    MoveCamera {
        facing: Quat,
    },
    SpawnPortable {
        location: PortableLocation,
        response: RpcResultSender<Result<SpawnResponse, String>>,
    },
    KillPortable {
        location: PortableLocation,
        response: RpcResultSender<bool>,
    },
    ListPortables {
        response: RpcResultSender<Vec<SpawnResponse>>,
    },
    /// The calling scene, if it is a portable experience, asks to be unloaded.
    ExitPortable {
        response: RpcResultSender<bool>,
    },
    GetUserData {
        user: Option<String>,
        response: RpcResultSender<Result<SerializedProfile, ()>>,
    },
    /// The compact profiles of a list of addresses, in request order; an address that can't
    /// be resolved is left out.
    GetCompactProfiles {
        addresses: Vec<String>,
        response: RpcResultSender<Vec<CompactProfile>>,
    },
    GetConnectedPlayers {
        response: RpcResultSender<Vec<String>>,
    },
    GetPlayersInScene {
        response: RpcResultSender<Vec<String>>,
    },
    OpenNftDialog {
        urn: String,
        response: RpcResultSender<Result<(), String>>,
    },
    OpenExplorerUi {
        /// raw `decentraland.sdk.components.common.ExplorerUi` value
        ui: i32,
        /// `OpenExplorerUiRequest.request_id`, echoed on the result events; 0: none
        request_id: u32,
        /// `OpenExplorerUiRequest.item_purchase.urn`
        item_urn: Option<String>,
        response: RpcResultSender<OpenExplorerUiResult>,
    },
    SubscribePlayerConnected {
        sender: RpcEventSender,
    },
    SubscribePlayerDisconnected {
        sender: RpcEventSender,
    },
    SubscribePlayerEnteredScene {
        sender: RpcEventSender,
    },
    SubscribePlayerLeftScene {
        sender: RpcEventSender,
    },
    SubscribeSceneReady {
        sender: RpcEventSender,
    },
    SubscribePlayerExpression {
        sender: RpcEventSender,
    },
    SubscribeProfileChanged {
        sender: RpcEventSender,
    },
    SubscribeRealmChanged {
        sender: RpcEventSender,
    },
    SubscribePlayerClicked {
        sender: RpcEventSender,
    },
    SendMessageBus {
        data: Vec<u8>,
        recipient: Option<Address>,
    },
    SubscribeMessageBus {
        sender: RpcEventSender,
    },
    SubscribeBinaryBus {
        sender: RpcStreamSender<(String, Vec<u8>)>,
    },
    /// A `CommsApi` topic message, already framed (type byte first), for the scene's room.
    PublishSceneTopic {
        data: Vec<u8>,
    },
    /// Topic messages addressed to the scene: (sender address, payload after the type byte).
    SubscribeSceneTopics {
        sender: RpcStreamSender<(String, Vec<u8>)>,
    },
    TestPlan {
        plan: Vec<String>,
    },
    TestResult {
        name: String,
        success: bool,
        error: Option<String>,
    },
    TestSnapshot(CompareSnapshot),
    SendAsync {
        body: RPCSendableMessage,
        response: RpcResultSender<Result<serde_json::Value, String>>,
    },
    GetTextureSize {
        src: String,
        response: RpcResultSender<Result<Vec2, String>>,
    },
    RequestGenericPermission {
        ty: PermissionType,
        message: Option<String>,
        response: RpcResultSender<bool>,
    },
    TriggerEmote {
        urn: String,
        r#loop: bool,
        mask: EmoteMask,
    },
    StopEmote,
    UiFocus {
        action: RpcUiFocusAction,
        response: RpcResultSender<Result<Option<String>, String>>,
    },
    CopyToClipboard {
        text: String,
        response: RpcResultSender<Result<(), String>>,
    },
    SignRequest(SignRequest),
    ReadFile {
        filename: String,
        response: RpcResultSender<Result<ReadFileResponse, String>>,
    },
    EntityDefinition {
        urn: String,
        response: RpcResultSender<Option<EntityDefinitionResponse>>,
    },
    ActiveVideoStreams {
        response: RpcResultSender<VideoTracksActiveStreamsResponse>,
    },
    GrantCredits(GrantCreditsRequest),
}

impl RpcCall {
    /// Whether this call occupies one IPC reply channel when written by a native host.
    pub fn carries_reply(&self) -> bool {
        match self {
            Self::MovePlayer { response, .. } => response.is_some(),
            Self::MoveCamera { .. }
            | Self::SendMessageBus { .. }
            | Self::PublishSceneTopic { .. }
            | Self::TestPlan { .. }
            | Self::TestResult { .. }
            | Self::TriggerEmote { .. }
            | Self::StopEmote => false,
            Self::ChangeRealm { .. }
            | Self::ExternalUrl { .. }
            | Self::WalkPlayer { .. }
            | Self::TeleportPlayer { .. }
            | Self::SpawnPortable { .. }
            | Self::KillPortable { .. }
            | Self::ListPortables { .. }
            | Self::ExitPortable { .. }
            | Self::GetUserData { .. }
            | Self::GetCompactProfiles { .. }
            | Self::GetConnectedPlayers { .. }
            | Self::GetPlayersInScene { .. }
            | Self::OpenNftDialog { .. }
            | Self::OpenExplorerUi { .. }
            | Self::SubscribePlayerConnected { .. }
            | Self::SubscribePlayerDisconnected { .. }
            | Self::SubscribePlayerEnteredScene { .. }
            | Self::SubscribePlayerLeftScene { .. }
            | Self::SubscribeSceneReady { .. }
            | Self::SubscribePlayerExpression { .. }
            | Self::SubscribeProfileChanged { .. }
            | Self::SubscribeRealmChanged { .. }
            | Self::SubscribePlayerClicked { .. }
            | Self::SubscribeMessageBus { .. }
            | Self::SubscribeBinaryBus { .. }
            | Self::SubscribeSceneTopics { .. }
            | Self::TestSnapshot(_)
            | Self::SendAsync { .. }
            | Self::GetTextureSize { .. }
            | Self::RequestGenericPermission { .. }
            | Self::UiFocus { .. }
            | Self::CopyToClipboard { .. }
            | Self::SignRequest(_)
            | Self::ReadFile { .. }
            | Self::EntityDefinition { .. }
            | Self::ActiveVideoStreams { .. }
            | Self::GrantCredits(_) => true,
        }
    }
}

/// A scene asks its authoritative server to pay `recipient` Credits from the Credits program
/// `program_id` for `outcome_id` (`~system/SceneCredits.grantCredits`). Only an orchestrated headless
/// server holding the scene's Credits delegation can; anywhere else the answer is `NotAvailable`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrantCreditsRequest {
    pub program_id: String,
    pub recipient: String,
    pub outcome_id: String,
    pub response: RpcResultSender<GrantCreditsAnswer>,
}

/// `grantCredits`'s answer, shaped like the protocol's `GrantCreditsResponse`
/// (`library/protocol`'s `kernel/apis/scene_credits.proto`). A paid answer carries the whole
/// receipt: `replayed`, `receipt_id` and `credits` (whole Credits as a decimal string), and no
/// `error`. A refusal carries only `error`, a `GrantCreditsError` number.
///
/// Every field is always serialized: the native scene<->renderer IPC encodes this struct by
/// position (`rmp_encode`), so a skipped field would shift the rest. The value handed to scene code
/// leaves out the fields an answer does not carry, and is built at the op (`dcl_js::scene_credits`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantCreditsAnswer {
    pub ok: bool,
    pub error: Option<i32>,
    pub replayed: Option<bool>,
    pub receipt_id: Option<String>,
    pub credits: Option<String>,
}

/// The protocol's `GrantCreditsError`, numbered as in `library/protocol`'s
/// `kernel/apis/scene_credits.proto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum GrantCreditsError {
    Unspecified = 0,
    NotAvailable = 1,
    InvalidRequest = 2,
    RateLimited = 3,
    Unavailable = 4,
    NotAuthorized = 5,
    RecipientNotConnected = 6,
    ProgramPaused = 7,
    OutsideSchedule = 8,
    BudgetExhausted = 9,
    ProgramCapReached = 10,
    PlayerCapReached = 11,
    RequirementNotMet = 12,
    RecipientNotEligible = 13,
}

impl GrantCreditsAnswer {
    pub fn paid(replayed: bool, receipt_id: String, credits: u64) -> Self {
        Self {
            ok: true,
            error: None,
            replayed: Some(replayed),
            receipt_id: Some(receipt_id),
            credits: Some(credits.to_string()),
        }
    }

    pub fn refused(error: GrantCreditsError) -> Self {
        Self {
            ok: false,
            error: Some(error as i32),
            replayed: None,
            receipt_id: None,
            credits: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RpcUiFocusAction {
    Focus { element_id: String },
    Defocus,
    GetFocus,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ReadFileResponse {
    pub content: Vec<u8>,
    pub hash: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct EntityDefinitionResponse {
    pub collection: HashMap<String, String>,
    pub metadata: Option<String>,
    /// contents prefix: a file's url is `{base_url}{hash}`
    pub base_url: String,
}

// rmp can't handle #[serde(flatten)] and json::Value without using named vec.
// the message format is much larger but flattens and values are rare in our ipc api,
// so we default try to encode without
pub fn rmp_encode<T: Serialize>(value: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    rmp_serde::to_vec(value).or_else(|_| rmp_serde::to_vec_named(value))
}
