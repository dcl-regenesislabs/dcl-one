use super::*;
use bevy::prelude::{Entity, Vec3};
use common::rpc::{RequestContext, RpcCall, SCENE_IPC_CONTEXT};
use dcl_types::{
    scene_response_channel, RpcCalls, SceneCensus, SceneElapsedTime, SceneResourceCounters,
    SceneResponseReceiver,
};
use std::{collections::HashMap, time::Duration};
use tokio::{
    io::{DuplexStream, ReadHalf, WriteHalf},
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
};

// a broken expectation fails the test instead of hanging it
const TIMEOUT: Duration = Duration::from_secs(10);

/// Plays the scene host against `run_host_connection`, which runs on its own thread with its
/// own runtime, as `init_runtime` runs it.
struct Host {
    reader: ReadHalf<DuplexStream>,
    writer: WriteHalf<DuplexStream>,
    new_scene: Option<UnboundedSender<NewSceneCommand>>,
    responses_sx: TaggedSceneResponseSender,
    responses: SceneResponseReceiver,
    global: tokio::sync::broadcast::Sender<GlobalCrdtStateUpdate>,
    // dropping a scene's renderer channel kills the scene
    renderer_channels: HashMap<u64, UnboundedSender<RendererResponse>>,
    ended: tokio::sync::oneshot::Receiver<()>,
    next_entity: u32,
}

impl Host {
    fn connect() -> Self {
        let (engine_end, host_end) = tokio::io::duplex(64 * 1024);
        let (engine_in, engine_out) = tokio::io::split(engine_end);
        let (reader, writer) = tokio::io::split(host_end);
        let (new_scene_sx, new_scene_rx) = unbounded_channel();
        let (ended_sx, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(run_host_connection(engine_in, engine_out, new_scene_rx));
            let _ = ended_sx.send(());
        });
        // the context the host's reply channels are serialized in
        SCENE_IPC_CONTEXT.set(Some(RequestContext {
            registry: Default::default(),
            close_sender: unbounded_channel().0,
            next_id: 1,
        }));
        let (responses_sx, responses) = scene_response_channel();
        Self {
            reader,
            writer,
            new_scene: Some(new_scene_sx),
            responses_sx,
            responses,
            global: tokio::sync::broadcast::channel(16).0,
            renderer_channels: Default::default(),
            ended,
            next_entity: 0,
        }
    }

    /// Queues a scene as `spawn_scene` does and reads the `NewScene` the engine writes.
    async fn start_scene(
        &mut self,
        is_super: bool,
    ) -> (SceneId, Option<UnboundedReceiver<SystemApi>>) {
        self.next_entity += 1;
        let scene = SceneId(Entity::from_raw(self.next_entity));
        let (renderer_sx, renderer_rx) = unbounded_channel();
        let (system_api_sx, system_api_rx) = match is_super {
            true => {
                let (sx, rx) = unbounded_channel();
                (Some(sx), Some(rx))
            }
            false => (None, None),
        };
        let command = NewSceneCommand {
            id: scene.0.to_bits(),
            info: NewSceneInfo {
                initial_crdt_store: Default::default(),
                scene_context: CrdtContext::new(
                    scene,
                    "hash".to_owned(),
                    "title".to_owned(),
                    false,
                    false,
                    false,
                ),
                presence_context: 0,
                scene_js: String::new(),
                crdt_component_interfaces: Default::default(),
                storage_root: String::new(),
                inspect: false,
                is_super,
                scene_origin: Vec3::ZERO,
            },
            renderer_channel: renderer_rx,
            global_channel: self.global.subscribe(),
            response_channel: SceneResponseSender::new(scene, self.responses_sx.clone()),
            system_api_sender: system_api_sx,
        };
        let Ok(()) = self.new_scene.as_ref().unwrap().send(command) else {
            panic!("the engine stopped taking scenes");
        };
        let EngineToScene::NewScene(started, _) = self.read().await else {
            panic!("expected the engine to start the scene");
        };
        assert_eq!(started, scene.0.to_bits());
        self.renderer_channels
            .insert(scene.0.to_bits(), renderer_sx);
        (scene, system_api_rx)
    }

    /// Drops the scene's renderer channel and reads the `KillScene` the engine writes.
    async fn kill_scene(&mut self, scene: SceneId) {
        self.renderer_channels.remove(&scene.0.to_bits());
        let EngineToScene::KillScene(killed) = self.read().await else {
            panic!("expected the engine to kill the scene");
        };
        assert_eq!(killed, scene.0.to_bits());
    }

    async fn read(&mut self) -> EngineToScene {
        tokio::time::timeout(TIMEOUT, async {
            let len = self.reader.read_u64_le().await.unwrap();
            let mut buffer = vec![0; len as usize];
            self.reader.read_exact(&mut buffer).await.unwrap();
            rmp_serde::from_slice(&buffer).unwrap()
        })
        .await
        .expect("no frame from the engine")
    }

    async fn send(&mut self, message: &SceneToEngine) {
        write_msg(&mut self.writer, message).await.unwrap();
    }

    async fn send_raw(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).await.unwrap();
    }

    /// A response the engine can tell apart from others by `marker`.
    async fn respond(&mut self, scene: SceneId, marker: u64) {
        let counters = SceneResourceCounters {
            sample_seq: marker,
            ..Default::default()
        };
        self.send(&SceneToEngine::SceneResponse(
            scene,
            SceneResponse::Stats(counters),
        ))
        .await;
    }

    async fn delivered_response(&mut self) -> (SceneId, SceneResponse) {
        tokio::time::timeout(TIMEOUT, self.responses.recv())
            .await
            .expect("no response delivered")
            .expect("response channel closed")
    }

    /// The scene and marker of the next response the engine delivered.
    async fn delivered(&mut self) -> (SceneId, u64) {
        let (scene, response) = self.delivered_response().await;
        let SceneResponse::Stats(counters) = response else {
            panic!("unexpected response {response:?}");
        };
        (scene, counters.sample_seq)
    }

    async fn connection_ends(&mut self) -> bool {
        tokio::time::timeout(TIMEOUT, &mut self.ended).await.is_ok()
    }

    /// Whether the engine released its side: reading then finds the end of the stream.
    async fn engine_side_closed(&mut self) -> bool {
        matches!(
            tokio::time::timeout(TIMEOUT, self.reader.read_u8()).await,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof
        )
    }
}

#[tokio::test]
async fn startup_reports_a_host_that_exits_before_connecting() {
    let endpoint = ipc_socket_name();
    let name = endpoint.to_fs_name::<GenericFilePath>().unwrap();
    let listener = ListenerOptions::new().name(name).create_tokio().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "engine_ipc_tests::startup_stderr_fixture",
            "--nocapture",
            "--ignored",
        ])
        .env("DCL_TEST_EMIT_STARTUP_STDERR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let result = tokio::time::timeout(
        TIMEOUT,
        connect_to_host(&listener, &mut child, SandboxMode::Off),
    )
    .await
    .expect("startup did not detect the child exit");
    let Err(error) = result else {
        panic!("host fixture connected instead of exiting");
    };
    let message = format!("{error:#}");
    assert!(message.contains("exited before connecting"), "{message}");
    assert!(
        message.contains("scene host stderr: startup\u{fffd}failure"),
        "{message}"
    );
    assert!(child.id().is_none());
}

#[tokio::test]
async fn a_connected_host_sandbox_exit_keeps_its_code_and_startup_diagnostics() {
    let endpoint = ipc_socket_name();
    let name = endpoint.as_str().to_fs_name::<GenericFilePath>().unwrap();
    let listener = ListenerOptions::new().name(name).create_tokio().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "engine_ipc_tests::startup_sandbox_refusal_fixture",
            "--nocapture",
            "--ignored",
        ])
        .env("DCL_TEST_SANDBOX_REFUSAL_SOCKET", endpoint)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let result = tokio::time::timeout(
        TIMEOUT,
        connect_to_host(&listener, &mut child, SandboxMode::Require),
    )
    .await
    .expect("startup did not detect the sandbox refusal");
    let Err(error) = result else {
        panic!("host fixture was admitted");
    };
    assert!(error.is::<SandboxRefused>(), "{error:#}");
    assert!(
        format!("{error:#}").contains("scene host stderr: sandbox refused"),
        "{error:#}"
    );
    assert!(child.id().is_none());
}

#[test]
#[ignore = "run in a child process by a_connected_host_sandbox_exit_keeps_its_code_and_startup_diagnostics"]
fn startup_sandbox_refusal_fixture() {
    use interprocess::local_socket::traits::tokio::Stream as _;
    use std::io::Write as _;

    if let Ok(endpoint) = std::env::var("DCL_TEST_SANDBOX_REFUSAL_SOCKET") {
        let name = endpoint.to_fs_name::<GenericFilePath>().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let _stream = Stream::connect(name).await.unwrap();
            std::io::stderr().write_all(b"sandbox refused").unwrap();
            std::process::exit(EXIT_CONFIG);
        });
    }
}

#[test]
#[ignore = "run in a child process by startup_reports_a_host_that_exits_before_connecting"]
fn startup_stderr_fixture() {
    use std::io::Write as _;

    if std::env::var_os("DCL_TEST_EMIT_STARTUP_STDERR").is_some() {
        std::io::stderr().write_all(b"startup\x1bfailure").unwrap();
        std::process::exit(1);
    }
}

#[tokio::test]
async fn scene_registration_fails_when_the_host_disconnects() {
    let mut host = Host::connect();
    host.writer.shutdown().await.unwrap();
    assert!(host.connection_ends().await);
    let sender = host.new_scene.take().unwrap();
    assert!(sender.is_closed());

    let scene = SceneId(Entity::from_raw(1));
    let register = || {
        spawn_scene(
            Default::default(),
            CrdtContext::new(scene, String::new(), String::new(), false, false, false),
            0,
            SceneJsFile(Default::default()),
            Default::default(),
            SceneResponseSender::new(scene, host.responses_sx.clone()),
            host.global.subscribe(),
            String::new(),
            false,
            None,
            Vec3::ZERO,
            Default::default(),
        )
    };
    let previous = NEW_SCENE_SENDER.write_ignore_poison().replace(sender);
    let result = register();
    *NEW_SCENE_SENDER.write_ignore_poison() = previous;
    assert!(matches!(result, Err(e) if e.to_string().contains("ipc channel closed")));
}

#[tokio::test]
async fn oversized_frame_ends_the_host_connection() {
    let mut host = Host::connect();
    let (scene, _) = host.start_scene(false).await;
    host.respond(scene, 1).await;
    assert_eq!(host.delivered().await, (scene, 1));

    host.send_raw(&(MAX_FRAME_BYTES + 1).to_le_bytes()).await;

    assert!(host.connection_ends().await);
}

#[tokio::test]
async fn truncated_frame_ends_the_host_connection() {
    let mut host = Host::connect();
    let (scene, _) = host.start_scene(false).await;
    host.respond(scene, 1).await;
    assert_eq!(host.delivered().await, (scene, 1));

    host.send_raw(&100u64.to_le_bytes()).await;
    host.send_raw(&[0; 10]).await;
    host.writer.shutdown().await.unwrap();

    assert!(host.connection_ends().await);
}

#[tokio::test]
async fn frame_length_cut_short_ends_the_host_connection() {
    let mut host = Host::connect();
    let (scene, _) = host.start_scene(false).await;
    host.respond(scene, 1).await;
    assert_eq!(host.delivered().await, (scene, 1));

    host.send_raw(&[1, 0, 0]).await;
    host.writer.shutdown().await.unwrap();

    assert!(host.connection_ends().await);
}

#[tokio::test]
async fn signing_parameters_keep_their_json_nesting_inside_a_tick() {
    let mut host = Host::connect();
    let (scene, _) = host.start_scene(false).await;
    let mut value = serde_json::json!("uint256");
    for _ in 0..48 {
        value = serde_json::json!([value]);
    }
    let params = serde_json::from_str(&serde_json::json!([value]).to_string()).unwrap();
    let (response, _reply) = common::rpc::RpcResultSender::channel();
    let mut calls = RpcCalls::default();
    calls
        .push(RpcCall::SendAsync {
            body: common::rpc::RPCSendableMessage {
                method: "eth_signTypedData_v4".to_owned(),
                params,
            },
            response,
        })
        .unwrap();
    host.send(&SceneToEngine::SceneResponse(
        scene,
        SceneResponse::Ok(
            SceneCensus {
                born: Default::default(),
                died: Default::default(),
            },
            CrdtStore::default(),
            SceneElapsedTime(0.0),
            Vec::new(),
            calls,
        ),
    ))
    .await;
    let (delivered_scene, response) = host.delivered_response().await;
    assert_eq!(delivered_scene, scene);
    assert!(matches!(response, SceneResponse::Ok(..)));
}

#[tokio::test]
async fn undecodable_frame_ends_the_host_connection() {
    let mut host = Host::connect();
    let (scene, _) = host.start_scene(false).await;
    host.respond(scene, 1).await;
    assert_eq!(host.delivered().await, (scene, 1));

    // 0xc1 is reserved in msgpack and never valid
    host.send_raw(&1u64.to_le_bytes()).await;
    host.send_raw(&[0xc1]).await;

    assert!(host.connection_ends().await);
}

#[tokio::test]
async fn engine_side_loops_end_together() {
    // the host stops sending
    let mut host = Host::connect();
    host.start_scene(false).await;
    host.writer.shutdown().await.unwrap();
    assert!(host.connection_ends().await);
    assert!(host.engine_side_closed().await);

    // the engine stops sending
    let mut host = Host::connect();
    host.start_scene(false).await;
    host.new_scene = None;
    assert!(host.connection_ends().await);
    assert!(host.engine_side_closed().await);
}

#[tokio::test]
async fn tagged_responses_are_delivered_for_each_scene() {
    let mut host = Host::connect();
    let (first, _) = host.start_scene(false).await;
    let (second, _) = host.start_scene(false).await;

    host.respond(second, 1).await;
    host.respond(first, 2).await;

    assert_eq!(host.delivered().await, (second, 1));
    assert_eq!(host.delivered().await, (first, 2));
}

#[tokio::test]
async fn final_response_after_kill_is_delivered() {
    let mut host = Host::connect();
    let (scene, _) = host.start_scene(false).await;
    host.kill_scene(scene).await;

    host.respond(scene, 1).await;

    assert_eq!(host.delivered().await, (scene, 1));
}

// component payloads cross to the scene host as one binary value each: as a sequence of numbers,
// every byte from 0x80 up would take two
#[test]
fn crdt_payloads_cross_the_ipc_as_binary_values() {
    use dcl_component::{Localizer, SceneComponentId, SceneCrdtTimestamp, SceneEntityId};
    use dcl_types::crdt::{growonly::CrdtGOEntry, lww::LWWEntry};

    let data = vec![0, 127, 128, 255];
    let binary = [&[0xc4, 4][..], &data].concat();
    let entity = SceneEntityId {
        id: 600,
        generation: 0,
    };
    let mut store = dcl_types::interface::CrdtStore::default();
    store
        .lww
        .entry(SceneComponentId(1))
        .or_default()
        .last_write
        .insert(
            entity,
            LWWEntry {
                timestamp: SceneCrdtTimestamp(1),
                is_some: true,
                data: data.clone(),
            },
        );
    store
        .go
        .entry(SceneComponentId(2))
        .or_default()
        .0
        .entry(entity)
        .or_default()
        .push_back(CrdtGOEntry { data: data.clone() });
    let census = SceneCensus {
        born: Default::default(),
        died: Default::default(),
    };
    let frame = rmp_encode(&EngineToScene::SceneUpdate(
        7,
        RendererResponse::Ok(store, census, 0.0),
    ))
    .unwrap();
    assert_eq!(
        frame.windows(binary.len()).filter(|w| *w == binary).count(),
        2
    );
    let EngineToScene::SceneUpdate(_, RendererResponse::Ok(store, ..)) =
        rmp_serde::from_slice(&frame).unwrap()
    else {
        panic!("wrong message");
    };
    assert_eq!(
        store.lww[&SceneComponentId(1)].last_write[&entity].data,
        data
    );
    assert_eq!(store.go[&SceneComponentId(2)].0[&entity][0].data, data);

    let frame = rmp_encode(&EngineToScene::GlobalUpdate(
        7,
        GlobalCrdtStateUpdate::Crdt(data.clone(), Localizer::None),
    ))
    .unwrap();
    assert!(frame.windows(binary.len()).any(|w| w == binary));
    let EngineToScene::GlobalUpdate(_, GlobalCrdtStateUpdate::Crdt(decoded, _)) =
        rmp_serde::from_slice(&frame).unwrap()
    else {
        panic!("wrong message");
    };
    assert_eq!(decoded, data);
}
