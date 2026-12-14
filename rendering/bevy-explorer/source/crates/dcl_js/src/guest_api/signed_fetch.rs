use std::collections::HashMap;

use bevy::platform::time::Instant;
use common::rpc::{SceneStorageAnswer, SceneStorageError, SignReply};

use super::prelude::*;
use crate::{
    fetch,
    http::{self as client, HttpRequest, HttpResponse, Redirect},
    request_policy, scene_storage,
};

pub const METHODS: &[&str] = &["SignedFetch", "GetHeaders"];
pub const SYNC: &[&str] = &[];

// What `modules/SignedFetch.js` does around its op, with the request taken whole from the
// message: what is signed is what is sent.
pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    let request = decode::<proto::SignedFetchRequest>(request)?;
    let init = request.init.unwrap_or_default();
    // the scene may not supply the signature's own headers: the engine's are added below
    let mut headers = init
        .headers
        .into_iter()
        .filter(|(name, _)| {
            let name = name.to_ascii_lowercase();
            !name.starts_with("x-identity-") && name != "x-authoritative-scope"
        })
        .collect::<Vec<_>>();
    match method {
        "GetHeaders" => {
            let signing = fetch::start_signed_fetch_headers(
                state.clone(),
                request.url.clone(),
                init.method.clone(),
                init.body.clone(),
            )
            .map_err(text)?;
            let signed = fetch::finish_signed_fetch_headers(signing)
                .await
                .map_err(text)?;
            require_body_hash(&signed, init.body.is_some())?;
            // the scene's own headers and then the signature's: of a name given twice, in
            // whatever case, the later stands, under the name as it was then given
            let mut merged = HashMap::<String, (String, String)>::new();
            for (name, value) in headers.into_iter().chain(signed) {
                merged.insert(name.to_ascii_lowercase(), (name, value));
            }
            Ok(proto::GetHeadersResponse {
                headers: merged.into_values().collect(),
            }
            .encode_to_vec())
        }
        "SignedFetch" => {
            let content_type = headers
                .iter()
                .rev()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.clone());
            let started = Instant::now();
            // the engine may send it itself, so it waits in one of the scene's slots
            let reply = request_policy::engine_sent(&state, || {
                fetch::start_signed_fetch(
                    state.clone(),
                    request.url.clone(),
                    init.method.clone(),
                    init.body.clone(),
                    content_type,
                )
            })
            .await
            .map_err(text)?
            .map_err(text)?
            .map_err(text)?;
            let response = match reply {
                // that slot is free again: the fetch takes its own
                SignReply::Headers(signed) => {
                    require_body_hash(&signed, init.body.is_some())?;
                    headers.extend(signed);
                    client::fetch(
                        &state,
                        HttpRequest {
                            method: init.method.unwrap_or_default(),
                            url: request.url,
                            headers,
                            body: init.body.map(String::into_bytes),
                            redirect: Redirect::Follow,
                        },
                    )
                    .await?
                }
                // the engine sent it to the scene's storage service
                SignReply::Performed(answer) => {
                    scene_storage::count_storage_answer(&mut *state.borrow_mut(), started, &answer);
                    performed(answer, request.url)?
                }
            };
            // one value per name, as `Headers.get` answers
            let mut headers = HashMap::<String, String>::new();
            for (name, value) in response.headers {
                headers
                    .entry(name.to_ascii_lowercase())
                    .and_modify(|joined| {
                        joined.push_str(", ");
                        joined.push_str(&value);
                    })
                    .or_insert(value);
            }
            Ok(proto::FlatFetchResponse {
                ok: (200..300).contains(&response.status),
                status: response.status as i32,
                status_text: response.status_text,
                headers,
                body: String::from_utf8_lossy(&response.body).into_owned(),
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

/// The storage service's answer to a signed fetch the engine sent, as the scene's response; no
/// answer is the error a failed request is.
fn performed(answer: SceneStorageAnswer, url: String) -> Result<HttpResponse, String> {
    let status = match (answer.error, answer.status) {
        (None, Some(status)) => u16::try_from(status).map_err(text)?,
        (Some(error), _) if error == SceneStorageError::RateLimited as i32 => {
            return Err("storage request refused: too many in flight".to_owned())
        }
        (Some(error), _) if error == SceneStorageError::Unavailable as i32 => {
            return Err("storage is not available for this scene".to_owned())
        }
        _ => return Err("the storage service did not answer".to_owned()),
    };
    Ok(HttpResponse {
        status,
        status_text: http::StatusCode::from_u16(status)
            .ok()
            .and_then(|status| status.canonical_reason())
            .unwrap_or_default()
            .to_owned(),
        headers: answer
            .content_type
            .map(|value| ("content-type".to_owned(), value))
            .into_iter()
            .collect(),
        url,
        body: answer.body.unwrap_or_default(),
    })
}

/// A request with a body is only sent when the signer bound it: an engine too old to hash it
/// would sign the request without it.
fn require_body_hash(headers: &[(String, String)], has_body: bool) -> Result<(), String> {
    if !has_body {
        return Ok(());
    }
    let bound = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-identity-metadata"))
        .and_then(|(_, metadata)| serde_json::from_str::<serde_json::Value>(metadata).ok())
        .and_then(|metadata| metadata.get("hashPayload")?.as_str().map(str::to_owned))
        .is_some_and(|hash| {
            hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
    match bound {
        true => Ok(()),
        false => Err("signed fetch signer did not bind the request body".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        guest_api::scene_storage::tests::{drain, server_scene},
        request_policy::outstanding_calls,
    };
    use common::rpc::RpcCall;
    use futures_lite::future::poll_once;

    /// A signed fetch waits in one of the scene's slots while the engine signs it, and gives it up
    /// before it sends the request itself: five at once all send, none counted twice.
    // (RpcResultSender::send blocks, so not on a tokio runtime)
    #[test]
    fn a_signed_fetch_holds_one_slot_at_a_time() {
        futures_lite::future::block_on(a_signed_fetch_holds_one_slot_at_a_time_body())
    }

    async fn a_signed_fetch_holds_one_slot_at_a_time_body() {
        let state = server_scene();
        let network = client::HttpClient::new(|request: HttpRequest| async move {
            Ok(HttpResponse {
                status: 200,
                status_text: "OK".into(),
                headers: Vec::new(),
                url: request.url,
                body: b"ok".to_vec(),
            })
        });
        let http = crate::request_policy::client(Rc::downgrade(&state), network);
        state.borrow_mut().put(http);
        let request = proto::SignedFetchRequest {
            url: "https://example.com/x".into(),
            init: None,
        }
        .encode_to_vec();
        let mut fetches: Vec<_> = (0..5)
            .map(|_| {
                let state = state.clone();
                let request = request.clone();
                Box::pin(async move { call(state, "SignedFetch", &request).await })
            })
            .collect();
        for fetch in &mut fetches {
            assert!(poll_once(fetch).await.is_none());
        }
        let signing = drain(&state);
        assert_eq!(signing.len(), 5);
        assert_eq!(outstanding_calls(&*state.borrow()), 5);
        for call in signing {
            let RpcCall::SignRequest(request) = call else {
                panic!("a signed fetch")
            };
            request.response.send(Ok(SignReply::Headers(Vec::new())));
        }
        for fetch in &mut fetches {
            assert!(poll_once(fetch).await.is_none());
        }
        // each asks to fetch, holding nothing more
        let asking = drain(&state);
        assert_eq!(asking.len(), 5);
        assert_eq!(outstanding_calls(&*state.borrow()), 5);
        for call in asking {
            let RpcCall::RequestGenericPermission { response, .. } = call else {
                panic!("a fetch permission")
            };
            response.send(true);
        }
        for fetch in fetches {
            let response = proto::FlatFetchResponse::decode(fetch.await.unwrap().as_slice()).unwrap();
            assert_eq!((response.status, response.body.as_str()), (200, "ok"));
        }
        assert_eq!(outstanding_calls(&*state.borrow()), 0);
    }

    #[test]
    fn a_performed_request_is_the_scenes_response_and_no_answer_its_error() {
        let response = performed(
            SceneStorageAnswer::answered(201, b"{}".to_vec(), Some("application/json".into())),
            "https://storage.decentraland.org/values/k".into(),
        )
        .unwrap();
        assert_eq!(
            (response.status, response.status_text.as_str(), response.body.as_slice()),
            (201, "Created", &b"{}"[..])
        );
        assert_eq!(
            response.headers,
            [("content-type".to_owned(), "application/json".to_owned())]
        );
        assert_eq!(response.url, "https://storage.decentraland.org/values/k");
        for error in [
            SceneStorageError::Unavailable,
            SceneStorageError::RateLimited,
            SceneStorageError::Network,
            SceneStorageError::InvalidRequest,
        ] {
            assert!(performed(SceneStorageAnswer::refused(error), String::new()).is_err());
        }
    }
}
