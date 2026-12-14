#![deny(unsafe_code)]

mod host_output;
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod inherited_fds;

use anyhow::{anyhow, bail, Context};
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
use interprocess::local_socket::{
    tokio::{Listener as SocketListener, Stream},
    traits::tokio::{Listener as _, Stream as _},
    GenericFilePath, ListenerOptions, ToFsName,
};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        RwLock,
    },
    time::Duration,
};
use system_bridge::SystemApi;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, Command},
};

pub use scene_host_sandbox::{Landlock, Mode as SandboxMode, Status as SandboxStatus};

/// EX_CONFIG for a startup configuration the process cannot serve, including required confinement.
pub const EXIT_CONFIG: i32 = 78;
const HOST_START_TIMEOUT: Duration = Duration::from_secs(30);
const HOST_READY_MAX_BYTES: u64 = 1024;
const SANDBOXED_HOST_ENV: &[&str] = &[
    "RUST_LOG",
    "RUST_BACKTRACE",
    "RUST_LIB_BACKTRACE",
    "NO_COLOR",
    "DCL_SCENE_LOG_MAX_LINES",
    "DCL_SCENE_LOG_MAX_LINE_BYTES",
    "TMPDIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "TZ",
    "LANG",
    "LC_ALL",
];
const OPTIONAL_SANDBOX_PROFILE_ENV: &[&str] = &["DCL_PROFILE_DIR", "XDG_DATA_HOME", "HOME"];

// A frame over this ends the scene host. It must stay above the largest frame a host builds:
// a CRDT snapshot carries a scene's whole store, which the scene runtime caps at 512 MiB.
pub const MAX_FRAME_BYTES: u64 = 1024 * 1024 * 1024;
/// Time for a stopped scene to finish its in-flight tick before forced termination.
pub const KILL_GRACE_PERIOD: Duration = Duration::from_secs(5);

// a frame's buffer starts at most this large and grows only as its bytes arrive
const FRAME_PREALLOCATION_BYTES: u64 = 1024 * 1024;
const STARTUP_STDERR_DRAIN: Duration = Duration::from_secs(1);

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
    HostReady { sandbox: SandboxStatus },
}

thread_local! {
    static RENDERER_SENDER: RefCell<Option<TaggedSceneResponseSender>> = const { RefCell::new(None) };
    static SYSTEM_API_SENDER: RefCell<Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>> = const { RefCell::new(None) };
}

pub struct NewSceneCommand {
    id: u64,
    info: NewSceneInfo,
    renderer_channel: tokio::sync::mpsc::UnboundedReceiver<RendererResponse>,
    global_channel: tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    response_channel: SceneResponseSender,
    system_api_sender: Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>,
}

#[allow(clippy::type_complexity)]
pub static NEW_SCENE_SENDER: Lazy<
    RwLock<Option<tokio::sync::mpsc::UnboundedSender<NewSceneCommand>>>,
> = Lazy::new(Default::default);

/// Opt-in for the orchestrated headless server ONLY: when set, a runtime whose IPC
/// loops end (the JS sidecar was lost) hard-exits the process so the supervisor can
/// restart the whole engine — otherwise a half-dead engine looks healthy forever and
/// the parent's engine-down recovery never fires. Left false for the desktop client
/// and for tests, which build a fresh runtime per app and must not kill the process.
pub static EXIT_ON_SIDECAR_LOSS: AtomicBool = AtomicBool::new(false);

/// Set before `init_runtime` on a scene server: the sidecar hands freed memory back to the
/// system at once, instead of after an allocator delay that a quiet scene thread never reaches,
/// so what a scene's load frees stops counting against the pod.
pub static RETURN_FREED_MEMORY: AtomicBool = AtomicBool::new(false);

/// Set before `init_runtime` to have the sidecar run every scene's javascript in V8 instead
/// of the wasm container. Only a sidecar built with the `v8` feature can: any other says so
/// and runs them in the container.
pub static SCENES_IN_V8: AtomicBool = AtomicBool::new(false);

/// What the sidecar is started with, after its socket's name, to run scenes in V8.
pub const V8_ARGUMENT: &str = "--v8";
/// Batch capture compiles the interpreter before the host signals readiness.
pub const PREWARM_ARGUMENT: &str = "--prewarm-interpreter";

// A fresh runtime is created for each test app. A 16-bit random suffix can
// collide with a previous runtime that is still shutting down in this process.
// The random starting point also separates endpoints after a PID is reused.
static NEXT_IPC_ID: Lazy<AtomicU64> = Lazy::new(|| AtomicU64::new(fastrand::u64(..)));

fn ipc_socket_name() -> String {
    let process_id = std::process::id();
    let id = NEXT_IPC_ID.fetch_add(1, Ordering::Relaxed);
    if cfg!(windows) {
        format!(r"\\.\pipe\dcl_ipc_{process_id:x}_{id:x}")
    } else {
        // Keep the basename short enough for macOS's Unix socket path limit.
        std::env::temp_dir()
            .join(format!("dcl_ipc_{process_id:x}_{id:x}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Debug)]
pub struct SandboxRefused;

impl std::fmt::Display for SandboxRefused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("scene host could not apply the requested sandbox")
    }
}

impl std::error::Error for SandboxRefused {}

/// The desktop sandbox environment override contains an invalid value.
#[derive(Debug)]
pub struct InvalidSandboxOverride;

impl std::fmt::Display for InvalidSandboxOverride {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DCL_SCENE_HOST_SANDBOX")
    }
}

/// Starts the desktop scene host. `DCL_SCENE_HOST_SANDBOX` selects its confinement mode.
pub fn init_runtime() -> anyhow::Result<()> {
    let sandbox = match std::env::var("DCL_SCENE_HOST_SANDBOX") {
        Err(std::env::VarError::NotPresent) => SandboxMode::Off,
        Ok(value) => value.parse().context(InvalidSandboxOverride)?,
        Err(error) => return Err(error).context(InvalidSandboxOverride),
    };
    init_runtime_with(sandbox).map(|_| ())
}

/// Starts the shared scene host and returns the sandbox status that it reported.
pub fn init_runtime_with(sandbox: SandboxMode) -> anyhow::Result<SandboxStatus> {
    init_host(sandbox, false)
}

/// Capture runs deployed scenes in a fresh, confined Wasmtime host per batch.
pub fn init_capture_runtime() -> anyhow::Result<SandboxStatus> {
    init_host(SandboxMode::Require, true)
}

fn init_host(sandbox: SandboxMode, prewarm: bool) -> anyhow::Result<SandboxStatus> {
    if sandbox == SandboxMode::Require && !cfg!(target_os = "linux") {
        return Err(anyhow!(SandboxRefused).context("required scene host confinement needs Linux"));
    }
    let (init_sx, init_rx) = tokio::sync::oneshot::channel();

    std::thread::Builder::new()
        .name("scene-host-ipc".to_owned())
        .spawn(move || run_runtime(init_sx, sandbox, prewarm))
        .context("start scene host IPC thread")?;

    init_rx.blocking_recv()?
}

fn run_runtime(
    init_sx: tokio::sync::oneshot::Sender<anyhow::Result<SandboxStatus>>,
    sandbox: SandboxMode,
    prewarm: bool,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("build scene host IPC runtime");
    let (rt, mut child, stream, status) = match rt.and_then(|rt| {
        let (child, stream, status) = rt.block_on(start_host(sandbox, prewarm))?;
        Ok((rt, child, stream, status))
    }) {
        Ok(started) => started,
        Err(e) => {
            error!("runtime initialization failed: {e:#}");
            let _ = init_sx.send(Err(e));
            return;
        }
    };

    let (ipc_inbound, ipc_outbound) = stream.split();
    let (new_scene_sx, new_scene_rx) = tokio::sync::mpsc::unbounded_channel();

    *NEW_SCENE_SENDER.write_ignore_poison() = Some(new_scene_sx);

    let _ = init_sx.send(Ok(status));
    rt.block_on(async {
        run_host_connection(ipc_inbound, ipc_outbound, new_scene_rx).await;
        let _ = child.kill().await;
    });

    // The orchestrated headless server exits on sidecar loss so the supervisor
    // can restart the engine. Desktop and tests can end the runtime quietly.
    if EXIT_ON_SIDECAR_LOSS.load(Ordering::SeqCst) {
        error!("dcl_deno_ipc runtime terminated (JS sidecar lost); exiting process");
        std::process::exit(1);
    }
}

async fn start_host(
    sandbox: SandboxMode,
    prewarm: bool,
) -> anyhow::Result<(Child, Stream, SandboxStatus)> {
    let name_str = ipc_socket_name();
    let name = name_str.clone().to_fs_name::<GenericFilePath>()?;
    let listener = ListenerOptions::new()
        .name(name)
        .create_tokio()
        .context("create scene host listener")?;

    let mut target = std::env::current_exe().context("find engine executable")?;
    target.pop();
    // Pop an extra folder when running tests.
    if target.file_name().and_then(|s| s.to_str()) == Some("deps") {
        target.pop();
    }
    let mut target = target.join("dcl_deno_ipc");
    if cfg!(windows) {
        target.set_extension("exe");
    }

    let mut command = Command::new(&target);
    command
        .arg(name_str)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if sandbox != SandboxMode::Off {
        command.args(["--sandbox", sandbox.as_str()]);
        if cfg!(target_os = "linux") {
            command
                .env_clear()
                .envs(std::env::vars_os().filter(|(name, _)| {
                    SANDBOXED_HOST_ENV
                        .iter()
                        .any(|allowed| name.as_os_str() == *allowed)
                        || (sandbox == SandboxMode::On
                            && OPTIONAL_SANDBOX_PROFILE_ENV
                                .iter()
                                .any(|allowed| name.as_os_str() == *allowed))
                }));
        }
    }
    if RETURN_FREED_MEMORY.load(Ordering::SeqCst) {
        command.env("MIMALLOC_PURGE_DELAY", "0");
    }
    if prewarm {
        command.arg(PREWARM_ARGUMENT);
    } else if SCENES_IN_V8.load(Ordering::SeqCst) {
        command.arg(V8_ARGUMENT);
    }
    #[cfg(target_os = "linux")]
    inherited_fds::restrict(&mut command);
    // A console-subsystem child launched by the GUI app has no console to
    // inherit, so Windows opens a visible one unless we suppress it.
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("failed to spawn deno binary at {target:?}"))?;
    let (stream, status) = connect_to_host(&listener, &mut child, sandbox).await?;
    Ok((child, stream, status))
}

async fn connect_to_host(
    listener: &SocketListener,
    child: &mut Child,
    sandbox: SandboxMode,
) -> anyhow::Result<(Stream, SandboxStatus)> {
    let pid = child.id().unwrap_or_default();
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(host_output::forward(
            stdout,
            pid,
            host_output::Stream::Stdout,
            None,
        ));
    }
    let stderr_excerpt = host_output::StartupExcerpt::default();
    let stderr = child.stderr.take().map(|stderr| {
        tokio::spawn(host_output::forward(
            stderr,
            pid,
            host_output::Stream::Stderr,
            Some(stderr_excerpt.clone()),
        ))
    });

    let ready = tokio::time::timeout(HOST_START_TIMEOUT, await_host(listener, child, sandbox))
        .await
        .context("scene host did not report readiness within 30 seconds")
        .and_then(|result| result);
    match ready {
        Ok(ready) => {
            stderr_excerpt.finish();
            Ok(ready)
        }
        Err(error) => {
            // Tokio's kill waits for the child's exit and reaps it. This is
            // also safe if child.wait already observed its exit.
            let error = match child.kill().await {
                Ok(()) => error,
                Err(cleanup) => error.context(format!("could not reap the scene host: {cleanup}")),
            };
            // The child can exit before the log task reads its last pipe data.
            if let Some(mut stderr) = stderr {
                if tokio::time::timeout(STARTUP_STDERR_DRAIN, &mut stderr)
                    .await
                    .is_err()
                {
                    stderr.abort();
                }
            }
            let excerpt = stderr_excerpt.finish();
            if excerpt.is_empty() {
                Err(error)
            } else {
                Err(error.context(format!("scene host stderr: {excerpt}")))
            }
        }
    }
}

async fn await_host(
    listener: &SocketListener,
    child: &mut Child,
    sandbox: SandboxMode,
) -> anyhow::Result<(Stream, SandboxStatus)> {
    let mut stream = loop {
        let stream = tokio::select! {
            status = child.wait() => return Err(host_start_exit(status?, "connecting")),
            stream = listener.accept() => stream.context("accept the scene host")?,
        };
        #[cfg(any(target_os = "linux", windows))]
        {
            use interprocess::local_socket::traits::StreamCommon;
            let peer = stream
                .peer_creds()
                .ok()
                .and_then(|credentials| credentials.pid())
                .map(|pid| pid as u32);
            if peer.is_none() || peer != child.id() {
                warn!("ignoring a connection from outside the launched scene host");
                continue;
            }
        }
        break stream;
    };
    let Some(status) = read_host_ready(&mut stream).await? else {
        return Err(host_start_exit(child.wait().await?, "reporting readiness"));
    };
    if !status.satisfies(sandbox) {
        return Err(anyhow!(SandboxRefused).context(format!("scene host reported {status:?}")));
    }
    Ok((stream, status))
}

fn host_start_exit(status: std::process::ExitStatus, phase: &str) -> anyhow::Error {
    if status.code() == Some(EXIT_CONFIG) {
        SandboxRefused.into()
    } else {
        anyhow!("scene host exited before {phase}: {status}")
    }
}

async fn read_host_ready(
    stream: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<Option<SandboxStatus>> {
    let Some(frame) = read_frame_with_limit(stream, HOST_READY_MAX_BYTES).await? else {
        return Ok(None);
    };
    match rmp_serde::from_slice::<SceneToEngine>(&frame)
        .context("decode the scene host readiness frame")?
    {
        SceneToEngine::HostReady { sandbox } => Ok(Some(sandbox)),
        _ => bail!("the first scene host frame was not a readiness report"),
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[tokio::test]
    async fn only_a_bounded_readiness_frame_is_accepted_first() {
        let (mut host, mut engine) = tokio::io::duplex(128);
        host.write_all(&(HOST_READY_MAX_BYTES + 1).to_le_bytes())
            .await
            .unwrap();
        let error = read_host_ready(&mut engine).await.unwrap_err();
        assert!(error.to_string().contains("over the 1024-byte limit"));

        let (mut host, mut engine) = tokio::io::duplex(128);
        write_msg(&mut host, &SceneToEngine::IpcMessage(1, IpcMessage::Closed))
            .await
            .unwrap();
        let error = read_host_ready(&mut engine).await.unwrap_err();
        assert!(error.to_string().contains("first scene host frame"));
    }

    #[tokio::test]
    async fn a_second_readiness_frame_ends_the_connection() {
        let (mut host, engine) = tokio::io::duplex(128);
        let sandbox = SandboxStatus {
            landlock: Landlock::FullyEnforced,
            seccomp: true,
            no_new_privs: true,
        };
        write_msg(&mut host, &SceneToEngine::HostReady { sandbox })
            .await
            .unwrap();

        let error = renderer_ipc_in(engine).await.unwrap_err();
        assert!(error.to_string().contains("second readiness report"));
    }
}

// Serves one scene host until either direction ends. Runs on a current-thread runtime, since
// the IPC context and the scene senders are thread-locals.
async fn run_host_connection(
    inbound: impl AsyncRead + Unpin + Send + 'static,
    outbound: impl AsyncWrite + Unpin + Send + 'static,
    new_scene: tokio::sync::mpsc::UnboundedReceiver<NewSceneCommand>,
) {
    let (router_sx, router_rx) = tokio::sync::mpsc::unbounded_channel();
    let channels_open = CancellationToken::new();
    ENGINE_IPC_CONTEXT.set(Some(ResponseContext {
        ipc_channel_registry: Default::default(),
        ipc_router: router_sx,
        max_channels: None,
        parent_token: Some(channels_open.clone()),
    }));
    let _close_channels = channels_open.drop_guard();

    let mut f_out = tokio::spawn(renderer_ipc_out(outbound, new_scene, router_rx));
    let mut f_in = tokio::spawn(renderer_ipc_in(inbound));

    let ended = tokio::select! {
        ended = &mut f_out => {
            f_in.abort();
            let _ = f_in.await;
            ended
        }
        ended = &mut f_in => {
            // Release the scene registration receiver before we report shutdown.
            f_out.abort();
            let _ = f_out.await;
            ended
        }
    };
    match ended {
        Ok(Ok(())) => (),
        Ok(Err(e)) => error!("scene host connection ended: {e:#}"),
        Err(e) => error!("scene host connection task failed: {e}"),
    }
}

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

#[allow(clippy::type_complexity)]
pub async fn renderer_ipc_out(
    mut stream: impl AsyncWrite + Unpin,
    mut new_scene: tokio::sync::mpsc::UnboundedReceiver<NewSceneCommand>,
    mut ipc_router: tokio::sync::mpsc::UnboundedReceiver<(u64, IpcMessage)>,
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
                let Some(NewSceneCommand{id,info,mut renderer_channel, global_channel, response_channel, system_api_sender }) = new_scene else {
                    warn!("renderer_ipc_out exit on new scene closed");
                    return Ok(());
                };

                RENDERER_SENDER.set(Some(response_channel.channel().clone()));

                if let Some(system_api_sender) = system_api_sender {
                    SYSTEM_API_SENDER.set(Some(system_api_sender));
                }

                let presence_context = info.presence_context;
                if let Some(mut old_rx) = global_receivers.remove(&presence_context) {
                    loop {
                        match old_rx.try_recv() {
                            Ok(data) => {
                                write_msg(&mut stream, &EngineToScene::GlobalUpdate(presence_context, data)).await?;
                            }
                            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(count)) => {
                                error!("global crdt state lagged, dropping {count} messages");
                            }
                            Err(_) => break,
                        }
                    }
                }
                global_receivers.insert(presence_context, global_channel);

                // spawn connector
                let renderer_sender = renderer_sx.clone();
                tokio::spawn(async move {
                    while let Some(renderer_response) = renderer_channel.recv().await {
                        let _ = renderer_sender.send(EngineToScene::SceneUpdate(id, renderer_response));
                    }
                    let _ = renderer_sender.send(EngineToScene::KillScene(id));
                });

                write_msg(&mut stream, &EngineToScene::NewScene(id, Box::new(info))).await?;
            }
            renderer_update = renderer_rx.recv() => {
                let Some(engine_to_scene) = renderer_update else {
                    warn!("renderer_ipc_out exit on inbound closed");
                    return Ok(());
                };
                write_msg(&mut stream, &engine_to_scene).await?;
            }
            (presence_context, received) = next_global_update(&mut global_receivers) => {
                match received {
                    Ok(data) => {
                        write_msg(&mut stream, &EngineToScene::GlobalUpdate(presence_context, data)).await?;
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
                write_msg(&mut stream, &EngineToScene::IpcMessage(ipc.0, ipc.1)).await?;
            }
        }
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

// The next frame's body, or `None` once the host has closed the connection.
async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<Option<Vec<u8>>> {
    read_frame_with_limit(stream, MAX_FRAME_BYTES).await
}

async fn read_frame_with_limit(
    stream: &mut (impl AsyncRead + Unpin),
    max_bytes: u64,
) -> anyhow::Result<Option<Vec<u8>>> {
    let mut header = [0; 8];
    if stream.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    stream
        .read_exact(&mut header[1..])
        .await
        .map_err(|error| anyhow!("frame length cut short: {error}"))?;
    let len = u64::from_le_bytes(header);
    if len > max_bytes {
        bail!("frame of {len} bytes is over the {max_bytes}-byte limit");
    }
    let mut buffer = Vec::with_capacity(len.min(FRAME_PREALLOCATION_BYTES) as usize);
    stream.take(len).read_to_end(&mut buffer).await?;
    if buffer.len() as u64 != len {
        bail!("frame truncated at {} of {len} bytes", buffer.len());
    }
    Ok(Some(buffer))
}

pub async fn renderer_ipc_in(mut stream: impl AsyncRead + Unpin) -> anyhow::Result<()> {
    while let Some(buffer) = read_frame(&mut stream).await? {
        // The library depth bound accommodates scene JSON and the IPC envelope.
        let msg: SceneToEngine = rmp_serde::from_slice(&buffer)
            .map_err(|e| anyhow!("undecodable frame of {} bytes: {e}", buffer.len()))?;

        match msg {
            SceneToEngine::HostReady { .. } => bail!("scene host sent a second readiness report"),
            SceneToEngine::SceneResponse(id, scene_response) => RENDERER_SENDER.with(|sender| {
                let mut sender = sender.borrow_mut();
                let Some(sender) = sender.as_mut() else {
                    warn!("dropping scene response: no scene started");
                    return Ok(());
                };
                // HEADLESS-ONLY: EXIT_ON_SIDECAR_LOSS marks the orchestrated headless server,
                // where every scene shares one engine. There, ending this connection trips the
                // process exit above — killing the whole engine and every co-tenant scene. So
                // shed the response instead: a scene that outruns the bevy-side drain only
                // stalls itself. Desktop and tests (flag unset) end the connection.
                if EXIT_ON_SIDECAR_LOSS.load(Ordering::SeqCst) {
                    if let Err(e) = sender.try_send((id, scene_response)) {
                        warn!("dropping scene response: renderer channel unavailable ({e})");
                    }
                } else if let Err(e) = sender.try_send((id, scene_response)) {
                    bail!("renderer channel unavailable ({e})");
                }
                Ok(())
            })?,
            SceneToEngine::IpcMessage(id, ipc_message) => {
                let IpcMessage::Closed = ipc_message else {
                    warn!("ignoring unexpected ipc data message for channel {id}");
                    continue;
                };

                ENGINE_IPC_CONTEXT.with(|ctx| {
                    let mut ctx = ctx.borrow_mut();
                    let ctx = ctx.as_mut().unwrap();

                    if let Some(token) = ctx.ipc_channel_registry.remove(&id) {
                        token.cancel();
                    }
                })
            }
            SceneToEngine::SystemApi(system_command) => {
                SYSTEM_API_SENDER.with(|sender| {
                    let mut sender = sender.borrow_mut();
                    let sender = sender.as_mut().unwrap();

                    let _ = sender.send(system_command);
                });
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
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
    // The web relay uses this to wake on engine sends.
    _wake: dcl_types::SceneWake,
) -> anyhow::Result<(
    tokio::sync::mpsc::UnboundedSender<RendererResponse>,
    Option<tokio::sync::oneshot::Sender<()>>,
)> {
    let is_super = super_user.is_some();
    let id = scene_context.scene_id;

    let (main_sx, thread_rx) = tokio::sync::mpsc::unbounded_channel::<RendererResponse>();

    let ipc_out = NEW_SCENE_SENDER.read_ignore_poison();
    let Some(ipc_out) = ipc_out.as_ref() else {
        bail!("ipc runtime is not initialized");
    };

    ipc_out
        .send(NewSceneCommand {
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
        })
        .map_err(|_| anyhow!("ipc channel closed"))?;

    Ok((main_sx, None))
}

pub async fn write_msg<T: Serialize>(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &T,
) -> std::io::Result<()> {
    let bytes = rmp_encode(value).map_err(std::io::Error::other)?;
    write_frame(stream, &bytes).await
}

/// Writes a frame whose body is already encoded.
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
