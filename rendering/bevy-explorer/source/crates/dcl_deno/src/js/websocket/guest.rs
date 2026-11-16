//! PROOF OF CONCEPT. The native host's WebSocket client for a scene in a wasm guest
//! (`dcl_js::web_socket`): what a JavaScript scene's `WebSocket` gets, through the same checks.
//! The URL rules of `new WebSocket` and `WebSocketPerms::check_net_url` (`wss` outside
//! preview), then the Websocket permission (`ask_permission`), the cap and the handshake's
//! deadline (`within_cap`), the address check on the addresses dialled
//! (`WebSocketPerms::check_resolved`), the outbound buffer cap (`check_buffered`) and the
//! inbound message cap (the `fastwebsockets` fork's default).
//!
//! The connection itself is not deno's, because deno hands a binary message's bytes only to V8
//! (`op_ws_get_buffer` answers with a buffer only V8 can open). It is deno's, rebuilt over the
//! same `fastwebsockets` and TLS configuration: the handshake of `deno_websocket`'s
//! `handshake_websocket`, the reads and writes of its `ServerWebSocket`, and the event loop of
//! its `01_websocket.js`. Unlike deno it does not fall back to WebSocket over HTTP/2 when the
//! TLS handshake for HTTP/1.1 fails.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::HashSet,
    future::Future,
    net::SocketAddr,
    num::NonZeroUsize,
    rc::{Rc, Weak},
};

use bytes::Bytes;
use dcl_js::{
    web_socket::{
        refused, Connection, Outgoing, SocketControl, SocketEvent, SocketEvents, WebSocketClient,
    },
    State,
};
use dcl_types::interface::crdt_context::CrdtContext;
use deno_core::{
    anyhow::anyhow,
    error::{invalid_hostname, type_error, AnyError},
    url::Url,
    AsyncMutFuture, AsyncRefCell, ByteString, OpState, RcRef, Resource, ResourceId,
};
use deno_tls::{
    create_client_config, rustls::pki_types::ServerName, rustls::ClientConnection, SocketUse,
    TlsKeys, TlsStream,
};
use deno_websocket::WebSocketPermissions;
use fastwebsockets_08::{
    CloseCode, FragmentCollectorRead, Frame, OpCode, Role, WebSocket, WebSocketWrite,
};
use futures_util::{stream, StreamExt};
use http::{
    header::{CONNECTION, UPGRADE},
    HeaderName, HeaderValue, Method, Request, Uri,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadHalf, WriteHalf},
    net::TcpStream,
};

use super::{
    ask_permission, check_buffered, default_headers, release_ws_slot, within_cap, WebSocketPerms,
    USER_AGENT,
};

/// The scene's side of a socket: what `new WebSocket` refuses outright, then the Websocket
/// permission, then `network` (the network itself when `None`). The scene's state is held
/// weakly: the client lives in it.
pub(crate) fn client<S: State + 'static>(
    state: &Rc<RefCell<S>>,
    network: Option<WebSocketClient>,
) -> WebSocketClient {
    let preview = state.borrow().borrow::<CrdtContext>().preview;
    let scene = Rc::downgrade(state);
    let network = network.unwrap_or_else(|| self::network(scene.clone(), preview));
    WebSocketClient::new(move |url, protocols| {
        let url = match check(&url, &protocols, preview) {
            Ok(url) => url,
            Err(error) => return refused(error),
        };
        let scene = scene.clone();
        let network = network.clone();
        let opened = Rc::new(RefCell::new(None));
        let control = Rc::new(Opened(opened.clone()));
        let events = stream::once(async move {
            let scene = scene.upgrade().ok_or("the scene has ended")?;
            ask_permission(&scene, url.clone())
                .await
                .map_err(|error| error.to_string())?;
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

// What `new WebSocket` throws for, before it asks anything: its own checks and then
// `op_ws_check_permission_and_cancel_handle`'s. A guest need not have built the URL as V8's
// `WebSocket` does, so they are all made here. Answers the URL as that `WebSocket` holds it.
fn check(url: &str, protocols: &[String], preview: bool) -> Result<String, String> {
    let url = Url::parse(url).map_err(|error| error.to_string())?;
    if !matches!(url.scheme(), "ws" | "wss") {
        return Err("Only ws & wss schemes are allowed in a WebSocket URL.".to_owned());
    }
    if url.fragment().is_some() {
        return Err("Fragments are not allowed in a WebSocket URL.".to_owned());
    }
    let mut seen = HashSet::new();
    for protocol in protocols {
        if !seen.insert(protocol.to_ascii_lowercase()) {
            return Err("Can't supply multiple times the same protocol.".to_owned());
        }
        // an HTTP token
        let token = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
        if protocol.is_empty() || !protocol.bytes().all(token) {
            return Err("Invalid protocol value.".to_owned());
        }
    }
    WebSocketPerms { preview }
        .check_net_url(&url, "WebSocket.abort()")
        .map_err(|error| error.to_string())?;
    Ok(url.into())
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

/// What sends a permitted socket's frames: the connection below, in a table of the scene's own
/// sockets that holds the cap as a JavaScript scene's op state does.
fn network<S: State + 'static>(scene: Weak<RefCell<S>>, preview: bool) -> WebSocketClient {
    let table = Rc::new(RefCell::new(OpState::new(None)));
    WebSocketClient::new(move |url, protocols| {
        let socket = Rc::new(Socket {
            table: table.clone(),
            connected: RefCell::new(None),
            closing: Cell::new(false),
        });
        let first = Step::Connect(scene.clone(), url, protocols);
        let events = stream::unfold((first, socket.clone()), move |(step, socket)| async move {
            let (events, next) = match step {
                Step::Done => return None,
                Step::Connect(scene, url, protocols) => {
                    open(&socket, scene, url, protocols, preview).await
                }
                Step::Read => read(&socket).await,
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
    Connect(Weak<RefCell<S>>, String, Vec<String>),
    Read,
    Done,
}

/// One socket, as the scene sees it: its connection once there is one, under its id in the
/// table, and whether the scene has started closing it.
struct Socket {
    table: Rc<RefCell<OpState>>,
    connected: RefCell<Option<(ResourceId, Rc<Connected>)>>,
    closing: Cell<bool>,
}

impl Socket {
    fn connected(&self) -> Result<(ResourceId, Rc<Connected>), String> {
        self.connected
            .borrow()
            .clone()
            .ok_or_else(|| "the socket is not open".to_owned())
    }

    // What `core.tryClose` and the slot's release do for a JavaScript scene's socket.
    fn release(&self) {
        let Some((rid, _)) = self.connected.take() else {
            return;
        };
        if let Ok(mut table) = self.table.try_borrow_mut() {
            release_ws_slot(&mut table, rid);
            let _ = table.resource_table.take_any(rid);
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.release();
    }
}

impl SocketControl for Socket {
    fn send(&self, data: Outgoing) -> Result<(), String> {
        let (_, connected) = self.connected()?;
        let (frame, len) = match data {
            Outgoing::Text(text) => {
                let len = text.len();
                (
                    Frame::new(true, OpCode::Text, None, text.into_bytes().into()),
                    len,
                )
            }
            Outgoing::Binary(bytes) => {
                let len = bytes.len();
                (Frame::new(true, OpCode::Binary, None, bytes.into()), len)
            }
        };
        connected
            .send(frame, len)
            .map_err(|error| error.to_string())
    }

    fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), String> {
        let (rid, connected) = self.connected()?;
        if self.closing.replace(true) {
            return Ok(());
        }
        // the slot goes as the close starts, as in `op_ws_close`
        release_ws_slot(&mut self.table.borrow_mut(), rid);
        let close = connected.start_close(code, reason);
        deno_core::unsync::spawn(async move {
            let _ = close.await;
        });
        Ok(())
    }
}

// The handshake, within the cap and the deadline; the open event, or why there is none.
async fn open<S: State>(
    socket: &Socket,
    scene: Weak<RefCell<S>>,
    url: String,
    protocols: Vec<String>,
    preview: bool,
) -> (Events, Step<S>) {
    let Some(scene) = scene.upgrade() else {
        return (vec![Err("the scene has ended".to_owned())], Step::Done);
    };
    let protocols = protocols.join(", ");
    let handshake = handshake(&url, &protocols, default_headers(None), preview);
    let rid = Cell::new(None);
    let opened = within_cap(
        &scene,
        &socket.table,
        handshake,
        |table, (connected, ..)| {
            let id = table.resource_table.add_rc(connected.clone());
            rid.set(Some(id));
            Some(id)
        },
    )
    .await;
    match (opened, rid.get()) {
        (Ok((connected, protocol, extensions)), Some(rid)) => {
            *socket.connected.borrow_mut() = Some((rid, connected));
            let open = SocketEvent::Open {
                protocol,
                extensions,
            };
            (vec![Ok(open)], Step::Read)
        }
        (Ok(_), None) => unreachable!("an opened socket has an id"),
        (Err(error), _) => (vec![Err(error.to_string())], Step::Done),
    }
}

// The next message, or the socket's end: what the event loop of `01_websocket.js` dispatches.
async fn read<S>(socket: &Socket) -> (Events, Step<S>) {
    let Ok((rid, connected)) = socket.connected() else {
        return (Vec::new(), Step::Done);
    };
    let events = match connected.next().await {
        Next::Text(text) => return (vec![Ok(SocketEvent::Text(text))], Step::Read),
        Next::Binary(bytes) => return (vec![Ok(SocketEvent::Binary(bytes))], Step::Read),
        Next::Failed(error) => vec![
            Ok(SocketEvent::Error(error)),
            Ok(SocketEvent::Close {
                code: 1006,
                reason: String::new(),
                clean: false,
            }),
        ],
        Next::Closed(code, reason) => {
            // the server closed it: answered with its own code and reason, failures ignored
            if !socket.closing.replace(true) {
                release_ws_slot(&mut socket.table.borrow_mut(), rid);
                let _ = connected
                    .start_close(Some(code), Some(reason.clone()))
                    .await;
            }
            vec![Ok(SocketEvent::Close {
                code,
                reason,
                clean: true,
            })]
        }
    };
    socket.release();
    (events, Step::Done)
}

// ---- the connection: deno's `handshake_websocket` and `ServerWebSocket` ----

trait Io: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Io for T {}

type Stream = Box<dyn Io>;

/// An open connection, as deno's `ServerWebSocket` keeps one.
struct Connected {
    buffered: Cell<usize>,
    error: RefCell<Option<String>>,
    closed: Cell<bool>,
    read: AsyncRefCell<FragmentCollectorRead<ReadHalf<Stream>>>,
    write: AsyncRefCell<WebSocketWrite<WriteHalf<Stream>>>,
}

impl Resource for Connected {
    fn name(&self) -> Cow<'_, str> {
        "guestWebSocket".into()
    }
}

enum Next {
    Text(String),
    Binary(Vec<u8>),
    Failed(String),
    Closed(u16, String),
}

impl Connected {
    fn new(ws: WebSocket<Stream>) -> Self {
        let (read, write) = ws.split(tokio::io::split);
        Self {
            buffered: Cell::new(0),
            error: RefCell::new(None),
            closed: Cell::new(false),
            read: AsyncRefCell::new(FragmentCollectorRead::new(read)),
            write: AsyncRefCell::new(write),
        }
    }

    /// Reserve a lock, but don't wait on it. This gets us our place in line.
    fn reserve_lock(self: &Rc<Self>) -> AsyncMutFuture<WebSocketWrite<WriteHalf<Stream>>> {
        RcRef::map(self, |r| &r.write).borrow_mut()
    }

    async fn write_frame(
        self: &Rc<Self>,
        lock: AsyncMutFuture<WebSocketWrite<WriteHalf<Stream>>>,
        frame: Frame<'_>,
    ) -> Result<(), AnyError> {
        let mut ws = lock.await;
        if ws.is_closed() {
            return Ok(());
        }
        ws.write_frame(frame)
            .await
            .map_err(|err| type_error(err.to_string()))?;
        Ok(())
    }

    // `op_ws_send_*` with the scene's buffer cap: the frame is written in the background, in
    // the order sent, and counts against the cap until it is.
    fn send(self: &Rc<Self>, frame: Frame<'static>, len: usize) -> Result<(), AnyError> {
        check_buffered(self.buffered.get(), len)?;
        self.buffered.set(self.buffered.get() + len);
        let lock = self.reserve_lock();
        let this = self.clone();
        deno_core::unsync::spawn(async move {
            match this.write_frame(lock, frame).await {
                Err(err) => *this.error.borrow_mut() = Some(err.to_string()),
                Ok(()) => this.buffered.set(this.buffered.get() - len),
            }
        });
        Ok(())
    }

    // `op_ws_close`: a close frame, with a code only when there is a reason, as there.
    fn start_close(
        self: &Rc<Self>,
        code: Option<u16>,
        reason: Option<String>,
    ) -> impl Future<Output = Result<(), AnyError>> {
        let frame = reason
            .map(|reason| Frame::close(code.unwrap_or(1005), reason.as_bytes()))
            .unwrap_or_else(|| Frame::close_raw(vec![].into()));
        self.closed.set(true);
        let lock = self.reserve_lock();
        let this = self.clone();
        async move { this.write_frame(lock, frame).await }
    }

    // `op_ws_next_event` and the buffer it leaves the message in.
    async fn next(self: &Rc<Self>) -> Next {
        if let Some(error) = self.error.take() {
            return Next::Failed(error);
        }
        let mut ws = RcRef::map(self, |r| &r.read).borrow_mut().await;
        let writer = RcRef::map(self, |r| &r.write);
        let mut sender = move |frame| {
            let writer = writer.clone();
            async move { writer.borrow_mut().await.write_frame(frame).await }
        };
        loop {
            let frame = match ws.read_frame(&mut sender).await {
                Ok(frame) => frame,
                // no message, and the socket closed while we waited
                Err(_) if self.closed.get() => return Next::Closed(1005, String::new()),
                Err(err) => return Next::Failed(err.to_string()),
            };
            return match frame.opcode {
                OpCode::Text => match String::from_utf8(frame.payload.to_vec()) {
                    Ok(text) => Next::Text(text),
                    Err(_) => Next::Failed("Invalid string data".to_owned()),
                },
                OpCode::Binary => Next::Binary(frame.payload.to_vec()),
                OpCode::Close if frame.payload.len() < 2 => Next::Closed(1005, String::new()),
                OpCode::Close => {
                    let code =
                        CloseCode::from(u16::from_be_bytes([frame.payload[0], frame.payload[1]]));
                    let reason = String::from_utf8(frame.payload[2..].to_vec()).unwrap_or_default();
                    Next::Closed(code.into(), reason)
                }
                OpCode::Pong | OpCode::Continuation | OpCode::Ping => continue,
            };
        }
    }
}

/// `handshake_websocket` for HTTP/1.1, with deno's error: the connection, and the protocol and
/// extensions the server chose.
async fn handshake(
    url: &str,
    protocols: &str,
    headers: Vec<(ByteString, ByteString)>,
    preview: bool,
) -> Result<(Rc<Connected>, String, String), AnyError> {
    connect(url, protocols, headers, preview)
        .await
        .map_err(|err| anyhow!("failed to connect to WebSocket: {err}"))
}

async fn connect(
    url: &str,
    protocols: &str,
    headers: Vec<(ByteString, ByteString)>,
    preview: bool,
) -> Result<(Rc<Connected>, String, String), AnyError> {
    let uri: Uri = url.parse()?;
    let path = uri
        .path_and_query()
        .ok_or_else(|| type_error("Missing path in url"))?;
    let authority = uri
        .authority()
        .ok_or_else(|| type_error("Missing host in url"))?
        .as_str();
    let host = authority
        .find('@')
        .map(|idx| authority.split_at(idx + 1).1)
        .unwrap_or(authority);
    let mut request = Request::builder()
        .method(Method::GET)
        .uri(path.as_str())
        .header("Host", host)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header(
            "Sec-WebSocket-Key",
            fastwebsockets_08::handshake::generate_key(),
        )
        .header("User-Agent", USER_AGENT)
        .header("Sec-WebSocket-Version", "13");
    if !protocols.is_empty() {
        request = request.header("Sec-WebSocket-Protocol", protocols);
    }
    for (key, value) in headers {
        let name = HeaderName::from_bytes(&key).map_err(|err| type_error(err.to_string()))?;
        let value = HeaderValue::from_bytes(&value).map_err(|err| type_error(err.to_string()))?;
        let disallowed = matches!(
            name,
            http::header::HOST
                | http::header::SEC_WEBSOCKET_ACCEPT
                | http::header::SEC_WEBSOCKET_EXTENSIONS
                | http::header::SEC_WEBSOCKET_KEY
                | http::header::SEC_WEBSOCKET_PROTOCOL
                | http::header::SEC_WEBSOCKET_VERSION
                | http::header::UPGRADE
                | http::header::CONNECTION
        );
        if !disallowed {
            request = request.header(name, value);
        }
    }
    let request = request.body(http_body_util::Empty::<Bytes>::new())?;

    let domain = uri
        .host()
        .ok_or_else(|| type_error("Missing host in url"))?
        .to_owned();
    let secure = uri.scheme_str() == Some("wss");
    let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
    // Resolved once, vetted, and dialled as vetted, as deno does: the checked answer is the
    // dialled answer.
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((domain.as_str(), port))
        .await?
        .collect();
    WebSocketPerms { preview }.check_resolved(&addrs, "WebSocket")?;
    let tcp = TcpStream::connect(addrs.as_slice()).await?;

    let (ws, response) = if secure {
        let config = create_client_config(None, vec![], None, TlsKeys::Null, SocketUse::Http1Only)?;
        let name = ServerName::try_from(domain.clone()).map_err(|_| invalid_hostname(&domain))?;
        let mut tls = TlsStream::new_client_side(
            tcp,
            ClientConnection::new(config.into(), name)?,
            NonZeroUsize::new(65536),
        );
        tls.handshake().await?;
        fastwebsockets_08::handshake::client(&LocalExecutor, request, tls).await?
    } else {
        fastwebsockets_08::handshake::client(&LocalExecutor, request, tcp).await?
    };

    let headers = response.headers();
    let protocol = headers
        .get("Sec-WebSocket-Protocol")
        .and_then(|header| header.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let extensions = headers
        .get_all("Sec-WebSocket-Extensions")
        .iter()
        .filter_map(|header| header.to_str().ok())
        .collect::<String>();
    let stream: Stream = Box::new(ws.into_inner());
    let ws = WebSocket::after_handshake(stream, Role::Client);
    Ok((Rc::new(Connected::new(ws)), protocol, extensions))
}

// hyper's connection task, on this thread
#[derive(Clone)]
struct LocalExecutor;

impl<Fut> hyper1::rt::Executor<Fut> for LocalExecutor
where
    Fut: Future + 'static,
    Fut::Output: 'static,
{
    fn execute(&self, fut: Fut) {
        deno_core::unsync::spawn(fut);
    }
}
