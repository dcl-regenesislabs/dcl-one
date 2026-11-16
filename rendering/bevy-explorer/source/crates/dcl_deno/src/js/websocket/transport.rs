//! A scene's WebSocket connection, whichever engine runs the scene: the rules for its URL and
//! the addresses it dials, the opening handshake, the task that moves its frames, and the caps
//! on what a scene may hold. Nothing here knows how the scene is told of any of it.

use std::{
    net::SocketAddr,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, OnceLock,
    },
    time::Duration,
};

use anyhow::anyhow;
use futures_util::{
    future::LocalBoxFuture,
    stream::{SplitSink, SplitStream},
    SinkExt, StreamExt,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, Notify},
};
use tokio_tungstenite::{
    tungstenite::{
        self,
        handshake::{
            client::{generate_key, Response},
            derive_accept_key,
            machine::TryParse,
        },
        protocol::{frame::coding::CloseCode, CloseFrame, Role, WebSocketConfig},
        Message,
    },
    MaybeTlsStream, WebSocketStream,
};

pub(crate) const MAX_OPEN_SOCKETS: usize = 32;
pub(crate) const MAX_WS_BUFFERED_BYTES: usize = 8 * 1024 * 1024;
/// Charged per queued message on top of its payload, so empty sends also fill the cap.
pub(crate) const MESSAGE_OVERHEAD: usize = 64;
/// Inbound messages of this size or more, per frame or reassembled from fragments, close the
/// socket before the payload is buffered.
pub(crate) const MAX_INBOUND_MESSAGE_BYTES: usize = 1024 * 1024;
/// Received events waiting for the scene to read them. The reader stops reading the socket
/// while this is full, so a socket holds at most this many decoded messages plus the one
/// waiting to be queued.
pub(crate) const INBOUND_QUEUE: usize = 1;
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// Response heads larger than this fail the handshake.
pub(crate) const MAX_RESPONSE_HEAD_BYTES: usize = 64 * 1024;
/// How long a socket waits for the peer's close frame, from when its own close frame is
/// written or the peer's arrives, before it is dropped.
pub(crate) const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `close()` waits for queued sends and the close frame to be written before the
/// socket is dropped, so a peer that stops reading still frees the slot.
pub(crate) const CLOSE_DRAIN_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const MAX_URL_BYTES: usize = 8 * 1024;
pub(crate) const MAX_PROTOCOLS_BYTES: usize = 4 * 1024;

pub(crate) const CLOSE_NO_STATUS: u16 = 1005;
pub(crate) const CLOSE_ABNORMAL: u16 = 1006;

/// Looks up the addresses a socket may dial. Every answer is vetted again with
/// [`common::util::validate_public_addrs`] before anything is dialled.
pub(crate) trait WsResolver {
    fn resolve(
        &self,
        host: &str,
        port: u16,
        allow_private: bool,
    ) -> LocalBoxFuture<'static, Result<Vec<SocketAddr>, anyhow::Error>>;
}

struct PublicResolver;

impl WsResolver for PublicResolver {
    fn resolve(
        &self,
        host: &str,
        port: u16,
        allow_private: bool,
    ) -> LocalBoxFuture<'static, Result<Vec<SocketAddr>, anyhow::Error>> {
        let host = host.to_owned();
        Box::pin(
            async move { common::util::resolve_public_addrs(&host, port, allow_private).await },
        )
    }
}

/// The network seams of a scene's sockets, replaceable per runtime.
#[derive(Clone)]
pub(crate) struct WsNet {
    pub resolver: Rc<dyn WsResolver>,
    pub handshake_timeout: Duration,
    pub close_timeout: Duration,
    pub close_drain_timeout: Duration,
}

impl Default for WsNet {
    fn default() -> Self {
        Self {
            resolver: Rc::new(PublicResolver),
            handshake_timeout: HANDSHAKE_TIMEOUT,
            close_timeout: CLOSE_TIMEOUT,
            close_drain_timeout: CLOSE_DRAIN_TIMEOUT,
        }
    }
}

/// One of a scene's [`MAX_OPEN_SOCKETS`]. Shared by the resource and the task that owns the
/// stream, and released by whichever lets go first: closing the resource frees it at once,
/// while an aborted task drops its stream only when the runtime next polls it.
pub(crate) struct SlotGuard {
    slots: Arc<AtomicUsize>,
    released: AtomicBool,
}

impl SlotGuard {
    pub(crate) fn release(&self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            self.slots.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// One more of the sockets counted in `slots`, unless the scene holds [`MAX_OPEN_SOCKETS`].
pub(crate) fn take_slot(slots: &Arc<AtomicUsize>) -> Result<Arc<SlotGuard>, anyhow::Error> {
    if !add_within(slots, 1, MAX_OPEN_SOCKETS) {
        anyhow::bail!("WebSocket refused: the scene already holds {MAX_OPEN_SOCKETS} sockets");
    }
    Ok(Arc::new(SlotGuard {
        slots: slots.clone(),
        released: AtomicBool::new(false),
    }))
}

/// Adds `add` unless the total would pass `max`.
pub(crate) fn add_within(counter: &AtomicUsize, add: usize, max: usize) -> bool {
    let mut current = counter.load(Ordering::SeqCst);
    loop {
        let Some(next) = current.checked_add(add).filter(|next| *next <= max) else {
            return false;
        };
        match counter.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(actual) => current = actual,
        }
    }
}

pub(crate) struct WsTarget {
    pub(crate) uri: http::Uri,
    /// `scheme://host:port`, what the permission prompt shows.
    pub(crate) origin: String,
    /// The URL host as the resolver takes it, with IPv6 literals bracketed.
    pub(crate) resolve_host: String,
    /// The host for TLS server-name checks, without brackets; `None` for `ws`.
    pub(crate) tls_host: Option<String>,
    pub(crate) port: u16,
    pub(crate) protocols: Vec<String>,
}

pub(crate) fn parse_target(
    url: &str,
    protocols: &str,
    allow_private: bool,
) -> Result<WsTarget, anyhow::Error> {
    if url.len() > MAX_URL_BYTES {
        anyhow::bail!("WebSocket URL is longer than {MAX_URL_BYTES} bytes");
    }
    let mut parsed = url::Url::parse(url)?;
    let secure = match parsed.scheme() {
        "wss" => true,
        "ws" => false,
        _ => anyhow::bail!("WebSocket URL must use ws:// or wss://"),
    };
    if !secure && !allow_private {
        anyhow::bail!("WebSocket URL scheme must be `wss`");
    }
    if parsed.fragment().is_some() {
        anyhow::bail!("WebSocket URL must not have a fragment");
    }
    let host = parsed
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| anyhow!("WebSocket URL has no host"))?
        .to_owned();
    let port = parsed
        .port_or_known_default()
        .filter(|port| *port != 0)
        .ok_or_else(|| anyhow!("WebSocket URL has no usable port"))?;
    // credentials in the URL are never sent
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    let uri: http::Uri = parsed.as_str().parse()?;
    let origin = format!("{}://{host}:{port}", parsed.scheme());

    if protocols.len() > MAX_PROTOCOLS_BYTES {
        anyhow::bail!("WebSocket protocols are longer than {MAX_PROTOCOLS_BYTES} bytes");
    }
    let protocols: Vec<String> = if protocols.is_empty() {
        Vec::new()
    } else {
        protocols.split(", ").map(str::to_owned).collect()
    };
    for (i, protocol) in protocols.iter().enumerate() {
        if protocol.is_empty() || !protocol.bytes().all(is_token_byte) {
            anyhow::bail!("invalid WebSocket protocol `{protocol}`");
        }
        if protocols[..i]
            .iter()
            .any(|other| other.eq_ignore_ascii_case(protocol))
        {
            anyhow::bail!("WebSocket protocol `{protocol}` is repeated");
        }
    }

    let tls_host = secure.then(|| common::util::strip_ipv6_brackets(&host).to_owned());
    Ok(WsTarget {
        uri,
        origin,
        resolve_host: host,
        tls_host,
        port,
        protocols,
    })
}

// RFC 9110 tchar
fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

pub(crate) enum ConnectError {
    /// Policy: the user, the address policy or the scene's limits.
    Refused(anyhow::Error),
    /// The network: resolution, connect, TLS, the handshake, or the timeout.
    Failed(anyhow::Error),
}

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(crate) struct Connected {
    pub(crate) socket: Socket,
    pub(crate) protocol: String,
}

pub(crate) enum Outbound {
    Message(Message, usize),
    Close(Option<CloseFrame>),
}

pub(crate) enum Inbound {
    Text(String),
    Binary(Vec<u8>),
    Close(u16, String),
    Error(String),
}

/// Outbound messages queued but not yet written.
#[derive(Default)]
pub(crate) struct Backlog {
    /// Payload bytes, as `bufferedAmount` reports them.
    pub(crate) bytes: AtomicUsize,
    /// Payload bytes plus [`MESSAGE_OVERHEAD`] per message, held under the cap.
    pub(crate) charged: AtomicUsize,
}

impl Backlog {
    pub(crate) fn release(&self, len: usize) {
        self.bytes.fetch_sub(len, Ordering::SeqCst);
        self.charged
            .fetch_sub(len + MESSAGE_OVERHEAD, Ordering::SeqCst);
    }
}

/// The connection to `target`, made within the handshake's deadline.
pub(crate) async fn connect(
    target: WsTarget,
    net: &WsNet,
    allow_private: bool,
) -> Result<Connected, ConnectError> {
    if tokio::runtime::Handle::try_current().is_err() {
        return Err(ConnectError::Failed(anyhow!("no network runtime")));
    }
    tokio::time::timeout(net.handshake_timeout, dial(target, net, allow_private))
        .await
        .unwrap_or_else(|_| {
            Err(ConnectError::Failed(anyhow!(
                "WebSocket handshake timed out"
            )))
        })
}

async fn dial(
    target: WsTarget,
    net: &WsNet,
    allow_private: bool,
) -> Result<Connected, ConnectError> {
    // one resolution per socket; exactly these addresses are dialled
    let addrs = net
        .resolver
        .resolve(&target.resolve_host, target.port, allow_private)
        .await
        .map_err(|e| {
            if e.is::<common::util::NonPublicAddress>() {
                ConnectError::Refused(e)
            } else {
                ConnectError::Failed(e)
            }
        })?;
    common::util::validate_public_addrs(&addrs, allow_private).map_err(ConnectError::Refused)?;
    if addrs.is_empty() {
        return Err(ConnectError::Failed(anyhow!(
            "WebSocket host did not resolve"
        )));
    }
    let failed = |e: anyhow::Error| ConnectError::Failed(e);
    let tcp = TcpStream::connect(&addrs[..])
        .await
        .map_err(|e| failed(e.into()))?;
    let stream = match &target.tls_host {
        Some(host) => {
            let tls = tls_connector()
                .map_err(failed)?
                .connect(host, tcp)
                .await
                .map_err(|e| failed(e.into()))?;
            MaybeTlsStream::NativeTls(tls)
        }
        None => MaybeTlsStream::Plain(tcp),
    };

    upgrade(stream, &target).await.map_err(failed)
}

/// The client side of the opening handshake (RFC 6455 section 4). A server that selects none
/// of the requested subprotocols is accepted, and the scene sees an empty `protocol`.
async fn upgrade(
    mut stream: MaybeTlsStream<TcpStream>,
    target: &WsTarget,
) -> Result<Connected, anyhow::Error> {
    let key = generate_key();
    let path = target.uri.path_and_query().map_or("/", |p| p.as_str());
    let host = target
        .uri
        .authority()
        .ok_or_else(|| anyhow!("WebSocket URL has no host"))?;
    // the path is URL-serialized and the protocols are checked tokens, so neither holds CR or LF
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\nUser-Agent: {}\r\n",
        common::util::USER_AGENT
    );
    if !target.protocols.is_empty() {
        request.push_str(&format!(
            "Sec-WebSocket-Protocol: {}\r\n",
            target.protocols.join(", ")
        ));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;

    let mut buf = Vec::new();
    let mut scanned = 0usize;
    let (head_len, response) = loop {
        // parse only once the head can be complete, so a trickling server costs one scan;
        // httparse also ends a head at a bare LF, so `\n\n` and `\n\r\n` both qualify
        let fresh = &buf[scanned.saturating_sub(2)..];
        if fresh.windows(2).any(|w| w == b"\n\n") || fresh.windows(3).any(|w| w == b"\n\r\n") {
            if let Some(parsed) = Response::try_parse(&buf)? {
                break parsed;
            }
        }
        scanned = buf.len();
        if buf.len() > MAX_RESPONSE_HEAD_BYTES {
            anyhow::bail!("WebSocket handshake response is too large");
        }
        let mut chunk = [0u8; 4096];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            anyhow::bail!("WebSocket server closed the connection during the handshake");
        }
        buf.extend_from_slice(&chunk[..read]);
    };
    let protocol = verify_response(&response, &key, &target.protocols)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_INBOUND_MESSAGE_BYTES - 1))
        .max_frame_size(Some(MAX_INBOUND_MESSAGE_BYTES - 1));
    let tail = buf.split_off(head_len);
    let socket =
        WebSocketStream::from_partially_read(stream, tail, Role::Client, Some(config)).await;
    Ok(Connected { socket, protocol })
}

/// Checks the server's handshake response and returns the subprotocol it selected, or "".
fn verify_response(
    response: &Response,
    key: &str,
    requested: &[String],
) -> Result<String, anyhow::Error> {
    if response.status() != http::StatusCode::SWITCHING_PROTOCOLS {
        anyhow::bail!("WebSocket handshake failed: HTTP {}", response.status());
    }
    let headers = response.headers();
    let single = |name: &str| -> Result<Option<&str>, anyhow::Error> {
        let mut values = headers.get_all(name).iter();
        let value = values.next();
        if values.next().is_some() {
            anyhow::bail!("WebSocket handshake response repeats {name}");
        }
        value
            .map(|v| {
                v.to_str()
                    .map_err(|_| anyhow!("WebSocket handshake response has an invalid {name}"))
            })
            .transpose()
    };
    if !single("upgrade")?.is_some_and(|v| v.eq_ignore_ascii_case("websocket")) {
        anyhow::bail!("WebSocket handshake response does not upgrade to websocket");
    }
    let connection = headers
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
    if !connection {
        anyhow::bail!("WebSocket handshake response does not upgrade the connection");
    }
    if single("sec-websocket-accept")? != Some(derive_accept_key(key.as_bytes()).as_str()) {
        anyhow::bail!("WebSocket handshake response has the wrong accept key");
    }
    // no extensions are offered, so any in the response was not requested
    if headers.contains_key("sec-websocket-extensions") {
        anyhow::bail!("WebSocket server selected an extension that was not requested");
    }
    match single("sec-websocket-protocol")? {
        None => Ok(String::new()),
        Some(protocol) if requested.iter().any(|r| r == protocol) => Ok(protocol.to_owned()),
        Some(_) => anyhow::bail!("WebSocket server selected a subprotocol that was not requested"),
    }
}

/// One connector for every socket, so the system roots are loaded once.
fn tls_connector() -> Result<tokio_native_tls::TlsConnector, anyhow::Error> {
    static CONNECTOR: OnceLock<Result<native_tls::TlsConnector, String>> = OnceLock::new();
    CONNECTOR
        .get_or_init(|| {
            native_tls::TlsConnector::builder()
                .min_protocol_version(Some(native_tls::Protocol::Tlsv12))
                .build()
                .map_err(|e| e.to_string())
        })
        .clone()
        .map(Into::into)
        .map_err(|e| anyhow!("TLS is unavailable: {e}"))
}

/// Moves frames between the socket and the resource until the connection ends, the resource
/// goes away, a close handshake outlives `close_timeout`, or `close()` outlives
/// `close_drain_timeout`. Dropping it drops the socket.
pub(crate) async fn pump(
    socket: Socket,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    inbound: mpsc::Sender<Inbound>,
    backlog: Arc<Backlog>,
    draining: Arc<Notify>,
    (close_timeout, close_drain_timeout): (Duration, Duration),
    _slot: Arc<SlotGuard>,
) {
    let (sink, stream) = socket.split();
    let closing = Notify::new();
    let linger = async {
        closing.notified().await;
        tokio::time::sleep(close_timeout).await;
    };
    let drain = async {
        draining.notified().await;
        tokio::time::sleep(close_drain_timeout).await;
    };
    tokio::select! {
        _ = read(stream, inbound.clone(), &closing) => {}
        _ = write(sink, outbound, inbound, backlog, &closing) => {}
        _ = linger => {}
        _ = drain => {}
    }
}

async fn read(mut stream: SplitStream<Socket>, inbound: mpsc::Sender<Inbound>, closing: &Notify) {
    while let Some(message) = stream.next().await {
        let event = match message {
            Ok(Message::Text(text)) => Inbound::Text(text.as_str().to_owned()),
            Ok(Message::Binary(data)) => Inbound::Binary(data.to_vec()),
            Ok(Message::Close(frame)) => {
                let event = match frame {
                    None => Inbound::Close(CLOSE_NO_STATUS, String::new()),
                    Some(frame) if valid_close(&frame) => {
                        Inbound::Close(frame.code.into(), frame.reason.as_str().to_owned())
                    }
                    Some(_) => Inbound::Error("WebSocket peer sent an invalid close code".into()),
                };
                if inbound.send(event).await.is_err() {
                    return;
                }
                // the close timer starts once the scene can see the peer's close
                closing.notify_one();
                continue;
            }
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => continue,
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => break,
            Err(e) => {
                let _ = inbound.send(Inbound::Error(e.to_string())).await;
                return;
            }
        };
        if inbound.send(event).await.is_err() {
            return;
        }
    }
}

async fn write(
    mut sink: SplitSink<Socket, Message>,
    mut outbound: mpsc::UnboundedReceiver<Outbound>,
    inbound: mpsc::Sender<Inbound>,
    backlog: Arc<Backlog>,
    closing: &Notify,
) {
    // after an I/O error the reader, which meets the same failure, reports how the
    // connection ended; later sends are discarded
    let mut broken = false;
    while let Some(next) = outbound.recv().await {
        let result = match next {
            Outbound::Message(_, len) if broken => {
                backlog.release(len);
                continue;
            }
            Outbound::Close(_) if broken => continue,
            Outbound::Message(message, len) => {
                let result = sink.send(message).await;
                backlog.release(len);
                result
            }
            Outbound::Close(frame) => {
                let result = sink.send(Message::Close(frame)).await;
                closing.notify_one();
                result
            }
        };
        match result {
            Ok(()) => {}
            // the reader reports the end of the connection
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {}
            Err(tungstenite::Error::Io(_)) => {
                broken = true;
                // bounds the wait for the reader
                closing.notify_one();
            }
            Err(e) => {
                let _ = inbound.send(Inbound::Error(e.to_string())).await;
                return;
            }
        }
    }
}

/// Whether a received close frame carries a code that may appear on the wire. While open,
/// tungstenite replaces a disallowed code with 1002 "Protocol violation"; a reply to our own
/// close arrives as sent.
fn valid_close(frame: &CloseFrame) -> bool {
    frame.code.is_allowed()
        && !(frame.code == CloseCode::Protocol && frame.reason.as_str() == "Protocol violation")
}

/// Queues a message of `len` payload bytes; `message` is built only once the send is accepted.
/// Answers whether it was queued: after the connection has ended the data is discarded.
pub(crate) fn queue(
    outbound: &mpsc::UnboundedSender<Outbound>,
    backlog: &Backlog,
    len: usize,
    message: impl FnOnce() -> Message,
) -> Result<bool, anyhow::Error> {
    // Refuse a send that would push still-pending outbound bytes past the cap, so a scene
    // writing faster than the peer drains cannot grow the sidecar heap without bound.
    if !add_within(
        &backlog.charged,
        len.saturating_add(MESSAGE_OVERHEAD),
        MAX_WS_BUFFERED_BYTES,
    ) {
        anyhow::bail!(
            "WebSocket send refused: outbound buffer exceeds {MAX_WS_BUFFERED_BYTES} bytes"
        );
    }
    backlog.bytes.fetch_add(len, Ordering::SeqCst);
    if outbound.send(Outbound::Message(message(), len)).is_err() {
        // the connection ended and its close event is queued; the data is discarded
        backlog.release(len);
        return Ok(false);
    }
    Ok(true)
}

/// The frame that starts a close: none when the scene gave neither a code nor a reason.
pub(crate) fn close_frame(code: Option<u16>, reason: String) -> Option<CloseFrame> {
    match (code, reason.is_empty()) {
        (None, true) => None,
        (code, _) => Some(CloseFrame {
            code: CloseCode::from(code.unwrap_or(1000)),
            reason: reason.into(),
        }),
    }
}
