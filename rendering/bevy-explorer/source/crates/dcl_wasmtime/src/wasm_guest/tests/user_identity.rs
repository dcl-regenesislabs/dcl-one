use super::*;

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn user_identity() {
    let script = r#"
        const identity = require('~system/UserIdentity');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        const calls = [
            ['getUserPublicKey', () => identity.getUserPublicKey({})],
            ['getUserData', () => identity.getUserData({})],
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
    // the player the scene runs for is the one `players::engine` answers for with no address
    compare_with_v8(&[REPORT, script].concat(), super::players::engine, 14, true);
}

// An SDK asks who the player is as the scene's code is first run, and scenes rely on the answer
// being there by their first update: the call has to leave with the scene's first message, not
// with its first tick's.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_call_made_as_the_scene_loads_is_answered_before_its_first_update() {
    let script = r#"
        const { crdtGetState, crdtSendToRenderer } = require('~system/EngineApi');
        let player;
        require('~system/UserIdentity').getUserData({}).then((answer) => {
            player = answer.data && answer.data.userId;
        });
        let ticks = 0;
        module.exports.onStart = async function () {
            await crdtGetState({ data: new Uint8Array(0) });
        };
        module.exports.onUpdate = async function () {
            ticks += 1;
            if (ticks === 1) {
                console.log('the player at the first update:', typeof player);
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    let logs = interpret_against(super::players::engine(), script.to_owned(), 3);
    assert!(
        logs.iter()
            .any(|line| line.contains("the player at the first update:\" \"string\"")),
        "{logs:#?}"
    );
    compare_with_v8(script, super::players::engine, 3, true);
}
