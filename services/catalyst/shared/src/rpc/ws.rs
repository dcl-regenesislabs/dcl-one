//! A WebSocket as a dRPC [`Transport`]: binary frames in and out, ended by
//! `close` or by its [`SocketClose`] handle with the close frame asked for.

mod byte_budget;
mod idle;
mod ordinary;
use crate::casts::ApproxF64;
use byte_budget::ByteBudget;
pub use idle::{IdleAction, IdleTimer};
pub use ordinary::{OrdinaryQueueConfig, native_backpressure_limit};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::rpc::drpc::transport::{GuardedDelivery, GuardedSend, MAX_GUARDED_MESSAGE_BYTES};
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures::{SinkExt, StreamExt};
use tokio::sync::Mutex;
use tokio::sync::mpsc::{
    Receiver, Sender, UnboundedReceiver, UnboundedSender, channel, unbounded_channel,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::rpc::drpc::transport::{Transport, TransportError, TransportMessage};

/// The close the RPC layer's own `close` ends a live socket with (upstream
/// social-service-ea `ws-handler.ts`: `ws.end(1011, 'RPC transport closed')`).
pub const RPC_TRANSPORT_CLOSED: (u16, &str) = (1011, "RPC transport closed");

/// How long the writer may take to hand the close frame over, and to close.
const CLOSE_BUDGET: Duration = Duration::from_millis(100);

/// How the server ends one socket: every task serving it stops, and the
/// first close frame asked for is the one sent. A socket whose peer went
/// away ends without one.
#[derive(Default)]
pub struct SocketClose {
    ended: CancellationToken,
    frame: OnceLock<Option<(u16, &'static str)>>,
    observed_code: OnceLock<u16>,
}

impl SocketClose {
    /// Ends the socket with `code` and `reason`, unless it already ended.
    pub fn end(&self, code: u16, reason: &'static str) {
        if self.frame.set(Some((code, reason))).is_ok() {
            let _ = self.observed_code.set(code);
        }
        self.ended.cancel();
    }

    /// The received close code, or the local terminal code when no peer code exists.
    pub fn observed_code(&self) -> Option<u16> {
        self.observed_code.get().copied()
    }

    pub fn peer_closed(&self, code: u16) {
        if self.frame.set(None).is_ok() {
            let _ = self.observed_code.set(code);
        }
        self.ended.cancel();
    }

    /// The peer closed the socket: nothing more is sent.
    pub fn peer_gone(&self) {
        let _ = self.frame.set(None);
        self.ended.cancel();
    }

    pub fn is_ended(&self) -> bool {
        self.ended.is_cancelled()
    }

    pub async fn ended(&self) {
        self.ended.cancelled().await
    }

    /// The close frame to send; `None` while the socket lives or once its
    /// peer is gone.
    pub fn frame(&self) -> Option<(u16, &'static str)> {
        self.frame.get().copied().flatten()
    }
}

/// The close frame axum sends for `(code, reason)`.
pub fn close_message((code, reason): (u16, &'static str)) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }))
}

/// The socket as a [`Transport`]: a reader task feeds binary frames into an
/// unbounded queue (text, ping and pong are dropped), a writer task drains
/// the outbound queue; `close` or the [`SocketClose`] handle ends both, and
/// the writer then sends the handle's close frame (`RPC_TRANSPORT_CLOSED`
/// when the RPC layer closed the transport itself).
pub struct AxumWsTransport {
    inbound_rx: Mutex<UnboundedReceiver<TransportMessage>>,
    outbound_tx: UnboundedSender<OrdinaryOutbound>,
    ordinary: Option<Arc<ordinary::OrdinaryLane>>,
    guarded_tx: Sender<QueuedGuarded>,
    guarded_budget: Arc<ByteBudget>,
    closed: AtomicBool,
    close: Arc<SocketClose>,
    address: String,
}

impl AxumWsTransport {
    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn close_handle(&self) -> Arc<SocketClose> {
        self.close.clone()
    }

    /// The transport over `socket`, and the writer task, which finishes once
    /// the socket's close frame is out.
    pub fn spawn(
        socket: WebSocket,
        address: String,
        close: Arc<SocketClose>,
    ) -> (Self, JoinHandle<()>) {
        Self::spawn_with_idle(socket, address, close, IdleTimer::new(0))
    }

    pub fn spawn_with_idle(
        socket: WebSocket,
        address: String,
        close: Arc<SocketClose>,
        idle: IdleTimer,
    ) -> (Self, JoinHandle<()>) {
        Self::spawn_with_idle_and_backpressure(
            socket,
            address,
            close,
            idle,
            GUARDED_CAPACITY * MAX_GUARDED_MESSAGE_BYTES,
        )
    }

    pub fn spawn_with_idle_and_backpressure(
        socket: WebSocket,
        address: String,
        close: Arc<SocketClose>,
        idle: IdleTimer,
        max_backpressure: usize,
    ) -> (Self, JoinHandle<()>) {
        Self::spawn_configured(socket, address, close, idle, max_backpressure, None)
    }

    /// Opt-in source ordinary queue, sharing the existing writer and byte budget.
    /// The source Social handler also forwards authenticated text frames as
    /// their UTF-8 bytes; the legacy constructors keep dropping text frames.
    pub fn spawn_with_ordinary_queue<S>(
        socket: S,
        address: String,
        close: Arc<SocketClose>,
        idle: IdleTimer,
        max_backpressure: f64,
        ordinary: OrdinaryQueueConfig,
    ) -> (Self, JoinHandle<()>)
    where
        S: futures::Stream<Item = Result<Message, axum::Error>>
            + futures::Sink<Message, Error = axum::Error>
            + Unpin
            + Send
            + 'static,
    {
        ordinary
            .capacity(max_backpressure)
            .expect("validated ordinary queue");
        Self::spawn_configured(
            socket,
            address,
            close,
            idle,
            native_backpressure_limit(max_backpressure).expect("validated native backpressure"),
            Some((ordinary, max_backpressure)),
        )
    }

    fn spawn_configured<S>(
        socket: S,
        address: String,
        close: Arc<SocketClose>,
        idle: IdleTimer,
        max_backpressure: usize,
        ordinary_config: Option<(OrdinaryQueueConfig, f64)>,
    ) -> (Self, JoinHandle<()>)
    where
        S: futures::Stream<Item = Result<Message, axum::Error>>
            + futures::Sink<Message, Error = axum::Error>
            + Unpin
            + Send
            + 'static,
    {
        let (mut sink, mut stream) = socket.split();
        let (inbound_tx, inbound_rx) = unbounded_channel::<TransportMessage>();
        let (outbound_tx, outbound_rx) = unbounded_channel::<OrdinaryOutbound>();
        let budget = ByteBudget::new(max_backpressure);
        let ordinary = ordinary_config.map(|(config, raw_max_backpressure)| {
            ordinary::OrdinaryLane::new(
                config,
                outbound_tx.clone(),
                budget.clone(),
                close.clone(),
                raw_max_backpressure,
            )
        });
        let (guarded_tx, guarded_rx) = channel(GUARDED_CAPACITY);

        let reader_close = close.clone();
        let forward_text = ordinary_config.is_some();
        let reader_idle = idle.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = reader_close.ended() => break,
                    _ = reader_idle.expired(), if forward_text => {
                        reader_close.peer_gone();
                        break;
                    },
                    msg = stream.next() => {
                        if matches!(&msg, Some(Ok(_))) { reader_idle.activity(); }
                        match msg {
                        Some(Ok(Message::Binary(b))) => {
                            if forward_text { dcl_metrics::counter!("ws_messages_received").increment(1); }
                            if inbound_tx.send(b.to_vec()).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Text(text))) if forward_text => {
                            dcl_metrics::counter!("ws_messages_received").increment(1);
                            if inbound_tx.send(text.as_bytes().to_vec()).is_err() { break; }
                        }
                        Some(Ok(Message::Text(_))) | Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                        Some(Ok(Message::Close(frame))) => {
                            reader_close.peer_closed(frame.map_or(1005, |frame| frame.code));
                            break;
                        }
                        Some(Err(_)) | None => {
                            reader_close.peer_gone();
                            break;
                        }
                    }}
                }
            }
        });

        let writer_close = close.clone();
        let writer = tokio::spawn(async move {
            run_writer_with_idle(&mut sink, outbound_rx, guarded_rx, &writer_close, idle).await;
        });

        let transport = Self {
            inbound_rx: Mutex::new(inbound_rx),
            outbound_tx,
            ordinary,
            guarded_tx,
            guarded_budget: budget,
            closed: AtomicBool::new(false),
            close,
            address,
        };
        (transport, writer)
    }
}

#[async_trait::async_trait]
impl Transport for AxumWsTransport {
    async fn wait_closed(&self) {
        self.close.ended().await;
    }

    async fn receive(&self) -> Result<TransportMessage, TransportError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(TransportError::Closed);
        }
        let mut rx = self.inbound_rx.lock().await;
        let bytes = tokio::select! {
            _ = self.close.ended() => None,
            recv = rx.recv() => recv,
        };
        match bytes {
            Some(bytes) => Ok(bytes),
            None => {
                self.closed.store(true, Ordering::Release);
                Err(TransportError::Closed)
            }
        }
    }

    async fn send(&self, message: TransportMessage) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(TransportError::Closed);
        }
        if let Some(ordinary) = &self.ordinary {
            return ordinary
                .send(message)
                .await
                .map_err(|_| TransportError::Closed)?
                .map_err(|_| TransportError::Closed);
        }
        self.outbound_tx
            .send(OrdinaryOutbound {
                social_metrics: false,
                bytes: message,
                _permit: None,
            })
            .map_err(|_| TransportError::Closed)
    }

    async fn send_guarded(
        &self,
        message: TransportMessage,
        delivery: GuardedDelivery,
    ) -> Result<GuardedSend, TransportError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(TransportError::Closed);
        }
        if message.len() > delivery.max_frame_bytes {
            return Ok(GuardedSend::Suppressed);
        }
        let expires_at = delivery.expires_at;
        let cancelled = delivery.cancel.clone();
        let _cancel_on_drop = delivery.cancel.clone().drop_guard();
        let (completion, receiver) = tokio::sync::oneshot::channel();
        let exchange = async {
            let permit =
                tokio::time::timeout_at(expires_at, self.guarded_budget.reserve(message.len()))
                    .await
                    .map_err(|_| TransportError::Resync)?;
            let queued = Arc::new(parking_lot::Mutex::new(Some(GuardedOutbound {
                _permit: Some(permit),
                bytes: message,
                delivery,
                completion,
                social_metrics: self.ordinary.is_some(),
            })));
            let receipt = async {
                self.guarded_tx
                    .send(Arc::downgrade(&queued))
                    .await
                    .map_err(|_| TransportError::Closed)?;
                receiver.await.map_err(|_| TransportError::Closed)?
            };
            tokio::pin!(receipt);
            match tokio::time::timeout_at(expires_at, &mut receipt).await {
                Ok(result) => result,
                // Only one side can take the frame. Once the writer owns it, its
                // receipt distinguishes an expired guard from an interrupted flush.
                Err(_) if queued.lock().take().is_some() => Err(TransportError::Resync),
                Err(_) => receipt.await,
            }
        };
        tokio::select! {
            biased;
            _ = self.close.ended() => Err(TransportError::Closed),
            _ = cancelled.cancelled() => Ok(GuardedSend::Suppressed),
            result = exchange => result,
        }
    }

    /// The RPC layer ends the transport: a live socket closes with
    /// [`RPC_TRANSPORT_CLOSED`] unless another close was asked for first.
    async fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(ordinary) = &self.ordinary {
            ordinary.close();
        }
        let (code, reason) = RPC_TRANSPORT_CLOSED;
        self.close.end(code, reason);
    }
}

// Opt-in lane shares the existing writer; ordinary multiplexed procedure behavior stays intact.
const GUARDED_CAPACITY: usize = 16;
type QueuedGuarded = std::sync::Weak<parking_lot::Mutex<Option<GuardedOutbound>>>;
struct GuardedOutbound {
    social_metrics: bool,
    _permit: Option<byte_budget::Permit>,
    bytes: Vec<u8>,
    delivery: GuardedDelivery,
    completion: tokio::sync::oneshot::Sender<Result<GuardedSend, TransportError>>,
}
struct OrdinaryOutbound {
    social_metrics: bool,
    bytes: Vec<u8>,
    _permit: Option<byte_budget::Permit>,
}
enum Outbound {
    Idle(IdleAction),
    Ordinary(OrdinaryOutbound),
    Guarded(QueuedGuarded),
}
#[cfg(test)]
async fn run_writer<S>(
    sink: &mut S,
    ordinary: UnboundedReceiver<OrdinaryOutbound>,
    guarded: Receiver<QueuedGuarded>,
    close: &SocketClose,
) where
    S: futures::Sink<Message> + Unpin,
{
    run_writer_with_idle(sink, ordinary, guarded, close, IdleTimer::new(0)).await
}
async fn run_writer_with_idle<S>(
    sink: &mut S,
    mut ordinary: UnboundedReceiver<OrdinaryOutbound>,
    mut guarded: Receiver<QueuedGuarded>,
    close: &SocketClose,
    idle: IdleTimer,
) where
    S: futures::Sink<Message> + Unpin,
{
    let mut prefer_guarded = true;
    loop {
        // Alternate priority when both lanes are ready: neither can indefinitely starve the other.
        let next = if prefer_guarded {
            tokio::select! { biased;
                _ = close.ended() => None,
                action = idle.next() => Some(Outbound::Idle(action)),
                item = guarded.recv(), if !guarded.is_closed() || !guarded.is_empty() => item.map(Outbound::Guarded),
                item = ordinary.recv() => item.map(Outbound::Ordinary),
            }
        } else {
            tokio::select! { biased;
                _ = close.ended() => None,
                action = idle.next() => Some(Outbound::Idle(action)),
                item = ordinary.recv(), if !ordinary.is_closed() || !ordinary.is_empty() => item.map(Outbound::Ordinary),
                item = guarded.recv() => item.map(Outbound::Guarded),
            }
        };
        let Some(next) = next else {
            break;
        };
        prefer_guarded = !prefer_guarded;
        match next {
            Outbound::Idle(IdleAction::Ping) => {
                if tokio::time::timeout(CLOSE_BUDGET, sink.send(Message::Ping(Vec::new().into())))
                    .await
                    .map_or(true, |r| r.is_err())
                {
                    break;
                }
            }
            Outbound::Idle(IdleAction::Expired) => {
                close.peer_gone();
                return;
            }
            Outbound::Ordinary(OrdinaryOutbound {
                bytes,
                _permit,
                social_metrics,
            }) => {
                let sent = tokio::select! { _ = close.ended() => false, result = write_binary(sink, bytes, social_metrics) => result.is_ok() };
                if !sent {
                    break;
                }
                idle.activity();
                drop(_permit);
            }
            Outbound::Guarded(queued) => {
                let Some(envelope) = queued.upgrade().and_then(|frame| frame.lock().take()) else {
                    continue;
                };
                if !write_guarded(sink, envelope, close).await {
                    break;
                }
                idle.activity();
            }
        }
    }
    // A partial/uncertain guarded sink write poisons this socket and all queued envelopes;
    // a socket the writer gives up on is the transport closing.
    let (code, reason) = RPC_TRANSPORT_CLOSED;
    close.end(code, reason);
    drop(guarded);
    if let Some(frame) = close.frame() {
        let _ = tokio::time::timeout(CLOSE_BUDGET, sink.send(close_message(frame))).await;
    }
    let _ = tokio::time::timeout(CLOSE_BUDGET, sink.close()).await;
}

// Both Social lanes observe a frame only once the actual sink accepts it.
// SUCCESS here is the Tokio handoff; native uWS buffering/result classification
// is unavailable in this backend. Flush failure cannot revoke accepted bytes.
async fn write_binary<S>(sink: &mut S, bytes: Vec<u8>, social_metrics: bool) -> Result<(), S::Error>
where
    S: futures::Sink<Message> + Unpin,
{
    futures::future::poll_fn(|cx| std::pin::Pin::new(&mut *sink).poll_ready(cx)).await?;
    write_ready_binary(sink, bytes, social_metrics).await
}

async fn write_ready_binary<S>(
    sink: &mut S,
    bytes: Vec<u8>,
    social_metrics: bool,
) -> Result<(), S::Error>
where
    S: futures::Sink<Message> + Unpin,
{
    let size = bytes.len();
    std::pin::Pin::new(&mut *sink).start_send(Message::Binary(bytes.into()))?;
    if social_metrics {
        dcl_metrics::counter!("ws_messages_sent").increment(1);
        dcl_metrics::histogram!("ws_message_size_bytes", "result" => "success")
            .record(size.approx_f64());
    }
    futures::future::poll_fn(|cx| std::pin::Pin::new(&mut *sink).poll_flush(cx)).await
}

async fn write_guarded<S>(sink: &mut S, envelope: GuardedOutbound, close: &SocketClose) -> bool
where
    S: futures::Sink<Message> + Unpin,
{
    let GuardedOutbound {
        bytes,
        delivery,
        completion,
        _permit,
        social_metrics,
    } = envelope;
    if completion.is_closed() || delivery.cancel.is_cancelled() {
        let _ = completion.send(Ok(GuardedSend::Suppressed));
        return true;
    }
    if tokio::time::Instant::now() >= delivery.expires_at {
        let _ = completion.send(Err(TransportError::Resync));
        return true;
    }
    // A buffered sink can stall before start_send. Recheck eligibility only
    // after that wait, immediately before admitting the frame to the sink.
    let check = async {
        futures::future::poll_fn(|cx| std::pin::Pin::new(&mut *sink).poll_ready(cx))
            .await
            .map_err(|_| TransportError::Closed)?;
        (delivery.guard)()
            .await
            .map_err(|()| TransportError::Resync)
    };
    let eligibility = tokio::select! {
        biased;
        _ = close.ended() => Err(TransportError::Closed),
        _ = delivery.cancel.cancelled() => Ok(false),
        _ = tokio::time::sleep_until(delivery.expires_at) => Err(TransportError::Resync),
        result = check => result,
    };
    let allowed = match eligibility {
        Ok(allowed) => allowed,
        Err(error) => {
            let healthy = matches!(error, TransportError::Resync);
            let _ = completion.send(Err(error));
            return healthy;
        }
    };
    if tokio::time::Instant::now() >= delivery.expires_at {
        let _ = completion.send(Err(TransportError::Resync));
        return true;
    }
    if !allowed || completion.is_closed() || delivery.cancel.is_cancelled() {
        let _ = completion.send(Ok(GuardedSend::Suppressed));
        return true;
    }
    // This is the irrevocable application handoff. A concurrent change after it cannot
    // revoke bytes already given to the sink/network. Any interrupted write retires it.
    let write = write_ready_binary(sink, bytes, social_metrics);
    let sent = tokio::select! {
        biased;
        _ = close.ended() => false,
        _ = delivery.cancel.cancelled() => false,
        result = tokio::time::timeout_at(delivery.expires_at, write) => matches!(result, Ok(Ok(()))),
    };
    let _ = completion.send(if sent {
        Ok(GuardedSend::Sent)
    } else {
        Err(TransportError::Closed)
    });
    sent
}
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test fixtures use small literal values"
)]
#[cfg(test)]
mod guarded_tests {
    use super::*;
    use crate::rpc::drpc::{
        messages_handlers::StreamsHandler, rpc_protocol::StreamMessage, stream_protocol::Generator,
        transport::DeliveryGuard,
    };
    use futures::task::AtomicWaker;
    use prost::Message as ProstMessage;
    use std::time::Duration;
    use std::{
        pin::Pin,
        sync::atomic::AtomicUsize,
        task::{Context, Poll},
    };

    struct SinkState {
        ready: AtomicBool,
        flush: AtomicBool,
        reject: AtomicBool,
        frames: std::sync::Mutex<Vec<Vec<u8>>>,
        closes: std::sync::Mutex<Vec<(u16, String)>>,
        wake: AtomicWaker,
        retired: AtomicBool,
    }
    impl SinkState {
        fn new(flush: bool) -> Arc<Self> {
            Arc::new(Self {
                ready: AtomicBool::new(true),
                flush: AtomicBool::new(flush),
                reject: AtomicBool::new(false),
                frames: std::sync::Mutex::new(Vec::new()),
                closes: std::sync::Mutex::new(Vec::new()),
                wake: AtomicWaker::new(),
                retired: AtomicBool::new(false),
            })
        }
        fn release(&self) {
            self.flush.store(true, Ordering::SeqCst);
            self.wake.wake();
        }
    }
    struct TestSink(Arc<SinkState>);
    impl futures::Sink<Message> for TestSink {
        type Error = std::io::Error;
        fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            self.0.wake.register(cx.waker());
            if self.0.ready.load(Ordering::SeqCst) {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            if self.0.reject.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("rejected before acceptance"));
            }
            match item {
                Message::Binary(bytes) => self.0.frames.lock().unwrap().push(bytes.to_vec()),
                Message::Close(Some(frame)) => self
                    .0
                    .closes
                    .lock()
                    .unwrap()
                    .push((frame.code, frame.reason.to_string())),
                _ => {}
            }
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            self.0.wake.register(cx.waker());
            if self.0.flush.load(Ordering::SeqCst) {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            self.0.retired.store(true, Ordering::SeqCst);
            Poll::Ready(Ok(()))
        }
    }
    #[derive(Default)]
    struct AcceptedMetrics {
        sent: std::sync::atomic::AtomicU64,
        bytes: std::sync::atomic::AtomicU64,
    }
    impl dcl_metrics::CounterFn for AcceptedMetrics {
        fn increment(&self, value: u64) {
            self.sent.fetch_add(value, Ordering::Relaxed);
        }
        fn absolute(&self, value: u64) {
            self.sent.store(value, Ordering::Relaxed);
        }
    }
    impl dcl_metrics::HistogramFn for AcceptedMetrics {
        fn record(&self, value: f64) {
            self.bytes.fetch_add(value as u64, Ordering::Relaxed);
        }
    }
    struct AcceptedRecorder(Arc<AcceptedMetrics>);
    impl dcl_metrics::Recorder for AcceptedRecorder {
        fn describe_counter(
            &self,
            _: dcl_metrics::KeyName,
            _: Option<dcl_metrics::Unit>,
            _: dcl_metrics::SharedString,
        ) {
        }
        fn describe_gauge(
            &self,
            _: dcl_metrics::KeyName,
            _: Option<dcl_metrics::Unit>,
            _: dcl_metrics::SharedString,
        ) {
        }
        fn describe_histogram(
            &self,
            _: dcl_metrics::KeyName,
            _: Option<dcl_metrics::Unit>,
            _: dcl_metrics::SharedString,
        ) {
        }
        fn register_counter(
            &self,
            key: &dcl_metrics::Key,
            _: &dcl_metrics::Metadata<'_>,
        ) -> dcl_metrics::Counter {
            if key.name() == "ws_messages_sent" {
                dcl_metrics::Counter::from_arc(self.0.clone())
            } else {
                dcl_metrics::Counter::noop()
            }
        }
        fn register_gauge(
            &self,
            _: &dcl_metrics::Key,
            _: &dcl_metrics::Metadata<'_>,
        ) -> dcl_metrics::Gauge {
            dcl_metrics::Gauge::noop()
        }
        fn register_histogram(
            &self,
            key: &dcl_metrics::Key,
            _: &dcl_metrics::Metadata<'_>,
        ) -> dcl_metrics::Histogram {
            if key.name() == "ws_message_size_bytes" {
                assert_eq!(
                    key.labels()
                        .map(|label| (label.key(), label.value()))
                        .collect::<Vec<_>>(),
                    [("result", "success")]
                );
                dcl_metrics::Histogram::from_arc(self.0.clone())
            } else {
                dcl_metrics::Histogram::noop()
            }
        }
    }
    #[tokio::test(start_paused = true)]
    async fn guarded_social_metrics_count_actual_acceptance_before_a_later_flush_timeout() {
        for (social_metrics, reject, flush, expected_sent) in [
            (true, false, false, 1),
            (false, false, true, 0),
            (true, true, true, 0),
        ] {
            let state = SinkState::new(flush);
            state.reject.store(reject, Ordering::SeqCst);
            let recorder = AcceptedRecorder(Arc::new(AcceptedMetrics::default()));
            let _recording = dcl_metrics::set_default_local_recorder(&recorder);
            let (completion, receiver) = tokio::sync::oneshot::channel();
            let envelope = GuardedOutbound {
                social_metrics,
                _permit: None,
                bytes: vec![1; 257],
                completion,
                delivery: GuardedDelivery {
                    max_frame_bytes: 1024,
                    guard: Arc::new(|| Box::pin(async { Ok(true) })),
                    expires_at: tokio::time::Instant::now() + Duration::from_secs(1),
                    cancel: CancellationToken::new(),
                },
            };
            let written = write_guarded(
                &mut TestSink(state.clone()),
                envelope,
                &SocketClose::default(),
            )
            .await;
            assert_eq!(written, !reject && flush);
            assert_eq!(receiver.await.unwrap().is_ok(), written);
            assert_eq!(recorder.0.sent.load(Ordering::Relaxed), expected_sent);
            assert_eq!(
                recorder.0.bytes.load(Ordering::Relaxed),
                expected_sent * 257
            );
            assert_eq!(state.frames.lock().unwrap().len(), usize::from(!reject));
        }
    }

    #[tokio::test]
    async fn eligibility_is_rechecked_after_a_stalled_sink_accepts_another_frame() {
        let state = SinkState::new(true);
        state.ready.store(false, Ordering::SeqCst);
        let current = Arc::new(AtomicBool::new(true));
        let checked = current.clone();
        let (completion, result) = tokio::sync::oneshot::channel();
        let envelope = GuardedOutbound {
            bytes: vec![1],
            completion,
            _permit: None,
            social_metrics: false,
            delivery: GuardedDelivery {
                max_frame_bytes: 256,
                guard: Arc::new(move || {
                    let allowed = checked.load(Ordering::SeqCst);
                    Box::pin(async move { Ok(allowed) })
                }),
                expires_at: tokio::time::Instant::now() + Duration::from_secs(2),
                cancel: CancellationToken::new(),
            },
        };
        let mut sink = TestSink(state.clone());
        let close = SocketClose::default();
        let mut write = std::pin::pin!(write_guarded(&mut sink, envelope, &close));
        assert!(futures::poll!(&mut write).is_pending());
        current.store(false, Ordering::SeqCst);
        state.ready.store(true, Ordering::SeqCst);
        state.wake.wake();
        assert!(write.await);
        assert!(matches!(result.await.unwrap(), Ok(GuardedSend::Suppressed)));
        assert!(state.frames.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_social_metrics_defer_admission_and_count_physical_acceptance_once() {
        let recorder = AcceptedRecorder(Arc::new(AcceptedMetrics::default()));
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (output, mut frames) = unbounded_channel();
        let close = Arc::new(SocketClose::default());
        let lane = ordinary::OrdinaryLane::new(
            OrdinaryQueueConfig::default(),
            output,
            ByteBudget::new(1024),
            close,
            1024.0,
        );
        lane.send(vec![1; 257]).await.unwrap().unwrap();
        assert_eq!(
            recorder.0.sent.load(Ordering::Relaxed),
            0,
            "admission is not physical acceptance"
        );
        let OrdinaryOutbound {
            bytes,
            social_metrics,
            _permit,
        } = frames.recv().await.unwrap();
        let mut sink = TestSink(SinkState::new(false));
        assert!(
            tokio::time::timeout(
                Duration::from_secs(1),
                write_binary(&mut sink, bytes, social_metrics)
            )
            .await
            .is_err()
        );
        assert_eq!(recorder.0.sent.load(Ordering::Relaxed), 1);
        assert_eq!(recorder.0.bytes.load(Ordering::Relaxed), 257);
        drop(_permit);
        assert_eq!(recorder.0.sent.load(Ordering::Relaxed), 1);
    }

    fn transport(state: Arc<SinkState>) -> Arc<AxumWsTransport> {
        let (_, inbound_rx) = unbounded_channel();
        let (outbound_tx, ordinary) = unbounded_channel();
        let (guarded_tx, guarded) = channel(GUARDED_CAPACITY);
        let close = Arc::new(SocketClose::default());
        let writer_close = close.clone();
        tokio::spawn(async move {
            run_writer(&mut TestSink(state), ordinary, guarded, &writer_close).await;
        });
        Arc::new(AxumWsTransport {
            inbound_rx: Mutex::new(inbound_rx),
            outbound_tx,
            ordinary: None,
            guarded_tx,
            guarded_budget: ByteBudget::new(GUARDED_CAPACITY * MAX_GUARDED_MESSAGE_BYTES),
            closed: AtomicBool::new(false),
            close,
            address: String::new(),
        })
    }
    fn guard(allowed: Arc<AtomicBool>, checked: Arc<AtomicUsize>) -> DeliveryGuard {
        Arc::new(move || {
            let allowed = allowed.clone();
            let checked = checked.clone();
            Box::pin(async move {
                checked.fetch_add(1, Ordering::SeqCst);
                Ok(allowed.load(Ordering::SeqCst))
            })
        })
    }
    fn value(n: u8) -> StreamMessage {
        StreamMessage {
            payload: vec![n],
            ..Default::default()
        }
    }
    async fn settle() {
        for _ in 0..40 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ack_paced_replay_reaches_tail_across_pages_under_slow_healthy_ack() {
        let sink = SinkState::new(true);
        let output = transport(sink.clone());
        let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
        let encoded = Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
        let handler = Arc::new(StreamsHandler::new());
        let sender = handler.clone();
        let task = tokio::spawn(async move {
            sender
                .send_streams_through_transport(output, encoded, 20, 20)
                .await
        });
        let completed = Arc::new(AtomicUsize::new(0));
        let count = completed.clone();
        let producer = tokio::spawn(async move {
            let rows: Vec<u32> = (0..300).collect();
            for page in rows.chunks(256) {
                for row in page {
                    let item = StreamMessage {
                        payload: row.to_le_bytes().to_vec(),
                        ..Default::default()
                    };
                    assert_eq!(
                        yielder
                            .yield_confirmed(
                                item,
                                guard(
                                    Arc::new(AtomicBool::new(true)),
                                    Arc::new(AtomicUsize::new(0))
                                )
                            )
                            .await
                            .unwrap(),
                        crate::rpc::drpc::stream_protocol::DeliveryCompletion::Acknowledged
                    );
                    count.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        for n in 0..300 {
            settle().await;
            assert_eq!(
                sink.frames.lock().unwrap().len(),
                n + 1,
                "one admitted replay item, no expiring34-item burst"
            );
            let bytes = sink.frames.lock().unwrap()[n].clone();
            let outer = StreamMessage::decode(bytes.as_slice()).unwrap();
            let inner = StreamMessage::decode(outer.payload.as_slice()).unwrap();
            assert_eq!(
                u32::from_le_bytes(inner.payload.try_into().unwrap()),
                n as u32
            );
            tokio::time::advance(Duration::from_secs(1)).await;
            handler.complete_test_ack(
                20,
                20,
                n as u32 + 1,
                StreamMessage {
                    ack: true,
                    ..Default::default()
                }
                .encode_to_vec(),
            );
        }
        settle().await;
        assert_eq!(completed.load(Ordering::SeqCst), 300);
        assert!(producer.is_finished());
        assert!(task.await.unwrap().is_ok());
        let terminal = sink.frames.lock().unwrap().last().unwrap().clone();
        assert!(StreamMessage::decode(terminal.as_slice()).unwrap().closed);
    }

    #[tokio::test(start_paused = true)]
    async fn clean_terminal_retries_pinned_client_loop_and_replay_repairs_lost_offline_on_same_socket()
     {
        let sink = SinkState::new(true);
        let output = transport(sink.clone());
        let handler = Arc::new(StreamsHandler::new());
        let mut retained_online = true;
        let mut calls = 0;
        // Unity's source-pinned loop retries clean end, but its tracker does not Reset.
        for unknown in [true, false] {
            calls += 1;
            let start = sink.frames.lock().unwrap().len();
            let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
            let encoded =
                Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
            let sender = handler.clone();
            let connection = output.clone();
            let task = tokio::spawn(async move {
                sender
                    .send_streams_through_transport(connection, encoded, 21, 21)
                    .await
            });
            let eligibility: DeliveryGuard = if unknown {
                Arc::new(|| Box::pin(async { Err(()) }))
            } else {
                guard(
                    Arc::new(AtomicBool::new(true)),
                    Arc::new(AtomicUsize::new(0)),
                )
            };
            yielder.yield_guarded(value(1), eligibility).await.unwrap();
            settle().await;
            if !unknown {
                let frame = sink.frames.lock().unwrap()[start].clone();
                let frame = StreamMessage::decode(frame.as_slice()).unwrap();
                let offline = StreamMessage::decode(frame.payload.as_slice()).unwrap();
                retained_online = offline.payload[0] == 0; // existing enum ONLINE=0, OFFLINE=1
                handler.complete_test_ack(
                    21,
                    21,
                    1,
                    StreamMessage {
                        ack: true,
                        ..Default::default()
                    }
                    .encode_to_vec(),
                );
                drop(yielder);
                settle().await;
            }
            assert!(
                task.await.unwrap().is_ok(),
                "no generic Transport RemoteError on retryable failure"
            );
            let terminal = sink.frames.lock().unwrap().last().unwrap().clone();
            assert!(
                StreamMessage::decode(terminal.as_slice()).unwrap().closed,
                "pinned KeepServerStreamOpen loop calls again only after clean end"
            );
            assert!(
                !output.closed.load(Ordering::Acquire),
                "same healthy socket, no implicit tracker reset"
            );
        }
        assert_eq!(calls, 2);
        assert!(!retained_online);
        assert_eq!(handler.pending_ack_count(), 0);
        output.close().await;
    }

    /// Upstream `ws-handler.ts:177-181`: the RPC layer closing the transport
    /// ends a live socket with 1011 "RPC transport closed"; a close asked for
    /// first keeps its own frame, and a socket whose peer left gets none.
    #[tokio::test]
    async fn closing_the_transport_ends_a_live_socket_with_1011() {
        let closes = async |prepare: &dyn Fn(&AxumWsTransport)| {
            let sink = SinkState::new(true);
            let output = transport(sink.clone());
            prepare(&output);
            output.close().await;
            settle().await;
            assert!(sink.retired.load(Ordering::Acquire));
            sink.closes.lock().unwrap().clone()
        };
        assert_eq!(
            closes(&|_| {}).await,
            vec![(1011, "RPC transport closed".to_string())]
        );
        assert_eq!(
            closes(&|t| t.close.end(3005, "Replaced by a newer connection")).await,
            vec![(3005, "Replaced by a newer connection".to_string())]
        );
        assert_eq!(closes(&|t| t.close.peer_gone()).await, vec![]);
    }

    #[tokio::test(start_paused = true)]
    async fn unconfirmed_terminal_writer_stall_retires_socket_instead_of_stranding_subscription() {
        let sink = SinkState::new(false);
        let output = transport(sink.clone());
        output.send(vec![99]).await.unwrap();
        settle().await;
        let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
        let encoded = Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
        let handler = Arc::new(StreamsHandler::new());
        let sender = handler.clone();
        let connection = output.clone();
        let task = tokio::spawn(async move {
            sender
                .send_streams_through_transport(connection, encoded, 22, 22)
                .await
        });
        drop(yielder);
        settle().await;
        tokio::time::advance(Duration::from_millis(100)).await;
        settle().await;
        assert!(task.await.unwrap().is_ok());
        assert!(output.closed.load(Ordering::Acquire));
        // The stalled sink takes the close frame's whole budget before it is closed.
        tokio::time::advance(CLOSE_BUDGET).await;
        settle().await;
        assert!(sink.retired.load(Ordering::Acquire));
        assert_eq!(handler.pending_ack_count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_stream_delivers_the_next_update_after_guarded_item_expiry() {
        for stall in ["byte admission", "queue", "ready", "guard"] {
            let sink = SinkState::new(stall != "queue");
            sink.ready.store(stall != "ready", Ordering::SeqCst);
            let output = transport(sink.clone());
            let reserved = if stall == "byte admission" {
                Some(
                    output
                        .guarded_budget
                        .reserve(GUARDED_CAPACITY * MAX_GUARDED_MESSAGE_BYTES)
                        .await,
                )
            } else {
                None
            };
            if stall == "queue" {
                output.send(vec![99]).await.unwrap();
                settle().await;
            }
            let (source, yielder) = Generator::create();
            let encoded =
                Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
            let handler = Arc::new(StreamsHandler::new());
            let sender = handler.clone();
            let connection = output.clone();
            let task = tokio::spawn(async move {
                sender
                    .send_streams_through_transport(connection, encoded, 7, 1)
                    .await
            });
            yielder
                .yield_guarded_for(
                    value(1),
                    Arc::new(|| Box::pin(std::future::pending())),
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            settle().await;
            assert_eq!(handler.pending_ack_count(), 1);
            tokio::time::advance(Duration::from_secs(2)).await;
            settle().await;
            assert!(!task.is_finished(), "ordinary stream ended during {stall}");
            assert_eq!(handler.pending_ack_count(), 0, "expired item needs no ACK");
            drop(reserved);
            assert_eq!(output.guarded_budget.used(), 0);
            sink.ready.store(true, Ordering::SeqCst);
            sink.release();
            yielder.r#yield(value(2)).await.unwrap();
            settle().await;
            let frames = sink.frames.lock().unwrap().clone();
            assert_eq!(frames.len(), 1 + usize::from(stall == "queue"));
            let next = StreamMessage::decode(frames.last().unwrap().as_slice()).unwrap();
            assert_eq!(next.sequence_id, 1);
            assert_eq!(next.payload, value(2).encode_to_vec());
            handler.complete_test_ack(
                7,
                1,
                1,
                StreamMessage {
                    ack: true,
                    ..Default::default()
                }
                .encode_to_vec(),
            );
            drop(yielder);
            assert!(task.await.unwrap().is_ok());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn already_expired_or_guard_timeout_requires_resync_not_silent_suppression() {
        for expired in [true, false] {
            let state = SinkState::new(true);
            let mut sink = TestSink(state.clone());
            let (completion, receiver) = tokio::sync::oneshot::channel();
            let envelope = GuardedOutbound {
                social_metrics: false,
                _permit: None,
                bytes: vec![1],
                delivery: GuardedDelivery {
                    max_frame_bytes: MAX_GUARDED_MESSAGE_BYTES,
                    guard: Arc::new(|| Box::pin(std::future::pending())),
                    expires_at: tokio::time::Instant::now()
                        + if expired {
                            Duration::ZERO
                        } else {
                            Duration::from_secs(5)
                        },
                    cancel: tokio_util::sync::CancellationToken::new(),
                },
                completion,
            };
            assert!(write_guarded(&mut sink, envelope, &SocketClose::default()).await);
            assert!(
                receiver.await.unwrap().is_err(),
                "expired/unknown delivery ends affected stream for resync"
            );
            assert!(state.frames.lock().unwrap().is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_final_guard_ends_stream_for_resync_instead_of_losing_one_status() {
        let sink = SinkState::new(true);
        let output = transport(sink.clone());
        let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
        let encoded = Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
        let handler = Arc::new(StreamsHandler::new());
        let sender = handler.clone();
        let task = tokio::spawn(async move {
            sender
                .send_streams_through_transport(output, encoded, 6, 6)
                .await
        });
        yielder
            .yield_guarded(value(1), Arc::new(|| Box::pin(async { Err(()) })))
            .await
            .unwrap();
        settle().await;
        assert!(
            task.await.unwrap().is_ok(),
            "retryable failure is a clean end, not Transport RemoteError"
        );
        let frames = sink.frames.lock().unwrap();
        assert_eq!(frames.len(), 1);
        assert!(
            StreamMessage::decode(frames[0].as_slice()).unwrap().closed,
            "pinned client retries this terminal frame"
        );
        assert_eq!(handler.pending_ack_count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn many_streams_share_sixteen_guarded_slots_and_encoded_byte_cap() {
        let sink = SinkState::new(false);
        let output = transport(sink.clone());
        output.send(vec![99]).await.unwrap();
        settle().await;
        let mut tasks = Vec::new();
        for _ in 0..64 {
            let output = output.clone();
            tasks.push(tokio::spawn(async move {
                output
                    .send_guarded(
                        vec![1],
                        GuardedDelivery {
                            max_frame_bytes: MAX_GUARDED_MESSAGE_BYTES,
                            guard: guard(
                                Arc::new(AtomicBool::new(true)),
                                Arc::new(AtomicUsize::new(0)),
                            ),
                            expires_at: tokio::time::Instant::now() + Duration::from_secs(5),
                            cancel: tokio_util::sync::CancellationToken::new(),
                        },
                    )
                    .await
            }));
        }
        settle().await;
        assert_eq!(output.guarded_tx.capacity(), 0);
        assert_eq!(output.guarded_tx.max_capacity(), 16);
        let (_, yielder) = Generator::bounded(16, Duration::from_secs(5));
        assert!(
            yielder
                .yield_guarded(
                    StreamMessage {
                        payload: vec![0; MAX_GUARDED_MESSAGE_BYTES],
                        ..Default::default()
                    },
                    guard(
                        Arc::new(AtomicBool::new(true)),
                        Arc::new(AtomicUsize::new(0))
                    )
                )
                .await
                .is_err()
        );
        tokio::time::advance(Duration::from_secs(5)).await;
        settle().await;
        assert!(tasks.iter().all(|task| task.is_finished()));
        sink.release();
        settle().await;
        assert_eq!(
            *sink.frames.lock().unwrap(),
            vec![vec![99]],
            "cancelled expired queue entries cannot write later"
        );
        output.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn fast_ack_and_ack_before_close_precedence_are_unchanged_for_both_policies() {
        for bounded in [false, true] {
            let sink = SinkState::new(true);
            let output = transport(sink.clone());
            let (source, yielder) = if bounded {
                Generator::bounded(16, Duration::from_secs(5))
            } else {
                Generator::create()
            };
            let encoded =
                Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
            let handler = Arc::new(StreamsHandler::new());
            let sender = handler.clone();
            let task = tokio::spawn(async move {
                sender
                    .send_streams_through_transport(output, encoded, 4, 4)
                    .await
            });
            for n in 1..=2 {
                if bounded {
                    yielder
                        .yield_guarded(
                            value(n),
                            guard(
                                Arc::new(AtomicBool::new(true)),
                                Arc::new(AtomicUsize::new(0)),
                            ),
                        )
                        .await
                        .unwrap();
                } else {
                    yielder.r#yield(value(n)).await.unwrap();
                }
            }
            settle().await;
            handler.complete_test_ack(
                4,
                4,
                1,
                StreamMessage {
                    ack: true,
                    closed: true,
                    ..Default::default()
                }
                .encode_to_vec(),
            );
            settle().await;
            assert_eq!(
                sink.frames.lock().unwrap().len(),
                2,
                "ACK takes precedence over closed=true"
            );
            handler.complete_test_ack(
                4,
                4,
                2,
                StreamMessage {
                    ack: false,
                    closed: true,
                    ..Default::default()
                }
                .encode_to_vec(),
            );
            settle().await;
            assert!(task.is_finished());
            assert_eq!(handler.pending_ack_count(), 0);
            assert!(task.await.unwrap().is_ok());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn malformed_ack_releases_guarded_reservation() {
        let sink = SinkState::new(true);
        let output = transport(sink);
        let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
        let encoded = Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
        let handler = Arc::new(StreamsHandler::new());
        let sender = handler.clone();
        let task = tokio::spawn(async move {
            sender
                .send_streams_through_transport(output, encoded, 5, 5)
                .await
        });
        yielder
            .yield_guarded(
                value(1),
                guard(
                    Arc::new(AtomicBool::new(true)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            )
            .await
            .unwrap();
        settle().await;
        handler.complete_test_ack(5, 5, 1, vec![0xff]);
        settle().await;
        assert!(task.await.unwrap().is_err());
        assert_eq!(handler.pending_ack_count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn mapped_connectivity_rechecks_revocation_after_stalled_physical_writer_dequeue() {
        let sink = SinkState::new(false);
        let transport = transport(sink.clone());
        transport.send(vec![99]).await.unwrap();
        settle().await; // ordinary write holds the same physical writer
        let allowed = Arc::new(AtomicBool::new(true));
        let checked = Arc::new(AtomicUsize::new(0));
        let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
        let encoded = Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
        let handler = Arc::new(StreamsHandler::new());
        let sender = handler.clone();
        let output = transport.clone();
        let task = tokio::spawn(async move {
            sender
                .send_streams_through_transport(output, encoded, 1, 1)
                .await
        });
        yielder
            .yield_guarded(value(1), guard(allowed.clone(), checked.clone()))
            .await
            .unwrap();
        settle().await;
        assert_eq!(
            checked.load(Ordering::SeqCst),
            0,
            "encoder cannot consume the final fence"
        );
        allowed.store(false, Ordering::SeqCst); // models committed block or replaced topology before dequeue
        sink.release();
        settle().await;
        assert_eq!(checked.load(Ordering::SeqCst), 1);
        assert_eq!(
            *sink.frames.lock().unwrap(),
            vec![vec![99]],
            "revoked staged ONLINE never reaches sink"
        );
        assert_eq!(
            handler.pending_ack_count(),
            0,
            "suppression releases reservation without impossible ACK wait"
        );
        task.abort();
        settle().await;
        transport.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn stopped_ack_bounds_mapping_and_cleans_listener_and_staged_values() {
        let sink = SinkState::new(true);
        let transport = transport(sink.clone());
        let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
        let encoded = Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
        let handler = Arc::new(StreamsHandler::new());
        let sender = handler.clone();
        let output = transport.clone();
        let task = tokio::spawn(async move {
            sender
                .send_streams_through_transport(output, encoded, 2, 2)
                .await
        });
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = accepted.clone();
        let producer = tokio::spawn(async move {
            for _ in 0..1000 {
                if yielder
                    .yield_guarded(
                        value(1),
                        guard(
                            Arc::new(AtomicBool::new(true)),
                            Arc::new(AtomicUsize::new(0)),
                        ),
                    )
                    .await
                    .is_err()
                {
                    break;
                }
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        settle().await;
        assert!(
            accepted.load(Ordering::SeqCst) <= 35,
            "typed16 + mapper1 + encoded16 + sender1 are bounded"
        );
        assert_eq!(handler.pending_ack_count(), 1);
        tokio::time::advance(Duration::from_secs(5)).await;
        settle().await;
        assert!(task.is_finished());
        assert_eq!(handler.pending_ack_count(), 0);
        assert!(
            producer.is_finished(),
            "mapper and source release after downstream deadline"
        );
        transport.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn interrupted_physical_send_retires_socket_and_cannot_replay_queued_value() {
        let sink = SinkState::new(false);
        let transport = transport(sink.clone());
        let first = transport.clone();
        let second = transport.clone();
        let delivery = || GuardedDelivery {
            max_frame_bytes: MAX_GUARDED_MESSAGE_BYTES,
            guard: guard(
                Arc::new(AtomicBool::new(true)),
                Arc::new(AtomicUsize::new(0)),
            ),
            expires_at: tokio::time::Instant::now() + Duration::from_secs(5),
            cancel: tokio_util::sync::CancellationToken::new(),
        };
        let a = tokio::spawn(async move { first.send_guarded(vec![1], delivery()).await });
        settle().await;
        let b = tokio::spawn(async move { second.send_guarded(vec![2], delivery()).await });
        settle().await;
        tokio::time::advance(Duration::from_secs(5)).await;
        settle().await;
        sink.release();
        settle().await;
        assert!(sink.retired.load(Ordering::SeqCst));
        assert_eq!(
            *sink.frames.lock().unwrap(),
            vec![vec![1]],
            "possibly partial first frame poisons sink before second"
        );
        assert!(a.is_finished() && b.is_finished());
        assert!(transport.guarded_tx.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_send_task_releases_ack_reservation() {
        let sink = SinkState::new(true);
        let transport = transport(sink);
        let (source, yielder) = Generator::bounded(16, Duration::from_secs(5));
        let encoded = Generator::from_generator(source, |v: StreamMessage| Some(v.encode_to_vec()));
        let handler = Arc::new(StreamsHandler::new());
        let sender = handler.clone();
        let task = tokio::spawn(async move {
            sender
                .send_streams_through_transport(transport, encoded, 3, 3)
                .await
        });
        yielder
            .yield_guarded(
                value(1),
                guard(
                    Arc::new(AtomicBool::new(true)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            )
            .await
            .unwrap();
        settle().await;
        assert_eq!(handler.pending_ack_count(), 1);
        task.abort();
        settle().await;
        assert_eq!(handler.pending_ack_count(), 0);
    }
    #[tokio::test(start_paused = true)]
    async fn large_guarded_frame_holds_byte_admission_until_flush_and_rechecks_next_guard() {
        let sink = SinkState::new(false);
        let output = transport(sink.clone());
        let allowed = Arc::new(AtomicBool::new(true));
        let first = output.clone();
        let task = tokio::spawn(async move {
            first
                .send_guarded(
                    vec![1; 300 * 1024],
                    GuardedDelivery {
                        max_frame_bytes: 512 * 1024,
                        guard: guard(
                            Arc::new(AtomicBool::new(true)),
                            Arc::new(AtomicUsize::new(0)),
                        ),
                        expires_at: tokio::time::Instant::now() + Duration::from_secs(5),
                        cancel: tokio_util::sync::CancellationToken::new(),
                    },
                )
                .await
        });
        settle().await;
        assert_eq!(output.guarded_budget.used(), 300 * 1024);
        let second = output.clone();
        let permission = allowed.clone();
        let waiting = tokio::spawn(async move {
            second
                .send_guarded(
                    vec![2; 32 * 1024],
                    GuardedDelivery {
                        max_frame_bytes: 512 * 1024,
                        guard: guard(permission, Arc::new(AtomicUsize::new(0))),
                        expires_at: tokio::time::Instant::now() + Duration::from_secs(5),
                        cancel: tokio_util::sync::CancellationToken::new(),
                    },
                )
                .await
        });
        settle().await;
        assert_eq!(sink.frames.lock().unwrap().len(), 1);
        assert_eq!(output.guarded_budget.used(), 300 * 1024);
        allowed.store(false, Ordering::SeqCst);
        sink.release();
        assert_eq!(task.await.unwrap().unwrap(), GuardedSend::Sent);
        assert_eq!(waiting.await.unwrap().unwrap(), GuardedSend::Suppressed);
        assert_eq!(sink.frames.lock().unwrap().len(), 1);
        assert_eq!(output.guarded_budget.used(), 0);
    }
}
