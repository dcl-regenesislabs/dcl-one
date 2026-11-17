use super::*;
use common::rpc::RpcCall;
use dcl_component::{
    proto_components::sdk::components::PbRealmInfo, CrdtType, DclReader, SceneComponentId,
    SceneEntityId,
};
use prost::Message;

// The engine as these methods see it: the realm in the scene's copy of the engine's components,
// and an answer for the scene's own definition.
fn engine() -> Engine {
    let mut tells = CrdtStore::default();
    let realm = PbRealmInfo {
        base_url: "https://realm.example".to_owned(),
        realm_name: "example".to_owned(),
        network_id: 1,
        comms_adapter: "offline".to_owned(),
        is_preview: false,
        room: None,
        is_connected_scene_room: None,
    }
    .encode_to_vec();
    tells.force_update(
        SceneComponentId::REALM_INFO,
        CrdtType::LWW_ANY,
        SceneEntityId::ROOT,
        Some(&mut DclReader::new(&realm)),
    );
    Engine {
        files: vec![("scene.json".to_owned(), b"{}".to_vec())],
        tells: Some(tells),
        answer: Some(Box::new(|call| {
            if let RpcCall::EntityDefinition { response, .. } = call {
                response.send(Some(common::rpc::EntityDefinitionResponse {
                    collection: [("scene.json".to_owned(), "bafy".to_owned())]
                        .into_iter()
                        .collect(),
                    base_url: "https://content.example/".to_owned(),
                    metadata: Some("{\"main\":\"bin/index.js\"}".to_owned()),
                }));
            }
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn runtime() {
    let script = r#"
        const runtime = require('~system/Runtime');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        // Not awaited by a tick: what a method asks of the engine may only leave with the
        // tick's own message, so a tick that waited for the answer would wait for ever.
        const run = async () => {
            await report('getRealm', () => runtime.getRealm({}));
            await report('getWorldTime', () => runtime.getWorldTime({}));
            await report('getSceneInformation', () => runtime.getSceneInformation({}));
            await report('getExplorerInformation', () => runtime.getExplorerInformation({}));
            await report('readFile', async () => {
                const file = await runtime.readFile({ fileName: 'scene.json' });
                return { content: Array.from(file.content), hash: file.hash };
            });
            await report('readFile, missing', () => runtime.readFile({ fileName: 'nothing' }));
            // V8's module answers the bare number, which no method can: the method answers
            // `{ fov }`
            await report('getCameraFov', async () => {
                const answer = await runtime.getCameraFov({});
                return typeof answer === 'number' ? { fov: answer } : answer;
            });
        };
        let tick = 0;
        // V8's loop insists on one
        module.exports.onStart = async function () {};
        module.exports.onUpdate = async function () {
            tick += 1;
            // the engine's first answer, which carries the realm, is in by the second tick
            if (tick === 2) {
                run();
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    compare_with_v8(&[REPORT, script].concat(), engine, 10, true);
}
