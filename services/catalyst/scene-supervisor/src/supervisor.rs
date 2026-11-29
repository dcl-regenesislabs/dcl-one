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
use crate::mint::{Kind, MintClient, MintError, Minted};
use crate::protocol::{Command, Event, Grant};
use crate::telemetry::Telemetry;
use crate::telemetry::otlp::Severity;

/// Legacy throttles: a storage renewal minted at most every 30 s, credits every 25 s (cached
/// answers in between), one room re-dial every 10 s.
#[derive(Clone, Debug)]
pub struct Throttles {
    pub storage: Duration,
    pub credits: Duration,
    pub redial: Duration,
}

impl Default for Throttles {
    fn default() -> Self {
        Self {
            storage: Duration::from_secs(30),
            credits: Duration::from_secs(25),
            redial: Duration::from_secs(10),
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
    redial: Option<AbortHandle>,
    redial_due: Option<Instant>,
    last_redial: Option<Instant>,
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
    /// Runs until a terminal outcome or `shutdown`; returns the exit code after flushing
    /// telemetry.
    pub async fn run(
        self,
        mut events: mpsc::Receiver<BridgeEvent>,
        shutdown: impl std::future::Future<Output = ()>,
    ) -> i32 {
        let this = Arc::new(self);
        let (mint_tx, mut mint_rx) = mpsc::channel::<Minting>(16);
        let mut session: Option<Session> = None;
        tokio::pin!(shutdown);
        let code = loop {
            let redial_due = session.as_ref().and_then(|s| s.redial_due);
            let step = tokio::select! {
                () = &mut shutdown => {
                    tracing::info!("shutting down");
                    break exit::TERMINATED;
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
            };
            if let Step::Exit(code) = step {
                break code;
            }
        };
        if let Some(s) = session.as_mut() {
            s.abort_all();
        }
        this.readiness.set(false);
        this.telemetry.stop().await;
        code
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
                engine_start,
                commands,
            } => {
                tracing::info!(incarnation, engine_start, "engine connected");
                if let Some(old) = session.as_mut() {
                    old.abort_all();
                }
                *session = Some(Session {
                    incarnation,
                    engine_start,
                    commands,
                    address: None,
                    started: false,
                    added: false,
                    initial: None,
                    storage: Renewal::default(),
                    credits: Renewal::default(),
                    assignment: None,
                    grant: None,
                    redial: None,
                    redial_due: None,
                    last_redial: None,
                });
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
        let ours = scene == self.meta.entity_hash;
        if !ours {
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
                tracing::info!("scene live");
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
                tracing::warn!("scene room disconnected; re-dialling with a fresh adapter");
                self.telemetry.engine_log(
                    Severity::Warn,
                    "scene room disconnected; reconnecting with a fresh adapter",
                );
                if s.added && s.redial.is_none() && s.redial_due.is_none() {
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
            Event::GrantRequest { scene } | Event::GrantRejected { scene } if self.ours(&scene) => {
                // one mint answers a rejection and the request that follows it
                if s.added && s.grant.is_none() {
                    if s.address.is_some() {
                        s.grant = Some(self.spawn_mint(
                            s,
                            Purpose::Grant,
                            vec![Kind::PulseGrant],
                            mint_tx,
                        ));
                    } else {
                        tracing::warn!(
                            "Pulse grant asked for, but the engine reported no session address"
                        );
                    }
                }
                Step::Continue
            }
            Event::Error { scene, error } => {
                if scene
                    .as_deref()
                    .is_none_or(|scene| scene == self.meta.entity_hash)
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
            // the incarnation's count first, then re-read from the volume on a stale-engine retry
            let first = std::sync::atomic::AtomicBool::new(true);
            let read = move || {
                if first.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    engine_start
                } else {
                    starts.current()
                }
            };
            let result = client
                .mint(purpose.label(), &want, address.as_deref(), &read)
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
                s.engine_start = minted.engine_start;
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
                let sent = s.commands.send(&Command::AddScene {
                    scene_id,
                    urn: self.meta.urn.clone(),
                    realm: self.meta.realm.clone(),
                    adapter: minted.room_adapter.unwrap_or_default(),
                    storage_delegation: minted.storage_delegation,
                    credits_assignment: credits.as_ref().map(|c| c.assignment.clone()),
                    credits_delegation: credits.map(|c| c.delegation),
                    pulse_grant: minted.pulse_grant,
                });
                s.added = sent;
                if sent {
                    tracing::info!(engine_start = s.engine_start, "add-scene sent");
                }
            }
            Purpose::Redial => {
                s.commands.send(&Command::AddScene {
                    scene_id,
                    urn: self.meta.urn.clone(),
                    realm: self.meta.realm.clone(),
                    adapter: minted.room_adapter.unwrap_or_default(),
                    storage_delegation: None,
                    credits_assignment: None,
                    credits_delegation: None,
                    pulse_grant: None,
                });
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
                    s.commands.send(&Command::PulseGrantResponse {
                        scene_id,
                        grant: Grant {
                            payload: grant.payload,
                            signature: grant.signature,
                        },
                    });
                }
            }
        }
        Step::Continue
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

async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due.into()).await,
        None => std::future::pending().await,
    }
}
