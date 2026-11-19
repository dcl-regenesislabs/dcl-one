use super::*;
use system_bridge::ChatMessage;

/// The engine's end of the system scene's API: it answers the requests a test makes, on a
/// thread of its own, since the scene waits on them part-way through a tick. What the scene
/// says to the page is said back to it, so a test hears what arrived.
fn system_engine() -> tokio::sync::mpsc::UnboundedSender<SystemApi> {
    let (sender, mut asked) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut page = None;
        while let Some(asked) = asked.blocking_recv() {
            match asked {
                SystemApi::GetPreviousLogin(reply) => reply.send(Some("0xabc".to_owned())),
                SystemApi::GetSettings(reply) => reply.send(Vec::new()),
                SystemApi::ConsoleCommand(command, args, reply) => {
                    reply.send(Ok(format!("{command} with {args:?}")))
                }
                SystemApi::GetChatStream(stream) => {
                    for message in ["one", "two"] {
                        let _ = stream.send(ChatMessage {
                            sender_address: "0xdef".to_owned(),
                            message: message.to_owned(),
                            channel: "Nearby".to_owned(),
                            message_id: String::new(),
                        });
                    }
                    // and the stream ends, as it is dropped here
                }
                SystemApi::GetBridgeStream(stream) => page = Some(stream),
                SystemApi::BridgeToPage(said) => {
                    if let Some(page) = &page {
                        let _ = page.send(said);
                    }
                }
                _ => (),
            }
        }
    });
    sender
}

fn as_the_system_scene(code: Code, scene_js: SceneJsFile) -> impl FnOnce(Channels) + Send {
    // as `run_with_intl` has it
    struct Sendable(Code);
    unsafe impl Send for Sendable {}
    let code = Sendable(code);
    move |(context, sender, renderer_rx, global_rx, starts_with)| {
        let code = code;
        scene_thread(
            SceneStart {
                code: code.0,
                initial_crdt_store: starts_with,
                scene_context: context,
                storage_root: "test-wasm-scene".to_owned(),
                scene_js,
                rewritten: false,
                crdt_component_interfaces: every_component(),
                thread_sx: sender,
                thread_rx: renderer_rx,
                global_update_receiver: global_rx,
                super_user: Some(system_engine()),
                scene_origin: bevy::prelude::Vec3::ZERO,
            },
            Outside {
                intl_defaults: Some(intl::defaults()),
                storage: Some(dcl_js::local_storage::LocalStorage::new(None, |_| {})),
                ..Default::default()
            },
        )
    }
}

fn as_the_system_scene_in_v8(scene_js: SceneJsFile) -> impl FnOnce(Channels) + Send {
    move |(context, sender, renderer_rx, global_rx, starts_with)| {
        dcl_deno::test_platform();
        dcl_deno::js::scene_thread(
            starts_with,
            context,
            "test-wasm-scene".to_owned(),
            scene_js,
            every_component(),
            sender,
            renderer_rx,
            global_rx,
            false,
            Some(system_engine()),
            bevy::prelude::Vec3::ZERO,
        )
    }
}

fn guest() -> Code {
    let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
        .expect("build the interpreter guest first");
    Code::Interpreter(Module::new(&ENGINE, wasm).unwrap())
}

// The system scene has its API in the guest as it has it in V8: the same module, over ops that
// answer at once, ops that answer later, a stream read to its end, and the channel to the page.
// Everything is awaited as the scene starts, so that no answer's tick is a matter of timing.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn the_system_scene_has_its_api() {
    let script = r#"
        const api = require('~system/BevyExplorerApi');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        let tick = 0;
        module.exports.onStart = async function () {
            console.log(`functions: ${Object.keys(api).length}, social: ${Object.keys(api.social).length}`);
            console.log(`previous login: ${JSON.stringify(await api.getPreviousLogin())}`);
            console.log(`settings: ${JSON.stringify(await api.getSettings())}`);
            console.log(`command: ${await api.consoleCommand('say', ['a', 'b'])}`);
            console.log(`command with nothing: ${await api.consoleCommand('say')}`);
            console.log(`guest login answers ${api.loginGuest()}`);
            for await (const message of await api.getChatStream()) {
                console.log(`chat: ${JSON.stringify(message)}`);
            }
            console.log('chat is over');
            const channel = new BroadcastChannel('bridge');
            const heard = new Promise((resolve) => {
                channel.onmessage = (event) => resolve(event.data);
            });
            channel.postMessage({ kind: 'hello', list: [1, 2.5, null], text: 'café' });
            console.log(`the page said: ${JSON.stringify(await heard)}`);
            try {
                await api.getPermissionTypes();
            } catch (error) {
                console.log(`an op that is not there: ${error instanceof TypeError}`);
            }
        };
        module.exports.onUpdate = async function () {
            tick += 1;
            await crdtSendToRenderer({ data: new Uint8Array(0) });
            console.log(`tick ${tick} over`);
        };
    "#;
    let scene_js = || SceneJsFile(std::sync::Arc::new(script.to_owned()));
    let guest = play_against(
        Engine::default(),
        as_the_system_scene(guest(), scene_js()),
        3,
    );
    let v8 = play_against(Engine::default(), as_the_system_scene_in_v8(scene_js()), 3);
    assert_eq!(guest.logs, v8.logs);
    assert!(
        guest.logs.iter().any(
            |line| line.contains(r#"the page said: {\"kind\":\"hello\",\"list\":[1,2.5,null]"#)
        ),
        "{:#?}",
        guest.logs
    );
}

// Any other scene has neither the module nor the channel: the host refuses to describe the API
// to it.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn another_scene_has_no_system_api() {
    let script = r#"
        const { crdtSendToRenderer } = require('~system/EngineApi');
        module.exports.onStart = async function () {
            try {
                require('~system/BevyExplorerApi');
                console.log('has the module');
            } catch (error) {
                console.log(`no module: ${error.message}`);
            }
            console.log(`channel: ${typeof BroadcastChannel}`);
        };
        module.exports.onUpdate = async function () {
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    let scene_js = SceneJsFile(std::sync::Arc::new(script.to_owned()));
    let played = play_against(Engine::default(), run_in_container(guest(), scene_js), 2);
    assert_eq!(
        played.logs,
        [
            r#"LOG "no module: Cannot find module '~system/BevyExplorerApi'""#,
            r#"LOG "channel: undefined""#
        ]
    );
}

// The bridge scene itself, as built (`DCL_BRIDGE_SCENE` is its script, one of the files under
// `assets/bridge-scene`), against an engine that answers little: what it sends the engine is
// the same from the guest as from V8, tick by tick. What it logs is not compared: with most of
// its requests dropped it logs each retry, and how many fit in a run is a matter of timing.
#[test]
#[ignore = "needs the guest built and DCL_BRIDGE_SCENE: see scene-runtime/README.md"]
fn the_bridge_scene_plays_as_in_v8() {
    let Ok(path) = std::env::var("DCL_BRIDGE_SCENE") else {
        println!("DCL_BRIDGE_SCENE is not set: nothing played");
        return;
    };
    let ticks = std::env::var("DCL_BRIDGE_TICKS")
        .ok()
        .and_then(|ticks| ticks.parse().ok())
        .unwrap_or(60);
    let script = std::fs::read_to_string(&path).unwrap();
    let scene_js = || SceneJsFile(std::sync::Arc::new(script.clone()));
    let guest = play_against(
        Engine::default(),
        as_the_system_scene(guest(), scene_js()),
        ticks,
    );
    let v8 = play_against(
        Engine::default(),
        as_the_system_scene_in_v8(scene_js()),
        ticks,
    );
    println!(
        "guest logged {} lines, v8 {}",
        guest.logs.len(),
        v8.logs.len()
    );
    for (tick, (guest, v8)) in guest.sent.iter().zip(&v8.sent).enumerate() {
        let only = |these: &[String], those: &[String]| {
            these
                .iter()
                .filter(|line| !those.contains(line))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert!(
            guest == v8,
            "tick {tick} differs\nonly the guest sent: {:#?}\nonly v8 sent: {:#?}",
            only(guest, v8),
            only(v8, guest)
        );
    }
}
