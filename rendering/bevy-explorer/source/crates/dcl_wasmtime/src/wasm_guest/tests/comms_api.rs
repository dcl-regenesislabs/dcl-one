use super::*;
use common::rpc::RpcCall;
use dcl_component::proto_components::kernel::apis::{
    VideoTrackSourceType, VideoTracksActiveStreamsData, VideoTracksActiveStreamsResponse,
};

// The engine as these methods see it: one player sharing a screen.
fn engine() -> Engine {
    Engine {
        answer: Some(Box::new(|call| {
            if let RpcCall::ActiveVideoStreams { response } = call {
                response.send(VideoTracksActiveStreamsResponse {
                    streams: vec![VideoTracksActiveStreamsData {
                        identity: "0x1111111111111111111111111111111111111111".to_owned(),
                        track_sid: "TR_1".to_owned(),
                        source_type: VideoTrackSourceType::VtstScreenShare as i32,
                    }],
                });
            }
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn comms_api() {
    let script = r#"
        const comms = require('~system/CommsApi');
        const { crdtSendToRenderer } = require('~system/EngineApi');
        const calls = [
            ['getActiveVideoStreams', () => comms.getActiveVideoStreams({})],
            ['subscribeToTopic', () => comms.subscribeToTopic({ topic: 'a' })],
            ['unsubscribeFromTopic', () => comms.unsubscribeFromTopic({ topic: 'a' })],
            ['publishData', () => comms.publishData({ topic: 'a', data: 'b' })],
            ['consumeMessages', () => comms.consumeMessages({ topic: 'a' })],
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
    compare_with_v8(&[REPORT, script].concat(), engine, 26, true);
}
