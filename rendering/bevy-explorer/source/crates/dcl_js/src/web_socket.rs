//! PROOF OF CONCEPT. A scene's own WebSocket connections, for a scene with no `WebSocket` of its
//! own (a wasm guest). As for HTTP (`http`), the two hosts have different network stacks, so
//! each puts its client into the scene's state, and `WebSocket/*` go through it.

use std::{
    cell::RefCell,
    collections::VecDeque,
    pin::Pin,
    rc::Rc,
    task::{Poll, Waker},
};

use futures_lite::Stream;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketEvent {
    Open {
        protocol: String,
        extensions: String,
    },
    Text(String),
    Binary(Vec<u8>),
    /// The socket failed after it opened. A `Close` follows.
    Error(String),
    /// The last event.
    Close {
        code: u16,
        reason: String,
        clean: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    Text(String),
    Binary(Vec<u8>),
}

/// What a scene does to a socket while it lives.
pub trait SocketControl {
    /// Fails when the socket is not open, or the host will not take the message.
    fn send(&self, data: Outgoing) -> Result<(), String>;
    /// Starts the closing handshake; the `Close` event follows.
    fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), String>;
}

/// A socket's events, from `Open` to `Close`. An error in their place is a socket that never
/// opened (refused, or no connection), and nothing follows it.
pub type SocketEvents = Pin<Box<dyn Stream<Item = Result<SocketEvent, String>>>>;

/// A socket as its host's client hands it over. Dropping both halves lets the socket go.
pub struct Connection {
    pub events: SocketEvents,
    pub control: Rc<dyn SocketControl>,
}

/// How a host opens a scene's socket: at once, with the connecting left to its events.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub struct WebSocketClient(Rc<dyn Fn(String, Vec<String>) -> Connection>);

impl WebSocketClient {
    pub fn new(open: impl Fn(String, Vec<String>) -> Connection + 'static) -> Self {
        Self(Rc::new(open))
    }

    pub fn open(&self, url: String, protocols: Vec<String>) -> Connection {
        (self.0)(url, protocols)
    }
}

/// A socket that never opened, and why.
pub fn refused(error: String) -> Connection {
    let events = EventQueue::default();
    events.push(Err(error));
    Connection {
        events: events.stream(),
        control: Rc::new(NotOpen),
    }
}

struct NotOpen;

impl SocketControl for NotOpen {
    fn send(&self, _: Outgoing) -> Result<(), String> {
        Err("the socket is not open".to_owned())
    }
    fn close(&self, _: Option<u16>, _: Option<String>) -> Result<(), String> {
        Err("the socket is not open".to_owned())
    }
}

/// A socket's events as callbacks deliver them (the browser's handlers, a test's fake), for
/// reading as `SocketEvents`. Whatever is pushed after a `Close` or an error is dropped.
#[derive(Clone, Default)]
pub struct EventQueue(Rc<RefCell<Queue>>);

#[derive(Default)]
struct Queue {
    events: VecDeque<Result<SocketEvent, String>>,
    ended: bool,
    waker: Option<Waker>,
}

impl EventQueue {
    pub fn push(&self, event: Result<SocketEvent, String>) {
        let mut queue = self.0.borrow_mut();
        if queue.ended {
            return;
        }
        queue.ended = matches!(event, Err(_) | Ok(SocketEvent::Close { .. }));
        queue.events.push_back(event);
        if let Some(waker) = queue.waker.take() {
            waker.wake();
        }
    }

    pub fn stream(&self) -> SocketEvents {
        let queue = self.0.clone();
        Box::pin(futures_lite::stream::poll_fn(move |context| {
            let mut queue = queue.borrow_mut();
            match queue.events.pop_front() {
                Some(event) => Poll::Ready(Some(event)),
                None if queue.ended => Poll::Ready(None),
                None => {
                    queue.waker = Some(context.waker().clone());
                    Poll::Pending
                }
            }
        }))
    }
}
