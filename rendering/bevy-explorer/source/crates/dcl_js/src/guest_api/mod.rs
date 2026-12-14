//! The methods a wasm guest reaches through `dcl.call` / `dcl.call_sync`: a
//! name resolves to an id, and a call is that id plus a protobuf request, answered with a
//! protobuf response. Both scene hosts (the sidecar and the web scene runtime) dispatch here, so
//! a method is implemented once, over the same ops the `~system/*` modules use.
//!
//! A name is `<service>/<rpc>` as `library/protocol/proto/decentraland/kernel/apis` spells
//! them, with the service's `Service` suffix dropped: `Runtime/ReadFile`. The messages are the
//! ones generated from those files. One file here per service; what a `~system` module does in
//! JavaScript around its ops (defaults, fan-out, reshaping) is done in that file, so every guest
//! gets it.
//!
//! Five services are the host's own, for what a guest's runtime asks on a scene's behalf and no
//! scene calls: `Http`, `WebSocket`, `Intl`, `LocalStorage` and `Host`. The first four's
//! messages are the files in this crate's `proto/` (`crate::host_proto`), which are not part of
//! the protocol; `Host` has none. The system scene's `BevyExplorerApi` has no messages: its ops
//! go by name, as JSON.
//!
//! A method whose handle receives a stream is listed in its
//! service's `STREAMS` and answered by its `stream`: items as they come, then the stream's end.

use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use futures_lite::Stream;
use prost::Message;

use crate::State;

/// What a service file works with: the generated messages, and the two ends of a method.
mod prelude {
    pub use super::{decode, failed, text, Items, Reply};
    pub use crate::State;
    pub use dcl_component::proto_components::kernel::apis as proto;
    pub use prost::Message;
    pub use std::{cell::RefCell, rc::Rc};
}

pub type Reply = Result<Vec<u8>, String>;

/// A stream's items, each a message. An error ends it in place of its end.
pub type Items = Pin<Box<dyn Stream<Item = Reply>>>;

/// A stream that fails before its first item.
pub fn failed(error: impl ToString) -> Items {
    Box::pin(futures_lite::stream::once(Err(error.to_string())))
}

pub fn decode<T: Message + Default>(request: &[u8]) -> Result<T, String> {
    T::decode(request).map_err(text)
}

pub fn text(error: impl ToString) -> String {
    error.to_string()
}

/// A service's methods, which of them can be asked for an answer before the call returns, and
/// which answer as a stream. A method is written once, as a future; it belongs in `sync` only if
/// that future never waits.
struct Service {
    name: &'static str,
    methods: &'static [&'static str],
    sync: &'static [&'static str],
    streams: &'static [&'static str],
}

// A method's id is its service's place here and its own place in the service's `METHODS`, so
// both orders are part of what a running guest holds: add at the end. A service with methods
// that stream is marked `with stream`, and has `STREAMS` and a `stream` function.
macro_rules! services {
    ($($name:literal => $module:ident $(with $stream:ident)?,)*) => {
        $(mod $module;)*

        const SERVICES: &[Service] = &[
            $(Service {
                name: $name,
                methods: $module::METHODS,
                sync: $module::SYNC,
                streams: services!(@streams $module $($stream)?),
            },)*
        ];

        /// A call whose result arrives later, as an event.
        pub async fn call(state: Rc<RefCell<impl State>>, id: i32, request: Vec<u8>) -> Reply {
            let (service, method) = method(id)?;
            if service.streams.contains(&method) {
                return Err(format!("{}/{method} answers as a stream", service.name));
            }
            let request = request.as_slice();
            match service.name {
                $($name => $module::call(state, method, request).await,)*
                _ => unreachable!("a service in the table and not here"),
            }
        }

        /// A call whose items arrive as events on `handle`, which later calls may name.
        pub fn stream<S: State + 'static>(
            state: Rc<RefCell<S>>,
            handle: i32,
            id: i32,
            request: Vec<u8>,
        ) -> Items {
            let (service, method) = match method(id) {
                Ok(found) if found.0.streams.contains(&found.1) => found,
                Ok((service, method)) => {
                    return failed(format!("{}/{method} does not answer as a stream", service.name))
                }
                Err(error) => return failed(error),
            };
            let request = request.as_slice();
            match service.name {
                $($($name => $module::$stream(state, handle, method, request),)?)*
                _ => unreachable!("a service with streams and not here"),
            }
        }
    };
    (@streams $module:ident) => { &[] };
    (@streams $module:ident $stream:ident) => { $module::STREAMS };
}

services! {
    "EngineApi" => engine_api,
    "Runtime" => runtime,
    "CommunicationsController" => communications_controller,
    "CommsApi" => comms_api,
    "EnvironmentApi" => environment_api,
    "EthereumController" => ethereum_controller,
    "Players" => players,
    "PortableExperiences" => portable_experiences,
    "RestrictedActions" => restricted_actions,
    "Scene" => scene,
    "SignedFetch" => signed_fetch,
    "Testing" => testing,
    "UserActionModule" => user_action_module,
    "UserIdentity" => user_identity,
    "AdaptationLayerHelper" => adaptation_layer_helper,
    "Http" => http,
    "WebSocket" => web_socket with stream,
    "Intl" => intl,
    "BevyExplorerApi" => bevy_explorer_api,
    "LocalStorage" => local_storage,
    "SceneCredits" => scene_credits,
    "Host" => host,
    "SceneStorage" => scene_storage,
}

const METHODS_PER_SERVICE: i32 = 256;

/// Id 0 is "not implemented by this host".
pub fn method_id(name: &str) -> i32 {
    let Some((service, method)) = name.split_once('/') else {
        return 0;
    };
    SERVICES
        .iter()
        .enumerate()
        .find(|(_, candidate)| candidate.name == service)
        .and_then(|(index, service)| {
            let method = service.methods.iter().position(|name| *name == method)?;
            Some(index as i32 * METHODS_PER_SERVICE + method as i32 + 1)
        })
        .unwrap_or(0)
}

fn method(id: i32) -> Result<(&'static Service, &'static str), String> {
    let found = || {
        let index = id.checked_sub(1)?;
        let service = SERVICES.get((index / METHODS_PER_SERVICE) as usize)?;
        let method = service
            .methods
            .get((index % METHODS_PER_SERVICE) as usize)?;
        Some((service, *method))
    };
    found().ok_or_else(|| format!("no method with id {id}"))
}

/// The service a method is one of, for a host that makes something ready for that service's
/// calls alone.
pub fn service(id: i32) -> Option<&'static str> {
    method(id).ok().map(|(service, _)| service.name)
}

/// Whether a method's handle receives a stream (`stream`) rather than one result (`call`).
pub fn is_stream(id: i32) -> bool {
    method(id).is_ok_and(|(service, method)| service.streams.contains(&method))
}

/// A call answered before it returns.
pub fn call_sync(state: Rc<RefCell<impl State>>, id: i32, request: Vec<u8>) -> Reply {
    let (service, method) = method(id)?;
    if !service.sync.contains(&method) {
        return Err(format!("{}/{method} has no synchronous form", service.name));
    }
    let call = std::pin::pin!(call(state, id, request));
    match call.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(reply) => reply,
        Poll::Pending => Err(format!(
            "{}/{method} is listed as synchronous and waited",
            service.name
        )),
    }
}
