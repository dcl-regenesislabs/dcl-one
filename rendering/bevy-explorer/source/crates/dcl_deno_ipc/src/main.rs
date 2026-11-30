#![forbid(unsafe_code)]

mod deferred;

use anyhow::Result;
use bevy::{
    log::{
        debug, error, info,
        tracing_subscriber::{self, EnvFilter},
        warn,
    },
    platform::collections::HashMap,
};
use common::rpc::{rmp_encode, IpcMessage, RequestContext, SCENE_IPC_CONTEXT};
use dcl_deno_ipc::{
    write_frame, write_msg, EngineToScene, SandboxMode, SceneChannels, SceneToEngine,
    HOST_EXIT_SANDBOX, KILL_GRACE_PERIOD, MAX_SCENE_IPC_CHANNELS,
};
use dcl_types::{
    SceneId, SceneResponse, SceneResponseReceiver, SceneResponseSender, TaggedSceneResponseSender,
};
use deferred::{Call, Deferred, Ready};
use interprocess::local_socket::{
    tokio::{RecvHalf, Stream},
    traits::tokio::Stream as _,
    GenericFilePath, ToFsName,
};
use std::{
    env,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use system_bridge::SystemApi;
use tokio::io::{AsyncReadExt, AsyncWrite};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

thread_local! {
    // both IPC tasks run on the main thread's current-thread runtime
    static SCENE_CHANNELS: std::cell::RefCell<SceneChannels> = Default::default();
    static ACTIVE_SCENES: std::cell::RefCell<HashMap<u64, ActiveScene>> = Default::default();
}

struct ActiveScene {
    system: bool,
    live: Arc<AtomicBool>,
}

fn is_scene_active(scene: u64) -> bool {
    ACTIVE_SCENES.with_borrow(|scenes| {
        scenes
            .get(&scene)
            .is_some_and(|state| state.live.load(Ordering::Acquire))
    })
}

fn acknowledge_close(id: u64, wake_writer: &tokio::sync::Notify) {
    SCENE_IPC_CONTEXT.with_borrow_mut(|ctx| {
        ctx.as_mut().unwrap().registry.remove(&id);
    });
    SCENE_CHANNELS.with_borrow_mut(|channels| channels.close(id));
    wake_writer.notify_one();
}

#[cfg(test)]
mod host_tests;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or(EnvFilter::new("info")))
        .init();

    let mut args = env::args().skip(1);
    let name_str = args.next().expect("No socket name provided");
    if name_str == "--sandbox-self-test" {
        let mode = match args.next().as_deref() {
            None => SandboxMode::On,
            Some("--require") => SandboxMode::Require,
            Some(arg) => panic!("unknown argument {arg}"),
        };
        std::process::exit(sandbox_self_test(mode));
    }
    let mut sandbox = SandboxMode::Off;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--sandbox" => {
                let mode = args.next().map(|mode| mode.parse::<SandboxMode>());
                sandbox = mode.expect("--sandbox takes off, on or require")?;
            }
            _ => panic!("unknown argument {arg}"),
        }
    }

    let name = name_str.to_fs_name::<GenericFilePath>()?;

    info!("IPC scene host initializing");

    // spawn runtime
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // connect ipc stream
    let stream = rt.block_on(async move { Stream::connect(name).await.unwrap() });

    let (recv_half, mut send_half) = stream.split();

    // after the connect, which the sandbox would refuse, and before V8 starts its threads, which
    // must start under it. `require` is checked here, so that the engine gets the report.
    let required = sandbox;
    let applied = match required {
        SandboxMode::Require => SandboxMode::On,
        mode => mode,
    };
    let sandbox = match scene_host_sandbox::apply(applied) {
        Ok(status) => status,
        Err(e) => {
            error!("scene host sandbox not applied: {e:#}");
            std::process::exit(HOST_EXIT_SANDBOX);
        }
    };
    if !sandbox.satisfies(required) {
        error!(
            "scene host sandbox {sandbox:?} does not meet {}",
            required.as_str()
        );
        let report = SceneToEngine::HostReady { sandbox };
        let _ = rt.block_on(write_msg(&mut send_half, &report));
        std::process::exit(HOST_EXIT_SANDBOX);
    }

    // init engine
    dcl_deno::init_runtime();

    rt.block_on(write_msg(
        &mut send_half,
        &SceneToEngine::HostReady { sandbox },
    ))?;

    // init context
    let (close_sx, close_rx) = tokio::sync::mpsc::unbounded_channel();
    let (scene_sx, scene_rx) = tokio::sync::mpsc::channel(1000);
    let (hud_sx, hud_rx) = tokio::sync::mpsc::channel(1000);
    let (system_api_sx, system_api_rx) = tokio::sync::mpsc::unbounded_channel();
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender: close_sx,
        next_id: 1,
    }));

    let wake_writer = Arc::new(tokio::sync::Notify::new());
    let f_in = scene_ipc_in(
        recv_half,
        scene_sx,
        hud_sx,
        system_api_sx,
        wake_writer.clone(),
    );
    let f_out = scene_ipc_out(
        send_half,
        scene_rx,
        hud_rx,
        close_rx,
        system_api_rx,
        wake_writer,
    );

    info!("IPC scene host running");

    // Closing the engine pipe ends this host, even if a scene is still running.
    let out = rt.block_on(async move {
        tokio::select! {
            () = f_in => Ok(()),
            out = f_out => out,
        }
    });
    SCENE_IPC_CONTEXT.set(None);
    if let Err(e) = out {
        warn!("scene host stopped writing to the engine: {e}");
    }

    Ok(())
}

// Applies the sandbox to this process and tries what it must deny and allow. Prints the report as
// one JSON line; the exit code is 0 only when every check holds.
fn sandbox_self_test(mode: SandboxMode) -> i32 {
    let probe = scene_host_sandbox::Probe::prepare().expect("prepare the sandbox probe");
    match scene_host_sandbox::apply(mode) {
        Ok(status) => {
            let report = probe.run();
            let holds = report.all_hold();
            let output = serde_json::json!({ "status": status, "report": report, "holds": holds });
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

const DEFER_TIMEOUT: Duration = Duration::from_secs(2);
const DEFER_DRAIN_BATCH: usize = 16;

fn remove_endpoints(channels: impl Iterator<Item = u64>, overloaded: bool) {
    SCENE_IPC_CONTEXT.with_borrow_mut(|ctx| {
        let registry = &mut ctx.as_mut().unwrap().registry;
        for id in channels {
            if let Some(mut endpoint) = registry.remove(&id) {
                if overloaded {
                    endpoint.reject_overload();
                }
            }
        }
    });
}

fn caller_cancelled(call: &Call) -> bool {
    SCENE_IPC_CONTEXT.with_borrow(|ctx| {
        let registry = &ctx.as_ref().unwrap().registry;
        call.channels.clone().any(|id| {
            registry
                .get(&id)
                .is_none_or(|endpoint| endpoint.caller_cancelled())
        })
    })
}

fn encode_call(scene: u64, system: bool, message: SceneToEngine) -> std::io::Result<Call> {
    let last_channel = || SCENE_IPC_CONTEXT.with_borrow(|ctx| ctx.as_ref().unwrap().next_id);
    let before = last_channel();
    let frame = rmp_encode(&message).map_err(std::io::Error::other)?;
    Ok(Call {
        scene,
        system,
        frame: frame.into_boxed_slice(),
        channels: before + 1..last_channel() + 1,
        deadline: Instant::now() + DEFER_TIMEOUT,
    })
}

async fn publish_call(stream: &mut (impl AsyncWrite + Unpin), call: Call) -> std::io::Result<()> {
    let admitted = SCENE_CHANNELS.with_borrow_mut(|channels| {
        channels.open_with_priority(call.scene, call.system, call.channels.clone())
    });
    if !admitted {
        error!("refusing a scene RPC frame whose reply channels could not be charged");
        remove_endpoints(call.channels, true);
        return Ok(());
    }
    let acknowledgements: Vec<_> = SCENE_IPC_CONTEXT.with_borrow_mut(|ctx| {
        let registry = &mut ctx.as_mut().unwrap().registry;
        call.channels
            .filter_map(|id| {
                registry
                    .get_mut(&id)
                    .and_then(|endpoint| endpoint.take_admission())
            })
            .collect()
    });
    write_frame(stream, &call.frame).await?;
    for acknowledgement in acknowledgements {
        let _ = acknowledgement.send(Ok(()));
    }
    Ok(())
}

fn deferred_action(call: &Call) -> Option<Ready> {
    if !is_scene_active(call.scene) || caller_cancelled(call) {
        return Some(Ready::Cancel);
    }
    if call.channels.is_empty() {
        return Some(Ready::Send);
    }
    if Instant::now() >= call.deadline {
        return Some(Ready::Refuse);
    }
    let count = call.channels.end.saturating_sub(call.channels.start) as usize;
    SCENE_CHANNELS.with_borrow(|channels| {
        if channels.exceeds_scene_limit(call.scene, call.system, count) {
            Some(Ready::Refuse)
        } else {
            channels
                .fits_host(call.system, count)
                .then_some(Ready::Send)
        }
    })
}

async fn settle_call(
    stream: &mut (impl AsyncWrite + Unpin),
    call: Call,
    action: Ready,
) -> std::io::Result<()> {
    match action {
        Ready::Send => publish_call(stream, call).await?,
        Ready::Cancel => remove_endpoints(call.channels, false),
        Ready::Refuse => remove_endpoints(call.channels, true),
    }
    Ok(())
}

async fn submit_call(
    stream: &mut (impl AsyncWrite + Unpin),
    pending: &mut Deferred,
    scene_id: SceneId,
    system: bool,
    message: SceneToEngine,
) -> std::io::Result<()> {
    let scene = scene_id.0.to_bits();
    let call = encode_call(scene, system, message)?;
    if !is_scene_active(scene) || caller_cancelled(&call) {
        remove_endpoints(call.channels, false);
        return Ok(());
    }

    let count = call.channels.end.saturating_sub(call.channels.start) as usize;
    let (exceeds_scene, fits_host) = SCENE_CHANNELS.with_borrow(|channels| {
        (
            channels.exceeds_scene_limit(scene, system, count),
            channels.fits_host(system, count),
        )
    });
    if exceeds_scene {
        let held = SCENE_CHANNELS.with_borrow_mut(|channels| channels.end(scene));
        ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.remove(&scene));
        remove_endpoints(call.channels, true);
        remove_endpoints(held.iter().copied(), false);
        for id in held {
            write_msg(stream, &SceneToEngine::IpcMessage(id, IpcMessage::Closed)).await?;
        }
        let error = SceneResponse::Error(format!(
            "scene ended: more than {MAX_SCENE_IPC_CHANNELS} open reply channels"
        ));
        write_msg(stream, &SceneToEngine::SceneResponse(scene_id, error)).await?;
        dcl_deno::terminate_scene(scene_id);
    } else if !pending.contains(scene)
        && (count == 0 || (fits_host && !pending.has_waiters(system)))
    {
        publish_call(stream, call).await?;
    } else {
        let mut waiting = call;
        let mut turns = DEFER_DRAIN_BATCH;
        while let Err(call) = pending.push(waiting) {
            if count != 0 {
                remove_endpoints(call.channels, true);
                break;
            }
            // A channel-free notification has no overload response. Make only enough
            // room in its own lane to preserve it in order, without touching any admitted call.
            // Use the same round-robin for eligible requests before refusing one.
            if turns > 0 {
                if let Some((ready, action)) = pending.next(deferred_action) {
                    settle_call(stream, ready, action).await?;
                    turns -= 1;
                    waiting = call;
                    continue;
                }
            }
            let fallback = pending.next(|older| {
                (older.scene == scene).then(|| match deferred_action(older) {
                    Some(Ready::Cancel) => Ready::Cancel,
                    Some(Ready::Send) if older.channels.is_empty() => Ready::Send,
                    _ => Ready::Refuse,
                })
            });
            if let Some((older, action)) = fallback {
                settle_call(stream, older, action).await?;
            } else {
                if is_scene_active(scene) {
                    publish_call(stream, call).await?;
                }
                break;
            }
            waiting = call;
        }
    }
    Ok(())
}

async fn scene_ipc_out(
    mut stream: impl AsyncWrite + Unpin,
    mut scene_rx: SceneResponseReceiver,
    mut hud_rx: SceneResponseReceiver,
    mut close_rx: tokio::sync::mpsc::UnboundedReceiver<u64>,
    mut system_api_rx: tokio::sync::mpsc::UnboundedReceiver<(SceneId, SystemApi)>,
    wake_writer: Arc<tokio::sync::Notify>,
) -> std::io::Result<()> {
    let mut pending = Deferred::default();
    let mut expiry = tokio::time::interval(Duration::from_millis(25));
    expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let mut made_progress = false;
        // Bounded batch so normal traffic and close notices progress during bursts.
        for _ in 0..DEFER_DRAIN_BATCH {
            let Some((call, action)) = pending.next(deferred_action) else {
                break;
            };
            made_progress = true;
            settle_call(&mut stream, call, action).await?;
        }

        let response = tokio::select! {
            close_id = close_rx.recv() => {
                let Some(close_id) = close_id else { return Ok(()); };
                let published = SCENE_CHANNELS.with_borrow(|channels| channels.is_published(close_id));
                let was_open = SCENE_IPC_CONTEXT.with_borrow_mut(|ctx| {
                    ctx.as_mut().unwrap().registry.remove(&close_id).is_some()
                });
                if published && was_open {
                    write_msg(&mut stream, &SceneToEngine::IpcMessage(close_id, IpcMessage::Closed)).await?;
                } else if let Some(cancelled) = pending.cancel_channel(close_id) {
                    remove_endpoints(cancelled.channels, false);
                }
                continue;
            }
            system_api = system_api_rx.recv() => {
                let Some((scene_id, system_api)) = system_api else { return Ok(()); };
                submit_call(&mut stream, &mut pending, scene_id, true, SceneToEngine::SystemApi(system_api)).await?;
                continue;
            }
            response = hud_rx.recv() => response,
            () = wake_writer.notified() => continue,
            _ = expiry.tick(), if pending.has_waiters(true) || pending.has_waiters(false) => continue,
            response = scene_rx.recv() => response,
            () = tokio::task::yield_now(), if made_progress => continue,
        };

        let Some((scene_id, response)) = response else {
            return Ok(());
        };
        let scene = scene_id.0.to_bits();
        let system = ACTIVE_SCENES
            .with_borrow(|scenes| scenes.get(&scene).is_some_and(|state| state.system));
        if SCENE_CHANNELS.with_borrow(|channels| channels.is_ended(scene)) {
            continue;
        }

        let mut response = response;
        match &mut response {
            SceneResponse::Error(_) => {
                ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.remove(&scene));
                write_msg(
                    &mut stream,
                    &SceneToEngine::SceneResponse(scene_id, response),
                )
                .await?;
            }
            SceneResponse::ImmediateRpcCall(_) | SceneResponse::CompareSnapshot(_) => {
                submit_call(
                    &mut stream,
                    &mut pending,
                    scene_id,
                    system,
                    SceneToEngine::SceneResponse(scene_id, response),
                )
                .await?;
            }
            SceneResponse::Ok(_, _, _, _, rpc_calls) => {
                // A scene call has at most one reply channel. Keep the normal tick frame
                // intact when its calls all fit and cannot overtake any deferred calls.
                let max_channels = rpc_calls.len();
                let fits = SCENE_CHANNELS.with_borrow(|channels| {
                    !channels.exceeds_scene_limit(scene, system, max_channels)
                        && channels.fits_host(system, max_channels)
                });
                if fits
                    && !pending.contains(scene)
                    && !pending.has_waiters(system)
                    && is_scene_active(scene)
                {
                    let frame = encode_call(
                        scene,
                        system,
                        SceneToEngine::SceneResponse(scene_id, response),
                    )?;
                    publish_call(&mut stream, frame).await?;
                    continue;
                }
                let calls = std::mem::take(rpc_calls);
                write_msg(
                    &mut stream,
                    &SceneToEngine::SceneResponse(scene_id, response),
                )
                .await?;
                for call in calls {
                    submit_call(
                        &mut stream,
                        &mut pending,
                        scene_id,
                        system,
                        SceneToEngine::SceneResponse(
                            scene_id,
                            SceneResponse::ImmediateRpcCall(call),
                        ),
                    )
                    .await?;
                }
            }
            _ => {
                write_msg(
                    &mut stream,
                    &SceneToEngine::SceneResponse(scene_id, response),
                )
                .await?
            }
        }
    }
}

async fn scene_ipc_in(
    mut stream: RecvHalf,
    scene_sx: TaggedSceneResponseSender,
    hud_sx: TaggedSceneResponseSender,
    system_api_sx: tokio::sync::mpsc::UnboundedSender<(SceneId, SystemApi)>,
    wake_writer: Arc<tokio::sync::Notify>,
) {
    let mut renderer_senders = HashMap::new();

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
            EngineToScene::NewScene(id, new_scene_info) => {
                let live = Arc::new(AtomicBool::new(true));
                ACTIVE_SCENES.with_borrow_mut(|scenes| {
                    scenes.retain(|_, state| state.live.load(Ordering::Acquire));
                    scenes.insert(
                        id,
                        ActiveScene {
                            system: new_scene_info.is_super,
                            live: live.clone(),
                        },
                    );
                });
                let scene_id = SceneId(bevy::ecs::entity::Entity::from_bits(id));
                let system_api = new_scene_info.is_super.then(|| {
                    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
                    let output = system_api_sx.clone();
                    tokio::spawn(async move {
                        while let Some(api) = receiver.recv().await {
                            if output.send((scene_id, api)).is_err() {
                                break;
                            }
                        }
                    });
                    sender
                });
                let responses = if new_scene_info.is_super {
                    &hud_sx
                } else {
                    &scene_sx
                };
                let global_sx = global_senders
                    .entry(new_scene_info.presence_context)
                    .or_insert_with(|| tokio::sync::broadcast::channel(1000).0);
                let response_sx = dcl_deno::spawn_scene(
                    new_scene_info.initial_crdt_store,
                    new_scene_info.scene_context,
                    common::structs::SceneJsFile(Arc::new(new_scene_info.scene_js)),
                    new_scene_info.crdt_component_interfaces,
                    SceneResponseSender::for_native_ipc(scene_id, responses.clone(), live),
                    global_sx.subscribe(),
                    new_scene_info.storage_root,
                    new_scene_info.inspect,
                    system_api,
                    new_scene_info.scene_origin,
                );

                renderer_senders.insert(id, response_sx);
            }
            EngineToScene::KillScene(id) => {
                ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.remove(&id));
                wake_writer.notify_one();
                renderer_senders.remove(&id);
                // dropping the sender lets a healthy scene finish its current tick and
                // exit cleanly; force-terminate only if the thread is still around after
                // a grace period (wedged in js, or stuck awaiting something external)
                tokio::spawn(async move {
                    tokio::time::sleep(KILL_GRACE_PERIOD).await;
                    dcl_deno::terminate_scene(dcl_types::SceneId(
                        bevy::ecs::entity::Entity::from_bits(id),
                    ));
                });
            }
            EngineToScene::SceneUpdate(id, renderer_response) => {
                let Some(sender) = renderer_senders.get(&id) else {
                    warn!("no sender with id {id}");
                    continue;
                };

                let _ = sender.send(renderer_response);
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
                    IpcMessage::Closed => acknowledge_close(id, &wake_writer),
                }
            }
        }
    }
}
