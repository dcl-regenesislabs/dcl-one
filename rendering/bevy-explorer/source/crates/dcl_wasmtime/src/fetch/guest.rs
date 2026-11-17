//! PROOF OF CONCEPT. What sends the requests of a scene in a wasm guest on native
//! (`dcl_js::http`), once `dcl_js::request_policy` has permitted them: what `op_fetch` and
//! `op_fetch_send` do for a JavaScript scene, through the same functions, with the response
//! buffered whole.

use std::cell::OnceCell;

use anyhow::anyhow;
use dcl_js::{
    http::{HttpClient, HttpRequest, HttpResponse},
    State,
};
use dcl_types::interface::crdt_context::CrdtContext;

use super::transport::{allow_private_network, build_scene_client, read_body, scene_request};

/// What sends a permitted request: the client a JavaScript scene's requests go through (the
/// resolver that only dials public addresses, the redirect policy, the connect timeout), the
/// address check before anything is sent, and the server's caps on the body. The scene's
/// network allowance is fixed for its life, so it is read once.
pub(crate) fn network(state: &impl State) -> HttpClient {
    let is_server = state.borrow::<CrdtContext>().is_server;
    let allow_private = allow_private_network(state);
    // built at the first request, as a JavaScript scene's is
    let client = OnceCell::new();
    HttpClient::new(move |request: HttpRequest| {
        let client = client
            .get_or_init(|| build_scene_client(allow_private, is_server))
            .clone();
        async move {
            send(&client, request, is_server, allow_private)
                .await
                .map_err(|error| error.to_string())
        }
    })
}

// `op_fetch` and `send_request`, for a body that is already bytes. The redirect mode is not
// the scene's to choose, as it is not for `op_fetch`: the client follows redirects under its
// policy, and on the server never.
async fn send(
    client: &reqwest::Client,
    request: HttpRequest,
    is_server: bool,
    allow_private: bool,
) -> Result<HttpResponse, anyhow::Error> {
    let (builder, range_request) = scene_request(
        client,
        &request.method,
        &request.url,
        request.headers,
        request.body.is_some(),
        None,
    )?;
    common::util::assert_public_url(&request.url, allow_private).await?;
    let builder = match request.body {
        Some(body) => builder.body(body),
        None => builder,
    };
    let res = builder
        .send()
        .await
        .map_err(|err| anyhow!(err.to_string()))?;

    let status = res.status();
    // header values are bytes; a JavaScript scene gets them a byte to a character
    let headers = res
        .headers()
        .iter()
        .map(|(name, value)| {
            let value = value.as_bytes().iter().map(|&byte| byte as char).collect();
            (name.as_str().to_owned(), value)
        })
        .collect();
    let url = res.url().to_string();
    let body = read_body(res, is_server, range_request, &request.url).await?;
    Ok(HttpResponse {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_owned(),
        headers,
        url,
        body: body.to_vec(),
    })
}
