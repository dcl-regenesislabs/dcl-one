use anyhow::bail;
use bevy::log::{debug, error, warn};
use common::structs::SceneJsFile;
use common::sync::RwLockExt;
use common::{
    rpc::{rmp_encode, CancellationToken, IpcMessage, ResponseContext, ENGINE_IPC_CONTEXT},
    structs::GlobalCrdtStateUpdate,
};
use dcl_types::{
    interface::{crdt_context::CrdtContext, CrdtComponentInterfaces, CrdtStore},
    RendererResponse, SceneId, SceneResponse, SceneResponseSender, TaggedSceneResponseSender,
};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use system_bridge::SystemApi;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

mod pool;
pub use pool::{
    drain_host_exits, end_scene_host, first_host_sandbox, init_runtime_with, scene_host_pool,
    scene_hosts, HostExit, HostExitReason, HostOptions, HostState, Placement, PoolInfo,
    SandboxRefused, SceneHostInfo,
};
pub use scene_host_sandbox::{Landlock, Mode as SandboxMode, Status as SandboxStatus};

// A frame over this ends the scene host. It must stay above the largest frame a host builds:
// a CRDT snapshot carries a scene's whole store, which the scene runtime caps at 512 MiB.
const MAX_FRAME_BYTES: u64 = 1024 * 1024 * 1024;
// a frame's buffer starts at most this large and grows only as its bytes arrive
const FRAME_PREALLOCATION_BYTES: u64 = 1024 * 1024;
const HOST_FRAME_READ_TIMEOUT: Duration = Duration::from_secs(10);
// reply channels one scene host may hold open at once, across all its scenes
const MAX_HOST_IPC_CHANNELS: usize = 65536;
// Leave room for HUD requests when scenes share the host with the system scene.
const RESERVED_SYSTEM_IPC_CHANNELS: usize = 4096;
/// Reply channels one scene may hold open at once.
pub const MAX_SCENE_IPC_CHANNELS: usize = 4096;
/// The scene host's exit status when it cannot apply the sandbox it was asked for. EX_CONFIG, as
/// the headless launcher reads it: unavailable here, not worth a retry.
pub const HOST_EXIT_SANDBOX: i32 = 78;
// decoding recurses on the engine's stack, and scene RPC parameters are arbitrary JSON
const MAX_DECODE_DEPTH: usize = 32;
/// Bytes every scene host's frames may hold in the engine at once: a frame is charged twice its
/// length (its buffer, then what it decodes to) from before it is read until its message has been
/// handed on. Hosts wait for capacity without blocking smaller reservations that fit. The largest
/// frame measured is about 120 KiB. The budget leaves room for one frame at `MAX_FRAME_BYTES`, such as a
/// scene's whole CRDT snapshot, beside everything else.
pub const HOST_FRAME_BUDGET_BYTES: u64 = 3 * MAX_FRAME_BYTES;
// the budget is counted in KiB, so it fits a semaphore's permits
static HOST_FRAME_BUDGET: Lazy<FrameBudget> =
    Lazy::new(|| FrameBudget::new((HOST_FRAME_BUDGET_BYTES / 1024) as usize));

struct FrameBudget {
    permits: tokio::sync::Semaphore,
    released: tokio::sync::Notify,
}

impl FrameBudget {
    fn new(kib: usize) -> Self {
        Self {
            permits: tokio::sync::Semaphore::new(kib),
            released: tokio::sync::Notify::new(),
        }
    }

    async fn reserve(&self, kib: u32) -> FrameCharge<'_> {
        loop {
            // Register before checking so a concurrent release cannot leave this reader asleep.
            let released = self.released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            // A weighted FIFO semaphore wait can block fitting frames behind a large request.
            if let Ok(permit) = self.permits.try_acquire_many(kib) {
                return FrameCharge {
                    permit: Some(permit),
                    released: &self.released,
                };
            }
            released.await;
        }
    }
}

struct FrameCharge<'a> {
    permit: Option<tokio::sync::SemaphorePermit<'a>>,
    released: &'a tokio::sync::Notify,
}

impl Drop for FrameCharge<'_> {
    fn drop(&mut self) {
        drop(self.permit.take());
        self.released.notify_waiters();
    }
}

/// How long a killed scene gets to exit cleanly (finish its in-flight tick after its
/// renderer channel closes) before its isolate is forcibly terminated.
pub const KILL_GRACE_PERIOD: Duration = Duration::from_secs(5);
// how long after its kill a scene's responses are still accepted: its last tick may be in
// the pipe when the grace period ends
const KILLED_SCENE_RETENTION: Duration = KILL_GRACE_PERIOD.saturating_add(Duration::from_secs(5));

static REJECTED_HOST_MESSAGES: AtomicU64 = AtomicU64::new(0);

/// The scene host's count of the reply channels each scene holds open, so that one scene over
/// [`MAX_SCENE_IPC_CHANNELS`] ends alone instead of taking its host over the engine's limit.
pub struct SceneChannels {
    owners: std::collections::HashMap<u64, Option<u64>>,
    open: std::collections::HashMap<u64, usize>,
    ended: std::collections::HashSet<u64>,
    host_limit: usize,
    scene_share: usize,
}

impl Default for SceneChannels {
    fn default() -> Self {
        Self::with_host_limit(
            MAX_HOST_IPC_CHANNELS,
            MAX_HOST_IPC_CHANNELS - RESERVED_SYSTEM_IPC_CHANNELS,
        )
    }
}

impl SceneChannels {
    pub fn with_host_limit(host_limit: usize, scene_share: usize) -> Self {
        assert!(scene_share <= host_limit && host_limit <= MAX_HOST_IPC_CHANNELS);
        Self {
            owners: Default::default(),
            open: Default::default(),
            ended: Default::default(),
            host_limit,
            scene_share,
        }
    }

    pub fn exceeds_scene_limit(&self, scene: u64, system: bool, count: usize) -> bool {
        !system && self.open.get(&scene).copied().unwrap_or(0) + count > MAX_SCENE_IPC_CHANNELS
    }

    pub fn fits_host(&self, system: bool, count: usize) -> bool {
        let limit = if system {
            self.host_limit
        } else {
            self.scene_share
        };
        count == 0 || self.owners.len() + count <= limit
    }

    pub fn is_published(&self, id: u64) -> bool {
        self.owners.contains_key(&id)
    }

    /// Records the channels a response of `scene` opened. False, recording nothing, when that
    /// would take the scene or its host over the limit for scene responses.
    pub fn open(&mut self, scene: u64, ids: std::ops::Range<u64>) -> bool {
        self.open_with_priority(scene, false, ids)
    }

    pub fn open_with_priority(
        &mut self,
        scene: u64,
        system: bool,
        ids: std::ops::Range<u64>,
    ) -> bool {
        let open = self.open.get(&scene).copied().unwrap_or(0);
        let opened = ids.end.saturating_sub(ids.start) as usize;
        if opened == 0 {
            return true;
        }
        if self.exceeds_scene_limit(scene, system, opened) || !self.fits_host(system, opened) {
            return false;
        }
        self.open.insert(scene, open + opened);
        self.owners.extend(ids.map(|id| (id, Some(scene))));
        true
    }

    /// Records reply channels for a system API message within the host's total limit.
    #[cfg(test)]
    fn open_system(&mut self, ids: std::ops::Range<u64>) -> bool {
        let opened = ids.end.saturating_sub(ids.start) as usize;
        if !self.fits_host(true, opened) {
            return false;
        }
        self.owners.extend(ids.map(|id| (id, None)));
        true
    }

    /// Releases capacity after the engine acknowledges dropping its sender.
    pub fn close(&mut self, id: u64) {
        let Some(Some(scene)) = self.owners.remove(&id) else {
            return;
        };
        if let Some(open) = self.open.get_mut(&scene) {
            *open -= 1;
            if *open == 0 {
                self.open.remove(&scene);
            }
        }
    }

    /// Marks the scene ended and returns the channels the caller should ask the engine to close.
    pub fn end(&mut self, scene: u64) -> Vec<u64> {
        self.ended.insert(scene);
        self.owners
            .iter()
            .filter_map(|(&id, &owner)| (owner == Some(scene)).then_some(id))
            .collect()
    }

    pub fn is_ended(&self, scene: u64) -> bool {
        self.ended.contains(&scene)
    }
}

/// Messages dropped from scene hosts: a scene response for a scene the host was not given, a
/// `SystemApi` message from a host that runs no system scene, IPC data (the engine takes only
/// `Closed` from a host).
pub fn rejected_host_messages() -> u64 {
    REJECTED_HOST_MESSAGES.load(Ordering::Relaxed)
}

#[derive(Serialize, Deserialize)]
pub struct NewSceneInfo {
    pub initial_crdt_store: CrdtStore,
    pub scene_context: CrdtContext,
    /// id of the crdt context (player-presence view) this scene subscribes to — routes
    /// `GlobalUpdate` messages to exactly the scenes of that context in the sidecar
    pub presence_context: u64,
    pub scene_js: String,
    pub crdt_component_interfaces: CrdtComponentInterfaces,
    pub storage_root: String,
    pub inspect: bool,
    pub is_super: bool,
    pub scene_origin: bevy::prelude::Vec3,
}

#[derive(Serialize, Deserialize)]
pub enum EngineToScene {
    NewScene(u64, Box<NewSceneInfo>),
    SceneUpdate(u64, RendererResponse),
    KillScene(u64),
    GlobalUpdate(u64, GlobalCrdtStateUpdate),
    IpcMessage(u64, IpcMessage),
}

#[derive(Serialize, Deserialize)]
pub enum SceneToEngine {
    SceneResponse(SceneId, SceneResponse),
    SystemApi(SystemApi),
    IpcMessage(u64, IpcMessage),
    /// A host's first frame, and only that one: the sandbox it applied before reading any frame.
    HostReady {
        sandbox: SandboxStatus,
    },
}

// The scenes one scene host was given, and where their responses go.
#[derive(Default)]
struct HostScenes {
    scenes: std::collections::HashMap<u64, HostScene>,
    // set once the host is lost: it takes no more scenes
    closed: bool,
    // messages dropped from this host; see `reject_host_message`
    rejected: u64,
}

struct HostScene {
    responses: TaggedSceneResponseSender,
    // set for the scene the engine marked `is_super`
    system_api: Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>,
    killed_at: Option<Instant>,
}

impl HostScene {
    fn is_tracked(&self, now: Instant) -> bool {
        self.killed_at
            .is_none_or(|killed_at| now.duration_since(killed_at) < KILLED_SCENE_RETENTION)
    }
}

impl HostScenes {
    // false once the host is lost
    fn start(
        &mut self,
        id: u64,
        responses: TaggedSceneResponseSender,
        system_api: Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>,
        now: Instant,
    ) -> bool {
        if self.closed {
            return false;
        }
        self.scenes.retain(|_, scene| scene.is_tracked(now));
        self.scenes.insert(
            id,
            HostScene {
                responses,
                system_api,
                killed_at: None,
            },
        );
        true
    }

    fn kill(&mut self, id: u64, now: Instant) {
        self.scenes.retain(|_, scene| scene.is_tracked(now));
        if let Some(scene) = self.scenes.get_mut(&id) {
            scene.killed_at.get_or_insert(now);
        }
    }

    // the scenes not killed yet
    fn live(&self) -> impl Iterator<Item = (u64, &TaggedSceneResponseSender)> {
        self.scenes
            .iter()
            .filter(|(_, scene)| scene.killed_at.is_none())
            .map(|(id, scene)| (*id, &scene.responses))
    }

    // once every scene the host was given is killed, when the last one was
    fn retired_since(&self) -> Option<Instant> {
        let killed = self.scenes.values().map(|scene| scene.killed_at);
        killed.collect::<Option<Vec<_>>>()?.into_iter().max()
    }

    // Stops the host taking scenes and returns the ones it still runs.
    fn close(&mut self) -> Vec<(u64, TaggedSceneResponseSender)> {
        self.closed = true;
        self.live()
            .map(|(id, responses)| (id, responses.clone()))
            .collect()
    }

    fn responses(&self, id: u64, now: Instant) -> Option<&TaggedSceneResponseSender> {
        self.scenes
            .get(&id)
            .filter(|scene| scene.is_tracked(now))
            .map(|scene| &scene.responses)
    }

    fn accepts_rpc(&self, id: u64) -> bool {
        self.scenes
            .get(&id)
            .is_some_and(|scene| scene.killed_at.is_none())
    }

    // only while the system scene runs: unlike its responses, nothing it sent is still due
    fn system_api(&self) -> Option<&tokio::sync::mpsc::UnboundedSender<SystemApi>> {
        self.scenes
            .values()
            .filter(|scene| scene.killed_at.is_none())
            .find_map(|scene| scene.system_api.as_ref())
    }
}

// Counts a message dropped because its scene host has no standing to send it, for the process
// and for this connection. Warns once per connection, since the host chooses how many it sends.
fn reject_host_message(scenes: &mut HostScenes, message: std::fmt::Arguments) {
    REJECTED_HOST_MESSAGES.fetch_add(1, Ordering::Relaxed);
    scenes.rejected += 1;
    if scenes.rejected == 1 {
        warn!("dropping {message}; further drops from this scene host are only counted");
    }
}

pub struct NewSceneCommand {
    id: u64,
    info: NewSceneInfo,
    renderer_channel: tokio::sync::mpsc::UnboundedReceiver<RendererResponse>,
    global_channel: tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    response_channel: SceneResponseSender,
    system_api_sender: Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>,
}

impl NewSceneCommand {
    // Gives the scene to a host before it is queued there, so a host lost before it reads the
    // command still reports the scene. False once the host is lost.
    fn assign_to(&self, scenes: &Mutex<HostScenes>) -> bool {
        scenes.lock().unwrap().start(
            self.id,
            self.response_channel.channel().clone(),
            self.system_api_sender.clone(),
            Instant::now(),
        )
    }
}

/// Opt-in for the orchestrated headless server ONLY: when set, a runtime whose IPC
/// loops end (the JS sidecar was lost) hard-exits the process so the supervisor can
/// restart the whole engine — otherwise a half-dead engine looks healthy forever and
/// the parent's engine-down recovery never fires. Left false for the desktop client
/// and for tests, which build a fresh runtime per app and must not kill the process.
/// With [`Placement::PerScene`] a lost host ends only its scenes; the process exits only
/// after three host starts in a row fail.
pub static EXIT_ON_SIDECAR_LOSS: AtomicBool = AtomicBool::new(false);

// A fresh runtime is created for each test app, so names are counted within the process.
static NEXT_IPC_ID: AtomicU64 = AtomicU64::new(0);

// The counter keeps names unique; the random part keeps another process from guessing the next
// one, and separates endpoints after a pid is reused.
fn ipc_socket_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let process_id = std::process::id();
    let id = NEXT_IPC_ID.fetch_add(1, Ordering::Relaxed);
    let mut random = std::collections::hash_map::RandomState::new().build_hasher();
    random.write_u64(id);
    let random = random.finish();
    if cfg!(windows) {
        format!(r"\\.\pipe\dcl_ipc_{process_id:x}_{id:x}_{random:016x}")
    } else {
        // Keep the basename short enough for macOS's Unix socket path limit.
        std::env::temp_dir()
            .join(format!("dcl_ipc_{process_id:x}_{id:x}_{random:016x}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// Runs every scene in one scene host. `DCL_SCENE_HOST_SANDBOX` (`on` or `require`) sandboxes it, so
/// a test suite can run under the sandbox.
pub fn init_runtime() -> anyhow::Result<()> {
    let sandbox = match std::env::var("DCL_SCENE_HOST_SANDBOX") {
        Err(std::env::VarError::NotPresent) => SandboxMode::Off,
        mode => mode?.parse()?,
    };
    init_runtime_with(HostOptions {
        sandbox,
        ..Default::default()
    })
}

// Serves one scene host until either direction ends. Runs on a current-thread runtime, since
// the IPC context is thread-local.
async fn run_host_connection(
    inbound: impl AsyncRead + Unpin + Send + 'static,
    outbound: impl AsyncWrite + Unpin + Send + 'static,
    new_scene: tokio::sync::mpsc::UnboundedReceiver<NewSceneCommand>,
    scenes: Arc<Mutex<HostScenes>>,
) -> ConnectionEnd {
    let (router_sx, router_rx) = tokio::sync::mpsc::unbounded_channel();
    let channels_open = CancellationToken::new();
    ENGINE_IPC_CONTEXT.set(Some(ResponseContext {
        ipc_channel_registry: Default::default(),
        ipc_router: router_sx,
        max_channels: Some(MAX_HOST_IPC_CHANNELS),
        parent_token: Some(channels_open.clone()),
    }));
    let _close_channels = channels_open.drop_guard();

    let mut f_out = tokio::spawn(renderer_ipc_out(
        outbound,
        new_scene,
        router_rx,
        scenes.clone(),
    ));
    let mut f_in = tokio::spawn(renderer_ipc_in(inbound, scenes));

    let ended = tokio::select! {
        ended = &mut f_out => {
            f_in.abort();
            ended
        }
        ended = &mut f_in => {
            f_out.abort();
            ended
        }
    };
    match ended {
        Ok(Ok(())) => ConnectionEnd::Closed,
        Ok(Err(e)) => {
            warn!("scene host connection ended: {e:#}");
            if e.is::<Rejected>() {
                ConnectionEnd::Rejected
            } else {
                ConnectionEnd::Closed
            }
        }
        Err(e) => {
            error!("scene host connection task failed: {e}");
            ConnectionEnd::Closed
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionEnd {
    Closed,
    // the engine ended it over something the host sent
    Rejected,
}

#[derive(Debug)]
struct Rejected(String);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

async fn renderer_ipc_out(
    mut stream: impl AsyncWrite + Unpin,
    mut new_scene: tokio::sync::mpsc::UnboundedReceiver<NewSceneCommand>,
    mut ipc_router: tokio::sync::mpsc::UnboundedReceiver<(u64, IpcMessage)>,
    scenes: Arc<Mutex<HostScenes>>,
) -> anyhow::Result<()> {
    let (renderer_sx, mut renderer_rx) = tokio::sync::mpsc::unbounded_channel();

    // one receiver per live presence context, drained into the pipe as tagged
    // `GlobalUpdate`s so the sidecar can fan each stream to exactly the scenes of that
    // context. On every new scene the context's receiver is swapped for the incoming one
    // (created at the scene's snapshot time), replaying updates since the snapshot after
    // the `NewScene` message — the new scene misses nothing, and old scenes idempotently
    // re-apply a few duplicated crdt messages. The previous receiver's backlog is
    // flushed before the swap so old scenes stay continuous. A closed receiver (context
    // despawned) is dropped; a re-added scene room is a fresh context entity / fresh id.
    let mut global_receivers: std::collections::HashMap<
        u64,
        tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    > = Default::default();

    loop {
        tokio::select! {
            new_scene = new_scene.recv() => {
                let Some(NewSceneCommand{id,info,mut renderer_channel, global_channel, .. }) = new_scene else {
                    warn!("renderer_ipc_out exit on new scene closed");
                    return Ok(());
                };

                let presence_context = info.presence_context;
                if let Some(mut old_rx) = global_receivers.remove(&presence_context) {
                    loop {
                        match old_rx.try_recv() {
                            Ok(data) => {
                                write_to_host(&mut stream, &EngineToScene::GlobalUpdate(presence_context, data)).await?;
                            }
                            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(count)) => {
                                error!("global crdt state lagged, dropping {count} messages");
                            }
                            Err(_) => break,
                        }
                    }
                }
                global_receivers.insert(presence_context, global_channel);

                // spawn connector; the kill counts from when the engine drops the scene, not from
                // when the host has read everything queued for it
                let renderer_sender = renderer_sx.clone();
                let connector_scenes = scenes.clone();
                tokio::spawn(async move {
                    while let Some(renderer_response) = renderer_channel.recv().await {
                        let _ = renderer_sender.send(EngineToScene::SceneUpdate(id, renderer_response));
                    }
                    connector_scenes.lock().unwrap().kill(id, Instant::now());
                    let _ = renderer_sender.send(EngineToScene::KillScene(id));
                });

                write_to_host(&mut stream, &EngineToScene::NewScene(id, Box::new(info))).await?;
            }
            renderer_update = renderer_rx.recv() => {
                let Some(engine_to_scene) = renderer_update else {
                    warn!("renderer_ipc_out exit on inbound closed");
                    return Ok(());
                };
                write_to_host(&mut stream, &engine_to_scene).await?;
            }
            (presence_context, received) = next_global_update(&mut global_receivers) => {
                match received {
                    Ok(data) => {
                        write_to_host(&mut stream, &EngineToScene::GlobalUpdate(presence_context, data)).await?;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                        error!("global crdt state lagged, dropping {count} messages");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        global_receivers.remove(&presence_context);
                    }
                }
            }
            ipc = ipc_router.recv() => {
                let Some(ipc) = ipc else {
                    warn!("renderer_ipc_out exit on router closed");
                    return Ok(());
                };
                debug!("ipc {} -> {}", ipc.0, !matches!(ipc.1, IpcMessage::Closed));
                // the scene host doesn't echo our close back, so release the entry here
                if matches!(ipc.1, IpcMessage::Closed) {
                    ENGINE_IPC_CONTEXT.with_borrow_mut(|ctx| {
                        ctx.as_mut().unwrap().ipc_channel_registry.remove(&ipc.0)
                    });
                }
                write_to_host(&mut stream, &EngineToScene::IpcMessage(ipc.0, ipc.1)).await?;
            }
        }
    }
}

// A host that takes longer than this to read one frame is ended: the queues behind the writer
// grow with the engine's ticks.
const HOST_WRITE_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(10)
};

async fn write_to_host<T: Serialize>(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &T,
) -> anyhow::Result<()> {
    match tokio::time::timeout(HOST_WRITE_TIMEOUT, write_msg(stream, message)).await {
        Ok(written) => Ok(written?),
        Err(_) => Err(Rejected(format!(
            "the scene host read nothing for {HOST_WRITE_TIMEOUT:?}"
        ))
        .into()),
    }
}

// the next update from any live context's receiver; pends forever while none exist.
// `broadcast::Receiver::recv` is cancel-safe, so re-building the futures each select
// iteration loses nothing.
async fn next_global_update(
    receivers: &mut std::collections::HashMap<
        u64,
        tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    >,
) -> (
    u64,
    Result<GlobalCrdtStateUpdate, tokio::sync::broadcast::error::RecvError>,
) {
    if receivers.is_empty() {
        return std::future::pending().await;
    }
    let recvs = receivers
        .iter_mut()
        .map(|(context, rx)| {
            let context = *context;
            Box::pin(async move { (context, rx.recv().await) })
        })
        .collect::<Vec<_>>();
    futures_util::future::select_all(recvs).await.0
}

// The next frame's body and its charge on `budget`, or `None` once the host has closed the
// connection between frames.
async fn read_frame<'a>(
    stream: &mut (impl AsyncRead + Unpin),
    budget: &'a FrameBudget,
    read_timeout: Duration,
) -> anyhow::Result<Option<(Vec<u8>, FrameCharge<'a>)>> {
    let mut header = [0u8; 8];
    if stream.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    tokio::time::timeout(read_timeout, stream.read_exact(&mut header[1..]))
        .await
        .map_err(|_| Rejected("timed out reading a frame header".to_owned()))?
        .map_err(|e| anyhow::anyhow!("frame length cut short: {e}"))?;
    let len = u64::from_le_bytes(header);
    if len > MAX_FRAME_BYTES {
        return Err(Rejected(format!(
            "frame of {len} bytes is over the {MAX_FRAME_BYTES}-byte limit"
        ))
        .into());
    }
    let kib = (2 * len).div_ceil(1024).max(1) as u32;
    let charge = budget.reserve(kib).await;
    let mut buffer = Vec::with_capacity(len.min(FRAME_PREALLOCATION_BYTES) as usize);
    tokio::time::timeout(read_timeout, stream.take(len).read_to_end(&mut buffer))
        .await
        .map_err(|_| Rejected("timed out reading a frame body".to_owned()))??;
    if buffer.len() as u64 != len {
        bail!("frame truncated at {} of {len} bytes", buffer.len());
    }
    Ok(Some((buffer, charge)))
}

async fn renderer_ipc_in(
    mut stream: impl AsyncRead + Unpin,
    scenes: Arc<Mutex<HostScenes>>,
) -> anyhow::Result<()> {
    // `_charge` lasts until the frame's message has been handed on
    while let Some((buffer, _charge)) =
        read_frame(&mut stream, &HOST_FRAME_BUDGET, HOST_FRAME_READ_TIMEOUT).await?
    {
        let mut decoder = rmp_serde::Deserializer::from_read_ref(&buffer);
        decoder.set_max_depth(MAX_DECODE_DEPTH);
        let msg = SceneToEngine::deserialize(&mut decoder)
            .map_err(|e| Rejected(format!("undecodable frame of {} bytes: {e}", buffer.len())))?;

        match msg {
            SceneToEngine::SceneResponse(id, scene_response) => {
                let sender = {
                    let mut scenes = scenes.lock().unwrap();
                    let sender = scenes.responses(id.0.to_bits(), Instant::now()).cloned();
                    if sender.is_none() {
                        reject_host_message(
                            &mut scenes,
                            format_args!(
                                "a response for scene {id:?}, which this scene host does not run"
                            ),
                        );
                    }
                    sender.filter(|_| {
                        !matches!(
                            &scene_response,
                            SceneResponse::ImmediateRpcCall(_) | SceneResponse::CompareSnapshot(_)
                        ) || scenes.accepts_rpc(id.0.to_bits())
                    })
                };
                // Every host's responses share one bounded channel. Waiting for room stalls only
                // this host's reader (each host has its own thread), and waiting senders are
                // served in turn, so a host that floods it cannot crowd out another's.
                let Some(sender) = sender else { continue };
                if sender.send((id, scene_response)).await.is_err() {
                    bail!("renderer channel closed");
                }
            }
            SceneToEngine::IpcMessage(id, ipc_message) => {
                let IpcMessage::Closed = ipc_message else {
                    reject_host_message(
                        &mut scenes.lock().unwrap(),
                        format_args!("an ipc data message for channel {id}"),
                    );
                    continue;
                };

                // the entry stays until the engine drops its sender (`renderer_ipc_out`), so the
                // host's channel limit counts every sender the engine still holds
                ENGINE_IPC_CONTEXT.with(|ctx| {
                    let mut ctx = ctx.borrow_mut();
                    let ctx = ctx.as_mut().unwrap();

                    if let Some(token) = ctx.ipc_channel_registry.get(&id) {
                        token.cancel();
                    }
                })
            }
            SceneToEngine::HostReady { .. } => {
                return Err(Rejected("a second host-ready message".to_owned()).into());
            }
            SceneToEngine::SystemApi(system_command) => {
                let mut scenes = scenes.lock().unwrap();
                let forwarded = scenes.system_api().map(|sender| {
                    let _ = sender.send(system_command);
                });
                if forwarded.is_none() {
                    reject_host_message(
                        &mut scenes,
                        format_args!(
                            "a system api message from a scene host that runs no system scene"
                        ),
                    );
                }
            }
        }
    }
    Ok(())
}

pub fn spawn_scene(
    initial_crdt_store: CrdtStore,
    scene_context: CrdtContext,
    presence_context: u64,
    scene_js: SceneJsFile,
    crdt_component_interfaces: CrdtComponentInterfaces,
    renderer_sender: SceneResponseSender,
    global_update_receiver: tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    storage_root: String,
    inspect: bool,
    super_user: Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>,
    scene_origin: bevy::prelude::Vec3,
    // the web relay wakes on the engine's send; the native scene host needs no flag for it
    _wake: dcl_types::SceneWake,
) -> (
    tokio::sync::mpsc::UnboundedSender<RendererResponse>,
    Option<tokio::sync::oneshot::Sender<()>>,
) {
    let is_super = super_user.is_some();
    let id = scene_context.scene_id;

    let (main_sx, thread_rx) = tokio::sync::mpsc::unbounded_channel::<RendererResponse>();

    let pool = pool::POOL.read_ignore_poison();
    let Some(pool) = pool.as_ref() else {
        error!("scene {id:?} not started: ipc runtime is not initialized");
        return (main_sx, None);
    };

    if let Err(e) = pool.place(NewSceneCommand {
        id: id.0.to_bits(),
        info: NewSceneInfo {
            initial_crdt_store,
            scene_context,
            presence_context,
            scene_js: scene_js.0.to_string(),
            crdt_component_interfaces,
            storage_root,
            inspect,
            is_super,
            scene_origin,
        },
        renderer_channel: thread_rx,
        global_channel: global_update_receiver,
        response_channel: renderer_sender,
        system_api_sender: super_user,
    }) {
        error!("scene {id:?} not started: {e}");
    }

    (main_sx, None)
}

pub async fn write_msg<T: Serialize>(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &T,
) -> std::io::Result<()> {
    let bytes = rmp_encode(value).map_err(std::io::Error::other)?;
    write_frame(stream, &bytes).await
}

/// Writes a message [`rmp_encode`] already encoded.
pub async fn write_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> std::io::Result<()> {
    stream
        .write_all(&(bytes.len() as u64).to_le_bytes())
        .await?;
    stream.write_all(bytes).await
}

#[cfg(test)]
mod engine_ipc_tests;
#[cfg(test)]
mod pool_tests;

#[cfg(test)]
mod endpoint_tests {
    use super::ipc_socket_name;
    use std::collections::HashSet;

    #[test]
    fn concurrent_runtimes_have_distinct_endpoints() {
        let names = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..16)
                .map(|_| scope.spawn(|| (0..128).map(|_| ipc_socket_name()).collect::<Vec<_>>()))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap())
                .collect::<HashSet<_>>()
        });
        assert_eq!(names.len(), 16 * 128);
    }
}
