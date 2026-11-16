//! PROOF OF CONCEPT. What the sandbox worker needs to host a wasm scene: the module itself and
//! the shared method dispatcher (`dcl_js::guest_api`).

use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use crate::{inner::gotham_state::GothamState, WasmError, WorkerContext};
use common::structs::SceneJsFile;
use dcl_component::proto_components::kernel::apis::IntlError;
use dcl_js::{
    guest_api::Items,
    http::{HttpClient, HttpRequest, HttpResponse, Redirect},
    intl::{IntlFailure, IntlHost, IntlResult},
    web_socket::{
        refused, Connection, EventQueue, Outgoing, SocketControl, SocketEvent, WebSocketClient,
    },
};
use js_sys::Reflect;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::JsFuture;

/// The scene's wasm module, when the scene is one rather than javascript.
#[wasm_bindgen]
pub fn op_guest_module(state: &WorkerContext) -> Option<Vec<u8>> {
    state.rc().borrow().borrow::<SceneJsFile>().wasm_module()
}

#[wasm_bindgen]
pub fn op_guest_method(_state: &WorkerContext, name: &str) -> i32 {
    dcl_js::guest_api::method_id(name)
}

/// The scene's state, with the worker's HTTP client in it for `Http/Fetch` and `SignedFetch`,
/// its WebSocket client for `WebSocket/*`, and the browser's `Intl` for `Intl/Ask`.
fn guest_state(context: &WorkerContext) -> Rc<RefCell<GothamState>> {
    let state = context.rc();
    if !state.borrow().has::<HttpClient>() {
        state
            .borrow_mut()
            .put(HttpClient::new(|request| async move {
                web_fetch(request).await.map_err(|error| error_text(&error))
            }));
    }
    if !state.borrow().has::<WebSocketClient>() {
        state.borrow_mut().put(WebSocketClient::new(web_socket));
    }
    if !state.borrow().has::<IntlHost>() {
        state.borrow_mut().put(IntlHost::new(web_intl));
    }
    state
}

// The browser's own `Intl` (src/intl_host.js), which is where the locale data is on web.
#[wasm_bindgen(module = "/src/intl_host.js")]
extern "C" {
    #[wasm_bindgen(js_name = answer, catch)]
    fn intl_answer(request: &str) -> Result<String, JsValue>;
}

// An error `Intl` threw is the scene's to be thrown, by its name. Where a scene names no locale
// it gets the browser's, as a JavaScript scene does here, and not the player's language.
fn web_intl(request: &str, _language: Option<&str>) -> IntlResult {
    intl_answer(request).map_err(|error| {
        let name = Reflect::get(&error, &"name".into())
            .ok()
            .and_then(|name| name.as_string());
        IntlFailure {
            error: match name.as_deref() {
                Some("RangeError") => IntlError::IeRangeError,
                Some("TypeError") => IntlError::IeTypeError,
                _ => IntlError::IeError,
            },
            message: error_text(&error),
        }
    })
}

// The worker's own `fetch`, which sandbox_worker.js has already put behind the five requests
// a worker may have at once, as a JavaScript scene's is. Nothing else of the native client's
// policy applies on web, as it does not to a JavaScript scene there either: no Fetch permission
// request, and no address checks beyond what the browser itself enforces.
async fn web_fetch(request: HttpRequest) -> Result<HttpResponse, JsValue> {
    let global = js_sys::global();
    let fetch: js_sys::Function = js_sys::Reflect::get(&global, &"fetch".into())?.dyn_into()?;
    let init = js_sys::Object::new();
    js_sys::Reflect::set(&init, &"method".into(), &request.method.into())?;
    let headers = js_sys::Array::new();
    for (name, value) in request.headers {
        headers.push(&js_sys::Array::of2(&name.into(), &value.into()));
    }
    js_sys::Reflect::set(&init, &"headers".into(), &headers)?;
    if let Some(body) = request.body {
        // a copy outside the scene runtime's shared memory, which fetch does not take
        let body = js_sys::Uint8Array::from(body.as_slice());
        js_sys::Reflect::set(&init, &"body".into(), &body)?;
    }
    let redirect = match request.redirect {
        Redirect::Follow => "follow",
        Redirect::Error => "error",
        Redirect::Manual => "manual",
    };
    js_sys::Reflect::set(&init, &"redirect".into(), &redirect.into())?;

    let response = fetch.call2(&global, &request.url.into(), &init)?;
    let response: web_sys::Response = JsFuture::from(response.dyn_into::<js_sys::Promise>()?)
        .await?
        .dyn_into()?;
    let mut headers = Vec::new();
    if let Some(entries) = js_sys::try_iter(&response.headers())? {
        for entry in entries {
            let entry: js_sys::Array = entry?.dyn_into()?;
            headers.push((
                entry.get(0).as_string().unwrap_or_default(),
                entry.get(1).as_string().unwrap_or_default(),
            ));
        }
    }
    let body = JsFuture::from(response.array_buffer()?).await?;
    Ok(HttpResponse {
        status: response.status(),
        status_text: response.status_text(),
        headers,
        url: response.url(),
        body: js_sys::Uint8Array::new(&body).to_vec(),
    })
}

// The worker's own `WebSocket`. Nothing of the native client's policy applies on web, as it does
// not to a JavaScript scene there either: no Websocket permission request, no `wss` rule, no
// address check, no cap on sockets and no caps on message or buffer sizes beyond what the
// browser itself enforces.
fn web_socket(url: String, protocols: Vec<String>) -> Connection {
    let events = EventQueue::default();
    match WebSocket::open(&events, &url, &protocols) {
        Ok(socket) => Connection {
            events: events.stream(),
            control: Rc::new(socket),
        },
        Err(error) => refused(error_text(&error)),
    }
}

struct WebSocket {
    socket: JsValue,
    // the socket's `on*` handlers, which have to live as long as it can call them
    handlers: Vec<Closure<dyn FnMut(JsValue)>>,
}

impl WebSocket {
    fn open(events: &EventQueue, url: &str, protocols: &[String]) -> Result<Self, JsValue> {
        let class: js_sys::Function =
            Reflect::get(&js_sys::global(), &"WebSocket".into())?.dyn_into()?;
        let offered = protocols
            .iter()
            .map(JsValue::from)
            .collect::<js_sys::Array>();
        let socket = Reflect::construct(&class, &js_sys::Array::of2(&url.into(), &offered))?;
        Reflect::set(&socket, &"binaryType".into(), &"arraybuffer".into())?;
        let mut this = Self {
            socket,
            handlers: Vec::new(),
        };
        let opened = Rc::new(Cell::new(false));
        let field = |value: &JsValue, name: &str| Reflect::get(value, &name.into()).ok();

        let (queue, socket, open) = (events.clone(), this.socket.clone(), opened.clone());
        this.on("onopen", move |_| {
            open.set(true);
            let text = |name| field(&socket, name).and_then(|value| value.as_string());
            queue.push(Ok(SocketEvent::Open {
                protocol: text("protocol").unwrap_or_default(),
                extensions: text("extensions").unwrap_or_default(),
            }));
        })?;
        let queue = events.clone();
        this.on("onmessage", move |event| {
            let data = field(&event, "data").unwrap_or_default();
            queue.push(Ok(match data.as_string() {
                Some(text) => SocketEvent::Text(text),
                None => SocketEvent::Binary(js_sys::Uint8Array::new(&data).to_vec()),
            }));
        })?;
        // a browser says nothing of why
        let (queue, open) = (events.clone(), opened.clone());
        this.on("onerror", move |_| {
            queue.push(match open.get() {
                true => Ok(SocketEvent::Error("WebSocket error".to_owned())),
                false => Err("WebSocket connection failed".to_owned()),
            });
        })?;
        let (queue, open) = (events.clone(), opened);
        this.on("onclose", move |event| {
            let code = field(&event, "code").and_then(|code| code.as_f64());
            let code = code.unwrap_or(1006.0) as u16;
            queue.push(match open.get() {
                true => Ok(SocketEvent::Close {
                    code,
                    reason: field(&event, "reason")
                        .and_then(|reason| reason.as_string())
                        .unwrap_or_default(),
                    clean: field(&event, "wasClean").is_some_and(|clean| clean.is_truthy()),
                }),
                false => Err(format!("WebSocket closed before it opened ({code})")),
            });
        })?;
        Ok(this)
    }

    fn on(&mut self, name: &str, handler: impl FnMut(JsValue) + 'static) -> Result<(), JsValue> {
        let handler = Closure::<dyn FnMut(JsValue)>::new(handler);
        Reflect::set(&self.socket, &name.into(), handler.as_ref())?;
        self.handlers.push(handler);
        Ok(())
    }

    fn method(&self, name: &str) -> Result<js_sys::Function, String> {
        Reflect::get(&self.socket, &name.into())
            .and_then(|method| method.dyn_into())
            .map_err(|error| error_text(&error))
    }
}

impl SocketControl for WebSocket {
    fn send(&self, data: Outgoing) -> Result<(), String> {
        let data = match data {
            Outgoing::Text(text) => JsValue::from(text),
            // a copy outside the scene runtime's shared memory, which a socket does not take
            Outgoing::Binary(bytes) => js_sys::Uint8Array::from(bytes.as_slice()).into(),
        };
        self.method("send")?
            .call1(&self.socket, &data)
            .map(drop)
            .map_err(|error| error_text(&error))
    }

    fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), String> {
        let code = code.map_or(JsValue::UNDEFINED, JsValue::from);
        let reason = reason.map_or(JsValue::UNDEFINED, JsValue::from);
        self.method("close")?
            .call2(&self.socket, &code, &reason)
            .map(drop)
            .map_err(|error| error_text(&error))
    }
}

// The socket goes with the scene's last hold on it: its handlers before their closures, and
// the socket itself if it is still open.
impl Drop for WebSocket {
    fn drop(&mut self) {
        for name in ["onopen", "onmessage", "onerror", "onclose"] {
            let _ = Reflect::set(&self.socket, &name.into(), &JsValue::NULL);
        }
        let state = Reflect::get(&self.socket, &"readyState".into()).ok();
        if state
            .and_then(|state| state.as_f64())
            .is_some_and(|state| state < 2.0)
        {
            if let Ok(close) = self.method("close") {
                let _ = close.call0(&self.socket);
            }
        }
    }
}

fn error_text(error: &JsValue) -> String {
    match error.dyn_ref::<js_sys::Error>() {
        Some(error) => String::from(error.message()),
        None => error.as_string().unwrap_or_else(|| format!("{error:?}")),
    }
}

/// A promise of the response. The call starts as it is made, as an op does when a javascript
/// scene calls it: what it asks of the engine leaves now, ahead of whatever the scene sends
/// next, rather than once the guest has given up the thread.
#[wasm_bindgen]
pub fn op_guest_call(state: &WorkerContext, method: i32, request: Vec<u8>) -> js_sys::Promise {
    let state = guest_state(state);
    let mut call = Box::pin(async move {
        dcl_js::guest_api::call(state, method, request)
            .await
            .map(|response| JsValue::from(js_sys::Uint8Array::from(response.as_slice())))
            .map_err(|e| JsValue::from(WasmError::from(anyhow::anyhow!(e))))
    });
    match call.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(Ok(response)) => js_sys::Promise::resolve(&response),
        Poll::Ready(Err(error)) => js_sys::Promise::reject(&error),
        Poll::Pending => wasm_bindgen_futures::future_to_promise(call),
    }
}

#[wasm_bindgen]
pub fn op_guest_call_sync(
    state: &WorkerContext,
    method: i32,
    request: Vec<u8>,
) -> Result<Vec<u8>, WasmError> {
    dcl_js::guest_api::call_sync(guest_state(state), method, request)
        .map_err(|e| WasmError::from(anyhow::anyhow!(e)))
}

#[wasm_bindgen]
pub fn op_guest_is_stream(_state: &WorkerContext, method: i32) -> bool {
    dcl_js::guest_api::is_stream(method)
}

const EVENT_ERROR: u32 = 1;
const EVENT_ITEM: u32 = 2;
const EVENT_END: u32 = 3;

/// A call that answers as a stream, on the guest's `handle`: `on_event(kind, payload)` hears
/// each item, then its end, or an error in place of the rest. It starts as it is made, as
/// `op_guest_call` does, so an event can be heard before this returns.
#[wasm_bindgen]
pub fn op_guest_stream(
    state: &WorkerContext,
    handle: i32,
    method: i32,
    request: Vec<u8>,
    on_event: js_sys::Function,
) -> GuestStream {
    let items = dcl_js::guest_api::stream(guest_state(state), handle, method, request);
    let cancel = Rc::new(Cancel::default());
    let mut driver = Box::pin(drive(items, on_event, cancel.clone()));
    if driver
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
    {
        wasm_bindgen_futures::spawn_local(driver);
    }
    GuestStream(cancel)
}

/// A stream the guest can cancel, which lets go of what it holds.
#[wasm_bindgen]
pub struct GuestStream(Rc<Cancel>);

#[wasm_bindgen]
impl GuestStream {
    pub fn cancel(&self) {
        self.0.cancelled.set(true);
        if let Some(waker) = self.0.waker.take() {
            waker.wake();
        }
    }
}

#[derive(Default)]
struct Cancel {
    cancelled: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

async fn drive(mut items: Items, on_event: js_sys::Function, cancel: Rc<Cancel>) {
    loop {
        let next = std::future::poll_fn(|context| {
            if cancel.cancelled.get() {
                return Poll::Ready(None);
            }
            *cancel.waker.borrow_mut() = Some(context.waker().clone());
            items.as_mut().poll_next(context).map(Some)
        })
        .await;
        let (kind, payload, last) = match next {
            None => return,
            Some(Some(Ok(item))) => (EVENT_ITEM, item, false),
            Some(Some(Err(error))) => (EVENT_ERROR, error.into_bytes(), true),
            Some(None) => (EVENT_END, Vec::new(), true),
        };
        let payload = js_sys::Uint8Array::from(payload.as_slice());
        let _ = on_event.call2(&JsValue::NULL, &kind.into(), &payload);
        if last {
            return;
        }
    }
}
