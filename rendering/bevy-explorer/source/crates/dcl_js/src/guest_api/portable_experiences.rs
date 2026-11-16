use common::rpc::SpawnResponse;

use super::prelude::*;
use crate::portables;

pub const METHODS: &[&str] = &["Spawn", "Kill", "Exit", "GetPortableExperiencesLoaded"];
pub const SYNC: &[&str] = &["Exit"];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "Spawn" => {
            let request = decode::<proto::SpawnRequest>(request)?;
            let spawned = portables::op_portable_spawn(state, request.pid, request.ens)
                .await
                .map_err(text)?;
            Ok(message(spawned).encode_to_vec())
        }
        "Kill" => {
            let request = decode::<proto::KillRequest>(request)?;
            let status = portables::op_portable_kill(state, request.pid)
                .await
                .map_err(text)?;
            Ok(proto::KillResponse { status }.encode_to_vec())
        }
        "Exit" => {
            // the request has no fields, so it logs as the empty object
            crate::op_error(
                state,
                "ERROR \"PortableExperiences::exit not implemented\" Object {}".to_owned(),
            );
            Ok(proto::ExitResponse::default().encode_to_vec())
        }
        "GetPortableExperiencesLoaded" => {
            let loaded = portables::op_portable_list(state).await.map_err(text)?;
            Ok(proto::GetPortableExperiencesLoadedResponse {
                loaded: loaded.into_iter().map(message).collect(),
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

fn message(spawned: SpawnResponse) -> proto::SpawnResponse {
    proto::SpawnResponse {
        pid: spawned.pid,
        parent_cid: spawned.parent_cid,
        name: spawned.name,
        ens: spawned.ens,
    }
}
