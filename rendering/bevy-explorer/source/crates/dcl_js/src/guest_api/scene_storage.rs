use bevy::platform::time::Instant;

use super::prelude::*;
use crate::{request_policy, scene_storage};

pub const METHODS: &[&str] = &["Request"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "Request" => {
            let request = decode::<proto::SceneStorageRequest>(request)?;
            let started = Instant::now();
            let answer = request_policy::engine_sent(&state, || {
                scene_storage::start_scene_storage(
                    state.clone(),
                    request.method,
                    request.path,
                    request.query,
                    request.body,
                    request.content_type,
                )
                .map(scene_storage::engine_answer)
            })
            .await
            .map_err(text)?;
            scene_storage::count_storage_answer(&mut *state.borrow_mut(), started, &answer);
            Ok(proto::SceneStorageResponse {
                status: answer.status,
                body: answer.body,
                content_type: answer.content_type,
                error: answer.error,
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{future::Future, pin::Pin};

    use common::rpc::{RpcCall, SceneStorageAnswer};
    use dcl_types::{interface::crdt_context::CrdtContext, RpcCalls, SceneResourceCounters};
    use futures_lite::future::{pending, poll_once};

    use super::*;
    use crate::{request_policy::outstanding_calls, test_state::TestState};

    pub(crate) fn server_scene() -> Rc<RefCell<TestState>> {
        let mut state = TestState::default();
        state.put(CrdtContext::new(
            dcl_types::SceneId::DUMMY,
            Default::default(),
            Default::default(),
            false,
            false,
            true,
        ));
        state.put(RpcCalls::default());
        state.put(SceneResourceCounters::default());
        Rc::new(RefCell::new(state))
    }

    /// The calls the scene has queued for the engine since the last drain.
    pub(crate) fn drain(state: &Rc<RefCell<TestState>>) -> Vec<RpcCall> {
        let calls = state.borrow_mut().take::<RpcCalls>();
        state.borrow_mut().put(RpcCalls::default());
        calls.into_iter().collect()
    }

    type Pending = Pin<Box<dyn Future<Output = Reply>>>;

    fn storage_request(state: &Rc<RefCell<TestState>>) -> Pending {
        let request = proto::SceneStorageRequest {
            method: "GET".into(),
            path: "/values/k".into(),
            ..Default::default()
        }
        .encode_to_vec();
        let state = state.clone();
        Box::pin(async move { call(state, "Request", &request).await })
    }

    fn answer_storage(call: RpcCall) {
        let RpcCall::SceneStorage(request) = call else {
            panic!("a storage request")
        };
        request
            .response
            .send(SceneStorageAnswer::answered(200, b"v".to_vec(), None));
    }

    // (RpcResultSender::send blocks, so not on a tokio runtime)
    #[test]
    fn a_sixth_storage_request_waits_for_a_slot_and_then_succeeds() {
        futures_lite::future::block_on(a_sixth_storage_request_waits_for_a_slot_and_then_succeeds_body())
    }

    async fn a_sixth_storage_request_waits_for_a_slot_and_then_succeeds_body() {
        let state = server_scene();
        let mut requests: Vec<Pending> = (0..6).map(|_| storage_request(&state)).collect();
        for request in &mut requests {
            assert!(poll_once(request).await.is_none());
        }
        // five reach the engine; the sixth is not refused, it waits, counted as outstanding
        let mut sent = drain(&state);
        assert_eq!(sent.len(), 5);
        assert_eq!(outstanding_calls(&*state.borrow()), 6);

        // waiting costs it nothing: the engine's deadline starts when the engine gets it
        async_std::task::sleep(std::time::Duration::from_millis(30)).await;
        let mut sixth = requests.pop().unwrap();
        assert!(poll_once(&mut sixth).await.is_none());
        assert!(drain(&state).is_empty());

        answer_storage(sent.remove(0));
        let first = requests.remove(0).await.unwrap();
        assert_eq!(
            proto::SceneStorageResponse::decode(first.as_slice())
                .unwrap()
                .status,
            Some(200)
        );
        assert!(poll_once(&mut sixth).await.is_none());
        let mut sent_sixth = drain(&state);
        assert_eq!(sent_sixth.len(), 1);
        answer_storage(sent_sixth.remove(0));
        let response = proto::SceneStorageResponse::decode(sixth.await.unwrap().as_slice()).unwrap();
        assert_eq!((response.status, response.error), (Some(200), None));
        assert_eq!(outstanding_calls(&*state.borrow()), 4);
    }

    // (RpcResultSender::send blocks, so not on a tokio runtime)
    #[test]
    fn storage_requests_and_fetches_share_the_scenes_slots() {
        futures_lite::future::block_on(storage_requests_and_fetches_share_the_scenes_slots_body())
    }

    async fn storage_requests_and_fetches_share_the_scenes_slots_body() {
        let state = server_scene();
        let sends = std::cell::Cell::new(0);
        let fetch = || {
            let state = state.clone();
            let sends = &sends;
            Box::pin(async move {
                crate::request_policy::permitted(
                    &state,
                    "https://example.com/".into(),
                    |_, _| async move {
                        sends.set(sends.get() + 1);
                        pending::<Result<(), anyhow::Error>>().await
                    },
                )
                .await
            })
        };
        let permit = |state: &Rc<RefCell<TestState>>| {
            for call in drain(state) {
                let RpcCall::RequestGenericPermission { response, .. } = call else {
                    panic!("a fetch permission")
                };
                response.send(true);
            }
        };

        // four fetches and a storage request fill the five slots
        let mut fetches: Vec<_> = (0..4).map(|_| fetch()).collect();
        for fetch in &mut fetches {
            assert!(poll_once(fetch).await.is_none());
        }
        permit(&state);
        for fetch in &mut fetches {
            assert!(poll_once(fetch).await.is_none());
        }
        assert_eq!(sends.get(), 4);
        let mut storage = storage_request(&state);
        assert!(poll_once(&mut storage).await.is_none());
        let mut sent = drain(&state);
        assert_eq!(sent.len(), 1);

        // so a fifth fetch and a second storage request wait
        let mut fifth = fetch();
        assert!(poll_once(&mut fifth).await.is_none());
        permit(&state);
        assert!(poll_once(&mut fifth).await.is_none());
        let mut second = storage_request(&state);
        assert!(poll_once(&mut second).await.is_none());
        assert_eq!((sends.get(), drain(&state).len()), (4, 0));
        assert_eq!(outstanding_calls(&*state.borrow()), 7);

        // the storage request's answer frees its slot for the fetch queued first
        answer_storage(sent.remove(0));
        assert!(storage.await.is_ok());
        assert!(poll_once(&mut fifth).await.is_none());
        assert!(poll_once(&mut second).await.is_none());
        assert_eq!((sends.get(), drain(&state).len()), (5, 0));

        // and a fetch's end frees one for the storage request
        drop(fetches.pop());
        assert!(poll_once(&mut second).await.is_none());
        assert_eq!(drain(&state).len(), 1);
    }
}
