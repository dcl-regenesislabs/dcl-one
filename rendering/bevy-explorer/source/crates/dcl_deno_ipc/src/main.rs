#![forbid(unsafe_code)]

use anyhow::{Context, Result};
use bevy::{
    log::{
        debug, error, info,
        tracing_subscriber::{self, fmt::writer::MakeWriterExt, EnvFilter},
        warn, Level,
    },
    platform::collections::HashMap,
};
use common::{
    rpc::{rmp_encode, IpcMessage, RequestContext, SCENE_IPC_CONTEXT},
    structs::{GlobalCrdtStateUpdate, SceneJsFile},
};
use dcl_deno_ipc::{
    write_frame, write_msg, EngineToScene, NewSceneInfo, SandboxMode, SceneToEngine, EXIT_CONFIG,
    KILL_GRACE_PERIOD, MAX_FRAME_BYTES,
};
use dcl_types::{
    RendererResponse, SceneId, SceneResponse, SceneResponseReceiver, SceneResponseSender,
    TaggedSceneResponseSender, MAX_SCENE_IPC_CHANNELS,
};
use interprocess::local_socket::{
    tokio::{RecvHalf, Stream},
    traits::tokio::Stream as _,
    GenericFilePath, ToFsName,
};
use std::{
    cell::RefCell,
    env,
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use system_bridge::SystemApi;
use tokio::{
    io::{AsyncReadExt, AsyncWrite},
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

// The pipe tasks share one current-thread runtime.
thread_local! {
    static REPLY_CHANNELS: RefCell<ReplyChannels> = Default::default();
    static RENDERERS: RefCell<HashMap<u64, SceneRenderer>> = Default::default();
}

struct SceneRenderer {
    updates: Option<UnboundedSender<RendererResponse>>,
    thread: std::thread::JoinHandle<()>,
    failed: Arc<AtomicBool>,
}

type SystemMessage = (SceneId, Arc<AtomicBool>, SystemApi);

#[derive(Clone, Copy)]
struct FrameLimits {
    bytes: u64,
    replies: usize,
}

const FRAME_LIMITS: FrameLimits = FrameLimits {
    bytes: MAX_FRAME_BYTES,
    replies: MAX_SCENE_IPC_CHANNELS,
};

#[derive(Default)]
struct ReplyChannels {
    owners: HashMap<u64, u64>,
    counts: HashMap<u64, usize>,
}

impl ReplyChannels {
    fn open(&mut self, scene: u64, ids: Range<u64>, limit: usize) -> bool {
        let added = (ids.end - ids.start) as usize;
        if added == 0 {
            return true;
        }
        let count = self.counts.get(&scene).copied().unwrap_or(0) + added;
        if count > limit {
            return false;
        }
        self.counts.insert(scene, count);
        self.owners.extend(ids.map(|id| (id, scene)));
        true
    }

    fn close(&mut self, id: u64) {
        if let Some(scene) = self.owners.remove(&id) {
            let count = self
                .counts
                .get_mut(&scene)
                .expect("a channel has a scene count");
            *count -= 1;
            if *count == 0 {
                self.counts.remove(&scene);
            }
        }
    }

    fn remove_scene(&mut self, scene: u64) -> Vec<u64> {
        self.counts.remove(&scene);
        let mut removed = Vec::new();
        self.owners.retain(|&id, &mut owner| {
            if owner == scene {
                removed.push(id);
                false
            } else {
                true
            }
        });
        removed
    }
}

fn parse_host_options(mut args: impl Iterator<Item = String>) -> Result<(SandboxMode, bool, bool)> {
    let mut asked_for_v8 = false;
    let mut sandbox = SandboxMode::Off;
    let mut saw_sandbox = false;
    let mut prewarm = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            dcl_deno_ipc::V8_ARGUMENT if !asked_for_v8 => asked_for_v8 = true,
            dcl_deno_ipc::PREWARM_ARGUMENT if !prewarm => prewarm = true,
            "--sandbox" if !saw_sandbox => {
                saw_sandbox = true;
                sandbox = args
                    .next()
                    .context("--sandbox takes off, on or require")?
                    .parse()?;
            }
            _ => anyhow::bail!("unknown argument {arg}"),
        }
    }

    anyhow::ensure!(
        !prewarm || (sandbox == SandboxMode::Require && !asked_for_v8),
        "capture prewarming requires a confined Wasmtime host"
    );
    Ok((sandbox, asked_for_v8, prewarm))
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let name_str = args.next().context("No socket name provided")?;
    if name_str == "--sandbox-self-test" {
        let mode = match args.next().as_deref() {
            None => SandboxMode::On,
            Some("--require") => SandboxMode::Require,
            Some(arg) => anyhow::bail!("unknown argument {arg}"),
        };
        if let Some(arg) = args.next() {
            anyhow::bail!("unknown argument {arg}");
        }
        std::process::exit(sandbox_self_test(mode));
    }
    let (sandbox, asked_for_v8, prewarm) = parse_host_options(args)?;

    let name = name_str.to_fs_name::<GenericFilePath>()?;

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or(EnvFilter::new("info")))
        .with_ansi(false)
        .without_time()
        .with_writer(
            std::io::stderr
                .with_max_level(Level::WARN)
                .or_else(std::io::stdout),
        )
        .init();

    info!("IPC scene host initializing");

    // spawn runtime
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    if sandbox != SandboxMode::Off {
        dcl_wasmtime::prepare_runtime_files();
    }

    // connect ipc stream
    let stream = rt.block_on(Stream::connect(name))?;

    let (recv_half, mut send_half) = stream.split();

    // Apply the policy after connecting and before the runtime can start additional threads.
    // Check required mode here so a refused host can still send its status.
    let required = sandbox;
    let applied = match required {
        SandboxMode::Require => SandboxMode::On,
        mode => mode,
    };
    let sandbox = match scene_host_sandbox::apply(applied) {
        Ok(status) => status,
        Err(e) => {
            error!("scene host sandbox not applied: {e:#}");
            std::process::exit(EXIT_CONFIG);
        }
    };
    if !sandbox.satisfies(required) {
        error!(
            "scene host sandbox {sandbox:?} does not meet {}",
            required.as_str()
        );
        let report = SceneToEngine::HostReady { sandbox };
        let _ = rt.block_on(write_msg(&mut send_half, &report));
        std::process::exit(EXIT_CONFIG);
    }

    let in_v8 = asked_for_v8 && cfg!(feature = "v8");
    if asked_for_v8 && !in_v8 {
        warn!("this scene host was built without V8 (`--features v8`): scenes run in the wasm container");
    }
    // Initialize V8 on the main thread before any isolate is made.
    #[cfg(feature = "v8")]
    if in_v8 {
        dcl_deno::init_runtime();
    }

    // Compilation can start threads. They must inherit the policy, and capture
    // must not start a scene's first-tick deadline until the interpreter is ready.
    if prewarm {
        anyhow::ensure!(
            dcl_wasmtime::prewarm_interpreter(),
            "could not prepare the scene interpreter"
        );
    }
    rt.block_on(write_msg(
        &mut send_half,
        &SceneToEngine::HostReady { sandbox },
    ))?;

    // init context
    let (close_sx, close_rx) = tokio::sync::mpsc::unbounded_channel();
    let (scene_sx, scene_rx) = tokio::sync::mpsc::channel(1000);
    let (system_api_sx, system_api_rx) = tokio::sync::mpsc::unbounded_channel();
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender: close_sx,
        next_id: 1,
    }));

    let inspector_allowed = required == SandboxMode::Off;
    let mut f_in = rt.spawn(scene_ipc_in(
        recv_half,
        scene_sx,
        system_api_sx,
        in_v8,
        inspector_allowed,
    ));
    let mut f_out = rt.spawn(scene_ipc_out(
        send_half,
        scene_rx,
        close_rx,
        system_api_rx,
        FRAME_LIMITS,
    ));

    info!("IPC scene host running");

    rt.block_on(async {
        tokio::select! {
            _ = &mut f_in => f_out.abort(),
            result = &mut f_out => {
                f_in.abort();
                if let Ok(Err(error)) = result {
                    error!("scene host stopped writing to the engine: {error}");
                }
            }
        }
    });

    Ok(())
}

// Applies the sandbox to this process and tries what it must deny and allow. Prints the report as
// one JSON line; the exit code is 0 only when every check holds.
fn sandbox_self_test(mode: SandboxMode) -> i32 {
    let prepared = scene_host_sandbox::Probe::prepare()
        .context("prepare the sandbox probe")
        .and_then(|probe| scene_host_sandbox::apply(mode).map(|status| (probe, status)));
    match prepared {
        Ok((probe, status)) => {
            let report = probe.run();
            let ubuntu_ca_bundle_readable =
                std::fs::File::open("/etc/ssl/certs/ca-certificates.crt").is_ok();
            let holds =
                report.all_hold() && (mode != SandboxMode::Require || ubuntu_ca_bundle_readable);
            let output = serde_json::json!({
                "status": status,
                "report": report,
                "ubuntuCaBundleReadable": ubuntu_ca_bundle_readable,
                "holds": holds,
            });
            println!("{output}");
            if holds {
                0
            } else {
                1
            }
        }
        Err(e) => {
            println!("{}", serde_json::json!({ "error": format!("{e:#}") }));
            1
        }
    }
}

fn unregister_reply(id: u64) -> bool {
    REPLY_CHANNELS.with_borrow_mut(|channels| channels.close(id));
    SCENE_IPC_CONTEXT.with_borrow_mut(|ctx| ctx.as_mut().unwrap().registry.remove(&id).is_some())
}

async fn fail_scene(
    stream: &mut (impl AsyncWrite + Unpin),
    id: SceneId,
    unpublished: Range<u64>,
    reason: String,
) -> std::io::Result<()> {
    let scene = id.0.to_bits();
    RENDERERS.with_borrow_mut(|renderers| {
        if let Some(renderer) = renderers.get_mut(&scene) {
            renderer.failed.store(true, Ordering::Relaxed);
            drop(renderer.updates.take());
        }
    });
    let published = REPLY_CHANNELS.with_borrow_mut(|channels| channels.remove_scene(scene));
    SCENE_IPC_CONTEXT.with_borrow_mut(|ctx| {
        let registry = &mut ctx.as_mut().unwrap().registry;
        for channel in unpublished.chain(published.iter().copied()) {
            registry.remove(&channel);
        }
    });
    terminate_scene(id);

    for channel in published {
        write_msg(
            stream,
            &SceneToEngine::IpcMessage(channel, IpcMessage::Closed),
        )
        .await?;
    }
    write_msg(
        stream,
        &SceneToEngine::SceneResponse(id, SceneResponse::Error(reason)),
    )
    .await
}

async fn write_scene_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    id: SceneId,
    message: SceneToEngine,
    limits: FrameLimits,
) -> std::io::Result<()> {
    let scene = id.0.to_bits();
    if RENDERERS.with_borrow(|renderers| {
        renderers
            .get(&scene)
            .is_some_and(|renderer| renderer.failed.load(Ordering::Relaxed))
    }) {
        return Ok(());
    }

    let next_channel = || SCENE_IPC_CONTEXT.with_borrow(|ctx| ctx.as_ref().unwrap().next_id + 1);
    let first_channel = next_channel();
    let encoded = rmp_encode(&message);
    let opened = first_channel..next_channel();
    let data = match encoded {
        Ok(data) => data,
        Err(error) => {
            warn!("[{id:?}] could not encode scene response: {error}");
            return fail_scene(
                stream,
                id,
                opened,
                "scene ended: outbound IPC encoding failed".to_owned(),
            )
            .await;
        }
    };
    let reason = if data.len() as u64 > limits.bytes {
        format!(
            "scene ended: outbound IPC frame exceeds {} bytes",
            limits.bytes
        )
    } else if REPLY_CHANNELS
        .with_borrow_mut(|channels| channels.open(scene, opened.clone(), limits.replies))
    {
        return write_frame(stream, &data).await;
    } else {
        format!(
            "scene ended: more than {} open reply channels",
            limits.replies
        )
    };
    drop(data);
    fail_scene(stream, id, opened, reason).await
}

async fn scene_ipc_out(
    mut stream: impl AsyncWrite + Unpin,
    mut scene_rx: SceneResponseReceiver,
    mut close_rx: UnboundedReceiver<u64>,
    mut system_api_rx: UnboundedReceiver<SystemMessage>,
    limits: FrameLimits,
) -> std::io::Result<()> {
    let mut reap = tokio::time::interval(KILL_GRACE_PERIOD);
    loop {
        tokio::select! {
            response = scene_rx.recv() => {
                let Some((id, response)) = response else { return Ok(()) };
                write_scene_frame(&mut stream, id, SceneToEngine::SceneResponse(id, response), limits).await?;
            }
            close_id = close_rx.recv() => {
                let Some(close_id) = close_id else { return Ok(()) };
                if unregister_reply(close_id) {
                    write_msg(&mut stream, &SceneToEngine::IpcMessage(close_id, IpcMessage::Closed)).await?;
                }
            }
            system_api = system_api_rx.recv() => {
                let Some((id, failed, api)) = system_api else { return Ok(()) };
                if !failed.load(Ordering::Relaxed) {
                    write_scene_frame(&mut stream, id, SceneToEngine::SystemApi(api), limits).await?;
                }
            }
            _ = reap.tick() => {
                RENDERERS.with_borrow_mut(|renderers| {
                    // A finished thread can still have a response in the queue.
                    renderers.retain(|_, renderer| {
                        !renderer.thread.is_finished() || !scene_rx.is_empty()
                    });
                });
            }
        }
    }
}

fn terminate_scene(id: SceneId) {
    // Each runtime ignores scenes it does not own.
    dcl_wasmtime::terminate_scene(id);
    #[cfg(feature = "v8")]
    dcl_deno::terminate_scene(id);
}

fn spawn_scene(
    #[cfg_attr(not(feature = "v8"), allow(unused_variables))] in_v8: bool,
    info: NewSceneInfo,
    renderer_sender: SceneResponseSender,
    global_update_receiver: tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    system_api: Option<UnboundedSender<SystemApi>>,
) -> std::io::Result<(
    UnboundedSender<RendererResponse>,
    std::thread::JoinHandle<()>,
)> {
    let scene_js = SceneJsFile(Arc::new(info.scene_js));

    #[cfg(feature = "v8")]
    if in_v8 && scene_js.wasm_module().is_none() {
        return dcl_deno::spawn_scene(
            info.initial_crdt_store,
            info.scene_context,
            scene_js,
            info.crdt_component_interfaces,
            renderer_sender,
            global_update_receiver,
            info.storage_root,
            info.inspect,
            system_api,
            info.scene_origin,
        );
    }

    if info.inspect {
        warn!("a scene is inspected only where scenes run in V8: build with `--features v8` and start with `--v8`");
    }
    dcl_wasmtime::spawn_scene(
        info.initial_crdt_store,
        info.scene_context,
        scene_js,
        info.crdt_component_interfaces,
        renderer_sender,
        global_update_receiver,
        info.storage_root,
        system_api,
        info.scene_origin,
    )
}

async fn scene_ipc_in(
    mut stream: RecvHalf,
    scene_sx: TaggedSceneResponseSender,
    system_api_sx: UnboundedSender<SystemMessage>,
    in_v8: bool,
    inspector_allowed: bool,
) {
    // one broadcast channel per presence context; scenes subscribe to their own
    let mut global_senders: HashMap<u64, tokio::sync::broadcast::Sender<_>> = HashMap::new();

    while let Ok(len) = stream.read_u64_le().await {
        let mut buffer = vec![0u8; len as usize];
        if let Err(e) = stream.read_exact(&mut buffer).await {
            warn!("scene_ipc_in exit on truncated message: {e}");
            break;
        }
        let msg: EngineToScene = match rmp_serde::from_slice(&buffer) {
            Ok(msg) => msg,
            Err(e) => {
                error!("scene_ipc_in exit on undecodable message: {e}");
                break;
            }
        };

        match msg {
            EngineToScene::NewScene(id, mut new_scene_info) => {
                if new_scene_info.inspect && !inspector_allowed {
                    warn!("the V8 inspector is disabled in a sandboxed scene host");
                    new_scene_info.inspect = false;
                }
                let scene = SceneId(bevy::ecs::entity::Entity::from_bits(id));
                let failed = Arc::new(AtomicBool::new(false));
                let system_api = new_scene_info.is_super.then(|| {
                    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
                    let output = system_api_sx.clone();
                    let failed = failed.clone();
                    tokio::spawn(async move {
                        while let Some(api) = receiver.recv().await {
                            if output.send((scene, failed.clone(), api)).is_err() {
                                break;
                            }
                        }
                    });
                    sender
                });
                let global_sx = global_senders
                    .entry(new_scene_info.presence_context)
                    .or_insert_with(|| tokio::sync::broadcast::channel(1000).0);
                let renderer_sender = SceneResponseSender::new(scene, scene_sx.clone());
                match spawn_scene(
                    in_v8,
                    *new_scene_info,
                    renderer_sender.clone(),
                    global_sx.subscribe(),
                    system_api,
                ) {
                    Ok((response_sx, thread)) => {
                        RENDERERS.with_borrow_mut(|renderers| {
                            renderers.insert(
                                id,
                                SceneRenderer {
                                    updates: Some(response_sx),
                                    thread,
                                    failed,
                                },
                            )
                        });
                    }
                    Err(e) => {
                        error!("no thread for scene {id}: {e}");
                        let _ = renderer_sender.try_send(SceneResponse::Error(format!(
                            "the scene's thread could not be started: {e}"
                        )));
                    }
                }
            }
            EngineToScene::KillScene(id) => {
                RENDERERS.with_borrow_mut(|renderers| {
                    if let Some(renderer) = renderers.get_mut(&id) {
                        drop(renderer.updates.take());
                    }
                });
                // dropping the sender lets a healthy scene finish its current tick and
                // exit cleanly; force-terminate only if the thread is still around after
                // a grace period (wedged in js, or stuck awaiting something external)
                tokio::spawn(async move {
                    tokio::time::sleep(KILL_GRACE_PERIOD).await;
                    terminate_scene(SceneId(bevy::ecs::entity::Entity::from_bits(id)));
                });
            }
            EngineToScene::SceneUpdate(id, renderer_response) => {
                RENDERERS.with_borrow(|renderers| {
                    if let Some(updates) = renderers
                        .get(&id)
                        .and_then(|renderer| renderer.updates.as_ref())
                    {
                        let _ = updates.send(renderer_response);
                    }
                });
            }
            EngineToScene::GlobalUpdate(presence_context, data) => {
                // send fails only with no live subscribers: every scene of the context
                // is gone, so drop the channel (the engine side stops sending too)
                if let Some(sender) = global_senders.get(&presence_context) {
                    if sender.send(data).is_err() {
                        global_senders.remove(&presence_context);
                    }
                }
            }
            EngineToScene::IpcMessage(id, ipc_message) => {
                debug!(
                    "ipc response {} -> {}",
                    id,
                    !matches!(ipc_message, IpcMessage::Closed)
                );
                match ipc_message {
                    IpcMessage::Data(data) => SCENE_IPC_CONTEXT.with_borrow_mut(|ctx| {
                        if let Some(endpoint) = ctx.as_mut().unwrap().registry.get_mut(&id) {
                            endpoint.send(data);
                        }
                    }),
                    IpcMessage::Closed => {
                        unregister_reply(id);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod host_tests;
