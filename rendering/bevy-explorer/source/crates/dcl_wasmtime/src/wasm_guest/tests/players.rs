use super::*;
use common::{
    profile::{AvatarSnapshots, SerializedProfile},
    rpc::RpcCall,
};

/// A profile whose version needs more than the 32 bits the message once had: the engine's has 64.
pub(super) fn profile(address: &str, name: &str) -> SerializedProfile {
    let mut profile = SerializedProfile {
        user_id: Some(address.to_owned()),
        name: name.to_owned(),
        version: 1_700_000_000_123,
        eth_address: address.to_owned(),
        has_claimed_name: true,
        has_connected_web3: Some(true),
        ..Default::default()
    };
    profile.avatar.snapshots = Some(AvatarSnapshots {
        face256: "face".to_owned(),
        body: "body".to_owned(),
    });
    profile
}

pub(super) const ME: &str = "0x1111111111111111111111111111111111111111";
const OTHER: &str = "0x2222222222222222222222222222222222222222";

// The engine as these methods see it: two players it knows, one of them the scene's own.
pub(super) fn engine() -> Engine {
    Engine {
        answer: Some(Box::new(|call| match call {
            RpcCall::GetUserData { user, response } => response.send(match user.as_deref() {
                None | Some(ME) => Ok(profile(ME, "me")),
                Some(OTHER) => {
                    let mut other = profile(OTHER, "other");
                    // a guest's profile: no claimed name, no snapshots
                    other.has_claimed_name = false;
                    other.has_connected_web3 = None;
                    other.avatar.snapshots = None;
                    Ok(other)
                }
                Some(_) => Err(()),
            }),
            RpcCall::GetPlayersInScene { response } => response.send(vec![ME.to_owned()]),
            RpcCall::GetConnectedPlayers { response } => {
                response.send(vec![ME.to_owned(), OTHER.to_owned()])
            }
            _ => (),
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn players() {
    let script = format!(
        r#"
        const players = require('~system/Players');
        const {{ crdtSendToRenderer }} = require('~system/EngineApi');
        const calls = [
            ['getPlayerData', () => players.getPlayerData({{ userId: '{ME}' }})],
            ['getPlayerData, a guest', () => players.getPlayerData({{ userId: '{OTHER}' }})],
            ['getPlayerData, unknown', () => players.getPlayerData({{ userId: 'nobody' }})],
            ['getPlayersInScene', () => players.getPlayersInScene({{}})],
            ['getConnectedPlayers', () => players.getConnectedPlayers({{}})],
        ];
        let tick = 0;
        module.exports.onStart = async function () {{}};
        module.exports.onUpdate = async function () {{
            tick += 1;
            // A call every few ticks, not awaited: what it asks of the engine leaves with the
            // tick's own message, and V8 sees the answer a tick or two later than the guest.
            const call = calls[(tick - 2) / 4];
            if (call) {{
                report(...call);
            }}
            await crdtSendToRenderer({{ data: new Uint8Array(0) }});
        }};
    "#
    );
    compare_with_v8(&[REPORT, &script].concat(), engine, 24, true);
}
