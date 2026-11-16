use super::{prelude::*, user_identity::user_data};
use crate::{player, user_identity};

pub const METHODS: &[&str] = &["GetPlayerData", "GetPlayersInScene", "GetConnectedPlayers"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "GetPlayerData" => {
            let request = decode::<proto::GetPlayerDataRequest>(request)?;
            let data = user_identity::op_get_player_data(state, request.user_id)
                .await
                .map_err(text)?;
            Ok(proto::PlayersGetUserDataResponse {
                data: Some(user_data(data)),
            }
            .encode_to_vec())
        }
        "GetPlayersInScene" => {
            let players = player::op_get_players_in_scene(state).await.map_err(text)?;
            Ok(player_list(players))
        }
        "GetConnectedPlayers" => {
            let players = player::op_get_connected_players(state)
                .await
                .map_err(text)?;
            Ok(player_list(players))
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

fn player_list(addresses: Vec<String>) -> Vec<u8> {
    proto::PlayerListResponse {
        players: addresses
            .into_iter()
            .map(|user_id| proto::Player { user_id })
            .collect(),
    }
    .encode_to_vec()
}
