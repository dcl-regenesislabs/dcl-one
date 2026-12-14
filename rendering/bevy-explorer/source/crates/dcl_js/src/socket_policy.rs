//! A scene's allowance of WebSocket connections, whichever engine runs the scene and on either
//! platform: the rules for a socket's URL and protocols, the Websocket permission, the sockets
//! a scene may hold at once, and the caps on what one may buffer and receive. What carries a
//! permitted socket's frames is the host's (`web_socket::WebSocketClient`), which holds to
//! whatever its platform alone can check: natively the addresses dialled and the handshake.

use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::anyhow;
use common::rpc::{RpcCall, RpcResultSender};
use dcl_types::{RpcCalls, SceneResourceCounters};
use futures_lite::{stream, StreamExt};

use crate::{
    request_policy::allow_private_network,
    web_socket::{refused, Connection, Outgoing, SocketControl, SocketEvents, WebSocketClient},
    State,
};

pub const MAX_OPEN_SOCKETS: usize = 32;
pub const MAX_WS_BUFFERED_BYTES: usize = 8 * 1024 * 1024;
/// Charged per queued message on top of its payload, so empty sends also fill the cap.
pub const MESSAGE_OVERHEAD: usize = 64;
/// Inbound messages of this size or more, per frame or reassembled from fragments, close the
/// socket: natively before the payload is buffered, and in a browser once it has arrived.
pub const MAX_INBOUND_MESSAGE_BYTES: usize = 1024 * 1024;
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_URL_BYTES: usize = 8 * 1024;
pub const MAX_PROTOCOLS_BYTES: usize = 4 * 1024;

pub const CLOSE_ABNORMAL: u16 = 1006;

/// One of a scene's [`MAX_OPEN_SOCKETS`]. Shared by the resource and the task that owns the
/// stream, and released by whichever lets go first: closing the resource frees it at once,
/// while an aborted task drops its stream only when the runtime next polls it.
pub struct SlotGuard {
    slots: Arc<AtomicUsize>,
    released: AtomicBool,
}

impl SlotGuard {
    pub fn release(&self) {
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
pub fn take_slot(slots: &Arc<AtomicUsize>) -> Result<Arc<SlotGuard>, anyhow::Error> {
    if !add_within(slots, 1, MAX_OPEN_SOCKETS) {
        anyhow::bail!("WebSocket refused: the scene already holds {MAX_OPEN_SOCKETS} sockets");
    }
    Ok(Arc::new(SlotGuard {
        slots: slots.clone(),
        released: AtomicBool::new(false),
    }))
}

/// Adds `add` unless the total would pass `max`.
pub fn add_within(counter: &AtomicUsize, add: usize, max: usize) -> bool {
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

pub struct WsTarget {
    pub uri: http::Uri,
    /// `scheme://host:port`, what the permission prompt shows.
    pub origin: String,
    /// The URL host as the resolver takes it, with IPv6 literals bracketed.
    pub resolve_host: String,
    /// The host for TLS server-name checks, without brackets; `None` for `ws`.
    pub tls_host: Option<String>,
    pub port: u16,
    pub protocols: Vec<String>,
}

pub fn parse_target(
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
    let origin = common::util::prompt_origin(&parsed)
        .ok_or_else(|| anyhow!("WebSocket URL has no origin"))?;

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

/// Outbound messages queued but not yet written.
#[derive(Default)]
pub struct Backlog {
    /// Payload bytes, as `bufferedAmount` reports them.
    pub bytes: AtomicUsize,
    /// Payload bytes plus [`MESSAGE_OVERHEAD`] per message, held under the cap.
    pub charged: AtomicUsize,
}

impl Backlog {
    pub fn release(&self, len: usize) {
        self.bytes.fetch_sub(len, Ordering::SeqCst);
        self.charged
            .fetch_sub(len + MESSAGE_OVERHEAD, Ordering::SeqCst);
    }
}

/// The scene's side of a socket, for a scene in a guest: what its URL and protocols are refused
/// for, then the Websocket permission, then `network`. The scene's state is held weakly: the
/// client lives in it.
pub fn client<S: State + 'static>(
    state: &Rc<RefCell<S>>,
    network: WebSocketClient,
) -> WebSocketClient {
    let scene = Rc::downgrade(state);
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
        let events = stream::once_future(async move {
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
pub struct SocketSlots(pub Arc<AtomicUsize>);

/// The scene's sockets held, for its statistics.
pub fn open_sockets(state: &impl State) -> u64 {
    state
        .try_borrow::<SocketSlots>()
        .map_or(0, |slots| slots.0.load(Ordering::SeqCst) as u64)
}

/// Counts in the scene's statistics, while there is a scene.
pub fn count<S: State>(scene: &Weak<RefCell<S>>, f: impl FnOnce(&mut SceneResourceCounters)) {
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
