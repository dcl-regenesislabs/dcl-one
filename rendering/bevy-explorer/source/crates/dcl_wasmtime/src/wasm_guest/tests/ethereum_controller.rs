use super::*;
use common::rpc::RpcCall;

// The engine as these methods see it: a wallet that signs a transaction, answers typed data
// with an object, and refuses anything whose parameters ask it to.
fn engine() -> Engine {
    Engine {
        answer: Some(Box::new(|call| {
            if let RpcCall::SendAsync { body, response } = call {
                response.send(if body.params.contains(&serde_json::json!("refuse")) {
                    Err("refused".to_owned())
                } else if body.method == "eth_signTypedData_v4" {
                    Ok(serde_json::json!({ "v": 27, "signature": "0x5167" }))
                } else {
                    Ok(serde_json::json!("0x7a11"))
                });
            }
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn ethereum_controller() {
    let script = r#"
        const ethereum = require('~system/EthereumController');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        const calls = [
            ['sendAsync', () =>
                ethereum.sendAsync({ id: 7, method: 'eth_sendTransaction', jsonParams: '[{"to":"0x01"}]' })],
            ['sendAsync, typed data', () =>
                ethereum.sendAsync({ id: 8, method: 'eth_signTypedData_v4', jsonParams: '["0x01", "{}"]' })],
            ['sendAsync, refused', () =>
                ethereum.sendAsync({ id: 9, method: 'eth_sendTransaction', jsonParams: '["refuse"]' })],
            ['sendAsync, not allowed', () =>
                ethereum.sendAsync({ id: 10, method: 'eth_sign', jsonParams: '[]' })],
            ['sendAsync, bad params', () =>
                ethereum.sendAsync({ id: 11, method: 'eth_sendTransaction', jsonParams: 'not json' })],
            ['requirePayment', () =>
                ethereum.requirePayment({ toAddress: '0x01', amount: 1, currency: 'MANA' })],
            ['signMessage', () => ethereum.signMessage({ message: { a: 'b' } })],
            ['convertMessageToObject', () => ethereum.convertMessageToObject({ message: 'a' })],
            ['getUserAccount', () => ethereum.getUserAccount({})],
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
    compare_with_v8(&[REPORT, script].concat(), engine, 42, true);
}
