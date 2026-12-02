use super::*;
use common::rpc::{RpcCall, RpcOverloaded, RpcResultSender, RpcStreamSender};
use dcl_types::MAX_SCENE_IPC_CHANNELS;

fn active_scene() -> (ActiveScene, std::sync::mpsc::Sender<()>) {
    let (release, stalled) = std::sync::mpsc::channel();
    let scene = ActiveScene {
        system: false,
        live: Arc::new(AtomicBool::new(true)),
        updates: Some(tokio::sync::mpsc::unbounded_channel().0),
        thread: std::thread::spawn(move || {
            let _ = stalled.recv();
        }),
        failed: false,
    };
    (scene, release)
}

fn set_test_registry() {
    let (close_sender, _) = tokio::sync::mpsc::unbounded_channel();
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender,
        next_id: 1,
    }));
    SCENE_CHANNELS.set(SceneChannels::default());
}

#[tokio::test]
async fn unexpected_channel_charge_failure_fails_the_writer() {
    set_test_registry();
    SCENE_CHANNELS.set(SceneChannels::with_host_limit(0, 0));
    let scene = SceneId::DUMMY;
    let (connected, connected_reply) = RpcResultSender::channel();
    let (nearby, nearby_reply) = RpcResultSender::channel();
    let mut calls = dcl_types::RpcCalls::default();
    calls
        .push(RpcCall::GetConnectedPlayers {
            response: connected,
        })
        .unwrap();
    calls
        .push(RpcCall::GetPlayersInScene { response: nearby })
        .unwrap();
    let call = encode_call(
        scene.0.to_bits(),
        false,
        SceneToEngine::SceneResponse(scene, tick(calls)),
    )
    .unwrap();
    let (mut writer, _reader) = tokio::io::duplex(128);

    let result = publish_call(&mut writer, call).await;
    assert_eq!(connected_reply.recv_checked().await, Err(RpcOverloaded));
    assert_eq!(nearby_reply.recv_checked().await, Err(RpcOverloaded));
    SCENE_IPC_CONTEXT.set(None);
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn a_subscription_is_acknowledged_only_after_its_frame_is_written() {
    set_test_registry();
    let scene = SceneId::DUMMY;
    let (sender, _stream) = RpcStreamSender::channel();
    let mut admission = sender.track_admission().unwrap();
    let call = encode_call(
        scene.0.to_bits(),
        false,
        SceneToEngine::SceneResponse(
            scene,
            SceneResponse::ImmediateRpcCall(RpcCall::SubscribePlayerConnected { sender }),
        ),
    )
    .unwrap();
    assert!(matches!(
        admission.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    let (mut writer, reader) = tokio::io::duplex(1);
    drop(reader);
    assert!(publish_call(&mut writer, call).await.is_err());
    assert!(admission.await.is_err());
    SCENE_IPC_CONTEXT.set(None);
}

#[tokio::test]
async fn subscription_receipt_follows_a_successful_frame_write() {
    set_test_registry();
    let scene = SceneId::DUMMY;
    let (sender, _stream) = RpcStreamSender::channel();
    let mut admission = sender.track_admission().unwrap();
    let call = encode_call(
        scene.0.to_bits(),
        false,
        SceneToEngine::SceneResponse(
            scene,
            SceneResponse::ImmediateRpcCall(RpcCall::SubscribePlayerConnected { sender }),
        ),
    )
    .unwrap();
    let expected = call.frame.clone();
    let (mut writer, mut reader) = tokio::io::duplex(1);

    let mut write = std::pin::pin!(publish_call(&mut writer, call));
    assert!(futures_util::poll!(write.as_mut()).is_pending());
    assert!(matches!(
        admission.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));

    let read = async {
        let length = reader.read_u64_le().await.unwrap() as usize;
        assert_eq!(length, expected.len());
        let mut frame = vec![0; length];
        reader.read_exact(&mut frame).await.unwrap();
        assert_eq!(frame.as_slice(), expected.as_ref());
    };
    let (written, ()) = tokio::join!(write, read);
    written.unwrap();
    assert_eq!(admission.await.unwrap(), Ok(()));
    SCENE_IPC_CONTEXT.set(None);
}

#[tokio::test]
async fn refused_system_operation_reports_overload_on_both_replies() {
    set_test_registry();
    let (user, user_reply) = RpcResultSender::channel();
    let (login, login_reply) = RpcResultSender::channel();
    let call = encode_call(
        SceneId::DUMMY.0.to_bits(),
        true,
        SceneToEngine::SystemApi(SystemApi::LoginNew(false, user, login)),
    )
    .unwrap();
    assert_eq!(call.channels.end - call.channels.start, 2);
    remove_endpoints(call.channels, true);
    assert_eq!(user_reply.recv_checked().await, Err(RpcOverloaded));
    assert_eq!(login_reply.recv_checked().await, Err(RpcOverloaded));
    SCENE_IPC_CONTEXT.set(None);
}

async fn read_message(reader: &mut (impl tokio::io::AsyncRead + Unpin)) -> SceneToEngine {
    let length = reader.read_u64_le().await.unwrap() as usize;
    let mut frame = vec![0; length];
    reader.read_exact(&mut frame).await.unwrap();
    rmp_serde::from_slice(&frame).unwrap()
}

fn tick(rpc_calls: dcl_types::RpcCalls) -> SceneResponse {
    SceneResponse::Ok(
        dcl_types::SceneCensus {
            born: Default::default(),
            died: Default::default(),
        },
        Default::default(),
        dcl_types::SceneElapsedTime(0.0),
        Vec::new(),
        rpc_calls,
    )
}

#[tokio::test]
async fn deferred_calls_leave_ticks_live_and_follow_engine_acknowledgement() {
    use common::rpc::{ResponseContext, ENGINE_IPC_CONTEXT};

    let (close_sender, close_rx) = tokio::sync::mpsc::unbounded_channel();
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender,
        next_id: 1,
    }));
    SCENE_CHANNELS.set(SceneChannels::with_host_limit(2, 1));
    let scene = |bits| SceneId(bevy::ecs::entity::Entity::from_raw(bits));
    let (first, waiting, independent) = (scene(1), scene(2), scene(3));
    assert!(
        SCENE_CHANNELS.with_borrow_mut(|channels| channels.open_with_priority(
            first.0.to_bits(),
            false,
            1..2
        ))
    );
    let _runtimes: Vec<_> = ACTIVE_SCENES.with_borrow_mut(|scenes| {
        [first, waiting, independent]
            .into_iter()
            .map(|id| {
                let (scene, release) = active_scene();
                scenes.insert(id.0.to_bits(), scene);
                release
            })
            .collect()
    });
    let (ipc_router, _from_engine) = tokio::sync::mpsc::unbounded_channel();
    ENGINE_IPC_CONTEXT.set(Some(ResponseContext {
        ipc_channel_registry: Default::default(),
        ipc_router,
        max_channels: Some(2),
        parent_token: None,
    }));
    let (writer, mut reader) = tokio::io::duplex(4096);
    let (scene_sx, scene_rx) = tokio::sync::mpsc::channel(8);
    let (_hud_sx, hud_rx) = tokio::sync::mpsc::channel(8);
    let (_api_sx, api_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_registration_sx, registration_rx) = tokio::sync::mpsc::channel(1);
    let (_hud_registration_sx, hud_registration_rx) = tokio::sync::mpsc::channel(1);
    let notify = Arc::new(tokio::sync::Notify::new());
    let output = scene_ipc_out(
        writer,
        scene_rx,
        hud_rx,
        close_rx,
        RpcIngress {
            registrations: RegistrationLanes {
                ordinary: registration_rx,
                system: hud_registration_rx,
            },
            system_api: api_rx,
        },
        notify.clone(),
        MAX_FRAME_BYTES,
    );

    let client = async move {
        let (sender, _reply) = RpcResultSender::channel();
        let mut calls = dcl_types::RpcCalls::default();
        calls
            .push(RpcCall::GetConnectedPlayers { response: sender })
            .unwrap();
        calls.push(RpcCall::TestPlan { plan: Vec::new() }).unwrap();
        calls.push(RpcCall::StopEmote).unwrap();
        scene_sx.send((waiting, tick(calls))).await.unwrap();
        scene_sx
            .send((independent, tick(Default::default())))
            .await
            .unwrap();
        let (renderer, mut delivered) = tokio::sync::mpsc::channel(2);
        for _ in 0..2 {
            let SceneToEngine::SceneResponse(id, response) = read_message(&mut reader).await else {
                panic!("expected a scene response");
            };
            renderer.try_send((id, response)).unwrap();
        }
        assert!(matches!(
            delivered.try_recv().unwrap(),
            (id, SceneResponse::Ok(_, _, _, _, calls))
                if id == waiting && matches!(calls.as_slice(), [RpcCall::TestPlan { .. }, RpcCall::StopEmote])
        ));
        assert!(matches!(
            delivered.try_recv().unwrap(),
            (id, SceneResponse::Ok(_, _, _, _, calls)) if id == independent && calls.is_empty()
        ));

        acknowledge_close(1, &notify);
        assert!(matches!(read_message(&mut reader).await,
            SceneToEngine::SceneResponse(id, SceneResponse::ImmediateRpcCall(RpcCall::GetConnectedPlayers { .. }))
            if id == waiting));

        let (expire, expired_reply) = RpcResultSender::channel();
        scene_sx
            .send((
                waiting,
                SceneResponse::ImmediateRpcCall(RpcCall::GetPlayersInScene { response: expire }),
            ))
            .await
            .unwrap();
        assert_eq!(expired_reply.recv_checked().await, Err(RpcOverloaded));

        let (cancel, canceled_reply) = RpcResultSender::channel();
        scene_sx
            .send((
                waiting,
                SceneResponse::ImmediateRpcCall(RpcCall::GetPlayersInScene { response: cancel }),
            ))
            .await
            .unwrap();
        scene_sx
            .send((independent, tick(Default::default())))
            .await
            .unwrap();
        assert!(matches!(read_message(&mut reader).await,
            SceneToEngine::SceneResponse(id, SceneResponse::Ok(..)) if id == independent));
        drop(canceled_reply);
        acknowledge_close(2, &notify);
        scene_sx
            .send((independent, tick(Default::default())))
            .await
            .unwrap();
        assert!(matches!(read_message(&mut reader).await,
            SceneToEngine::SceneResponse(id, SceneResponse::Ok(..)) if id == independent));
    };

    tokio::time::timeout(Duration::from_secs(10), async {
        let (outcome, ()) = tokio::join!(output, client);
        outcome.unwrap();
    })
    .await
    .unwrap();
    SCENE_IPC_CONTEXT.set(None);
    ENGINE_IPC_CONTEXT.set(None);
    ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.clear());
}

#[tokio::test]
async fn notification_pressure_serves_the_older_competing_scene_first() {
    use common::rpc::{ResponseContext, ENGINE_IPC_CONTEXT};
    let competing = SceneId(bevy::ecs::entity::Entity::from_raw(1));
    let notifying = SceneId(bevy::ecs::entity::Entity::from_raw(2));
    set_test_registry();
    SCENE_CHANNELS.set(SceneChannels::with_host_limit(2, 1));
    let _runtimes: Vec<_> = ACTIVE_SCENES.with_borrow_mut(|scenes| {
        [competing, notifying]
            .into_iter()
            .map(|id| {
                let (scene, release) = active_scene();
                scenes.insert(id.0.to_bits(), scene);
                release
            })
            .collect()
    });
    let mut pending = Deferred::default();
    let op = |scene, response| {
        SceneToEngine::SceneResponse(
            scene,
            SceneResponse::ImmediateRpcCall(RpcCall::GetPlayersInScene { response }),
        )
    };
    let (sender, _competing_reply) = RpcResultSender::channel();
    assert!(pending
        .push(encode_call(competing.0.to_bits(), false, op(competing, sender)).unwrap())
        .is_ok());
    let mut replies = Vec::new();
    for _ in 0..32 {
        let (sender, reply) = RpcResultSender::channel();
        replies.push(reply);
        assert!(pending
            .push(encode_call(notifying.0.to_bits(), false, op(notifying, sender)).unwrap())
            .is_ok());
    }
    let (ipc_router, _from_engine) = tokio::sync::mpsc::unbounded_channel();
    ENGINE_IPC_CONTEXT.set(Some(ResponseContext {
        ipc_channel_registry: Default::default(),
        ipc_router,
        max_channels: Some(2),
        parent_token: None,
    }));
    let (mut writer, mut reader) = tokio::io::duplex(1024);
    submit_call(
        &mut writer,
        &mut pending,
        notifying,
        false,
        SceneToEngine::SceneResponse(
            notifying,
            SceneResponse::ImmediateRpcCall(RpcCall::StopEmote),
        ),
        MAX_FRAME_BYTES,
    )
    .await
    .unwrap();
    let written = tokio::time::timeout(Duration::from_secs(3), read_message(&mut reader))
        .await
        .unwrap();
    assert!(matches!(written, SceneToEngine::SceneResponse(
        id, SceneResponse::ImmediateRpcCall(RpcCall::GetPlayersInScene {..})
    ) if id == competing));
    // The original ordinary quota is still charged until the engine closes the sender.
    assert!(!SCENE_CHANNELS.with_borrow(|channels| channels.fits_host(false, 1)));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), replies.remove(0).recv_checked())
            .await
            .unwrap(),
        Err(RpcOverloaded)
    );
    assert!(pending.contains(notifying.0.to_bits()));
    SCENE_IPC_CONTEXT.set(None);
    ENGINE_IPC_CONTEXT.set(None);
    ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.clear());
}

#[test]
fn system_scene_uses_the_host_cap_even_above_the_ordinary_per_scene_cap() {
    let scene_cap = MAX_SCENE_IPC_CHANNELS;
    let mut channels = SceneChannels::with_host_limit(scene_cap + 2, 1);
    assert!(channels.open_with_priority(1, false, 1..2));
    assert!(channels.open_with_priority(2, true, 2..(scene_cap + 3) as u64));
    let next = (scene_cap + 3) as u64;
    assert!(!channels.open_with_priority(2, true, next..next + 1));
    channels.close(2);
    assert!(channels.open_with_priority(2, true, next..next + 1));
}

#[tokio::test]
async fn a_refused_credits_grant_charges_one_slot_and_never_publishes() {
    use common::rpc::GrantCreditsRequest;

    set_test_registry();
    let scene = SceneId::DUMMY;
    let (response, reply) = RpcResultSender::channel();
    let call = encode_call(
        scene.0.to_bits(),
        false,
        SceneToEngine::SceneResponse(
            scene,
            SceneResponse::ImmediateRpcCall(RpcCall::GrantCredits(GrantCreditsRequest {
                program_id: "test-program".into(),
                recipient: "test-recipient".into(),
                outcome_id: "test-outcome".into(),
                response,
            })),
        ),
    )
    .unwrap();
    assert_eq!(call.channels.end - call.channels.start, 1);
    let id = call.channels.start;
    let (mut writer, mut reader) = tokio::io::duplex(1024);
    settle_call(&mut writer, call, Ready::Refuse).await.unwrap();
    assert_eq!(reply.recv_checked().await, Err(RpcOverloaded));
    assert!(!SCENE_CHANNELS.with_borrow(|channels| channels.is_published(id)));
    drop(writer);
    assert_eq!(reader.read(&mut [0]).await.unwrap(), 0);
    SCENE_IPC_CONTEXT.set(None);
}

#[tokio::test]
async fn outbound_size_limit_ends_only_the_scene() {
    set_test_registry();
    let (mut writer, mut reader) = tokio::io::duplex(8192);
    let first = SceneId(bevy::ecs::entity::Entity::from_raw(1));
    let second = SceneId(bevy::ecs::entity::Entity::from_raw(2));

    write_scene_frame(
        &mut writer,
        first,
        SceneToEngine::SceneResponse(first, SceneResponse::Error("scene log ".repeat(20))),
        128,
    )
    .await
    .unwrap();
    write_scene_frame(
        &mut writer,
        second,
        SceneToEngine::SceneResponse(second, SceneResponse::WaitingForInspector),
        128,
    )
    .await
    .unwrap();
    drop(writer);

    assert!(matches!(
        read_message(&mut reader).await,
        SceneToEngine::SceneResponse(id, SceneResponse::Error(reason))
            if id == first && reason.contains("outbound IPC frame")
    ));
    assert!(matches!(
        read_message(&mut reader).await,
        SceneToEngine::SceneResponse(id, SceneResponse::WaitingForInspector) if id == second
    ));
}

#[tokio::test]
async fn a_tick_over_the_scene_reply_limit_ends_only_its_source() {
    let (close_sender, close_rx) = tokio::sync::mpsc::unbounded_channel();
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender,
        next_id: 1,
    }));
    SCENE_CHANNELS.set(SceneChannels::with_limits(3, 2, 1));
    let first = SceneId(bevy::ecs::entity::Entity::from_raw(1));
    let neighbor = SceneId(bevy::ecs::entity::Entity::from_raw(2));
    assert!(
        SCENE_CHANNELS.with_borrow_mut(|channels| channels.open_with_priority(
            first.0.to_bits(),
            false,
            1..2
        ))
    );
    let _runtimes: Vec<_> = ACTIVE_SCENES.with_borrow_mut(|scenes| {
        [first, neighbor]
            .into_iter()
            .map(|id| {
                let (scene, release) = active_scene();
                scenes.insert(id.0.to_bits(), scene);
                release
            })
            .collect()
    });
    let (writer, mut reader) = tokio::io::duplex(1024);
    let (scene_sx, scene_rx) = tokio::sync::mpsc::channel(2);
    let (_hud_sx, hud_rx) = tokio::sync::mpsc::channel(1);
    let (_registration_sx, registration_rx) = tokio::sync::mpsc::channel(1);
    let (_hud_registration_sx, hud_registration_rx) = tokio::sync::mpsc::channel(1);
    let (_api_sx, api_rx) = tokio::sync::mpsc::unbounded_channel();
    let output = scene_ipc_out(
        writer,
        scene_rx,
        hud_rx,
        close_rx,
        RpcIngress {
            registrations: RegistrationLanes {
                ordinary: registration_rx,
                system: hud_registration_rx,
            },
            system_api: api_rx,
        },
        Arc::new(tokio::sync::Notify::new()),
        MAX_FRAME_BYTES,
    );
    let client = async move {
        let (response, _reply) = RpcResultSender::channel();
        let mut calls = dcl_types::RpcCalls::default();
        calls
            .push(RpcCall::GetConnectedPlayers { response })
            .unwrap();
        scene_sx.send((first, tick(calls))).await.unwrap();
        scene_sx
            .send((neighbor, tick(Default::default())))
            .await
            .unwrap();

        assert!(matches!(
            read_message(&mut reader).await,
            SceneToEngine::IpcMessage(1, IpcMessage::Closed)
        ));
        assert!(matches!(
            read_message(&mut reader).await,
            SceneToEngine::SceneResponse(id, SceneResponse::Error(reason))
                if id == first && reason.contains("open reply channels")
        ));
        assert!(matches!(
            read_message(&mut reader).await,
            SceneToEngine::SceneResponse(id, SceneResponse::Ok(..)) if id == neighbor
        ));
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        let (outcome, ()) = tokio::join!(output, client);
        outcome.unwrap();
    })
    .await
    .unwrap();
    SCENE_IPC_CONTEXT.set(None);
    ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.clear());
}

#[tokio::test]
async fn reply_limit_closes_published_endpoints_and_leaves_other_scenes_running() {
    set_test_registry();
    SCENE_CHANNELS.set(SceneChannels::with_limits(3, 2, 1));
    let first = SceneId(bevy::ecs::entity::Entity::from_raw(1));
    let second = SceneId(bevy::ecs::entity::Entity::from_raw(2));
    let (scene, _runtime) = active_scene();
    ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.insert(first.0.to_bits(), scene));
    let (mut writer, mut reader) = tokio::io::duplex(8192);
    let mut pending = Deferred::default();
    let (first_reply, _first_rx) = RpcResultSender::channel();
    let (second_reply, second_rx) = RpcResultSender::channel();
    for response in [first_reply, second_reply] {
        submit_call(
            &mut writer,
            &mut pending,
            first,
            false,
            SceneToEngine::SceneResponse(
                first,
                SceneResponse::ImmediateRpcCall(RpcCall::GetConnectedPlayers { response }),
            ),
            MAX_FRAME_BYTES,
        )
        .await
        .unwrap();
    }
    assert!(scene_failed(first.0.to_bits()));
    assert_eq!(second_rx.recv_checked().await, Err(RpcOverloaded));
    assert!(SCENE_IPC_CONTEXT.with_borrow(|ctx| ctx.as_ref().unwrap().registry.is_empty()));
    assert!(SCENE_CHANNELS.with_borrow(|channels| channels.is_published(2)));

    for id in [first, second] {
        write_scene_frame(
            &mut writer,
            id,
            SceneToEngine::SceneResponse(id, SceneResponse::WaitingForInspector),
            MAX_FRAME_BYTES,
        )
        .await
        .unwrap();
    }
    drop(writer);

    // Skip the first published RPC, whose decode requires the engine's reply registry.
    let length = reader.read_u64_le().await.unwrap() as usize;
    reader.read_exact(&mut vec![0; length]).await.unwrap();
    assert!(matches!(
        read_message(&mut reader).await,
        SceneToEngine::IpcMessage(2, IpcMessage::Closed)
    ));
    assert!(matches!(
        read_message(&mut reader).await,
        SceneToEngine::SceneResponse(id, SceneResponse::Error(reason))
            if id == first && reason.contains("open reply channels")
    ));
    assert!(matches!(
        read_message(&mut reader).await,
        SceneToEngine::SceneResponse(id, SceneResponse::WaitingForInspector) if id == second
    ));
    SCENE_IPC_CONTEXT.set(None);
    ACTIVE_SCENES.with_borrow_mut(|scenes| scenes.clear());
}
