use super::*;
use common::rpc::RpcCall;
use dcl_component::{
    proto_components::sdk::components::PbRealmInfo, CrdtType, DclReader, SceneComponentId,
    SceneEntityId,
};
use prost::Message;

// The engine as these methods see it: a preview realm in the scene's copy of the engine's
// components, and an answer for the scene's own definition.
pub(super) fn engine() -> Engine {
    let mut tells = CrdtStore::default();
    let realm = PbRealmInfo {
        base_url: "https://realm.example".to_owned(),
        realm_name: "example".to_owned(),
        network_id: 1,
        comms_adapter: "offline".to_owned(),
        is_preview: true,
        room: Some("room".to_owned()),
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
fn environment_api() {
    let script = r#"
        const environment = require('~system/EnvironmentApi');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        // The guest builds an answer in the order its message declares the fields, V8's module in
        // the order it writes them: the same object, logged with its keys sorted.
        const sorted = (value) =>
            value && typeof value === 'object' && !Array.isArray(value)
                ? Object.fromEntries(Object.keys(value).sort().map((key) => [key, sorted(value[key])]))
                : value;
        const calls = [
            ['getBootstrapData', async () => sorted(await environment.getBootstrapData({}))],
            ['isPreviewMode', () => environment.isPreviewMode({})],
            ['getPlatform', () => environment.getPlatform({})],
            ['areUnsafeRequestAllowed', () => environment.areUnsafeRequestAllowed({})],
            ['getCurrentRealm', async () => sorted(await environment.getCurrentRealm({}))],
            ['getExplorerConfiguration', () => environment.getExplorerConfiguration({})],
            // V8's module answers with all that `getWorldTime` has; the message has the seconds
            ['getDecentralandTime', async () => ({ seconds: (await environment.getDecentralandTime({})).seconds })],
        ];
        let tick = 0;
        module.exports.onStart = async function () {};
        module.exports.onUpdate = async function () {
            tick += 1;
            // A call every few ticks, not awaited: what it asks of the engine leaves with the
            // tick's own message, and V8 sees the answer a tick or two later than the guest.
            const call = calls[(tick - 2) / 4];
            if (call) {
                report(...call);
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    compare_with_v8(&[REPORT, script].concat(), engine, 34, true);
}
