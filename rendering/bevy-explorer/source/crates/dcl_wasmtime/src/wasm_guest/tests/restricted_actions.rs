use super::*;
use common::rpc::{OpenExplorerUiResult, RpcCall, RpcUiFocusAction};

// The engine as these methods see it: every request granted, the scene's content holding one
// emote, and a text field that has the focus.
fn engine() -> Engine {
    Engine {
        answer: Some(Box::new(|call| match call {
            // an untimed move asks for no answer
            RpcCall::MovePlayer {
                response: Some(response),
                ..
            }
            | RpcCall::WalkPlayer { response, .. } => response.send(true),
            RpcCall::TeleportPlayer { response, .. }
            | RpcCall::ChangeRealm { response, .. }
            | RpcCall::ExternalUrl { response, .. }
            | RpcCall::OpenNftDialog { response, .. }
            | RpcCall::CopyToClipboard { response, .. } => response.send(Ok(())),
            RpcCall::OpenExplorerUi { response, .. } => response.send(OpenExplorerUiResult::Opened),
            RpcCall::UiFocus { action, response } => response.send(Ok(match action {
                RpcUiFocusAction::Focus { element_id } => Some(element_id),
                RpcUiFocusAction::Defocus => None,
                RpcUiFocusAction::GetFocus => Some("name".to_owned()),
            })),
            RpcCall::EntityDefinition { response, .. } => {
                response.send(Some(common::rpc::EntityDefinitionResponse {
                    collection: [("dance.glb".to_owned(), "bafydance".to_owned())]
                        .into_iter()
                        .collect(),
                    base_url: "https://content.example/".to_owned(),
                    metadata: Some("{}".to_owned()),
                }))
            }
            _ => (),
        })),
        ..Default::default()
    }
}

/// For a comparison script: `schedule(calls)` starts `calls[k]` in tick `2 + 5 k`, unawaited, so
/// that every call leaves in the same tick in both engines however long the one before took to
/// be answered.
pub(super) const SCHEDULE: &str = r#"
    const { crdtGetState, crdtSendToRenderer } = require('~system/EngineApi');
    const schedule = (calls) => {
        let tick = 0;
        // The engine answers the message sent for the scene before `onStart`, as an SDK scene
        // takes it here. Left for a tick to take, each tick would take the answer to the one
        // before and send while the engine is still answering what that one asked.
        module.exports.onStart = async function () {
            await crdtGetState();
        };
        module.exports.onUpdate = async function () {
            tick += 1;
            const index = (tick - 2) / 5;
            if (Number.isInteger(index) && index >= 0 && index < calls.length) {
                // Not awaited by a tick: what a method asks of the engine may only leave with
                // the tick's own message, so a tick that waited for the answer would wait for
                // ever.
                report(...calls[index]);
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    };
"#;

/// The ticks `schedule` needs for `calls` calls and the answer to the last.
pub(super) fn ticks_for(calls: usize) -> usize {
    2 + 5 * calls + 5
}

/// `compare_with_v8`, which sees only which calls a scene makes, and then what each asked: the
/// two runs have to ask the engine for the same things.
pub(super) fn compare_calls_with_v8(source: &str, engine: impl Fn() -> Engine, ticks: usize) {
    let asked = Rc::new(RefCell::new(Vec::<Vec<String>>::new()));
    let record = || {
        let mut engine = engine();
        let mut answer = engine.answer.take();
        let asked = asked.clone();
        asked.borrow_mut().push(Vec::new());
        engine.answer = Some(Box::new(move |call| {
            asked
                .borrow_mut()
                .last_mut()
                .unwrap()
                .push(format!("{call:?}"));
            if let Some(answer) = answer.as_mut() {
                answer(call);
            }
        }));
        engine
    };
    compare_with_v8(source, record, ticks, true);
    // the pair of runs that agreed is the last one
    let asked = asked.borrow();
    assert_eq!(
        asked[asked.len() - 2],
        asked[asked.len() - 1],
        "the guest asked the engine for other things than V8"
    );
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn restricted_actions() {
    let script = r#"
        const actions = require('~system/RestrictedActions');
        const at = { x: 8, y: 0, z: 8 };
        schedule([
            ['movePlayerTo', () => actions.movePlayerTo({ newRelativePosition: at })],
            ['movePlayerTo, looking and timed', () =>
                actions.movePlayerTo({
                    newRelativePosition: at,
                    cameraTarget: { x: 0, y: 1, z: 0 },
                    avatarTarget: { x: 1, y: 1, z: 0 },
                    duration: 2,
                })],
            ['walkPlayerTo', () => actions.walkPlayerTo({ newRelativePosition: at, stopThreshold: 0.5 })],
            ['walkPlayerTo, timed', () =>
                actions.walkPlayerTo({ newRelativePosition: at, stopThreshold: 0.5, timeout: 3 })],
            ['teleportTo', () => actions.teleportTo({ worldCoordinates: { x: 3, y: -4 } })],
            ['teleportTo, a realm', () => actions.teleportTo({ realm: 'foo.dcl.eth' })],
            ['teleportTo, a spawn point', () =>
                actions.teleportTo({ worldCoordinates: { x: 3, y: -4 }, spawnPoint: 'Lobby' })],
            ['triggerEmote', () => actions.triggerEmote({ predefinedEmote: 'wave' })],
            ['triggerEmote, upper body', () => actions.triggerEmote({ predefinedEmote: 'wave', mask: 0 })],
            ['changeRealm', () => actions.changeRealm({ realm: 'foo.dcl.eth', message: 'go' })],
            ['openExternalUrl', () => actions.openExternalUrl({ url: 'https://example.com' })],
            ['openNftDialog', () => actions.openNftDialog({ urn: 'urn:decentraland:ethereum:erc721:0x1:1' })],
            ['setCommunicationsAdapter', () =>
                actions.setCommunicationsAdapter({ connectionString: 'offline:offline' })],
            ['triggerSceneEmote', () => actions.triggerSceneEmote({ src: 'dance.glb', loop: true })],
            ['triggerSceneEmote, upper body, once', () =>
                actions.triggerSceneEmote({ src: 'Dance.glb', loop: false, mask: 0 })],
            ['setUiFocus', () => actions.setUiFocus({ elementId: 'chat' })],
            ['getUiFocus', () => actions.getUiFocus({})],
            ['clearUiFocus', () => actions.clearUiFocus({})],
            ['copyToClipboard', () => actions.copyToClipboard({ text: 'copied' })],
            ['stopEmote', () => actions.stopEmote({})],
            ['openExplorerUi', () => actions.openExplorerUi({ ui: 2 })],
        ]);
    "#;
    compare_calls_with_v8(&[REPORT, SCHEDULE, script].concat(), engine, ticks_for(20));
}
