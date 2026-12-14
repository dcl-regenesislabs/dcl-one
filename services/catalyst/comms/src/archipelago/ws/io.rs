// Decodes untrusted input: malformed bytes must not panic.
#![deny(clippy::indexing_slicing, clippy::expect_used)]

use crate::archipelago::feed::FeedCache;
use crate::archipelago::registry::{
    OutputBudget, OutputCredit, PeerLink, ReceivedSocketEvent, SocketEvent, SocketEvents,
};
use crate::gatekeeper::admission::cluster::fence::TokenFence;
use axum::extract::ws::Message;
use futures::{Sink, SinkExt};
use std::time::Duration;

const WRITE_DEADLINE: Duration = Duration::from_secs(5);

/// A failed/cancelled write may already have emitted a frame prefix. The caller
/// must retire the transport, never retry the frame or reuse that sink.
async fn write<S: Sink<Message> + Unpin>(
    socket: &mut S,
    message: Message,
    owner: Option<&PeerLink>,
    feed: &FeedCache,
) -> bool {
    let closed = async {
        match owner {
            Some(owner) => owner.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        _ = closed => false,
        _ = tokio::time::sleep(WRITE_DEADLINE) => {
            feed.on_socket_write_timeout();
            false
        }
        result = socket.send(message) => result.is_ok(),
    }
}

#[allow(clippy::indexing_slicing, clippy::expect_used, reason = "test support")]
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_heartbeat_encodings_receive_identical_rate_accounting() {
        // All three packets carry x=1. The last two terminate after that heartbeat.
        for bytes in [
            vec![26, 7, 10, 5, 13, 0, 0, 128, 63],
            vec![26, 7, 10, 5, 13, 0, 0, 128, 63, 0],
            vec![26, 7, 10, 5, 13, 0, 0, 128, 63, 36],
        ] {
            let epoch = Instant::now();
            let mut rate = HeartbeatRate::default();
            let limited = (0..=1100).any(|tick| {
                is_heartbeat(&bytes) && rate.sample(epoch + Duration::from_millis(tick * 10))
            });
            assert!(
                limited,
                "accepted heartbeat must enter sustained-rate accounting"
            );
        }
    }
    #[test]
    fn idle_probe_grace_and_activity_follow_transport_sweep_boundaries() {
        let epoch = Instant::now();
        let mut idle = Idle::new(epoch, epoch + Duration::from_secs(3));
        assert_eq!(idle.deadline, epoch + Duration::from_secs(76));
        assert!(!idle.expired(idle.deadline));
        assert_eq!(idle.deadline, epoch + Duration::from_secs(92));
        assert!(idle.expired(idle.deadline));
        for reset in [70, 75, 91] {
            idle.activity(epoch + Duration::from_secs(reset));
            assert!(!idle.probing);
            let ping = epoch + Duration::from_secs((reset / 4 + 19) * 4);
            assert_eq!(idle.deadline, ping);
            assert!(!idle.expired(ping));
            assert!(!idle.probing || idle.deadline == ping + Duration::from_secs(16));
        }
    }
    use crate::archipelago::registry::{PeersRegistry, SocketEvent};
    use std::pin::Pin;
    use std::task::{Context, Poll};

    #[test]
    fn capacity_is_retained_until_both_shared_transport_directions_drop() {
        struct Physical {
            capacity: Arc<tokio::sync::Semaphore>,
            ended: Arc<std::sync::atomic::AtomicBool>,
        }
        impl Drop for Physical {
            fn drop(&mut self) {
                assert_eq!(self.capacity.available_permits(), 0);
                self.ended.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let capacity = Arc::new(tokio::sync::Semaphore::new(1));
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let permit = Arc::new(capacity.clone().try_acquire_owned().unwrap());
        let (mut writer, mut reader) = SharedTransport::pair(Physical {
            capacity: capacity.clone(),
            ended: ended.clone(),
        });
        writer.1 = Some(permit.clone());
        reader.1 = Some(permit);
        drop(writer);
        assert_eq!(capacity.available_permits(), 0);
        assert!(!ended.load(std::sync::atomic::Ordering::SeqCst));
        drop(reader);
        assert!(ended.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(capacity.available_permits(), 1);
    }

    #[derive(Default)]
    struct HeldSink {
        ready: bool,
        flush: bool,
        started: usize,
    }

    impl Sink<Message> for HeldSink {
        type Error = ();
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            if self.ready {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn start_send(mut self: Pin<&mut Self>, _: Message) -> Result<(), ()> {
            self.started += 1;
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            if self.flush {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ()>> {
            self.poll_flush(cx)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn writes_are_bounded_before_readiness_and_during_flush() {
        for ready in [false, true] {
            let feed = FeedCache::default();
            let mut sink = HeldSink {
                ready,
                ..Default::default()
            };
            let started = tokio::time::Instant::now();
            assert!(!write(&mut sink, Message::Binary(vec![1].into()), None, &feed).await);
            assert_eq!(tokio::time::Instant::now() - started, WRITE_DEADLINE);
            assert_eq!(sink.started, usize::from(ready));
            assert_eq!(feed.socket_write_timeout_count(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn closed_owners_never_begin_a_new_frame_even_on_a_ready_sink() {
        let registry = PeersRegistry::new();
        let (owner, _rx, _) = registry.on_peer_connected("wallet", "session");
        owner.close();
        let feed = FeedCache::default();
        let mut sink = HeldSink {
            ready: true,
            flush: true,
            started: 0,
        };
        assert!(
            !write(
                &mut sink,
                Message::Binary(vec![1].into()),
                Some(&owner),
                &feed
            )
            .await
        );
        assert_eq!(sink.started, 0);
        assert_eq!(feed.socket_write_timeout_count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_kick_or_close_interrupts_a_pending_frame_without_waiting_for_the_deadline() {
        for kick in [false, true] {
            let registry = PeersRegistry::new();
            let (owner, _rx, _) = registry.on_peer_connected("wallet", "session");
            let feed = FeedCache::default();
            let mut sink = HeldSink {
                ready: true,
                ..Default::default()
            };
            let started = tokio::time::Instant::now();
            let mut write = Box::pin(write(
                &mut sink,
                Message::Binary(vec![1].into()),
                Some(&owner),
                &feed,
            ));
            assert!(futures::poll!(&mut write).is_pending());
            if kick {
                owner.send(SocketEvent::Kicked);
            } else {
                owner.close();
            }
            assert!(!write.await);
            assert_eq!(tokio::time::Instant::now(), started);
            assert_eq!(feed.socket_write_timeout_count(), 0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_current_owner_can_finish_the_write() {
        let registry = PeersRegistry::new();
        let (owner, _rx, _) = registry.on_peer_connected("wallet", "session");
        let feed = FeedCache::default();
        let mut sink = HeldSink {
            ready: true,
            flush: true,
            started: 0,
        };
        assert!(
            write(
                &mut sink,
                Message::Binary(vec![1].into()),
                Some(&owner),
                &feed
            )
            .await
        );
        assert_eq!(sink.started, 1);
        assert_eq!(feed.socket_write_timeout_count(), 0);
    }
}

use crate::archipelago::control_v4::V4Owner;
use crate::archipelago::state::AppState;
use axum::extract::ws::{CloseFrame, WebSocket as Transport};
use futures::StreamExt;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const POSITION_INTERVAL: Duration = Duration::from_millis(500);

/// Poll the transport directly on both halves. There is no intermediate sink
/// slot: start_send is the synchronous handoff to the WebSocket transport.
struct SharedTransport<S>(Arc<Mutex<S>>, Option<Arc<OwnedSemaphorePermit>>);

impl<S> SharedTransport<S> {
    fn pair(transport: S) -> (Self, Self) {
        let shared = Arc::new(Mutex::new(transport));
        (Self(shared.clone(), None), Self(shared, None))
    }
}

impl<S: futures::Stream + Unpin> futures::Stream for SharedTransport<S> {
    type Item = S::Item;
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut *self.0.lock()).poll_next(cx)
    }
}

impl<S: Sink<Message> + Unpin> Sink<Message> for SharedTransport<S> {
    type Error = S::Error;
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut *self.0.lock()).poll_ready(cx)
    }
    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        Pin::new(&mut *self.0.lock()).start_send(message)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut *self.0.lock()).poll_flush(cx)
    }
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut *self.0.lock()).poll_close(cx)
    }
}

#[derive(Default)]
struct Pending {
    frames: VecDeque<Frame>,
    terminal: Option<Terminal>,
    owner: Option<PeerLink>,
    done: bool,
    write_phase: WritePhase,
}
#[derive(Default, PartialEq, Eq)]
enum WritePhase {
    #[default]
    Clean,
    Active,
    Retired,
}
impl Pending {
    fn pop(&mut self) -> Option<Frame> {
        self.frames.pop_front()
    }
    // A full queue hands the frame back; boxing it would allocate on the send path.
    #[allow(
        clippy::result_large_err,
        reason = "a full queue hands the frame back unboxed"
    )]
    fn push(&mut self, mut frame: Frame, budget: &Arc<OutputBudget>) -> Result<(), Frame> {
        if frame.credit.is_none() {
            frame.credit = budget.reserve();
        }
        if frame.credit.is_none() {
            return Err(frame);
        }
        self.frames.push_back(frame);
        Ok(())
    }
}
/// A packet and its admission evidence enter the queue as one value.
pub(super) enum Outgoing {
    Packet(Message),
    Assignment {
        message: Message,
        stamp: Option<crate::gatekeeper::admission::cluster::fence::PulseAdmissionStamp>,
    },
    ConfiguredAssignment {
        message: Message,
        stamp: crate::gatekeeper::admission::cluster::fence::PulseAdmissionStamp,
        token_fence: TokenFence,
        permit: Box<crate::archipelago::registry::ControlPositionPermit>,
    },
    Kick(Message),
}

struct Frame {
    message: Message,
    credit: Option<OutputCredit>,
    owner: Option<PeerLink>,
    delivery: Option<(Option<bool>, bool)>,
    assignment: bool,
    pulse_admission: Option<crate::gatekeeper::admission::cluster::fence::PulseAdmissionStamp>,
    island_token_fence: Option<TokenFence>,
    permit: Option<crate::archipelago::registry::ControlPositionPermit>,
    fence_bound: bool,
}
struct Assignments {
    owner: PeerLink,
    events: SocketEvents,
    ignore: bool,
    last: Option<(Vec<u8>, i64)>,
    stamp: Option<crate::gatekeeper::admission::cluster::fence::PulseAdmissionStamp>,
}

impl Assignments {
    fn new(owner: PeerLink, events: SocketEvents, ignore: bool) -> Self {
        Self {
            owner,
            events,
            ignore,
            last: None,
            stamp: None,
        }
    }

    fn accept(&mut self, received: ReceivedSocketEvent, queue: &Queue, state: &AppState) -> bool {
        use crate::protocol::archipelago::archipelago::{IslandChangedMessage, server_packet};
        use prost::Message as _;
        let ReceivedSocketEvent { event, credit } = received;
        let SocketEvent::IslandChanged(payload, stamp) = event else {
            queue.terminal(Terminal::Kick(kick_message()));
            return false;
        };
        if self.ignore {
            return true;
        }
        let Ok(assignment) = IslandChangedMessage::decode(payload.as_slice()) else {
            return true;
        };
        let now = chrono::Utc::now().timestamp_millis();
        if self.stamp == stamp
            && super::is_repeat(
                self.last.as_ref(),
                &payload,
                now,
                state.settings.server.island_changed_dedup_ms,
            )
        {
            state.feed.on_deduplicated();
            return true;
        }
        let frame = Frame {
            message: Message::Binary(
                super::craft(server_packet::Message::IslandChanged(assignment)).into(),
            ),
            credit,
            owner: Some(self.owner.clone()),
            delivery: Some((Some(true), true)),
            assignment: true,
            pulse_admission: stamp.clone(),
            island_token_fence: None,
            permit: None,
            fence_bound: false,
        };
        {
            let mut pending = queue.pending.lock();
            if self.owner.was_kicked() {
                drop(pending);
                queue.terminal(Terminal::Kick(kick_message()));
                return false;
            }
            if state.restart.is_cancelled()
                || queue.peer_close.is_cancelled()
                || queue.closed.is_cancelled()
                || pending.done
                || pending.terminal.is_some()
                || pending.write_phase == WritePhase::Retired
                || self.owner.is_closed()
            {
                return false;
            }
            if queue.budget.full_expired(Instant::now()) {
                drop(pending);
                queue.terminal(Terminal::Close(
                    1013,
                    "Island assignment dropped; reconnect".into(),
                ));
                return false;
            }
            // Mailbox ownership transfers the existing credit; no reservation can wait here.
            if pending.push(frame, &queue.budget).is_err() {
                return false;
            }
        }
        queue.budget.changed.notify_waiters();
        self.last = Some((payload, now));
        self.stamp = stamp;
        true
    }

    fn progress(&mut self, queue: &Queue, state: &AppState) -> Result<bool, ()> {
        match self.events.try_recv_credited() {
            Ok(received) => self
                .accept(received, queue, state)
                .then_some(true)
                .ok_or(()),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => Ok(false),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => Err(()),
        }
    }
}

async fn next_assignment(assignments: Option<&mut Assignments>) -> Option<ReceivedSocketEvent> {
    match assignments {
        Some(assignments) => assignments.events.recv_credited().await,
        None => std::future::pending().await,
    }
}

enum SocketInput {
    Assignment(Option<ReceivedSocketEvent>),
    Transport(Option<Result<Message, axum::Error>>),
}

enum Terminal {
    Kick(Message),
    Close(u16, String),
    Abort,
}
#[derive(Default)]
struct Queue {
    raw: Option<super::raw_transport::Signal>,
    pending: Mutex<Pending>,
    budget: Arc<OutputBudget>,
    closed: CancellationToken,
    peer_close: CancellationToken,
}
impl Queue {
    fn retire(&self) {
        if let Some(raw) = &self.raw {
            raw.retire();
        }
    }
    fn clean_peer_close(&self) -> bool {
        self.peer_close.is_cancelled() && self.pending.lock().write_phase == WritePhase::Clean
    }
    fn peer_closed(&self) {
        let mut pending = self.pending.lock();
        pending.frames.clear();
        pending.terminal = None;
        pending.done = true;
        if pending.write_phase == WritePhase::Active {
            pending.write_phase = WritePhase::Retired;
            self.retire();
        }
        self.peer_close.cancel();
        self.budget.changed.notify_waiters();
    }

    fn terminal(&self, reason: Terminal) {
        if matches!(reason, Terminal::Abort) {
            self.retire();
        }
        let mut pending = self.pending.lock();
        if self.peer_close.is_cancelled() {
            return;
        }
        if !matches!(pending.terminal, Some(Terminal::Kick(_)))
            && (!matches!(pending.terminal, Some(Terminal::Close(1012, _)))
                || matches!(reason, Terminal::Kick(_)))
        {
            pending.terminal = Some(reason);
        }
        self.budget.changed.notify_waiters();
    }
}

/// One bounded transport adapter. Writer owns the permit until actual termination.
pub(super) struct WebSocket {
    accepted_credit: Option<OutputCredit>,
    assignments: Option<Assignments>,
    incoming: SharedTransport<dcl_metrics::ws::Socket>,
    queue: Arc<Queue>,
    state: AppState,
    rate: HeartbeatRate,
    sample: Option<PositionSample>,
    sample_generation: u64,
    next_position: Instant,
    idle: Idle,
}

/// Four-second transport sweeps: probe after 19 ticks, retire after four more.
/// Production activity comes from positive raw reads before frame parsing.
struct Idle {
    epoch: Instant,
    deadline: Instant,
    probing: bool,
}
impl Idle {
    fn new(epoch: Instant, now: Instant) -> Self {
        let mut idle = Self {
            epoch,
            deadline: now,
            probing: false,
        };
        idle.activity(now);
        idle
    }
    fn activity(&mut self, now: Instant) {
        self.probing = false;
        self.deadline = self.epoch
            + Duration::from_secs(
                (now.saturating_duration_since(self.epoch).as_secs() / 4 + 19) * 4,
            );
    }
    fn expired(&mut self, now: Instant) -> bool {
        if self.probing {
            return true;
        }
        self.probing = true;
        self.deadline = now + Duration::from_secs(16);
        false
    }
}
#[derive(Clone)]
struct PositionSample {
    generation: u64,
    permit: Option<crate::archipelago::registry::ControlPositionPermit>,
    owner: Option<V4Owner>,
    link: PeerLink,
    realm: String,
    position: [f32; 3],
}

impl WebSocket {
    pub(super) fn new(
        socket: Transport,
        state: AppState,
        permit: OwnedSemaphorePermit,
        raw: Option<super::raw_transport::Signal>,
    ) -> Self {
        let (mut sink, mut incoming) =
            SharedTransport::pair(dcl_metrics::ws::Socket::new(socket, "archipelago"));
        // The admission snapshot includes any initial HTTP read-ahead once.
        // A new socket's clock starts no earlier than admission itself.
        if let Some(raw) = &raw {
            raw.take_activity();
        }
        let queue = Arc::new(Queue {
            raw,
            ..Queue::default()
        });
        let permit = Arc::new(permit);
        // The parser is dropped before either half releases its capacity share.
        sink.1 = Some(permit.clone());
        incoming.1 = Some(permit.clone());
        crate::shared::task::spawn(writer(sink, queue.clone(), state.clone(), permit.clone()));
        Self {
            accepted_credit: None,
            assignments: None,
            incoming,
            queue,
            idle: Idle::new(Instant::from_std(state.started_at), Instant::now()),
            state,
            rate: HeartbeatRate::default(),
            sample: None,
            sample_generation: 0,
            next_position: Instant::now(),
        }
    }
    pub(super) fn output_budget(&self) -> Arc<OutputBudget> {
        self.queue.budget.clone()
    }
    pub(super) fn accept_credit(&mut self, credit: Option<OutputCredit>) {
        self.accepted_credit = credit;
    }
    pub(super) fn attach_assignments(
        &mut self,
        owner: PeerLink,
        events: SocketEvents,
        ignore: bool,
    ) {
        self.bind_owner(&owner);
        self.assignments = Some(Assignments::new(owner, events, ignore));
    }
    #[cfg(feature = "test-support")]
    pub(super) async fn pause_ping_for_test(&self) {
        self.state.ws_ping_gate.pause(&self.queue).await;
    }
    pub(super) fn bind_owner(&mut self, owner: &PeerLink) {
        self.queue.pending.lock().owner = Some(owner.clone());
        self.queue.budget.changed.notify_waiters();
    }
    pub(super) async fn position(
        &mut self,
        owner: Option<V4Owner>,
        link: PeerLink,
        realm: String,
        position: [f32; 3],
    ) {
        self.bind_owner(&link);
        self.sample_generation = self.sample_generation.wrapping_add(1);
        let permit = owner.as_ref().and_then(|owner| {
            self.state.registry.control_position_permit(
                &owner.address,
                &owner.session,
                owner.epoch,
                false,
            )
        });
        self.sample = Some(PositionSample {
            generation: self.sample_generation,
            permit,
            owner,
            link,
            realm,
            position,
        });
        if Instant::now() >= self.next_position {
            self.apply_position().await;
        }
    }
    async fn apply_position(&mut self) {
        let checking = self.state.clone();
        let applying = self.state.clone();
        commit_position(
            &mut self.sample,
            &mut self.next_position,
            move |sample| async move {
                match &sample.owner {
                    Some(owner) => matches!(
                        tokio::time::timeout(
                            super::AUTHORITY_OPERATION_TIMEOUT,
                            super::legacy_fence::owns_realm(&checking, owner)
                        )
                        .await,
                        Ok(Ok(true))
                    ),
                    None => true,
                }
            },
            move |sample| {
                if let Some(owner) = &sample.owner {
                    if !sample.permit.as_ref().is_some_and(|permit| {
                        applying.registry.control_position_permit_is_current(permit)
                    }) {
                        return false;
                    }
                    super::control_position::publish(
                        &applying,
                        owner,
                        &sample.realm,
                        Some(sample.position),
                    );
                }
                true
            },
        )
        .await;
    }
    pub(super) async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
        loop {
            if self.queue.peer_close.is_cancelled() {
                return None;
            }
            let raw = self.queue.raw.clone();
            let activity = async {
                match &raw {
                    Some(raw) => {
                        let notified = raw.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        if let Some(at) = raw.take_activity() {
                            return Some(at);
                        }
                        notified.await;
                        raw.take_activity()
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                _ = self.state.restart.cancelled() => return None,
                _ = self.queue.closed.cancelled() => return None,
                activity = activity => {
                    if let Some(at) = activity { self.idle.activity(at); }
                }
                _ = tokio::time::sleep_until(self.idle.deadline) => {
                    if let Some(raw) = &raw {
                        if let Some(at) = raw.take_activity() { self.idle.activity(at); }
                        if Instant::now() < self.idle.deadline { continue; }
                        if self.idle.probing && !raw.retire_if_quiet() { continue; }
                    }
                    if self.idle.expired(Instant::now()) {
                        self.queue.terminal(Terminal::Abort);
                        return None;
                    }
                    if !send(self, Message::Ping(bytes::Bytes::new()), None).await {
                        return None;
                    }
                }
                _ = tokio::time::sleep_until(self.next_position), if self.sample.is_some() => self.apply_position().await,
                input = async {
                    tokio::select! {
                        event = next_assignment(self.assignments.as_mut()) => SocketInput::Assignment(event),
                        message = self.incoming.next() => SocketInput::Transport(message),
                    }
                } => {
                    let message = match input {
                        SocketInput::Assignment(Some(received)) => {
                            if let Some(assignments) = self.assignments.as_mut() && !assignments.accept(received, &self.queue, &self.state) { return None; }
                            tokio::task::yield_now().await;
                            continue;
                        }
                        SocketInput::Assignment(None) => return None,
                        SocketInput::Transport(message) => message,
                    };
                    if matches!(message, Some(Ok(Message::Close(_)))) {
                        self.sample = None;
                        self.queue.peer_closed();
                        return message;
                    }
                    if self.queue.raw.is_none() && matches!(message, Some(Ok(_))) { self.idle.activity(Instant::now()); }
                    // Application data uses the same decoder and rate accounting for both opcodes.
                    let message = message.map(|result| result.map(|message| match message {
                        Message::Text(text) => Message::Binary(text.as_bytes().to_vec().into()),
                        other => other,
                    }));
                    let Some(Ok(Message::Binary(bytes))) = message.as_ref() else { return message; };
                    if is_heartbeat(bytes) && self.rate.sample(Instant::now()) {
                        self.queue.terminal(Terminal::Close(1008, String::new())); return None;
                    }
                    return message;
                }
            }
        }
    }
}
/// The pending value stays in socket-owned storage across the cancellable authority wait.
/// Only a completed check may discard it; only a committed application advances cadence.
async fn commit_position<F, C, A>(
    pending: &mut Option<PositionSample>,
    next: &mut Instant,
    check: C,
    apply: A,
) where
    F: std::future::Future<Output = bool>,
    C: FnOnce(PositionSample) -> F,
    A: FnOnce(PositionSample) -> bool,
{
    if Instant::now() < *next {
        return;
    }
    let Some(sample) = pending.as_ref().cloned() else {
        return;
    };
    let valid = !sample.link.is_closed() && check(sample.clone()).await;
    if !pending
        .as_ref()
        .is_some_and(|latest| latest.generation == sample.generation)
    {
        return;
    }
    // Cancellation before this point leaves both the retained sample and deadline untouched.
    pending.take();
    if valid && !sample.link.is_closed() && apply(sample) {
        *next = Instant::now() + POSITION_INTERVAL;
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        self.queue.pending.lock().done = true;
        self.queue.budget.changed.notify_waiters();
    }
}

pub(super) async fn send(
    socket: &mut WebSocket,
    message: Message,
    owner: Option<&PeerLink>,
) -> bool {
    send_outgoing(socket, Outgoing::Packet(message), owner).await
}

pub(super) async fn send_outgoing(
    socket: &mut WebSocket,
    outgoing: Outgoing,
    owner: Option<&PeerLink>,
) -> bool {
    let credit = socket.accepted_credit.take();
    if socket.queue.peer_close.is_cancelled() {
        return false;
    }
    let (message, assignment, pulse_admission, island_token_fence, permit) = match outgoing {
        Outgoing::Kick(message) => {
            socket.queue.terminal(Terminal::Kick(message));
            return !socket.queue.peer_close.is_cancelled();
        }
        Outgoing::Packet(message) => (message, false, None, None, None),
        Outgoing::Assignment { message, stamp } => (message, true, stamp, None, None),
        Outgoing::ConfiguredAssignment {
            message,
            stamp,
            token_fence,
            permit,
        } => (message, true, Some(stamp), Some(token_fence), Some(*permit)),
    };
    if let Message::Close(frame) = &message {
        socket.queue.terminal(Terminal::Close(
            frame.as_ref().map_or(1000, |frame| frame.code),
            frame
                .as_ref()
                .map_or_else(String::new, |frame| frame.reason.to_string()),
        ));
        return !socket.queue.peer_close.is_cancelled();
    }
    let fence_bound = island_token_fence.is_some();
    let frame = Frame {
        message,
        credit,
        owner: owner.cloned(),
        delivery: assignment.then_some((Some(true), true)),
        assignment,
        pulse_admission,
        island_token_fence,
        permit,
        fence_bound,
    };
    enqueue(
        &socket.queue,
        &socket.state,
        frame,
        socket.assignments.as_mut(),
    )
    .await
}

async fn enqueue(
    queue: &Arc<Queue>,
    state: &AppState,
    frame: Frame,
    mut assignments: Option<&mut Assignments>,
) -> bool {
    let owner = frame.owner.clone();
    let owner = owner.as_ref();
    let mut frame = frame;
    loop {
        let changed = queue.budget.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let deadline = {
            let mut pending = queue.pending.lock();
            if state.restart.is_cancelled()
                || pending.terminal.is_some()
                || pending.done
                || pending.write_phase == WritePhase::Retired
                || queue.peer_close.is_cancelled()
                || queue.closed.is_cancelled()
            {
                return false;
            }
            if pending.owner.as_ref().is_some_and(PeerLink::was_kicked) {
                drop(pending);
                queue.terminal(Terminal::Kick(kick_message()));
                return false;
            }
            if queue.budget.full_expired(Instant::now()) {
                drop(pending);
                queue.terminal(Terminal::Close(
                    1013,
                    "Island assignment dropped; reconnect".into(),
                ));
                return false;
            }
            if owner.is_some_and(PeerLink::is_closed) {
                if owner.is_some_and(PeerLink::was_kicked) {
                    drop(pending);
                    queue.terminal(Terminal::Kick(kick_message()));
                }
                return false;
            }
            if let Some(owner) = owner {
                pending.owner = Some(owner.clone());
            }
            match pending.push(frame, &queue.budget) {
                Ok(()) => {
                    queue.budget.changed.notify_waiters();
                    return true;
                }
                Err(held) => frame = held,
            }
            let Some(deadline) = queue.budget.deadline() else {
                continue;
            };
            deadline
        };
        if let Some(assignments) = assignments.as_deref_mut() {
            match assignments.progress(queue, state) {
                Ok(true) => {
                    // Hand off one accepted item, then let the physical writer release its credit.
                    tokio::task::yield_now().await;
                    continue;
                }
                Ok(false) => {}
                Err(()) => return false,
            }
        }
        tokio::select! {
            _ = state.restart.cancelled() => return false,
            _ = queue.closed.cancelled() => return false,
            _ = async { if let Some(owner) = owner { owner.cancelled().await } else { std::future::pending().await } } => {
                if owner.is_some_and(PeerLink::was_kicked) { queue.terminal(Terminal::Kick(kick_message())); }
                return false;
            },
            _ = changed => {},
            _ = tokio::time::sleep_until(deadline) => {
                let full = queue.budget.full_expired(Instant::now());
                if full { queue.terminal(Terminal::Close(1013, "Island assignment dropped; reconnect".into())); return false; }
            }
        }
    }
}

async fn writer<S: Sink<Message> + Unpin>(
    mut sink: S,
    queue: Arc<Queue>,
    state: AppState,
    permit: impl Into<Arc<OwnedSemaphorePermit>>,
) {
    let _permit = permit.into();
    loop {
        let changed = queue.budget.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let peer_close = {
            let mut pending = queue.pending.lock();
            if queue.peer_close.is_cancelled() {
                let clean = pending.write_phase == WritePhase::Clean;
                pending.write_phase = WritePhase::Retired;
                Some(clean)
            } else {
                None
            }
        };
        if let Some(clean) = peer_close {
            // A clean writer has no started frame to drain. A cancelled
            // readiness or authority wait can also leave this phase clean;
            // flush the parser's automatic reply within the write deadline.
            if clean
                && tokio::time::timeout(WRITE_DEADLINE, sink.flush())
                    .await
                    .is_err()
            {
                state.feed.on_socket_write_timeout();
            }
            break;
        }
        let (frame, terminal, done) = {
            let mut pending = queue.pending.lock();
            if queue.peer_close.is_cancelled() {
                continue;
            }
            if pending.owner.as_ref().is_some_and(PeerLink::was_kicked)
                && !matches!(pending.terminal, Some(Terminal::Kick(_)))
            {
                pending.terminal = Some(Terminal::Kick(kick_message()));
            }
            if state.restart.is_cancelled() && !matches!(pending.terminal, Some(Terminal::Kick(_)))
            {
                pending.terminal = Some(Terminal::Close(1012, String::new()));
            }
            if queue.budget.full_expired(Instant::now()) && pending.terminal.is_none() {
                pending.terminal = Some(Terminal::Close(
                    1013,
                    "Island assignment dropped; reconnect".into(),
                ));
            }
            let terminal = pending.terminal.take();
            let frame = if terminal.is_none() {
                pending.pop()
            } else {
                pending.frames.clear();
                None
            };
            (frame, terminal, pending.done)
        };
        if frame.is_some() || terminal.is_some() {
            queue.budget.changed.notify_waiters();
        }
        if let Some(terminal) = terminal {
            if matches!(terminal, Terminal::Abort) {
                break;
            }
            if let Terminal::Kick(message) = terminal {
                if !coordinated_write(&mut sink, message, &queue, &state.feed).await {
                    if queue.clean_peer_close() {
                        continue;
                    }
                    break;
                }
                let _ =
                    coordinated_write(&mut sink, Message::Close(None), &queue, &state.feed).await;
            } else if let Terminal::Close(code, reason) = terminal {
                if code == 1013 {
                    state.feed.on_dropped_close();
                }
                let _ = coordinated_write(
                    &mut sink,
                    Message::Close(Some(CloseFrame {
                        code,
                        reason: reason.into(),
                    })),
                    &queue,
                    &state.feed,
                )
                .await;
            }
            if queue.clean_peer_close() {
                continue;
            }
            break;
        }
        if let Some(frame) = frame {
            match write_frame(&mut sink, &frame, &queue, &state).await {
                FrameWrite::Dropped => {
                    if let Some(owner) = &frame.owner {
                        owner.assignment_cleared();
                    }
                    if let Some(stamp) = &frame.pulse_admission {
                        state
                            .gatekeeper
                            .announce_session(&stamp.wallet, &stamp.session);
                    }
                    continue;
                }
                FrameWrite::Retired => {
                    if queue.clean_peer_close() {
                        continue;
                    }
                    break;
                }
                FrameWrite::Written => {}
            }
            if let Some((assigned, metric)) = frame.delivery
                && let Some(owner) = frame.owner.as_ref().filter(|owner| {
                    !owner.is_closed()
                        && (!frame.fence_bound
                            || frame.permit.as_ref().is_some_and(|permit| {
                                state.registry.control_position_permit_is_current(permit)
                            }))
                })
            {
                match assigned {
                    Some(true) => owner.assignment_sent(),
                    Some(false) => owner.assignment_cleared(),
                    None => {}
                }
                if metric {
                    state.feed.on_socket_assignment_written();
                }
            }
        } else if done {
            let _ = coordinated_write(&mut sink, Message::Close(None), &queue, &state.feed).await;
            if queue.clean_peer_close() {
                continue;
            }
            break;
        } else {
            tokio::select! {
                _ = changed => {},
                _ = state.restart.cancelled() => {},
                _ = async {
                    if let Some(deadline) = queue.budget.deadline() {
                        tokio::time::sleep_until(deadline).await;
                    } else { std::future::pending::<()>().await; }
                } => {},
            }
        }
    }
    queue.retire();
    queue.pending.lock().frames.clear();
    queue.closed.cancel();
    queue.budget.changed.notify_waiters();
}

enum FrameWrite {
    Written,
    Dropped,
    Retired,
}

async fn frame_authorized(frame: &Frame, state: &AppState) -> bool {
    let Some(stamp) = frame.pulse_admission.as_ref() else {
        return !frame.fence_bound;
    };
    if !frame.assignment
        || if frame.fence_bound {
            !frame
                .permit
                .as_ref()
                .is_some_and(|permit| permit.matches_identity(&stamp.wallet, &stamp.session))
        } else {
            frame
                .owner
                .as_ref()
                .is_none_or(|owner| owner.session != stamp.session)
        }
    {
        return false;
    }
    matches!(
        tokio::time::timeout(super::AUTHORITY_OPERATION_TIMEOUT, async {
            match (frame.island_token_fence.as_ref(), frame.fence_bound) {
                (Some(fence), true) => {
                    state.gatekeeper.verify_island_stamp(stamp).await
                        && state
                            .gatekeeper
                            .island_fenced_stamp_ready_sql(stamp, fence, None)
                            .await
                }
                (None, false) => state.gatekeeper.verify_island_stamp(stamp).await,
                _ => false,
            }
        })
        .await,
        Ok(true)
    )
}

async fn write_frame<S: Sink<Message> + Unpin>(
    sink: &mut S,
    frame: &Frame,
    queue: &Queue,
    state: &AppState,
) -> FrameWrite {
    let operation = async {
        let physical_deadline = Instant::now() + WRITE_DEADLINE;
        match tokio::time::timeout_at(
            physical_deadline,
            futures::future::poll_fn(|cx| Pin::new(&mut *sink).poll_ready(cx)),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return FrameWrite::Retired,
            Err(_) => {
                state.feed.on_socket_write_timeout();
                return FrameWrite::Retired;
            }
        }
        // Remote authorization has its own bounded budget; its time is
        // excluded from the remaining readiness-and-flush budget.
        let remaining = physical_deadline.saturating_duration_since(Instant::now());
        // Readiness may have waited for earlier transport bytes. Obtain fresh
        // remote evidence afterward, with no local lock held across that wait.
        if !frame_authorized(frame, state).await {
            return FrameWrite::Dropped;
        }
        let generation = if let Some(stamp) = frame.pulse_admission.as_ref() {
            match state.gatekeeper.generation_grant(stamp).await {
                Ok(grant) => grant,
                Err(_) => return FrameWrite::Dropped,
            }
        } else {
            None
        };
        // Reading can queue an automatic control reply during authorization.
        // If readiness was lost, discard this unstarted frame; only assignment
        // frames have a reconciliation retry. Never loop remote authorization.
        match futures::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut *sink).poll_ready(cx))).await
        {
            Poll::Ready(Ok(())) => {}
            Poll::Pending => return FrameWrite::Dropped,
            Poll::Ready(Err(_)) => return FrameWrite::Retired,
        }
        let mut result = FrameWrite::Dropped;
        let mut start = || {
            let mut pending = queue.pending.lock();
            if queue.peer_close.is_cancelled()
                || pending.write_phase != WritePhase::Clean
                || pending.terminal.is_some()
                || state.restart.is_cancelled()
            {
                return;
            }
            if generation.as_ref().is_some_and(|grant| {
                frame
                    .pulse_admission
                    .as_ref()
                    .is_none_or(|stamp| !grant.consume(stamp))
            }) {
                return;
            }
            pending.write_phase = WritePhase::Active;
            result = if Pin::new(&mut *sink)
                .start_send(frame.message.clone())
                .is_ok()
            {
                if frame.fence_bound
                    && let Some(stamp) = frame.pulse_admission.as_ref()
                {
                    state.enforcement.set_island(
                        &stamp.wallet,
                        &crate::rooms::island_room_name(&stamp.cluster_id),
                    );
                }
                FrameWrite::Written
            } else {
                FrameWrite::Retired
            };
        };
        // The registry and mailbox guards exclude replacement, demotion, kick
        // and close until the underlying synchronous start_send has returned.
        if frame.fence_bound {
            if let Some(permit) = frame.permit.as_ref() {
                state.registry.with_control_position_permit(permit, start);
            }
        } else if let Some(owner) = frame.owner.as_ref() {
            if let Some(stamp) = frame.pulse_admission.as_ref() {
                state
                    .registry
                    .with_session_link(&stamp.wallet, owner, start);
            } else {
                owner.while_open(start);
            }
        } else {
            start();
        }
        if !matches!(result, FrameWrite::Written) {
            return result;
        }
        match tokio::time::timeout(remaining, sink.flush()).await {
            Ok(Ok(())) => FrameWrite::Written,
            Ok(Err(_)) => FrameWrite::Retired,
            Err(_) => {
                state.feed.on_socket_write_timeout();
                FrameWrite::Retired
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = queue.peer_close.cancelled() => FrameWrite::Dropped,
        _ = async {
            if let Some(owner) = &frame.owner { owner.cancelled().await }
            else { std::future::pending().await }
        } => FrameWrite::Dropped,
        result = operation => result,
    };
    let mut pending = queue.pending.lock();
    if matches!(result, FrameWrite::Written) && pending.write_phase == WritePhase::Active {
        pending.write_phase = WritePhase::Clean;
        FrameWrite::Written
    } else if pending.write_phase != WritePhase::Clean || matches!(result, FrameWrite::Retired) {
        pending.write_phase = WritePhase::Retired;
        queue.retire();
        FrameWrite::Retired
    } else {
        FrameWrite::Dropped
    }
}

async fn coordinated_write<S: Sink<Message> + Unpin>(
    sink: &mut S,
    message: Message,
    queue: &Queue,
    feed: &FeedCache,
) -> bool {
    {
        let mut pending = queue.pending.lock();
        // Publication and admission to the physical send share this lock. No
        // mutex is held while polling the sink or waiting for cancellation.
        if queue.peer_close.is_cancelled() || pending.write_phase != WritePhase::Clean {
            return false;
        }
        pending.write_phase = WritePhase::Active;
    }
    let success = tokio::select! {
        biased;
        _ = queue.peer_close.cancelled() => false,
        success = write(sink, message, None, feed) => success,
    };
    let mut pending = queue.pending.lock();
    if success && pending.write_phase == WritePhase::Active {
        pending.write_phase = WritePhase::Clean;
        true
    } else {
        pending.write_phase = WritePhase::Retired;
        queue.retire();
        false
    }
}

#[derive(Default)]
struct HeartbeatRate {
    recent: VecDeque<Instant>,
    excess_since: Option<Instant>,
}
impl HeartbeatRate {
    /// Rolling one-second window. Any sample with at most20 in-window resets excess continuity.
    fn sample(&mut self, now: Instant) -> bool {
        while self
            .recent
            .front()
            .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(1))
        {
            self.recent.pop_front();
        }
        if self.recent.len() == 21 {
            self.recent.pop_front();
        }
        self.recent.push_back(now);
        if self.recent.len() > 20 {
            now.duration_since(*self.excess_since.get_or_insert(now)) >= Duration::from_secs(10)
        } else {
            self.excess_since = None;
            false
        }
    }
}
fn is_heartbeat(bytes: &[u8]) -> bool {
    use crate::protocol::archipelago::archipelago::client_packet;
    super::legacy_decode::decode(bytes)
        .is_ok_and(|packet| matches!(packet.message, Some(client_packet::Message::Heartbeat(_))))
}

fn kick_message() -> Message {
    Message::Binary(super::craft(super::kicked_packet()).into())
}

#[allow(clippy::indexing_slicing, clippy::expect_used, reason = "test support")]
#[cfg(test)]
mod bounds_tests {
    use super::*;
    use crate::archipelago::registry::{PeersRegistry, SocketEvent};
    use std::pin::Pin;
    use std::task::{Context, Poll};
    struct Recorder {
        frames: Arc<Mutex<Vec<Message>>>,
        flush: bool,
    }
    impl Sink<Message> for Recorder {
        type Error = ();
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Ready(Ok(()))
        }
        fn start_send(self: Pin<&mut Self>, frame: Message) -> Result<(), ()> {
            self.frames.lock().push(frame);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            if self.flush {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ()>> {
            self.poll_flush(cx)
        }
    }
    async fn state() -> AppState {
        crate::archipelago::test_support::state_over(
            crate::archipelago::Settings::for_tests(),
            Arc::new(crate::gatekeeper::bus::DisabledBus),
        )
        .await
    }
    #[derive(Default)]
    struct WireProbe {
        ready: bool,
        flushed: bool,
        fail: bool,
        bytes: Vec<u8>,
        flushes: usize,
        closes: usize,
        messages: Vec<Message>,
        readiness_polls: usize,
    }
    struct Probe(Arc<Mutex<WireProbe>>);
    impl futures::Stream for Probe {
        type Item = Result<Message, ()>;
        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Pending
        }
    }
    impl Sink<Message> for Probe {
        type Error = ();
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            let mut wire = self.0.lock();
            wire.readiness_polls += 1;
            if wire.ready {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), ()> {
            // Expose a physical frame prefix. A later flush would drain the secret.
            let mut wire = self.0.lock();
            wire.messages.push(message);
            wire.bytes.extend_from_slice(&[0x82, 6]);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            let mut wire = self.0.lock();
            wire.flushes += 1;
            if wire.fail {
                return Poll::Ready(Err(()));
            }
            if !wire.flushed {
                return Poll::Pending;
            }
            if wire.bytes.last() == Some(&6) {
                wire.bytes.extend_from_slice(b"secret");
            }
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ()>> {
            self.0.lock().closes += 1;
            self.poll_flush(cx)
        }
    }

    #[tokio::test]
    async fn blocked_direct_output_keeps_original_stamp_while_servicing_full_mailbox() {
        use crate::gatekeeper::admission::cluster::{
            fence::PulseAdmissionStamp, peer_state::ClusterPeerState, subscriber::ClusterSubscriber,
        };
        use crate::gatekeeper::bus::InProcessBus;
        use crate::protocol::archipelago::archipelago::IslandChangedMessage;
        use crate::protocol::pulse::decentraland::pulse::PeerClusterSnapshot;
        use prost::Message as _;
        for revoke in [false, true] {
            let selected = Arc::new(Mutex::new(PeerClusterSnapshot {
                selected_origin: 1,
                selected_identity: Some(1),
                assignment_state: 1,
                wallet: "0x1111111111111111111111111111111111111111".into(),
                session: "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                cluster_id: "current".into(),
                realm: "realm".into(),
                source_incarnation: "source".into(),
                assignment_version: 1,
                token_not_before: Some(0),
                pass: 1,
                pending_takeovers: vec![],
            }));
            let bus = Arc::new(InProcessBus::new());
            let response = selected.clone();
            bus.respond_to_requests(Arc::new(move |_, _| Ok(response.lock().encode_to_vec())));
            let state = crate::archipelago::test_support::state_over(
                crate::archipelago::Settings::for_tests(),
                bus.clone(),
            )
            .await;
            let subscriber = ClusterSubscriber::new(
                bus,
                Arc::new(crate::archipelago::test_support::OpenGateway),
                Arc::new(ClusterPeerState::default()),
                Default::default(),
            );
            state
                .gatekeeper
                .attach_island_subscriber_for_tests(&subscriber);
            let before = selected.lock().clone();
            let queue = Arc::new(Queue::default());
            let (owner, events, _) = state.registry.on_peer_connected_with_budget(
                &before.wallet,
                &before.session,
                queue.budget.clone(),
            );
            queue.pending.lock().owner = Some(owner.clone());
            let mut assignments = Assignments::new(owner.clone(), events, false);
            for index in 0..64 {
                let payload = IslandChangedMessage {
                    island_id: format!("accepted-{index}"),
                    ..Default::default()
                }
                .encode_to_vec();
                assert!(owner.send(SocketEvent::IslandChanged(payload, None)));
            }
            let mut direct = frame(Some(owner.clone()), true);
            direct.message = Message::Binary(vec![9].into());
            direct.pulse_admission = PulseAdmissionStamp::from_snapshot(&before, 0);
            let mut admitting = Box::pin(enqueue(&queue, &state, direct, Some(&mut assignments)));
            assert!(futures::poll!(&mut admitting).is_pending());
            assert_eq!(
                queue.pending.lock().frames.len(),
                1,
                "one-item handoff before yielding"
            );
            assert!(
                queue.budget.reserve().is_none(),
                "no implicit65th accepted item"
            );
            if revoke {
                selected.lock().assignment_version += 1;
            }
            let wire = Arc::new(Mutex::new(WireProbe {
                ready: true,
                flushed: true,
                ..Default::default()
            }));
            let (sink, _reader) = SharedTransport::pair(Probe(wire.clone()));
            let mut writing = Box::pin(writer(
                sink,
                queue.clone(),
                state.clone(),
                Arc::new(tokio::sync::Semaphore::new(1))
                    .acquire_owned()
                    .await
                    .unwrap(),
            ));
            tokio::select! {
                accepted = &mut admitting => assert!(accepted),
                _ = &mut writing => panic!("writer ended while direct output waited for a credit"),
            }
            drop(admitting);
            while assignments.progress(&queue, &state).unwrap() {}
            queue.pending.lock().done = true;
            writing.await;
            assert_eq!(
                wire.lock().messages.iter().any(
                    |message| matches!(message, Message::Binary(bytes) if bytes.as_ref() == [9])
                ),
                !revoke,
                "mailbox progress must not replace the direct frame's original stamp"
            );
        }
    }

    #[tokio::test]
    async fn physical_readiness_rechecks_selected_credentials_and_keeps_signaling_live() {
        use crate::gatekeeper::admission::cluster::{
            fence::PulseAdmissionStamp, peer_state::ClusterPeerState, subscriber::ClusterSubscriber,
        };
        use crate::gatekeeper::bus::InProcessBus;
        use crate::protocol::pulse::decentraland::pulse::PeerClusterSnapshot;
        use prost::Message as _;
        for change in [
            "identity",
            "version",
            "source",
            "floor",
            "session",
            "origin",
            "readiness-lost",
            "replacement",
            "closed",
            "unchanged",
        ] {
            let selected = Arc::new(Mutex::new(PeerClusterSnapshot {
                selected_origin: 1,
                selected_identity: Some(1),
                assignment_state: 1,
                wallet: "0x1111111111111111111111111111111111111111".into(),
                session: "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                cluster_id: "current".into(),
                realm: "realm".into(),
                source_incarnation: "source".into(),
                assignment_version: 1,
                token_not_before: Some(0),
                pass: 1,
                pending_takeovers: vec![],
            }));
            let bus = Arc::new(InProcessBus::new());
            let response = selected.clone();
            bus.respond_to_requests(Arc::new(move |_, _| Ok(response.lock().encode_to_vec())));
            let state = crate::archipelago::test_support::state_over(
                crate::archipelago::Settings::for_tests(),
                bus.clone(),
            )
            .await;
            let subscriber = ClusterSubscriber::new(
                bus.clone(),
                Arc::new(crate::archipelago::test_support::OpenGateway),
                Arc::new(ClusterPeerState::default()),
                Default::default(),
            );
            state
                .gatekeeper
                .attach_island_subscriber_for_tests(&subscriber);
            let before = selected.lock().clone();
            let (owner, _events, _) = state
                .registry
                .on_peer_connected(&before.wallet, &before.session);
            owner.assignment_sent();
            let queue = Arc::new(Queue::default());
            let mut credential = frame(Some(owner.clone()), true);
            credential.pulse_admission = PulseAdmissionStamp::from_snapshot(&before, 0);
            queue
                .pending
                .lock()
                .push(credential, &queue.budget)
                .unwrap_or_else(|_| panic!("space"));
            let wire = Arc::new(Mutex::new(WireProbe {
                flushed: true,
                ..Default::default()
            }));
            if change == "readiness-lost" {
                let held = wire.clone();
                let response = selected.clone();
                bus.respond_to_requests(Arc::new(move |_, _| {
                    held.lock().ready = false;
                    Ok(response.lock().encode_to_vec())
                }));
            }
            let (sink, _incoming) = SharedTransport::pair(Probe(wire.clone()));
            let mut job = Box::pin(writer(
                sink,
                queue.clone(),
                state.clone(),
                Arc::new(tokio::sync::Semaphore::new(1))
                    .acquire_owned()
                    .await
                    .unwrap(),
            ));
            assert!(futures::poll!(&mut job).is_pending());
            assert!(wire.lock().bytes.is_empty());
            let mut replacement = None;
            match change {
                "identity" => selected.lock().selected_identity = Some(2),
                "version" => selected.lock().assignment_version += 1,
                "source" => selected.lock().source_incarnation = "next".into(),
                "floor" => selected.lock().token_not_before = Some(1),
                "session" => {
                    selected.lock().session = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()
                }
                "origin" => selected.lock().selected_origin = 2,
                "replacement" => {
                    replacement = Some(
                        state
                            .registry
                            .on_peer_connected(&before.wallet, &before.session),
                    )
                }
                "closed" => owner.close(),
                _ => {}
            }
            if change == "version" {
                let mut fresh = frame(Some(owner.clone()), true);
                fresh.message = Message::Binary(vec![2].into());
                fresh.pulse_admission = PulseAdmissionStamp::from_snapshot(&selected.lock(), 0);
                assert!(queue.pending.lock().push(fresh, &queue.budget).is_ok());
            }
            wire.lock().ready = true;
            assert!(futures::poll!(&mut job).is_pending());
            assert_eq!(
                !wire.lock().bytes.is_empty(),
                matches!(change, "unchanged" | "version"),
                "{change}"
            );
            if change == "version" {
                assert_eq!(wire.lock().messages, vec![Message::Binary(vec![2].into())]);
            }
            if !matches!(change, "unchanged" | "version") {
                assert!(owner.needs_assignment() || owner.is_closed());
                assert!(
                    !queue.closed.is_cancelled(),
                    "stale unstarted frame preserves signaling"
                );
            }
            if matches!(change, "identity" | "source" | "readiness-lost") {
                if change == "readiness-lost" {
                    wire.lock().ready = true;
                    let response = selected.clone();
                    bus.respond_to_requests(Arc::new(move |_, _| {
                        Ok(response.lock().encode_to_vec())
                    }));
                }
                let mut fresh = frame(Some(owner.clone()), true);
                fresh.pulse_admission = PulseAdmissionStamp::from_snapshot(&selected.lock(), 0);
                queue
                    .pending
                    .lock()
                    .push(fresh, &queue.budget)
                    .unwrap_or_else(|_| panic!("space"));
                queue.budget.changed.notify_waiters();
                assert!(futures::poll!(&mut job).is_pending());
                assert_eq!(wire.lock().bytes, b"\x82\x06secret");
                assert!(!owner.needs_assignment());
            }
            queue.peer_closed();
            job.await;
            drop(replacement);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn peer_close_drains_only_clean_readiness_and_never_partial_frames() {
        for (split, ready) in [(false, false), (true, false), (false, true)] {
            let state = state().await;
            let queue = Arc::new(Queue::default());
            queue
                .pending
                .lock()
                .push(frame(None, false), &queue.budget)
                .unwrap_or_else(|_| panic!("space"));
            let wire = Arc::new(Mutex::new(WireProbe {
                ready,
                ..Default::default()
            }));
            let permits = Arc::new(tokio::sync::Semaphore::new(1));
            let permit = permits.clone().acquire_owned().await.unwrap();
            let sink = Probe(wire.clone());
            let mut writing: Pin<Box<dyn std::future::Future<Output = ()>>> = if split {
                let (sink, _read) = sink.split();
                Box::pin(writer(sink, queue.clone(), state.clone(), permit))
            } else {
                let (sink, _read) = SharedTransport::pair(sink);
                Box::pin(writer(sink, queue.clone(), state.clone(), permit))
            };
            let at = Instant::now();
            assert!(futures::poll!(&mut writing).is_pending());
            assert_eq!(permits.available_permits(), 0);
            let flushes = wire.lock().flushes;
            queue.peer_closed();
            // Even a now-writable transport must not drain a retained credential.
            {
                let mut wire = wire.lock();
                wire.ready = true;
                wire.flushed = true;
            }
            writing.await;
            assert_eq!(
                Instant::now(),
                at,
                "peer cancellation must beat the write deadline"
            );
            let wire = wire.lock();
            assert_eq!(wire.bytes, if ready { vec![0x82, 6] } else { vec![] });
            assert_eq!(wire.flushes, flushes + usize::from(!split && !ready));
            assert_eq!(wire.closes, 0);
            assert_eq!(state.feed.socket_write_timeout_count(), 0);
            assert_eq!(permits.available_permits(), 1);
            assert!(queue.closed.is_cancelled());
        }
    }

    #[tokio::test]
    async fn owner_kick_sends_terminal_only_from_a_clean_frame_boundary() {
        for held_flush in [false, true] {
            let state = state().await;
            let queue = Arc::new(Queue::default());
            let (owner, _events, _) = state.registry.on_peer_connected("wallet", "session");
            {
                let mut pending = queue.pending.lock();
                pending.owner = Some(owner.clone());
                assert!(
                    pending
                        .push(frame(Some(owner.clone()), true), &queue.budget)
                        .is_ok()
                );
            }
            let wire = Arc::new(Mutex::new(WireProbe {
                ready: true,
                flushed: !held_flush,
                ..Default::default()
            }));
            let (sink, _incoming) = SharedTransport::pair(Probe(wire.clone()));
            let permits = Arc::new(tokio::sync::Semaphore::new(1));
            let mut job = Box::pin(writer(
                sink,
                queue.clone(),
                state,
                permits.clone().acquire_owned().await.unwrap(),
            ));
            assert!(futures::poll!(&mut job).is_pending());
            assert_eq!(wire.lock().messages.len(), 1);
            let flushes = wire.lock().flushes;
            owner.send(SocketEvent::Kicked);
            queue.budget.changed.notify_waiters();
            wire.lock().flushed = true;
            job.await;
            let wire = wire.lock();
            if held_flush {
                // A terminal packet would flush the retained credential first.
                assert_eq!(wire.bytes, [0x82, 6]);
                assert_eq!(wire.flushes, flushes);
                assert_eq!(wire.messages.len(), 1);
            } else {
                assert_eq!(wire.messages.len(), 3);
                assert_eq!(wire.messages[1], kick_message());
                assert!(matches!(wire.messages[2], Message::Close(None)));
            }
            assert_eq!(wire.closes, 0);
            assert!(queue.closed.is_cancelled());
            assert_eq!(permits.available_permits(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn clean_peer_close_discards_queue_and_preempts_kick_restart_without_start_send() {
        let state = state().await;
        let queue = Arc::new(Queue::default());
        let (owner, _events, _) = state.registry.on_peer_connected("wallet", "session");
        {
            let mut pending = queue.pending.lock();
            pending.owner = Some(owner.clone());
            pending
                .push(frame(Some(owner.clone()), true), &queue.budget)
                .unwrap_or_else(|_| panic!("space"));
        }
        queue.terminal(Terminal::Kick(kick_message()));
        queue.peer_closed();
        owner.send(SocketEvent::Kicked);
        state.restart.cancel();
        queue.terminal(Terminal::Close(1012, String::new()));
        let wire = Arc::new(Mutex::new(WireProbe {
            ready: true,
            flushed: true,
            ..Default::default()
        }));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        writer(
            Probe(wire.clone()),
            queue.clone(),
            state,
            permits.clone().acquire_owned().await.unwrap(),
        )
        .await;
        let wire = wire.lock();
        assert!(wire.bytes.is_empty());
        assert_eq!(wire.flushes, 1);
        assert_eq!(wire.closes, 0);
        assert!(queue.pending.lock().frames.is_empty());
        assert_eq!(permits.available_permits(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_clean_control_flush_releases_permit_once_at_existing_deadline() {
        let state = state().await;
        let queue = Arc::new(Queue::default());
        queue.peer_closed();
        let wire = Arc::new(Mutex::new(WireProbe::default()));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let at = Instant::now();
        let mut job = Box::pin(writer(
            Probe(wire.clone()),
            queue.clone(),
            state.clone(),
            permits.clone().acquire_owned().await.unwrap(),
        ));
        assert!(futures::poll!(&mut job).is_pending());
        assert_eq!(permits.available_permits(), 0);
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(futures::poll!(&mut job).is_pending());
        assert_eq!(permits.available_permits(), 0);
        tokio::time::advance(Duration::from_secs(1)).await;
        job.await;
        assert_eq!(Instant::now() - at, WRITE_DEADLINE);
        assert!(wire.lock().bytes.is_empty());
        assert_eq!(wire.lock().closes, 0);
        assert_eq!(state.feed.socket_write_timeout_count(), 1);
        assert_eq!(permits.available_permits(), 1);
        assert!(queue.closed.is_cancelled());
    }

    #[tokio::test]
    async fn peer_close_wakes_idle_production_writer_without_a_lost_notification() {
        let state = state().await;
        let queue = Arc::new(Queue::default());
        let wire = Arc::new(Mutex::new(WireProbe {
            flushed: true,
            ..Default::default()
        }));
        let permit = Arc::new(tokio::sync::Semaphore::new(1))
            .acquire_owned()
            .await
            .unwrap();
        let job = tokio::spawn(writer(Probe(wire.clone()), queue.clone(), state, permit));
        tokio::task::yield_now().await;
        queue.peer_closed();
        tokio::time::timeout(Duration::from_secs(1), job)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(wire.lock().flushes, 1);
        assert!(wire.lock().bytes.is_empty());
    }

    struct HeldAuthority {
        bus: crate::gatekeeper::bus::InProcessBus,
        entered: tokio::sync::Semaphore,
        release: tokio::sync::Semaphore,
        reply: Vec<u8>,
    }
    #[async_trait::async_trait]
    impl crate::gatekeeper::bus::NatsBus for HeldAuthority {
        async fn statistics_control(
            &self,
            payload: Vec<u8>,
        ) -> Result<Vec<u8>, crate::gatekeeper::bus::RequestError> {
            self.bus.statistics_control(payload).await
        }
        fn is_enabled(&self) -> bool {
            true
        }
        fn is_connected(&self) -> bool {
            true
        }
        fn is_ready(&self) -> bool {
            true
        }
        fn connect(&self) {}
        fn subscribe(
            &self,
            subject: &str,
            queue: Option<&str>,
            handler: crate::gatekeeper::bus::NatsHandler,
        ) -> crate::gatekeeper::bus::NatsSubscription {
            self.bus.subscribe(subject, queue, handler)
        }
        async fn publish(
            &self,
            subject: &str,
            payload: Vec<u8>,
        ) -> crate::gatekeeper::bus::PublishOutcome {
            self.bus.publish(subject, payload).await
        }
        async fn request(
            &self,
            _: &str,
            _: Vec<u8>,
        ) -> Result<Vec<u8>, crate::gatekeeper::bus::RequestError> {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
            Ok(self.reply.clone())
        }
    }

    #[tokio::test]
    async fn peer_close_during_production_authority_wait_never_begins_the_held_credential() {
        held_authority_replacement(true).await;
    }

    #[tokio::test]
    async fn same_session_replacement_during_fresh_authorization_never_starts_old_credential() {
        held_authority_replacement(false).await;
    }

    async fn held_authority_replacement(peer_close: bool) {
        use crate::gatekeeper::admission::cluster::{
            fence::PulseAdmissionStamp, peer_state::ClusterPeerState, subscriber::ClusterSubscriber,
        };
        use prost::Message as _;
        let snapshot = crate::protocol::pulse::decentraland::pulse::PeerClusterSnapshot {
            selected_origin: 1,
            selected_identity: Some(1),
            assignment_state: 1,
            wallet: "0x1111111111111111111111111111111111111111".into(),
            session: "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            cluster_id: "island".into(),
            realm: "realm".into(),
            source_incarnation: "source".into(),
            assignment_version: 1,
            token_not_before: Some(0),
            pass: 1,
            pending_takeovers: vec![],
        };
        let bus = Arc::new(HeldAuthority {
            bus: Default::default(),
            entered: tokio::sync::Semaphore::new(0),
            release: tokio::sync::Semaphore::new(0),
            reply: snapshot.encode_to_vec(),
        });
        let state = crate::archipelago::test_support::state_over(
            crate::archipelago::Settings::for_tests(),
            bus.clone(),
        )
        .await;
        let subscriber = ClusterSubscriber::new(
            bus.clone(),
            Arc::new(crate::archipelago::test_support::OpenGateway),
            Arc::new(ClusterPeerState::default()),
            Default::default(),
        );
        state
            .gatekeeper
            .attach_island_subscriber_for_tests(&subscriber);
        let (owner, _events, _) = state
            .registry
            .on_peer_connected(&snapshot.wallet, &snapshot.session);
        let queue = Arc::new(Queue::default());
        let mut credential = frame(Some(owner.clone()), true);
        credential.pulse_admission = PulseAdmissionStamp::from_snapshot(&snapshot, 0);
        queue
            .pending
            .lock()
            .push(credential, &queue.budget)
            .unwrap_or_else(|_| panic!("space"));
        let wire = Arc::new(Mutex::new(WireProbe {
            ready: true,
            flushed: true,
            ..Default::default()
        }));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let (sink, _incoming) = SharedTransport::pair(Probe(wire.clone()));
        let mut job = Box::pin(writer(
            sink,
            queue.clone(),
            state.clone(),
            permits.clone().acquire_owned().await.unwrap(),
        ));
        tokio::select! {
            _ = &mut job => panic!("writer ended before authority wait"),
            entered = tokio::time::timeout(Duration::from_secs(1), bus.entered.acquire()) => {
                entered.unwrap().unwrap().forget();
            }
        }
        if peer_close {
            queue.peer_closed();
            owner.close();
        }
        let (replacement, _events, _) = state
            .registry
            .on_peer_connected(&snapshot.wallet, &snapshot.session);
        state
            .registry
            .on_peer_disconnected(&snapshot.wallet, &snapshot.session, owner.id);
        if !peer_close {
            // An unchanged remote answer cannot authorize the replaced local
            // generation, even before the old handler receives its kick.
            assert!(!owner.is_closed());
            bus.release.add_permits(1);
            assert!(futures::poll!(&mut job).is_pending());
            assert!(wire.lock().bytes.is_empty());
            assert!(!queue.closed.is_cancelled());
            queue.peer_closed();
        }
        // Peer Close cancels unreleased authority without waiting for its timeout.
        tokio::time::timeout(Duration::from_secs(1), job)
            .await
            .unwrap();
        bus.release.add_permits(1);
        assert!(wire.lock().bytes.is_empty());
        assert_eq!(wire.lock().flushes, 1);
        assert_eq!(
            state
                .registry
                .peer_link(&snapshot.wallet, &snapshot.session)
                .unwrap()
                .id,
            replacement.id
        );
        assert_eq!(permits.available_permits(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_send_can_echo_but_failed_or_timed_out_sends_never_salvage() {
        for outcome in ["complete", "failure", "timeout"] {
            let state = state().await;
            let queue = Arc::new(Queue::default());
            queue
                .pending
                .lock()
                .push(frame(None, false), &queue.budget)
                .unwrap_or_else(|_| panic!("space"));
            let wire = Arc::new(Mutex::new(WireProbe {
                ready: true,
                flushed: outcome == "complete",
                fail: outcome == "failure",
                ..Default::default()
            }));
            let permits = Arc::new(tokio::sync::Semaphore::new(1));
            let mut job = Box::pin(writer(
                Probe(wire.clone()),
                queue.clone(),
                state.clone(),
                permits.clone().acquire_owned().await.unwrap(),
            ));
            if outcome == "failure" {
                assert!(futures::poll!(&mut job).is_ready());
            } else {
                assert!(futures::poll!(&mut job).is_pending());
                if outcome == "timeout" {
                    tokio::time::advance(WRITE_DEADLINE).await;
                    assert!(futures::poll!(&mut job).is_ready());
                }
            }
            let flushes = wire.lock().flushes;
            queue.peer_closed();
            {
                let mut wire = wire.lock();
                wire.flushed = true;
                wire.fail = false;
            }
            if outcome == "complete" {
                job.await;
            }
            let wire = wire.lock();
            assert_eq!(wire.flushes, flushes + usize::from(outcome == "complete"));
            assert_eq!(
                wire.bytes,
                if outcome == "complete" {
                    b"\x82\x06secret".to_vec()
                } else {
                    vec![0x82, 6]
                }
            );
            assert_eq!(wire.closes, 0);
            assert_eq!(
                state.feed.socket_write_timeout_count(),
                u64::from(outcome == "timeout")
            );
            assert_eq!(permits.available_permits(), 1);
        }
    }
    #[tokio::test]
    async fn queued_pulse_credentials_recheck_source_floor_and_version_after_dequeue() {
        use crate::gatekeeper::admission::cluster::{
            fence::PulseAdmissionStamp, peer_state::ClusterPeerState, subscriber::ClusterSubscriber,
        };
        use crate::gatekeeper::bus::InProcessBus;
        use crate::protocol::pulse::decentraland::pulse::PeerClusterSnapshot;
        use prost::Message as _;
        const WALLET: &str = "0x1111111111111111111111111111111111111111";
        const SESSION: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        for change in [
            "version",
            "source",
            "realm",
            "floor",
            "pass",
            "local-owner",
            "fenced-current",
            "fenced-replaced",
        ] {
            let bus = Arc::new(InProcessBus::new());
            let plan = Arc::new(parking_lot::Mutex::new(PeerClusterSnapshot {
                selected_origin: 1,
                selected_identity: Some(1),
                assignment_state: 1,
                wallet: WALLET.into(),
                session: SESSION.into(),
                cluster_id: "current".into(),
                realm: "realm".into(),
                source_incarnation: "source".into(),
                assignment_version: 1,
                token_not_before: Some(0),
                pass: 1,
                pending_takeovers: vec![],
            }));
            let replies = plan.clone();
            bus.respond_to_requests(Arc::new(move |_, _| Ok(replies.lock().encode_to_vec())));
            let state = crate::archipelago::test_support::state_over(
                crate::archipelago::Settings::for_tests(),
                bus.clone(),
            )
            .await;
            let subscriber = ClusterSubscriber::new(
                bus.clone(),
                Arc::new(crate::archipelago::test_support::OpenGateway),
                Arc::new(ClusterPeerState::default()),
                Default::default(),
            );
            state
                .gatekeeper
                .attach_island_subscriber_for_tests(&subscriber);
            let (owner, _events) = if change.starts_with("fenced-") {
                state.registry.on_v4_peer_connected_with_realm_epoch(
                    WALLET,
                    SESSION,
                    "connection-one",
                    true,
                    7,
                )
            } else {
                let (owner, events, _) = state.registry.on_peer_connected(WALLET, SESSION);
                (owner, events)
            };
            let queue = Arc::new(Queue::default());
            let mut credential = frame(Some(owner.clone()), true);
            credential.message = Message::Binary(vec![9].into());
            credential.pulse_admission = PulseAdmissionStamp::from_snapshot(&plan.lock(), 0);
            if change.starts_with("fenced-") {
                credential.fence_bound = true;
                credential.permit = state
                    .registry
                    .control_position_permit(WALLET, SESSION, 7, false);
            }
            {
                let mut pending = queue.pending.lock();
                for _ in 0..crate::archipelago::registry::OUTPUT_CAPACITY - 1 {
                    assert!(pending.push(frame(None, false), &queue.budget).is_ok());
                }
                assert!(pending.push(credential, &queue.budget).is_ok());
                pending.done = true;
            }
            match change {
                "version" => plan.lock().assignment_version += 1,
                "source" => plan.lock().source_incarnation = "next".into(),
                "realm" => plan.lock().realm = "next".into(),
                "floor" => plan.lock().token_not_before = Some(1),
                "pass" => plan.lock().pass += 1,
                "fenced-current" => {}
                "fenced-replaced" => {
                    state.registry.on_v4_peer_connected_with_realm_epoch(
                        WALLET,
                        SESSION,
                        "connection-two",
                        true,
                        8,
                    );
                }
                "local-owner" => {
                    let close = owner.clone();
                    let response = plan.clone();
                    bus.respond_to_requests(Arc::new(move |_, _| {
                        close.close();
                        Ok(response.lock().encode_to_vec())
                    }));
                }
                _ => unreachable!(),
            }
            let frames = Arc::new(Mutex::new(vec![]));
            writer(
                Recorder {
                    frames: frames.clone(),
                    flush: true,
                },
                queue,
                state,
                Arc::new(tokio::sync::Semaphore::new(1))
                    .acquire_owned()
                    .await
                    .unwrap(),
            )
            .await;
            let wrote = frames
                .lock()
                .iter()
                .any(|frame| matches!(frame, Message::Binary(bytes) if bytes.as_ref() == [9]));
            assert_eq!(wrote, matches!(change, "pass"), "{change}");
            if !matches!(change, "pass") {
                assert!(owner.needs_assignment() || owner.is_closed());
            }
        }
    }

    fn durable_writer_pg_available() -> bool {
        if std::env::var("CATALYST_TEST_DATABASE_URL")
            .ok()
            .is_none_or(|value| value.trim().is_empty())
        {
            assert_ne!(
                std::env::var("GITHUB_ACTIONS").as_deref(),
                Ok("true"),
                "mandatory PostgreSQL in CI"
            );
            eprintln!("local skip: queued durable credentials require CATALYST_TEST_DATABASE_URL");
            return false;
        }
        true
    }
    #[tokio::test]
    async fn durable_queued_credentials_use_positive_pg_generation_without_subscriber_fallback() {
        if !durable_writer_pg_available() {
            return;
        }
        for change in ["unchanged", "generation", "floor", "hazard", "db-closed"] {
            durable_writer_case(change, false, false).await;
        }
    }
    #[tokio::test]
    async fn durable_queued_configured_credentials_preserve_exact_committed_fence() {
        if !durable_writer_pg_available() {
            return;
        }
        for change in [
            "unchanged",
            "revision",
            "epoch",
            "token",
            "missing-fence",
            "missing-fence-bound",
            "local-owner",
        ] {
            durable_writer_case(change, true, false).await;
        }
    }
    #[tokio::test]
    async fn physical_readiness_rechecks_durable_policy_and_exact_configured_fence() {
        if !durable_writer_pg_available() {
            return;
        }
        for fenced in [false, true] {
            for change in ["unchanged", "generation", "floor", "hazard", "db-closed"] {
                durable_writer_case(change, fenced, true).await;
            }
        }
        for change in ["revision", "epoch", "token", "local-owner"] {
            durable_writer_case(change, true, true).await;
        }
    }
    #[tokio::test]
    async fn durable_selected_transport_delivery_retains_exact_binding_and_socket_generation() {
        if !durable_writer_pg_available() {
            return;
        }
        for held_readiness in [false, true] {
            for change in [
                "unchanged",
                "binding-detached",
                "binding-revision",
                "same-session",
                "revision",
                "epoch",
                "token",
                "generation",
                "floor",
                "hazard",
            ] {
                durable_writer_case_with_binding(change, true, held_readiness, true).await;
            }
        }
    }
    async fn durable_writer_case(change: &str, fenced: bool, held_readiness: bool) {
        durable_writer_case_with_binding(change, fenced, held_readiness, false).await;
    }
    async fn durable_writer_case_with_binding(
        change: &str,
        fenced: bool,
        held_readiness: bool,
        selected_transport: bool,
    ) {
        use crate::gatekeeper::admission::cluster::{ClusterConfig, fence::PulseAdmissionStamp};
        use crate::gatekeeper::bus::InProcessBus;
        use crate::interfaces::test_support::{StubDirectory, StubPolicy, StubScenes};
        use crate::protocol::pulse::decentraland::pulse::PeerClusterSnapshot;
        use prost::Message as _;
        let pool = crate::db::scratch::pool(4).await.unwrap();
        let wallet = format!("0x00000000{}", uuid::Uuid::new_v4().simple());
        let session = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        // Seed the admission fence under the pool's statement budget. The
        // safety store's 1.5 s budget is the writer's to exercise; a shared
        // database stall during fixture setup must not fail the case before it
        // starts.
        let (generation, token_floor): (i64, i64) = sqlx::query_as(
            "INSERT INTO social.island_admission_fences(wallet) VALUES ($1) RETURNING generation,token_floor",
        )
        .bind(&wallet)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((generation, token_floor), (1, 0));
        let token_fence = fenced.then(|| TokenFence {
            audience: "queued-committed-fence".into(),
            lane: "realm".into(),
            owner_session: session.into(),
            owner_epoch: 7,
            assignment_revision: 3,
            fencing_token: 9,
        });
        if let Some(fence) = token_fence.as_ref() {
            sqlx::query("INSERT INTO social.archipelago_v4_assignments(deployment_audience,owner_address,lane_key,authority_incarnation,assignment_revision,owner_session,owner_epoch,fencing_token) VALUES ($1,$2,'realm','queued-test',3,$3,7,9)").bind(&fence.audience).bind(&wallet).bind(session).execute(&pool).await.unwrap();
        }
        let plan = PeerClusterSnapshot {
            selected_origin: 1,
            selected_identity: Some(1),
            assignment_state: 1,
            wallet: wallet.clone(),
            session: session.into(),
            cluster_id: "current".into(),
            realm: "realm".into(),
            source_incarnation: "durable-writer-test".into(),
            assignment_version: 1,
            token_not_before: Some(0),
            pass: 1,
            pending_takeovers: vec![],
        };
        let mut stamp = PulseAdmissionStamp::from_snapshot(&plan, 0).unwrap();
        stamp.safety_generation = u64::try_from(generation).unwrap();
        stamp.safety_token_floor = u64::try_from(token_floor).unwrap();
        let bus = Arc::new(InProcessBus::new());
        bus.respond_to_requests(Arc::new(move |_, _| Ok(plan.encode_to_vec())));
        let gatekeeper = Arc::new(
            crate::gatekeeper::CommsState::new(
                pool.clone(),
                crate::http::Outbound::for_tests(),
                crate::gatekeeper::Settings::for_tests(),
                None,
                None,
                Arc::new(StubPolicy::default()),
                Arc::new(StubScenes::default()),
                Arc::new(crate::presence::Presence::new()),
                Arc::new(StubDirectory::default()),
            )
            .with_cluster_for_test(ClusterConfig {
                nats_url: Some("nats://fixture".into()),
                control_v4_audience: token_fence.as_ref().map(|fence| fence.audience.clone()),
                ..Default::default()
            })
            .unwrap()
            .with_bus(bus),
        );
        assert!(gatekeeper.island_subscriber().upgrade().is_none());
        let jobs = crate::jobs::Jobs::new();
        let state = crate::archipelago::build_state(
            crate::archipelago::Settings::for_tests(),
            gatekeeper,
            std::sync::Arc::new(crate::interfaces::test_support::RecordedLogins::default()),
            &jobs,
        )
        .await
        .unwrap();
        let (owner, _events) = if fenced && !selected_transport {
            state.registry.on_v4_peer_connected_with_realm_epoch(
                &wallet,
                session,
                "queued-connection",
                true,
                7,
            )
        } else {
            let (owner, events, _) = state.registry.on_peer_connected(&wallet, session);
            (owner, events)
        };
        let queue = Arc::new(Queue::default());
        let mut credential = frame(Some(owner.clone()), true);
        credential.message = Message::Binary(vec![9].into());
        credential.pulse_admission = Some(stamp.clone());
        if fenced {
            credential.fence_bound = change != "missing-fence-bound";
            credential.permit = if selected_transport {
                state.registry.bind_selected_realm(
                    &wallet,
                    &owner,
                    token_fence.clone().unwrap(),
                    stamp.clone(),
                )
            } else {
                state
                    .registry
                    .control_position_permit(&wallet, session, 7, false)
            };
            if change != "missing-fence" {
                credential.island_token_fence = token_fence.clone();
            }
        }
        {
            let mut pending = queue.pending.lock();
            if !held_readiness {
                for _ in 0..crate::archipelago::registry::OUTPUT_CAPACITY - 1 {
                    assert!(pending.push(frame(None, false), &queue.budget).is_ok());
                }
            }
            assert!(pending.push(credential, &queue.budget).is_ok());
        }
        let wire = Arc::new(Mutex::new(WireProbe {
            ready: !held_readiness,
            flushed: true,
            ..Default::default()
        }));
        let (sink, _incoming) = SharedTransport::pair(Probe(wire.clone()));
        let mut writing = Box::pin(writer(
            sink,
            queue.clone(),
            state.clone(),
            Arc::new(tokio::sync::Semaphore::new(1))
                .acquire_owned()
                .await
                .unwrap(),
        ));
        if held_readiness {
            tokio::select! {
                _ = &mut writing => panic!("writer ended before physical readiness"),
                result = tokio::time::timeout(Duration::from_secs(1), async {
                    while wire.lock().readiness_polls == 0 {
                        tokio::task::yield_now().await;
                    }
                }) => result.expect("writer reaches the held physical readiness"),
            }
            assert!(wire.lock().messages.is_empty());
        }
        match change {
            "binding-detached" => state.registry.detach_selected_realm(&owner),
            "binding-revision" => {
                let mut next = token_fence.clone().unwrap();
                next.assignment_revision += 1;
                assert!(
                    state
                        .registry
                        .bind_selected_realm(&wallet, &owner, next, stamp.clone())
                        .is_some()
                );
            }
            "same-session" => {
                state.registry.on_peer_connected(&wallet, session);
            }
            "generation" => {
                sqlx::query("UPDATE social.island_admission_fences SET generation=generation+1 WHERE wallet=$1").bind(&wallet).execute(&pool).await.unwrap();
            }
            "floor" => {
                sqlx::query(
                    "UPDATE social.island_admission_fences SET token_floor=1 WHERE wallet=$1",
                )
                .bind(&wallet)
                .execute(&pool)
                .await
                .unwrap();
            }
            "hazard" => {
                // The rows `SafetyStore::prepare_takeover` and `begin_takeover`
                // leave for a fresh wallet: an open takeover receipt, its
                // dispatched cleanup, and two fence generation advances.
                let dispatch = uuid::Uuid::new_v4();
                let mut tx = pool.begin().await.unwrap();
                sqlx::query("INSERT INTO social.island_cleanup_dispatches(dispatch_id,wallet,purpose,pulse_source,pulse_takeover_id,room_name,participant_identity,cutoff,fence_generation,phase,state) VALUES ($1,$2,'pulse_takeover','other-source','queued',$3,$2,floor(extract(epoch FROM timezone('UTC',clock_timestamp())))::bigint+5,$4,'initial','dispatched')")
                    .bind(dispatch).bind(&wallet).bind(crate::rooms::island_room_name("old")).bind(generation + 2)
                    .execute(&mut *tx).await.unwrap();
                sqlx::query("INSERT INTO social.island_takeover_receipts(wallet,source_incarnation,takeover_id,predecessor_session,predecessor_cluster,predecessor_realm,last_successor_session,latest_dispatch) VALUES ($1,'other-source','queued',$2,'old','realm',$2,$3)")
                    .bind(&wallet).bind(session).bind(dispatch)
                    .execute(&mut *tx).await.unwrap();
                sqlx::query("UPDATE social.island_admission_fences SET generation=generation+2,updated_at=timezone('UTC',clock_timestamp()) WHERE wallet=$1")
                    .bind(&wallet).execute(&mut *tx).await.unwrap();
                tx.commit().await.unwrap();
            }
            "revision" => {
                sqlx::query("UPDATE social.archipelago_v4_assignments SET assignment_revision=assignment_revision+1 WHERE owner_address=$1").bind(&wallet).execute(&pool).await.unwrap();
            }
            "epoch" => {
                sqlx::query("UPDATE social.archipelago_v4_assignments SET owner_epoch=owner_epoch+1 WHERE owner_address=$1").bind(&wallet).execute(&pool).await.unwrap();
            }
            "token" => {
                sqlx::query("UPDATE social.archipelago_v4_assignments SET fencing_token=fencing_token+1 WHERE owner_address=$1").bind(&wallet).execute(&pool).await.unwrap();
            }
            "local-owner" => {
                state.registry.on_v4_peer_connected_with_realm_epoch(
                    &wallet,
                    session,
                    "new-connection",
                    true,
                    8,
                );
            }
            "db-closed" => pool.close().await,
            _ => {}
        }
        wire.lock().ready = true;
        queue.pending.lock().done = true;
        writing.await;
        let wrote = wire
            .lock()
            .messages
            .iter()
            .any(|frame| matches!(frame,Message::Binary(bytes) if bytes.as_ref()==[9]));
        assert_eq!(
            wrote,
            change == "unchanged",
            "{change}: original queued stamp must not be relabeled"
        );
        if change != "unchanged" {
            assert!(owner.needs_assignment() || owner.is_closed());
        }
        jobs.shutdown(std::time::Duration::from_secs(1)).await;
    }
    fn frame(owner: Option<PeerLink>, assignment: bool) -> Frame {
        Frame {
            message: Message::Binary(vec![1].into()),
            credit: None,
            owner,
            delivery: assignment.then_some((Some(true), true)),
            assignment,
            pulse_admission: None,
            island_token_fence: None,
            permit: None,
            fence_bound: false,
        }
    }
    #[tokio::test]
    async fn final_lane_conflict_survives_owner_cleanup_before_writer_runs() {
        let state = state().await;
        let queue = Arc::new(Queue::default());
        let registry = PeersRegistry::new();
        let (owner, _events, _) = registry.on_peer_connected("a", "s");
        let conflict = Message::Binary(super::super::craft(super::super::kicked_packet()).into());
        {
            let mut pending = queue.pending.lock();
            pending.owner = Some(owner.clone());
            assert!(
                pending
                    .push(frame(Some(owner.clone()), true), &queue.budget)
                    .is_ok()
            );
            pending.done = true;
        }
        // Final-lane recovery uses the same typed terminal output path as a session kick.
        queue.terminal(Terminal::Kick(conflict.clone()));
        // Force cleanup to win the scheduling race rather than relying on platform timing.
        owner.close();
        let frames = Arc::new(Mutex::new(vec![]));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        writer(
            Recorder {
                frames: frames.clone(),
                flush: true,
            },
            queue,
            state,
            permits.acquire_owned().await.unwrap(),
        )
        .await;
        let frames = frames.lock();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], conflict);
        assert!(matches!(frames[1], Message::Close(None)));
    }
    #[tokio::test(start_paused = true)]
    async fn sustained_rate_resets_after_quiet_and_requires_ten_continuous_seconds() {
        let mut rate = HeartbeatRate::default();
        let start = Instant::now();
        for _ in 0..21 {
            assert!(!rate.sample(start));
        }
        assert!(
            !rate.sample(start + Duration::from_secs(2)),
            "quiet removes stale excess"
        );
        let mut rate = HeartbeatRate::default();
        for millis in (0..10_400).step_by(20) {
            assert!(!rate.sample(start + Duration::from_millis(millis)));
        }
        // Threshold is reached20 samples after starting; every subsequent rolling window stays excessive.
        assert!(rate.sample(start + Duration::from_millis(10_400)));
    }
    #[tokio::test(start_paused = true)]
    async fn full_queue_preserves_accepted_frames_and_rejects_later_assignments() {
        let state = state().await;
        let queue = Arc::new(Queue::default());
        let registry = PeersRegistry::new();
        let (old, _old_events, _) = registry.on_peer_connected("old", "s1");
        let (new, _new_events, _) = registry.on_peer_connected("new", "s2");
        {
            let mut pending = queue.pending.lock();
            assert!(
                pending
                    .push(frame(Some(old.clone()), true), &queue.budget)
                    .is_ok()
            );
            for _ in 1..crate::archipelago::registry::OUTPUT_CAPACITY {
                assert!(pending.push(frame(None, false), &queue.budget).is_ok());
            }
            let at = queue.budget.deadline();
            assert!(
                pending
                    .push(frame(Some(new.clone()), true), &queue.budget)
                    .is_err()
            );
            assert_eq!(queue.budget.deadline(), at);
            assert_eq!(pending.frames.len(), 64);
            assert!(pending.push(frame(None, false), &queue.budget).is_err());
            pending.done = true;
        }
        assert!(old.needs_assignment());
        assert!(new.needs_assignment());
        let frames = Arc::new(Mutex::new(vec![]));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = permits.clone().acquire_owned().await.unwrap();
        writer(
            Recorder {
                frames,
                flush: true,
            },
            queue.clone(),
            state,
            permit,
        )
        .await;
        assert!(!old.needs_assignment(), "accepted assignment flushed");
        assert!(new.needs_assignment(), "rejected assignment never flushed");
        assert_eq!(permits.available_permits(), 1);
        assert!(queue.closed.is_cancelled());
    }
    #[tokio::test(start_paused = true)]
    async fn established_kick_preempts_full_queue_restart_and_congestion_close() {
        let state = state().await;
        let queue = Arc::new(Queue::default());
        let registry = PeersRegistry::new();
        let (owner, _events, _) = registry.on_peer_connected("a", "s");
        {
            let mut pending = queue.pending.lock();
            pending.owner = Some(owner.clone());
            for _ in 0..64 {
                assert!(pending.push(frame(None, false), &queue.budget).is_ok());
            }
        }
        owner.send(SocketEvent::Kicked);
        state.restart.cancel();
        queue.terminal(Terminal::Close(1013, String::new()));
        let frames = Arc::new(Mutex::new(vec![]));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        writer(
            Recorder {
                frames: frames.clone(),
                flush: true,
            },
            queue,
            state,
            permits.acquire_owned().await.unwrap(),
        )
        .await;
        let frames = frames.lock();
        assert_eq!(frames.len(), 2);
        assert!(matches!(frames[0], Message::Binary(_)));
        assert!(matches!(frames[1], Message::Close(None)));
    }
    #[tokio::test(start_paused = true)]
    async fn partial_flush_failure_never_acknowledges_or_attempts_a_second_frame() {
        let state = state().await;
        let queue = Arc::new(Queue::default());
        let registry = PeersRegistry::new();
        let (owner, _events, _) = registry.on_peer_connected("a", "s");
        {
            let mut pending = queue.pending.lock();
            assert!(
                pending
                    .push(frame(Some(owner.clone()), true), &queue.budget)
                    .is_ok()
            );
            pending.done = true;
        }
        let frames = Arc::new(Mutex::new(vec![]));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let at = Instant::now();
        let permit = permits.clone().acquire_owned().await.unwrap();
        assert_eq!(permits.available_permits(), 0);
        writer(
            Recorder {
                frames: frames.clone(),
                flush: false,
            },
            queue,
            state,
            permit,
        )
        .await;
        assert_eq!(Instant::now() - at, WRITE_DEADLINE);
        assert_eq!(frames.lock().len(), 1);
        assert!(owner.needs_assignment());
        assert_eq!(permits.available_permits(), 1);
    }
    #[tokio::test]
    async fn reply_ids_remain_individual_frames_and_stale_fence_never_acknowledges() {
        use crate::protocol::archipelago::archipelago as pb;
        use prost::Message as _;
        let state = state().await;
        let queue = Arc::new(Queue::default());
        let registry = PeersRegistry::new();
        let (owner, _events, _) = registry.on_peer_connected("a", "s");
        {
            let mut pending = queue.pending.lock();
            for request_sequence in 1..=3 {
                let packet = pb::ServerPacket {
                    request_sequence,
                    message: Some(pb::server_packet::Message::Ack(pb::Ack {
                        applied_revision: request_sequence,
                        ..Default::default()
                    })),
                };
                let mut reply = frame(Some(owner.clone()), false);
                reply.message = Message::Binary(packet.encode_to_vec().into());
                assert!(pending.push(reply, &queue.budget).is_ok());
            }
            let mut stale = frame(Some(owner.clone()), true);
            stale.fence_bound = true;
            assert!(pending.push(stale, &queue.budget).is_ok());
            pending.done = true;
        }
        let frames = Arc::new(Mutex::new(vec![]));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        writer(
            Recorder {
                frames: frames.clone(),
                flush: true,
            },
            queue,
            state,
            permits.acquire_owned().await.unwrap(),
        )
        .await;
        let frames = frames.lock();
        assert_eq!(frames.len(), 4);
        for (index, frame) in frames[..3].iter().enumerate() {
            let Message::Binary(bytes) = frame else {
                panic!("reply expected")
            };
            let reply = pb::ServerPacket::decode(bytes.clone()).unwrap();
            assert_eq!(reply.request_sequence, index as u64 + 1);
            let Some(pb::server_packet::Message::Ack(ack)) = reply.message else {
                panic!("Ack expected")
            };
            assert_eq!(ack.applied_revision, index as u64 + 1);
        }
        assert!(
            owner.needs_assignment(),
            "stale queued assignment was never acknowledged"
        );
    }
    #[tokio::test(start_paused = true)]
    async fn congestion_requires_ten_continuously_full_seconds_and_emits_1013_at_a_frame_boundary()
    {
        let queue = Arc::new(Queue::default());
        {
            let mut pending = queue.pending.lock();
            for _ in 0..64 {
                assert!(pending.push(frame(None, false), &queue.budget).is_ok());
            }
        }
        tokio::time::advance(Duration::from_secs(9)).await;
        {
            let mut pending = queue.pending.lock();
            assert!(!queue.budget.full_expired(Instant::now()));
            assert!(pending.pop().is_some());
            assert_eq!(queue.budget.deadline(), None);
            assert!(pending.push(frame(None, false), &queue.budget).is_ok());
        }
        tokio::time::advance(Duration::from_secs(9)).await;
        assert!(!queue.budget.full_expired(Instant::now()));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(queue.budget.full_expired(Instant::now()));
        let state = state().await;
        let frames = Arc::new(Mutex::new(vec![]));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        writer(
            Recorder {
                frames: frames.clone(),
                flush: true,
            },
            queue,
            state,
            permits.acquire_owned().await.unwrap(),
        )
        .await;
        let frames = frames.lock();
        assert_eq!(frames.len(), 1);
        assert!(matches!(&frames[0], Message::Close(Some(frame)) if frame.code == 1013));
    }
    #[tokio::test(start_paused = true)]
    async fn shutdown_drain_waits_for_the_actual_writer_termination_without_a_lost_wakeup() {
        let state = state().await;
        state.restart.cancel();
        let queue = Arc::new(Queue::default());
        let frames = Arc::new(Mutex::new(vec![]));
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = permits.clone().acquire_owned().await.unwrap();
        let mut writing = Box::pin(writer(
            Recorder {
                frames: frames.clone(),
                flush: false,
            },
            queue.clone(),
            state,
            permit,
        ));
        assert!(futures::poll!(&mut writing).is_pending());
        let mut drain = Box::pin(tokio::time::timeout(
            Duration::from_secs(16),
            permits.clone().acquire_many_owned(1),
        ));
        assert!(futures::poll!(&mut drain).is_pending());
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(futures::poll!(&mut writing).is_pending());
        assert!(futures::poll!(&mut drain).is_pending());
        assert_eq!(
            permits.available_permits(),
            0,
            "reader exit/restart cannot release an active writer's permit"
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        writing.await;
        let all = drain
            .await
            .expect("bounded writer termination wakes the registered permit waiter")
            .unwrap();
        assert!(queue.closed.is_cancelled());
        assert_eq!(
            frames.lock().len(),
            1,
            "a partial close is not followed by another frame"
        );
        drop(all);
        assert_eq!(permits.available_permits(), 1);
    }
    fn sample(link: PeerLink, generation: u64, x: f32, realm: &str) -> PositionSample {
        PositionSample {
            generation,
            permit: None,
            owner: Some(V4Owner {
                address: "wallet".into(),
                session: format!("session-{generation}"),
                epoch: generation,
            }),
            link,
            realm: realm.into(),
            position: [x, 0.0, 0.0],
        }
    }
    #[tokio::test(start_paused = true)]
    async fn cancelled_authority_wait_retains_quiet_sample_or_its_latest_replacement_until_commit()
    {
        for replace in [false, true] {
            let registry = PeersRegistry::new();
            let (link, _events, _) = registry.on_peer_connected("wallet", "session");
            let mut pending = Some(sample(link.clone(), 1, 1.0, "first-realm"));
            let mut next = Instant::now();
            let original_deadline = next;
            let records = Arc::new(Mutex::new(vec![]));
            let (_release, authority) = tokio::sync::oneshot::channel::<bool>();
            let mut recv_branch = Box::pin(commit_position(
                &mut pending,
                &mut next,
                |_| async move { authority.await.unwrap() },
                |_| panic!("cancelled authority wait must not apply"),
            ));
            assert!(futures::poll!(&mut recv_branch).is_pending());
            tokio::select! { biased; _ = std::future::ready(()) => {}, _ = &mut recv_branch => panic!("maintenance branch must cancel pending recv validation") }
            drop(recv_branch);
            assert_eq!(pending.as_ref().unwrap().generation, 1);
            assert_eq!(next, original_deadline);
            if replace {
                pending = Some(sample(link.clone(), 2, 3.0, "latest-realm"));
            }
            let expected_generation = if replace { 2 } else { 1 };
            let recording = records.clone();
            commit_position(
                &mut pending,
                &mut next,
                move |captured| async move {
                    assert_eq!(captured.generation, expected_generation);
                    assert_eq!(captured.owner.as_ref().unwrap().epoch, expected_generation);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    true
                },
                move |captured| {
                    recording.lock().push((
                        captured.generation,
                        captured.realm,
                        captured.position[0],
                        Instant::now(),
                    ));
                    true
                },
            )
            .await;
            assert!(pending.is_none());
            let records = records.lock();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].0, expected_generation);
            assert_eq!(
                records[0].1,
                if replace {
                    "latest-realm"
                } else {
                    "first-realm"
                }
            );
            assert_eq!(records[0].2, if replace { 3.0 } else { 1.0 });
            assert_eq!(
                next,
                records[0].3 + POSITION_INTERVAL,
                "cadence starts at actual application, not authority-check start"
            );
        }
    }
    #[tokio::test(start_paused = true)]
    async fn authority_latency_never_bunches_applications_and_closed_owner_cannot_commit() {
        let registry = PeersRegistry::new();
        let (link, _events, _) = registry.on_peer_connected("wallet", "session");
        let mut pending = Some(sample(link.clone(), 1, 1.0, "realm"));
        let mut next = Instant::now();
        let mut times = vec![];
        commit_position(
            &mut pending,
            &mut next,
            |_| async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                true
            },
            |_| {
                times.push(Instant::now());
                true
            },
        )
        .await;
        pending = Some(sample(link.clone(), 2, 2.0, "realm"));
        commit_position(
            &mut pending,
            &mut next,
            |_| async { true },
            |_| panic!("must wait500ms since actual application"),
        )
        .await;
        assert!(pending.is_some());
        tokio::time::advance(POSITION_INTERVAL).await;
        commit_position(
            &mut pending,
            &mut next,
            |_| async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                true
            },
            |_| {
                times.push(Instant::now());
                true
            },
        )
        .await;
        assert!(times[1].duration_since(times[0]) >= POSITION_INTERVAL);
        tokio::time::advance(POSITION_INTERVAL).await;
        pending = Some(sample(link.clone(), 3, 3.0, "stale-realm"));
        let deadline = next;
        let (release, authority) = tokio::sync::oneshot::channel::<bool>();
        let mut checking = Box::pin(commit_position(
            &mut pending,
            &mut next,
            |_| async { authority.await.unwrap() },
            |_| panic!("closed owner cannot apply"),
        ));
        assert!(futures::poll!(&mut checking).is_pending());
        link.close();
        release.send(true).unwrap();
        checking.await;
        assert!(pending.is_none());
        assert_eq!(
            next, deadline,
            "refused owner never advances application cadence"
        );
    }
}

#[cfg(feature = "test-support")]
#[allow(clippy::unwrap_used, reason = "test support")]
pub mod assignment_test_support {
    use super::*;
    use crate::archipelago::registry::{ReceivedSocketEvent, SocketEvent, SocketEvents};
    use std::future::Future;

    #[derive(Default)]
    struct Wire {
        ready: bool,
        flush: bool,
        messages: Vec<Message>,
    }
    struct HeldSink(Arc<Mutex<Wire>>);
    impl Sink<Message> for HeldSink {
        type Error = ();
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            if self.0.lock().ready {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), ()> {
            self.0.lock().messages.push(message);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            if self.0.lock().flush {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ()>> {
            self.poll_flush(cx)
        }
    }

    #[derive(Default)]
    pub struct PingGate {
        armed: std::sync::atomic::AtomicBool,
        entered: tokio::sync::Notify,
        released: tokio::sync::Notify,
        snapshot: Mutex<Option<(Arc<OutputBudget>, std::sync::Weak<Queue>)>>,
    }
    impl PingGate {
        pub fn arm(&self) {
            assert!(!self.armed.swap(true, std::sync::atomic::Ordering::SeqCst));
        }
        pub(super) async fn pause(&self, queue: &Arc<Queue>) {
            if !self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            *self.snapshot.lock() = Some((queue.budget.clone(), Arc::downgrade(queue)));
            self.entered.notify_one();
            self.released.notified().await;
        }
        pub async fn entered(&self) {
            self.entered.notified().await;
        }
        pub fn release(&self) {
            self.released.notify_one();
        }
        pub fn available(&self) -> usize {
            self.snapshot.lock().as_ref().unwrap().0.available()
        }
        pub fn writer_pending(&self) -> usize {
            self.snapshot
                .lock()
                .as_ref()
                .unwrap()
                .1
                .upgrade()
                .map_or(0, |queue| queue.pending.lock().frames.len())
        }
    }

    /// Drives the production mailbox, admission and writer without an OS send buffer.
    pub struct AssignmentWriter {
        queue: Arc<Queue>,
        state: AppState,
        pub owner: PeerLink,
        events: SocketEvents,
        validating: Option<ReceivedSocketEvent>,
        wire: Arc<Mutex<Wire>>,
        writing: Pin<Box<dyn Future<Output = ()> + Send>>,
    }
    impl AssignmentWriter {
        pub async fn new(state: AppState) -> Self {
            let queue = Arc::new(Queue::default());
            let (owner, events, _) = state.registry.on_peer_connected_with_budget(
                "wallet",
                "session",
                queue.budget.clone(),
            );
            queue.pending.lock().owner = Some(owner.clone());
            let wire = Arc::new(Mutex::new(Wire::default()));
            let (sink, _reader) = SharedTransport::pair(HeldSink(wire.clone()));
            let permit = Arc::new(tokio::sync::Semaphore::new(1))
                .acquire_owned()
                .await
                .unwrap();
            let writing = Box::pin(writer(sink, queue.clone(), state.clone(), permit));
            Self {
                queue,
                state,
                owner,
                events,
                validating: None,
                wire,
                writing,
            }
        }
        pub fn send(&self, bytes: &[u8]) -> bool {
            self.owner
                .send(SocketEvent::IslandChanged(bytes.to_vec(), None))
        }
        pub fn available(&self) -> usize {
            self.queue.budget.available()
        }
        pub async fn take_for_validation(&mut self) {
            assert!(self.validating.is_none());
            self.validating = Some(self.events.recv_credited().await.unwrap());
        }
        pub fn reject_validation(&mut self) {
            self.validating.take();
        }
        pub async fn admit(&mut self) -> bool {
            let received = match self.validating.take() {
                Some(received) => received,
                None => self.events.recv_credited().await.unwrap(),
            };
            let ReceivedSocketEvent { event, credit } = received;
            let SocketEvent::IslandChanged(bytes, stamp) = event else {
                return false;
            };
            use crate::protocol::archipelago::archipelago::{IslandChangedMessage, server_packet};
            use prost::Message as _;
            let Ok(assignment) = IslandChangedMessage::decode(bytes.as_slice()) else {
                return false;
            };
            enqueue(
                &self.queue,
                &self.state,
                Frame {
                    message: Message::Binary(
                        super::super::craft(server_packet::Message::IslandChanged(assignment))
                            .into(),
                    ),
                    credit,
                    owner: Some(self.owner.clone()),
                    delivery: Some((Some(true), true)),
                    assignment: true,
                    pulse_admission: stamp,
                    island_token_fence: None,
                    permit: None,
                    fence_bound: false,
                },
                None,
            )
            .await
        }
        pub fn readiness(&self, ready: bool, flush: bool) {
            let mut wire = self.wire.lock();
            wire.ready = ready;
            wire.flush = flush;
        }
        pub async fn step(&mut self) {
            assert!(futures::poll!(&mut self.writing).is_pending());
        }
        pub fn frames(&self) -> Vec<Message> {
            self.wire.lock().messages.clone()
        }
        pub async fn finish(&mut self) {
            self.owner.close();
            self.validating.take();
            self.readiness(true, true);
            self.queue.pending.lock().done = true;
            self.queue.budget.changed.notify_waiters();
            self.writing.as_mut().await;
        }
    }
}
