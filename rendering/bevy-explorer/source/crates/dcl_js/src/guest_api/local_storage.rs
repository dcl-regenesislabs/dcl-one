//! `localStorage` for a guest that has none: its object's calls, answered by the store the
//! host put in the scene's state (`crate::local_storage`). A key is the player's own: the
//! store keeps it by their address (`crate::storage_address`), so there is no storage on a
//! scene server, nor until the player has signed in.

use super::prelude::*;
use crate::host_proto as proto;
use crate::local_storage::LocalStorage;

pub const METHODS: &[&str] = &[
    "Length",
    "Key",
    "Keys",
    "GetItem",
    "SetItem",
    "RemoveItem",
    "Clear",
];
pub const SYNC: &[&str] = METHODS;

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    let mut state = state.borrow_mut();
    let address = crate::storage_address(&*state).map_err(text)?;
    let storage = state
        .try_borrow_mut::<LocalStorage>()
        .ok_or("localStorage is not available: the player's storage is not open")?;
    Ok(match method {
        "Length" => proto::StorageLengthResponse {
            length: storage.keys(&address).count() as u32,
        }
        .encode_to_vec(),
        "Key" => {
            let request = decode::<proto::StorageKeyRequest>(request)?;
            proto::StorageKeyResponse {
                key: storage
                    .keys(&address)
                    .nth(request.index as usize)
                    .map(str::to_owned),
            }
            .encode_to_vec()
        }
        "Keys" => proto::StorageKeysResponse {
            keys: storage.keys(&address).map(str::to_owned).collect(),
        }
        .encode_to_vec(),
        "GetItem" => {
            let request = decode::<proto::StorageGetItemRequest>(request)?;
            proto::StorageGetItemResponse {
                value: storage.get(&address, &request.key).map(str::to_owned),
            }
            .encode_to_vec()
        }
        "SetItem" => {
            let request = decode::<proto::StorageSetItemRequest>(request)?;
            proto::StorageSetItemResponse {
                stored: storage.set(&address, &request.key, &request.value),
            }
            .encode_to_vec()
        }
        "RemoveItem" => {
            let request = decode::<proto::StorageRemoveItemRequest>(request)?;
            storage.remove(&address, &request.key);
            proto::StorageRemoveItemResponse {}.encode_to_vec()
        }
        "Clear" => {
            storage.clear(&address);
            proto::StorageClearResponse {}.encode_to_vec()
        }
        _ => unreachable!("a method in METHODS and not here"),
    })
}
