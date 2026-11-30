use super::*;
use common::rpc::{RpcCall, RpcOverloaded, RpcResultSender, RpcStreamSender};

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
    assert!(SCENE_CHANNELS.with_borrow_mut(|channels| channels.open(first.0.to_bits(), 1..2)));
    ACTIVE_SCENES.with_borrow_mut(|scenes| {
        for id in [first, waiting, independent] {
            scenes.insert(
                id.0.to_bits(),
                ActiveScene {
                    system: false,
                    live: Arc::new(AtomicBool::new(true)),
                },
            );
        }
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
    let notify = Arc::new(tokio::sync::Notify::new());
    let output = scene_ipc_out(writer, scene_rx, hud_rx, close_rx, api_rx, notify.clone());

    let client = async move {
        let (sender, _reply) = RpcResultSender::channel();
        let mut calls = dcl_types::RpcCalls::default();
        calls
            .push(RpcCall::GetConnectedPlayers { response: sender })
            .unwrap();
        scene_sx.send((waiting, tick(calls))).await.unwrap();
        scene_sx
            .send((independent, tick(Default::default())))
            .await
            .unwrap();
        for expected in [waiting, independent] {
            assert!(matches!(read_message(&mut reader).await,
                SceneToEngine::SceneResponse(id, SceneResponse::Ok(_, _, _, _, calls))
                if id == expected && calls.is_empty()));
        }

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
