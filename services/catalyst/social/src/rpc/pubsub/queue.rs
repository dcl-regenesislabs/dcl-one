//! The source emitter queue is per subscription and event type, exactly 1,000
//! pending updates. RPC drops oldest; JSON terminates on the first overflow.
use super::{PubSub, SocialEvent};
use crate::rpc::proto::v2::*;
use parking_lot::Mutex;
use std::{
    any::TypeId,
    collections::VecDeque,
    sync::{Arc, Weak},
};
use tokio::sync::{Notify, broadcast::error::RecvError};

pub(crate) const CAPACITY: usize = 1000;
// In addition to requests still in the queue, remember the 16 most recent distinct
// call IDs handed off or observed accepted, rejected, ended or expired on this stream.
const RECENT_CALLS: usize = 16;
#[derive(Clone, Copy, Debug)]
pub(crate) enum StreamKind {
    All,
    Friendship,
    FriendConnectivity,
    Block,
    PrivateVoice,
    CommunityVoice,
    CommunityMember,
}
impl StreamKind {
    pub(crate) fn message<T: 'static>() -> Self {
        let ty = TypeId::of::<T>();
        if ty == TypeId::of::<FriendshipUpdate>() {
            Self::Friendship
        } else if ty == TypeId::of::<FriendConnectivityUpdate>() {
            Self::FriendConnectivity
        } else if ty == TypeId::of::<BlockUpdate>() {
            Self::Block
        } else if ty == TypeId::of::<PrivateVoiceChatUpdate>() {
            Self::PrivateVoice
        } else if ty == TypeId::of::<CommunityVoiceChatUpdate>() {
            Self::CommunityVoice
        } else if ty == TypeId::of::<CommunityMemberConnectivityUpdate>() {
            Self::CommunityMember
        } else {
            Self::All
        }
    }
    fn event(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Friendship => "friendshipUpdate",
            Self::FriendConnectivity => "friendConnectivityUpdate",
            Self::Block => "blockUpdate",
            Self::PrivateVoice => "privateVoiceChatUpdate",
            Self::CommunityVoice => "communityVoiceChatUpdate",
            Self::CommunityMember => "communityMemberConnectivityUpdate",
        }
    }
    fn matches(self, event: &SocialEvent) -> bool {
        match self {
            Self::All => true,
            Self::Friendship => matches!(event, SocialEvent::Friendship(_)),
            Self::Block => matches!(event, SocialEvent::Block(_)),
            Self::PrivateVoice => matches!(
                event,
                SocialEvent::PrivateVoice(_) | SocialEvent::PendingPrivateRing(..)
            ),
            Self::CommunityVoice => matches!(event, SocialEvent::CommunityVoice(_)),
            Self::FriendConnectivity => matches!(
                event,
                SocialEvent::FriendConnectivity(_)
                    | SocialEvent::TopologyFriendConnectivity(..)
                    | SocialEvent::ConnectivityResync
            ),
            Self::CommunityMember => matches!(
                event,
                SocialEvent::CommunityMember(_)
                    | SocialEvent::CommunityMemberStatus(_)
                    | SocialEvent::TopologyCommunityMember(..)
                    | SocialEvent::ConnectivityResync
            ),
        }
    }
}
#[derive(Clone)]
pub(crate) enum OverflowPolicy {
    DropOldest,
    Close {
        socket: Arc<crate::shared::rpc::ws::SocketClose>,
        code: u16,
        reason: &'static str,
    },
}
pub(super) type Registry = dashmap::DashMap<String, Mutex<Vec<Weak<Queue>>>>;
struct Pending {
    values: VecDeque<Arc<SocialEvent>>,
    recent_calls: VecDeque<uuid::Uuid>,
    candidate: Weak<RingClaim>,
    candidate_superseded: bool,
    overflow: bool,
    closed: bool,
}
impl Pending {
    fn remember_call(&mut self, id: uuid::Uuid) {
        if let Some(position) = self.recent_calls.iter().position(|&call| call == id) {
            self.recent_calls.remove(position);
        } else if self.recent_calls.len() == RECENT_CALLS {
            self.recent_calls.pop_front();
        }
        self.recent_calls.push_back(id);
    }

    fn seen_or_queued(&self, id: uuid::Uuid) -> bool {
        self.recent_calls.contains(&id)
            || self
                .values
                .iter()
                .any(|event| live_ring_id(event) == Some(id))
    }

    fn may_deliver(&self, id: uuid::Uuid) -> bool {
        !self.closed
            && !self.overflow
            && !self.candidate_superseded
            && !self.recent_calls.contains(&id)
    }
}

fn live_ring_id(event: &SocialEvent) -> Option<uuid::Uuid> {
    match event {
        SocialEvent::PrivateVoice(update)
            if update.status == PrivateVoiceChatStatus::VoiceChatRequested as i32 =>
        {
            update.call_id.parse().ok()
        }
        _ => None,
    }
}
pub(super) struct Queue {
    kind: StreamKind,
    policy: OverflowPolicy,
    pending: Mutex<Pending>,
    changed: Notify,
    ring_budget: Arc<std::sync::OnceLock<tokio::sync::Semaphore>>,
}
/// The queue, generator and writer share one reservation. Dropping all copies
/// lets a later scan retry a suppressed or evicted candidate.
pub struct RingClaim {
    queue: Weak<Queue>,
    id: uuid::Uuid,
}
impl RingClaim {
    pub(crate) fn is_current(&self) -> bool {
        self.queue
            .upgrade()
            .is_some_and(|queue| queue.pending.lock().may_deliver(self.id))
    }

    pub(crate) fn deliver(&self) -> bool {
        let Some(queue) = self.queue.upgrade() else {
            return false;
        };
        let mut pending = queue.pending.lock();
        if !pending.may_deliver(self.id) {
            return false;
        }
        pending.remember_call(self.id);
        true
    }
}
#[derive(Clone)]
pub(crate) struct PrivateSubscription {
    pub address: String,
    queue: Weak<Queue>,
}
impl PrivateSubscription {
    #[cfg(test)]
    pub(crate) fn staged_candidate(&self) -> Option<Weak<RingClaim>> {
        let queue = self.queue.upgrade()?;
        let pending = queue.pending.lock();
        (pending.values.is_empty() && pending.candidate.strong_count() > 0)
            .then(|| pending.candidate.clone())
    }

    pub(crate) fn recover(&self, update: &PrivateVoiceChatUpdate) {
        let Some(queue) = self.queue.upgrade() else {
            return;
        };
        let Ok(id) = update.call_id.parse() else {
            return;
        };
        let mut pending = queue.pending.lock();
        if pending.closed
            || pending.overflow
            || pending.seen_or_queued(id)
            || pending.candidate.strong_count() > 0
        {
            return;
        }
        // The queue, generator and writer share one reservation per stream.
        let claim = Arc::new(RingClaim {
            id,
            queue: self.queue.clone(),
        });
        pending.candidate = Arc::downgrade(&claim);
        pending.candidate_superseded = false;
        queue.enqueue(
            &mut pending,
            Arc::new(SocialEvent::PendingPrivateRing(update.clone(), claim)),
        );
    }
}

#[derive(Default)]
pub(super) struct PrivateStreams {
    last_id: u64,
    streams: std::collections::BTreeMap<u64, PrivateSubscription>,
}

impl Queue {
    pub(super) fn push(&self, event: &Arc<SocialEvent>) {
        if !self.kind.matches(event) {
            return;
        }
        let mut pending = self.pending.lock();
        if pending.closed || pending.overflow {
            return;
        }
        if matches!(self.kind, StreamKind::PrivateVoice)
            && self.ring_budget.get().is_some()
            && let SocialEvent::PrivateVoice(update) = &**event
            && let Ok(id) = update.call_id.parse()
        {
            let requested = update.status == PrivateVoiceChatStatus::VoiceChatRequested as i32;
            if requested && pending.seen_or_queued(id) {
                return;
            }
            if pending
                .candidate
                .upgrade()
                .is_some_and(|claim| claim.id == id)
            {
                // A live update supersedes the pending repair. A staged writer
                // holds the reservation until it observes that change.
                pending.candidate_superseded = true;
                pending
                    .values
                    .retain(|value| !matches!(&**value, SocialEvent::PendingPrivateRing(..)));
            }
            if !requested {
                pending.remember_call(id);
            }
        }
        self.enqueue(&mut pending, event.clone());
    }

    fn enqueue(&self, pending: &mut Pending, event: Arc<SocialEvent>) {
        if pending.values.len() == CAPACITY {
            dcl_metrics::counter!("social_subscription_queue_overflow").increment(1);
            match &self.policy {
                OverflowPolicy::DropOldest => {
                    dcl_metrics::counter!("subscription_updates_dropped_total", "event" => self.kind.event()).increment(1);
                    pending.values.pop_front();
                }
                OverflowPolicy::Close {
                    socket,
                    code,
                    reason,
                } => {
                    pending.overflow = true;
                    pending.values.clear();
                    dcl_metrics::counter!("stream_ws_errors", "type" => "subscription_overflow")
                        .increment(1);
                    socket.end(*code, reason);
                    self.changed.notify_one();
                    return;
                }
            }
        }
        pending.values.push_back(event);
        self.changed.notify_one();
    }
}
pub(crate) struct StreamReceiver {
    queue: Arc<Queue>,
    registry: Weak<Registry>,
    private_registration: Option<(u64, Weak<Mutex<PrivateStreams>>)>,
    address: String,
}
impl StreamReceiver {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.queue.pending.lock().values.len()
    }
    pub(crate) async fn recv(&mut self) -> Result<Arc<SocialEvent>, RecvError> {
        loop {
            let changed = self.queue.changed.notified();
            {
                let mut pending = self.queue.pending.lock();
                if pending.overflow {
                    return Err(RecvError::Lagged(1));
                }
                if let Some(value) = pending.values.pop_front() {
                    if self.private_registration.is_some()
                        && self.queue.ring_budget.get().is_some()
                        && let Some(id) = live_ring_id(&value)
                    {
                        pending.remember_call(id);
                    }
                    return Ok(value);
                }
                if pending.closed {
                    return Err(RecvError::Closed);
                }
            }
            changed.await;
        }
    }
}
impl Drop for StreamReceiver {
    fn drop(&mut self) {
        let mut pending = self.queue.pending.lock();
        pending.closed = true;
        pending.values.clear();
        drop(pending);
        if let Some((id, registry)) = &self.private_registration
            && let Some(registry) = registry.upgrade()
        {
            registry.lock().streams.remove(id);
        }
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        if let Some(queues) = registry.get(&self.address) {
            queues.lock().retain(|queue| {
                queue.strong_count() > 0 && !queue.ptr_eq(&Arc::downgrade(&self.queue))
            });
        }
        registry.remove_if(&self.address, |_, queues| queues.lock().is_empty());
    }
}
impl PubSub {
    pub(crate) fn last_private_subscription(&self) -> u64 {
        self.private_streams.lock().last_id
    }

    pub(crate) fn private_subscription_page(
        &self,
        after: u64,
        through: u64,
        limit: usize,
    ) -> Vec<(u64, PrivateSubscription)> {
        use std::ops::Bound::{Excluded, Included};
        self.private_streams
            .lock()
            .streams
            .range((Excluded(after), Included(through)))
            .take(limit)
            .map(|(id, sub)| (*id, sub.clone()))
            .collect()
    }

    pub(crate) fn active_generators(&self) -> usize {
        self.streams
            .iter()
            .map(|entry| {
                entry
                    .value()
                    .lock()
                    .iter()
                    .filter(|queue| queue.strong_count() > 0)
                    .count()
            })
            .sum()
    }
    pub(crate) fn subscribe_updates<T: 'static>(&self, address: &str) -> StreamReceiver {
        self.subscribe_stream(
            address,
            StreamKind::message::<T>(),
            OverflowPolicy::DropOldest,
        )
    }
    pub(crate) fn subscribe_stream(
        &self,
        address: &str,
        kind: StreamKind,
        policy: OverflowPolicy,
    ) -> StreamReceiver {
        let address = address.to_lowercase();
        let queue = Arc::new(Queue {
            kind,
            policy,
            pending: Mutex::new(Pending {
                values: VecDeque::new(),
                recent_calls: VecDeque::new(),
                candidate: Weak::new(),
                candidate_superseded: false,
                overflow: false,
                closed: false,
            }),
            changed: Notify::new(),
            ring_budget: self.ring_budget.clone(),
        });
        self.streams
            .entry(address.clone())
            .or_default()
            .lock()
            .push(Arc::downgrade(&queue));
        let private_registration = matches!(kind, StreamKind::PrivateVoice).then(|| {
            let mut registry = self.private_streams.lock();
            registry.last_id = registry
                .last_id
                .checked_add(1)
                .expect("private subscription id exhausted");
            let id = registry.last_id;
            registry.streams.insert(
                id,
                PrivateSubscription {
                    address: address.clone(),
                    queue: Arc::downgrade(&queue),
                },
            );
            (id, Arc::downgrade(&self.private_streams))
        });
        StreamReceiver {
            private_registration,
            queue,
            registry: Arc::downgrade(&self.streams),
            address,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn request(id: uuid::Uuid) -> PrivateVoiceChatUpdate {
        PrivateVoiceChatUpdate {
            call_id: id.to_string(),
            status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_withheld_rpc_ack_bounds_private_candidates_and_cancellation_releases_them() {
        use crate::rpc::drpc::{
            messages_handlers::StreamsHandler,
            stream_protocol::Generator,
            transport::{Transport, memory::MemoryTransport},
        };
        use prost::Message as _;
        use std::time::Duration;
        let ps = PubSub::new();
        ps.enable_ring_recovery(4);
        let mut rx = ps.subscribe_updates::<PrivateVoiceChatUpdate>("callee");
        let page = ps.private_subscription_page(0, ps.last_private_subscription(), 256);
        let (client, server) = MemoryTransport::create();
        let (generator, yielder) = Generator::create();
        let mapped = Generator::from_generator(generator, |value: PrivateVoiceChatUpdate| {
            Some(value.encode_to_vec())
        });
        let sender = tokio::spawn(async move {
            StreamsHandler::new()
                .send_streams_through_transport(Arc::new(server), mapped, 1, 1)
                .await
        });
        yielder
            .r#yield(PrivateVoiceChatUpdate {
                status: PrivateVoiceChatStatus::VoiceChatEnded as i32,
                ..Default::default()
            })
            .await
            .unwrap();
        client.receive().await.unwrap(); // Withhold this ordinary frame's ACK.
        let first = request(uuid::Uuid::new_v4());
        page[0].1.recover(&first);
        let staged = rx.recv().await.unwrap();
        let SocialEvent::PendingPrivateRing(_, claim) = &*staged else {
            panic!("guarded candidate")
        };
        let weak = Arc::downgrade(claim);
        let claim = claim.clone();
        yielder
            .yield_guarded_for(
                first,
                Arc::new(move || {
                    let claim = claim.clone();
                    Box::pin(async move { Ok(claim.deliver()) })
                }),
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        drop(staged);
        for _ in 0..2000 {
            page[0].1.recover(&request(uuid::Uuid::new_v4()));
        }
        assert_eq!(
            rx.len(),
            0,
            "the one candidate behind the stalled ACK owns the only slot"
        );
        assert!(weak.upgrade().is_some());
        // A later call and its other statuses still use the ordinary queue.
        let next = request(uuid::Uuid::new_v4());
        ps.publish_local("callee", SocialEvent::PrivateVoice(next.clone()));
        assert!(matches!(
            &*rx.recv().await.unwrap(),
            SocialEvent::PrivateVoice(update) if update == &next
        ));
        ps.publish_local(
            "callee",
            SocialEvent::PrivateVoice(PrivateVoiceChatUpdate {
                status: PrivateVoiceChatStatus::VoiceChatEnded as i32,
                ..Default::default()
            }),
        );
        assert!(matches!(
            &*rx.recv().await.unwrap(),
            SocialEvent::PrivateVoice(_)
        ));
        drop(client);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), sender)
                .await
                .unwrap()
                .unwrap(),
            Err(crate::rpc::drpc::CommonError::TransportWasClosed)
        ));
        tokio::time::timeout(Duration::from_secs(2), async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        page[0].1.recover(&request(uuid::Uuid::new_v4()));
        assert_eq!(rx.len(), 1);
    }

    #[tokio::test]
    async fn private_pages_keep_each_stream_identity_and_stop_at_the_pass_boundary() {
        let ps = PubSub::new();
        let other = ps.subscribe_updates::<BlockUpdate>("other");
        let first = ps.subscribe_updates::<PrivateVoiceChatUpdate>("same");
        let mut second = ps.subscribe_updates::<PrivateVoiceChatUpdate>("same");
        let last = ps.last_private_subscription();
        let initial = ps.private_subscription_page(0, last, 1);
        assert_eq!(initial.len(), 1);
        let mut replacement = ps.subscribe_updates::<PrivateVoiceChatUpdate>("same");
        drop(first);
        let page = ps.private_subscription_page(initial[0].0, last, 1);
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].1.address, "same");
        let update = request(uuid::Uuid::new_v4());
        initial[0].1.recover(&update);
        page[0].1.recover(&update);
        assert_eq!(second.len(), 1);
        assert_eq!(replacement.len(), 0);
        let next = ps.private_subscription_page(last, ps.last_private_subscription(), 256);
        assert_eq!(next.len(), 1);
        next[0].1.recover(&update);
        assert!(matches!(
            &*replacement.recv().await.unwrap(),
            SocialEvent::PendingPrivateRing(..)
        ));
        assert!(matches!(
            &*second.recv().await.unwrap(),
            SocialEvent::PendingPrivateRing(..)
        ));
        drop(other);
    }

    #[tokio::test]
    async fn an_evicted_recovery_can_be_offered_again_and_deduplicates_a_delayed_live_hint() {
        let ps = PubSub::new();
        ps.enable_ring_recovery(4);
        let mut rx = ps.subscribe_updates::<PrivateVoiceChatUpdate>("a");
        let subs = ps.private_subscription_page(0, ps.last_private_subscription(), 256);
        let sub = &subs[0].1;
        let old = request(uuid::Uuid::new_v4());
        let next = request(uuid::Uuid::new_v4());
        sub.recover(&old);
        // Eviction drops the only strong reservation and the next pass can retry.
        for _ in 0..CAPACITY {
            ps.publish_local(
                "a",
                SocialEvent::PrivateVoice(PrivateVoiceChatUpdate {
                    status: PrivateVoiceChatStatus::VoiceChatEnded as i32,
                    ..Default::default()
                }),
            );
        }
        sub.recover(&old);
        for _ in 1..CAPACITY {
            rx.recv().await.unwrap();
        }
        let event = rx.recv().await.unwrap();
        let SocialEvent::PendingPrivateRing(_, old_claim) = &*event else {
            panic!("retried candidate")
        };
        assert!(old_claim.deliver());
        drop(event);
        ps.publish_local("a", SocialEvent::PrivateVoice(next.clone()));
        sub.recover(&next);
        assert!(matches!(
            &*rx.recv().await.unwrap(),
            SocialEvent::PrivateVoice(update) if update == &next
        ));
        ps.publish_local("a", SocialEvent::PrivateVoice(old));
        sub.recover(&next);
        assert_eq!(rx.len(), 0);
    }

    #[tokio::test]
    async fn reordered_requests_do_not_ring_again_after_successive_calls() {
        for recovered in [false, true] {
            let ps = PubSub::new();
            ps.enable_ring_recovery(4);
            let mut rx = ps.subscribe_updates::<PrivateVoiceChatUpdate>("callee");
            let page = ps.private_subscription_page(0, ps.last_private_subscription(), 1);
            let sub = &page[0].1;
            let first = request(uuid::Uuid::new_v4());
            let second = request(uuid::Uuid::new_v4());
            for ring in [&first, &second] {
                if recovered {
                    sub.recover(ring);
                    assert!(matches!(&*rx.recv().await.unwrap(),
                        SocialEvent::PendingPrivateRing(update, claim) if update == ring && claim.deliver()));
                } else {
                    ps.publish_local("callee", SocialEvent::PrivateVoice(ring.clone()));
                    assert!(matches!(&*rx.recv().await.unwrap(),
                        SocialEvent::PrivateVoice(update) if update == ring));
                }
            }
            for ring in [&first, &second] {
                ps.publish_local("callee", SocialEvent::PrivateVoice(ring.clone()));
                sub.recover(ring);
            }
            assert_eq!(rx.len(), 0, "delayed requests duplicated delivered calls");
        }
    }

    #[tokio::test]
    async fn queued_requests_stay_unique_and_recent_history_is_bounded_after_handoff() {
        let ps = PubSub::new();
        ps.enable_ring_recovery(4);
        let mut rx = ps.subscribe_updates::<PrivateVoiceChatUpdate>("callee");
        let calls: Vec<_> = (0..=RECENT_CALLS)
            .map(|_| request(uuid::Uuid::new_v4()))
            .collect();
        for update in &calls {
            ps.publish_local("callee", SocialEvent::PrivateVoice(update.clone()));
        }
        ps.publish_local("callee", SocialEvent::PrivateVoice(calls[0].clone()));
        assert_eq!(rx.len(), calls.len());
        for expected in &calls {
            assert!(
                matches!(&*rx.recv().await.unwrap(), SocialEvent::PrivateVoice(update) if update == expected)
            );
        }
        for update in &calls[1..] {
            ps.publish_local("callee", SocialEvent::PrivateVoice(update.clone()));
        }
        assert_eq!(rx.len(), 0);
        assert_eq!(rx.queue.pending.lock().recent_calls.len(), RECENT_CALLS);
    }

    #[tokio::test]
    async fn eviction_allows_an_unheard_request_again_unless_its_terminal_update_was_seen() {
        let ps = PubSub::new();
        ps.enable_ring_recovery(4);
        let mut rx = ps.subscribe_updates::<PrivateVoiceChatUpdate>("callee");
        let page = ps.private_subscription_page(0, ps.last_private_subscription(), 1);
        let sub = &page[0].1;
        let unheard = request(uuid::Uuid::new_v4());
        ps.publish_local("callee", SocialEvent::PrivateVoice(unheard.clone()));
        let mut finished = Vec::new();
        for status in [
            PrivateVoiceChatStatus::VoiceChatEnded,
            PrivateVoiceChatStatus::VoiceChatRejected,
            PrivateVoiceChatStatus::VoiceChatAccepted,
            PrivateVoiceChatStatus::VoiceChatExpired,
        ] {
            let ring = request(uuid::Uuid::new_v4());
            ps.publish_local("callee", SocialEvent::PrivateVoice(ring.clone()));
            ps.publish_local(
                "callee",
                SocialEvent::PrivateVoice(PrivateVoiceChatUpdate {
                    status: status as i32,
                    ..ring.clone()
                }),
            );
            finished.push(ring);
        }
        for _ in 0..CAPACITY {
            ps.publish_local(
                "callee",
                SocialEvent::PrivateVoice(PrivateVoiceChatUpdate::default()),
            );
        }
        for _ in 0..CAPACITY {
            rx.recv().await.unwrap();
        }
        for ring in finished {
            ps.publish_local("callee", SocialEvent::PrivateVoice(ring.clone()));
            sub.recover(&ring);
        }
        assert_eq!(
            rx.len(),
            0,
            "terminal calls stayed suppressed after eviction"
        );
        sub.recover(&unheard);
        assert!(matches!(&*rx.recv().await.unwrap(),
            SocialEvent::PendingPrivateRing(update, claim) if update == &unheard && claim.deliver()));
    }

    #[tokio::test]
    async fn a_live_update_supersedes_a_matching_staged_recovery() {
        let ps = PubSub::new();
        ps.enable_ring_recovery(4);
        let mut rx = ps.subscribe_updates::<PrivateVoiceChatUpdate>("callee");
        let page = ps.private_subscription_page(0, ps.last_private_subscription(), 1);
        for status in [
            PrivateVoiceChatStatus::VoiceChatRequested,
            PrivateVoiceChatStatus::VoiceChatEnded,
        ] {
            let ring = request(uuid::Uuid::new_v4());
            page[0].1.recover(&ring);
            let staged = rx.recv().await.unwrap();
            let SocialEvent::PendingPrivateRing(_, claim) = &*staged else {
                panic!("recovered ring");
            };
            let live = PrivateVoiceChatUpdate {
                status: status as i32,
                ..ring
            };
            ps.publish_local("callee", SocialEvent::PrivateVoice(live.clone()));
            let next = request(uuid::Uuid::new_v4());
            ps.publish_local("callee", SocialEvent::PrivateVoice(next.clone()));
            assert!(!claim.deliver());
            for expected in [live, next] {
                assert!(matches!(
                    &*rx.recv().await.unwrap(),
                    SocialEvent::PrivateVoice(update) if update == &expected
                ));
            }
        }
    }

    fn event(n: usize) -> SocialEvent {
        SocialEvent::Block(BlockUpdate {
            address: n.to_string(),
            ..Default::default()
        })
    }
    #[tokio::test]
    async fn rpc_queue_metrics_match_source_latest_thousand_drop_observations() {
        let recorder = crate::rpc::metrics_builder().unwrap().build_recorder();
        let handle = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let bus = PubSub::new();
        let mut rx = bus.subscribe_updates::<BlockUpdate>("me");
        for n in 0..1100 {
            bus.publish_local("me", event(n));
        }
        assert_eq!(rx.len(), CAPACITY);
        let fixture: serde_json::Value = serde_json::from_str(include_str!(concat!(env!("DCL_ONE_ROOT"), "/services/catalyst/tests/fixtures/conformance/social/application-metrics-source-cases.json"))).unwrap();
        let dropped: u64 = fixture["subscriptionObservations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["name"] == "subscription_updates_dropped_total")
            .map(|item| item["value"].as_u64().unwrap())
            .sum();
        assert_eq!(dropped, 100);
        assert!(handle.render().contains(&format!(
            "subscription_updates_dropped_total{{event=\"blockUpdate\"}} {dropped}"
        )));
        for n in 100..1100 {
            assert!(
                matches!(&*rx.recv().await.unwrap(),SocialEvent::Block(u) if u.address==n.to_string())
            );
        }
        drop(rx);
        assert!(bus.streams.is_empty());
    }
    #[tokio::test]
    async fn json_overflows_only_its_own_event_type_at_the_exact_source_bound() {
        let bus = PubSub::new();
        let close = Arc::new(crate::shared::rpc::ws::SocketClose::default());
        let mut rx = bus.subscribe_stream(
            "me",
            StreamKind::Block,
            OverflowPolicy::Close {
                socket: close.clone(),
                code: 1008,
                reason: "overflow",
            },
        );
        for _ in 0..10_000 {
            bus.publish_local(
                "me",
                SocialEvent::PrivateVoice(PrivateVoiceChatUpdate::default()),
            );
        }
        assert_eq!(rx.len(), 0);
        for n in 0..1000 {
            bus.publish_local("me", event(n));
        }
        assert_eq!(rx.len(), 1000);
        bus.publish_local("me", event(1000));
        assert!(matches!(rx.recv().await, Err(RecvError::Lagged(1))));
        assert!(close.is_ended());
        drop(rx);
        assert!(bus.streams.is_empty());
    }
}
