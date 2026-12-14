use std::{cell::RefCell, rc::Rc};

use bevy::log::{debug, warn};
use common::{
    rpc::{PeerMessage, RpcCall, RpcStreamReceiver, RpcStreamSender},
    util::AsH160,
};

use dcl_types::{
    interface::crdt_context::CrdtContext, CommsMessageType, RpcCalls, SceneElapsedTime,
    SceneLogLevel, SceneResourceCounters,
};

use super::State;

use dcl_types::MAX_BINARY_MESSAGE_BYTES;
use dcl_types::MAX_COMMS_MESSAGE_BYTES;
use dcl_types::MAX_RPC_CALLS_PER_TICK;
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

// Set once a scene has been told a binary message was dropped, one per reason.
struct OversizedBinaryWarned;
struct OverBudgetBinaryWarned;
struct RpcQueueFullBinaryWarned;
struct SubscribeDeferredWarned;

/// Counts one outbound message (binary or topic) the scene's ops dropped.
pub(crate) fn count_dropped(state: &mut impl State) -> u64 {
    let counters = state.borrow_mut::<SceneResourceCounters>();
    counters.comms_msgs_dropped = counters.comms_msgs_dropped.saturating_add(1);
    counters.comms_msgs_dropped
}

/// Logs `message` and adds it to the scene console the first time per scene and `Warned`;
/// returns false, doing nothing, after that.
fn warn_once<Warned: 'static>(state: &mut impl State, warned: Warned, message: String) -> bool {
    if state.has::<Warned>() {
        return false;
    }
    state.put(warned);
    let scene = state
        .try_borrow::<CrdtContext>()
        .map(|context| context.hash.clone())
        .unwrap_or_default();
    let message = format!("{message} (warned once per scene)");
    warn!("scene {scene}: {message}");
    let time = state.borrow::<SceneElapsedTime>().0;
    super::push_scene_log(state, SceneLogLevel::SceneError, message, time);
    true
}

/// Drops only this message: an error would end the scene's send loop, losing the rest of the
/// batch and the tick's receive. Counted, and warned once per scene and reason.
fn drop_binary<Warned: 'static>(state: &mut impl State, warned: Warned, reason: String) {
    let dropped = count_dropped(state);
    if !warn_once(state, warned, format!("binary message not sent: {reason}")) {
        debug!("scene binary message dropped: {reason} ({dropped} dropped so far)");
    }
}

/// Counts the rest of a batch as dropped once nothing more can be sent this tick (send budget
/// used up or RPC queue full), so the caller need not send each one. A no-op otherwise.
pub fn op_comms_drop_binary(state: Rc<RefCell<impl State>>, count: u64) {
    let mut state = state.borrow_mut();
    let exhausted = state
        .try_borrow::<CommsSendBudget>()
        .is_some_and(|budget| budget.sent >= MAX_SEND_MESSAGES_PER_TICK)
        || state
            .try_borrow::<RpcCalls>()
            .is_some_and(RpcCalls::is_full);
    if exhausted {
        let counters = state.borrow_mut::<SceneResourceCounters>();
        counters.comms_msgs_dropped = counters.comms_msgs_dropped.saturating_add(count);
    }
}

struct BinaryBusReceiver(RpcStreamReceiver<PeerMessage>);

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
    let bytes = message.len() as u64;
    let mut data = vec![CommsMessageType::String as u8];
    data.extend(message.into_bytes());
    state
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::SendMessageBus {
            data,
            recipient: None,
        })?;
    let counters = state.borrow_mut::<SceneResourceCounters>();
    counters.comms_msgs_out += 1;
    counters.comms_bytes_out += bytes;
    Ok(())
}

/// `Ok(true)`: sent, or dropped for size; go on with the batch. `Ok(false)`: the tick's send
/// budget is used up or its RPC queue is full, so this message is dropped and the caller hands
/// the rest of the batch to `op_comms_drop_binary`.
pub async fn op_comms_send_binary_single(
    state: Rc<RefCell<impl State>>,
    message: impl AsRef<[u8]>,
    recipient: Option<String>,
) -> Result<bool, anyhow::Error> {
    debug!("op_comms_send_binary_single");
    let mut state = state.borrow_mut();
    if message.as_ref().len() > MAX_BINARY_MESSAGE_BYTES {
        let len = message.as_ref().len();
        let reason = format!("{len} bytes, the limit is {MAX_BINARY_MESSAGE_BYTES} bytes");
        drop_binary(&mut *state, OversizedBinaryWarned, reason);
        return Ok(true);
    }
    if state.borrow::<RpcCalls>().is_full() {
        let reason = format!("the scene made {MAX_RPC_CALLS_PER_TICK} RPC calls this tick");
        drop_binary(&mut *state, RpcQueueFullBinaryWarned, reason);
        return Ok(false);
    }
    if !try_spend_budget(&mut *state) {
        let reason = format!("the scene sent {MAX_SEND_MESSAGES_PER_TICK} messages this tick");
        drop_binary(&mut *state, OverBudgetBinaryWarned, reason);
        return Ok(false);
    }

    let mut data = vec![CommsMessageType::Binary as u8];
    data.extend(message.as_ref());

    let recipient = recipient.and_then(|r| r.as_h160());
    state
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::SendMessageBus { data, recipient })?;

    let counters = state.borrow_mut::<SceneResourceCounters>();
    counters.comms_msgs_out += 1;
    counters.comms_bytes_out += message.as_ref().len() as u64;
    Ok(true)
}

pub async fn op_comms_recv_binary(
    state: Rc<RefCell<impl State>>,
) -> Result<Vec<Vec<u8>>, anyhow::Error> {
    debug!("op_comms_recv_binary");
    let mut state = state.borrow_mut();

    let mut results = Vec::default();

    if !state.has::<BinaryBusReceiver>() {
        let (sx, rx) =
            RpcStreamSender::<PeerMessage>::channel_with_capacity(MAX_NETWORK_MESSAGE_QUEUE);
        // a full RPC queue subscribes next tick rather than failing the send batch
        if state
            .borrow_mut::<RpcCalls>()
            .push(RpcCall::SubscribeBinaryBus { sender: sx })
            .is_err()
        {
            let message = "binary message subscribe deferred: this tick's RPC queue is full";
            warn_once(&mut *state, SubscribeDeferredWarned, message.to_owned());
            return Ok(results);
        }
        state.put(BinaryBusReceiver(rx));
    }

    let mut bytes_in = 0u64;
    let rx = state.borrow_mut::<BinaryBusReceiver>();
    while let Ok(PeerMessage { sender, data }) = rx.0.try_recv() {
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
    use dcl_types::SceneLogMessage;

    #[test]
    fn scene_binary_op_checks_the_receiver_limit_before_spending_budget() {
        let mut state = TestState::default();
        state.put(RpcCalls::default());
        state.put(SceneResourceCounters::default());
        state.put(SceneElapsedTime(0.0));
        state.put(Vec::<SceneLogMessage>::default());
        let state = Rc::new(RefCell::new(state));
        let send = |size| {
            futures_lite::future::block_on(op_comms_send_binary_single(
                state.clone(),
                vec![0; size],
                None,
            ))
        };
        assert!(send(MAX_BINARY_MESSAGE_BYTES + 1).unwrap());
        assert!(!state.borrow().has::<CommsSendBudget>());
        assert!(state.borrow().borrow::<RpcCalls>().is_empty());
        assert!(send(MAX_BINARY_MESSAGE_BYTES).unwrap());
        assert_eq!(state.borrow().borrow::<CommsSendBudget>().sent, 1);
        assert_eq!(
            state
                .borrow()
                .borrow::<SceneResourceCounters>()
                .comms_bytes_out,
            MAX_BINARY_MESSAGE_BYTES as u64
        );
    }

    #[test]
    fn a_drop_on_a_full_counter_stays_at_the_maximum() {
        let mut state = TestState::default();
        state.put(SceneResourceCounters {
            comms_msgs_dropped: u64::MAX,
            ..Default::default()
        });
        assert_eq!(count_dropped(&mut state), u64::MAX);
    }

    #[test]
    fn an_oversized_binary_message_is_reported_once_to_the_scene_console() {
        let mut state = TestState::default();
        state.put(RpcCalls::default());
        state.put(SceneResourceCounters::default());
        state.put(SceneElapsedTime(1.0));
        state.put(Vec::<SceneLogMessage>::default());
        let state = Rc::new(RefCell::new(state));
        for _ in 0..3 {
            futures_lite::future::block_on(op_comms_send_binary_single(
                state.clone(),
                vec![0; MAX_BINARY_MESSAGE_BYTES + 1],
                None,
            ))
            .unwrap();
        }
        let state = state.borrow();
        let logs = state.borrow::<Vec<SceneLogMessage>>();
        assert_eq!(logs.len(), 1);
        assert!(matches!(logs[0].level, SceneLogLevel::SceneError));
        assert!(logs[0]
            .message
            .contains(&format!("{} bytes", MAX_BINARY_MESSAGE_BYTES + 1)));
        assert!(logs[0]
            .message
            .contains(&format!("{MAX_BINARY_MESSAGE_BYTES} bytes")));
        assert_eq!(
            state.borrow::<SceneResourceCounters>().comms_msgs_dropped,
            3
        );
    }

    #[test]
    fn a_binary_message_past_the_send_budget_is_dropped_counted_and_reported_once() {
        let mut state = TestState::default();
        state.put(RpcCalls::default());
        state.put(SceneResourceCounters::default());
        state.put(SceneElapsedTime(1.0));
        state.put(Vec::<SceneLogMessage>::default());
        state.put(CommsSendBudget {
            sent: MAX_SEND_MESSAGES_PER_TICK,
        });
        let state = Rc::new(RefCell::new(state));
        for _ in 0..3 {
            let can_send_more = futures_lite::future::block_on(op_comms_send_binary_single(
                state.clone(),
                vec![1],
                None,
            ))
            .unwrap();
            assert!(!can_send_more);
        }
        let state = state.borrow();
        assert!(state.borrow::<RpcCalls>().is_empty());
        let counters = state.borrow::<SceneResourceCounters>();
        assert_eq!(counters.comms_msgs_dropped, 3);
        assert_eq!(counters.comms_msgs_out, 0);
        let logs = state.borrow::<Vec<SceneLogMessage>>();
        assert_eq!(logs.len(), 1);
        assert!(logs[0]
            .message
            .contains(&format!("{MAX_SEND_MESSAGES_PER_TICK} messages this tick")));
    }

    #[test]
    fn a_deferred_binary_subscribe_is_reported_once_to_the_scene_console() {
        let mut state = TestState::default();
        let mut calls = RpcCalls::default();
        while !calls.is_full() {
            calls
                .push(RpcCall::MoveCamera {
                    facing: Default::default(),
                })
                .unwrap();
        }
        state.put(calls);
        state.put(SceneResourceCounters::default());
        state.put(SceneElapsedTime(1.0));
        state.put(Vec::<SceneLogMessage>::default());
        let state = Rc::new(RefCell::new(state));
        for _ in 0..3 {
            let received =
                futures_lite::future::block_on(op_comms_recv_binary(state.clone())).unwrap();
            assert!(received.is_empty());
        }
        let state = state.borrow();
        assert!(!state.has::<BinaryBusReceiver>());
        let logs = state.borrow::<Vec<SceneLogMessage>>();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].message.contains("subscribe deferred"));
    }

    #[test]
    fn the_rest_of_a_batch_is_counted_only_once_the_budget_is_used_up() {
        let mut state = TestState::default();
        state.put(SceneResourceCounters::default());
        let state = Rc::new(RefCell::new(state));
        op_comms_drop_binary(state.clone(), 5);
        state.borrow_mut().put(CommsSendBudget { sent: 1 });
        op_comms_drop_binary(state.clone(), 5);
        assert_eq!(
            state
                .borrow()
                .borrow::<SceneResourceCounters>()
                .comms_msgs_dropped,
            0
        );
        state.borrow_mut().put(CommsSendBudget {
            sent: MAX_SEND_MESSAGES_PER_TICK,
        });
        op_comms_drop_binary(state.clone(), 5);
        assert_eq!(
            state
                .borrow()
                .borrow::<SceneResourceCounters>()
                .comms_msgs_dropped,
            5
        );
    }
}
