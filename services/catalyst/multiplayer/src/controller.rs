//! Room events in, scene pods out. Every replica takes every event (no queue group): a create of
//! an existing pod name is success and a delete is idempotent. Occupancy is never kept in
//! memory: a join clears the pod's `room-empty-since`, a leave reads the roster and stamps it,
//! and each reconciliation pass rebuilds everything from the pods, the content servers and the
//! gatekeeper's strict rosters and occupied-room list, since the event feed is at most once. A
//! roster LiveKit could not answer is an error, never an empty room. Nor is a Genesis room the
//! gatekeeper names with another realm name than this controller read: those pods are kept, no
//! room is started under either name, and `realm_mismatch` counts it. A kept pod is refused
//! credentials (`not-assigned`), so it serves only until its next renewal or engine restart.
//!
//! While a room has players the controller never gives up on its scene. A failed pod is kept,
//! stamped `failed-at`, for the failure cooldown: its deterministic name holds both replicas
//! (and any join) off, and it survives a controller restart. Then it is deleted and its room
//! started again if the roster reads players. Each pass also starts every occupied room the
//! gatekeeper lists without a pod; the in-memory pending set is only a fast path.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use parking_lot::Mutex;

use crate::assignment::{Assignment, GENESIS_REALM, GenesisRoomRealm, is_entity_hash};
use crate::comms::protocol::bus::room_events::{RoomEvent, RoomEventKind, RoomType};
use crate::comms::protocol::bus::wallet_token;
use crate::comms::rooms::{gatekeeper_scene_room, worlds_service_scene_room};
use crate::comms::world_identity::{SceneId, WorldName};
use crate::content::{Activity, ContentClient};
use crate::gatekeeper::{Gatekeeper, GatekeeperError};
use crate::guards::{Guards, Refusal};
use crate::metrics;
use crate::pods::{self, Created, Health, PodTemplate, Pods};

const PENDING_MAX: usize = 10_000;

/// Knobs of the reconciliation pass.
#[derive(Debug, Clone)]
pub struct Tuning {
    /// Pods reconciled, and rooms started, at once.
    pub concurrency: usize,
    /// How long a pod may stay `Pending` or wait on its image before it counts as failed.
    pub stuck_after: chrono::Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            concurrency: 8,
            stuck_after: chrono::Duration::seconds(300),
        }
    }
}

/// What one pod's reconciliation decided.
#[derive(Debug)]
enum Decision {
    Nothing,
    /// A status-based stop: the pod's own state, not the roster.
    Stop {
        reason: &'static str,
    },
    /// The pod failed: stamp `failed-at` and keep it for the cooldown.
    Failed {
        target: Target,
        reason: &'static str,
        /// The roster read players, or could not be read.
        occupied: bool,
    },
    /// Stamped and still cooling down.
    Cooling {
        target: Target,
        occupied: bool,
    },
    /// The cooldown ended: delete it and start the room again if it has players.
    Replace {
        target: Target,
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

    /// The canonical room of `hash` in `realm` (a world name or `main`), as the gatekeeper names
    /// it for the host: a Genesis City room carries the node's realm, `genesis`.
    pub fn of(realm: &str, hash: &str, genesis: &GenesisRoomRealm) -> Option<Self> {
        if !is_entity_hash(hash) {
            return None;
        }
        let room = if realm == GENESIS_REALM {
            gatekeeper_scene_room(genesis.as_str(), hash)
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
/// or of Genesis City (named with `genesis`, the node's realm). Lobbies, other realms (`main`
/// on a node named otherwise included) and non-wallet identities are not.
pub fn target_of(event: &RoomEvent, genesis: &GenesisRoomRealm) -> Option<(RoomEventKind, Target)> {
    let kind = event.kind();
    if !matches!(kind, RoomEventKind::Joined | RoomEventKind::Left) {
        return None;
    }
    wallet_token(&event.identity)?;
    let realm = match event.room_type() {
        RoomType::World => event.realm_name.to_lowercase(),
        RoomType::Scene if event.realm_name == genesis.as_str() => GENESIS_REALM.to_owned(),
        _ => return None,
    };
    let target = Target::of(&realm, &event.scene_id, genesis)?;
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
    pub genesis: GenesisRoomRealm,
    starting: Mutex<HashSet<String>>,
    /// Rooms with players and no pod, retried every pass until started or read empty.
    pending: Mutex<HashSet<Target>>,
    /// Occupied pods in `CrashLoopBackOff` last pass, logged once when they enter it.
    crash_looping: Mutex<HashSet<String>>,
    /// Last pass: every live pod's target by name, and the pods started since.
    previous: Mutex<HashMap<String, Target>>,
    /// Pods started since the current pass listed the namespace, kept into `previous`.
    fresh: Mutex<HashMap<String, Target>>,
    /// Pods this replica deleted since the last pass.
    deleted: Mutex<HashSet<String>>,
}

/// An empty roster, a refused one (not a scene room), or players.
fn read_empty(roster: &Result<Vec<String>, GatekeeperError>) -> Option<bool> {
    match roster {
        Ok(wallets) => Some(wallets.is_empty()),
        Err(GatekeeperError::Refused(_)) => Some(true),
        Err(GatekeeperError::Unavailable(_)) => None,
    }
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
            genesis: GenesisRoomRealm::default(),
            starting: Mutex::default(),
            pending: Mutex::default(),
            crash_looping: Mutex::default(),
            previous: Mutex::default(),
            fresh: Mutex::default(),
            deleted: Mutex::default(),
        }
    }

    pub fn with_tuning(mut self, tuning: Tuning) -> Self {
        self.tuning = tuning;
        self
    }

    /// The node's realm, which names Genesis City's rooms; `main` unless set.
    pub fn with_genesis_room_realm(mut self, genesis: GenesisRoomRealm) -> Self {
        self.genesis = genesis;
        self
    }

    async fn roster(&self, target: &Target) -> Result<Vec<String>, GatekeeperError> {
        self.gatekeeper
            .roster(&target.realm, &target.entity_hash, &target.room)
            .await
    }

    pub async fn handle_event(&self, event: &RoomEvent) {
        let Some((kind, target)) = target_of(event, &self.genesis) else {
            metrics::event("ignored");
            return;
        };
        // No cluster read for a scene this controller would not host.
        if self.cheap_refusal(&target).is_some() {
            metrics::event("refused");
            return;
        }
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
                // On this version of the pod: a stop that won (or any other change) fails the
                // clear, and the room is queued for the next pass, which reads the roster.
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
                    self.remember(target);
                }
            }
            (RoomEventKind::Joined, _) => {
                let outcome = self.ensure(&target, false).await;
                if outcome.retry() {
                    self.remember(target);
                }
            }
            (RoomEventKind::Left, Some(pod)) if pods::empty_since(&pod).is_none() => {
                match self.roster(&target).await {
                    Ok(wallets) if !wallets.is_empty() => {}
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
        } else if !pending.contains(&target) {
            metrics::event("pending_full");
            tracing::warn!(
                room = target.room,
                "the pending set is full; the occupied list retries it"
            );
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

    /// Starts `target`'s pod unless a guard refuses. With `only_if_occupied`, a room the strict
    /// roster reads empty is skipped.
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
            self.previous.lock().insert(name.clone(), target.clone());
            self.fresh.lock().insert(name.clone(), target.clone());
        }
        if matches!(outcome, Start::Created | Start::Exists) || !outcome.retry() {
            self.pending.lock().remove(target);
        }
        outcome
    }

    /// The refusals that need no network call, in order of cost.
    fn cheap_refusal(&self, target: &Target) -> Option<Start> {
        if let Err(refusal) = self.guards.realm(&target.realm) {
            return Some(Start::Refused(refusal));
        }
        // A scene whose realm cannot be written into a claim could never mint.
        if !crate::shared::authoritative_delegation::is_claim_world(&target.realm) {
            return Some(Start::Skipped("unclaimable"));
        }
        if self.guards.known_not_multiplayer(&target.entity_hash) {
            return Some(Start::Refused(Refusal::NotMultiplayer));
        }
        if self.guards.known_too_large(&target.entity_hash) {
            return Some(Start::Refused(Refusal::TooManyParcels));
        }
        if self.guards.known_grant_too_large(&target.entity_hash) {
            return Some(Start::Refused(Refusal::GrantTooLarge));
        }
        None
    }

    async fn try_start(&self, target: &Target, only_if_occupied: bool) -> Start {
        if let Some(refused) = self.cheap_refusal(target) {
            return refused;
        }
        let retry = self.guards.recovering(&target.entity_hash);
        if !self.guards.can_start(Instant::now(), retry) {
            return Start::Refused(Refusal::StartCap);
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
        // The largest scene this controller hosts (`MULTIPLAYER_MAX_SCENE_PARCELS`).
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
        // After the entity, whose verdicts are cached: a LiveKit read only for a hostable scene.
        if only_if_occupied {
            match read_empty(&self.roster(target).await) {
                Some(false) => {}
                Some(true) => return Start::Skipped("empty"),
                None => return Start::Error,
            }
        }
        match self
            .content
            .activity(&target.realm, &target.entity_hash, entity.base_parcel)
            .await
        {
            Ok(Activity::Active { .. }) => {}
            Ok(Activity::Superseded { .. } | Activity::Vacant | Activity::Misplaced) => {
                return Start::Skipped("not_active");
            }
            Err(error) => {
                tracing::warn!(%error, "checking the scene is active");
                return Start::Error;
            }
        }
        // Genesis City's realm name is the node's, read once at startup.
        let realm = if target.realm == GENESIS_REALM {
            self.genesis.as_str().to_owned()
        } else {
            match self.content.realm_name(&target.realm).await {
                Ok(realm) => realm,
                Err(error) => {
                    tracing::warn!(%error, realm = target.realm, "reading the realm's name");
                    return Start::Error;
                }
            }
        };
        // Pulse refuses a grant over its payload limit; the realm name is part of it.
        if !crate::grant::fits(&realm, &target.entity_hash, &entity.parcels) {
            if self.guards.grant_too_large(&target.entity_hash) {
                tracing::warn!(
                    scene = target.entity_hash,
                    parcels = entity.parcels.len(),
                    "not hosting a scene whose listener grant Pulse would refuse (over its size limit or off its map)"
                );
            }
            return Start::Refused(Refusal::GrantTooLarge);
        }
        // Every replica's pods count; two replicas starting at once may each pass at the cap.
        match self.pods.list().await {
            Ok(pods) => {
                let running = pods
                    .iter()
                    .filter(|p| p.metadata.deletion_timestamp.is_none())
                    .count();
                if let Err(refusal) = self.guards.pods(running) {
                    return Start::Refused(refusal);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "counting the scene pods");
                return Start::Error;
            }
        }
        if let Err(refusal) = self.guards.take_start(Instant::now(), retry) {
            return Start::Refused(refusal);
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
            Ok(Created::Created) => {
                if retry {
                    self.guards.replaced(&target.entity_hash);
                    tracing::info!(
                        scene = target.entity_hash,
                        room = target.room,
                        "replaced a failed scene pod while its room has players"
                    );
                }
                Start::Created
            }
            Ok(Created::Exists) => {
                self.guards.return_start(retry);
                Start::Exists
            }
            Ok(Created::Terminating) => {
                self.guards.return_start(retry);
                Start::Terminating
            }
            Err(error) => {
                self.guards.return_start(retry);
                tracing::warn!(%error, "creating the scene pod");
                Start::Error
            }
        }
    }

    /// One pass over every managed pod, then the occupied rooms without one.
    pub async fn reconcile(&self) -> kube::Result<()> {
        use futures::StreamExt;
        self.fresh.lock().clear();
        let pods = self.pods.list().await?;
        let occupied = self.gatekeeper.occupied_rooms().await;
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

        let mut looping = HashSet::new();
        let mut failing = 0;
        for (pod, decision) in decisions {
            let Some(name) = pod.metadata.name.as_deref() else {
                continue;
            };
            let uid = pod.metadata.uid.as_deref();
            let rv = pod.metadata.resource_version.as_deref();
            match decision {
                Decision::Nothing => {}
                Decision::Stop { reason } => {
                    if self.stop(name, uid, None, reason).await {
                        live.remove(name);
                    }
                }
                Decision::Failed {
                    target,
                    reason,
                    occupied,
                } => {
                    if let Err(error) = self.pods.set_failed_at(name, rv, now).await {
                        tracing::warn!(%error, pod = name, "stamping failed-at");
                        continue;
                    }
                    let failures =
                        self.guards
                            .failed(&target.entity_hash, Instant::now(), occupied);
                    if occupied {
                        failing += 1;
                        metrics::occupied_failure();
                        tracing::warn!(
                            pod = name,
                            scene = target.entity_hash,
                            room = target.room,
                            reason,
                            failures,
                            "a scene pod failed while its room has players; replacing it after the cooldown"
                        );
                    }
                    if self.guards.cooldown().is_zero() && self.replace(name, uid, target).await {
                        live.remove(name);
                    }
                }
                Decision::Cooling { target, occupied } => {
                    if occupied {
                        failing += 1;
                        self.note_failure(&target, true);
                    }
                }
                Decision::Replace { target } => {
                    self.note_failure(&target, true);
                    if self.replace(name, uid, target).await {
                        live.remove(name);
                    }
                }
                Decision::Occupied {
                    clear,
                    crash_looping,
                } => {
                    if crash_looping {
                        looping.insert(name.to_owned());
                    }
                    // A live, unstamped pod: whichever replica replaced it, the scene no longer
                    // holds back the last start.
                    if let Some(a) = pods::assignment_of(pod) {
                        self.guards.replaced(&a.entity_hash);
                    }
                    if clear && let Err(error) = self.pods.set_empty_since(name, rv, None).await {
                        tracing::warn!(%error, pod = name, "clearing room-empty-since");
                    }
                }
                Decision::Empty {
                    stop,
                    stamped,
                    reason,
                } => {
                    if stop && self.stop(name, uid, rv, reason).await {
                        live.remove(name);
                        if let Some(a) = pods::assignment_of(pod) {
                            self.guards.settled(&a.entity_hash);
                        }
                    } else if !stop && !stamped {
                        self.stamp(name, rv, now).await;
                    }
                }
            }
        }

        // A pod that was live last pass and is gone without this replica deleting it (evicted,
        // drained, or the other replica's stop) may leave players behind: its room is retried.
        let vanished: Vec<Target> = {
            let mut previous = self.previous.lock();
            let deleted = std::mem::take(&mut *self.deleted.lock());
            let vanished = previous
                .iter()
                .filter(|(name, _)| !live.contains_key(*name) && !deleted.contains(*name))
                .map(|(_, t)| t.clone())
                .collect();
            *previous = live.clone();
            previous.extend(std::mem::take(&mut *self.fresh.lock()));
            vanished
        };
        for target in vanished {
            self.remember(target);
        }

        // The occupied list is the source of truth for rooms without a pod; pending is the fast
        // path while it cannot be read.
        let mut due: HashSet<Target> = {
            let mut pending = self.pending.lock();
            pending.retain(|t| !live.contains_key(&t.pod_name()));
            pending.clone()
        };
        match occupied {
            Ok(rooms) => due.extend(
                rooms
                    .into_iter()
                    .filter_map(|r| {
                        let target = Target::of(&r.realm, &r.scene_id, &self.genesis)?;
                        if target.room != r.room {
                            metrics::read_failure("realm_mismatch");
                            tracing::warn!(
                                room = r.room,
                                expected = target.room,
                                "the gatekeeper names this scene's room otherwise: do the node's realm names agree?"
                            );
                            return None;
                        }
                        Some(target)
                    })
                    .filter(|t| !live.contains_key(&t.pod_name()))
                    .filter(|t| self.cheap_refusal(t).is_none()),
            ),
            Err(error) => tracing::warn!(%error, "reading the occupied scene rooms"),
        }
        let started: Vec<(Target, Start)> = futures::stream::iter(due)
            .map(|target| async move {
                let outcome = self.ensure(&target, true).await;
                (target, outcome)
            })
            .buffer_unordered(self.tuning.concurrency.max(1))
            .collect()
            .await;
        for (target, outcome) in started {
            if outcome.retry() {
                self.remember(target);
            }
        }

        metrics::failing(looping.len() + failing);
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

    /// Deletes a failed pod whose cooldown ended and queues its room, which the start reads.
    /// `false` when the pod was not deleted (another replica replaced it first, or the call
    /// failed and the next pass tries again).
    async fn replace(&self, name: &str, uid: Option<&str>, target: Target) -> bool {
        let deleted = self.stop(name, uid, None, "failed").await;
        if deleted {
            self.remember(target);
        }
        deleted
    }

    /// Counts a failure stamped on the pod that this replica did not see happen (the other
    /// replica stamped it, or this one restarted), so the room's restart is a retry.
    fn note_failure(&self, target: &Target, occupied: bool) {
        if !self.guards.recovering(&target.entity_hash) {
            self.guards
                .failed(&target.entity_hash, Instant::now(), occupied);
        }
    }

    /// Whether `target`'s room has players: wallets on its strict roster, never LiveKit's count
    /// (the host and a stream ingress are in it); `None` when the roster cannot be read.
    async fn occupancy(&self, target: &Target) -> Option<bool> {
        read_empty(&self.roster(target).await).map(|empty| !empty)
    }

    async fn decide(&self, pod: &k8s_openapi::api::core::v1::Pod, now: DateTime<Utc>) -> Decision {
        let Some(name) = pod.metadata.name.as_deref() else {
            return Decision::Nothing;
        };
        // Another version's pod: its own controller reconciles it.
        if !pod
            .metadata
            .labels
            .as_ref()
            .is_some_and(crate::assignment::is_known_schema)
        {
            return Decision::Nothing;
        }
        let Some(assignment) = pods::assignment_of(pod) else {
            if pod.metadata.deletion_timestamp.is_some() {
                return Decision::Nothing;
            }
            tracing::warn!(pod = name, "a managed pod without a readable assignment");
            return Decision::Stop {
                reason: "malformed",
            };
        };
        if pod.metadata.deletion_timestamp.is_some() {
            return Decision::Nothing;
        }
        let target = Target {
            room: assignment.room.clone(),
            realm: assignment.location(),
            entity_hash: assignment.entity_hash.clone(),
        };
        // A realm dropped from the allow list or added to the deny list stops its pods.
        if let Err(refusal) = self.guards.realm(&target.realm) {
            return Decision::Stop {
                reason: refusal.label(),
            };
        }
        // A room this controller would name otherwise: the gatekeeper says which name is stale.
        let canonical =
            Target::of(&target.realm, &target.entity_hash, &self.genesis).map(|t| t.room);
        if canonical.as_deref() != Some(target.room.as_str()) {
            return self
                .decide_renamed(pod, name, &target, canonical, now)
                .await;
        }
        // Once stamped, the stamp decides: the kubelet restarts the supervisor and a later exit
        // hides the 78.
        if let Some(at) = pods::failed_at(pod) {
            let cooldown =
                chrono::Duration::from_std(self.guards.cooldown()).unwrap_or(chrono::Duration::MAX);
            if at + cooldown <= now {
                return Decision::Replace { target };
            }
            let occupied = self.occupancy(&target).await != Some(false);
            return Decision::Cooling { target, occupied };
        }
        let failed = match pods::health(pod) {
            Health::Terminating => return Decision::Nothing,
            Health::Completed => {
                return Decision::Stop {
                    reason: "completed",
                };
            }
            Health::Failed => Some("failed"),
            Health::Running => pods::stuck(pod, now, self.tuning.stuck_after).then_some("stuck"),
        };
        if let Some(reason) = failed {
            let occupied = self.occupancy(&target).await != Some(false);
            return Decision::Failed {
                target,
                reason,
                occupied,
            };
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
            // Its base is not one the server holds the scene at: its key names another scene.
            Ok(Activity::Misplaced) => Decision::Stop {
                reason: "misplaced",
            },
            Ok(Activity::Superseded { current }) => {
                // Drain: no new client joins a superseded scene's room. Start its replacement
                // when players are already in the new one.
                if let Some(next) = Target::of(&assignment.location(), &current, &self.genesis) {
                    self.ensure(&next, true).await;
                }
                Decision::Empty {
                    stop: expired,
                    stamped: since.is_some(),
                    reason: "superseded",
                }
            }
            // Nothing active at the base is no proof of a supersession (an undeployed scene or
            // a content outage): the roster alone decides.
            // A refused roster (not a scene room) reads empty, as everywhere else.
            Ok(Activity::Active { .. } | Activity::Vacant) => {
                match self.occupancy(&target).await {
                    Some(true) => Decision::Occupied {
                        clear: since.is_some(),
                        crash_looping: pods::crash_looping(pod),
                    },
                    Some(false) => Decision::Empty {
                        stop: expired,
                        stamped: since.is_some(),
                        reason: "empty",
                    },
                    // Never stamp or stop on a roster that could not be read.
                    None => {
                        tracing::warn!(pod = name, "the room roster could not be read");
                        Decision::Nothing
                    }
                }
            }
        }
    }

    /// A pod whose room is not the one this controller names for its scene. Only a gatekeeper
    /// that names the scene's room as this controller does proves the pod stale. One that names
    /// the pod's room means the two read different realm names: the pod is kept and the roster
    /// alone stamps and stops it. Any other answer, or none, changes nothing.
    async fn decide_renamed(
        &self,
        pod: &k8s_openapi::api::core::v1::Pod,
        name: &str,
        target: &Target,
        canonical: Option<String>,
        now: DateTime<Utc>,
    ) -> Decision {
        // No room can carry this realm and scene: nothing to confirm.
        let Some(canonical) = canonical else {
            return Decision::Stop {
                reason: "stale_room",
            };
        };
        match self
            .gatekeeper
            .scene_room(&target.realm, &target.entity_hash)
            .await
        {
            Ok((room, _)) if room == canonical => Decision::Stop {
                reason: "stale_room",
            },
            Ok((room, wallets)) if room == target.room => {
                metrics::read_failure("realm_mismatch");
                tracing::warn!(
                    pod = name,
                    room = target.room,
                    expected = canonical,
                    "the gatekeeper names this pod's room otherwise than this controller: do the node's realm names agree?"
                );
                let since = pods::empty_since(pod);
                if wallets.is_empty() {
                    Decision::Empty {
                        stop: since.is_some_and(|t| t + self.grace <= now),
                        stamped: since.is_some(),
                        reason: "empty",
                    }
                } else {
                    Decision::Occupied {
                        clear: since.is_some(),
                        crash_looping: pods::crash_looping(pod),
                    }
                }
            }
            Ok((room, _)) => {
                tracing::warn!(
                    pod = name,
                    room = target.room,
                    named = room,
                    "the gatekeeper names a third room for this pod's scene"
                );
                Decision::Nothing
            }
            Err(error) => {
                tracing::warn!(%error, pod = name, "confirming the pod's room name");
                Decision::Nothing
            }
        }
    }

    async fn stop(
        &self,
        name: &str,
        uid: Option<&str>,
        resource_version: Option<&str>,
        reason: &'static str,
    ) -> bool {
        match self.pods.delete(name, uid, resource_version).await {
            Ok(()) => {
                self.deleted.lock().insert(name.to_owned());
                metrics::stop(reason);
                tracing::info!(pod = name, reason, "scene pod stopped");
                true
            }
            Err(error) => {
                tracing::warn!(%error, pod = name, "deleting the scene pod");
                false
            }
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
                if let Some((RoomEventKind::Joined, target)) = target_of(&event, &self.genesis) {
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
        let main = GenesisRoomRealm::default();
        let (kind, target) = target_of(
            &event(
                RoomEventKind::Joined,
                RoomType::World,
                &room,
                "boedo.dcl.eth",
            ),
            &main,
        )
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
        assert_eq!(target_of(&genesis, &main).unwrap().1.realm, "main");

        // Another realm's Genesis room, a lobby, a room that is not the scene's, the host
        // itself and an event without a scene are not targets.
        let mut other = genesis.clone();
        other.realm_name = "preview".into();
        other.room = "scene:preview:bafkreiscene".into();
        assert_eq!(target_of(&other, &main), None);
        let lobby = event(
            RoomEventKind::Joined,
            RoomType::World,
            "world-boedo.dcl.eth",
            "boedo.dcl.eth",
        );
        assert_eq!(target_of(&lobby, &main), None);
        let mut host = genesis.clone();
        host.identity = "authoritative-server".into();
        assert_eq!(target_of(&host, &main), None);
        let mut sceneless = genesis.clone();
        sceneless.scene_id.clear();
        assert_eq!(target_of(&sceneless, &main), None);
        let mut unspecified = genesis;
        unspecified.kind = RoomEventKind::Unspecified as i32;
        assert_eq!(target_of(&unspecified, &main), None);
    }

    /// On a node named `other`, Genesis City's rooms are `scene:other:<hash>`; `scene:main:<hash>`
    /// there is just a realm a player named.
    #[test]
    fn genesis_rooms_carry_the_node_realm() {
        let node = GenesisRoomRealm::new("other").unwrap();
        let joined = event(
            RoomEventKind::Joined,
            RoomType::Scene,
            "scene:other:bafkreiscene",
            "other",
        );
        let (_, target) = target_of(&joined, &node).unwrap();
        assert_eq!(target.realm, "main");
        assert_eq!(target.room, "scene:other:bafkreiscene");
        assert_eq!(
            Target::of("main", "bafkreiscene", &node).unwrap().room,
            "scene:other:bafkreiscene"
        );
        let main = event(
            RoomEventKind::Joined,
            RoomType::Scene,
            "scene:main:bafkreiscene",
            "main",
        );
        assert_eq!(target_of(&main, &node), None);
        assert_eq!(target_of(&joined, &GenesisRoomRealm::default()), None);
        let invented = event(
            RoomEventKind::Joined,
            RoomType::Scene,
            "scene:any-realm-a-player-signs:bafkreiscene",
            "any-realm-a-player-signs",
        );
        assert_eq!(target_of(&invented, &node), None);
        // The pod name follows the room: unchanged for `main`, stable per node realm.
        assert_ne!(
            Target::of("main", "bafkreiscene", &node)
                .unwrap()
                .pod_name(),
            Target::of("main", "bafkreiscene", &GenesisRoomRealm::default())
                .unwrap()
                .pod_name()
        );
    }

    #[test]
    fn a_realm_name_that_cannot_name_a_genesis_room_is_refused() {
        for name in [
            "",
            " main",
            "main ",
            "boedo.dcl.eth",
            "foo.ETH",
            "a:b",
            "a/b",
            "a b",
        ] {
            assert!(GenesisRoomRealm::new(name).is_err(), "{name:?}");
        }
        for name in ["main", "e2e-node", "Isla-Ñandú"] {
            assert_eq!(GenesisRoomRealm::new(name).unwrap().as_str(), name);
        }
    }
}
