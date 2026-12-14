//! Topic pub/sub as a JavaScript scene has it: the same subscriptions, limits and inbox.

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

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "GetActiveVideoStreams" => {
            let streams = comms_api::op_get_active_video_streams(state)
                .await
                .map_err(text)?;
            Ok(streams.encode_to_vec())
        }
        "SubscribeToTopic" => {
            let request = decode::<proto::SubscribeToTopicRequest>(request)?;
            comms_api::op_comms_subscribe_topic(state, Some(request.topic))
                .await
                .map_err(text)?;
            Ok(proto::SubscribeToTopicResponse {}.encode_to_vec())
        }
        "UnsubscribeFromTopic" => {
            let request = decode::<proto::UnsubscribeFromTopicRequest>(request)?;
            comms_api::op_comms_unsubscribe_topic(state, Some(request.topic))
                .await
                .map_err(text)?;
            Ok(proto::UnsubscribeFromTopicResponse {}.encode_to_vec())
        }
        "PublishData" => {
            let request = decode::<proto::PublishDataRequest>(request)?;
            comms_api::op_comms_publish_data(state, Some(request.topic), Some(request.data)).await;
            Ok(proto::PublishDataResponse {}.encode_to_vec())
        }
        "ConsumeMessages" => {
            let request = decode::<proto::ConsumeMessagesRequest>(request)?;
            let messages = comms_api::op_comms_consume_messages(state, Some(request.topic))
                .await
                .into_iter()
                .map(|message| proto::ConsumeMessages {
                    sender: message.sender,
                    data: message.data,
                })
                .collect();
            Ok(proto::ConsumeMessagesResponse { messages }.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
