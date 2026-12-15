mod result_sender;
mod stream_sender;
#[cfg(test)]
mod tests;

use crate::{
    profile::{CompactProfile, SerializedProfile},
    structs::{AvatarDynamicState, EmoteMask, EngineMovementControl, PermissionType},
};
use alloy_core::primitives::Address;
use bevy::{platform::collections::HashMap, prelude::*};
use dcl_component::{
    proto_components::kernel::apis::VideoTracksActiveStreamsResponse,
    transform_and_parent::DclTranslation,
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, sync::Arc};
pub use tokio_util::sync::CancellationToken;

pub use result_sender::{RpcResultReceiver, RpcResultSender};
pub use stream_sender::{RpcStreamReceiver, RpcStreamSender};

/// A scene's request to sign (`signedFetch`, `getHeaders`): the engine signs it, answering the
/// headers to add, or, where the caller `takes_performed`, may send it itself and answer the
/// response. `body` and `content_type` cross only from a server's `signedFetch` (the engine sends
/// nothing else); `body_hash` always binds the body that is signed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignRequest {
    pub method: String,
    pub uri: String,
    pub body_hash: Option<String>,
    pub body: Option<String>,
    pub content_type: Option<String>,
    /// Whether the caller can take [`SignReply::Performed`]; only `signedFetch` can.
    pub takes_performed: bool,
    pub response: RpcResultSender<Result<SignReply, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignReply {
    /// The signature's headers; the caller sends the request.
    Headers(Vec<(String, String)>),
    /// The engine sent the request to the scene's storage service: its answer.
    Performed(SceneStorageAnswer),
}

pub trait IpcEndpoint: Send {
    fn send(&mut self, raw_bytes: Vec<u8>);
}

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
    Data(#[serde(with = "binary_bytes")] Vec<u8>),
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
    /// the engine itself: console and agent commands, system ui, automatic testing. Only engine
    /// code sends it; a scene's calls are always wrapped as `Scene`, so the checks that apply to
    /// a scene's calls alone (such as `move_camera`'s containing scene) can skip it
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
        #[serde(with = "binary_bytes")]
        data: Vec<u8>,
        recipient: Option<Address>,
    },
    SubscribeMessageBus {
        sender: RpcEventSender,
    },
    SubscribeBinaryBus {
        sender: RpcStreamSender<PeerMessage>,
    },
    /// A `CommsApi` topic message, already framed (type byte first), for the scene's room.
    PublishSceneTopic {
        #[serde(with = "binary_bytes")]
        data: Vec<u8>,
    },
    /// Topic messages addressed to the scene; the payload follows the type byte.
    SubscribeSceneTopics {
        sender: RpcStreamSender<PeerMessage>,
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
    SceneStorage(SceneStorageRequest),
}

/// A scene's request to its world storage service (`~system/SceneStorage.request`). Only a server
/// holding the scene's storage delegation sends it, to the storage service it is configured with;
/// anywhere else the answer is `Unavailable`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneStorageRequest {
    pub method: String,
    /// percent-encoded, as sent
    pub path: String,
    /// without the leading `?`, percent-encoded, as sent
    pub query: Option<String>,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub response: RpcResultSender<SceneStorageAnswer>,
}

/// The storage service's answer, shaped like the protocol's `SceneStorageResponse`
/// (`kernel/apis/scene_storage.proto`): `status`, `body` and `content_type`, or only `error`, a
/// `SceneStorageError` number. Every field is always serialized (positional IPC encoding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneStorageAnswer {
    pub status: Option<u32>,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub error: Option<i32>,
}

/// The protocol's `SceneStorageError`, numbered as in `kernel/apis/scene_storage.proto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum SceneStorageError {
    Unavailable = 0,
    InvalidRequest = 1,
    RateLimited = 2,
    Network = 3,
}

impl SceneStorageAnswer {
    pub fn answered(status: u16, body: Vec<u8>, content_type: Option<String>) -> Self {
        Self {
            status: Some(status.into()),
            body: Some(body),
            content_type,
            error: None,
        }
    }

    pub fn refused(error: SceneStorageError) -> Self {
        Self {
            status: None,
            body: None,
            content_type: None,
            error: Some(error as i32),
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

/// The camera rotation that looks from `from` to `target`, both in the world. What a
/// `movePlayerTo` `cameraTarget` and a spawn point's `cameraTarget` turn the camera to.
pub fn camera_facing_toward(from: Vec3, target: Vec3) -> Quat {
    Transform::IDENTITY
        .looking_at(target - from, Vec3::Y)
        .rotation
}

/// The avatar rotation that faces `target` from `from`, both in the world, level with the ground.
/// What a `movePlayerTo` `avatarTarget` and a spawn point's `cameraTarget` turn the avatar to.
pub fn avatar_facing_toward(from: Vec3, target: Vec3) -> Quat {
    Transform::IDENTITY
        .looking_at((target - from) * Vec3::new(1.0, 0.0, 1.0), Vec3::Y)
        .rotation
}

/// Imposes a facing on the player where they were just placed, and holds the placement: what a
/// `movePlayerTo` teleport and a landing on a spawn point with a `cameraTarget` both do.
///
/// The avatar turns to `rotation` (its velocity turning with it), and the camera to
/// `camera_rotation` by a `MoveCamera` call from `origin` (a scene's is checked again where the
/// call is handled). The placement is then held against the scene-driven movement pipeline: any
/// `AvatarMovement` initiated up to `now` is ignored, giving the controller scene time to read the
/// new transform. Its velocity was for where the player was, and an imposed facing is held until
/// the scene echoes it back. Without this, the next movement tick re-applies the scene's stale
/// orientation and the avatar snaps back (e.g. a keeper placed facing the kicker).
#[allow(
    clippy::too_many_arguments,
    reason = "the player's state, the two turns and the clock, each from the caller's own system"
)]
pub fn impose_facing(
    commands: &mut Commands,
    movement_control: &mut EngineMovementControl,
    transform: &mut Transform,
    dynamics: Option<&mut AvatarDynamicState>,
    origin: RpcOrigin,
    rotation: Option<Quat>,
    camera_rotation: Option<Quat>,
    now: f64,
) {
    if let Some(rotation) = rotation {
        if let Some(dynamics) = dynamics {
            dynamics.velocity = rotation * transform.rotation.inverse() * dynamics.velocity;
        }
        transform.rotation = rotation;
    }
    movement_control.accept_movement_after = now;
    if let Some(facing) = camera_rotation {
        commands.send_event(RpcCallEvent {
            origin,
            call: RpcCall::MoveCamera { facing },
        });
    }
}

impl RpcCall {
    /// The move `movePlayerTo` asks for, from a scene's op and the console's `/move_player_to`
    /// alike: the player to `position`, turned to face `avatar_target` (`camera_target` when there
    /// is none), and the camera turned to the direction from `position` to `camera_target`. Points
    /// are Decentraland coordinates: relative to the scene's base parcel from a scene, in the world
    /// from the engine.
    pub fn move_player(
        position: [f32; 3],
        camera_target: Option<[f32; 3]>,
        avatar_target: Option<[f32; 3]>,
        duration: Option<f32>,
        response: Option<RpcResultSender<bool>>,
    ) -> Self {
        let bevy = |point| DclTranslation(point).to_bevy_translation();
        let to = bevy(position);
        RpcCall::MovePlayer {
            to,
            looking_at: avatar_target.or(camera_target).map(bevy),
            duration,
            camera_rotation: camera_target.map(|target| camera_facing_toward(to, bevy(target))),
            response,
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
    #[serde(with = "binary_bytes")]
    pub content: Vec<u8>,
    pub hash: String,
}

/// A message from a peer to a scene, as the binary bus and topic streams carry it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PeerMessage {
    /// The sender's address.
    pub sender: String,
    #[serde(with = "binary_bytes")]
    pub data: Vec<u8>,
}

impl PeerMessage {
    pub fn new(sender: impl Into<String>, data: Vec<u8>) -> Self {
        Self {
            sender: sender.into(),
            data,
        }
    }
}

/// A byte buffer as one binary value in the engine's msgpack IPC, and as a sequence of numbers in
/// a human-readable format. As a msgpack sequence each byte from 0x80 up would take two. Decoding
/// takes a binary value or a sequence of numbers.
pub mod binary_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(bytes: &Vec<u8>, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            bytes.serialize(serializer)
        } else {
            serializer.serialize_bytes(bytes)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        serde_bytes::ByteBuf::deserialize(deserializer).map(serde_bytes::ByteBuf::into_vec)
    }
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
