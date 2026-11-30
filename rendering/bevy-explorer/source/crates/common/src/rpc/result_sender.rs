use crate::rpc::*;
use pin_project::{pin_project, pinned_drop};
use platform::AsyncRwLock;
use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize};
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{Context, Poll},
};
use tokio_util::sync::{CancellationToken, DropGuard};

pub enum LocalChannel<T> {
    Channel(tokio::sync::oneshot::Sender<T>),
    Serialized(u64),
    Used,
}

impl<T> LocalChannel<T> {
    fn serialize_with<F: FnOnce(tokio::sync::oneshot::Sender<T>) -> u64>(&mut self, f: F) -> u64 {
        let id = match std::mem::replace(self, LocalChannel::Used) {
            LocalChannel::Channel(sender) => (f)(sender),
            LocalChannel::Serialized(id) => id,
            LocalChannel::Used => panic!(),
        };

        *self = LocalChannel::Serialized(id);
        id
    }

    fn take(&mut self) -> Option<tokio::sync::oneshot::Sender<T>> {
        match std::mem::replace(self, LocalChannel::Used) {
            LocalChannel::Channel(sender) => Some(sender),
            LocalChannel::Serialized(_) => panic!(),
            LocalChannel::Used => None,
        }
    }
}

#[derive(Clone)]
pub enum RpcResultSender<T> {
    Local {
        channel: Arc<AsyncRwLock<LocalChannel<T>>>,
        cancel: CancellationToken,
        overloaded: Arc<AtomicBool>,
    },
    Remote {
        id: u64,
        router: Arc<AsyncRwLock<Option<tokio::sync::mpsc::UnboundedSender<(u64, IpcMessage)>>>>,
        receiver_dropped: CancellationToken,
        sender_alive: tokio::sync::mpsc::Sender<()>,
    },
}

#[pin_project(PinnedDrop)]
pub struct RpcResultReceiver<T> {
    #[pin]
    channel: tokio::sync::oneshot::Receiver<T>,
    cancel: CancellationToken,
    overloaded: Arc<AtomicBool>,
}

#[derive(Debug)]
pub enum RpcReceiveError {
    Closed(tokio::sync::oneshot::error::RecvError),
    Overloaded(RpcOverloaded),
}

impl std::fmt::Display for RpcReceiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed(error) => error.fmt(f),
            Self::Overloaded(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RpcReceiveError {}

impl<T> RpcResultReceiver<T> {
    /// Preserve APIs' existing fallback for a closed reply while reporting overload separately.
    pub async fn recv_checked(self) -> Result<Option<T>, RpcOverloaded> {
        match self.await {
            Ok(result) => Ok(Some(result)),
            Err(RpcReceiveError::Closed(_)) => Ok(None),
            Err(RpcReceiveError::Overloaded(error)) => Err(error),
        }
    }

    pub fn try_recv(&mut self) -> Result<T, tokio::sync::oneshot::error::TryRecvError> {
        self.channel.try_recv()
    }

    /// Non-blocking poll. Returns `Some(val)` if a value arrived, `None` if still pending,
    /// or `Err(())` if the sender was dropped without sending.
    #[allow(clippy::result_unit_err)]
    pub fn poll_once(&mut self) -> Result<Option<T>, ()> {
        match self.channel.try_recv() {
            Ok(val) => Ok(Some(val)),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Ok(None),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Err(()),
        }
    }
}

impl<T> Future for RpcResultReceiver<T> {
    type Output = Result<T, RpcReceiveError>;

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        this.channel.poll(cx).map(|result| {
            result.map_err(|error| {
                if this.overloaded.load(Ordering::Acquire) {
                    RpcReceiveError::Overloaded(RpcOverloaded)
                } else {
                    RpcReceiveError::Closed(error)
                }
            })
        })
    }
}

#[pinned_drop]
impl<T> PinnedDrop for RpcResultReceiver<T> {
    fn drop(mut self: std::pin::Pin<&mut Self>) {
        if !self.channel.is_terminated() {
            self.cancel.cancel();
        }
    }
}

impl<T> std::fmt::Debug for RpcResultSender<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RpcResultSender").finish()
    }
}

impl<T: 'static> Default for RpcResultSender<T> {
    fn default() -> Self {
        Self::Local {
            channel: Arc::new(AsyncRwLock::new(LocalChannel::Used)),
            cancel: CancellationToken::new(),
            overloaded: Arc::default(),
        }
    }
}

impl<T: Serialize + 'static> RpcResultSender<T> {
    pub fn channel() -> (Self, RpcResultReceiver<T>) {
        let (sx, rx) = tokio::sync::oneshot::channel();
        let cancel = CancellationToken::new();
        let overloaded = Arc::new(AtomicBool::new(false));

        (
            Self::Local {
                channel: Arc::new(AsyncRwLock::new(LocalChannel::Channel(sx))),
                cancel: cancel.clone(),
                overloaded: overloaded.clone(),
            },
            RpcResultReceiver {
                channel: rx,
                cancel,
                overloaded,
            },
        )
    }

    /// Whether the caller abandoned this pending reply, locally or across IPC.
    pub fn is_cancelled(&self) -> bool {
        match self {
            Self::Local { cancel, .. } => cancel.is_cancelled(),
            Self::Remote {
                receiver_dropped, ..
            } => receiver_dropped.is_cancelled(),
        }
    }

    pub fn send(&self, result: T) {
        match self {
            RpcResultSender::Local { channel, .. } => {
                let mut guard = channel.blocking_write();
                if let Some(response) = guard.take() {
                    let _ = response.send(result);
                }
            }
            RpcResultSender::Remote { id, router, .. } => {
                let mut guard = router.blocking_write();
                if let Some(response) = guard.take() {
                    let data = rmp_encode(&result).unwrap();
                    let _ = response.send((*id, IpcMessage::Data(data)));
                }
            }
        }
    }
}

struct IpcResultCallback<T: DeserializeOwned + Send + 'static> {
    sender: Option<tokio::sync::oneshot::Sender<T>>,
    overloaded: Arc<AtomicBool>,
    // fires the close watcher once the endpoint leaves the registry, so it doesn't park forever
    _cancel_on_drop: DropGuard,
}

impl<T: DeserializeOwned + Send + 'static> IpcEndpoint for IpcResultCallback<T> {
    fn caller_cancelled(&self) -> bool {
        self.sender.as_ref().is_none_or(|sender| sender.is_closed())
    }

    fn reject_overload(&mut self) {
        self.overloaded.store(true, Ordering::Release);
        self.sender = None;
    }

    fn send(&mut self, raw_bytes: Vec<u8>) {
        match rmp_serde::from_slice::<T>(&raw_bytes) {
            Ok(val) => {
                if let Some(sx) = self.sender.take() {
                    let _ = sx.send(val);
                }
            }
            // drop the sender: the channel closes without a value
            Err(e) => {
                error!("dropping undecodable ipc result: {e}");
                self.sender = None;
            }
        }
    }
}

impl<T: 'static + Serialize + DeserializeOwned + Send> Serialize for RpcResultSender<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let RpcResultSender::Local {
            channel,
            cancel,
            overloaded,
        } = self
        else {
            panic!();
        };

        let id = channel
            .try_write()
            .map_err(|_| serde::ser::Error::custom("result channel is in use"))?
            .serialize_with(|sender| {
                let endpoint = IpcResultCallback {
                    sender: Some(sender),
                    overloaded: overloaded.clone(),
                    _cancel_on_drop: cancel.clone().drop_guard(),
                };
                let (id, close_sender) = ipc_register(endpoint);
                let cancel = cancel.clone();
                tokio::spawn(async move {
                    cancel.cancelled().await;
                    let _ = close_sender.send(id);
                });
                debug!("created sender {id} -> {}", std::any::type_name::<T>());
                id
            });

        serializer.serialize_u64(id)
    }
}

impl<'de, T> Deserialize<'de> for RpcResultSender<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let id = u64::deserialize(deserializer)?;
        let (router, cancel) = ipc_router(id).map_err(serde::de::Error::custom)?;
        let (sx, mut rx) = tokio::sync::mpsc::channel(1);

        let cancel_router = router.clone();
        tokio::spawn(async move {
            rx.recv().await; // block till all senders are dropped
            let _ = cancel_router.send((id, IpcMessage::Closed));
        });

        Ok(Self::Remote {
            id,
            router: Arc::new(AsyncRwLock::new(Some(router))),
            receiver_dropped: cancel,
            sender_alive: sx,
        })
    }
}
