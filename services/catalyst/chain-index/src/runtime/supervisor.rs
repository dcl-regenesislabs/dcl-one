//! One event loop per network. A domain supplies the work and decides
//! what a completion means for its checkpoints, retry policy and readers.

use futures::FutureExt;
use tokio::task::{Id, JoinError, JoinSet};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::schedule::{Phase, Slot};

pub type SlotFor<D> = Slot<
    <D as NetworkDriver>::Acquisition,
    <D as NetworkDriver>::Checkpoint,
    <D as NetworkDriver>::Budget,
>;

/// The driver binds a fixed, ordered list of projections to one network.
/// A task may own several slots. The driver records their IDs at dispatch
/// so it can recover them even if the task panics.
pub trait NetworkDriver: Sized + Send {
    type Acquisition: Send;
    type Checkpoint: Send;
    type Budget: Send;
    type Done: Send + 'static;

    fn projection_count(&self) -> usize;
    fn lost(acquisition: &Self::Acquisition) -> &CancellationToken;
    /// Remove the cancelled acquisition before returning.
    fn expire(&mut self, index: usize, slot: &mut SlotFor<Self>, now: Instant);

    /// Start acquisition, dispatch work or postpone the slot. Mark every
    /// participant busy before returning so a companion cannot run twice.
    /// An idle slot must be due in the future unless it just acquired a
    /// lease synchronously and can immediately start its first pass.
    fn dispatch(
        &mut self,
        index: usize,
        slots: &mut [SlotFor<Self>],
        tasks: &mut JoinSet<Self::Done>,
        now: Instant,
    );
    fn progress(&self, slots: &[SlotFor<Self>], standby: bool);

    /// Collect the task even during shutdown. In that case release any new
    /// acquisition and skip follow-up work such as closing a shared pass.
    fn settle(
        &mut self,
        slots: &mut [SlotFor<Self>],
        tasks: &mut JoinSet<Self::Done>,
        done: Result<(Id, Self::Done), JoinError>,
        stopping: bool,
    ) -> impl Future<Output = ()> + Send;
    fn release(&mut self, acquisition: Self::Acquisition) -> impl Future<Output = ()> + Send;
}

/// Start all slots together. Each driver applies its own jitter after
/// acquiring a lease. Running tasks must observe the same shutdown token.
pub async fn run<D: NetworkDriver>(mut driver: D, stop: CancellationToken) {
    let start = Instant::now();
    let mut slots: Vec<SlotFor<D>> = (0..driver.projection_count())
        .map(|_| Slot::new(start))
        .collect();
    let mut tasks = JoinSet::new();
    while !stop.is_cancelled() {
        for i in 0..slots.len() {
            if stop.is_cancelled() {
                break;
            }
            let slot = &mut slots[i];
            if slot.phase != Phase::Idle {
                continue;
            }
            let now = Instant::now();
            if slot
                .acquisition
                .as_ref()
                .is_some_and(|a| D::lost(a).is_cancelled())
            {
                driver.expire(i, slot, now);
                debug_assert!(slot.acquisition.is_none(), "expired acquisition retained");
            }
            if now >= slot.due {
                let acquiring = slot.acquisition.is_none();
                driver.dispatch(i, &mut slots, &mut tasks, now);
                let slot = &slots[i];
                debug_assert!(
                    slot.phase != Phase::Idle
                        || slot.due > now
                        || (acquiring && slot.acquisition.is_some()),
                    "dispatch made no progress"
                );
            }
        }

        // A pending first request alone cannot establish standby.
        let standby =
            !slots.iter().any(|s| s.acquisition.is_some()) && slots.iter().any(|s| s.stood_by);
        driver.progress(&slots, standby);
        let idle = slots.iter().filter(|s| s.phase == Phase::Idle);
        let next = idle.clone().map(|s| s.due).min();
        let leases: Vec<_> = idle
            .filter_map(|s| s.acquisition.as_ref())
            .map(|a| D::lost(a).clone())
            .collect();
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            Some(done) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                driver.settle(&mut slots, &mut tasks, done, stop.is_cancelled()).await;
            }
            _ = any_cancelled(leases) => {}
            _ = sleep_until(next) => {}
        }
    }
    // In-flight lease requests must finish so their locks can be released.
    while let Some(done) = tasks.join_next_with_id().await {
        driver.settle(&mut slots, &mut tasks, done, true).await;
    }
    for slot in slots {
        if let Some(acquisition) = slot.acquisition {
            driver.release(acquisition).await;
        }
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Wake on the first lost lease. A network without held leases waits
/// for its next due time, a completion or shutdown instead.
pub async fn any_cancelled(tokens: Vec<CancellationToken>) {
    if tokens.is_empty() {
        return std::future::pending().await;
    }
    futures::future::select_all(tokens.iter().map(|t| t.cancelled().boxed())).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::mpsc;

    // Slot zero starts a two-member pass. Slot two holds an idle lease
    // whose cancellation must interrupt its hour-long polling interval.
    struct Driver {
        events: mpsc::UnboundedSender<&'static str>,
        idle: CancellationToken,
        finish: CancellationToken,
        panic_once: bool,
        crashing: Option<Id>,
    }

    impl NetworkDriver for Driver {
        type Acquisition = CancellationToken;
        type Checkpoint = ();
        type Budget = ();
        type Done = ();

        fn projection_count(&self) -> usize {
            3
        }

        fn lost(a: &CancellationToken) -> &CancellationToken {
            a
        }

        fn expire(&mut self, i: usize, slot: &mut SlotFor<Self>, now: Instant) {
            assert_eq!(i, 2);
            slot.lose_lease(now + Duration::from_secs(3600));
            self.events.send("expired").unwrap();
        }

        fn dispatch(
            &mut self,
            i: usize,
            slots: &mut [SlotFor<Self>],
            tasks: &mut JoinSet<()>,
            now: Instant,
        ) {
            match i {
                0 => {
                    for slot in &mut slots[..2] {
                        slot.phase = Phase::Running;
                        slot.acquisition = Some(CancellationToken::new());
                    }
                    if std::mem::take(&mut self.panic_once) {
                        self.crashing = Some(tasks.spawn(async { panic!("failed group") }).id());
                    } else {
                        tasks.spawn(self.finish.clone().cancelled_owned());
                        self.events.send("running").unwrap();
                    }
                }
                2 => {
                    slots[i].acquisition = Some(self.idle.clone());
                    slots[i].due = now + Duration::from_secs(3600);
                    self.events.send("ready").unwrap();
                }
                _ => panic!("a group member was dispatched twice"),
            }
        }

        fn progress(&self, _: &[SlotFor<Self>], standby: bool) {
            assert!(!standby);
        }

        async fn settle(
            &mut self,
            slots: &mut [SlotFor<Self>],
            _: &mut JoinSet<()>,
            result: Result<(Id, ()), JoinError>,
            stopping: bool,
        ) {
            if let Some(id) = self.crashing.take() {
                let error = result.unwrap_err();
                assert!(error.is_panic() && !stopping);
                assert_eq!(error.id(), id);
                for slot in &mut slots[..2] {
                    assert!(slot.phase == Phase::Running);
                    slot.phase = Phase::Idle;
                    slot.due = Instant::now();
                }
                self.events.send("recovered").unwrap();
                return;
            }
            result.unwrap();
            assert!(stopping);
            self.events.send("drained").unwrap();
        }

        async fn release(&mut self, a: CancellationToken) {
            assert!(!a.is_cancelled());
            self.events.send("released").unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn lease_loss_wakes_idle_slots_and_shutdown_drains_before_release() {
        let (events, mut rx) = mpsc::unbounded_channel();
        let stop = CancellationToken::new();
        let idle = CancellationToken::new();
        let finish = CancellationToken::new();
        let start = Instant::now();
        let handle = tokio::spawn(run(
            Driver {
                events,
                panic_once: false,
                crashing: None,
                idle: idle.clone(),
                finish: finish.clone(),
            },
            stop.clone(),
        ));
        assert_eq!(rx.recv().await, Some("running"));
        assert_eq!(rx.recv().await, Some("ready"));
        idle.cancel();
        assert_eq!(rx.recv().await, Some("expired"));
        assert_eq!(Instant::now(), start);
        stop.cancel();
        finish.cancel();
        handle.await.unwrap();
        assert_eq!(rx.recv().await, Some("drained"));
        assert_eq!(rx.recv().await, Some("released"));
        assert_eq!(rx.recv().await, Some("released"));
        assert_eq!(rx.recv().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn panicked_group_is_identified_and_dispatched_again() {
        let (events, mut rx) = mpsc::unbounded_channel();
        let stop = CancellationToken::new();
        let finish = CancellationToken::new();
        let handle = tokio::spawn(run(
            Driver {
                events,
                idle: CancellationToken::new(),
                finish: finish.clone(),
                panic_once: true,
                crashing: None,
            },
            stop.clone(),
        ));
        for event in ["ready", "recovered", "running"] {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), rx.recv())
                    .await
                    .unwrap(),
                Some(event)
            );
        }
        stop.cancel();
        finish.cancel();
        handle.await.unwrap();
        assert_eq!(rx.recv().await, Some("drained"));
    }
}
