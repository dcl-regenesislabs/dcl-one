use super::*;
use common::rpc::{RpcCall, RpcEventSender};

// The engine as these methods see it: each time the scene subscribes to something, every
// subscription it holds gets an event, so an event stops arriving once its subscription is gone.
fn engine() -> Engine {
    let mut subscriptions: Vec<(&'static str, RpcEventSender)> = Vec::new();
    let mut count = 0;
    Engine {
        answer: Some(Box::new(move |call| {
            let subscription = match call {
                RpcCall::SubscribePlayerConnected { sender } => ("playerConnected", sender),
                RpcCall::SubscribeSceneReady { sender } => ("sceneStart", sender),
                RpcCall::SubscribePlayerEnteredScene { sender } => ("onEnterScene", sender),
                _ => return,
            };
            subscriptions.push(subscription);
            for (name, sender) in &subscriptions {
                count += 1;
                // a subscription the scene dropped refuses it
                let _ = sender.send(format!("{{\"event\":\"{name}\",\"count\":{count}}}"));
            }
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn engine_api() {
    let script = r#"
        const engine = require('~system/EngineApi');
        // V8's module answers subscribe and unsubscribe with undefined, where the SDK's typings
        // (and the guest) have an empty object.
        const empty = async (answer) => (await answer) ?? {};
        // V8's module leaves out an event's `type`, which the typings (and the guest) have:
        // what is compared is the payload.
        const payloads = async (answer) => (await answer).events.map(({ generic }) => generic);
        const steps = {
            2: async () => {
                await report('isServer', () => engine.isServer({}));
                await report('sendBatch, nothing', () => payloads(engine.sendBatch({ actions: [] })));
                await report('subscribe', () => empty(engine.subscribe({ eventId: 'playerConnected' })));
                await report('subscribe, again', () => empty(engine.subscribe({ eventId: 'playerConnected' })));
                await report('subscribe, second', () => empty(engine.subscribe({ eventId: 'sceneStart' })));
                await report('subscribe, unknown', () => empty(engine.subscribe({ eventId: 'nothing' })));
            },
            4: async () => {
                await report('sendBatch', () => payloads(engine.sendBatch({ actions: [] })));
                await report('unsubscribe', () => empty(engine.unsubscribe({ eventId: 'playerConnected' })));
                await report('unsubscribe, unknown', () => empty(engine.unsubscribe({ eventId: 'nothing' })));
                await report('subscribe, third', () => empty(engine.subscribe({ eventId: 'onEnterScene' })));
            },
            6: async () => {
                await report('sendBatch, after unsubscribing', () => payloads(engine.sendBatch({ actions: [] })));
                await report('sendBatch, drained', () => payloads(engine.sendBatch({ actions: [] })));
            },
        };
        let tick = 0;
        module.exports.onStart = async function () {};
        module.exports.onUpdate = async function () {
            tick += 1;
            // not awaited: a step's calls leave with the tick's own message
            if (steps[tick]) {
                steps[tick]();
            }
            await engine.crdtSendToRenderer({ data: new Uint8Array(0) });
        };
    "#;
    compare_with_v8(&[REPORT, script].concat(), engine, 8, true);
}
