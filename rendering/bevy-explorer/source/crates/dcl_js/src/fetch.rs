use std::{cell::RefCell, rc::Rc};

use anyhow::anyhow;
use bevy::log::debug;
use common::rpc::{RpcCall, RpcResultReceiver, RpcResultSender, SignReply, SignRequest};
use sha2::{Digest, Sha256};

use crate::State;
use dcl_types::{interface::crdt_context::CrdtContext, RpcCalls};

pub type SignReplyReceiver = RpcResultReceiver<Result<SignReply, String>>;

/// Hash the scene's UTF-8 body before queuing so only its digest crosses the engine boundary.
/// The caller sends the request itself: the engine only signs it.
pub fn start_signed_fetch_headers(
    state: Rc<RefCell<impl State>>,
    uri: String,
    method: Option<String>,
    body: Option<String>,
) -> Result<SignReplyReceiver, anyhow::Error> {
    debug!("op_signed_fetch_headers");
    let body_hash = body.map(|body| format!("{:x}", Sha256::digest(body.as_bytes())));
    let (sx, rx) = RpcResultSender::channel();

    state
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::SignRequest(SignRequest {
            method: method.unwrap_or_else(|| String::from("get")),
            uri,
            body_hash,
            body: None,
            content_type: None,
            takes_performed: false,
            response: sx,
        }))?;

    Ok(rx)
}

pub async fn finish_signed_fetch_headers(
    rx: SignReplyReceiver,
) -> Result<Vec<(String, String)>, anyhow::Error> {
    match rx.await?.map_err(|e| anyhow!(e))? {
        SignReply::Headers(headers) => Ok(headers),
        SignReply::Performed(_) => Err(anyhow!("signing request answered with a response")),
    }
}

/// Queue a scene's `signedFetch` for the engine, which signs it or sends it itself. The body and
/// content type cross only from a server's scene, the only one the engine may send for; the
/// digest always does.
pub fn start_signed_fetch(
    state: Rc<RefCell<impl State>>,
    uri: String,
    method: Option<String>,
    body: Option<String>,
    content_type: Option<String>,
) -> Result<SignReplyReceiver, anyhow::Error> {
    debug!("signed fetch");
    let body_hash = body
        .as_ref()
        .map(|body| format!("{:x}", Sha256::digest(body.as_bytes())));
    let server = state
        .borrow()
        .try_borrow::<CrdtContext>()
        .is_some_and(|context| context.is_server);
    let (body, content_type) = match server {
        true => (body, content_type),
        false => (None, None),
    };
    let (sx, rx) = RpcResultSender::channel();
    state
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::SignRequest(SignRequest {
            method: method.unwrap_or_else(|| String::from("get")),
            uri,
            body_hash,
            body,
            content_type,
            takes_performed: true,
            response: sx,
        }))?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_state::TestState;

    fn sent(is_server: bool) -> SignRequest {
        let mut state = TestState::default();
        state.put(CrdtContext::new(
            dcl_types::SceneId::DUMMY,
            Default::default(),
            Default::default(),
            false,
            false,
            is_server,
        ));
        state.put(RpcCalls::default());
        let state = Rc::new(RefCell::new(state));
        let _rx = start_signed_fetch(
            state.clone(),
            "https://storage.decentraland.org/values/k".into(),
            Some("PUT".into()),
            Some("{}".into()),
            Some("application/json".into()),
        )
        .unwrap();
        let calls = state.borrow_mut().take::<RpcCalls>();
        let Some(RpcCall::SignRequest(request)) = calls.into_iter().next() else {
            panic!("a signed fetch")
        };
        request
    }

    #[test]
    fn the_body_crosses_only_from_a_servers_scene_and_the_digest_always() {
        let digest = format!("{:x}", Sha256::digest(b"{}"));
        let server = sent(true);
        assert_eq!(server.body_hash.as_deref(), Some(digest.as_str()));
        assert_eq!(server.body.as_deref(), Some("{}"));
        assert_eq!(server.content_type.as_deref(), Some("application/json"));
        assert!(server.takes_performed);
        assert_eq!(
            (server.method.as_str(), server.uri.as_str()),
            ("PUT", "https://storage.decentraland.org/values/k")
        );

        let client = sent(false);
        assert_eq!(client.body_hash.as_deref(), Some(digest.as_str()));
        assert_eq!((client.body, client.content_type), (None, None));
        assert!(client.takes_performed);
    }

    #[test]
    fn a_signing_request_takes_only_headers() {
        let mut state = TestState::default();
        state.put(RpcCalls::default());
        let state = Rc::new(RefCell::new(state));
        let rx = start_signed_fetch_headers(
            state.clone(),
            "https://storage.decentraland.org/values/k".into(),
            Some("PUT".into()),
            Some("{}".into()),
        )
        .unwrap();
        let calls = state.borrow_mut().take::<RpcCalls>();
        let Some(RpcCall::SignRequest(request)) = calls.into_iter().next() else {
            panic!("a signing request")
        };
        assert!(!request.takes_performed);
        assert!(request.body_hash.is_some());
        assert_eq!((request.body, request.content_type), (None, None));
        request.response.send(Ok(SignReply::Performed(
            common::rpc::SceneStorageAnswer::answered(200, Vec::new(), None),
        )));
        let answer = futures_lite::future::block_on(finish_signed_fetch_headers(rx));
        assert!(answer.is_err());
    }
}
