//! A room's outgoing data packets, published in the order they were queued.

#[cfg(not(target_arch = "wasm32"))]
use std::{future::Future, panic::AssertUnwindSafe};

#[cfg(not(target_arch = "wasm32"))]
use futures_util::FutureExt;

#[cfg(not(target_arch = "wasm32"))]
use livekit::{DataPacket, Room, RoomResult};
use tokio::sync::mpsc;

#[cfg(target_arch = "wasm32")]
use crate::livekit::web::{DataPacket, Room, RoomResult};
use crate::livekit::LivekitRuntime;

/// Publishes a room's data packets and reports each one's outcome, with its size, in
/// [`Self::try_recv_sent`].
pub(super) struct DataPublisher {
    /// One queue per reliability, each drained by a task that awaits a publish before it submits
    /// the next: with one task per packet, the runtime may run a newer one first. A lossy packet does not
    /// wait behind a reliable one held back by a full data channel.
    #[cfg(not(target_arch = "wasm32"))]
    lanes: [Option<mpsc::UnboundedSender<(DataPacket, usize)>>; 2],
    sent_sender: mpsc::UnboundedSender<RoomResult<usize>>,
    sent: mpsc::UnboundedReceiver<RoomResult<usize>>,
}

impl Default for DataPublisher {
    fn default() -> Self {
        let (sent_sender, sent) = mpsc::unbounded_channel();
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            lanes: [None, None],
            sent_sender,
            sent,
        }
    }
}

impl DataPublisher {
    pub fn publish(
        &mut self,
        room: &Room,
        runtime: &LivekitRuntime,
        packet: DataPacket,
        size: usize,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        self.enqueue(runtime, packet, size, || {
            let participant = room.local_participant();
            move |packet| {
                let participant = participant.clone();
                async move { participant.publish_data(packet).await }
            }
        });
        // The command reaches the page now, in call order, and the page publishes a room's
        // packets one after another; awaiting each reply here would cost a frame per packet.
        #[cfg(target_arch = "wasm32")]
        {
            let published = room.local_participant().publish_data(packet);
            let sent = self.sent_sender.clone();
            runtime.spawn(async move {
                let _ = sent.send(published.await.map(|()| size));
            });
        }
    }

    pub fn try_recv_sent(&mut self) -> Option<RoomResult<usize>> {
        self.sent.try_recv().ok()
    }

    /// Queues the packet on its reliability's lane, starting the lane's task with `publisher` on
    /// first use.
    #[cfg(not(target_arch = "wasm32"))]
    fn enqueue<P, F>(
        &mut self,
        runtime: &LivekitRuntime,
        packet: DataPacket,
        size: usize,
        publisher: impl FnOnce() -> P,
    ) where
        P: FnMut(DataPacket) -> F + Send + 'static,
        F: Future<Output = RoomResult<()>> + Send + 'static,
    {
        let reliable = packet.reliable;
        let lane = self.lanes[usize::from(reliable)].get_or_insert_with(|| {
            let (lane, packets) = mpsc::unbounded_channel();
            runtime.spawn(publish_in_order(
                reliable,
                packets,
                publisher(),
                self.sent_sender.clone(),
            ));
            lane
        });
        // the task only ends once this sender is gone
        let _ = lane.send((packet, size));
    }
}

/// Publishes each queued packet once the previous one completed, until the queue closes. A
/// publish that panics is logged and its packet dropped; the packets after it still go out.
#[cfg(not(target_arch = "wasm32"))]
async fn publish_in_order<P, F, E>(
    reliable: bool,
    mut packets: mpsc::UnboundedReceiver<(P, usize)>,
    mut publish: impl FnMut(P) -> F,
    sent: mpsc::UnboundedSender<Result<usize, E>>,
) where
    F: Future<Output = Result<(), E>>,
{
    while let Some((packet, size)) = packets.recv().await {
        let publish = AssertUnwindSafe(async { publish(packet).await }).catch_unwind();
        match publish.await {
            Ok(result) => {
                let _ = sent.send(result.map(|()| size));
            }
            Err(_) => bevy::log::error!(
                "a {} data packet publish panicked; dropped {size} bytes",
                if reliable { "reliable" } else { "lossy" }
            ),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn packets_complete_in_the_order_they_were_queued() {
        let runtime = LivekitRuntime::new();
        let (queue, packets) = mpsc::unbounded_channel();
        let (sent_sender, mut sent) = mpsc::unbounded_channel::<Result<usize, ()>>();
        let published = Arc::new(Mutex::new(Vec::new()));
        let record = published.clone();
        runtime.spawn(publish_in_order(
            true,
            packets,
            move |packet: usize| {
                let record = record.clone();
                async move {
                    // the next publish must wait even when this one suspends
                    if packet.is_multiple_of(3) {
                        tokio::task::yield_now().await;
                    }
                    record.lock().unwrap().push(packet);
                    Ok(())
                }
            },
            sent_sender,
        ));

        for packet in 0..50 {
            queue.send((packet, packet * 10)).unwrap();
        }
        drop(queue);

        let sizes = runtime.block_on(async {
            let mut sizes = Vec::new();
            while let Some(size) = sent.recv().await {
                sizes.push(size.unwrap());
            }
            sizes
        });
        let expected: Vec<usize> = (0..50).collect();
        assert_eq!(*published.lock().unwrap(), expected);
        assert_eq!(sizes, expected.iter().map(|p| p * 10).collect::<Vec<_>>());
    }

    /// Blocks the runtime's one worker until the returned sender is dropped.
    fn hold_worker(runtime: &LivekitRuntime) -> std::sync::mpsc::Sender<()> {
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let (held, wait_held) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            held.send(()).unwrap();
            let _ = hold.recv();
        });
        wait_held.recv().unwrap();
        release
    }

    #[test]
    fn a_burst_queued_while_the_worker_is_busy_publishes_in_order() {
        // One task per packet fails this: past a batch, the worker takes a newer task from the
        // runtime's global queue ahead of older ones in its local queue.
        const BURST: usize = 1000;
        let runtime = LivekitRuntime::new();
        let release = hold_worker(&runtime);
        let mut publisher = DataPublisher::default();
        let published = Arc::new(Mutex::new(Vec::new()));

        for n in 0..BURST {
            let packet = DataPacket {
                payload: n.to_le_bytes().to_vec(),
                reliable: true,
                ..Default::default()
            };
            publisher.enqueue(&runtime, packet, 1, || {
                let record = published.clone();
                move |packet: DataPacket| {
                    let record = record.clone();
                    async move {
                        let n = usize::from_le_bytes(packet.payload.try_into().unwrap());
                        record.lock().unwrap().push(n);
                        Ok(())
                    }
                }
            });
        }
        drop(release);

        runtime.block_on(async {
            for _ in 0..BURST {
                publisher.sent.recv().await.unwrap().unwrap();
            }
        });
        assert_eq!(*published.lock().unwrap(), (0..BURST).collect::<Vec<_>>());
    }

    #[test]
    fn a_panicking_publish_drops_only_its_packet() {
        let runtime = LivekitRuntime::new();
        let (queue, packets) = mpsc::unbounded_channel();
        let (sent_sender, mut sent) = mpsc::unbounded_channel::<Result<usize, ()>>();
        let published = Arc::new(Mutex::new(Vec::new()));
        let record = published.clone();
        runtime.spawn(publish_in_order(
            true,
            packets,
            move |packet: usize| {
                let record = record.clone();
                async move {
                    assert_ne!(packet, 2, "publish panicked");
                    record.lock().unwrap().push(packet);
                    Ok(())
                }
            },
            sent_sender,
        ));

        for packet in 0..5 {
            queue.send((packet, packet * 10)).unwrap();
        }
        drop(queue);

        let sizes = runtime.block_on(async {
            let mut sizes = Vec::new();
            while let Some(size) = sent.recv().await {
                sizes.push(size.unwrap());
            }
            sizes
        });
        assert_eq!(*published.lock().unwrap(), vec![0, 1, 3, 4]);
        assert_eq!(sizes, vec![0, 10, 30, 40]);
    }
}
