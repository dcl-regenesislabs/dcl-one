//! What the sandbox worker needs to host a wasm scene: the module itself and
//! the shared method dispatcher (`dcl_js::guest_api`).

use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::{Rc, Weak},
    sync::Arc,
    task::{Context, Poll, Waker},
};

use crate::{inner::gotham_state::GothamState, WasmError, WorkerContext};
use common::structs::SceneJsFile;
use dcl_js::host_proto::IntlError;
use dcl_js::{
    guest_api::Items,
    http::{HttpClient, HttpRequest, HttpResponse},
    intl::{IntlFailure, IntlHost, IntlResult},
    request_policy::{self, allow_private_network, server_body_cap},
    socket_policy::{
        self, count, take_slot, SlotGuard, SocketSlots, HANDSHAKE_TIMEOUT,
        MAX_INBOUND_MESSAGE_BYTES, MAX_WS_BUFFERED_BYTES, MESSAGE_OVERHEAD,
    },
    web_socket::{
        refused, Connection, EventQueue, Outgoing, SocketControl, SocketEvent, WebSocketClient,
    },
};
use dcl_types::interface::crdt_context::CrdtContext;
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

/// The scene's guest notes where its script's time goes when asked to (`dcl_js::profile`),
/// and runs the scene's javascript as it was built, or rewritten.
#[wasm_bindgen]
pub fn op_profile_kept(state: &WorkerContext, runs_as_built: bool) {
    state
        .rc()
        .borrow_mut()
        .put(dcl_js::profile::KeepsProfile { runs_as_built });
}

/// What the worker is to tell that guest after an update: 0 for nothing, 1 to begin, noting
/// each `op_profile_interval_ms`, 2 to end and hand what it noted to `op_profile_done`.
#[wasm_bindgen]
pub fn op_profile_step(state: &WorkerContext) -> u32 {
    match dcl_js::profile::step(&mut *state.rc().borrow_mut()) {
        dcl_js::profile::Step::Nothing => 0,
        dcl_js::profile::Step::Start => 1,
        dcl_js::profile::Step::Stop => 2,
    }
}

#[wasm_bindgen]
pub fn op_profile_interval_ms(_state: &WorkerContext) -> f64 {
    dcl_js::profile::INTERVAL_MS
}

#[wasm_bindgen]
pub fn op_profile_done(state: &WorkerContext, noted: Option<Vec<u8>>) {
    dcl_js::profile::done(&mut *state.rc().borrow_mut(), noted);
}

/// The scene's state, with the scene's HTTP client in it for `Http/Fetch` and `SignedFetch`
/// and its WebSocket client for `WebSocket/*` (each the scene's allowance, `request_policy`
/// and `socket_policy`, over what the worker sends and opens), the browser's `Intl` for
/// `Intl/Ask`. The scene's stored file, for `LocalStorage`, is `storage_ready`'s to put there.
fn guest_state(context: &WorkerContext) -> Rc<RefCell<GothamState>> {
    let state = context.rc();
    if !state.borrow().has::<HttpClient>() {
        // fixed for the scene's life, as its allowance is
        let is_server = state.borrow().borrow::<CrdtContext>().is_server;
        let network = HttpClient::new(move |request| async move {
            web_fetch(request, is_server)
                .await
                .map_err(|error| error_text(&error))
        });
        let client = request_policy::client(Rc::downgrade(&state), network);
        state.borrow_mut().put(client);
    }
    if !state.borrow().has::<WebSocketClient>() {
        let slots = SocketSlots::default();
        state.borrow_mut().put(slots.clone());
        let scene = Rc::downgrade(&state);
        let network =
            WebSocketClient::new(move |url, protocols| web_socket(&scene, &slots, url, protocols));
        let client = socket_policy::client(&state, network);
        state.borrow_mut().put(client);
    }
    if !state.borrow().has::<IntlHost>() {
        state.borrow_mut().put(IntlHost::new(web_intl));
    }
    state
}

/// Before a `LocalStorage` call: the store is put in the scene's state once the player's file
/// is open, which it is not until they have signed in, and the call fails until then as the
/// worker's own storage ops do. The file is one player's for the scene's life.
fn storage_ready(context: &WorkerContext, method: i32) -> Result<(), WasmError> {
    if dcl_js::guest_api::service(method) != Some("LocalStorage") {
        return Ok(());
    }
    crate::inner::local_storage::address(context)?;
    let state = context.rc();
    if !state.borrow().has::<dcl_js::local_storage::LocalStorage>() {
        let storage = crate::inner::local_storage::for_guest(context);
        state.borrow_mut().put(storage);
    }
    Ok(())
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

// What sends a permitted request on web: the worker's own `fetch`, which sandbox_worker.js has
// put behind the node's routes. A browser resolves and dials by itself, so of what native's
// client checks, this holds to what can be asked of `fetch`: the redirect mode is not the
// scene's to choose (the client follows, and the server, which cannot be handed the redirect
// to judge, fails on one), nothing of the page's own goes with the request (no cookies, no
// referrer), and the server's caps on a body. The address a name resolves to, and each address
// a redirect leads to, are the browser's to refuse.
async fn web_fetch(request: HttpRequest, is_server: bool) -> Result<HttpResponse, JsValue> {
    let global = js_sys::global();
    let fetch: js_sys::Function = js_sys::Reflect::get(&global, &"fetch".into())?.dyn_into()?;
    let init = js_sys::Object::new();
    js_sys::Reflect::set(&init, &"method".into(), &request.method.into())?;
    let range_request = request
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("range"));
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
    let redirect = if is_server { "error" } else { "follow" };
    js_sys::Reflect::set(&init, &"redirect".into(), &redirect.into())?;
    js_sys::Reflect::set(&init, &"credentials".into(), &"omit".into())?;
    js_sys::Reflect::set(&init, &"referrerPolicy".into(), &"no-referrer".into())?;

    let response = fetch.call2(&global, &request.url.as_str().into(), &init)?;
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
    let body = match server_body_cap(is_server, range_request) {
        Some(cap) => {
            let declared = headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, length)| length.trim().parse::<u64>().ok());
            if let Some(declared) = declared.filter(|declared| *declared > cap) {
                cancel_body(&response);
                return Err(JsValue::from_str(&format!(
                    "response body exceeds {cap} bytes (declared {declared}) ({})",
                    request.url
                )));
            }
            read_within(&response, cap, &request.url).await?
        }
        None => {
            let body = JsFuture::from(response.array_buffer()?).await?;
            js_sys::Uint8Array::new(&body).to_vec()
        }
    };
    Ok(HttpResponse {
        status: response.status(),
        status_text: response.status_text(),
        headers,
        url: response.url(),
        body,
    })
}

// A response's whole body, read a piece at a time so that one past `cap` is let go of where
// it passes it.
async fn read_within(
    response: &web_sys::Response,
    cap: u64,
    url: &str,
) -> Result<Vec<u8>, JsValue> {
    let body = Reflect::get(response, &"body".into())?;
    if body.is_null() || body.is_undefined() {
        return Ok(Vec::new());
    }
    let reader = method(&body, "getReader")?.call0(&body)?;
    let read = method(&reader, "read")?;
    let mut collected = Vec::new();
    loop {
        let piece = JsFuture::from(read.call0(&reader)?.dyn_into::<js_sys::Promise>()?).await?;
        if Reflect::get(&piece, &"done".into())?.is_truthy() {
            return Ok(collected);
        }
        let piece: js_sys::Uint8Array = Reflect::get(&piece, &"value".into())?.dyn_into()?;
        let at = collected.len();
        if at as u64 + piece.length() as u64 > cap {
            if let Ok(cancel) = method(&reader, "cancel") {
                let _ = cancel.call0(&reader);
            }
            return Err(JsValue::from_str(&format!(
                "response body exceeds {cap} bytes ({url})"
            )));
        }
        collected.resize(at + piece.length() as usize, 0);
        piece.copy_to(&mut collected[at..]);
    }
}

// Lets go of a response whose body will not be read.
fn cancel_body(response: &web_sys::Response) {
    if let Ok(body) = Reflect::get(response, &"body".into()) {
        if let Ok(cancel) = method(&body, "cancel") {
            let _ = cancel.call0(&body);
        }
    }
}

fn method(of: &JsValue, name: &str) -> Result<js_sys::Function, JsValue> {
    Reflect::get(of, &name.into())?.dyn_into()
}

// What carries a permitted socket on web: the worker's own `WebSocket`, as one of the sockets
// the scene may hold at once. The browser makes the connection, so of what native's transport
// checks, this holds to what can be asked of a `WebSocket`: what its URL says without
// resolving it, the handshake's deadline, the cap on what is waiting to be sent, and a
// message too large to take, which closes the socket once it has arrived. The address a name
// resolves to, the handshake itself and what the two ends agree in it are the browser's.
fn web_socket(
    scene: &Weak<RefCell<GothamState>>,
    slots: &SocketSlots,
    url: String,
    protocols: Vec<String>,
) -> Connection {
    let refuse = |error: String| {
        count(scene, |c| c.ws_refused += 1);
        refused(error)
    };
    let allow_private = scene
        .upgrade()
        .is_some_and(|scene| allow_private_network(&*scene.borrow()));
    if let Err(error) = common::util::assert_public_literal(&url, allow_private) {
        return refuse(error.to_string());
    }
    let slot = match take_slot(&slots.0) {
        Ok(slot) => slot,
        Err(error) => return refuse(error.to_string()),
    };
    let events = EventQueue::default();
    match WebSocket::open(&events, scene, slot, &url, &protocols) {
        Ok(socket) => Connection {
            events: events.stream(),
            control: Rc::new(socket),
        },
        Err(error) => {
            count(scene, |c| c.ws_failed += 1);
            refused(error_text(&error))
        }
    }
}

struct WebSocket {
    socket: JsValue,
    scene: Weak<RefCell<GothamState>>,
    // one of the scene's sockets, until this one has closed or failed
    slot: Arc<SlotGuard>,
    // the socket's `on*` handlers and its handshake's timer, which have to live as long as
    // either can be called
    handlers: Vec<Closure<dyn FnMut(JsValue)>>,
    // the timer that ends a handshake that takes too long
    deadline: Option<JsValue>,
}

impl WebSocket {
    fn open(
        events: &EventQueue,
        scene: &Weak<RefCell<GothamState>>,
        slot: Arc<SlotGuard>,
        url: &str,
        protocols: &[String],
    ) -> Result<Self, JsValue> {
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
            scene: scene.clone(),
            slot,
            handlers: Vec::new(),
            deadline: None,
        };
        let opened = Rc::new(Cell::new(false));
        // set once a socket that never opened has been counted as failed
        let failed = Rc::new(Cell::new(false));
        let field = |value: &JsValue, name: &str| Reflect::get(value, &name.into()).ok();
        let close = |socket: &JsValue, code: u16| {
            if let Ok(close) = method(socket, "close") {
                let _ = close.call1(socket, &code.into());
            }
        };

        let (queue, socket, open, scene) = (
            events.clone(),
            this.socket.clone(),
            opened.clone(),
            this.scene.clone(),
        );
        this.on("onopen", move |_| {
            open.set(true);
            count(&scene, |c| c.ws_opened += 1);
            let text = |name| field(&socket, name).and_then(|value| value.as_string());
            queue.push(Ok(SocketEvent::Open {
                protocol: text("protocol").unwrap_or_default(),
                extensions: text("extensions").unwrap_or_default(),
            }));
        })?;
        let (queue, socket, scene) = (events.clone(), this.socket.clone(), this.scene.clone());
        this.on("onmessage", move |event| {
            let data = field(&event, "data").unwrap_or_default();
            let text = data.as_string();
            let len = match &text {
                Some(text) => text.len(),
                None => js_sys::Uint8Array::new(&data).length() as usize,
            };
            if len >= MAX_INBOUND_MESSAGE_BYTES {
                queue.push(Ok(SocketEvent::Error(format!(
                    "WebSocket message of {len} bytes is too large"
                ))));
                // "message too big"
                close(&socket, 1009);
                return;
            }
            count(&scene, |c| {
                c.ws_msgs_in += 1;
                c.ws_bytes_in += len as u64;
            });
            queue.push(Ok(match text {
                Some(text) => SocketEvent::Text(text),
                None => SocketEvent::Binary(js_sys::Uint8Array::new(&data).to_vec()),
            }));
        })?;
        // a browser says nothing of why
        let (queue, open, scene, slot, fail) = (
            events.clone(),
            opened.clone(),
            this.scene.clone(),
            this.slot.clone(),
            failed.clone(),
        );
        this.on("onerror", move |_| {
            queue.push(match open.get() {
                true => Ok(SocketEvent::Error("WebSocket error".to_owned())),
                false => {
                    if !fail.replace(true) {
                        count(&scene, |c| c.ws_failed += 1);
                    }
                    slot.release();
                    Err("WebSocket connection failed".to_owned())
                }
            });
        })?;
        let (queue, open, slot) = (events.clone(), opened.clone(), this.slot.clone());
        this.on("onclose", move |event| {
            slot.release();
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

        // a handshake that is not done in time is abandoned, and its slot freed
        let (queue, socket, open, scene, slot) = (
            events.clone(),
            this.socket.clone(),
            opened,
            this.scene.clone(),
            this.slot.clone(),
        );
        let late = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            if open.get() {
                return;
            }
            if !failed.replace(true) {
                count(&scene, |c| c.ws_failed += 1);
            }
            slot.release();
            queue.push(Err("WebSocket handshake timed out".to_owned()));
            close(&socket, 1000);
        });
        let global = js_sys::global();
        this.deadline = method(&global, "setTimeout")?
            .call2(
                &global,
                late.as_ref(),
                &(HANDSHAKE_TIMEOUT.as_millis() as u32).into(),
            )
            .ok();
        this.handlers.push(late);
        Ok(this)
    }

    fn on(&mut self, name: &str, handler: impl FnMut(JsValue) + 'static) -> Result<(), JsValue> {
        let handler = Closure::<dyn FnMut(JsValue)>::new(handler);
        Reflect::set(&self.socket, &name.into(), handler.as_ref())?;
        self.handlers.push(handler);
        Ok(())
    }

    fn method(&self, name: &str) -> Result<js_sys::Function, String> {
        method(&self.socket, name).map_err(|error| error_text(&error))
    }
}

impl SocketControl for WebSocket {
    fn send(&self, data: Outgoing) -> Result<(), String> {
        let len = match &data {
            Outgoing::Text(text) => text.len(),
            Outgoing::Binary(bytes) => bytes.len(),
        };
        // what the browser has yet to send is all that is known of what is waiting
        let waiting = Reflect::get(&self.socket, &"bufferedAmount".into())
            .ok()
            .and_then(|waiting| waiting.as_f64())
            .unwrap_or_default() as usize;
        if waiting.saturating_add(len).saturating_add(MESSAGE_OVERHEAD) > MAX_WS_BUFFERED_BYTES {
            return Err(format!(
                "WebSocket send refused: outbound buffer exceeds {MAX_WS_BUFFERED_BYTES} bytes"
            ));
        }
        let data = match data {
            Outgoing::Text(text) => JsValue::from(text),
            // a copy outside the scene runtime's shared memory, which a socket does not take
            Outgoing::Binary(bytes) => js_sys::Uint8Array::from(bytes.as_slice()).into(),
        };
        self.method("send")?
            .call1(&self.socket, &data)
            .map_err(|error| error_text(&error))?;
        count(&self.scene, |c| {
            c.ws_msgs_out += 1;
            c.ws_bytes_out += len as u64;
        });
        Ok(())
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

// The socket goes with the scene's last hold on it: its handlers and its timer before their
// closures, the socket itself if it is still open, and its slot. R14 exception: nothing else owns
// the browser socket, and these are synchronous calls on the thread that created it (a `JsValue`
// cannot leave it).
impl Drop for WebSocket {
    fn drop(&mut self) {
        for name in ["onopen", "onmessage", "onerror", "onclose"] {
            let _ = Reflect::set(&self.socket, &name.into(), &JsValue::NULL);
        }
        if let Some(deadline) = self.deadline.take() {
            let global = js_sys::global();
            if let Ok(clear) = method(&global, "clearTimeout") {
                let _ = clear.call1(&global, &deadline);
            }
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
        self.slot.release();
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
    if let Err(error) = storage_ready(state, method) {
        return js_sys::Promise::reject(&JsValue::from(error));
    }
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
    storage_ready(state, method)?;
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
