use super::prelude::*;
use crate::host_proto as proto;
use crate::http::{self as client, HttpRequest, HttpResponse, Redirect};

pub const METHODS: &[&str] = &["Fetch"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "Fetch" => {
            let request = decode::<proto::FetchRequest>(request)?;
            let redirect = match request.redirect() {
                proto::RedirectMode::RmFollow => Redirect::Follow,
                proto::RedirectMode::RmError => Redirect::Error,
                proto::RedirectMode::RmManual => Redirect::Manual,
            };
            let response = client::fetch(
                &state,
                HttpRequest {
                    method: request.method,
                    url: request.url,
                    headers: request
                        .headers
                        .into_iter()
                        .map(|header| (header.name, header.value))
                        .collect(),
                    body: request.body,
                    redirect,
                },
            )
            .await?;
            Ok(fetch_response(response).encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

fn fetch_response(response: HttpResponse) -> proto::FetchResponse {
    proto::FetchResponse {
        status: response.status as i32,
        status_text: response.status_text,
        headers: response
            .headers
            .into_iter()
            .map(|(name, value)| proto::HttpHeader { name, value })
            .collect(),
        url: response.url,
        body: response.body,
    }
}
