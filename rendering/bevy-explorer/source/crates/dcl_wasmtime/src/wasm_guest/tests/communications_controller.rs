use super::*;
use common::rpc::{PeerMessage, RpcCall, RpcStreamSender};

// The engine as these methods see it: a message bus that hands each message the scene sends
// straight back to it, from the address it went to, or `everyone`.
fn engine() -> Engine {
    let mut bus: Option<RpcStreamSender<PeerMessage>> = None;
    // what was sent before the scene listened, which happens on its first `sendBinary`
    let mut waiting = Vec::new();
    Engine {
        answer: Some(Box::new(move |call| {
            match call {
                RpcCall::SendMessageBus { data, recipient } => {
                    let to = recipient.map_or("everyone".to_owned(), |to| format!("{to:#x}"));
                    waiting.push(PeerMessage::new(to, data));
                }
                RpcCall::SubscribeBinaryBus { sender } => bus = Some(sender),
                _ => return,
            }
            if let Some(bus) = &bus {
                for message in waiting.drain(..) {
                    bus.send(message).unwrap();
                }
            }
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn communications_controller() {
    let script = r#"
        const comms = require('~system/CommunicationsController');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        // what came back, as text: the sender's length and address, the message's kind, its bytes
        const received = async (answer) =>
            (await answer).data.map((message) => String.fromCharCode(...message));
        const calls = [
            ['send', () => comms.send({ message: 'hello' })],
            // what was sent so far comes back from the next call on
            ['sendBinary, the older form', () => received(comms.sendBinary({ data: [new Uint8Array([65, 66])] }))],
            ['sendBinary, to peers', () =>
                received(comms.sendBinary({
                    data: [new Uint8Array([67])],
                    peerData: [
                        { address: [], data: [new Uint8Array([68])] },
                        {
                            address: [
                                '0x1111111111111111111111111111111111111111',
                                '0x2222222222222222222222222222222222222222',
                            ],
                            data: [new Uint8Array([69]), new Uint8Array([70])],
                        },
                        { data: [new Uint8Array([71])] },
                    ],
                }))],
            ['sendBinary, nothing to send', () => received(comms.sendBinary({ data: [] }))],
            ['sendBinary, drained', () => received(comms.sendBinary({ data: [] }))],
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
            // V8's module awaits each message it sends, so without this the second and later
            // of a call's messages would leave a tick after the first, where the guest's
            // one call sends them all at once.
            for (let turn = 0; turn < 20; turn++) {
                await null;
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    compare_with_v8(&[REPORT, script].concat(), engine, 26, true);
}

// A call that needs nothing of the engine comes back settled, as in V8. So what awaits it
// takes its turn among what is waiting to run from there: code that was waiting already for
// longer does not get ahead of it (tick 3). And where the update has nothing left to wait for
// when such a call is made, what awaits it still goes on before the update is over, and not
// with the next one (ticks 2 and 5).
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_call_answered_at_once_comes_back_settled() {
    let script = r#"
        const comms = require('~system/CommunicationsController');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        let tick = 0;
        const chain = async () => {
            for (let call = 1; call <= 3; call++) {
                await comms.sendBinary({ data: [] });
                console.log(`call ${call} answered in tick ${tick}`);
            }
        };
        module.exports.onStart = async function () {};
        module.exports.onUpdate = async function () {
            tick += 1;
            if (tick === 3) {
                const order = [];
                (async () => {
                    for (let turn = 0; turn < 50; turn++) await null;
                    order.push('code that was waiting');
                })();
                await comms.sendBinary({ data: [] });
                order.push('what awaited the call');
                for (let turn = 0; turn < 60; turn++) await null;
                console.log(order.join(', then '));
            }
            await crdtSendToRenderer({ data: new Uint8Array(0) });
            if (tick === 2 || tick === 5) chain();
            console.log(`tick ${tick} over`);
        };
    "#;
    compare_with_v8(script, engine, 8, true);
}
