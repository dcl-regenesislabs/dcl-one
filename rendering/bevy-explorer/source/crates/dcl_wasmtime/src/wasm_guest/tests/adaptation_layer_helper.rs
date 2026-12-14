use super::restricted_actions::{compare_calls_with_v8, ticks_for, SCHEDULE};
use super::*;
use common::rpc::RpcCall;

// The engine as this method sees it: `logo.png` is 256 by 128, and nothing else loads.
fn engine() -> Engine {
    Engine {
        answer: Some(Box::new(|call| {
            if let RpcCall::GetTextureSize { src, response } = call {
                response.send(match src.as_str() {
                    "logo.png" => Ok(bevy::math::Vec2::new(256.0, 128.0)),
                    _ => Err("asset load failed".to_owned()),
                });
            }
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn adaptation_layer_helper() {
    let script = r#"
        const { getTextureSize } = require('~system/AdaptationLayerHelper');
        schedule([
            ['getTextureSize', () => getTextureSize({ src: 'logo.png' })],
            ['getTextureSize, missing', () => getTextureSize({ src: 'nothing.png' })],
        ]);
    "#;
    compare_calls_with_v8(&[REPORT, SCHEDULE, script].concat(), engine, ticks_for(2));
}
