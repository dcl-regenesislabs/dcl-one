//! The room events the gatekeeper hands to the crates above it: the LiveKit
//! webhook verifies each SFU participant event, applies it to the live
//! presence ([`crate::presence`]) itself and then passes it on to the
//! [`RoomEventSink`] `serve` installs (`CommsState::with_room_event_sink`).
//! `serve` installs a [`RoomEventFanout`] of worlds' `CoreState` (the worlds
//! access log). A [`RoomEventStore`] routes durable facts to the badge and credit
//! receivers enabled at admission, including facts the gatekeeper's session
//! ordering supersedes, so one webhook URL feeds all of them.

use std::sync::Arc;

/// A consumer of the SFU's participant events beside the gatekeeper (which
/// holds them and feeds the live presence): the worlds access log (worlds'
/// `CoreState`), so one LiveKit webhook URL feeds both. The world is already parsed.
/// Called on the webhook's path: an implementation must not block.
pub trait RoomEventSink: Send + Sync {
    fn observe_room_event(&self, event: &crate::protocol::bus::room_events::RoomEvent);
}

/// The fixed durable consumers selected by serve's independent write switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomEventReceiver {
    Badges,
    Credits,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoomEventReceivers {
    pub badges: bool,
    pub credits: bool,
}

impl RoomEventReceivers {
    pub const BADGES: Self = Self {
        badges: true,
        credits: false,
    };
    pub const CREDITS: Self = Self {
        badges: false,
        credits: true,
    };
    pub const ALL: Self = Self {
        badges: true,
        credits: true,
    };

    pub fn contains(self, receiver: RoomEventReceiver) -> bool {
        match receiver {
            RoomEventReceiver::Badges => self.badges,
            RoomEventReceiver::Credits => self.credits,
        }
    }

    pub fn iter(self) -> impl Iterator<Item = RoomEventReceiver> {
        [RoomEventReceiver::Badges, RoomEventReceiver::Credits]
            .into_iter()
            .filter(move |receiver| self.contains(*receiver))
    }

    pub(crate) fn bits(self) -> i16 {
        i16::from(self.badges) | (i16::from(self.credits) << 1)
    }

    pub(crate) fn from_bits(bits: i16) -> Option<Self> {
        (0..=3).contains(&bits).then_some(Self {
            badges: bits & 1 != 0,
            credits: bits & 2 != 0,
        })
    }
}

impl RoomEventReceiver {
    pub(crate) fn bits(self) -> i16 {
        match self {
            Self::Badges => 1,
            Self::Credits => 2,
        }
    }
}

/// A durable consumer of every verified participant event, including one the
/// gatekeeper supersedes (an old session's late leave): it orders sessions
/// itself. An error fails the webhook, so LiveKit delivers the event again.
#[async_trait::async_trait]
pub trait RoomEventStore: Send + Sync {
    /// Locally available consumers; admission snapshots this set durably.
    fn receivers(&self) -> RoomEventReceivers;

    /// Deliver only the named admitted receiver; never fan out to new receivers.
    async fn store_room_event(
        &self,
        event: &crate::protocol::bus::room_events::RoomEvent,
        receiver: RoomEventReceiver,
    ) -> anyhow::Result<()>;
}

/// Hands every event to each sink, in order.
pub struct RoomEventFanout(Vec<Arc<dyn RoomEventSink>>);

impl RoomEventFanout {
    pub fn new(sinks: Vec<Arc<dyn RoomEventSink>>) -> Self {
        Self(sinks)
    }
}

impl RoomEventSink for RoomEventFanout {
    fn observe_room_event(&self, event: &crate::protocol::bus::room_events::RoomEvent) {
        for sink in &self.0 {
            sink.observe_room_event(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::bus::room_events::RoomEvent;

    #[derive(Default)]
    struct Recording(parking_lot::Mutex<Vec<String>>);
    impl RoomEventSink for Recording {
        fn observe_room_event(&self, event: &RoomEvent) {
            self.0.lock().push(event.event_id.clone());
        }
    }

    #[test]
    fn the_fanout_hands_each_event_to_every_sink() {
        let (a, b) = (
            Arc::new(Recording::default()),
            Arc::new(Recording::default()),
        );
        let fanout = RoomEventFanout::new(vec![a.clone(), b.clone()]);
        for id in ["EV_1", "EV_2"] {
            fanout.observe_room_event(&RoomEvent {
                event_id: id.into(),
                ..RoomEvent::default()
            });
        }
        assert_eq!(*a.0.lock(), ["EV_1", "EV_2"]);
        assert_eq!(*b.0.lock(), ["EV_1", "EV_2"]);
    }
}
