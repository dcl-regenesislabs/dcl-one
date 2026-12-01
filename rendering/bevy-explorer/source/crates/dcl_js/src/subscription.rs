use std::{cell::RefCell, rc::Rc};

use common::rpc::{RpcCall, RpcOverloaded, RpcStreamReceiver, RpcStreamSender};
use dcl_types::{RpcCalls, SceneResponseSender};
use tokio::sync::{oneshot, Mutex};

use crate::State;

#[derive(Clone, Copy)]
enum AdmissionError {
    Closed,
    Overloaded(RpcOverloaded),
}

enum AdmissionState {
    Waiting(oneshot::Receiver<Result<(), RpcOverloaded>>),
    Finished(Result<(), AdmissionError>),
}

pub(crate) struct Admission(Mutex<AdmissionState>);

impl Admission {
    pub(crate) async fn wait(&self) -> anyhow::Result<()> {
        let mut state = self.0.lock().await;
        let result = match &mut *state {
            AdmissionState::Waiting(ack) => match ack.await {
                Ok(result) => result.map_err(AdmissionError::Overloaded),
                Err(_) => Err(AdmissionError::Closed),
            },
            AdmissionState::Finished(result) => *result,
        };
        *state = AdmissionState::Finished(result);
        match result {
            Ok(()) => Ok(()),
            Err(AdmissionError::Closed) => {
                anyhow::bail!("scene subscription closed before admission")
            }
            Err(AdmissionError::Overloaded(error)) => Err(error.into()),
        }
    }
}

pub(crate) struct Subscription<T> {
    pub(crate) receiver: RpcStreamReceiver<T>,
    pub(crate) admission: Option<Rc<Admission>>,
}

impl<T> Subscription<T> {
    /// Complete only the pending registration this caller joined. A later unsubscribe or
    /// retry may already have replaced it while the admission was in flight.
    pub(crate) async fn settle<S: State>(
        state: &RefCell<S>,
        admission: Option<Rc<Admission>>,
        current: impl FnOnce(&mut S) -> Option<&mut Self>,
        remove: impl FnOnce(&mut S),
    ) -> anyhow::Result<()> {
        let Some(admission) = admission else {
            return Ok(());
        };
        let result = admission.wait().await;
        let mut state = state.borrow_mut();
        if let Some(subscription) = current(&mut *state) {
            if subscription
                .admission
                .as_ref()
                .is_some_and(|pending| Rc::ptr_eq(pending, &admission))
            {
                if result.is_ok() {
                    subscription.admission = None;
                } else {
                    remove(&mut *state);
                }
            }
        }
        result
    }
}

pub(crate) fn register<T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static>(
    state: &mut impl State,
    sender: RpcStreamSender<T>,
    receiver: RpcStreamReceiver<T>,
    call: impl FnOnce(RpcStreamSender<T>) -> RpcCall,
) -> anyhow::Result<Subscription<T>> {
    let ipc_sender = state
        .try_borrow::<SceneResponseSender>()
        .filter(|sender| sender.supports_native_rpc_admission());
    let admission = if let Some(ipc_sender) = ipc_sender {
        let ack = sender.track_admission().expect("local scene subscription");
        ipc_sender.try_send_registration(call(sender))?;
        Some(Rc::new(Admission(Mutex::new(AdmissionState::Waiting(ack)))))
    } else {
        state.borrow_mut::<RpcCalls>().push(call(sender))?;
        None
    };
    Ok(Subscription {
        receiver,
        admission,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use common::rpc::{rmp_encode, RequestContext, SCENE_IPC_CONTEXT};
    use dcl_types::{scene_response_channel, SceneId, SceneRegistration, SceneResponse};
    use futures_lite::future::poll_once;
    use std::{cell::RefCell, pin::pin};

    use crate::{
        comms_api::{op_comms_subscribe_topic, op_comms_unsubscribe_topic},
        events::{op_send_batch, op_subscribe_checked},
        player::op_get_connected_players,
        test_state::TestState,
    };

    fn set_up() -> (
        Rc<RefCell<TestState>>,
        tokio::sync::mpsc::Receiver<SceneRegistration>,
    ) {
        let (sender, _ticks) = scene_response_channel();
        let (registrations, responses) = tokio::sync::mpsc::channel(8);
        let mut state = TestState::default();
        state.put(RpcCalls::default());
        let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state.put(SceneResponseSender::for_native_ipc(
            SceneId::DUMMY,
            sender,
            registrations,
            live,
        ));
        let (close_sender, _) = tokio::sync::mpsc::unbounded_channel();
        SCENE_IPC_CONTEXT.set(Some(RequestContext {
            registry: Default::default(),
            close_sender,
            next_id: 0,
        }));
        (Rc::new(RefCell::new(state)), responses)
    }

    fn signal(call: RpcCall, admit: bool) {
        let _ = rmp_encode(&call).unwrap();
        SCENE_IPC_CONTEXT.with_borrow_mut(|context| {
            let context = context.as_mut().unwrap();
            let endpoint = context.registry.get_mut(&context.next_id).unwrap();
            if admit {
                endpoint.take_admission().unwrap().send(Ok(())).unwrap();
            } else {
                endpoint.reject_overload();
            }
        });
    }

    #[tokio::test]
    async fn player_query_distinguishes_overload_from_a_closed_reply() {
        let (state, _) = set_up();
        let mut query = pin!(op_get_connected_players(state.clone()));
        assert!(poll_once(query.as_mut()).await.is_none());
        let call = state.borrow_mut().borrow_mut::<RpcCalls>().pop().unwrap();
        signal(call, false);
        assert!(query.await.unwrap_err().is::<RpcOverloaded>());

        let mut query = pin!(op_get_connected_players(state.clone()));
        assert!(poll_once(query.as_mut()).await.is_none());
        drop(state.borrow_mut().borrow_mut::<RpcCalls>().pop().unwrap());
        assert!(query.await.unwrap().is_empty());
    }

    #[test]
    fn a_full_registration_lane_rejects_without_using_a_tick_slot() {
        let (tick_tx, mut ticks) = tokio::sync::mpsc::channel(1);
        let (registration_tx, mut registrations) = tokio::sync::mpsc::channel(1);
        let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let sender =
            SceneResponseSender::for_native_ipc(SceneId::DUMMY, tick_tx, registration_tx, live);
        let mut state = TestState::default();
        state.put(sender.clone());

        let register_player = |state: &mut TestState| {
            let (sender, receiver) = RpcStreamSender::channel();
            register(state, sender, receiver, |sender| {
                RpcCall::SubscribePlayerConnected { sender }
            })
        };
        let _pending = register_player(&mut state).unwrap();
        let error = register_player(&mut state).err().unwrap();
        assert!(error.is::<RpcOverloaded>());

        sender.try_send(SceneResponse::WaitingForInspector).unwrap();
        assert!(matches!(
            ticks.try_recv(),
            Ok((_, SceneResponse::WaitingForInspector))
        ));
        assert!(matches!(
            registrations
                .try_recv()
                .map(SceneRegistration::into_response),
            Ok((
                _,
                SceneResponse::ImmediateRpcCall(RpcCall::SubscribePlayerConnected { .. })
            ))
        ));
    }

    #[test]
    fn one_scenes_registration_cap_leaves_room_for_another_scene() {
        let (tick_tx, _ticks) = tokio::sync::mpsc::channel(1);
        let (registration_tx, mut registrations) = tokio::sync::mpsc::channel(33);
        let first = SceneId::DUMMY;
        let second = SceneId(bevy::prelude::Entity::from_raw(1));
        let sender = |scene| {
            SceneResponseSender::for_native_ipc(
                scene,
                tick_tx.clone(),
                registration_tx.clone(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            )
        };
        let queue = |sender: &SceneResponseSender| {
            let (response, _events) = RpcStreamSender::channel();
            sender.try_send_registration(RpcCall::SubscribePlayerConnected { sender: response })
        };
        let first_sender = sender(first);
        let second_sender = sender(second);
        for _ in 0..32 {
            queue(&first_sender).unwrap();
        }
        assert!(queue(&first_sender).unwrap_err().is::<RpcOverloaded>());
        queue(&second_sender).unwrap();

        for _ in 0..32 {
            let (scene, _) = registrations.try_recv().unwrap().into_response();
            assert_eq!(scene, first);
        }
        let (scene, _) = registrations.try_recv().unwrap().into_response();
        assert_eq!(scene, second);
        queue(&first_sender).unwrap();
    }

    #[test]
    fn in_process_subscriptions_enqueue_for_the_next_flush() {
        let (sender, mut responses) = scene_response_channel();
        let mut state = TestState::default();
        state.put(SceneResponseSender::new(SceneId::DUMMY, sender));
        state.put(RpcCalls::default());

        let (sender, receiver) = RpcStreamSender::channel();
        let subscription = register(&mut state, sender, receiver, |sender| {
            RpcCall::SubscribePlayerConnected { sender }
        })
        .unwrap();

        assert!(subscription.admission.is_none());
        assert!(matches!(
            state.borrow_mut::<RpcCalls>().pop(),
            Some(RpcCall::SubscribePlayerConnected { .. })
        ));
        assert!(responses.try_recv().is_err());
    }

    #[tokio::test]
    async fn native_topic_subscriptions_share_pre_flush_admission_and_retry_after_overload() {
        let (state, mut responses) = set_up();
        let mut first = pin!(op_comms_subscribe_topic(
            state.clone(),
            Some("first".into())
        ));
        let mut second = pin!(op_comms_subscribe_topic(
            state.clone(),
            Some("second".into())
        ));
        assert!(poll_once(first.as_mut()).await.is_none());
        assert!(poll_once(second.as_mut()).await.is_none());
        let (_, SceneResponse::ImmediateRpcCall(call @ RpcCall::SubscribeSceneTopics { .. })) =
            responses.try_recv().unwrap().into_response()
        else {
            panic!("expected immediate topic registration");
        };
        assert!(responses.try_recv().is_err());
        op_comms_unsubscribe_topic(state.clone(), Some("first".into()))
            .await
            .unwrap();
        signal(call, false);
        assert!(first.await.unwrap_err().is::<RpcOverloaded>());
        assert!(second.await.unwrap_err().is::<RpcOverloaded>());

        let mut retry = pin!(op_comms_subscribe_topic(state, Some("second".into())));
        assert!(poll_once(retry.as_mut()).await.is_none());
        let (_, SceneResponse::ImmediateRpcCall(call @ RpcCall::SubscribeSceneTopics { .. })) =
            responses.try_recv().unwrap().into_response()
        else {
            panic!("expected a fresh topic registration");
        };
        signal(call, true);
        retry.await.unwrap();
    }

    #[tokio::test]
    async fn sdk6_subscription_reports_overload_and_can_retry() {
        let (state, mut responses) = set_up();
        let mut subscribe = pin!(op_subscribe_checked(
            state.clone(),
            "playerConnected".into()
        ));
        assert!(poll_once(subscribe.as_mut()).await.is_none());
        let (_, SceneResponse::ImmediateRpcCall(call @ RpcCall::SubscribePlayerConnected { .. })) =
            responses.try_recv().unwrap().into_response()
        else {
            panic!("expected immediate SDK6 event registration");
        };
        assert!(op_send_batch(&mut *state.borrow_mut()).is_empty());
        signal(call, false);
        assert!(subscribe.await.unwrap_err().is::<RpcOverloaded>());
        let mut retry = pin!(op_subscribe_checked(state, "playerConnected".into()));
        assert!(poll_once(retry.as_mut()).await.is_none());
        let (_, SceneResponse::ImmediateRpcCall(call @ RpcCall::SubscribePlayerConnected { .. })) =
            responses.try_recv().unwrap().into_response()
        else {
            panic!("expected a fresh SDK6 event registration");
        };
        signal(call, true);
        retry.await.unwrap();
    }
}
