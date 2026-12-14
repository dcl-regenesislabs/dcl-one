use std::collections::HashMap;

use common::structs::TimeOfDay;
use dcl_component::proto_components::common::ContentMapping;

use super::prelude::*;
use crate::runtime;

pub const METHODS: &[&str] = &[
    "ReadFile",
    "GetWorldTime",
    "GetRealm",
    "GetSceneInformation",
    "GetExplorerInformation",
    "GetCameraFov",
];
pub const SYNC: &[&str] = &["GetWorldTime", "GetExplorerInformation", "GetCameraFov"];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "ReadFile" => {
            let request = decode::<proto::ReadFileRequest>(request)?;
            let file = runtime::op_read_file(state, request.file_name)
                .await
                .map_err(text)?;
            Ok(proto::ReadFileResponse {
                content: file.content,
                hash: file.hash,
            }
            .encode_to_vec())
        }
        "GetWorldTime" => {
            let state = state.borrow();
            let time = state.borrow::<TimeOfDay>();
            Ok(proto::GetWorldTimeResponse {
                // the message has whole seconds
                seconds: time.time as i32,
                locked: Some(time.locked),
                speed: Some(time.speed),
                follows_clock: Some(time.follows_clock),
            }
            .encode_to_vec())
        }
        "GetRealm" => {
            let realm_info = runtime::realm_information(state).await.map_err(text)?;
            Ok(proto::GetRealmResponse {
                realm_info: Some(realm_info),
            }
            .encode_to_vec())
        }
        "GetSceneInformation" => {
            let scene = runtime::scene_information(state).await.map_err(text)?;
            Ok(proto::CurrentSceneEntityResponse {
                urn: scene.urn,
                content: scene
                    .content
                    .into_iter()
                    .map(|entry| ContentMapping {
                        file: entry.file,
                        hash: entry.hash,
                    })
                    .collect(),
                metadata_json: scene.metadata_json,
                base_url: scene.base_url,
            }
            .encode_to_vec())
        }
        "GetExplorerInformation" => {
            let state = state.borrow();
            // `configurations.locale` is what the SDK's getPlayerLanguage reads
            let configurations = runtime::player_language(&*state)
                .map(|locale| HashMap::from([("locale".to_owned(), locale)]))
                .unwrap_or_default();
            Ok(proto::GetExplorerInformationResponse {
                agent: "bevy".to_owned(),
                platform: runtime::op_get_platform(&*state),
                configurations,
            }
            .encode_to_vec())
        }
        "GetCameraFov" => {
            let fov = runtime::op_camera_fov(state).await.map_err(text)?;
            Ok(proto::GetCameraFovResponse { fov }.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
