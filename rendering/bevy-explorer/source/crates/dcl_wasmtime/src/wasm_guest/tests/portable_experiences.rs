use super::restricted_actions::{compare_calls_with_v8, ticks_for, SCHEDULE};
use super::*;
use common::rpc::{PortableLocation, RpcCall, SpawnResponse};

fn spawned(pid: &str, ens: Option<&str>) -> SpawnResponse {
    SpawnResponse {
        pid: pid.to_owned(),
        parent_cid: "hash".to_owned(),
        name: "a portable experience".to_owned(),
        ens: ens.map(str::to_owned),
    }
}

// The engine as these methods see it: any experience spawns, only `urn:px` can be killed, and
// two are running.
fn engine() -> Engine {
    Engine {
        answer: Some(Box::new(|call| match call {
            RpcCall::SpawnPortable { location, response } => response.send(Ok(match location {
                PortableLocation::Urn(urn) => spawned(&urn, None),
                PortableLocation::Ens(ens) => spawned("urn:from-ens", Some(&ens)),
            })),
            RpcCall::KillPortable { location, response } => {
                response.send(matches!(location, PortableLocation::Urn(urn) if urn == "urn:px"))
            }
            RpcCall::ListPortables { response } => response.send(vec![
                spawned("urn:px", None),
                spawned("urn:from-ens", Some("px.dcl.eth")),
            ]),
            _ => (),
        })),
        ..Default::default()
    }
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn portable_experiences() {
    let script = r#"
        const px = require('~system/PortableExperiences');
        schedule([
            ['spawn', () => px.spawn({ pid: 'urn:px' })],
            ['spawn, by name', () => px.spawn({ ens: 'px.dcl.eth' })],
            ['spawn, both', () => px.spawn({ pid: 'urn:px', ens: 'px.dcl.eth' })],
            ['spawn, neither', () => px.spawn({})],
            ['kill', () => px.kill({ pid: 'urn:px' })],
            ['kill, a stranger', () => px.kill({ pid: 'urn:other' })],
            // V8's module answers `{}`, the method `{ status: false }` as the SDK's typings have
            // it: an absent status reads as false
            ['exit', async () => {
                const { status, ...rest } = await px.exit({});
                return { status: status ?? false, ...rest };
            }],
            ['getPortableExperiencesLoaded', () => px.getPortableExperiencesLoaded({})],
        ]);
    "#;
    compare_calls_with_v8(&[REPORT, SCHEDULE, script].concat(), engine, ticks_for(8));
}
