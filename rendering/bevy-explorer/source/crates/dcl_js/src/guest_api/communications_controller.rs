use super::prelude::*;
use crate::comms;

pub const METHODS: &[&str] = &["SendBinary", "Send"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "SendBinary" => {
            let request = decode::<proto::SendBinaryRequest>(request)?;
            // `data` is the older form, a broadcast; so is `peer_data` with no address
            let mut messages = request
                .data
                .into_iter()
                .map(|data| (data, None))
                .collect::<Vec<_>>();
            for peer in request.peer_data {
                let recipients = if peer.address.is_empty() {
                    vec![None]
                } else {
                    peer.address.into_iter().map(Some).collect()
                };
                for recipient in recipients {
                    messages.extend(
                        peer.data
                            .iter()
                            .map(|data| (data.clone(), recipient.clone())),
                    );
                }
            }
            for (data, recipient) in messages {
                comms::op_comms_send_binary_single(state.clone(), data, recipient)
                    .await
                    .map_err(text)?;
            }
            let data = comms::op_comms_recv_binary(state).await.map_err(text)?;
            Ok(proto::SendBinaryResponse { data }.encode_to_vec())
        }
        "Send" => {
            let request = decode::<proto::RealSendRequest>(request)?;
            comms::op_comms_send_string(state, request.message)
                .await
                .map_err(text)?;
            Ok(proto::RealSendResponse {}.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
