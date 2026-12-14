use super::{
    NatsBus, NatsHandler, NatsSubscription, PublishOutcome, RequestError, SubscriptionRegistry,
    invoke,
};
use futures::StreamExt;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout, timeout_at};

const RECONNECT_DELAY: Duration = Duration::from_millis(250);
const PROBE_INTERVAL: Duration = Duration::from_secs(5);
/// The message set's lookup deadline also bounds local publish submission.
const BROKER_DEADLINE: Duration = crate::protocol::bus::REQUEST_DEADLINE;
pub const OUTBOUND_CAPACITY: usize = 128;
/// The message set's payload ceiling, applied to subject and payload together.
pub const MAX_PUBLISH_BYTES: usize = crate::protocol::bus::MAX_PAYLOAD_BYTES;
pub const MAX_PENDING_REQUESTS: usize = 128;
const PENDING: u8 = 0;
const SUBMITTING: u8 = 1;
const CANCELLED: u8 = 2;

struct Registration {
    subject: String,
    queue: Option<String>,
    handler: NatsHandler,
    live: Option<JoinHandle<()>>,
    restoration: Option<Restoration>,
}

struct Restoration {
    signal: Arc<Notify>,
    last_fence: Option<(Weak<Link>, u64)>,
}

impl Restoration {
    fn fenced(&mut self, link: &Arc<Link>, connects: u64) {
        if let Some((previous, count)) = &self.last_fence {
            if previous.as_ptr() == Arc::as_ptr(link) && *count == connects {
                return;
            }
            self.signal.notify_one();
        }
        self.last_fence = Some((Arc::downgrade(link), connects));
    }
}

struct Link {
    client: OnceLock<async_nats::Client>,
    revision: AtomicU64,
    ready_revision: AtomicU64,
    broken: AtomicBool,
    changed: Notify,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            client: OnceLock::new(),
            revision: AtomicU64::new(1),
            ready_revision: AtomicU64::new(0),
            broken: AtomicBool::new(false),
            changed: Notify::new(),
        }
    }
}

impl Link {
    fn invalidate(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_one();
    }

    fn break_link(&self) {
        self.broken.store(true, Ordering::SeqCst);
        self.invalidate();
    }

    fn connected(&self) -> bool {
        !self.broken.load(Ordering::SeqCst)
            && self.client.get().is_some_and(|client| {
                client.connection_state() == async_nats::connection::State::Connected
            })
    }

    fn ready(&self) -> bool {
        self.ready_revision.load(Ordering::SeqCst) == self.revision.load(Ordering::SeqCst)
            && self.connected()
    }
}

struct Publish {
    subject: Box<str>,
    payload: Box<[u8]>,
    link: Weak<Link>,
    revision: u64,
    deadline: Instant,
    result: oneshot::Sender<PublishOutcome>,
    phase: Arc<AtomicU8>,
}

struct Retained {
    payload: Box<[u8]>,
    result: oneshot::Sender<PublishOutcome>,
    phase: Arc<AtomicU8>,
    deadline: Instant,
}
impl Retained {
    fn pending(&self) -> bool {
        !self.result.is_closed()
            && self.phase.load(Ordering::SeqCst) == PENDING
            && Instant::now() < self.deadline
    }
}
struct CancelUnstarted(Arc<AtomicU8>);
impl Drop for CancelUnstarted {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(PENDING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst);
    }
}

struct Request {
    subject: Box<str>,
    payload: Box<[u8]>,
    link: Weak<Link>,
    revision: u64,
    deadline: Instant,
    result: oneshot::Sender<Result<Vec<u8>, RequestError>>,
}

enum Outbound {
    Publish(Publish),
    Request(Request),
    Retained(Retained),
}

impl Outbound {
    fn disconnected(self) {
        match self {
            Self::Publish(publish) => {
                let _ = publish.result.send(PublishOutcome::NoConnection);
            }
            Self::Request(request) => {
                let _ = request.result.send(Err(RequestError::NoConnection));
            }
            Self::Retained(publish) => {
                let _ = publish.result.send(PublishOutcome::NoConnection);
            }
        }
    }
}

struct PendingRequest {
    revision: u64,
    deadline: Instant,
    result: oneshot::Sender<Result<Vec<u8>, RequestError>>,
}

struct Requests {
    inbox: String,
    replies: async_nats::Subscriber,
    sequence: u64,
    pending: HashMap<String, PendingRequest>,
}

impl Requests {
    async fn new(client: &async_nats::Client) -> Result<Self, ()> {
        let inbox = client.new_inbox();
        let replies = client
            .subscribe(format!("{inbox}.*"))
            .await
            .map_err(|_| ())?;
        Ok(Self {
            inbox,
            replies,
            sequence: 0,
            pending: HashMap::new(),
        })
    }

    fn expire(&mut self, link: &Link) {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(subject, request)| {
                let reason =
                    if !link.ready() || request.revision != link.revision.load(Ordering::SeqCst) {
                        Some(RequestError::NoConnection)
                    } else if request.result.is_closed() || Instant::now() >= request.deadline {
                        Some(RequestError::TimedOut)
                    } else {
                        None
                    };
                reason.map(|reason| (subject.clone(), reason))
            })
            .collect();
        for (subject, reason) in expired {
            if let Some(request) = self.pending.remove(&subject) {
                let _ = request.result.send(Err(reason));
            }
        }
    }

    async fn submit(&mut self, client: &async_nats::Client, link: &Arc<Link>, request: Request) {
        self.expire(link);
        if request.result.is_closed() {
            return;
        }
        let rejected = if !link.ready()
            || request.revision != link.revision.load(Ordering::SeqCst)
            || !request
                .link
                .upgrade()
                .is_some_and(|owner| Arc::ptr_eq(&owner, link))
        {
            Some(RequestError::NoConnection)
        } else if Instant::now() >= request.deadline {
            Some(RequestError::TimedOut)
        } else if self.pending.len() >= MAX_PENDING_REQUESTS {
            Some(RequestError::Overloaded)
        } else {
            None
        };
        if let Some(error) = rejected {
            let _ = request.result.send(Err(error));
            return;
        }
        let Some(sequence) = self.sequence.checked_add(1) else {
            link.break_link();
            let _ = request.result.send(Err(RequestError::NoConnection));
            return;
        };
        self.sequence = sequence;
        let reply = format!("{}.{}", self.inbox, sequence);
        let submitted = timeout_at(
            request.deadline,
            client.publish_with_reply(
                request.subject.into_string(),
                reply.clone(),
                request.payload.into_vec().into(),
            ),
        )
        .await;
        match submitted {
            Ok(Ok(())) => {
                self.pending.insert(
                    reply,
                    PendingRequest {
                        revision: request.revision,
                        deadline: request.deadline,
                        result: request.result,
                    },
                );
            }
            Ok(Err(_)) => {
                let _ = request.result.send(Err(RequestError::Invalid));
            }
            Err(_) => {
                let _ = request.result.send(Err(RequestError::TimedOut));
            }
        }
    }

    fn receive(&mut self, link: &Link, reply: async_nats::Message) {
        let Some(request) = self.pending.remove(reply.subject.as_str()) else {
            return;
        };
        let result = if !link.ready() || request.revision != link.revision.load(Ordering::SeqCst) {
            Err(RequestError::NoConnection)
        } else if Instant::now() >= request.deadline {
            Err(RequestError::TimedOut)
        } else if reply.status == Some(async_nats::StatusCode::NO_RESPONDERS) {
            Err(RequestError::NoResponders)
        } else if reply.status.is_some() || reply.payload.len() > MAX_PUBLISH_BYTES {
            Err(RequestError::Invalid)
        } else {
            Ok(reply.payload.to_vec())
        };
        let _ = request.result.send(result);
    }
}

struct Shared {
    url: Option<String>,
    name: String,
    link: Mutex<Option<Arc<Link>>>,
    registrations: Mutex<HashMap<u64, Registration>>,
    next_id: AtomicU64,
    changed: Notify,
    tx: mpsc::Sender<Outbound>,
    rx: Mutex<Option<mpsc::Receiver<Outbound>>>,
}

impl Shared {
    fn link(&self) -> Option<Arc<Link>> {
        self.link.lock().clone()
    }

    fn invalidate(&self) {
        if let Some(link) = self.link() {
            link.invalidate();
        }
        self.changed.notify_one();
    }
}

impl SubscriptionRegistry for Shared {
    fn cancel(&self, id: u64) {
        let registration = self.registrations.lock().remove(&id);
        if let Some(registration) = registration {
            self.invalidate();
            if let Some(task) = registration.live {
                task.abort();
            }
        }
    }
}

/// Bounded, incarnation-scoped core-NATS exchanges. Only the supervisor activates subscriptions
/// and publishes, so registration races cannot create duplicate delivery loops.
pub struct BrokerBus {
    shared: Arc<Shared>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl BrokerBus {
    pub fn new(url: Option<String>, name: impl Into<String>) -> Self {
        let (tx, rx) = mpsc::channel(OUTBOUND_CAPACITY);
        Self {
            shared: Arc::new(Shared {
                url: url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty()),
                name: name.into(),
                link: Mutex::new(None),
                registrations: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(0),
                changed: Notify::new(),
                tx,
                rx: Mutex::new(Some(rx)),
            }),
            task: Mutex::new(None),
        }
    }

    fn register(
        &self,
        subject: &str,
        queue: Option<&str>,
        handler: NatsHandler,
        restored: Option<Arc<Notify>>,
    ) -> NatsSubscription {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        self.shared.registrations.lock().insert(
            id,
            Registration {
                subject: subject.into(),
                queue: queue.map(str::to_string),
                handler,
                live: None,
                restoration: restored.map(|signal| Restoration {
                    signal,
                    last_fence: None,
                }),
            },
        );
        self.shared.invalidate();
        NatsSubscription {
            registry: Arc::downgrade(&self.shared) as Weak<dyn SubscriptionRegistry>,
            id,
        }
    }

    async fn exchange(&self, subject: &str, payload: Vec<u8>) -> Result<Vec<u8>, RequestError> {
        let Some(link) = self.shared.link().filter(|link| link.ready()) else {
            return Err(RequestError::NoConnection);
        };
        if subject.len().saturating_add(payload.len()) > MAX_PUBLISH_BYTES {
            return Err(RequestError::Invalid);
        }
        let (result, receive) = oneshot::channel();
        let deadline = Instant::now() + BROKER_DEADLINE;
        let revision = link.revision.load(Ordering::SeqCst);
        self.shared
            .tx
            .try_send(Outbound::Request(Request {
                subject: subject.into(),
                payload: payload.into_boxed_slice(),
                link: Arc::downgrade(&link),
                revision,
                deadline,
                result,
            }))
            .map_err(|_| RequestError::Overloaded)?;
        let owner = Arc::downgrade(&link);
        drop(link);
        let result = timeout_at(deadline, receive)
            .await
            .map_err(|_| RequestError::TimedOut)?
            .unwrap_or(Err(RequestError::NoConnection));
        if !owner
            .upgrade()
            .is_some_and(|link| link.ready() && link.revision.load(Ordering::SeqCst) == revision)
        {
            return Err(RequestError::NoConnection);
        }
        result
    }
}

impl Drop for BrokerBus {
    fn drop(&mut self) {
        if let Some(link) = self.shared.link() {
            link.break_link();
        }
        if let Some(task) = self.task.lock().take() {
            task.abort();
        }
    }
}

#[async_trait::async_trait]
impl NatsBus for BrokerBus {
    fn is_enabled(&self) -> bool {
        self.shared.url.is_some()
    }

    fn is_connected(&self) -> bool {
        self.shared.link().is_some_and(|link| link.connected())
    }

    fn is_ready(&self) -> bool {
        !self.is_enabled() || self.shared.link().is_some_and(|link| link.ready())
    }

    fn connect(&self) {
        if !self.is_enabled() {
            return;
        }
        let mut task = self.task.lock();
        if let Some(rx) = self.shared.rx.lock().take() {
            *task = Some(crate::shared::task::spawn(supervise(
                self.shared.clone(),
                rx,
            )));
        }
    }

    fn subscribe(
        &self,
        subject: &str,
        queue: Option<&str>,
        handler: NatsHandler,
    ) -> NatsSubscription {
        self.register(subject, queue, handler, None)
    }

    fn subscribe_with_restore(
        &self,
        subject: &str,
        queue: Option<&str>,
        handler: NatsHandler,
        restored: Arc<Notify>,
    ) -> NatsSubscription {
        self.register(subject, queue, handler, Some(restored))
    }

    async fn publish(&self, subject: &str, payload: Vec<u8>) -> PublishOutcome {
        let Some(link) = self.shared.link().filter(|link| link.ready()) else {
            return PublishOutcome::NoConnection;
        };
        if subject.len().saturating_add(payload.len()) > MAX_PUBLISH_BYTES {
            return PublishOutcome::Failed;
        }
        let (result, receive) = oneshot::channel();
        let deadline = Instant::now() + BROKER_DEADLINE;
        let phase = Arc::new(AtomicU8::new(PENDING));
        let publish = Publish {
            subject: subject.into(),
            payload: payload.into_boxed_slice(),
            link: Arc::downgrade(&link),
            revision: link.revision.load(Ordering::SeqCst),
            deadline,
            result,
            phase: phase.clone(),
        };
        if self.shared.tx.try_send(Outbound::Publish(publish)).is_err() {
            return PublishOutcome::Failed;
        }
        let current = Arc::downgrade(&link);
        drop(link);
        match timeout_at(deadline, receive).await {
            Ok(Ok(outcome)) => outcome,
            _ => {
                if phase
                    .compare_exchange(PENDING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    return PublishOutcome::Failed;
                }
                if let Some(link) = current.upgrade() {
                    link.break_link();
                }
                PublishOutcome::Unconfirmed
            }
        }
    }

    async fn publish_statistical_disconnect(
        &self,
        payload: Vec<u8>,
        deadline: Instant,
    ) -> PublishOutcome {
        use crate::protocol::bus::statistics::{Event, Observation};
        if !self.is_enabled() {
            return PublishOutcome::NoConnection;
        }
        if Instant::now() >= deadline {
            return PublishOutcome::Failed;
        }
        if payload
            .len()
            .saturating_add(crate::protocol::bus::statistics::OBSERVATIONS_SUBJECT.len())
            > MAX_PUBLISH_BYTES
            || !Observation::decode(&payload)
                .is_some_and(|observation| matches!(observation.event, Event::Disconnect { .. }))
        {
            return PublishOutcome::Failed;
        }
        let (result, receive) = oneshot::channel();
        let phase = Arc::new(AtomicU8::new(PENDING));
        let _cancel = CancelUnstarted(phase.clone());
        let exchange = async {
            if self
                .shared
                .tx
                .send(Outbound::Retained(Retained {
                    payload: payload.into_boxed_slice(),
                    result,
                    phase: phase.clone(),
                    deadline,
                }))
                .await
                .is_err()
            {
                return PublishOutcome::NoConnection;
            }
            receive.await.unwrap_or_else(|_| {
                if phase.load(Ordering::SeqCst) == SUBMITTING {
                    PublishOutcome::Unconfirmed
                } else {
                    PublishOutcome::NoConnection
                }
            })
        };
        match timeout_at(deadline, exchange).await {
            Ok(outcome) => outcome,
            Err(_)
                if phase
                    .compare_exchange(PENDING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok() =>
            {
                PublishOutcome::Failed
            }
            Err(_) => PublishOutcome::Unconfirmed,
        }
    }

    async fn flush(&self) -> bool {
        let Some(link) = self.shared.link().filter(|link| link.ready()) else {
            return false;
        };
        let revision = link.revision.load(Ordering::SeqCst);
        let Some(client) = link.client.get() else {
            return false;
        };
        matches!(timeout(BROKER_DEADLINE, client.flush()).await, Ok(Ok(())))
            && link.ready()
            && link.revision.load(Ordering::SeqCst) == revision
    }

    async fn statistics_control(&self, payload: Vec<u8>) -> Result<Vec<u8>, RequestError> {
        use crate::protocol::bus::statistics::{PRODUCER_SUBJECT, ProducerRequest};
        ProducerRequest::decode(&payload).ok_or(RequestError::Invalid)?;
        self.exchange(PRODUCER_SUBJECT, payload).await
    }

    async fn request(&self, subject: &str, payload: Vec<u8>) -> Result<Vec<u8>, RequestError> {
        self.exchange(subject, payload).await
    }
}

struct LinkLifetime(Arc<Shared>, Arc<Link>);

impl Drop for LinkLifetime {
    fn drop(&mut self) {
        self.1.break_link();
        self.0.link.lock().take();
        for registration in self.0.registrations.lock().values_mut() {
            if let Some(task) = registration.live.take() {
                task.abort();
            }
        }
        super::metrics::nats_connected(false);
    }
}

struct Fence {
    inbox: String,
    replies: async_nats::Subscriber,
    sequence: u64,
}

impl Fence {
    async fn new(client: &async_nats::Client) -> Result<Self, ()> {
        let inbox = client.new_inbox();
        let replies = client.subscribe(inbox.clone()).await.map_err(|_| ())?;
        Ok(Self {
            inbox,
            replies,
            sequence: 0,
        })
    }

    async fn confirm(&mut self, client: &async_nats::Client) -> Result<(), ()> {
        self.sequence = self.sequence.checked_add(1).ok_or(())?;
        let expected = self.sequence.to_be_bytes();
        client
            .publish(self.inbox.clone(), expected.to_vec().into())
            .await
            .map_err(|_| ())?;
        while let Some(reply) = self.replies.next().await {
            if reply.payload.as_ref() == expected {
                return Ok(());
            }
        }
        Err(())
    }
}

fn options(shared: &Shared, link: &Arc<Link>) -> async_nats::ConnectOptions {
    let link = Arc::downgrade(link);
    async_nats::ConnectOptions::new()
        .name(shared.name.clone())
        .client_capacity(OUTBOUND_CAPACITY)
        .subscription_capacity(1024)
        .event_callback(move |event| {
            let link = link.clone();
            async move {
                if let Some(link) = link.upgrade() {
                    match event {
                        async_nats::Event::Connected | async_nats::Event::Disconnected => {
                            link.invalidate()
                        }
                        async_nats::Event::Closed
                        | async_nats::Event::SlowConsumer(_)
                        | async_nats::Event::ServerError(_)
                        | async_nats::Event::ClientError(_) => link.break_link(),
                        _ => {}
                    }
                }
            }
        })
}

async fn supervise(shared: Arc<Shared>, mut rx: mpsc::Receiver<Outbound>) {
    // connect() spawns this only for an enabled bus.
    let Some(url) = shared.url.clone() else {
        tracing::error!("NATS link supervisor started without a URL");
        return;
    };
    let mut delay = RECONNECT_DELAY;
    let mut retained = None;
    loop {
        let link = Arc::new(Link::default());
        *shared.link.lock() = Some(link.clone());
        let lifetime = LinkLifetime(shared.clone(), link.clone());
        match options(&shared, &link).connect(&url).await {
            Ok(client) => {
                let _ = link.client.set(client);
                tracing::info!("NATS link socket connected; awaiting broker round trip");
                let connected = Instant::now();
                run(&shared, &link, &mut rx, &mut retained).await;
                // A socket the broker accepts and drops at once is a failure
                // for the backoff: the delay resets after a link that held.
                if connected.elapsed() >= PROBE_INTERVAL {
                    delay = RECONNECT_DELAY;
                }
                tracing::warn!("NATS link broker exchange ended; rebuilding");
            }
            Err(_) => tracing::warn!("NATS link broker connect failed"),
        }
        drop(lifetime);
        drop(link);
        retain_head(&mut rx, &mut retained);
        tokio::time::sleep(delay.mul_f64(0.5 + rand::random::<f64>() * 0.5)).await;
        delay = delay.saturating_mul(2).min(Duration::from_secs(5));
    }
}

// Hold only one unsubmitted terminal head across link rebuilds. Remaining work
// stays in the existing bounded channel; ordinary commands keep their own fences.
fn retain_head(rx: &mut mpsc::Receiver<Outbound>, retained: &mut Option<Retained>) {
    if retained.as_ref().is_some_and(|publish| !publish.pending()) {
        *retained = None;
    }
    while retained.is_none() {
        let Ok(outbound) = rx.try_recv() else {
            break;
        };
        match outbound {
            Outbound::Retained(publish) if publish.pending() => *retained = Some(publish),
            other => other.disconnected(),
        }
    }
}

async fn submit_retained<F, Fut, E, C>(mut publish: Retained, submit: F, current: C)
where
    F: FnOnce(Box<[u8]>) -> Fut,
    Fut: std::future::Future<Output = Result<(), E>>,
    C: FnOnce() -> bool,
{
    if publish.result.is_closed()
        || publish
            .phase
            .compare_exchange(PENDING, SUBMITTING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return;
    }
    // Taking the head and marking SUBMITTING commits this single SDK attempt.
    // Neither an SDK error nor cancellation can restore it for another link.
    if Instant::now() >= publish.deadline {
        let _ = publish.result.send(PublishOutcome::Failed);
        return;
    }
    let sdk_deadline = publish.deadline.min(Instant::now() + BROKER_DEADLINE);
    let submission = submit(publish.payload);
    tokio::pin!(submission);
    let outcome = tokio::select! {
        biased;
        _ = publish.result.closed() => return,
        _ = tokio::time::sleep_until(sdk_deadline) => PublishOutcome::Unconfirmed,
        result = &mut submission => if result.is_ok() && current() { PublishOutcome::Submitted } else { PublishOutcome::Unconfirmed },
    };
    let _ = publish.result.send(outcome);
}

async fn activate(shared: &Shared, link: &Arc<Link>) -> Result<(), ()> {
    let registrations: Vec<_> = shared
        .registrations
        .lock()
        .iter()
        .filter(|(_, registration)| registration.live.is_none())
        .map(|(id, registration)| {
            (
                *id,
                registration.subject.clone(),
                registration.queue.clone(),
                registration.handler.clone(),
            )
        })
        .collect();
    let client = link.client.get().ok_or(())?;
    for (id, subject, queue, handler) in registrations {
        let mut subscriber = match queue {
            Some(queue) => client.queue_subscribe(subject, queue).await,
            None => client.subscribe(subject).await,
        }
        .map_err(|_| ())?;
        let current_link = Arc::downgrade(link);
        let live = crate::shared::task::spawn(async move {
            while let Some(message) = subscriber.next().await {
                invoke(&handler, message.subject.as_str(), &message.payload);
            }
            if let Some(link) = current_link.upgrade() {
                link.break_link();
            }
        });
        match shared.registrations.lock().get_mut(&id) {
            Some(registration) => registration.live = Some(live),
            None => live.abort(),
        }
    }
    Ok(())
}

async fn restore(shared: &Shared, link: &Arc<Link>, fence: &mut Fence) -> Result<(), ()> {
    if !link.connected() {
        super::metrics::nats_connected(false);
        return Ok(());
    }
    let revision = link.revision.load(Ordering::SeqCst);
    let client = link.client.get().ok_or(())?;
    let stats = client.statistics();
    let connects = stats.connects.load(Ordering::Relaxed);
    timeout(BROKER_DEADLINE, async {
        activate(shared, link).await?;
        fence.confirm(client).await
    })
    .await
    .map_err(|_| ())??;
    let mut registrations = shared.registrations.lock();
    let registrations_live = registrations.values().all(|registration| {
        registration
            .live
            .as_ref()
            .is_some_and(|task| !task.is_finished())
    });
    if registrations_live {
        link.ready_revision.store(revision, Ordering::SeqCst);
        // The supervisor can replace a client, and the SDK can reconnect within one client.
        // A registration change or a periodic probe on the same connection only renews readiness.
        if link.ready() && stats.connects.load(Ordering::Relaxed) == connects {
            for restoration in registrations
                .values_mut()
                .filter_map(|r| r.restoration.as_mut())
            {
                restoration.fenced(link, connects);
            }
        }
    }
    drop(registrations);
    super::metrics::nats_connected(link.ready());
    Ok(())
}

async fn run(
    shared: &Shared,
    link: &Arc<Link>,
    rx: &mut mpsc::Receiver<Outbound>,
    retained: &mut Option<Retained>,
) {
    let Some(client) = link.client.get() else {
        tracing::error!("NATS link ran without a connected client");
        return;
    };
    let Ok(Ok(mut fence)) = timeout(BROKER_DEADLINE, Fence::new(client)).await else {
        return;
    };
    let Ok(Ok(mut requests)) = timeout(BROKER_DEADLINE, Requests::new(client)).await else {
        return;
    };
    let mut expiry = tokio::time::interval(Duration::from_millis(100));
    expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut probe = tokio::time::interval(PROBE_INTERVAL);
    probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if link.broken.load(Ordering::SeqCst) {
            return;
        }
        if let Some(pending) = retained.as_ref() {
            if !pending.pending() {
                *retained = None;
                continue;
            }
            // Queue this client's existing SUB commands before its terminal PUB.
            // This does not wait for or grant admission readiness.
            if !matches!(
                timeout(BROKER_DEADLINE, activate(shared, link)).await,
                Ok(Ok(()))
            ) {
                return;
            }
            if link.broken.load(Ordering::SeqCst) {
                return;
            }
            let Some(publish) = retained.take_if(|publish| publish.pending()) else {
                *retained = None;
                continue;
            };
            let revision = link.revision.load(Ordering::SeqCst);
            submit_retained(
                publish,
                |payload| {
                    client.publish(
                        crate::protocol::bus::statistics::OBSERVATIONS_SUBJECT,
                        payload.into_vec().into(),
                    )
                },
                || link.connected() && link.revision.load(Ordering::SeqCst) == revision,
            )
            .await;
            continue;
        }
        tokio::select! {
            _ = expiry.tick() => requests.expire(link),
            reply = requests.replies.next() => {
                let Some(reply) = reply else { return };
                requests.receive(link, reply);
            }
            _ = probe.tick() => {
                if restore(shared, link, &mut fence).await.is_err() { return; }
            }
            _ = link.changed.notified() => {
                if link.broken.load(Ordering::SeqCst) || restore(shared, link, &mut fence).await.is_err() { return; }
            }
            _ = shared.changed.notified() => {
                if restore(shared, link, &mut fence).await.is_err() { return; }
            }
            outbound = rx.recv() => {
                let Some(outbound) = outbound else { return };
                let publish = match outbound {
                    Outbound::Request(request) => {
                        requests.submit(client, link, request).await;
                        continue;
                    }
                    Outbound::Publish(publish) => publish,
                    Outbound::Retained(publish) => {
                        *retained = Some(publish);
                        continue;
                    }
                };
                if publish.result.is_closed() { continue; }
                if !link.ready() || publish.revision != link.revision.load(Ordering::SeqCst)
                    || !publish.link.upgrade().is_some_and(|owner| Arc::ptr_eq(&owner, link)) {
                    let _ = publish.result.send(PublishOutcome::NoConnection);
                    continue;
                }
                if Instant::now() >= publish.deadline {
                    let _ = publish.result.send(PublishOutcome::Failed);
                    continue;
                }
                if publish.phase.compare_exchange(PENDING, SUBMITTING, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                    let _ = publish.result.send(PublishOutcome::Failed);
                    continue;
                }
                let outcome = timeout_at(publish.deadline, async {
                    client.publish(publish.subject.into_string(), publish.payload.into_vec().into())
                        .await.map_err(|_| PublishOutcome::Failed)?;
                    if link.ready() && publish.revision == link.revision.load(Ordering::SeqCst) {
                        Ok(PublishOutcome::Submitted)
                    } else {
                        Err(PublishOutcome::Unconfirmed)
                    }
                }).await.unwrap_or(Err(PublishOutcome::Unconfirmed)).unwrap_or_else(|outcome| outcome);
                let _ = publish.result.send(outcome);
                if outcome == PublishOutcome::Unconfirmed { return; }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn retained_sdk_deadline_and_link_changes_leave_submission_unconfirmed() {
        for (blocked, changed, queued_for) in [
            (true, false, Duration::ZERO),
            (true, false, BROKER_DEADLINE / 2),
            (false, true, Duration::ZERO),
            (false, false, Duration::ZERO),
        ] {
            let (result, receipt) = oneshot::channel();
            let phase = Arc::new(AtomicU8::new(PENDING));
            let current = AtomicBool::new(true);
            let deadline = Instant::now() + BROKER_DEADLINE;
            tokio::time::advance(queued_for).await;
            let started = Instant::now();
            submit_retained(
                Retained {
                    payload: terminal_payload(1).into_boxed_slice(),
                    result,
                    phase: phase.clone(),
                    deadline,
                },
                |_| async {
                    if blocked {
                        std::future::pending::<()>().await;
                    }
                    current.store(!changed, Ordering::SeqCst);
                    Ok::<(), ()>(())
                },
                || current.load(Ordering::SeqCst),
            )
            .await;
            assert_eq!(
                started.elapsed(),
                if blocked {
                    BROKER_DEADLINE - queued_for
                } else {
                    Duration::ZERO
                }
            );
            assert_eq!(
                receipt.await.unwrap(),
                if blocked || changed {
                    PublishOutcome::Unconfirmed
                } else {
                    PublishOutcome::Submitted
                }
            );
            assert_eq!(
                phase.load(Ordering::SeqCst),
                SUBMITTING,
                "a timed-out or changed SDK attempt cannot be replayed"
            );
        }
    }

    fn terminal_payload(sequence: u64) -> Vec<u8> {
        crate::protocol::bus::statistics::Observation {
            version: 2,
            incarnation: uuid::Uuid::nil(),
            generation: 1,
            producer: uuid::Uuid::nil(),
            sequence,
            event: crate::protocol::bus::statistics::Event::Disconnect {
                address: "wallet".into(),
            },
        }
        .encode()
        .unwrap()
    }

    #[tokio::test]
    async fn retained_capability_rejects_every_non_disconnect_payload() {
        let bus = BrokerBus::new(Some("nats://127.0.0.1:1".into()), "terminal-kind");
        assert_eq!(
            bus.statistics_control(vec![]).await,
            Err(RequestError::Invalid)
        );
        assert_eq!(
            bus.statistics_control(
                crate::protocol::bus::statistics::ProducerRequest::Status
                    .encode()
                    .unwrap()
            )
            .await,
            Err(RequestError::NoConnection)
        );
        let heartbeat = crate::protocol::bus::statistics::Observation {
            version: 2,
            incarnation: uuid::Uuid::nil(),
            generation: 1,
            producer: uuid::Uuid::nil(),
            sequence: 1,
            event: crate::protocol::bus::statistics::Event::Heartbeat {
                address: "wallet".into(),
                position: [0.; 3],
            },
        }
        .encode()
        .unwrap();
        for payload in [heartbeat, vec![], vec![0; MAX_PUBLISH_BYTES + 1]] {
            assert_eq!(
                bus.publish_statistical_disconnect(payload, Instant::now() + BROKER_DEADLINE)
                    .await,
                PublishOutcome::Failed
            );
        }
        assert!(bus.shared.rx.lock().as_ref().unwrap().is_empty());
    }

    #[tokio::test]
    async fn terminal_submission_waits_for_capacity_without_admission_readiness() {
        let bus = BrokerBus::new(Some("nats://127.0.0.1:1".into()), "terminal-capacity");
        let mut rx = bus.shared.rx.lock().take().unwrap();
        let mut receipts = Vec::new();
        for _ in 0..OUTBOUND_CAPACITY {
            let (result, receipt) = oneshot::channel();
            receipts.push(receipt);
            bus.shared
                .tx
                .try_send(Outbound::Retained(Retained {
                    payload: terminal_payload(1).into_boxed_slice(),
                    deadline: Instant::now() + BROKER_DEADLINE,
                    result,
                    phase: Arc::new(AtomicU8::new(PENDING)),
                }))
                .unwrap_or_else(|_| panic!("queue capacity"));
        }
        {
            let cancelled = bus.publish_statistical_disconnect(
                terminal_payload(3),
                Instant::now() + BROKER_DEADLINE,
            );
            tokio::pin!(cancelled);
            assert!(futures::poll!(cancelled.as_mut()).is_pending());
        }
        let waiting = bus
            .publish_statistical_disconnect(terminal_payload(2), Instant::now() + BROKER_DEADLINE);
        tokio::pin!(waiting);
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        assert_eq!(rx.len(), OUTBOUND_CAPACITY);
        assert_eq!(
            bus.publish("test.ordinary", vec![1]).await,
            PublishOutcome::NoConnection
        );
        rx.recv().await.unwrap().disconnected();
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        assert_eq!(rx.len(), OUTBOUND_CAPACITY);
        for _ in 1..OUTBOUND_CAPACITY {
            rx.recv().await.unwrap().disconnected();
        }
        let Outbound::Retained(terminal) = rx.recv().await.unwrap() else {
            panic!("terminal queued")
        };
        assert_eq!(terminal.payload.as_ref(), terminal_payload(2));
        terminal.result.send(PublishOutcome::Submitted).unwrap();
        assert_eq!(waiting.await, PublishOutcome::Submitted);
        assert!(
            rx.is_empty(),
            "cancelled capacity waiters must not enqueue later"
        );
    }

    #[tokio::test]
    async fn cancelled_terminal_heads_cannot_publish_after_a_link_rebuild() {
        let bus = BrokerBus::new(Some("nats://127.0.0.1:1".into()), "terminal-cancel");
        let mut rx = bus.shared.rx.lock().take().unwrap();
        {
            let waiting = bus.publish_statistical_disconnect(
                terminal_payload(1),
                Instant::now() + BROKER_DEADLINE,
            );
            tokio::pin!(waiting);
            assert!(futures::poll!(waiting.as_mut()).is_pending());
        }
        let mut retained = None;
        retain_head(&mut rx, &mut retained);
        assert!(
            retained.is_none(),
            "cancelled queued work must be discarded before submission"
        );
        assert!(rx.is_empty());
        let waiting = bus
            .publish_statistical_disconnect(terminal_payload(2), Instant::now() + BROKER_DEADLINE);
        tokio::pin!(waiting);
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        retain_head(&mut rx, &mut retained);
        assert!(retained.is_some());
        for _ in 0..3 {
            retain_head(&mut rx, &mut retained);
        }
        assert!(rx.is_empty());
        let attempts = AtomicU64::new(0);
        submit_retained(
            retained.take().unwrap(),
            |_| async {
                attempts.fetch_add(1, Ordering::Relaxed);
                Err::<(), ()>(())
            },
            || true,
        )
        .await;
        assert_eq!(waiting.await, PublishOutcome::Unconfirmed);
        retain_head(&mut rx, &mut retained);
        assert!(
            retained.is_none(),
            "an SDK attempt is never restored for another link"
        );
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        let (result, receipt) = oneshot::channel();
        let phase = Arc::new(AtomicU8::new(PENDING));
        let started = phase.clone();
        let submission = tokio::spawn(submit_retained(
            Retained {
                payload: terminal_payload(3).into_boxed_slice(),
                deadline: Instant::now() + BROKER_DEADLINE,
                result,
                phase,
            },
            |_| std::future::pending::<Result<(), ()>>(),
            || true,
        ));
        timeout(Duration::from_secs(1), async {
            while started.load(Ordering::SeqCst) != SUBMITTING {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(receipt);
        timeout(Duration::from_secs(1), submission)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            started.load(Ordering::SeqCst),
            SUBMITTING,
            "cancelled SDK attempts never return to pending"
        );
        let waiting = bus
            .publish_statistical_disconnect(terminal_payload(4), Instant::now() + BROKER_DEADLINE);
        tokio::pin!(waiting);
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        let Outbound::Retained(uncertain) = rx.recv().await.unwrap() else {
            panic!("terminal queued")
        };
        uncertain.phase.store(SUBMITTING, Ordering::SeqCst);
        drop(uncertain);
        assert_eq!(
            waiting.await,
            PublishOutcome::Unconfirmed,
            "worker exit after SDK start cannot prove non-submission"
        );
    }

    #[tokio::test]
    async fn retained_head_is_bounded_and_cancellation_before_sdk_start_prevents_publication() {
        let (tx, mut rx) = mpsc::channel(OUTBOUND_CAPACITY);
        let (result, receipt) = oneshot::channel();
        let phase = Arc::new(AtomicU8::new(PENDING));
        tx.send(Outbound::Retained(Retained {
            payload: terminal_payload(1).into_boxed_slice(),
            deadline: Instant::now() + BROKER_DEADLINE,
            result,
            phase: phase.clone(),
        }))
        .await
        .unwrap_or_else(|_| panic!("queue capacity"));
        let mut head = None;
        retain_head(&mut rx, &mut head);
        let mut others = Vec::new();
        for _ in 0..OUTBOUND_CAPACITY {
            let (result, receipt) = oneshot::channel();
            others.push(receipt);
            tx.try_send(Outbound::Retained(Retained {
                payload: terminal_payload(2).into_boxed_slice(),
                deadline: Instant::now() + BROKER_DEADLINE,
                result,
                phase: Arc::new(AtomicU8::new(PENDING)),
            }))
            .unwrap_or_else(|_| panic!("queue capacity"));
        }
        retain_head(&mut rx, &mut head);
        assert_eq!(
            rx.len(),
            OUTBOUND_CAPACITY,
            "only one unsubmitted head may leave the bounded queue"
        );
        phase.store(CANCELLED, Ordering::SeqCst);
        let attempts = AtomicU64::new(0);
        submit_retained(
            head.take().unwrap(),
            |_| {
                attempts.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Ok::<(), ()>(()))
            },
            || true,
        )
        .await;
        assert_eq!(attempts.load(Ordering::Relaxed), 0);
        assert!(receipt.await.is_err());
        let (result, receipt) = oneshot::channel();
        submit_retained(
            Retained {
                payload: terminal_payload(3).into_boxed_slice(),
                result,
                phase: Arc::new(AtomicU8::new(PENDING)),
                deadline: Instant::now(),
            },
            |_| {
                attempts.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Ok::<(), ()>(()))
            },
            || true,
        )
        .await;
        assert_eq!(
            attempts.load(Ordering::Relaxed),
            0,
            "absolute expiry blocks late SDK entry independently of caller cancellation"
        );
        assert_eq!(receipt.await.unwrap(), PublishOutcome::Failed);
    }

    #[tokio::test]
    #[ignore = "requires BUS_PUBLISH_TEST_URL pointing to an isolated test-owned broker"]
    async fn publish_submits_without_a_per_message_broker_fence() {
        let url = std::env::var("BUS_PUBLISH_TEST_URL").expect("test-owned broker URL");
        let observer = async_nats::connect(url.clone()).await.unwrap();
        let mut fences = observer.subscribe("_INBOX.>").await.unwrap();
        let mut positions = observer.subscribe("test.position").await.unwrap();
        observer.flush().await.unwrap();
        let bus = BrokerBus::new(Some(url), "publish-without-fence-test");
        bus.connect();
        timeout(Duration::from_secs(12), async {
            while !bus.is_ready() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("ready");
        // Startup/readiness exchanges are independent of publication.
        while timeout(Duration::from_millis(50), fences.next())
            .await
            .is_ok()
        {}
        for sequence in 0_u8..32 {
            assert_eq!(
                bus.publish("test.position", vec![sequence]).await,
                PublishOutcome::Submitted
            );
            let message = timeout(Duration::from_secs(2), positions.next())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(message.payload.as_ref(), &[sequence]);
        }
        assert!(
            timeout(Duration::from_millis(100), fences.next())
                .await
                .is_err(),
            "ordinary publications must not generate private-inbox confirmation traffic"
        );
        // The periodic transport fence remains: it does not acknowledge these publications.
        assert!(
            timeout(Duration::from_secs(6), fences.next())
                .await
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_late_probe_cannot_overwrite_newer_link_invalidation() {
        let link = Link::default();
        let probed = link.revision.load(Ordering::SeqCst);
        link.invalidate();
        link.ready_revision.store(probed, Ordering::SeqCst);
        assert_ne!(
            link.ready_revision.load(Ordering::SeqCst),
            link.revision.load(Ordering::SeqCst)
        );
        assert!(!link.ready());
    }

    #[tokio::test]
    async fn registrations_are_owned_by_the_supervisor_and_cancelled_before_activation() {
        let bus = Arc::new(BrokerBus::new(Some("nats://127.0.0.1:1".into()), "test"));
        let mut racers = Vec::new();
        for _ in 0..8 {
            let bus = bus.clone();
            racers.push(tokio::spawn(async move {
                bus.subscribe("peer.*.cluster_change", Some("mint"), Arc::new(|_, _| {}))
            }));
        }
        let mut subscriptions = Vec::new();
        for racer in racers {
            subscriptions.push(racer.await.unwrap());
        }
        let registrations = bus.shared.registrations.lock();
        assert_eq!(registrations.len(), 8);
        assert!(
            registrations
                .values()
                .all(|registration| registration.live.is_none())
        );
        drop(registrations);
        drop(subscriptions);
        assert!(bus.shared.registrations.lock().is_empty());
    }
}

#[cfg(test)]
mod publish_load;
