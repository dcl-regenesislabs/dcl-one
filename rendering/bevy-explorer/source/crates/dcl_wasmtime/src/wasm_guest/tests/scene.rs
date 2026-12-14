use super::*;

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn scene() {
    let script = r#"
        const scene = require('~system/Scene');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        // V8's module also spreads its op's own fields (`urn`, `content`, `metadataJson`) into
        // the answer, which the SDK's typings do not have: what is compared is what they have.
        const typed = ({ cid, metadata, baseUrl, contents }) => ({ cid, metadata, baseUrl, contents });
        const calls = [
            ['getSceneInfo', async () => typed(await scene.getSceneInfo({}))],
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
    compare_with_v8(
        &[REPORT, script].concat(),
        super::environment_api::engine,
        10,
        true,
    );
}
