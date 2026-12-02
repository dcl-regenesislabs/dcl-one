//! The HUDs listening on a stream the engine sends scene requests on: the item purchase's and
//! the Shop's.

use common::rpc::RpcStreamSender;
use serde::Serialize;

/// The HUDs subscribed to one request stream. One that went away leaves a closed sender behind,
/// dropped when the next HUD subscribes or the next request is sent.
pub(crate) struct HudStreams<T>(Vec<RpcStreamSender<T>>);

impl<T> Default for HudStreams<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Serialize + Clone> HudStreams<T> {
    pub(crate) fn add(&mut self, stream: RpcStreamSender<T>) {
        self.0.retain(|stream| !stream.is_closed());
        self.0.push(stream);
    }

    /// How many HUDs are listening.
    pub(crate) fn listening(&self) -> usize {
        self.0.iter().filter(|stream| !stream.is_closed()).count()
    }

    /// Sends `message` to every listening HUD.
    pub(crate) fn send(&mut self, message: T) {
        self.0.retain(|stream| !stream.is_closed());
        for stream in &self.0 {
            let _ = stream.send(message.clone());
        }
    }
}
