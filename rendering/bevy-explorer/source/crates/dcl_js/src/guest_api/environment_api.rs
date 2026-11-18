use common::structs::TimeOfDay;
use dcl_component::proto_components::common::ContentMapping;

use super::prelude::*;
use crate::runtime;

pub const METHODS: &[&str] = &[
    "GetBootstrapData",
    "IsPreviewMode",
    "GetPlatform",
    "AreUnsafeRequestAllowed",
    "GetCurrentRealm",
    "GetExplorerConfiguration",
    "GetDecentralandTime",
];
pub const SYNC: &[&str] = &[
    "GetPlatform",
    "AreUnsafeRequestAllowed",
    "GetExplorerConfiguration",
    "GetDecentralandTime",
];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, _request: &[u8]) -> Reply {
    match method {
        "GetBootstrapData" => {
            let scene = runtime::scene_information(state).await.map_err(text)?;
            Ok(proto::BootstrapDataResponse {
                id: scene.urn,
                base_url: scene.base_url,
                entity: Some(proto::MinimalRunnableEntity {
                    content: scene
                        .content
                        .into_iter()
                        .map(|entry| ContentMapping {
                            file: entry.file,
                            hash: entry.hash,
                        })
                        .collect(),
                    metadata_json: scene.metadata_json,
                }),
                use_f_p_s_throttling: false,
            }
            .encode_to_vec())
        }
        "IsPreviewMode" => {
            let realm = runtime::realm_information(state).await.map_err(text)?;
            Ok(proto::PreviewModeResponse {
                is_preview: realm.is_preview,
            }
            .encode_to_vec())
        }
        "GetPlatform" => Ok(proto::GetPlatformResponse {
            platform: runtime::op_get_platform(&*state.borrow()),
        }
        .encode_to_vec()),
        "AreUnsafeRequestAllowed" => {
            Ok(proto::AreUnsafeRequestAllowedResponse { status: false }.encode_to_vec())
        }
        "GetCurrentRealm" => {
            let realm = runtime::realm_information(state).await.map_err(text)?;
            Ok(proto::GetCurrentRealmResponse {
                current_realm: Some(proto::EnvironmentRealm {
                    domain: realm.base_url,
                    // realms have no layers any more, and the room is not told here
                    layer: String::new(),
                    room: String::new(),
                    server_name: realm.realm_name.clone(),
                    display_name: realm.realm_name,
                    protocol: "v3".to_owned(),
                }),
            }
            .encode_to_vec())
        }
        "GetExplorerConfiguration" => Ok(proto::GetExplorerConfigurationResponse {
            client_uri: "bevy-explorer".to_owned(),
            configurations: Default::default(),
        }
        .encode_to_vec()),
        "GetDecentralandTime" => {
            // the message has whole seconds
            let seconds = state.borrow().borrow::<TimeOfDay>().time as i32;
            Ok(proto::GetDecentralandTimeResponse { seconds }.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
