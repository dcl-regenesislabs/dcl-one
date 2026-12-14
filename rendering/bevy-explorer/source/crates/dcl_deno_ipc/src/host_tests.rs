use super::*;
use bevy::ecs::entity::Entity;
use common::rpc::{RpcCall, RpcResultSender};
use tokio::io::AsyncRead;

#[test]
fn capture_prewarm_requires_the_sandbox_and_the_wasm_runtime() {
    let parse = |args: &[&str]| parse_host_options(args.iter().map(|arg| arg.to_string()));
    let warm = dcl_deno_ipc::PREWARM_ARGUMENT;
    for args in [
        ["--sandbox", "require", warm],
        [warm, "--sandbox", "require"],
    ] {
        assert_eq!(parse(&args).unwrap(), (SandboxMode::Require, false, true));
    }
    assert_eq!(parse(&[]).unwrap(), (SandboxMode::Off, false, false));
    assert_eq!(
        parse(&["--v8", "--sandbox", "on"]).unwrap(),
        (SandboxMode::On, true, false)
    );
    for args in [
        &[warm][..],
        &["--sandbox", "off", warm],
        &["--sandbox", "on", warm],
        &["--sandbox", "require", warm, warm],
        &["--sandbox", "require", warm, "--v8"],
        &["--sandbox", "require", "--sandbox", "off"],
        &["--sandbox", "require", "--unknown"],
    ] {
        assert!(parse(args).is_err(), "{args:?}");
    }
}

async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
    let length = stream.read_u64_le().await.unwrap();
    let mut bytes = vec![0; usize::try_from(length).unwrap()];
    stream.read_exact(&mut bytes).await.unwrap();
    bytes
}

#[tokio::test]
async fn outbound_size_limit_ends_only_the_scene() {
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender: tokio::sync::mpsc::unbounded_channel().0,
        next_id: 1,
    }));
    let limits = FrameLimits {
        bytes: 128,
        ..FRAME_LIMITS
    };
    let (mut writer, mut reader) = tokio::io::duplex(8192);
    let first = SceneId(Entity::from_raw(1));
    let second = SceneId(Entity::from_raw(2));

    write_scene_frame(
        &mut writer,
        first,
        SceneToEngine::SceneResponse(first, SceneResponse::Error("scene log ".repeat(20))),
        limits,
    )
    .await
    .unwrap();
    write_scene_frame(
        &mut writer,
        second,
        SceneToEngine::SceneResponse(second, SceneResponse::WaitingForInspector),
        limits,
    )
    .await
    .unwrap();
    drop(writer);

    let mut read =
        async || rmp_serde::from_slice::<SceneToEngine>(&read_frame(&mut reader).await).unwrap();
    assert!(matches!(
        read().await,
        SceneToEngine::SceneResponse(id, SceneResponse::Error(reason))
            if id == first && reason.contains("outbound IPC frame")
    ));
    assert!(matches!(
        read().await,
        SceneToEngine::SceneResponse(id, SceneResponse::WaitingForInspector) if id == second
    ));
}

#[test]
fn closing_reply_channels_restores_only_their_owners_capacity() {
    let mut channels = ReplyChannels::default();
    let limit = MAX_SCENE_IPC_CHANNELS as u64;
    assert!(channels.open(1, 0..limit, MAX_SCENE_IPC_CHANNELS));
    assert!(channels.open(2, limit..limit + 1, MAX_SCENE_IPC_CHANNELS));
    assert!(!channels.open(1, limit + 1..limit + 2, MAX_SCENE_IPC_CHANNELS));
    channels.close(0);
    assert!(channels.open(1, limit + 1..limit + 2, MAX_SCENE_IPC_CHANNELS));
    assert_eq!(channels.remove_scene(1).len(), MAX_SCENE_IPC_CHANNELS);
    assert_eq!(channels.remove_scene(2), [limit]);
}

#[tokio::test]
async fn reply_limit_closes_published_endpoints_and_leaves_other_scenes_running() {
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender: tokio::sync::mpsc::unbounded_channel().0,
        next_id: 1,
    }));
    let limits = FrameLimits {
        replies: 1,
        ..FRAME_LIMITS
    };
    let (mut writer, mut reader) = tokio::io::duplex(8192);
    let first = SceneId(Entity::from_raw(1));
    let second = SceneId(Entity::from_raw(2));

    let (release, stalled) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _ = stalled.recv();
    });
    let failed = Arc::new(AtomicBool::new(false));
    RENDERERS.with_borrow_mut(|renderers| {
        // KillScene has already dropped the update sender, so the final tick is in flight.
        renderers.insert(
            first.0.to_bits(),
            SceneRenderer {
                updates: None,
                thread,
                failed: failed.clone(),
            },
        );
    });

    let (first_reply, _first_rx) = RpcResultSender::channel();
    let (second_reply, _second_rx) = RpcResultSender::channel();
    for response in [first_reply, second_reply] {
        write_scene_frame(
            &mut writer,
            first,
            SceneToEngine::SceneResponse(
                first,
                SceneResponse::ImmediateRpcCall(RpcCall::GetConnectedPlayers { response }),
            ),
            limits,
        )
        .await
        .unwrap();
    }
    assert!(failed.load(Ordering::Relaxed));
    assert!(SCENE_IPC_CONTEXT.with_borrow(|ctx| ctx.as_ref().unwrap().registry.is_empty()));

    for id in [first, second] {
        write_scene_frame(
            &mut writer,
            id,
            SceneToEngine::SceneResponse(id, SceneResponse::WaitingForInspector),
            limits,
        )
        .await
        .unwrap();
    }
    drop(writer);

    // Skip the first published RPC. Deserializing it needs the engine's reply registry.
    let _published = read_frame(&mut reader).await;
    let mut read =
        async || rmp_serde::from_slice::<SceneToEngine>(&read_frame(&mut reader).await).unwrap();
    assert!(matches!(
        read().await,
        SceneToEngine::IpcMessage(2, IpcMessage::Closed)
    ));
    assert!(matches!(
        read().await,
        SceneToEngine::SceneResponse(id, SceneResponse::Error(reason))
            if id == first && reason.contains("open reply channels")
    ));
    assert!(matches!(
        read().await,
        SceneToEngine::SceneResponse(id, SceneResponse::WaitingForInspector) if id == second
    ));
    drop(release);
}
