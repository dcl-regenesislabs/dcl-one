//! PROOF OF CONCEPT. A scene's own HTTP requests, for a scene with no `fetch` of its own (a wasm
//! guest). The two hosts have different HTTP stacks, so each puts its client into the scene's
//! state, and `Http/Fetch` and `SignedFetch` go through it.

use std::{cell::RefCell, future::Future, pin::Pin, rc::Rc};

use crate::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redirect {
    Follow,
    Error,
    Manual,
}

#[derive(Debug)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// `None` is no body, which is not the same as an empty one
    pub body: Option<Vec<u8>>,
    pub redirect: Redirect,
}

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    /// after any redirects
    pub url: String,
    pub body: Vec<u8>,
}

pub type HttpResult = Result<HttpResponse, String>;

/// How a host sends a scene's request: the whole response, or why there is none.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub struct HttpClient(Rc<dyn Fn(HttpRequest) -> Pin<Box<dyn Future<Output = HttpResult>>>>);

impl HttpClient {
    pub fn new<F>(send: impl Fn(HttpRequest) -> F + 'static) -> Self
    where
        F: Future<Output = HttpResult> + 'static,
    {
        Self(Rc::new(move |request| Box::pin(send(request))))
    }

    pub fn send(&self, request: HttpRequest) -> impl Future<Output = HttpResult> {
        (self.0)(request)
    }
}

/// Send a scene's request through its host's client, with what the native engine's `fetch`
/// does to a request before it leaves: the method checked and uppercased (every method, as
/// that `fetch` does, not only the standard ones), no body on a GET or HEAD, and the
/// `Accept` and `Accept-Language` it adds when the scene gave none.
pub async fn fetch(state: &Rc<RefCell<impl State>>, mut request: HttpRequest) -> HttpResult {
    request.method = match request.method.to_ascii_uppercase().as_str() {
        "CONNECT" | "TRACE" | "TRACK" => return Err("Method is forbidden.".to_owned()),
        // a request message that leaves it out
        "" => "GET".to_owned(),
        upper => upper.to_owned(),
    };
    if request.body.is_some() && matches!(request.method.as_str(), "GET" | "HEAD") {
        return Err("Request with GET/HEAD method cannot have body.".to_owned());
    }
    for (name, value) in [("Accept", "*/*"), ("Accept-Language", "*")] {
        if !request
            .headers
            .iter()
            .any(|(given, _)| given.eq_ignore_ascii_case(name))
        {
            request.headers.push((name.to_owned(), value.to_owned()));
        }
    }
    let client = state
        .borrow()
        .try_borrow::<HttpClient>()
        .cloned()
        .ok_or("this host gives scenes no HTTP client")?;
    client.send(request).await
}
