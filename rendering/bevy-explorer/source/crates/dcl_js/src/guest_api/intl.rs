//! `Intl` for a guest that has none: its shim's requests, answered by what the host put in
//! the scene's state (`crate::intl`).

use super::prelude::*;
use crate::host_proto as proto;
use crate::intl::IntlHost;

pub const METHODS: &[&str] = &["Ask"];
pub const SYNC: &[&str] = METHODS;

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "Ask" => {
            let request = decode::<proto::IntlRequest>(request)?;
            let mut state = state.borrow_mut();
            let language = crate::runtime::player_language(&*state);
            let host = state
                .try_borrow_mut::<IntlHost>()
                .ok_or("this host has no Intl")?;
            // an error the scene is to be thrown is an answer, not a failed call
            let response = match host.answer(&request.request, language.as_deref()) {
                Ok(text) => proto::IntlResponse {
                    text,
                    error: proto::IntlError::IeNone as i32,
                },
                Err(failure) => proto::IntlResponse {
                    text: failure.message,
                    error: failure.error as i32,
                },
            };
            Ok(response.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
