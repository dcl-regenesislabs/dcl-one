use std::collections::HashMap;

use super::prelude::*;
use crate::{
    fetch,
    http::{self as client, HttpRequest, Redirect},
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

    match method {
        "GetHeaders" => {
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
            headers.extend(signed);
            let response = client::fetch(
                &state,
                HttpRequest {
                    method: init.method.unwrap_or_default(),
                    url: request.url,
                    headers,
                    body: init.body.map(String::into_bytes),
                    redirect: Redirect::Follow,
                },
            )
            .await?;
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
