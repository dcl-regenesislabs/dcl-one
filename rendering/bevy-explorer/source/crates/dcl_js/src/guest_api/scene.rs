use dcl_component::proto_components::common::ContentMapping;

use super::prelude::*;
use crate::runtime;

pub const METHODS: &[&str] = &["GetSceneInfo"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, _request: &[u8]) -> Reply {
    match method {
        "GetSceneInfo" => {
            let scene = runtime::scene_information(state).await.map_err(text)?;
            Ok(proto::GetSceneResponse {
                cid: scene.urn,
                metadata: scene.metadata_json,
                base_url: scene.base_url,
                contents: scene
                    .content
                    .into_iter()
                    .map(|entry| ContentMapping {
                        file: entry.file,
                        hash: entry.hash,
                    })
                    .collect(),
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
