//! A scene's sockets: what carries them (`transport`), and the client a scene in a guest
//! reaches it through (`guest`).

pub(crate) mod guest;
mod transport;
