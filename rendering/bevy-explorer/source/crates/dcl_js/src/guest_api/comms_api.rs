//! Topic pub/sub is not wired to the transport: those methods answer with the documented
//! shapes, as empty.

use super::prelude::*;
use crate::comms_api;

pub const METHODS: &[&str] = &[
    "GetActiveVideoStreams",
    "SubscribeToTopic",
    "UnsubscribeFromTopic",
    "PublishData",
    "ConsumeMessages",
];
pub const SYNC: &[&str] = &[
    "SubscribeToTopic",
    "UnsubscribeFromTopic",
    "PublishData",
    "ConsumeMessages",
];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, _request: &[u8]) -> Reply {
    match method {
        "GetActiveVideoStreams" => {
            let streams = comms_api::op_get_active_video_streams(state)
                .await
                .map_err(text)?;
            Ok(streams.encode_to_vec())
        }
        "SubscribeToTopic" => Ok(proto::SubscribeToTopicResponse {}.encode_to_vec()),
        "UnsubscribeFromTopic" => Ok(proto::UnsubscribeFromTopicResponse {}.encode_to_vec()),
        "PublishData" => Ok(proto::PublishDataResponse {}.encode_to_vec()),
        "ConsumeMessages" => {
            Ok(proto::ConsumeMessagesResponse { messages: vec![] }.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
