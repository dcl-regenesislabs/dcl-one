//! A scene's HTTP requests: what sends them (`transport`), and the client a scene in a guest
//! reaches it through (`guest`).

pub(crate) mod guest;
mod request_budget;
mod transport;

pub(crate) use transport::{allow_private_network, outstanding_calls};
