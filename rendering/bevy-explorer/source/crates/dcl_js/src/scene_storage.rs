//! The scene's side of `~system/SceneStorage.request` and of a signed fetch the engine sends
//! itself: the call to the engine, and the scene's storage counters.

use std::{cell::RefCell, rc::Rc};

use bevy::platform::time::Instant;
use common::rpc::{
    RpcCall, RpcResultReceiver, RpcResultSender, SceneStorageAnswer, SceneStorageError,
    SceneStorageRequest,
};
use dcl_types::{RpcCalls, SceneResourceCounters};

use crate::{
    request_policy::{count_finished, count_started},
    State,
};

/// Queue a storage request for the engine. Only the engine can answer it: it alone knows whether
/// this is a server holding the scene's storage delegation, and where its storage service is.
pub fn start_scene_storage(
    state: Rc<RefCell<impl State>>,
    method: String,
    path: String,
    query: Option<String>,
    body: Option<Vec<u8>>,
    content_type: Option<String>,
) -> Result<RpcResultReceiver<SceneStorageAnswer>, anyhow::Error> {
    let (sx, rx) = RpcResultSender::channel();
    state
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::SceneStorage(SceneStorageRequest {
            method,
            path,
            query,
            body,
            content_type,
            response: sx,
        }))?;
    Ok(rx)
}

/// The engine's answer. A dropped one (the engine stopped serving the scene) may have been sent.
pub async fn engine_answer(rx: RpcResultReceiver<SceneStorageAnswer>) -> SceneStorageAnswer {
    rx.await
        .unwrap_or_else(|_| SceneStorageAnswer::refused(SceneStorageError::Network))
}

/// Counts an answered storage request as a storage fetch: completed with its status, or failed.
pub fn count_storage_answer(state: &mut impl State, started: Instant, answer: &SceneStorageAnswer) {
    let Some(counters) = state.try_borrow_mut::<SceneResourceCounters>() else {
        return;
    };
    count_started(counters, true);
    let status = answer
        .status
        .filter(|_| answer.error.is_none())
        .and_then(|status| u16::try_from(status).ok());
    if status.is_some() {
        counters.fetch_bytes_down += answer.body.as_ref().map_or(0, Vec::len) as u64;
    }
    count_finished(counters, status, true, started);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_state::TestState;

    #[test]
    fn storage_answers_count_as_storage_fetches() {
        let mut state = TestState::default();
        state.put(SceneResourceCounters::default());
        let started = Instant::now();
        count_storage_answer(
            &mut state,
            started,
            &SceneStorageAnswer::answered(200, b"abc".to_vec(), None),
        );
        count_storage_answer(
            &mut state,
            started,
            &SceneStorageAnswer::answered(403, Vec::new(), None),
        );
        count_storage_answer(
            &mut state,
            started,
            &SceneStorageAnswer::refused(SceneStorageError::Network),
        );
        let counters = state.borrow::<SceneResourceCounters>();
        assert_eq!(
            (
                counters.storage_requests,
                counters.storage_completed,
                counters.storage_unauthorized,
                counters.storage_failed
            ),
            (3, 2, 1, 1)
        );
        assert_eq!(
            (
                counters.fetch_started,
                counters.fetch_failed,
                counters.fetch_bytes_down
            ),
            (3, 1, 3)
        );
    }
}
