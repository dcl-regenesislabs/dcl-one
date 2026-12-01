#![forbid(unsafe_code)]

mod deferred;

use anyhow::{Context, Result};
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
    write_frame, write_msg, EngineToScene, SceneChannels, SceneToEngine, KILL_GRACE_PERIOD,
    MAX_FRAME_BYTES,
};
use dcl_types::{
    RendererResponse, SceneId, SceneRegistration, SceneResponse, SceneResponseReceiver,
    SceneResponseSender, TaggedSceneResponseSender,
};
use deferred::{Call, Deferred, Ready};
use interprocess::local_socket::{
    tokio::{RecvHalf, Stream},
    traits::tokio::Stream as _,
    GenericFilePath, ToFsName,
};
use std::{
    env,
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use system_bridge::SystemApi;
use tokio::{
    io::{AsyncReadExt, AsyncWrite},
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
};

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
    updates: Option<UnboundedSender<RendererResponse>>,
    thread: std::thread::JoinHandle<()>,
    failed: bool,
}

fn is_scene_active(scene: u64) -> bool {
    ACTIVE_SCENES.with_borrow(|scenes| {
        scenes
            .get(&scene)
            .is_some_and(|state| state.updates.is_some() && state.live.load(Ordering::Acquire))
    })
}

fn scene_failed(scene: u64) -> bool {
    ACTIVE_SCENES.with_borrow(|scenes| scenes.get(&scene).is_some_and(|state| state.failed))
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

struct RegistrationLanes<T> {
    ordinary: T,
    system: T,
}

struct RpcIngress {
    registrations: RegistrationLanes<mpsc::Receiver<SceneRegistration>>,
    system_api: UnboundedReceiver<(SceneId, SystemApi)>,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or(EnvFilter::new("info")))
        .init();

    info!("IPC scene host initializing");

    // spawn runtime
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // get the socket name from args
    let name_str = env::args().nth(1).expect("No socket name provided");
    let name = name_str.to_fs_name::<GenericFilePath>()?;

    // The engine counts this host as ready when its connection is accepted.
    dcl_deno::init_runtime();
    let stream = rt.block_on(Stream::connect(name))?;
    let (recv_half, send_half) = stream.split();

    // init context
    let (close_sx, close_rx) = tokio::sync::mpsc::unbounded_channel();
    let (scene_sx, scene_rx) = tokio::sync::mpsc::channel(1000);
    let (hud_sx, hud_rx) = tokio::sync::mpsc::channel(1000);
    let (registration_sx, registration_rx) = tokio::sync::mpsc::channel(1024);
    let (hud_registration_sx, hud_registration_rx) = tokio::sync::mpsc::channel(64);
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
        RegistrationLanes {
            ordinary: registration_sx,
            system: hud_registration_sx,
        },
        system_api_sx,
        wake_writer.clone(),
    );
    let f_out = scene_ipc_out(
        send_half,
        scene_rx,
        hud_rx,
        close_rx,
        RpcIngress {
            registrations: RegistrationLanes {
                ordinary: registration_rx,
                system: hud_registration_rx,
            },
            system_api: system_api_rx,
        },
        wake_writer,
        MAX_FRAME_BYTES,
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
    out.context("scene host stopped writing to the engine")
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

fn encode_call(
    scene: u64,
    system: bool,
    message: SceneToEngine,
) -> Result<Call, (Range<u64>, std::io::Error)> {
    let next_channel = || SCENE_IPC_CONTEXT.with_borrow(|ctx| ctx.as_ref().unwrap().next_id + 1);
    let first_channel = next_channel();
    let encoded = rmp_encode(&message);
    let channels = first_channel..next_channel();
    let frame = encoded.map_err(|error| (channels.clone(), std::io::Error::other(error)))?;
    Ok(Call {
        scene,
        system,
        frame: frame.into_boxed_slice(),
        channels,
        deadline: Instant::now() + DEFER_TIMEOUT,
    })
}

async fn fail_scene(
    stream: &mut (impl AsyncWrite + Unpin),
    id: SceneId,
    reason: String,
) -> std::io::Result<()> {
    let scene = id.0.to_bits();
    ACTIVE_SCENES.with_borrow_mut(|scenes| {
        if let Some(renderer) = scenes.get_mut(&scene) {
            renderer.failed = true;
            renderer.live.store(false, Ordering::Release);
            drop(renderer.updates.take());
        }
    });
    let published = SCENE_CHANNELS.with_borrow(|channels| channels.channels_for_scene(scene));
    remove_endpoints(published.iter().copied(), false);
    dcl_deno::terminate_scene(id);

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

async fn fail_scene_reply_limit(
    stream: &mut (impl AsyncWrite + Unpin),
    id: SceneId,
) -> std::io::Result<()> {
    let limit = SCENE_CHANNELS.with_borrow(|channels| channels.scene_limit());
    let reason = format!("scene ended: more than {limit} open reply channels");
    fail_scene(stream, id, reason).await
}

async fn prepare_scene_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    id: SceneId,
    system: bool,
    message: SceneToEngine,
    max_bytes: u64,
) -> std::io::Result<Option<Call>> {
    let scene = id.0.to_bits();
    if scene_failed(scene) {
        return Ok(None);
    }
    let call = match encode_call(scene, system, message) {
        Ok(call) => call,
        Err((channels, error)) => {
            remove_endpoints(channels, false);
            warn!("[{id:?}] could not encode scene response: {error}");
            fail_scene(
                stream,
                id,
                "scene ended: outbound IPC encoding failed".to_owned(),
            )
            .await?;
            return Ok(None);
        }
    };
    if call.frame.len() as u64 > max_bytes {
        drop(call.frame);
        remove_endpoints(call.channels, false);
        let reason = format!("scene ended: outbound IPC frame exceeds {max_bytes} bytes");
        fail_scene(stream, id, reason).await?;
        return Ok(None);
    }
    Ok(Some(call))
}

async fn write_scene_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    id: SceneId,
    message: SceneToEngine,
    max_bytes: u64,
) -> std::io::Result<()> {
    if let Some(call) = prepare_scene_frame(stream, id, false, message, max_bytes).await? {
        publish_call(stream, call).await?;
    }
    Ok(())
}

async fn publish_call(stream: &mut (impl AsyncWrite + Unpin), call: Call) -> std::io::Result<()> {
    let admitted = SCENE_CHANNELS.with_borrow_mut(|channels| {
        channels.open_with_priority(call.scene, call.system, call.channels.clone())
    });
    if !admitted {
        remove_endpoints(call.channels, true);
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "could not charge reply channels for a scene RPC frame",
        ));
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
    max_bytes: u64,
) -> std::io::Result<()> {
    let scene = scene_id.0.to_bits();
    let Some(call) = prepare_scene_frame(stream, scene_id, system, message, max_bytes).await?
    else {
        return Ok(());
    };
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
        remove_endpoints(call.channels, true);
        fail_scene_reply_limit(stream, scene_id).await?;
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
                (older.scene == scene).then(|| deferred_action(older).unwrap_or(Ready::Refuse))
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
    mut rpc: RpcIngress,
    wake_writer: Arc<tokio::sync::Notify>,
    max_bytes: u64,
) -> std::io::Result<()> {
    let mut pending = Deferred::default();
    let mut expiry = tokio::time::interval(Duration::from_millis(25));
    expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reap = tokio::time::interval(KILL_GRACE_PERIOD);
    reap.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
            system_api = rpc.system_api.recv() => {
                let Some((scene_id, system_api)) = system_api else { return Ok(()); };
                submit_call(&mut stream, &mut pending, scene_id, true, SceneToEngine::SystemApi(system_api), max_bytes).await?;
                continue;
            }
            _ = reap.tick() => {
                ACTIVE_SCENES.with_borrow_mut(|scenes| {
                    // A finished thread can still have responses in either queue.
                    scenes.retain(|_, state| {
                        !state.thread.is_finished() || !scene_rx.is_empty() || !hud_rx.is_empty()
                    });
                });
                continue;
            }
            registration = rpc.registrations.system.recv() => registration.map(SceneRegistration::into_response),
            registration = rpc.registrations.ordinary.recv() => registration.map(SceneRegistration::into_response),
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
        if scene_failed(scene) {
            continue;
        }

        let mut response = response;
        match &mut response {
            SceneResponse::Error(_) => {
                ACTIVE_SCENES.with_borrow(|scenes| {
                    if let Some(renderer) = scenes.get(&scene) {
                        renderer.live.store(false, Ordering::Release);
                    }
                });
                write_scene_frame(
                    &mut stream,
                    scene_id,
                    SceneToEngine::SceneResponse(scene_id, response),
                    max_bytes,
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
                    max_bytes,
                )
                .await?;
            }
            SceneResponse::Ok(_, _, _, _, rpc_calls) => {
                let active = is_scene_active(scene);
                if active {
                    let replies = rpc_calls.iter().filter(|call| call.carries_reply()).count();
                    let exceeds_scene = SCENE_CHANNELS.with_borrow(|channels| {
                        channels.exceeds_scene_limit(scene, system, replies)
                    });
                    if exceeds_scene {
                        fail_scene_reply_limit(&mut stream, scene_id).await?;
                        continue;
                    }
                } else {
                    rpc_calls.clear();
                }
                let earlier_waiting = pending.contains(scene) || pending.has_waiters(system);
                let mut available = if active && !earlier_waiting {
                    SCENE_CHANNELS.with_borrow(|channels| channels.available_replies(scene, system))
                } else {
                    0
                };

                // Keep notifications in the tick to avoid amplifying one tick into many
                // renderer messages. Retain the earliest reply-bearing calls that fit.
                let deferred: Vec<_> = rpc_calls
                    .extract_if(.., |call| {
                        if !call.carries_reply() {
                            return false;
                        }
                        if available == 0 {
                            return true;
                        }
                        available -= 1;
                        false
                    })
                    .collect();
                let Some(tick) = prepare_scene_frame(
                    &mut stream,
                    scene_id,
                    system,
                    SceneToEngine::SceneResponse(scene_id, response),
                    max_bytes,
                )
                .await?
                else {
                    continue;
                };
                publish_call(&mut stream, tick).await?;

                // Capacity can return while the tick is written. Keep the overflow queued
                // for round-robin draining instead of sending it as an unbounded burst.
                for call in deferred {
                    if !is_scene_active(scene) {
                        break;
                    }
                    let message = SceneToEngine::SceneResponse(
                        scene_id,
                        SceneResponse::ImmediateRpcCall(call),
                    );
                    let frame =
                        prepare_scene_frame(&mut stream, scene_id, system, message, max_bytes)
                            .await?;
                    let Some(call) = frame else {
                        break;
                    };
                    if caller_cancelled(&call) {
                        remove_endpoints(call.channels, false);
                    } else if let Err(call) = pending.push(call) {
                        remove_endpoints(call.channels, true);
                    }
                }
            }
            _ => {
                write_scene_frame(
                    &mut stream,
                    scene_id,
                    SceneToEngine::SceneResponse(scene_id, response),
                    max_bytes,
                )
                .await?;
            }
        }
    }
}

async fn scene_ipc_in(
    mut stream: RecvHalf,
    scene_sx: TaggedSceneResponseSender,
    hud_sx: TaggedSceneResponseSender,
    registrations: RegistrationLanes<mpsc::Sender<SceneRegistration>>,
    system_api_sx: tokio::sync::mpsc::UnboundedSender<(SceneId, SystemApi)>,
    wake_writer: Arc<tokio::sync::Notify>,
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
            EngineToScene::NewScene(id, new_scene_info) => {
                let live = Arc::new(AtomicBool::new(true));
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
                let (responses, registration_lane) = if new_scene_info.is_super {
                    (&hud_sx, &registrations.system)
                } else {
                    (&scene_sx, &registrations.ordinary)
                };
                let global_sx = global_senders
                    .entry(new_scene_info.presence_context)
                    .or_insert_with(|| tokio::sync::broadcast::channel(1000).0);
                let (response_sx, thread) = dcl_deno::spawn_scene(
                    new_scene_info.initial_crdt_store,
                    new_scene_info.scene_context,
                    common::structs::SceneJsFile(Arc::new(new_scene_info.scene_js)),
                    new_scene_info.crdt_component_interfaces,
                    SceneResponseSender::for_native_ipc(
                        scene_id,
                        responses.clone(),
                        registration_lane.clone(),
                        live.clone(),
                    ),
                    global_sx.subscribe(),
                    new_scene_info.storage_root,
                    new_scene_info.inspect,
                    system_api,
                    new_scene_info.scene_origin,
                );

                ACTIVE_SCENES.with_borrow_mut(|scenes| {
                    scenes.insert(
                        id,
                        ActiveScene {
                            system: new_scene_info.is_super,
                            live,
                            updates: Some(response_sx),
                            thread,
                            failed: false,
                        },
                    );
                });
            }
            EngineToScene::KillScene(id) => {
                ACTIVE_SCENES.with_borrow_mut(|scenes| {
                    if let Some(renderer) = scenes.get_mut(&id) {
                        drop(renderer.updates.take());
                    }
                });
                wake_writer.notify_one();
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
                ACTIVE_SCENES.with_borrow(|scenes| {
                    if let Some(updates) = scenes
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
                    IpcMessage::Closed => acknowledge_close(id, &wake_writer),
                }
            }
        }
    }
}
