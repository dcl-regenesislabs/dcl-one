//! PROOF OF CONCEPT. The native host's WebSocket client for a scene in a wasm guest
//! (`dcl_js::web_socket`): the connection a JavaScript scene's `WebSocket` gets (`transport`),
//! through the same checks. The URL and protocols and then the Websocket permission, as
//! `op_ws_create` has them; then the scene's allowance of sockets, the addresses dialled, the
//! handshake's deadline, and the caps on what is buffered and received.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use common::rpc::{RpcCall, RpcResultSender};
use dcl_js::{
    web_socket::{
        refused, Connection, Outgoing, SocketControl, SocketEvent, SocketEvents, WebSocketClient,
    },
    State,
};
use dcl_types::{RpcCalls, SceneResourceCounters};
use futures_util::{stream, StreamExt};
use tokio::{
    sync::{mpsc, Notify},
    task::JoinHandle,
};
use tokio_tungstenite::tungstenite::Message;

use super::{
    super::fetch::allow_private_network,
    transport::{
        close_frame, connect, parse_target, pump, queue, take_slot, Backlog, ConnectError, Inbound,
        Outbound, SlotGuard, WsNet, CLOSE_ABNORMAL, INBOUND_QUEUE,
    },
};

/// The scene's side of a socket: what its URL and protocols are refused for, then the
/// Websocket permission, then `network` (the network itself when `None`). The scene's state is
/// held weakly: the client lives in it.
pub(crate) fn client<S: State + 'static>(
    state: &Rc<RefCell<S>>,
    network: Option<WebSocketClient>,
) -> WebSocketClient {
    let scene = Rc::downgrade(state);
    let network = network.unwrap_or_else(|| {
        let slots = Slots::default();
        state.borrow_mut().put(slots.clone());
        self::network(scene.clone(), slots.0)
    });
    WebSocketClient::new(move |url, protocols| {
        let origin = scene
            .upgrade()
            .ok_or_else(|| "the scene has ended".to_owned())
            .and_then(|scene| {
                let allow_private = allow_private_network(&*scene.borrow());
                parse_target(&url, &protocols.join(", "), allow_private)
                    .map(|target| target.origin)
                    .map_err(|error| error.to_string())
            });
        let origin = match origin {
            Ok(origin) => origin,
            Err(error) => {
                count(&scene, |c| c.ws_refused += 1);
                return refused(error);
            }
        };
        let scene = scene.clone();
        let network = network.clone();
        let opened = Rc::new(RefCell::new(None));
        let control = Rc::new(Opened(opened.clone()));
        let events = stream::once(async move {
            let asked = scene.upgrade().ok_or("the scene has ended")?;
            if let Err(denied) = ask_permission(&asked, origin).await {
                count(&scene, |c| c.ws_refused += 1);
                return Err(denied);
            }
            Ok(network.open(url, protocols))
        })
        .flat_map(
            move |connection: Result<Connection, String>| -> SocketEvents {
                match connection {
                    Ok(connection) => {
                        *opened.borrow_mut() = Some(connection.control);
                        connection.events
                    }
                    Err(error) => Box::pin(stream::iter([Err(error)])),
                }
            },
        );
        Connection {
            events: Box::pin(events),
            control,
        }
    })
}

// The user's answer for a socket to `origin`, which is what the prompt shows.
async fn ask_permission(scene: &Rc<RefCell<impl State>>, origin: String) -> Result<(), String> {
    let (sx, rx) = RpcResultSender::channel();
    scene
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::RequestGenericPermission {
            ty: common::structs::PermissionType::Websocket,
            message: Some(origin),
            response: sx,
        })
        .map_err(|error| error.to_string())?;
    match rx.await {
        Ok(true) => Ok(()),
        Ok(false) => Err("User denied the WebSocket".to_owned()),
        Err(_) => Err("the WebSocket permission request was dropped".to_owned()),
    }
}

/// The sockets the scene holds of its allowance: connecting, open, and closing.
#[derive(Clone, Default)]
struct Slots(Arc<AtomicUsize>);

/// The scene's sockets held, for its statistics.
pub(crate) fn open_sockets(state: &impl State) -> u64 {
    state
        .try_borrow::<Slots>()
        .map_or(0, |slots| slots.0.load(Ordering::SeqCst) as u64)
}

// Counts in the scene's statistics, while there is a scene.
fn count<S: State>(scene: &Weak<RefCell<S>>, f: impl FnOnce(&mut SceneResourceCounters)) {
    if let Some(scene) = scene.upgrade() {
        if let Some(counters) = scene.borrow_mut().try_borrow_mut::<SceneResourceCounters>() {
            f(counters);
        }
    }
}

// The socket `network` opened, once the permission is given.
struct Opened(Rc<RefCell<Option<Rc<dyn SocketControl>>>>);

impl Opened {
    fn socket(&self) -> Result<Rc<dyn SocketControl>, String> {
        self.0
            .borrow()
            .clone()
            .ok_or_else(|| "the socket is not open".to_owned())
    }
}

impl SocketControl for Opened {
    fn send(&self, data: Outgoing) -> Result<(), String> {
        self.socket()?.send(data)
    }
    fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), String> {
        self.socket()?.close(code, reason)
    }
}

/// What carries a permitted socket's frames: a connection of `transport`, one of the sockets
/// this scene may hold at once.
fn network<S: State + 'static>(
    scene: Weak<RefCell<S>>,
    slots: Arc<AtomicUsize>,
) -> WebSocketClient {
    WebSocketClient::new(move |url, protocols| {
        let socket = Rc::new(Socket {
            scene: scene.clone(),
            link: RefCell::new(None),
            closing: Cell::new(false),
        });
        let first = Step::Connect(scene.clone(), slots.clone(), url, protocols);
        let events = stream::unfold((first, socket.clone()), move |(step, socket)| async move {
            let (events, next) = match step {
                Step::Done => return None,
                Step::Connect(scene, slots, url, protocols) => {
                    open(&socket, scene, slots, url, protocols).await
                }
                Step::Read(inbound) => read(&socket, inbound).await,
            };
            Some((stream::iter(events), (next, socket)))
        })
        .flatten();
        Connection {
            events: Box::pin(events),
            control: socket,
        }
    })
}

type Events = Vec<Result<SocketEvent, String>>;

enum Step<S> {
    Connect(Weak<RefCell<S>>, Arc<AtomicUsize>, String, Vec<String>),
    Read(mpsc::Receiver<Inbound>),
    Done,
}

/// One socket, as the scene sees it: its connection once there is one, and whether the scene
/// has started closing it.
struct Socket<S> {
    scene: Weak<RefCell<S>>,
    link: RefCell<Option<Link>>,
    closing: Cell<bool>,
}

/// The scene's ends of an open connection. Dropping it drops the connection and frees its slot.
struct Link {
    outbound: mpsc::UnboundedSender<Outbound>,
    backlog: Arc<Backlog>,
    draining: Arc<Notify>,
    pump: JoinHandle<()>,
    slot: Arc<SlotGuard>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.pump.abort();
        self.slot.release();
    }
}

impl<S: State> SocketControl for Socket<S> {
    fn send(&self, data: Outgoing) -> Result<(), String> {
        let link = self.link.borrow();
        let link = link.as_ref().ok_or("WebSocket is not open")?;
        if self.closing.get() {
            return Err("WebSocket is closing".to_owned());
        }
        let len = match &data {
            Outgoing::Text(text) => text.len(),
            Outgoing::Binary(bytes) => bytes.len(),
        };
        let queued = queue(&link.outbound, &link.backlog, len, || match data {
            Outgoing::Text(text) => Message::text(text),
            Outgoing::Binary(bytes) => Message::binary(bytes),
        })
        .map_err(|error| error.to_string())?;
        if queued {
            count(&self.scene, |c| {
                c.ws_msgs_out += 1;
                c.ws_bytes_out += len as u64;
            });
        }
        Ok(())
    }

    // Starts the closing handshake, or, before there is a connection, has `open` abandon it.
    fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), String> {
        if self.closing.replace(true) {
            return Ok(());
        }
        if let Some(link) = &*self.link.borrow() {
            link.draining.notify_one();
            let frame = close_frame(code, reason.unwrap_or_default());
            let _ = link.outbound.send(Outbound::Close(frame));
        }
        Ok(())
    }
}

// The connection, within the scene's allowance and the handshake's deadline, and the task that
// moves its frames: the open event, or why there is none.
async fn open<S: State>(
    socket: &Socket<S>,
    scene: Weak<RefCell<S>>,
    slots: Arc<AtomicUsize>,
    url: String,
    protocols: Vec<String>,
) -> (Events, Step<S>) {
    let failed = |error: String| (vec![Err(error)], Step::Done);
    let refuse = |error: String| {
        count(&socket.scene, |c| c.ws_refused += 1);
        failed(error)
    };
    let Some(scene) = scene.upgrade() else {
        return failed("the scene has ended".to_owned());
    };
    let (allow_private, net) = {
        let scene = scene.borrow();
        (
            allow_private_network(&*scene),
            scene.try_borrow::<WsNet>().cloned().unwrap_or_default(),
        )
    };
    drop(scene);
    let target = match parse_target(&url, &protocols.join(", "), allow_private) {
        Ok(target) => target,
        Err(error) => return refuse(error.to_string()),
    };
    let slot = match take_slot(&slots) {
        Ok(slot) => slot,
        Err(error) => return refuse(error.to_string()),
    };
    let connected = match connect(target, &net, allow_private).await {
        Ok(connected) => connected,
        Err(ConnectError::Refused(error)) => return refuse(error.to_string()),
        Err(ConnectError::Failed(error)) => {
            count(&socket.scene, |c| c.ws_failed += 1);
            return failed(error.to_string());
        }
    };
    if socket.closing.get() {
        return failed("WebSocket was closed before the connection was established".to_owned());
    }
    let (outbound, outbound_rx) = mpsc::unbounded_channel();
    let (inbound_sx, inbound) = mpsc::channel(INBOUND_QUEUE);
    let backlog = Arc::<Backlog>::default();
    let draining = Arc::new(Notify::new());
    let pump = tokio::runtime::Handle::current().spawn(pump(
        connected.socket,
        outbound_rx,
        inbound_sx,
        backlog.clone(),
        draining.clone(),
        (net.close_timeout, net.close_drain_timeout),
        slot.clone(),
    ));
    *socket.link.borrow_mut() = Some(Link {
        outbound,
        backlog,
        draining,
        pump,
        slot,
    });
    count(&socket.scene, |c| c.ws_opened += 1);
    let open = SocketEvent::Open {
        protocol: connected.protocol,
        // none is offered, so none is agreed
        extensions: String::new(),
    };
    (vec![Ok(open)], Step::Read(inbound))
}

// The next message, or the socket's end, as `websocket.js` dispatches them: a close is clean
// unless the connection ended without one.
async fn read<S: State>(
    socket: &Socket<S>,
    mut inbound: mpsc::Receiver<Inbound>,
) -> (Events, Step<S>) {
    let received = |len: usize| {
        count(&socket.scene, |c| {
            c.ws_msgs_in += 1;
            c.ws_bytes_in += len as u64;
        })
    };
    let abnormal = || SocketEvent::Close {
        code: CLOSE_ABNORMAL,
        reason: String::new(),
        clean: false,
    };
    let events = match inbound.recv().await {
        Some(Inbound::Text(text)) => {
            received(text.len());
            return (vec![Ok(SocketEvent::Text(text))], Step::Read(inbound));
        }
        Some(Inbound::Binary(bytes)) => {
            received(bytes.len());
            return (vec![Ok(SocketEvent::Binary(bytes))], Step::Read(inbound));
        }
        Some(Inbound::Close(code, reason)) => vec![Ok(SocketEvent::Close {
            code,
            reason,
            clean: code != CLOSE_ABNORMAL,
        })],
        Some(Inbound::Error(error)) => vec![Ok(SocketEvent::Error(error)), Ok(abnormal())],
        None => vec![Ok(abnormal())],
    };
    // the socket is finished: its connection and its slot go
    socket.link.borrow_mut().take();
    (events, Step::Done)
}
