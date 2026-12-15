use super::prelude::*;
use crate::comms;

pub const METHODS: &[&str] = &["SendBinary", "Send"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "SendBinary" => {
            let request = decode::<proto::SendBinaryRequest>(request)?;
            // `data` is the older form, a broadcast; so is `peer_data` with no address
            let mut groups = vec![(request.data, vec![None])];
            groups.extend(request.peer_data.into_iter().map(|peer| {
                let recipients = if peer.address.is_empty() {
                    vec![None]
                } else {
                    peer.address.into_iter().map(Some).collect()
                };
                (peer.data, recipients)
            }));
            let total: u64 = groups
                .iter()
                .map(|(data, recipients)| data.len() as u64 * recipients.len() as u64)
                .sum();
            let mut done = 0u64;
            'send: for (data, recipients) in &groups {
                for recipient in recipients {
                    for message in data {
                        done += 1;
                        let can_send_more = comms::op_comms_send_binary_single(
                            state.clone(),
                            message,
                            recipient.clone(),
                        )
                        .await
                        .map_err(text)?;
                        if !can_send_more {
                            comms::op_comms_drop_binary(state.clone(), total.saturating_sub(done));
                            break 'send;
                        }
                    }
                }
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

#[cfg(test)]
mod tests {
    use common::rpc::{PeerMessage, RpcCall};
    use dcl_types::{
        CommsMessageType, RpcCalls, SceneElapsedTime, SceneLogMessage, SceneResourceCounters,
        MAX_BINARY_MESSAGE_BYTES, MAX_RPC_CALLS_PER_TICK,
    };

    use super::*;
    use crate::test_state::TestState;

    fn scene_state() -> Rc<RefCell<TestState>> {
        let mut state = TestState::default();
        state.put(RpcCalls::default());
        state.put(SceneResourceCounters::default());
        state.put(SceneElapsedTime(0.0));
        state.put(Vec::<SceneLogMessage>::default());
        Rc::new(RefCell::new(state))
    }

    fn send_binary(state: &Rc<RefCell<TestState>>, request: proto::SendBinaryRequest) -> Reply {
        futures_lite::future::block_on(call(state.clone(), "SendBinary", &request.encode_to_vec()))
    }

    #[test]
    fn an_oversized_message_drops_only_itself_and_the_tick_still_receives() {
        let state = scene_state();
        let oversized = vec![0; MAX_BINARY_MESSAGE_BYTES + 1];

        send_binary(
            &state,
            proto::SendBinaryRequest {
                data: vec![vec![1], oversized.clone(), vec![2]],
                peer_data: vec![proto::PeerMessageData {
                    data: vec![oversized.clone(), vec![3]],
                    address: vec![],
                }],
            },
        )
        .unwrap();
        let calls = std::mem::take(&mut **state.borrow_mut().borrow_mut::<RpcCalls>());
        let mut sent = Vec::new();
        let mut bus = None;
        for call in calls {
            match call {
                RpcCall::SendMessageBus { data, .. } => sent.push(data),
                RpcCall::SubscribeBinaryBus { sender } => bus = Some(sender),
                _ => panic!("unexpected call"),
            }
        }
        let binary = CommsMessageType::Binary as u8;
        assert_eq!(sent, [vec![binary, 1], vec![binary, 2], vec![binary, 3]]);

        let sender = "0x1111111111111111111111111111111111111111";
        bus.expect("the tick subscribed to the bus")
            .send(PeerMessage {
                sender: sender.to_owned(),
                data: vec![4],
            })
            .unwrap();
        let reply = send_binary(
            &state,
            proto::SendBinaryRequest {
                data: vec![oversized],
                peer_data: vec![],
            },
        )
        .unwrap();
        let mut expected = vec![sender.len() as u8];
        expected.extend(sender.as_bytes());
        expected.push(4);
        assert_eq!(
            proto::SendBinaryResponse::decode(reply.as_slice())
                .unwrap()
                .data,
            [expected]
        );
    }

    #[test]
    fn messages_past_the_send_budget_drop_only_themselves_and_the_tick_still_receives() {
        let state = scene_state();
        let max = comms::MAX_SEND_MESSAGES_PER_TICK;

        send_binary(
            &state,
            proto::SendBinaryRequest {
                data: vec![vec![1]; max + 2],
                peer_data: vec![],
            },
        )
        .unwrap();
        let calls = std::mem::take(&mut **state.borrow_mut().borrow_mut::<RpcCalls>());
        let sent = calls
            .iter()
            .filter(|call| matches!(call, RpcCall::SendMessageBus { .. }))
            .count();
        assert_eq!(sent, max);
        assert!(calls
            .iter()
            .any(|call| matches!(call, RpcCall::SubscribeBinaryBus { .. })));
        assert_eq!(
            state
                .borrow()
                .borrow::<SceneResourceCounters>()
                .comms_msgs_dropped,
            2
        );
    }

    #[test]
    fn once_the_budget_is_used_up_the_rest_of_the_batch_is_counted_without_sending() {
        let state = scene_state();
        let max = comms::MAX_SEND_MESSAGES_PER_TICK;
        let addresses = vec![
            "0x1111111111111111111111111111111111111111".to_owned(),
            "0x2222222222222222222222222222222222222222".to_owned(),
        ];

        send_binary(
            &state,
            proto::SendBinaryRequest {
                data: vec![],
                peer_data: vec![
                    proto::PeerMessageData {
                        data: vec![vec![1]; 300],
                        address: addresses,
                    },
                    proto::PeerMessageData {
                        data: vec![vec![0; MAX_BINARY_MESSAGE_BYTES + 1]],
                        address: vec![],
                    },
                ],
            },
        )
        .unwrap();
        let state = state.borrow();
        let calls = state.borrow::<RpcCalls>();
        let sent = calls
            .iter()
            .filter(|call| matches!(call, RpcCall::SendMessageBus { .. }))
            .count();
        assert_eq!(sent, max);
        assert!(calls
            .iter()
            .any(|call| matches!(call, RpcCall::SubscribeBinaryBus { .. })));
        assert_eq!(
            state.borrow::<SceneResourceCounters>().comms_msgs_dropped,
            (601 - max) as u64
        );
        // the oversized message after the budget ran out never reached the op
        let logs = state.borrow::<Vec<SceneLogMessage>>();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].message.contains("messages this tick"));
    }

    fn fill_rpc_queue(state: &Rc<RefCell<TestState>>, leave: usize) {
        let mut state = state.borrow_mut();
        let calls = state.borrow_mut::<RpcCalls>();
        while calls.len() < MAX_RPC_CALLS_PER_TICK - leave {
            calls
                .push(RpcCall::MoveCamera {
                    facing: Default::default(),
                })
                .unwrap();
        }
    }

    #[test]
    fn a_full_rpc_queue_drops_the_rest_of_the_batch_and_the_tick_still_receives() {
        let state = scene_state();
        let empty = proto::SendBinaryRequest {
            data: vec![],
            peer_data: vec![],
        };
        send_binary(&state, empty.clone()).unwrap();
        let calls = std::mem::take(&mut **state.borrow_mut().borrow_mut::<RpcCalls>());
        let Some(RpcCall::SubscribeBinaryBus { sender: bus }) = calls.into_iter().next() else {
            panic!("the first tick subscribes to the bus");
        };
        let sender = "0x1111111111111111111111111111111111111111";
        bus.send(PeerMessage {
            sender: sender.to_owned(),
            data: vec![9],
        })
        .unwrap();

        fill_rpc_queue(&state, 2);
        let reply = send_binary(
            &state,
            proto::SendBinaryRequest {
                data: vec![vec![1], vec![2], vec![3], vec![4]],
                peer_data: vec![],
            },
        )
        .unwrap();
        let mut expected = vec![sender.len() as u8];
        expected.extend(sender.as_bytes());
        expected.push(9);
        assert_eq!(
            proto::SendBinaryResponse::decode(reply.as_slice())
                .unwrap()
                .data,
            [expected]
        );
        let state = state.borrow();
        let sent: Vec<_> = state
            .borrow::<RpcCalls>()
            .iter()
            .filter_map(|call| match call {
                RpcCall::SendMessageBus { data, .. } => Some(data[1]),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [1, 2]);
        let counters = state.borrow::<SceneResourceCounters>();
        assert_eq!(counters.comms_msgs_out, 2);
        assert_eq!(counters.comms_msgs_dropped, 2);
        let logs = state.borrow::<Vec<SceneLogMessage>>();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].message.contains("RPC calls this tick"));
    }

    #[test]
    fn a_full_rpc_queue_on_the_first_tick_subscribes_on_the_next() {
        let state = scene_state();
        fill_rpc_queue(&state, 0);
        let reply = send_binary(
            &state,
            proto::SendBinaryRequest {
                data: vec![vec![1]],
                peer_data: vec![],
            },
        )
        .unwrap();
        assert!(proto::SendBinaryResponse::decode(reply.as_slice())
            .unwrap()
            .data
            .is_empty());
        state.borrow_mut().borrow_mut::<RpcCalls>().clear();

        send_binary(
            &state,
            proto::SendBinaryRequest {
                data: vec![],
                peer_data: vec![],
            },
        )
        .unwrap();
        assert!(state
            .borrow()
            .borrow::<RpcCalls>()
            .iter()
            .any(|call| matches!(call, RpcCall::SubscribeBinaryBus { .. })));
    }
}
