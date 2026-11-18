use dcl_component::proto_components::common::sdk;

use super::prelude::*;
use crate::user_identity::{self, UserData};

pub const METHODS: &[&str] = &["GetUserPublicKey", "GetUserData"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, _request: &[u8]) -> Reply {
    match method {
        "GetUserPublicKey" => {
            let data = user_identity::op_get_user_data(state).await.map_err(text)?;
            Ok(proto::GetUserPublicKeyResponse {
                address: data.public_key,
            }
            .encode_to_vec())
        }
        "GetUserData" => {
            let data = user_identity::op_get_user_data(state).await.map_err(text)?;
            Ok(proto::GetUserDataResponse {
                data: Some(user_data(data)),
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

/// A profile as `UserIdentity` and `Players` answer with it.
pub(super) fn user_data(data: UserData) -> sdk::UserData {
    sdk::UserData {
        display_name: data.display_name,
        public_key: data.public_key,
        has_connected_web3: data.has_connected_web3,
        user_id: data.user_id,
        // the message has 32 bits for it: a version beyond them is given as the most they hold
        version: data.version.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        avatar: data.avatar.map(|avatar| sdk::AvatarForUserData {
            body_shape: avatar.body_shape,
            skin_color: avatar.skin_color,
            hair_color: avatar.hair_color,
            eye_color: avatar.eye_color,
            wearables: avatar.wearables,
            snapshots: avatar.snapshots.map(|snapshots| sdk::Snapshots {
                face256: snapshots.face256,
                body: snapshots.body,
            }),
        }),
        has_claimed_name: data.has_claimed_name,
    }
}
