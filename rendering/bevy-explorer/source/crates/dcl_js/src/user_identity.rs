use std::{cell::RefCell, rc::Rc};

use bevy::log::debug;
use common::{
    profile::SerializedProfile,
    rpc::{RpcCall, RpcResultSender},
};
use serde::Serialize;

use dcl_types::{interface::crdt_context::CrdtContext, RpcCalls};

use super::State;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Snapshots {
    pub face256: String,
    pub body: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AvatarForUserData {
    pub body_shape: String,
    pub skin_color: String,
    pub hair_color: String,
    pub eye_color: String,
    pub wearables: Vec<String>,
    pub snapshots: Option<Snapshots>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct UserData {
    pub display_name: String,
    pub public_key: Option<String>,
    pub has_connected_web3: bool,
    pub user_id: String,
    pub version: i64,
    pub avatar: Option<AvatarForUserData>,
    pub has_claimed_name: bool,
}

pub struct UserEthAddress(pub String);

pub async fn op_get_user_data(state: Rc<RefCell<impl State>>) -> Result<UserData, anyhow::Error> {
    let (sx, rx) = RpcResultSender::<Result<SerializedProfile, ()>>::channel();

    let scene = state.borrow().borrow::<CrdtContext>().scene_id.0;
    debug!("[{scene:?}] -> op_get_user_data");

    state
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::GetUserData {
            user: None, // current user
            response: sx,
        })?;

    let profile = rx
        .await
        .map_err(|e| anyhow::anyhow!(e))?
        .map_err(|_| anyhow::anyhow!("Not found"))?;

    state
        .borrow_mut()
        .put(UserEthAddress(profile.eth_address.clone()));

    let user_data = UserData::try_from(profile)?;

    debug!("[{scene:?}] <- get_user_data {user_data:?}");
    Ok(user_data)
}

pub async fn op_get_player_data(
    state: Rc<RefCell<impl State>>,
    id: String,
) -> Result<UserData, anyhow::Error> {
    let (sx, rx) = RpcResultSender::<Result<SerializedProfile, ()>>::channel();

    let scene = state.borrow().borrow::<CrdtContext>().scene_id.0;
    debug!("[{scene:?}] -> op_get_player_data");

    state
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::GetUserData {
            user: Some(id),
            response: sx,
        })?;

    rx.await
        .map_err(|e| anyhow::anyhow!(e))?
        .map_err(|_| anyhow::anyhow!("Not found"))
        .and_then(|profile| Ok(UserData::try_from(profile)?))
}

impl TryFrom<SerializedProfile> for UserData {
    type Error = serde_json::Error;

    fn try_from(profile: SerializedProfile) -> Result<Self, Self::Error> {
        Ok(Self {
            display_name: profile.name,
            public_key: Some(profile.eth_address.clone()),
            has_connected_web3: profile.has_connected_web3.unwrap_or_default(),
            user_id: profile.user_id.unwrap_or_default(),
            version: profile.version,
            avatar: Some(AvatarForUserData {
                body_shape: profile.avatar.body_shape.unwrap_or_default(),
                skin_color: serde_json::to_string(&profile.avatar.skin.unwrap_or_default())?,
                hair_color: serde_json::to_string(&profile.avatar.hair.unwrap_or_default())?,
                eye_color: serde_json::to_string(&profile.avatar.eyes.unwrap_or_default())?,
                wearables: profile.avatar.wearables,
                snapshots: profile.avatar.snapshots.map(|s| Snapshots {
                    face256: s.face256,
                    body: s.body,
                }),
            }),
            has_claimed_name: profile.has_claimed_name,
        })
    }
}
