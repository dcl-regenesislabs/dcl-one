//! The CRDT exchange is not here: a guest has `dcl.crdt_send` and `dcl.crdt_recv` for it.

use super::prelude::*;
use crate::{engine, events};

pub const METHODS: &[&str] = &["Subscribe", "Unsubscribe", "SendBatch", "IsServer"];
pub const SYNC: &[&str] = METHODS;

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "Subscribe" => {
            let request = decode::<proto::SubscribeRequest>(request)?;
            events::op_subscribe(&mut *state.borrow_mut(), &request.event_id).map_err(text)?;
            Ok(proto::SubscribeResponse {}.encode_to_vec())
        }
        "Unsubscribe" => {
            let request = decode::<proto::UnsubscribeRequest>(request)?;
            events::op_unsubscribe(&mut *state.borrow_mut(), &request.event_id);
            Ok(proto::UnsubscribeResponse {}.encode_to_vec())
        }
        "SendBatch" => {
            // the request is the older SDK's entity actions, which this engine never read
            let events = events::op_send_batch(&mut *state.borrow_mut())
                .into_iter()
                .map(|event| proto::EventData {
                    r#type: proto::EventDataType::EdtGeneric as i32,
                    generic: Some(proto::GenericPayload {
                        event_id: event.generic.event_id,
                        event_data: event.generic.event_data,
                    }),
                    ..Default::default()
                })
                .collect();
            Ok(proto::SendBatchResponse { events }.encode_to_vec())
        }
        "IsServer" => Ok(proto::IsServerResponse {
            is_server: engine::op_is_server(state),
        }
        .encode_to_vec()),
        _ => unreachable!("a method in METHODS and not here"),
    }
}
