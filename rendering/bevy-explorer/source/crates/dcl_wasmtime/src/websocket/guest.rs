//! PROOF OF CONCEPT. What carries the sockets of a scene in a wasm guest on native
//! (`dcl_js::web_socket`), once `dcl_js::socket_policy` has permitted them: the connection a
//! JavaScript scene's `WebSocket` gets (`transport`). The scene's allowance of sockets, the
//! addresses dialled, the handshake's deadline, and the caps on what is buffered and received.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{atomic::AtomicUsize, Arc},
};

pub(crate) use dcl_js::socket_policy::open_sockets;
use dcl_js::{
    socket_policy::{count, SocketSlots},
    web_socket::{Connection, Outgoing, SocketControl, SocketEvent, WebSocketClient},
    State,
};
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

/// The scene's client (`dcl_js::socket_policy`), over `network`: the network itself when
/// `None`, as one of the sockets this scene may hold at once.
pub(crate) fn client<S: State + 'static>(
    state: &Rc<RefCell<S>>,
    network: Option<WebSocketClient>,
) -> WebSocketClient {
    let network = network.unwrap_or_else(|| {
        let slots = SocketSlots::default();
        state.borrow_mut().put(slots.clone());
        self::network(Rc::downgrade(state), slots.0)
    });
    dcl_js::socket_policy::client(state, network)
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
