use std::{collections::HashMap, rc::Weak};

use futures_lite::StreamExt;

use super::prelude::*;
use crate::host_proto as proto;
use crate::web_socket::{Connection, Outgoing, SocketControl, SocketEvent, WebSocketClient};
use crate::host_proto::web_socket_event::{Close, Event, Open};

pub const METHODS: &[&str] = &["Open", "Send", "Close"];
pub const SYNC: &[&str] = &["Send", "Close"];
pub const STREAMS: &[&str] = &["Open"];

/// The scene's open sockets, by the handle of the call that opened each.
#[derive(Default)]
struct Sockets(HashMap<i32, Rc<dyn SocketControl>>);

fn socket(state: &Rc<RefCell<impl State>>, handle: i32) -> Result<Rc<dyn SocketControl>, String> {
    state
        .borrow()
        .try_borrow::<Sockets>()
        .and_then(|sockets| sockets.0.get(&handle).cloned())
        .ok_or_else(|| format!("no open socket {handle}"))
}

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "Send" => {
            let request = decode::<proto::WebSocketSendRequest>(request)?;
            let data = match request.data {
                Some(proto::web_socket_send_request::Data::Text(text)) => Outgoing::Text(text),
                Some(proto::web_socket_send_request::Data::Binary(bytes)) => {
                    Outgoing::Binary(bytes)
                }
                None => return Err("nothing to send".to_owned()),
            };
            socket(&state, request.socket)?.send(data)?;
            Ok(proto::WebSocketSendResponse {}.encode_to_vec())
        }
        "Close" => {
            let request = decode::<proto::WebSocketCloseRequest>(request)?;
            // what a JavaScript scene's `close` accepts
            let code = match request.code {
                None => None,
                Some(code @ (1000 | 3000..=4999)) => Some(code as u16),
                Some(_) => {
                    return Err(
                        "The close code must be either 1000 or in the range of 3000 to 4999."
                            .to_owned(),
                    )
                }
            };
            if request
                .reason
                .as_ref()
                .is_some_and(|reason| reason.len() > 123)
            {
                return Err("The close reason may not be longer than 123 bytes.".to_owned());
            }
            socket(&state, request.socket)?.close(code, request.reason)?;
            Ok(proto::WebSocketCloseResponse {}.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

/// `Open`: the socket's events through the host's client, and the socket known by `handle`
/// until they end or the guest cancels them.
pub fn stream<S: State + 'static>(
    state: Rc<RefCell<S>>,
    handle: i32,
    _method: &str,
    request: &[u8],
) -> Items {
    let request = match decode::<proto::WebSocketOpenRequest>(request) {
        Ok(request) => request,
        Err(error) => return failed(error),
    };
    let client = state.borrow().try_borrow::<WebSocketClient>().cloned();
    let Some(client) = client else {
        return failed("this host gives scenes no WebSocket client");
    };
    let Connection { events, control } = client.open(request.url, request.protocols);
    {
        let mut state = state.borrow_mut();
        if !state.has::<Sockets>() {
            state.put(Sockets::default());
        }
        state.borrow_mut::<Sockets>().0.insert(handle, control);
    }
    // held weakly: a host keeps a stream until it ends, and must not keep the scene with it
    let known = Known {
        state: Rc::downgrade(&state),
        handle,
    };
    Box::pin(events.map(move |event| {
        let _ = &known;
        event.map(|event| encode(event).encode_to_vec())
    }))
}

// Forgets the socket as its events stop, at their end or at a cancel.
struct Known<S: State> {
    state: Weak<RefCell<S>>,
    handle: i32,
}

impl<S: State> Drop for Known<S> {
    fn drop(&mut self) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let removed = match state.try_borrow_mut() {
            Ok(mut state) => state
                .try_borrow_mut::<Sockets>()
                .and_then(|sockets| sockets.0.remove(&self.handle)),
            Err(_) => None,
        };
        // dropped outside the borrow: letting a socket go may reach the scene's state
        drop(removed);
    }
}

fn encode(event: SocketEvent) -> proto::WebSocketEvent {
    let event = match event {
        SocketEvent::Open {
            protocol,
            extensions,
        } => Event::Open(Open {
            protocol,
            extensions,
        }),
        SocketEvent::Text(text) => Event::Text(text),
        SocketEvent::Binary(bytes) => Event::Binary(bytes),
        SocketEvent::Error(error) => Event::Error(error),
        SocketEvent::Close {
            code,
            reason,
            clean,
        } => Event::Close(Close {
            code: code.into(),
            reason,
            clean,
        }),
    };
    proto::WebSocketEvent { event: Some(event) }
}
