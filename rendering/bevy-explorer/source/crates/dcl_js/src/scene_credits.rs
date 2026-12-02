use std::{cell::RefCell, rc::Rc};

use bevy::log::debug;
use common::rpc::{
    GrantCreditsAnswer, GrantCreditsError, GrantCreditsRequest, RpcCall, RpcResultReceiver,
    RpcResultSender,
};
use dcl_types::RpcCalls;
use serde::Serialize;

use crate::State;

/// `grantCredits`'s answer as scene code receives it: the protocol's `GrantCreditsResponse`,
/// `{ ok, replayed, receiptId, credits }` when paid and `{ ok, error }` otherwise. Only the op
/// builds it, from the engine's `GrantCreditsAnswer`, which keeps every field for the IPC.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneGrantCreditsAnswer {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replayed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    credits: Option<String>,
}

impl From<GrantCreditsAnswer> for SceneGrantCreditsAnswer {
    fn from(answer: GrantCreditsAnswer) -> Self {
        Self {
            ok: answer.ok,
            error: answer.error,
            replayed: answer.replayed,
            receipt_id: answer.receipt_id,
            credits: answer.credits,
        }
    }
}

/// Queue `grantCredits` for the engine. Only the engine can answer it: it alone knows whether this is an
/// authoritative server holding the scene's Credits delegation.
pub fn start_grant_credits(
    state: Rc<RefCell<impl State>>,
    program_id: String,
    recipient: String,
    outcome_id: String,
) -> Result<RpcResultReceiver<GrantCreditsAnswer>, anyhow::Error> {
    debug!("op_grant_credits");
    let (sx, rx) = RpcResultSender::channel();
    state
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::GrantCredits(GrantCreditsRequest {
            program_id,
            recipient,
            outcome_id,
            response: sx,
        }))?;
    Ok(rx)
}

/// A dropped answer is ambiguous: the Credits may have been paid. Host overload means
/// the call was refused before dispatch.
pub async fn finish_grant_credits(
    rx: RpcResultReceiver<GrantCreditsAnswer>,
) -> SceneGrantCreditsAnswer {
    match rx.recv_checked().await {
        Ok(Some(answer)) => answer,
        Ok(None) => GrantCreditsAnswer::refused(GrantCreditsError::Unavailable),
        Err(_) => GrantCreditsAnswer::refused(GrantCreditsError::RateLimited),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_lost_reply_remains_an_ambiguous_credits_refusal() {
        let (response, receiver) = RpcResultSender::channel();
        drop(response);
        let answer = finish_grant_credits(receiver).await;
        assert_eq!(
            serde_json::to_value(answer).unwrap(),
            serde_json::json!({ "ok": false, "error": 4 }),
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn host_overload_rejects_the_grant_before_dispatch() {
        use common::rpc::{rmp_encode, RequestContext, SCENE_IPC_CONTEXT};

        let (response, receiver) = RpcResultSender::channel();
        let (close_sender, _) = tokio::sync::mpsc::unbounded_channel();
        SCENE_IPC_CONTEXT.set(Some(RequestContext {
            registry: Default::default(),
            close_sender,
            next_id: 0,
        }));
        let call = RpcCall::GrantCredits(GrantCreditsRequest {
            program_id: "program".into(),
            recipient: "recipient".into(),
            outcome_id: "outcome".into(),
            response,
        });
        let _ = rmp_encode(&call).unwrap();
        SCENE_IPC_CONTEXT.with_borrow_mut(|context| {
            let context = context.as_mut().unwrap();
            let mut endpoint = context.registry.remove(&context.next_id).unwrap();
            endpoint.reject_overload();
        });
        let answer = finish_grant_credits(receiver).await;
        assert_eq!(
            serde_json::to_value(answer).unwrap(),
            serde_json::json!({ "ok": false, "error": 3 }),
        );
    }

    #[test]
    fn a_payment_reaches_the_scene_with_its_receipt_and_no_error() {
        let answer =
            SceneGrantCreditsAnswer::from(GrantCreditsAnswer::paid(true, "9f1c-r".to_owned(), 5));
        assert_eq!(
            serde_json::to_value(answer).unwrap(),
            serde_json::json!({ "ok": true, "replayed": true, "receiptId": "9f1c-r", "credits": "5" })
        );
    }

    #[test]
    fn a_refusal_reaches_the_scene_with_only_its_error() {
        let answer = SceneGrantCreditsAnswer::from(GrantCreditsAnswer::refused(
            GrantCreditsError::PlayerCapReached,
        ));
        assert_eq!(
            serde_json::to_value(answer).unwrap(),
            serde_json::json!({ "ok": false, "error": 11 })
        );
    }
}
