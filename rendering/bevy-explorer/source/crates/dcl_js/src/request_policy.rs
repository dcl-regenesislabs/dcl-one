//! A scene's allowance of HTTP requests, whichever engine runs the scene and on either
//! platform: the Fetch permission, the scene's slots and the server's deadline, the address a
//! request may name, the server's caps on a response, and what is counted of each. What sends
//! a permitted request is the host's (`http::HttpClient`), which holds to whatever its
//! platform alone can check: natively the addresses dialled and the redirects followed.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::{Rc, Weak},
    time::Duration,
};

use anyhow::anyhow;
use bevy::platform::time::Instant;
use common::rpc::{RpcCall, RpcResultSender};
use dcl_types::{interface::crdt_context::CrdtContext, RpcCalls, SceneResourceCounters};
use tokio::sync::Semaphore;

use crate::{
    http::{HttpClient, HttpRequest},
    State,
};

// DoS caps for the multi-tenant authoritative server, enforced only in is_server mode.
const SERVER_MAX_BODY_BYTES: u64 = 10 * 1024 * 1024;
const SERVER_MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;

/// The most a response's body may be, where there is a limit: on the server, and more for a
/// request that asked for a range.
pub fn server_body_cap(is_server: bool, range_request: bool) -> Option<u64> {
    is_server.then_some(if range_request {
        SERVER_MAX_ASSET_BYTES
    } else {
        SERVER_MAX_BODY_BYTES
    })
}

const MAX_CONCURRENT_FETCHES: usize = 5;
const SERVER_DEADLINE: Duration = Duration::from_secs(15);

/// A scene's requests in flight: five at once, each held from when it is sent until its
/// response is whole, and on the server within a deadline that starts when it is sent. Requests
/// the engine sends for the scene hold the same slots ([`engine_sent`]).
pub struct SceneRequestBudget {
    outstanding: Cell<u64>,
    slots: Semaphore,
    server_timeout: Option<Duration>,
}

/// A request that was not done within the server's deadline.
#[derive(Debug)]
pub struct DeadlinePassed;

impl SceneRequestBudget {
    pub fn for_scene(is_server: bool) -> Self {
        Self {
            outstanding: Cell::new(0),
            slots: Semaphore::new(MAX_CONCURRENT_FETCHES),
            server_timeout: is_server.then_some(SERVER_DEADLINE),
        }
    }

    pub fn outstanding(&self) -> u64 {
        self.outstanding.get()
    }

    pub fn track_call(&self) -> OutstandingCall<'_> {
        self.outstanding.set(self.outstanding.get() + 1);
        OutstandingCall(&self.outstanding)
    }

    /// Runs `request`, which the engine sends, in one of the scene's slots, held until it is
    /// done. Its deadline is the engine's, which starts when the engine gets it: after the slot.
    async fn hold<F: Future>(&self, request: impl FnOnce() -> F) -> F::Output {
        let _slot = self.slots.acquire().await.expect("scene budget closed");
        request().await
    }

    pub async fn run<F: Future>(&self, request: F) -> Result<F::Output, DeadlinePassed> {
        let _slot = self.slots.acquire().await.expect("scene budget closed");
        match self.server_timeout {
            // (a timer that runs on either platform, which tokio's does not)
            Some(limit) => async_std::future::timeout(limit, request)
                .await
                .map_err(|_| DeadlinePassed),
            None => Ok(request.await),
        }
    }
}

pub struct OutstandingCall<'a>(&'a Cell<u64>);
impl Drop for OutstandingCall<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Counts Fetch calls waiting for permission, queued for a slot, or transferring.
pub fn outstanding_calls(state: &impl State) -> u64 {
    state
        .try_borrow::<Rc<SceneRequestBudget>>()
        .map_or(0, |budget| budget.outstanding())
}

/// The scene's budget, made on first use.
fn scene_budget(state: &mut impl State, is_server: bool) -> Rc<SceneRequestBudget> {
    if state.try_borrow::<Rc<SceneRequestBudget>>().is_none() {
        state.put(Rc::new(SceneRequestBudget::for_scene(is_server)));
    }
    state.borrow::<Rc<SceneRequestBudget>>().clone()
}

/// A request the engine sends for the scene (a storage request, or a signed fetch the engine may
/// send): `start` queues it and gives what awaits the engine's answer. It waits for one of the
/// scene's slots before it is queued and holds it until the answer, counted as outstanding
/// throughout, so it shares the scene's slots with its own fetches.
pub async fn engine_sent<S: State, F: Future>(
    state: &Rc<RefCell<S>>,
    start: impl FnOnce() -> Result<F, anyhow::Error>,
) -> Result<F::Output, anyhow::Error> {
    let budget = {
        let mut op_state = state.borrow_mut();
        let is_server = op_state
            .try_borrow::<CrdtContext>()
            .is_some_and(|context| context.is_server);
        scene_budget(&mut *op_state, is_server)
    };
    let _call = budget.track_call();
    budget.hold(|| async move { Ok(start()?.await) }).await
}

/// URL host is the world-storage service (`storage.decentraland.*`).
pub fn is_storage_url(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| {
                h.strip_prefix("storage.decentraland.")
                    .is_some_and(|tld| !tld.contains('.'))
            })
        })
        .unwrap_or(false)
}

pub fn count_started(counters: &mut SceneResourceCounters, is_storage: bool) {
    counters.fetch_started += 1;
    if is_storage {
        counters.storage_requests += 1;
    }
}

/// `status` is `None` for a request that failed.
pub fn count_finished(
    counters: &mut SceneResourceCounters,
    status: Option<u16>,
    is_storage: bool,
    started: Instant,
) {
    counters.fetch_duration_us += started.elapsed().as_micros() as u64;
    match status {
        Some(status) => {
            counters.fetch_completed += 1;
            match status {
                200..=299 => counters.fetch_status_2xx += 1,
                300..=399 => counters.fetch_status_3xx += 1,
                400..=499 => counters.fetch_status_4xx += 1,
                500..=599 => counters.fetch_status_5xx += 1,
                _ => {}
            }
            if is_storage {
                counters.storage_completed += 1;
                if matches!(status, 401 | 403) {
                    counters.storage_unauthorized += 1;
                }
            }
        }
        None => {
            counters.fetch_failed += 1;
            if is_storage {
                counters.storage_failed += 1;
            }
        }
    }
}

/// Asks the engine whether the scene may fetch `url`, then sends it (`send`, given whether this
/// is the server and whether the scene may reach the local network) in one of the scene's
/// slots, within the server's deadline. The call counts as outstanding throughout.
pub async fn permitted<S: State, T, F>(
    state: &Rc<RefCell<S>>,
    url: String,
    send: impl FnOnce(bool, bool) -> F,
) -> Result<T, anyhow::Error>
where
    F: Future<Output = Result<T, anyhow::Error>>,
{
    let (budget, is_server, allow_private) = {
        let mut op_state = state.borrow_mut();
        let is_server = op_state.borrow::<CrdtContext>().is_server;
        let allow_private = allow_private_network(&*op_state);
        (
            scene_budget(&mut *op_state, is_server),
            is_server,
            allow_private,
        )
    };
    let _call = budget.track_call();

    let origin = url::Url::parse(&url)
        .ok()
        .and_then(|url| common::util::prompt_origin(&url))
        .ok_or_else(|| anyhow!("fetch URL has no origin"))?;
    let (sx, rx) = RpcResultSender::channel();
    state
        .borrow_mut()
        .borrow_mut::<RpcCalls>()
        .push(RpcCall::RequestGenericPermission {
            ty: common::structs::PermissionType::Fetch,
            message: Some(origin),
            response: sx,
        })?;
    let permit = rx.await?;
    if !permit {
        anyhow::bail!("User denied fetch request");
    }

    budget
        .run(send(is_server, allow_private))
        .await
        .map_err(|_| anyhow!("fetch request timed out"))?
}

pub fn allow_private_network(state: &impl State) -> bool {
    // The renderer gives this sender only to its bundled HUD or an operator-selected
    // system scene. Hosted scenes never inherit that native privilege. No context fails
    // closed.
    state.try_borrow::<CrdtContext>().is_some_and(|context| {
        context.preview || (!context.is_server && state.has::<crate::SuperUserScene>())
    })
}

/// The scene's side of a request, for a scene in a guest: counted as a JavaScript scene's is,
/// asked of the engine as the Fetch permission, held to what its URL may name without
/// resolving it, then handed to `network` in one of the scene's slots and within the server's
/// deadline. The scene's state is held weakly: the client lives in it.
pub fn client<S: State + 'static>(state: Weak<RefCell<S>>, network: HttpClient) -> HttpClient {
    HttpClient::new(move |request: HttpRequest| {
        let state = state.clone();
        let network = network.clone();
        async move {
            let state = state.upgrade().ok_or("the scene has ended")?;
            let is_storage = is_storage_url(&request.url);
            count_started(
                state.borrow_mut().borrow_mut::<SceneResourceCounters>(),
                is_storage,
            );
            let started = Instant::now();
            let url = request.url.clone();
            let result = permitted(&state, url, move |_, allow_private| async move {
                common::util::assert_public_literal(&request.url, allow_private)?;
                network.send(request).await.map_err(|error| anyhow!(error))
            })
            .await;
            let mut guard = state.borrow_mut();
            let counters = guard.borrow_mut::<SceneResourceCounters>();
            if let Ok(response) = &result {
                counters.fetch_bytes_down += response.body.len() as u64;
            }
            count_finished(
                counters,
                result.as_ref().ok().map(|response| response.status),
                is_storage,
                started,
            );
            result.map_err(|error| error.to_string())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::future::{pending, poll_once, ready, zip};

    // Forty requests of one scene, none of which ends.
    async fn saturate(budget: &SceneRequestBudget, sends: &Cell<usize>) {
        let one = || async {
            let _call = budget.track_call();
            budget
                .run(async {
                    sends.set(sends.get() + 1);
                    pending::<()>().await;
                })
                .await
                .unwrap();
        };
        let mut all: std::pin::Pin<Box<dyn Future<Output = ()> + '_>> = Box::pin(ready(()));
        for _ in 0..40 {
            all = Box::pin(async move {
                zip(all, one()).await;
            });
        }
        all.await
    }

    #[tokio::test]
    async fn busy_scenes_keep_their_own_capacity() {
        for is_server in [false, true] {
            let a = SceneRequestBudget::for_scene(is_server);
            let b = SceneRequestBudget::for_scene(is_server);
            let sends_a = Cell::new(0);
            let sends_b = Cell::new(0);
            let mut busy_a = Box::pin(saturate(&a, &sends_a));
            let mut busy_b = Box::pin(saturate(&b, &sends_b));
            assert!(poll_once(&mut busy_a).await.is_none());
            assert!(poll_once(&mut busy_b).await.is_none());
            assert_eq!((sends_a.get(), sends_b.get()), (5, 5));
            assert_eq!((a.outstanding(), b.outstanding()), (40, 40));

            drop(busy_a);
            assert_eq!(a.outstanding(), 0);
            assert!(a.run(ready(())).await.is_ok());
            assert_eq!(b.outstanding(), 40);
        }
    }

    #[tokio::test]
    async fn server_deadline_starts_only_after_admission() {
        let mut scene = SceneRequestBudget::for_scene(true);
        *scene.server_timeout.as_mut().unwrap() = Duration::from_millis(20);
        let _four_slots = scene.slots.acquire_many(4).await.unwrap();
        let last_slot = scene.slots.acquire().await.unwrap();
        let started = Cell::new(false);
        let mut queued = Box::pin(scene.run(async {
            started.set(true);
            pending::<()>().await
        }));
        let mut next = Box::pin(scene.run(ready(())));
        assert!(poll_once(&mut queued).await.is_none());
        assert!(poll_once(&mut next).await.is_none());
        async_std::task::sleep(Duration::from_millis(50)).await;
        assert!(poll_once(&mut queued).await.is_none());
        assert!(!started.get());
        drop(last_slot);
        assert!(
            poll_once(&mut next).await.is_none(),
            "oldest waiter owns the slot"
        );
        assert!(poll_once(&mut queued).await.is_none());
        assert!(started.get());
        assert!(queued.await.is_err());
        assert!(next.await.is_ok());
    }
}
