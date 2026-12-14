//! A scene's HTTP requests: what sends them (`dcl_js::fetch_transport`), and the client a scene
//! in a guest reaches it through (`guest`).

pub(crate) mod guest;

use dcl_js::fetch_transport as transport;

pub(crate) use transport::{allow_private_network, outstanding_calls};
