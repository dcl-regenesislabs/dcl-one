//! The control loop: one session per engine incarnation.
//!
//! On `starting` the supervisor mints everything the scene needs for that incarnation and
//! sends the pod's single `add-scene`. It answers the engine's renewal requests from the mint
//! endpoint, re-sends `add-scene` with a fresh adapter only to re-dial the room, and ends the
//! process on a terminal outcome (see [`crate::exit`]). An incarnation ending (EOF on the
//! engine's stdout) drops readiness and abandons its mints; the next one starts over.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::annotations::SceneMeta;
use crate::engine::{BridgeEvent, Commands, Starts};
use crate::exit;
use crate::metrics::Readiness;
use crate::mint::{EngineStart, Kind, MintClient, MintError, Minted};
use crate::protocol::{Command, Event, LogGate};
use crate::telemetry::Telemetry;
use crate::telemetry::otlp::Severity;

/// Legacy throttles: a storage renewal minted at most every 30 s, credits every 25 s (cached
/// answers in between), one room re-dial every 10 s. A Pulse grant is minted at most every
/// 30 s, except that one rejection in that window may ask again. An `add-scene` the engine's
/// stdin could not take is retried every `add_retry`. After a terminal outcome the engine's
/// stdout is read for at most `drain` before telemetry is flushed.
#[derive(Clone, Debug)]
pub struct Throttles {
    pub storage: Duration,
    pub credits: Duration,
    pub redial: Duration,
    pub grant: Duration,
    pub add_retry: Duration,
    pub drain: Duration,
}

impl Default for Throttles {
    fn default() -> Self {
        Self {
            storage: Duration::from_secs(30),
            credits: Duration::from_secs(25),
            redial: Duration::from_secs(10),
            grant: Duration::from_secs(30),
            add_retry: Duration::from_secs(1),
            drain: Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    Initial,
    Storage,
    Credits,
    Grant,
    Redial,
}

impl Purpose {
    fn label(self) -> &'static str {
        match self {
            Purpose::Initial => "initial",
            Purpose::Storage => "storage",
            Purpose::Credits => "credits",
            Purpose::Grant => "grant",
            Purpose::Redial => "redial",
        }
    }
}

struct Minting {
    incarnation: u64,
    purpose: Purpose,
    result: Result<Minted, MintError>,
}

#[derive(Default)]
struct Renewal {
    in_flight: Option<AbortHandle>,
    last_at: Option<Instant>,
    cached: Option<String>,
}

struct Session {
    incarnation: u64,
    /// From `Started`, which the bridge sends before the run's `starting`.
    engine_start: u64,
    commands: Commands,
    address: Option<String>,
    started: bool,
    added: bool,
    initial: Option<AbortHandle>,
    storage: Renewal,
    credits: Renewal,
    assignment: Option<String>,
    grant: Option<AbortHandle>,
    grant_last: Option<Instant>,
    grant_bypass_used: bool,
    redial: Option<AbortHandle>,
    redial_due: Option<Instant>,
    last_redial: Option<Instant>,
    /// An `add-scene` the engine's stdin could not take yet.
    pending_add: Option<Command>,
    add_due: Option<Instant>,
}

impl Session {
    fn abort_all(&mut self) {
        for handle in [
            self.initial.take(),
            self.storage.in_flight.take(),
            self.credits.in_flight.take(),
            self.grant.take(),
            self.redial.take(),
        ]
        .into_iter()
        .flatten()
        {
            handle.abort();
        }
    }
}

pub struct Supervisor {
    pub meta: SceneMeta,
    pub mint: MintClient,
    pub starts: Starts,
    pub telemetry: Telemetry,
    pub readiness: Readiness,
    pub throttles: Throttles,
}

enum Step {
    Continue,
    Exit(i32),
}

impl Supervisor {
    /// Runs until a terminal outcome or `shutdown` (which yields its own exit code); returns
    /// the exit code after flushing telemetry.
    pub async fn run(
        self,
        mut events: mpsc::Receiver<BridgeEvent>,
        shutdown: impl std::future::Future<Output = i32>,
    ) -> i32 {
        let this = Arc::new(self);
        let (mint_tx, mut mint_rx) = mpsc::channel::<Minting>(16);
        let mut session: Option<Session> = None;
        tokio::pin!(shutdown);
        let mut heartbeat = tokio::time::interval(crate::metrics::HEARTBEAT);
        let code = loop {
            let redial_due = session.as_ref().and_then(|s| s.redial_due);
            let add_due = session.as_ref().and_then(|s| s.add_due);
            let step = tokio::select! {
                code = &mut shutdown => {
                    tracing::info!(code, "shutting down");
                    break code;
                }
                event = events.recv() => match event {
                    Some(event) => this.on_bridge(event, &mut session, &mint_tx),
                    None => {
                        tracing::error!("the engine bridge stopped");
                        break exit::SETUP;
                    }
                },
                Some(minting) = mint_rx.recv() => this.on_minted(minting, &mut session).await,
                () = sleep_until(redial_due) => {
                    if let Some(s) = session.as_mut() {
                        s.redial_due = None;
                        this.start_redial(s, &mint_tx);
                    }
                    Step::Continue
                }
                () = sleep_until(add_due) => {
                    if let Some(s) = session.as_mut() {
                        this.send_add(s);
                    }
                    Step::Continue
                }
                _ = heartbeat.tick() => {
                    this.readiness.beat();
                    Step::Continue
                }
            };
            if let Step::Exit(code) = step {
                break code;
            }
        };
        this.readiness.set(false);
        if let Some(mut s) = session.take() {
            s.abort_all();
            let incarnation = s.incarnation;
            // the engine's last lines (the stack trace behind a failure) still reach telemetry:
            // read its stdout until it ends or the drain window passes, then close its stdin,
            // which ends it
            let ended = disconnected(&mut events, incarnation, this.throttles.drain).await;
            drop(s);
            if !ended && !disconnected(&mut events, incarnation, Duration::from_millis(500)).await {
                tracing::warn!("the engine's stdout stayed open; flushing what arrived");
            }
        }
        this.telemetry.stop().await;
        code
    }

    /// Sends the pending `add-scene`, or schedules another try.
    fn send_add(&self, s: &mut Session) {
        s.add_due = None;
        let Some(command) = s.pending_add.take() else {
            return;
        };
        if s.commands.send(&command) {
            s.added = true;
            tracing::info!(engine_start = s.engine_start, "add-scene sent");
        } else {
            s.pending_add = Some(command);
            s.add_due = Some(Instant::now() + self.throttles.add_retry);
        }
    }

    fn on_bridge(
        &self,
        event: BridgeEvent,
        session: &mut Option<Session>,
        mint_tx: &mpsc::Sender<Minting>,
    ) -> Step {
        match event {
            BridgeEvent::Connected {
                incarnation,
                commands,
            } => {
                tracing::info!(incarnation, "engine connected");
                if let Some(old) = session.as_mut() {
                    old.abort_all();
                }
                *session = Some(Session {
                    incarnation,
                    engine_start: 0,
                    commands,
                    address: None,
                    started: false,
                    added: false,
                    initial: None,
                    storage: Renewal::default(),
                    credits: Renewal::default(),
                    assignment: None,
                    grant: None,
                    grant_last: None,
                    grant_bypass_used: false,
                    redial: None,
                    redial_due: None,
                    last_redial: None,
                    pending_add: None,
                    add_due: None,
                });
                Step::Continue
            }
            BridgeEvent::Started {
                incarnation,
                engine_start,
            } => {
                if let Some(s) = session.as_mut().filter(|s| s.incarnation == incarnation) {
                    tracing::info!(incarnation, engine_start, "engine starting");
                    s.engine_start = engine_start;
                }
                Step::Continue
            }
            BridgeEvent::Disconnected { incarnation } => {
                if let Some(mut old) = session.take_if(|s| s.incarnation == incarnation) {
                    tracing::warn!(incarnation, "engine exited; waiting for its restart");
                    old.abort_all();
                    self.readiness.set(false);
                }
                Step::Continue
            }
            BridgeEvent::Control { incarnation, event } => match session.as_mut() {
                Some(s) if s.incarnation == incarnation => self.on_event(event, s, mint_tx),
                _ => Step::Continue,
            },
        }
    }

    fn ours(&self, scene: &str) -> bool {
        static GATE: LogGate = LogGate::new("foreign_scene");
        let ours = scene == self.meta.entity_hash;
        if !ours && GATE.allow() {
            tracing::warn!(scene = %crate::protocol::sanitize(scene), "event for another scene ignored");
        }
        ours
    }

    fn on_event(&self, event: Event, s: &mut Session, mint_tx: &mpsc::Sender<Minting>) -> Step {
        match event {
            Event::Starting { address } => {
                if s.started {
                    return Step::Continue;
                }
                s.started = true;
                if address.is_none() {
                    tracing::warn!(
                        "the engine reported no session address; minting without a Pulse grant"
                    );
                }
                s.address = address;
                let mut want = vec![
                    Kind::RoomAdapter,
                    Kind::StorageDelegation,
                    Kind::CreditsDelegation,
                ];
                if s.address.is_some() {
                    want.push(Kind::PulseGrant);
                }
                s.initial = Some(self.spawn_mint(s, Purpose::Initial, want, mint_tx));
                Step::Continue
            }
            Event::SceneLive { scene } if self.ours(&scene) => {
                // live only counts for the scene this supervisor added
                if !s.added {
                    return Step::Continue;
                }
                static GATE: LogGate = LogGate::new("scene_live");
                if GATE.allow() {
                    tracing::info!("scene live");
                }
                self.readiness.set(true);
                Step::Continue
            }
            Event::SceneBroken { scene } if self.ours(&scene) => {
                tracing::error!("scene broken");
                self.telemetry
                    .engine_log(Severity::Error, "scene reported broken by runtime");
                Step::Exit(exit::SCENE_BROKEN)
            }
            Event::SceneFailed { scene, error } if self.ours(&scene) => {
                tracing::error!(%error, "scene failed");
                self.telemetry
                    .engine_log(Severity::Error, &format!("scene failed: {error}"));
                Step::Exit(exit::FATAL)
            }
            Event::RoomDisconnected { scene } if self.ours(&scene) => {
                static GATE: LogGate = LogGate::new("room_disconnected");
                if GATE.allow() {
                    tracing::warn!("scene room disconnected; re-dialling with a fresh adapter");
                }
                self.telemetry.engine_log(
                    Severity::Warn,
                    "scene room disconnected; reconnecting with a fresh adapter",
                );
                if s.added
                    && s.redial.is_none()
                    && s.redial_due.is_none()
                    && s.pending_add.is_none()
                {
                    let due = s.last_redial.map(|at| at + self.throttles.redial);
                    match due {
                        Some(due) if due > Instant::now() => s.redial_due = Some(due),
                        _ => self.start_redial(s, mint_tx),
                    }
                }
                Step::Continue
            }
            Event::StorageRequest { scene } if self.ours(&scene) => {
                if !s.added {
                    return Step::Continue;
                }
                if let Some(cached) = cached(&s.storage, self.throttles.storage) {
                    s.commands.send(&Command::StorageDelegationResponse {
                        scene_id: self.meta.entity_hash.clone(),
                        delegation: cached,
                    });
                } else if s.storage.in_flight.is_none() {
                    s.storage.last_at = Some(Instant::now());
                    s.storage.in_flight = Some(self.spawn_mint(
                        s,
                        Purpose::Storage,
                        vec![Kind::StorageDelegation],
                        mint_tx,
                    ));
                }
                Step::Continue
            }
            Event::CreditsRequest { scene, assignment } if self.ours(&scene) => {
                if !s.added || s.assignment.as_deref() != Some(assignment.as_str()) {
                    return Step::Continue;
                }
                if let Some(cached) = cached(&s.credits, self.throttles.credits) {
                    s.commands.send(&Command::CreditsDelegationResponse {
                        scene_id: self.meta.entity_hash.clone(),
                        assignment,
                        delegation: cached,
                    });
                } else if s.credits.in_flight.is_none() {
                    s.credits.last_at = Some(Instant::now());
                    s.credits.in_flight = Some(self.spawn_mint(
                        s,
                        Purpose::Credits,
                        vec![Kind::CreditsDelegation],
                        mint_tx,
                    ));
                }
                Step::Continue
            }
            Event::GrantRequest { scene } if self.ours(&scene) => {
                self.request_grant(s, false, mint_tx);
                Step::Continue
            }
            Event::GrantRejected { scene } if self.ours(&scene) => {
                self.request_grant(s, true, mint_tx);
                Step::Continue
            }
            Event::Error { scene, error } => {
                static GATE: LogGate = LogGate::new("engine_error");
                if scene
                    .as_deref()
                    .is_none_or(|scene| scene == self.meta.entity_hash)
                    && GATE.allow()
                {
                    tracing::error!(%error, "engine error");
                }
                Step::Continue
            }
            Event::Other { kind } => {
                tracing::debug!(%kind, "engine event");
                Step::Continue
            }
            _ => Step::Continue,
        }
    }

    /// One mint in flight answers a rejection and the request after it. Mints are at most
    /// one per grant window; one rejection inside the window may bypass it.
    fn request_grant(&self, s: &mut Session, rejected: bool, mint_tx: &mpsc::Sender<Minting>) {
        if !s.added || s.grant.is_some() {
            return;
        }
        if s.address.is_none() {
            static GATE: LogGate = LogGate::new("grant_without_address");
            if GATE.allow() {
                tracing::warn!("Pulse grant asked for, but the engine reported no session address");
            }
            return;
        }
        let in_window = s
            .grant_last
            .is_some_and(|at| at.elapsed() < self.throttles.grant);
        if in_window {
            if !rejected || s.grant_bypass_used {
                tracing::debug!("Pulse grant request throttled");
                return;
            }
            s.grant_bypass_used = true;
        } else {
            s.grant_bypass_used = false;
            s.grant_last = Some(Instant::now());
        }
        s.grant = Some(self.spawn_mint(s, Purpose::Grant, vec![Kind::PulseGrant], mint_tx));
    }

    fn start_redial(&self, s: &mut Session, mint_tx: &mpsc::Sender<Minting>) {
        s.last_redial = Some(Instant::now());
        s.redial = Some(self.spawn_mint(s, Purpose::Redial, vec![Kind::RoomAdapter], mint_tx));
    }

    fn spawn_mint(
        &self,
        s: &Session,
        purpose: Purpose,
        want: Vec<Kind>,
        mint_tx: &mpsc::Sender<Minting>,
    ) -> AbortHandle {
        let client = self.mint.clone();
        let starts = self.starts.clone();
        let engine_start = s.engine_start;
        let address = s.address.clone();
        let incarnation = s.incarnation;
        let tx = mint_tx.clone();
        tokio::spawn(async move {
            let start = SessionStart {
                first: std::sync::atomic::AtomicBool::new(true),
                engine_start,
                starts,
            };
            let result = client
                .mint(purpose.label(), &want, address.as_deref(), &start)
                .await;
            let _ = tx
                .send(Minting {
                    incarnation,
                    purpose,
                    result,
                })
                .await;
        })
        .abort_handle()
    }

    async fn on_minted(&self, minting: Minting, session: &mut Option<Session>) -> Step {
        let Some(s) = session
            .as_mut()
            .filter(|s| s.incarnation == minting.incarnation)
        else {
            return Step::Continue;
        };
        match minting.purpose {
            Purpose::Initial => s.initial = None,
            Purpose::Storage => s.storage.in_flight = None,
            Purpose::Credits => s.credits.in_flight = None,
            Purpose::Grant => s.grant = None,
            Purpose::Redial => s.redial = None,
        }
        let minted = match minting.result {
            Ok(minted) => minted,
            Err(MintError::Superseded) => {
                tracing::warn!("the scene was superseded; removing it");
                s.commands
                    .send_and_wait(
                        &Command::RemoveScene {
                            scene_id: self.meta.entity_hash.clone(),
                        },
                        Duration::from_secs(2),
                    )
                    .await;
                return Step::Exit(exit::SUPERSEDED);
            }
            Err(MintError::Fatal(why)) => {
                tracing::error!(reason = %why, "mint refused");
                return Step::Exit(exit::FATAL);
            }
        };
        if minted.scene_id != self.meta.entity_hash {
            tracing::error!("the mint endpoint answered for another scene");
            return Step::Exit(exit::FATAL);
        }
        let scene_id = self.meta.entity_hash.clone();
        match minting.purpose {
            Purpose::Initial => {
                // a stale-engine retry may have settled on a later count
                if s.engine_start != minted.engine_start {
                    s.engine_start = minted.engine_start;
                    self.telemetry.set_engine_start(s.engine_start);
                }
                let credits = minted.credits_delegation;
                let expected = format!("{}:{}", self.meta.execution_id, s.engine_start);
                if credits.as_ref().is_some_and(|c| c.assignment != expected) {
                    tracing::error!("the credits assignment is not this engine's");
                    return Step::Exit(exit::FATAL);
                }
                s.assignment = credits.as_ref().map(|c| c.assignment.clone());
                s.storage.cached.clone_from(&minted.storage_delegation);
                s.storage.last_at = Some(Instant::now());
                s.credits.cached = credits.as_ref().map(|c| c.delegation.clone());
                s.credits.last_at = Some(Instant::now());
                if minted.pulse_grant.is_some() {
                    s.grant_last = Some(Instant::now());
                }
                s.pending_add = Some(Command::AddScene {
                    scene_id,
                    urn: self.meta.urn.clone(),
                    realm: self.meta.realm.clone(),
                    adapter: minted.room_adapter.unwrap_or_default(),
                    storage_delegation: minted.storage_delegation,
                    credits_assignment: credits.as_ref().map(|c| c.assignment.clone()),
                    credits_delegation: credits.map(|c| c.delegation),
                    pulse_grant: minted.pulse_grant,
                });
                self.send_add(s);
            }
            Purpose::Redial => {
                // the engine reports a disconnect once, so a re-dial its stdin could not take
                // yet is retried like the first `add-scene`
                s.pending_add = Some(Command::AddScene {
                    scene_id,
                    urn: self.meta.urn.clone(),
                    realm: self.meta.realm.clone(),
                    adapter: minted.room_adapter.unwrap_or_default(),
                    storage_delegation: None,
                    credits_assignment: None,
                    credits_delegation: None,
                    pulse_grant: None,
                });
                self.send_add(s);
            }
            Purpose::Storage => {
                if let Some(delegation) = minted.storage_delegation {
                    s.storage.cached = Some(delegation.clone());
                    s.commands.send(&Command::StorageDelegationResponse {
                        scene_id,
                        delegation,
                    });
                }
            }
            Purpose::Credits => {
                let Some(credits) = minted.credits_delegation else {
                    return Step::Continue;
                };
                if s.assignment.as_deref() != Some(credits.assignment.as_str()) {
                    tracing::warn!("credits delegation for another assignment dropped");
                    return Step::Continue;
                }
                s.credits.cached = Some(credits.delegation.clone());
                s.commands.send(&Command::CreditsDelegationResponse {
                    scene_id,
                    assignment: credits.assignment,
                    delegation: credits.delegation,
                });
            }
            Purpose::Grant => {
                if let Some(grant) = minted.pulse_grant {
                    s.commands
                        .send(&Command::PulseGrantResponse { scene_id, grant });
                }
            }
        }
        Step::Continue
    }
}

/// The incarnation's count first; on a stale-engine retry the count read again from the
/// volume, which the controller's `expectedEngineStart` may have moved forward.
struct SessionStart {
    first: std::sync::atomic::AtomicBool,
    engine_start: u64,
    starts: Starts,
}

impl EngineStart for SessionStart {
    fn read(&self) -> u64 {
        if self.first.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.engine_start
        } else {
            self.starts.current().max(self.engine_start)
        }
    }

    fn adopt(&self, expected: u64) -> bool {
        if expected <= self.engine_start.max(self.starts.current()) {
            return false;
        }
        match self.starts.adopt(expected) {
            Ok(adopted) => adopted,
            Err(e) => {
                tracing::error!(error = %e, "recording the controller's engine start count");
                false
            }
        }
    }
}

/// The cached answer, while it is within the throttle window.
fn cached(renewal: &Renewal, window: Duration) -> Option<String> {
    let fresh = renewal.last_at.is_some_and(|at| at.elapsed() < window);
    if fresh || renewal.in_flight.is_some() {
        renewal.cached.clone()
    } else {
        None
    }
}

/// Waits up to `within` for the incarnation's stdout to end; other events are dropped.
async fn disconnected(
    events: &mut mpsc::Receiver<BridgeEvent>,
    incarnation: u64,
    within: Duration,
) -> bool {
    tokio::time::timeout(within, async {
        while let Some(event) = events.recv().await {
            if matches!(event, BridgeEvent::Disconnected { incarnation: i } if i == incarnation) {
                return true;
            }
        }
        // the bridge is gone, so is the engine's stdout
        true
    })
    .await
    .unwrap_or(false)
}

async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due.into()).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::sample_file;
    use crate::telemetry::{Config, Timings};

    const HASH: &str = "bafkreiscene";

    async fn mint_server() -> url::Url {
        let app = axum::Router::new().route(
            "/mint",
            axum::routing::post(|body: axum::Json<serde_json::Value>| async move {
                let start = &body.0["engineStart"];
                axum::Json(serde_json::json!({
                    "v": 1, "sceneId": HASH, "roomAdapter": "livekit:wss://x?access_token=t",
                    "storageDelegation": "s",
                    "creditsDelegation": {
                        "assignment": format!("6f1c3e9a-0000-4000-8000-000000000001:{start}"),
                        "delegation": "c"
                    }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/mint").parse().unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn add_scenes_the_engine_cannot_take_yet_are_retried() {
        let dir = std::env::temp_dir().join(format!("ssv-add-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("token"), "t").unwrap();
        let meta = SceneMeta::parse(&sample_file(HASH)).unwrap();
        let supervisor = Supervisor {
            telemetry: Telemetry::new(
                &meta,
                Config {
                    exporter: None,
                    limits: Default::default(),
                    timings: Timings::default(),
                    service_name: "s".into(),
                    instance_id: "i".into(),
                    environment: "dev".into(),
                },
            ),
            meta,
            mint: MintClient::new(mint_server().await, dir.join("token"), Default::default())
                .unwrap(),
            starts: Starts::new(dir.join("engine-starts")),
            readiness: Readiness::default(),
            throttles: Throttles {
                add_retry: Duration::from_millis(50),
                drain: Duration::from_millis(100),
                ..Throttles::default()
            },
        };
        // a rendezvous channel nobody reads: every send fails as a full queue would
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let (events_tx, events_rx) = mpsc::channel(8);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(supervisor.run(events_rx, async move {
            let _ = stop_rx.await;
            exit::TERMINATED
        }));
        events_tx
            .send(BridgeEvent::Connected {
                incarnation: 1,
                commands: Commands::new(tx),
            })
            .await
            .unwrap();
        events_tx
            .send(BridgeEvent::Started {
                incarnation: 1,
                engine_start: 0,
            })
            .await
            .unwrap();
        events_tx
            .send(BridgeEvent::Control {
                incarnation: 1,
                event: Event::Starting { address: None },
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        // the engine starts reading: the next retry gets through
        let (line, rx) = tokio::task::spawn_blocking(move || {
            let line = rx
                .recv_timeout(Duration::from_secs(5))
                .map(|outgoing| outgoing.line);
            (line, rx)
        })
        .await
        .unwrap();
        let line = line.expect("add-scene was never retried");
        assert!(line.contains("\"type\":\"add-scene\""), "{line}");
        // the engine reports a lost room once: a re-dial it cannot take yet is retried too
        events_tx
            .send(BridgeEvent::Control {
                incarnation: 1,
                event: Event::RoomDisconnected { scene: HASH.into() },
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (line, rx) = tokio::task::spawn_blocking(move || {
            let line = rx.recv_timeout(Duration::from_secs(5)).map(|o| o.line);
            (line, rx)
        })
        .await
        .unwrap();
        let line = line.expect("the re-dial was never retried");
        assert!(line.contains("\"type\":\"add-scene\""), "{line}");
        assert!(!line.contains("storageDelegation"), "{line}");
        drop(rx);
        let _ = stop_tx.send(());
        assert_eq!(task.await.unwrap(), exit::TERMINATED);
        drop(events_tx);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
