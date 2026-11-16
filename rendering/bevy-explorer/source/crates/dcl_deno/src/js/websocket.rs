use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use common::rpc::{RpcCall, RpcResultSender};
use dcl_types::{RpcCalls, SceneResourceCounters};
use deno_core::{
    anyhow::{self, anyhow},
    error::AnyError,
    futures::{future::LocalBoxFuture, FutureExt},
    op2, AsyncRefCell, CancelFuture, CancelHandle, OpDecl, OpState, RcRef, Resource, ResourceId,
    ToJsBuffer,
};
use tokio::{
    sync::{mpsc, Notify},
    task::JoinHandle,
};
use tokio_tungstenite::tungstenite::Message;

pub(super) use self::transport::WsNet;
#[cfg(test)]
pub(super) use self::transport::WsResolver;
use self::transport::{
    close_frame, connect, parse_target, pump, queue, Backlog, ConnectError, Connected, Inbound,
    Outbound, SlotGuard, CLOSE_ABNORMAL, INBOUND_QUEUE,
};

// what carries a scene's sockets, whichever engine runs it: shared with `dcl_wasmtime`
#[allow(dead_code)]
#[path = "../../../dcl_wasmtime/src/websocket/transport.rs"]
mod transport;

const KIND_TEXT: u16 = 0;
const KIND_BINARY: u16 = 1;
const KIND_CLOSE: u16 = 2;
const KIND_ERROR: u16 = 3;

pub fn ops() -> Vec<OpDecl> {
    vec![
        op_ws_create(),
        op_ws_connect(),
        op_ws_send_text(),
        op_ws_send_binary(),
        op_ws_send_binary_ab(),
        op_ws_close(),
        op_ws_next_event(),
        op_ws_get_buffer(),
        op_ws_get_buffer_as_string(),
        op_ws_get_close_code(),
        op_ws_get_error(),
        op_ws_get_buffered_amount(),
    ]
}

/// Sockets a scene holds: connecting, open, and closing until the stream is dropped.
#[derive(Clone, Default)]
struct WsSlots(Arc<AtomicUsize>);

fn take_slot(state: &mut OpState) -> Result<Arc<SlotGuard>, AnyError> {
    if !state.has::<WsSlots>() {
        state.put(WsSlots::default());
    }
    transport::take_slot(&state.borrow::<WsSlots>().0)
}

pub(super) fn open_sockets(state: &OpState) -> u64 {
    state
        .try_borrow::<WsSlots>()
        .map_or(0, |slots| slots.0.load(Ordering::SeqCst) as u64)
}

fn count(state: &mut OpState, f: impl FnOnce(&mut SceneResourceCounters)) {
    if let Some(counters) = state.try_borrow_mut::<SceneResourceCounters>() {
        f(counters);
    }
}

/// A scene socket. Dropping or closing the resource drops the connection and frees its slot.
struct WsResource {
    connect: RefCell<Option<LocalBoxFuture<'static, Result<Connected, ConnectError>>>>,
    connect_cancel: CancelHandle,
    slot: RefCell<Option<Arc<SlotGuard>>>,
    outbound: RefCell<Option<mpsc::UnboundedSender<Outbound>>>,
    inbound: AsyncRefCell<Option<mpsc::Receiver<Inbound>>>,
    inbound_cancel: CancelHandle,
    draining: Arc<Notify>,
    close_requested: Cell<bool>,
    backlog: Arc<Backlog>,
    pump: RefCell<Option<JoinHandle<()>>>,
    text: RefCell<Option<String>>,
    binary: RefCell<Option<Vec<u8>>>,
    close_code: Cell<u16>,
    message: RefCell<String>,
}

impl WsResource {
    fn shut_down(&self) {
        self.connect_cancel.cancel();
        self.inbound_cancel.cancel();
        self.connect.borrow_mut().take();
        self.outbound.borrow_mut().take();
        if let Some(pump) = self.pump.borrow_mut().take() {
            pump.abort();
        }
        if let Some(slot) = self.slot.borrow_mut().take() {
            slot.release();
        }
    }
}

impl Resource for WsResource {
    fn name(&self) -> Cow<'_, str> {
        "webSocket".into()
    }

    fn close(self: Rc<Self>) {
        self.shut_down();
    }
}

impl Drop for WsResource {
    fn drop(&mut self) {
        if let Some(pump) = self.pump.get_mut().take() {
            pump.abort();
        }
        if let Some(slot) = self.slot.get_mut().take() {
            slot.release();
        }
    }
}

/// Validates the URL and the scene's allowance, takes a slot and asks the user. The connection
/// itself is made by [`op_ws_connect`]; closing the returned resource cancels it.
#[op2(fast)]
#[smi]
pub fn op_ws_create(
    state: &mut OpState,
    #[string] url: String,
    #[string] protocols: String,
) -> Result<ResourceId, AnyError> {
    let result = create(state, &url, &protocols);
    if result.is_err() {
        count(state, |c| c.ws_refused += 1);
    }
    result
}

fn create(state: &mut OpState, url: &str, protocols: &str) -> Result<ResourceId, AnyError> {
    let allow_private = super::fetch::allow_private_network(state);
    let target = parse_target(url, protocols, allow_private)?;
    let net = state.try_borrow::<WsNet>().cloned().unwrap_or_default();
    let slot = take_slot(state)?;

    let (sx, rx) = RpcResultSender::channel();
    state
        .try_borrow_mut::<RpcCalls>()
        .ok_or_else(|| anyhow!("WebSocket is unavailable before the scene starts"))?
        .push(RpcCall::RequestGenericPermission {
            ty: common::structs::PermissionType::Websocket,
            message: Some(target.origin.clone()),
            response: sx,
        })?;

    let connect = async move {
        match rx.await {
            Ok(true) => {}
            Ok(false) => return Err(ConnectError::Refused(anyhow!("User denied the WebSocket"))),
            Err(_) => {
                return Err(ConnectError::Failed(anyhow!(
                    "the WebSocket permission request was dropped"
                )))
            }
        }
        connect(target, &net, allow_private).await
    };

    let resource = WsResource {
        connect: RefCell::new(Some(connect.boxed_local())),
        connect_cancel: CancelHandle::new(),
        slot: RefCell::new(Some(slot)),
        outbound: RefCell::new(None),
        inbound: AsyncRefCell::new(None),
        inbound_cancel: CancelHandle::new(),
        draining: Arc::new(Notify::new()),
        close_requested: Cell::new(false),
        backlog: Arc::default(),
        pump: RefCell::new(None),
        text: RefCell::new(None),
        binary: RefCell::new(None),
        close_code: Cell::new(CLOSE_ABNORMAL),
        message: RefCell::new(String::new()),
    };
    Ok(state.resource_table.add(resource))
}

fn get_resource(state: &OpState, rid: ResourceId) -> Result<Rc<WsResource>, AnyError> {
    state.resource_table.get::<WsResource>(rid)
}

/// Completes the connection [`op_ws_create`] started and returns the agreed protocol.
#[op2(async)]
#[string]
pub async fn op_ws_connect(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: ResourceId,
) -> Result<String, AnyError> {
    let resource = get_resource(&state.borrow(), rid)?;
    let connect = resource
        .connect
        .borrow_mut()
        .take()
        .ok_or_else(|| anyhow!("WebSocket is not connecting"))?;
    let result = std::panic::AssertUnwindSafe(connect)
        .catch_unwind()
        .or_cancel(RcRef::map(&resource, |r| &r.connect_cancel))
        .await;
    let connected = match result {
        Ok(Ok(Ok(connected))) => connected,
        Ok(Ok(Err(ConnectError::Refused(e)))) => {
            resource.shut_down();
            count(&mut state.borrow_mut(), |c| c.ws_refused += 1);
            return Err(e);
        }
        Ok(Ok(Err(ConnectError::Failed(e)))) => {
            resource.shut_down();
            count(&mut state.borrow_mut(), |c| c.ws_failed += 1);
            return Err(e);
        }
        Ok(Err(_)) => {
            resource.shut_down();
            count(&mut state.borrow_mut(), |c| c.ws_failed += 1);
            anyhow::bail!("WebSocket handshake failed");
        }
        Err(_) => {
            resource.shut_down();
            anyhow::bail!("WebSocket was closed before the connection was established");
        }
    };

    let Some(slot) = resource.slot.borrow().clone() else {
        anyhow::bail!("WebSocket was closed before the connection was established");
    };
    let handle = tokio::runtime::Handle::try_current()?;
    let (outbound_sx, outbound_rx) = mpsc::unbounded_channel();
    let (inbound_sx, inbound_rx) = mpsc::channel(INBOUND_QUEUE);
    let net = state
        .borrow()
        .try_borrow::<WsNet>()
        .cloned()
        .unwrap_or_default();
    let pump = handle.spawn(pump(
        connected.socket,
        outbound_rx,
        inbound_sx,
        resource.backlog.clone(),
        resource.draining.clone(),
        (net.close_timeout, net.close_drain_timeout),
        slot,
    ));
    *resource.pump.borrow_mut() = Some(pump);
    *resource.outbound.borrow_mut() = Some(outbound_sx);
    *RcRef::map(&resource, |r| &r.inbound).borrow_mut().await = Some(inbound_rx);
    count(&mut state.borrow_mut(), |c| c.ws_opened += 1);
    Ok(connected.protocol)
}

/// Queues a message of `len` payload bytes; `message` is built only once the send is accepted.
fn send(
    state: &mut OpState,
    rid: ResourceId,
    len: usize,
    message: impl FnOnce() -> Message,
) -> Result<(), AnyError> {
    let resource = get_resource(state, rid)?;
    if resource.close_requested.get() {
        anyhow::bail!("WebSocket is closing");
    }
    let outbound = resource.outbound.borrow();
    let outbound = outbound
        .as_ref()
        .ok_or_else(|| anyhow!("WebSocket is not open"))?;
    if !queue(outbound, &resource.backlog, len, message)? {
        return Ok(());
    }
    count(state, |c| {
        c.ws_msgs_out += 1;
        c.ws_bytes_out += len as u64;
    });
    Ok(())
}

#[op2(fast)]
pub fn op_ws_send_text(
    state: &mut OpState,
    #[smi] rid: ResourceId,
    #[string] data: String,
) -> Result<(), AnyError> {
    send(state, rid, data.len(), || Message::text(data))
}

#[op2]
pub fn op_ws_send_binary(
    state: &mut OpState,
    #[smi] rid: ResourceId,
    #[anybuffer] data: &[u8],
) -> Result<(), AnyError> {
    send(state, rid, data.len(), || Message::binary(data.to_vec()))
}

#[op2(fast)]
pub fn op_ws_send_binary_ab(
    state: &mut OpState,
    #[smi] rid: ResourceId,
    #[arraybuffer] data: &[u8],
) -> Result<(), AnyError> {
    send(state, rid, data.len(), || Message::binary(data.to_vec()))
}

/// Starts the closing handshake once [`op_ws_connect`] has finished, even if the scene has
/// not yet seen that result; before then it cancels the connection. The socket is dropped
/// when the peer answers or after the close timeout.
#[op2]
pub fn op_ws_close(
    state: &mut OpState,
    #[smi] rid: ResourceId,
    code: Option<f64>,
    #[string] reason: Option<String>,
) -> Result<(), AnyError> {
    let code = match code {
        None => None,
        Some(code)
            if code == 1000.0 || (code.fract() == 0.0 && (3000.0..5000.0).contains(&code)) =>
        {
            Some(code as u16)
        }
        Some(_) => {
            anyhow::bail!("The close code must be either 1000 or in the range of 3000 to 4999.")
        }
    };
    let reason = reason.unwrap_or_default();
    if reason.len() > 123 {
        anyhow::bail!("The close reason may not be longer than 123 bytes.");
    }
    let resource = get_resource(state, rid)?;
    let outbound = resource.outbound.borrow().clone();
    let Some(outbound) = outbound else {
        // still connecting: abandon the handshake and free the slot now
        resource.shut_down();
        return Ok(());
    };
    if resource.close_requested.replace(true) {
        return Ok(());
    }
    resource.draining.notify_one();
    let _ = outbound.send(Outbound::Close(close_frame(code, reason)));
    Ok(())
}

/// Waits for the next event and returns its kind: 0 text, 1 binary, 2 close, 3 error. The
/// payload, close code and reason or error are read with the getters below.
#[op2(async)]
pub async fn op_ws_next_event(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: ResourceId,
) -> Result<u16, AnyError> {
    let resource = get_resource(&state.borrow(), rid)?;
    let event = {
        let mut inbound = RcRef::map(&resource, |r| &r.inbound).borrow_mut().await;
        let Some(receiver) = &mut *inbound else {
            anyhow::bail!("WebSocket is not open");
        };
        receiver
            .recv()
            .or_cancel(RcRef::map(&resource, |r| &r.inbound_cancel))
            .await
    };
    let kind = match event {
        Ok(Some(Inbound::Text(text))) => {
            count(&mut state.borrow_mut(), |c| {
                c.ws_msgs_in += 1;
                c.ws_bytes_in += text.len() as u64;
            });
            *resource.text.borrow_mut() = Some(text);
            KIND_TEXT
        }
        Ok(Some(Inbound::Binary(data))) => {
            count(&mut state.borrow_mut(), |c| {
                c.ws_msgs_in += 1;
                c.ws_bytes_in += data.len() as u64;
            });
            *resource.binary.borrow_mut() = Some(data);
            KIND_BINARY
        }
        Ok(Some(Inbound::Close(code, reason))) => {
            resource.close_code.set(code);
            *resource.message.borrow_mut() = reason;
            KIND_CLOSE
        }
        Ok(Some(Inbound::Error(message))) => {
            *resource.message.borrow_mut() = message;
            KIND_ERROR
        }
        // the connection ended without a close frame
        Ok(None) | Err(_) => {
            resource.close_code.set(CLOSE_ABNORMAL);
            resource.message.borrow_mut().clear();
            KIND_CLOSE
        }
    };
    if kind == KIND_CLOSE || kind == KIND_ERROR {
        // the socket is finished: free what a scene that never closes the rid would hold
        *RcRef::map(&resource, |r| &r.inbound).borrow_mut().await = None;
        resource.text.borrow_mut().take();
        resource.binary.borrow_mut().take();
    }
    Ok(kind)
}

#[op2]
#[serde]
pub fn op_ws_get_buffer(
    state: &mut OpState,
    #[smi] rid: ResourceId,
) -> Result<Option<ToJsBuffer>, AnyError> {
    let resource = get_resource(state, rid)?;
    let data = resource.binary.borrow_mut().take();
    Ok(data.map(ToJsBuffer::from))
}

#[op2]
#[string]
pub fn op_ws_get_buffer_as_string(
    state: &mut OpState,
    #[smi] rid: ResourceId,
) -> Result<Option<String>, AnyError> {
    let resource = get_resource(state, rid)?;
    let text = resource.text.borrow_mut().take();
    Ok(text)
}

#[op2(fast)]
#[smi]
pub fn op_ws_get_close_code(state: &mut OpState, #[smi] rid: ResourceId) -> Result<u32, AnyError> {
    Ok(get_resource(state, rid)?.close_code.get().into())
}

/// The close reason after a close event, or the error message after an error event.
#[op2]
#[string]
pub fn op_ws_get_error(state: &mut OpState, #[smi] rid: ResourceId) -> Result<String, AnyError> {
    let resource = get_resource(state, rid)?;
    let message = std::mem::take(&mut *resource.message.borrow_mut());
    Ok(message)
}

#[op2(fast)]
#[smi]
pub fn op_ws_get_buffered_amount(
    state: &mut OpState,
    #[smi] rid: ResourceId,
) -> Result<u32, AnyError> {
    let buffered = get_resource(state, rid)?
        .backlog
        .bytes
        .load(Ordering::SeqCst);
    Ok(u32::try_from(buffered).unwrap_or(u32::MAX))
}
