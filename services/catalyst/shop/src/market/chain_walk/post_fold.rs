//! Share only reads that begin after every participating fold is durable.
//! One batch belongs to the closes from a single walk on one endpoint.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::time::Instant;

use tokio::sync::broadcast;

/// Latest and safe heights. Each close still applies its own safe floor,
/// publication lag, stop block and lease fence.
type Heads = (u64, u64);
type Observation = Result<Heads, Arc<str>>;

#[derive(Default)]
pub(in super::super) struct Batch {
    idle_members: usize,
    max_wait: Duration,
    ready: tokio::sync::Notify,
    deadline: OnceLock<Instant>,
    pending: Mutex<Option<broadcast::WeakSender<Observation>>>,
}

impl Batch {
    pub(in super::super) fn new(idle_members: usize, max_wait: Duration) -> Self {
        Self {
            idle_members,
            max_wait,
            ..Self::default()
        }
    }

    fn join(&self) -> Result<broadcast::Sender<Observation>, broadcast::Receiver<Observation>> {
        let mut pending = self.pending.lock().expect("post-fold batch lock");
        if let Some(sender) = pending.as_ref().and_then(broadcast::WeakSender::upgrade) {
            let receiver = sender.subscribe();
            if sender.receiver_count() + 1 == self.idle_members {
                self.ready.notify_one();
            }
            return Err(receiver);
        }
        // Only the task about to dispatch owns a sender. If it disappears
        // before dispatch, the next caller starts a new batch immediately.
        let (sender, _) = broadcast::channel(1);
        *pending = Some(sender.downgrade());
        Ok(sender)
    }

    /// The caller's future charges its own physical requests, including
    /// retries. A successful follower never polls that future.
    pub(super) async fn read(
        &self,
        load: impl Future<Output = anyhow::Result<Heads>>,
    ) -> anyhow::Result<Heads> {
        match self.join() {
            Ok(sender) => {
                // Late arrivals share the original deadline, so a missing
                // peer cannot add a wait per projection.
                let deadline = *self.deadline.get_or_init(|| Instant::now() + self.max_wait);
                let _ = tokio::time::timeout_at(deadline, self.ready.notified()).await;
                self.pending.lock().expect("post-fold batch lock").take();
                let result = load.await;
                // One failed observation must not trigger another wave of
                // sends against a failed endpoint. The leader reports the
                // original error. Peers retry through normal scheduling.
                let _ = sender.send(
                    result
                        .as_ref()
                        .copied()
                        .map_err(|e| Arc::from(format!("{e:#}"))),
                );
                result
            }
            Err(mut receiver) => match receiver.recv().await {
                Ok(Ok(heads)) => Ok(heads),
                Ok(Err(error)) => anyhow::bail!("shared post-fold head read failed: {error}"),
                // Cancellation or panic drops the sender. Each
                // waiter still has its original, unpolled read and budget.
                Err(_) => load.await,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test(start_paused = true)]
    async fn idle_peers_dispatch_as_soon_as_ready_and_a_missing_peer_has_one_deadline() {
        let start = Instant::now();
        let batch = Batch::new(2, Duration::from_millis(1));
        let (a, b) = tokio::join!(
            biased;
            batch.read(async { Ok((100, 98)) }),
            batch.read(async { panic!("duplicate head read") }),
        );
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(Instant::now(), start);

        let batch = Batch::new(3, Duration::from_millis(1));
        for height in [101, 102] {
            assert_eq!(
                batch.read(async { Ok((height, 98)) }).await.unwrap(),
                (height, 98)
            );
        }
        assert!(start.elapsed() <= Duration::from_millis(2));
    }

    #[tokio::test]
    async fn simultaneous_closes_charge_one_pair_of_polygon_reads() {
        let batch = Batch::new(3, Duration::from_millis(1));
        let requests = Cell::new(0);
        let read = || {
            batch.read(async {
                requests.set(requests.get() + 2);
                Ok((100, 98))
            })
        };
        let (a, b, c) = tokio::join!(read(), read(), read());
        for heads in [a, b, c] {
            assert_eq!(heads.unwrap(), (100, 98));
        }
        assert_eq!(requests.get(), 2);
    }

    #[tokio::test]
    async fn a_later_fold_cannot_join_an_in_flight_or_completed_read() {
        let batch = Batch::new(2, Duration::from_millis(1));
        let (started, dispatched) = tokio::sync::oneshot::channel();
        let (finish, wait) = tokio::sync::oneshot::channel();
        let first = batch.read(async {
            started.send(()).unwrap();
            wait.await.unwrap();
            Ok((100, 98))
        });
        let later = async {
            dispatched.await.unwrap();
            assert_eq!(
                batch.read(async { Ok((103, 101)) }).await.unwrap(),
                (103, 101)
            );
            finish.send(()).unwrap();
        };
        let (first, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(first, later)
        })
        .await
        .expect("late fold waited for an earlier read");
        assert_eq!(first.unwrap(), (100, 98));
        assert_eq!(
            batch.read(async { Ok((105, 104)) }).await.unwrap(),
            (105, 104)
        );
    }

    #[tokio::test]
    async fn failed_dispatch_does_not_send_a_second_wave() {
        let batch = Batch::new(2, Duration::from_millis(1));
        let (leader, follower) = tokio::join!(
            biased;
            batch.read(async { anyhow::bail!("finalized head unavailable") }),
            batch.read(async { panic!("extra send after failed RPC") }),
        );
        let cause = leader.unwrap_err().to_string();
        assert!(follower.unwrap_err().to_string().contains(&cause));
        assert_eq!(
            batch.read(async { Ok((102, 99)) }).await.unwrap(),
            (102, 99)
        );
    }

    #[tokio::test]
    async fn cancelling_before_or_during_dispatch_releases_waiters() {
        for dispatch in [false, true] {
            let batch = Batch::new(2, Duration::from_millis(1));
            let mut follower = Box::pin(batch.read(async { Ok((101, 98)) }));
            {
                let mut leader = Box::pin(batch.read(std::future::pending()));
                assert!(futures::poll!(&mut leader).is_pending());
                assert!(futures::poll!(&mut follower).is_pending());
                if dispatch {
                    assert!(futures::poll!(&mut leader).is_pending());
                }
            }
            assert_eq!(follower.await.unwrap(), (101, 98));
            assert_eq!(
                batch.read(async { Ok((102, 99)) }).await.unwrap(),
                (102, 99)
            );
        }
    }

    #[tokio::test]
    async fn a_disconnected_waiter_does_not_cancel_the_read() {
        let batch = Batch::new(2, Duration::from_millis(1));
        let mut leader = Box::pin(batch.read(async { Ok((101, 98)) }));
        assert!(futures::poll!(&mut leader).is_pending());
        {
            let mut follower = Box::pin(batch.read(std::future::pending()));
            assert!(futures::poll!(&mut follower).is_pending());
        }
        assert_eq!(leader.await.unwrap(), (101, 98));
    }
}
