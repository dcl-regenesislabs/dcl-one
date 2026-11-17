//! A scene's sockets: what carries them (`dcl_js::socket_transport`), and the client a scene in
//! a guest reaches it through (`guest`).

pub(crate) mod guest;

use dcl_js::socket_transport as transport;
