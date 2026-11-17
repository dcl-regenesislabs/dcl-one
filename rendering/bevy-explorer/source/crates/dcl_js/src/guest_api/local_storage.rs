//! `localStorage` for a guest that has none: its object's calls, answered by the store the
//! host put in the scene's state (`crate::local_storage`).
//!
//! A call is a JSON array, the operation's name and then what it takes, and the answer is JSON:
//! `["length"]` a number, `["key", index]` and `["get", key]` a string or null, `["keys"]` an
//! array, `["set", key, value]` whether it was stored (it is not where the store is full), and
//! `["remove", key]` and `["clear"]` null. A key is the player's own: the store keeps it by
//! their address.

use serde_json::{json, Value};

use super::prelude::*;
use crate::local_storage::LocalStorage;

pub const METHODS: &[&str] = &["Op"];
pub const SYNC: &[&str] = METHODS;

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "Op" => {
            let asked: Vec<Value> = serde_json::from_slice(request).map_err(|e| e.to_string())?;
            let text = |at: usize| asked.get(at).and_then(Value::as_str).unwrap_or_default();
            let mut state = state.borrow_mut();
            let address = crate::player_identity(&*state)
                .map(|identity| identity.address)
                .unwrap_or_default();
            let storage = state
                .try_borrow_mut::<LocalStorage>()
                .ok_or("this host has no localStorage")?;
            let answer = match text(0) {
                "length" => json!(storage.keys(&address).count()),
                "key" => {
                    let index = asked.get(1).and_then(Value::as_u64).unwrap_or_default();
                    json!(storage.keys(&address).nth(index as usize))
                }
                "keys" => json!(storage.keys(&address).collect::<Vec<_>>()),
                "get" => json!(storage.get(&address, text(1))),
                "set" => json!(storage.set(&address, text(1), text(2))),
                "remove" => {
                    storage.remove(&address, text(1));
                    Value::Null
                }
                "clear" => {
                    storage.clear(&address);
                    Value::Null
                }
                other => return Err(format!("{other} is not something localStorage does")),
            };
            serde_json::to_vec(&answer).map_err(|e| e.to_string())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
