//! Room events in, scene pods out. Every replica takes every event (no queue group): a create of
//! an existing pod name is success and a delete is idempotent. Occupancy is never kept in
//! memory: a join clears the pod's `room-empty-since`, a leave reads the roster and stamps it,
//! and each reconciliation pass rebuilds everything from the pods, the content servers and
//! `GET /scene-participants`, since the event feed is at most once. While a room has players the
//! controller never gives up on its scene: a failed pod is replaced after each cooldown, and a
//! start refused for a retryable reason is tried again every pass until the roster reads empty.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use parking_lot::Mutex;

use crate::assignment::{Assignment, GENESIS_REALM, is_entity_hash};
use crate::comms::protocol::bus::room_events::{RoomEvent, RoomEventKind, RoomType};
use crate::comms::protocol::bus::wallet_token;
use crate::comms::rooms::{gatekeeper_scene_room, worlds_service_scene_room};
use crate::comms::world_identity::{SceneId, WorldName};
use crate::content::{Activity, ContentClient};
use crate::gatekeeper::Gatekeeper;
use crate::guards::{Guards, Refusal};
use crate::metrics;
use crate::pods::{self, Created, Health, PodTemplate, Pods};

const PENDING_MAX: usize = 10_000;

/// Knobs of the reconciliation pass.
#[derive(Debug, Clone)]
pub struct Tuning {
    /// Pods reconciled at once.
    pub concurrency: usize,
    /// The share of last pass's occupied pods that may read empty before the pass stamps none.
    pub breaker_share: f64,
    pub breaker_min_pods: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            concurrency: 8,
            breaker_share: 0.5,
            breaker_min_pods: 3,
        }
    }
}

fn as_f64(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// What one pod's reconciliation decided, applied after the breaker has seen the whole pass.
#[derive(Debug)]
enum Decision {
    Nothing,
    /// A status-based stop: the pod's own state, not the roster.
    Stop {
        reason: &'static str,
    },
    /// The pod failed: stop it, cool its scene down and retry the room, which the retry reads
    /// again (a LiveKit failure reads as an empty room).
    Failed {
        target: Target,
        /// The roster read players, or could not be read.
        occupied: bool,
    },
    /// The roster reads players: clear the stamp if there is one.
    Occupied {
        clear: bool,
        /// A container waits in `CrashLoopBackOff`: left to the kubelet, reported.
        crash_looping: bool,
    },
    /// The roster (or the scene's supersession) reads the room empty.
    Empty {
        /// Stop now (past the grace period), else stamp.
        stop: bool,
        stamped: bool,
        /// Read from the roster, so the breaker counts it.
        from_roster: bool,
        reason: &'static str,
    },
}

/// A scene room the controller may host: the canonical room of an entity in a realm.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub room: String,
    /// Where the scene lives: a world name (lowercase), or `main`.
    pub realm: String,
    pub entity_hash: String,
}

impl Target {
    pub fn pod_name(&self) -> String {
        crate::assignment::pod_name(&self.room, &self.entity_hash)
    }

    /// The canonical room of `hash` in `realm`, as the gatekeeper names it for the host.
    pub fn of(realm: &str, hash: &str) -> Option<Self> {
        if !is_entity_hash(hash) {
            return None;
        }
        let room = if realm == GENESIS_REALM {
            gatekeeper_scene_room(GENESIS_REALM, hash)
        } else {
            let world = WorldName::parse(realm).ok()?;
            if world.key() != realm {
                return None;
            }
            let scene = SceneId::parse(hash).ok()?;
            worlds_service_scene_room(&world, &scene)
        };
        Some(Self {
            room,
            realm: realm.to_owned(),
            entity_hash: hash.to_owned(),
        })
    }
}

/// The scene room a join or leave is for: a wallet in the canonical room of a scene of a world
/// or of Genesis City (`main`). Lobbies, other realms and non-wallet identities are not.
pub fn target_of(event: &RoomEvent) -> Option<(RoomEventKind, Target)> {
    let kind = event.kind();
    if !matches!(kind, RoomEventKind::Joined | RoomEventKind::Left) {
        return None;
    }
    wallet_token(&event.identity)?;
    let realm = match event.room_type() {
        RoomType::World => event.realm_name.to_lowercase(),
        RoomType::Scene if event.realm_name == GENESIS_REALM => GENESIS_REALM.to_owned(),
        _ => return None,
    };
    let target = Target::of(&realm, &event.scene_id)?;
    (target.room == event.room).then_some((kind, target))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Created,
    Exists,
    InFlight,
    Refused(Refusal),
    /// The pod of that name is still being deleted.
    Terminating,
    /// No entity, not the active one, the realm check failed, or the room emptied: nothing to
    /// retry.
    Skipped(&'static str),
    Error,
}

impl Start {
    fn label(&self) -> &'static str {
        match self {
            Start::Created => "created",
            Start::Exists => "exists",
            Start::InFlight => "in_flight",
            Start::Refused(r) => r.label(),
            Start::Terminating => "terminating",
            Start::Skipped(why) => why,
            Start::Error => "error",
        }
    }

    /// Worth another try while the room has players.
    fn retry(&self) -> bool {
        matches!(
            self,
            Start::Error
                | Start::Terminating
                | Start::Refused(Refusal::StartCap)
                | Start::Refused(Refusal::PodCap)
                | Start::Refused(Refusal::Cooldown)
        )
    }
}

pub struct Controller {
    pub pods: Pods,
    pub template: PodTemplate,
    pub content: ContentClient,
    pub gatekeeper: Gatekeeper,
    pub guards: Guards,
    pub grace: chrono::Duration,
    pub tuning: Tuning,
    starting: Mutex<HashSet<String>>,
    /// Rooms with players and no pod, retried every pass until started or read empty.
    pending: Mutex<HashSet<Target>>,
    /// Occupied pods in `CrashLoopBackOff` last pass, logged once when they enter it.
    crash_looping: Mutex<HashSet<String>>,
    /// Last pass: every live pod's target by name, and the pods whose room read occupied.
    previous: Mutex<(HashMap<String, Target>, HashSet<String>)>,
    /// Pods this replica deleted since the last pass.
    deleted: Mutex<HashSet<String>>,
}

impl Controller {
    pub fn new(
        pods: Pods,
        template: PodTemplate,
        content: ContentClient,
        gatekeeper: Gatekeeper,
        guards: Guards,
        grace: std::time::Duration,
    ) -> Self {
        Self {
            pods,
            template,
            content,
            gatekeeper,
            guards,
            grace: chrono::Duration::from_std(grace).unwrap_or(chrono::Duration::MAX),
            tuning: Tuning::default(),
            starting: Mutex::default(),
            pending: Mutex::default(),
            crash_looping: Mutex::default(),
            previous: Mutex::default(),
            deleted: Mutex::default(),
        }
    }

    pub fn with_tuning(mut self, tuning: Tuning) -> Self {
        self.tuning = tuning;
        self
    }

    pub async fn handle_event(&self, event: &RoomEvent) {
        let Some((kind, target)) = target_of(event) else {
            metrics::event("ignored");
            return;
        };
        metrics::event("handled");
        let pod = match self.pods.get(&target.pod_name()).await {
            Ok(pod) => pod,
            Err(error) => {
                tracing::warn!(%error, pod = target.pod_name(), "reading the scene pod");
                if kind == RoomEventKind::Joined {
                    self.remember(target);
                }
                return;
            }
        };
        match (kind, pod) {
            (RoomEventKind::Joined, Some(pod)) if pod.metadata.deletion_timestamp.is_none() => {
                if pods::empty_since(&pod).is_some()
                    && let Err(error) = self
                        .pods
                        .set_empty_since(
                            &target.pod_name(),
                            pod.metadata.resource_version.as_deref(),
                            None,
                        )
                        .await
                {
                    tracing::warn!(%error, "clearing room-empty-since");
                }
            }
            (RoomEventKind::Joined, _) => {
                let outcome = self.ensure(&target, false).await;
                if outcome.retry() {
                    self.remember(target);
                }
            }
            (RoomEventKind::Left, Some(pod)) if pods::empty_since(&pod).is_none() => {
                let Some(assignment) = pods::assignment_of(&pod) else {
                    return;
                };
                match self
                    .gatekeeper
                    .participants(&assignment.location(), assignment.base_parcel)
                    .await
                {
                    Ok(Some(wallets)) if !wallets.is_empty() => {}
                    Ok(_) => {
                        self.stamp(
                            &target.pod_name(),
                            pod.metadata.resource_version.as_deref(),
                            Utc::now(),
                        )
                        .await
                    }
                    Err(error) => tracing::warn!(%error, "reading the room roster"),
                }
            }
            _ => {}
        }
    }

    pub fn remember(&self, target: Target) {
        let mut pending = self.pending.lock();
        if pending.len() < PENDING_MAX {
            pending.insert(target);
        }
    }

    async fn stamp(&self, name: &str, resource_version: Option<&str>, now: DateTime<Utc>) {
        if let Err(error) = self
            .pods
            .set_empty_since(name, resource_version, Some(now))
            .await
        {
            tracing::warn!(%error, pod = name, "stamping room-empty-since");
        }
    }

    /// Starts `target`'s pod unless a guard refuses. With `only_if_occupied`, a room the roster
    /// reads empty is skipped.
    pub async fn ensure(&self, target: &Target, only_if_occupied: bool) -> Start {
        let name = target.pod_name();
        if !self.starting.lock().insert(name.clone()) {
            return Start::InFlight;
        }
        let outcome = self.try_start(target, only_if_occupied).await;
        self.starting.lock().remove(&name);
        metrics::start(outcome.label());
        match &outcome {
            Start::Created => {
                tracing::info!(
                    pod = name,
                    room = target.room,
                    scene = target.entity_hash,
                    "scene pod created"
                )
            }
            Start::Error => tracing::warn!(pod = name, "scene pod not started"),
            _ => {}
        }
        // Nothing left to recover: the room emptied or the scene is not hosted.
        if !outcome.retry() && !matches!(outcome, Start::Created | Start::Exists | Start::InFlight)
        {
            self.guards.settled(&target.entity_hash);
        }
        if matches!(outcome, Start::Created | Start::Exists) {
            // Watched from now, so a pod gone before the next pass is still noticed.
            self.previous.lock().0.insert(name.clone(), target.clone());
        }
        if matches!(outcome, Start::Created | Start::Exists) || !outcome.retry() {
            self.pending.lock().remove(target);
        }
        outcome
    }

    async fn try_start(&self, target: &Target, only_if_occupied: bool) -> Start {
        if let Err(refusal) = self.guards.realm(&target.realm) {
            return Start::Refused(refusal);
        }
        // A scene whose realm cannot be written into a claim could never mint.
        if !crate::shared::authoritative_delegation::is_claim_world(&target.realm) {
            return Start::Skipped("unclaimable");
        }
        if self.guards.known_not_multiplayer(&target.entity_hash) {
            return Start::Refused(Refusal::NotMultiplayer);
        }
        if self.guards.known_too_large(&target.entity_hash) {
            return Start::Refused(Refusal::TooManyParcels);
        }
        if self.guards.known_grant_too_large(&target.entity_hash) {
            return Start::Refused(Refusal::GrantTooLarge);
        }
        if self
            .guards
            .cooling_down(&target.entity_hash, Instant::now())
        {
            return Start::Refused(Refusal::Cooldown);
        }
        let entity = match self
            .content
            .entity(&target.realm, &target.entity_hash)
            .await
        {
            Ok(Some(entity)) => entity,
            Ok(None) => return Start::Skipped("no_entity"),
            Err(error) => {
                tracing::warn!(%error, scene = target.entity_hash, "reading the scene entity");
                return Start::Error;
            }
        };
        if !entity.multiplayer {
            self.guards.remember_not_multiplayer(&target.entity_hash);
            return Start::Refused(Refusal::NotMultiplayer);
        }
        // Pulse refuses a listener grant over its parcel budget.
        if let Err(first) = self
            .guards
            .parcels(&target.entity_hash, entity.parcels.len())
        {
            if first {
                tracing::warn!(
                    scene = target.entity_hash,
                    parcels = entity.parcels.len(),
                    "not hosting a scene over the parcel cap"
                );
            }
            return Start::Refused(Refusal::TooManyParcels);
        }
        // The event's realm is bound to the entity's own world, never trusted alone.
        if target.realm != GENESIS_REALM && entity.world_name.as_deref() != Some(&target.realm) {
            tracing::warn!(
                scene = target.entity_hash,
                realm = target.realm,
                "the event's realm is not the entity's world"
            );
            return Start::Skipped("realm_mismatch");
        }
        match self
            .content
            .activity(&target.realm, &target.entity_hash, entity.base_parcel)
            .await
        {
            Ok(Activity::Active) => {}
            Ok(Activity::Superseded { .. }) => return Start::Skipped("not_active"),
            Err(error) => {
                tracing::warn!(%error, "checking the scene is active");
                return Start::Error;
            }
        }
        if only_if_occupied {
            match self
                .gatekeeper
                .participants(&target.realm, entity.base_parcel)
                .await
            {
                Ok(Some(wallets)) if !wallets.is_empty() => {}
                Ok(_) => return Start::Skipped("empty"),
                Err(_) => return Start::Error,
            }
        }
        let realm = match self.content.realm_name(&target.realm).await {
            Ok(realm) => realm,
            Err(error) => {
                tracing::warn!(%error, realm = target.realm, "reading the realm's name");
                return Start::Error;
            }
        };
        // Pulse refuses a grant over its payload limit; the realm name is part of it.
        if !crate::grant::fits(&realm, &target.entity_hash, &entity.parcels) {
            if self.guards.grant_too_large(&target.entity_hash) {
                tracing::warn!(
                    scene = target.entity_hash,
                    parcels = entity.parcels.len(),
                    "not hosting a scene whose listener grant is over Pulse's limit"
                );
            }
            return Start::Refused(Refusal::GrantTooLarge);
        }
        let running = self.previous.lock().0.len();
        if let Err(refusal) = self.guards.pods(running) {
            return Start::Refused(refusal);
        }
        let retry = self.guards.recovering(&target.entity_hash);
        if let Err(refusal) = self.guards.take_start(Instant::now(), retry) {
            return Start::Refused(refusal);
        }
        if retry {
            tracing::info!(
                scene = target.entity_hash,
                room = target.room,
                "replacing a failed scene pod while its room has players"
            );
        }
        let assignment = Assignment {
            room: target.room.clone(),
            realm,
            entity_hash: target.entity_hash.clone(),
            base_parcel: entity.base_parcel,
            parcels: entity.parcels,
            content_url: self.content.base_for(&target.realm).to_owned(),
            execution_id: uuid::Uuid::new_v4().to_string(),
        };
        match self.pods.create(&self.template.pod(&assignment)).await {
            Ok(Created::Created) => Start::Created,
            Ok(Created::Exists) => {
                self.guards.return_start();
                Start::Exists
            }
            Ok(Created::Terminating) => {
                self.guards.return_start();
                Start::Terminating
            }
            Err(error) => {
                self.guards.return_start();
                tracing::warn!(%error, "creating the scene pod");
                Start::Error
            }
        }
    }

    /// One pass over every managed pod, then the rooms joined without one. Decisions are made
    /// for every pod first, so the breaker can refuse a pass that would empty too many rooms
    /// at once: the roster reads a LiveKit failure as an empty room.
    pub async fn reconcile(&self) -> kube::Result<()> {
        use futures::StreamExt;
        let pods = self.pods.list().await?;
        metrics::pods(pods.len());
        let now = Utc::now();
        let mut live: HashMap<String, Target> = pods
            .iter()
            .filter(|p| p.metadata.deletion_timestamp.is_none())
            .filter_map(|p| {
                let a = pods::assignment_of(p)?;
                let realm = a.location();
                Some((
                    a.pod_name(),
                    Target {
                        room: a.room,
                        realm,
                        entity_hash: a.entity_hash,
                    },
                ))
            })
            .collect();
        let decisions: Vec<(&k8s_openapi::api::core::v1::Pod, Decision)> =
            futures::stream::iter(pods.iter())
                .map(|pod| async move { (pod, self.decide(pod, now).await) })
                .buffer_unordered(self.tuning.concurrency.max(1))
                .collect()
                .await;

        let previously_occupied = self.previous.lock().1.clone();
        let emptied = decisions
            .iter()
            .filter(|(pod, d)| {
                matches!(
                    d,
                    Decision::Empty {
                        from_roster: true,
                        ..
                    }
                ) && pod
                    .metadata
                    .name
                    .as_ref()
                    .is_some_and(|n| previously_occupied.contains(n))
            })
            .count();
        let tripped = emptied >= self.tuning.breaker_min_pods
            && as_f64(emptied) > self.tuning.breaker_share * as_f64(previously_occupied.len());
        if tripped {
            metrics::breaker();
            tracing::warn!(
                emptied,
                occupied = previously_occupied.len(),
                "too many rooms read empty at once; stamping and stopping none this pass"
            );
        }

        let mut occupied = HashSet::new();
        let mut looping = HashSet::new();
        for (pod, decision) in decisions {
            let Some(name) = pod.metadata.name.as_deref() else {
                continue;
            };
            let uid = pod.metadata.uid.as_deref();
            let rv = pod.metadata.resource_version.as_deref();
            match decision {
                Decision::Nothing => {}
                Decision::Stop { reason } => {
                    self.stop(name, uid, None, reason).await;
                    live.remove(name);
                }
                Decision::Failed { target, occupied } => {
                    let failures =
                        self.guards
                            .cool_down(&target.entity_hash, Instant::now(), occupied);
                    if occupied {
                        metrics::occupied_failure();
                        tracing::warn!(
                            pod = name,
                            scene = target.entity_hash,
                            room = target.room,
                            failures,
                            "a scene pod failed while its room has players; replacing it after the cooldown"
                        );
                    }
                    self.remember(target);
                    self.stop(name, uid, None, "failed").await;
                    live.remove(name);
                }
                Decision::Occupied {
                    clear,
                    crash_looping,
                } => {
                    occupied.insert(name.to_owned());
                    if crash_looping {
                        looping.insert(name.to_owned());
                    }
                    if clear && let Err(error) = self.pods.set_empty_since(name, rv, None).await {
                        tracing::warn!(%error, pod = name, "clearing room-empty-since");
                    }
                }
                Decision::Empty {
                    from_roster: true, ..
                } if tripped => {
                    // Keep the previous reading until the roster agrees with itself again.
                    if previously_occupied.contains(name) {
                        occupied.insert(name.to_owned());
                    }
                }
                Decision::Empty {
                    stop,
                    stamped,
                    reason,
                    ..
                } => {
                    if stop {
                        self.stop(name, uid, rv, reason).await;
                        live.remove(name);
                        if let Some(a) = pods::assignment_of(pod) {
                            self.guards.settled(&a.entity_hash);
                        }
                    } else if !stamped {
                        self.stamp(name, rv, now).await;
                    }
                }
            }
        }

        // A pod that was live last pass and is gone without this replica deleting it (evicted,
        // drained, or the other replica's stop) may leave players behind: its room is retried.
        // One that read occupied was not an empty-room stop: it counts as a failure here too, so
        // the other replica's failure stop is not undone before the cooldown.
        let vanished: Vec<(Target, bool)> = {
            let mut previous = self.previous.lock();
            let deleted = std::mem::take(&mut *self.deleted.lock());
            let vanished = previous
                .0
                .iter()
                .filter(|(name, _)| !live.contains_key(*name) && !deleted.contains(*name))
                .map(|(name, t)| (t.clone(), previous.1.contains(name)))
                .collect();
            *previous = (live.clone(), occupied);
            vanished
        };
        for (target, was_occupied) in vanished {
            if was_occupied {
                self.guards
                    .cool_down(&target.entity_hash, Instant::now(), true);
            }
            self.remember(target);
        }

        let due: Vec<Target> = {
            let mut pending = self.pending.lock();
            pending.retain(|t| !live.contains_key(&t.pod_name()));
            pending.iter().cloned().collect()
        };
        for target in due {
            self.ensure(&target, true).await;
        }

        let awaiting = self
            .pending
            .lock()
            .iter()
            .filter(|t| self.guards.failed_occupied(&t.entity_hash))
            .count();
        metrics::failing(looping.len() + awaiting);
        let mut previous_looping = self.crash_looping.lock();
        for name in looping.difference(&previous_looping) {
            if let Some(target) = live.get(name) {
                tracing::warn!(
                    pod = name,
                    scene = target.entity_hash,
                    room = target.room,
                    "a scene pod is crash looping while its room has players"
                );
            }
        }
        *previous_looping = looping;
        Ok(())
    }

    async fn decide(&self, pod: &k8s_openapi::api::core::v1::Pod, now: DateTime<Utc>) -> Decision {
        let Some(name) = pod.metadata.name.as_deref() else {
            return Decision::Nothing;
        };
        let Some(assignment) = pods::assignment_of(pod) else {
            if pod.metadata.deletion_timestamp.is_some() {
                return Decision::Nothing;
            }
            tracing::warn!(pod = name, "a managed pod without a readable assignment");
            return Decision::Stop {
                reason: "malformed",
            };
        };
        let target = Target {
            room: assignment.room.clone(),
            realm: assignment.location(),
            entity_hash: assignment.entity_hash.clone(),
        };
        match pods::health(pod) {
            Health::Terminating => return Decision::Nothing,
            Health::Completed => {
                return Decision::Stop {
                    reason: "completed",
                };
            }
            Health::Failed => {
                let roster = self
                    .gatekeeper
                    .participants(&assignment.location(), assignment.base_parcel)
                    .await;
                let empty = matches!(roster, Ok(None))
                    || matches!(roster, Ok(Some(ref wallets)) if wallets.is_empty());
                return Decision::Failed {
                    target,
                    occupied: !empty,
                };
            }
            Health::Running => {}
        }
        let since = pods::empty_since(pod);
        let expired = since.is_some_and(|t| t + self.grace <= now);
        match self
            .content
            .activity(
                &assignment.location(),
                &assignment.entity_hash,
                assignment.base_parcel,
            )
            .await
        {
            Err(error) => {
                tracing::warn!(%error, pod = name, "checking the scene is active");
                Decision::Nothing
            }
            Ok(Activity::Superseded { current }) => {
                // Drain: no new client joins a superseded scene's room. Start its replacement
                // when players are already in the new one.
                if let Some(next) = current.and_then(|h| Target::of(&assignment.location(), &h)) {
                    self.ensure(&next, true).await;
                }
                Decision::Empty {
                    stop: expired,
                    stamped: since.is_some(),
                    from_roster: false,
                    reason: "superseded",
                }
            }
            Ok(Activity::Active) => match self
                .gatekeeper
                .participants(&assignment.location(), assignment.base_parcel)
                .await
            {
                Ok(Some(wallets)) if !wallets.is_empty() => Decision::Occupied {
                    clear: since.is_some(),
                    crash_looping: pods::crash_looping(pod),
                },
                Ok(_) => Decision::Empty {
                    stop: expired,
                    stamped: since.is_some(),
                    from_roster: true,
                    reason: "empty",
                },
                // Never stop on a roster that could not be read.
                Err(error) => {
                    tracing::warn!(%error, pod = name, "reading the room roster");
                    Decision::Nothing
                }
            },
        }
    }

    async fn stop(
        &self,
        name: &str,
        uid: Option<&str>,
        resource_version: Option<&str>,
        reason: &'static str,
    ) {
        match self.pods.delete(name, uid, resource_version).await {
            Ok(()) => {
                self.deleted.lock().insert(name.to_owned());
                metrics::stop(reason);
                tracing::info!(pod = name, reason, "scene pod stopped");
            }
            Err(error) => tracing::warn!(%error, pod = name, "deleting the scene pod"),
        }
    }

    /// Takes `comms.room_events.v1` until the subscription ends. Each event is handled on its
    /// own task, at most `concurrency` at once; past that it is counted as dropped, and a
    /// dropped join is queued for the next pass.
    pub async fn consume(
        self: Arc<Self>,
        mut subscription: async_nats::Subscriber,
        concurrency: usize,
    ) {
        use futures::StreamExt;
        let slots = Arc::new(tokio::sync::Semaphore::new(concurrency));
        while let Some(message) = subscription.next().await {
            let Ok(event) = RoomEvent::decode(&message.payload) else {
                metrics::event("malformed");
                continue;
            };
            let Ok(permit) = slots.clone().try_acquire_owned() else {
                metrics::event("dropped");
                // A dropped join is retried by the next pass while its room has players.
                if let Some((RoomEventKind::Joined, target)) = target_of(&event) {
                    self.remember(target);
                }
                continue;
            };
            let this = self.clone();
            tokio::spawn(async move {
                this.handle_event(&event).await;
                drop(permit);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: RoomEventKind, room_type: RoomType, room: &str, realm: &str) -> RoomEvent {
        RoomEvent {
            kind: kind as i32,
            room: room.into(),
            room_type: room_type as i32,
            realm_name: realm.into(),
            scene_id: "bafkreiscene".into(),
            identity: format!("0x{}", "ab".repeat(20)),
            participant_sid: "PA_x".into(),
            event_time_ms: 1,
            event_id: "EV_x".into(),
        }
    }

    #[test]
    fn only_canonical_scene_rooms_of_wallets_are_targets() {
        let world = WorldName::parse("boedo.dcl.eth").unwrap();
        let room = worlds_service_scene_room(&world, &SceneId::parse("bafkreiscene").unwrap());
        let (kind, target) = target_of(&event(
            RoomEventKind::Joined,
            RoomType::World,
            &room,
            "boedo.dcl.eth",
        ))
        .unwrap();
        assert_eq!(kind, RoomEventKind::Joined);
        assert_eq!(target.realm, "boedo.dcl.eth");
        assert_eq!(target.room, room);

        let genesis = event(
            RoomEventKind::Left,
            RoomType::Scene,
            "scene:main:bafkreiscene",
            "main",
        );
        assert_eq!(target_of(&genesis).unwrap().1.realm, "main");

        // Another realm's Genesis room, a lobby, a room that is not the scene's, the host
        // itself and an event without a scene are not targets.
        let mut other = genesis.clone();
        other.realm_name = "preview".into();
        other.room = "scene:preview:bafkreiscene".into();
        assert_eq!(target_of(&other), None);
        let lobby = event(
            RoomEventKind::Joined,
            RoomType::World,
            "world-boedo.dcl.eth",
            "boedo.dcl.eth",
        );
        assert_eq!(target_of(&lobby), None);
        let mut host = genesis.clone();
        host.identity = "authoritative-server".into();
        assert_eq!(target_of(&host), None);
        let mut sceneless = genesis.clone();
        sceneless.scene_id.clear();
        assert_eq!(target_of(&sceneless), None);
        let mut unspecified = genesis;
        unspecified.kind = RoomEventKind::Unspecified as i32;
        assert_eq!(target_of(&unspecified), None);
    }
}
