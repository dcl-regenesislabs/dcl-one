use std::{cell::RefCell, rc::Rc};

use bevy::log::debug;
use common::{
    rpc::{RpcCall, RpcStreamSender},
    util::AsH160,
};
use serde::{Deserialize, Serialize};

use dcl_types::{CommsMessageType, RpcCalls, SceneResourceCounters};

use super::State;

use dcl_types::MAX_BINARY_MESSAGE_BYTES;
use dcl_types::MAX_COMMS_MESSAGE_BYTES;
const MAX_NETWORK_MESSAGE_QUEUE: usize = 1024;
pub const MAX_SEND_MESSAGES_PER_TICK: usize = 512;

// Outbound message budget, reset each tick by `crdt_send_to_renderer`. Enforced in the op (not
// the JS wrapper) so a scene calling the op directly is still bounded.
#[derive(Default)]
pub struct CommsSendBudget {
    pub sent: usize,
}

pub(crate) fn try_spend_budget(state: &mut impl State) -> bool {
    if !state.has::<CommsSendBudget>() {
        state.put(CommsSendBudget::default());
    }
    let budget = state.borrow_mut::<CommsSendBudget>();
    if budget.sent >= MAX_SEND_MESSAGES_PER_TICK {
        return false;
    }
    budget.sent += 1;
    true
}

#[derive(Serialize, Deserialize)]
pub struct MessageBusMessage {
    sender: String,
    data: Vec<u8>,
}

struct BinaryBusReceiver(crate::subscription::Subscription<(String, Vec<u8>)>);

pub async fn op_comms_send_string(
    state: Rc<RefCell<impl State>>,
    message: String,
) -> Result<(), anyhow::Error> {
    debug!("op_comms_send_string");
    if message.len() > MAX_COMMS_MESSAGE_BYTES {
        anyhow::bail!(
            "message too large ({} > {MAX_COMMS_MESSAGE_BYTES} bytes)",
            message.len()
        );
    }
    let mut state = state.borrow_mut();
    if !try_spend_budget(&mut *state) {
        anyhow::bail!("per-tick message budget exhausted ({MAX_SEND_MESSAGES_PER_TICK})");
    }
    let mut data = vec![CommsMessageType::String as u8];
    data.extend(message.into_bytes());
    let counters = state.borrow_mut::<SceneResourceCounters>();
    counters.comms_msgs_out += 1;
    counters.comms_bytes_out += (data.len() - 1) as u64;
    state
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::SendMessageBus {
            data,
            recipient: None,
        })
}

pub async fn op_comms_send_binary_single(
    state: Rc<RefCell<impl State>>,
    message: impl AsRef<[u8]>,
    recipient: Option<String>,
) -> Result<(), anyhow::Error> {
    debug!("op_comms_send_binary_single");
    if message.as_ref().len() > MAX_BINARY_MESSAGE_BYTES {
        anyhow::bail!(
            "message too large ({} > {MAX_BINARY_MESSAGE_BYTES} bytes)",
            message.as_ref().len()
        );
    }
    let mut state = state.borrow_mut();
    if !try_spend_budget(&mut *state) {
        anyhow::bail!("per-tick message budget exhausted ({MAX_SEND_MESSAGES_PER_TICK})");
    }

    let mut data = vec![CommsMessageType::Binary as u8];
    data.extend(message.as_ref());

    let counters = state.borrow_mut::<SceneResourceCounters>();
    counters.comms_msgs_out += 1;
    counters.comms_bytes_out += message.as_ref().len() as u64;

    let recipient = recipient.and_then(|r| r.as_h160());

    state
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::SendMessageBus { data, recipient })
}

pub async fn op_comms_recv_binary(
    state: Rc<RefCell<impl State>>,
) -> Result<Vec<Vec<u8>>, anyhow::Error> {
    debug!("op_comms_recv_binary");
    let admission = {
        let mut state = state.borrow_mut();
        if !state.has::<BinaryBusReceiver>() {
            let (sender, receiver) =
                RpcStreamSender::channel_with_capacity(MAX_NETWORK_MESSAGE_QUEUE);
            let subscription =
                crate::subscription::register(&mut *state, sender, receiver, |sender| {
                    RpcCall::SubscribeBinaryBus { sender }
                })?;
            state.put(BinaryBusReceiver(subscription));
        }
        state.borrow::<BinaryBusReceiver>().0.admission.clone()
    };
    if let Some(admission) = admission {
        let result = admission.wait().await;
        let mut state = state.borrow_mut();
        if let Some(subscription) = state.try_borrow_mut::<BinaryBusReceiver>() {
            if subscription.0.is_pending(&admission) {
                if result.is_ok() {
                    subscription.0.admission = None;
                } else {
                    state.try_take::<BinaryBusReceiver>();
                }
            }
        }
        result?;
    }

    let mut state = state.borrow_mut();
    let mut results = Vec::default();
    let mut bytes_in = 0u64;
    let rx = state.borrow_mut::<BinaryBusReceiver>();
    while let Ok((sender, data)) = rx.0.receiver.try_recv() {
        bytes_in += data.len() as u64;
        let sender = sender.into_bytes();
        let mut response = vec![sender.len() as u8];
        response.extend(sender);
        response.extend(data);
        results.push(response);
    }

    let counters = state.borrow_mut::<SceneResourceCounters>();
    counters.comms_msgs_in += results.len() as u64;
    counters.comms_bytes_in += bytes_in;
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_state::TestState;

    #[test]
    fn scene_binary_op_checks_the_receiver_limit_before_spending_budget() {
        let mut state = TestState::default();
        state.put(RpcCalls::default());
        state.put(SceneResourceCounters::default());
        let state = Rc::new(RefCell::new(state));
        let send = |size| {
            futures_lite::future::block_on(op_comms_send_binary_single(
                state.clone(),
                vec![0; size],
                None,
            ))
        };
        assert!(send(MAX_BINARY_MESSAGE_BYTES + 1).is_err());
        assert!(!state.borrow().has::<CommsSendBudget>());
        assert!(send(MAX_BINARY_MESSAGE_BYTES).is_ok());
        assert_eq!(state.borrow().borrow::<CommsSendBudget>().sent, 1);
        assert_eq!(
            state
                .borrow()
                .borrow::<SceneResourceCounters>()
                .comms_bytes_out,
            MAX_BINARY_MESSAGE_BYTES as u64
        );
    }
}
