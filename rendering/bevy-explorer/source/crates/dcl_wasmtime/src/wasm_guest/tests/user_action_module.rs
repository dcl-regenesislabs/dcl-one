use super::restricted_actions::{compare_calls_with_v8, ticks_for, SCHEDULE};
use super::*;
use common::rpc::RpcCall;

// The engine as this method sees it: every teleport granted.
fn engine() -> Engine {
    Engine {
        answer: Some(Box::new(|call| {
            if let RpcCall::TeleportPlayer { response, .. } = call {
                response.send(Ok(()));
            }
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn user_action_module() {
    let script = r#"
        const { requestTeleport } = require('~system/UserActionModule');
        schedule([
            ['requestTeleport', () => requestTeleport({ destination: '3,-4' })],
            ['requestTeleport, magic', () => requestTeleport({ destination: 'magic' })],
            ['requestTeleport, crowd', () => requestTeleport({ destination: 'crowd' })],
            ['requestTeleport, minus zero', () => requestTeleport({ destination: '-0,007' })],
            ['requestTeleport, spaced', () => requestTeleport({ destination: '1, 2' })],
            ['requestTeleport, nowhere', () => requestTeleport({ destination: 'nowhere' })],
        ]);
    "#;
    compare_calls_with_v8(&[REPORT, SCHEDULE, script].concat(), engine, ticks_for(6));
}
