//! Room events in, scene pods out. Every replica takes every event (no queue group): a create of
//! an existing pod name is success and a delete is idempotent. Occupancy is never kept in
//! memory: a join clears the pod's `room-empty-since`, a leave reads the roster and stamps it,
//! and each reconciliation pass rebuilds everything from the pods, the content servers and
//! `GET /scene-participants`, since the event feed is at most once.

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

/// Rooms joined without a pod are retried this long by reconciliation.
const PENDING_FOR: std::time::Duration = std::time::Duration::from_secs(300);
const PENDING_MAX: usize = 10_000;

/// A scene room the controller may host: the canonical room of an entity in a realm.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub room: String,
    /// A world name (lowercase), or `main`.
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
    pub restart_budget: i32,
    starting: Mutex<HashSet<String>>,
    pending: Mutex<HashMap<Target, Instant>>,
}

impl Controller {
    pub fn new(
        pods: Pods,
        template: PodTemplate,
        content: ContentClient,
        gatekeeper: Gatekeeper,
        guards: Guards,
        grace: std::time::Duration,
        restart_budget: i32,
    ) -> Self {
        Self {
            pods,
            template,
            content,
            gatekeeper,
            guards,
            grace: chrono::Duration::from_std(grace).unwrap_or(chrono::Duration::MAX),
            restart_budget,
            starting: Mutex::default(),
            pending: Mutex::default(),
        }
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
                    && let Err(error) = self.pods.set_empty_since(&target.pod_name(), None).await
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
                    .participants(&assignment.realm, assignment.base_parcel)
                    .await
                {
                    Ok(Some(wallets)) if !wallets.is_empty() => {}
                    Ok(_) => self.stamp(&target.pod_name(), Utc::now()).await,
                    Err(error) => tracing::warn!(%error, "reading the room roster"),
                }
            }
            _ => {}
        }
    }

    fn remember(&self, target: Target) {
        let mut pending = self.pending.lock();
        if pending.len() < PENDING_MAX {
            pending.entry(target).or_insert_with(Instant::now);
        }
    }

    async fn stamp(&self, name: &str, now: DateTime<Utc>) {
        if let Err(error) = self.pods.set_empty_since(name, Some(now)).await {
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
        if let Err(refusal) = self.guards.take_start(Instant::now()) {
            return Start::Refused(refusal);
        }
        let assignment = Assignment {
            room: target.room.clone(),
            realm: target.realm.clone(),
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

    /// One pass over every managed pod, then the rooms joined without one.
    pub async fn reconcile(&self) -> kube::Result<()> {
        let pods = self.pods.list().await?;
        metrics::pods(pods.len());
        let now = Utc::now();
        let mut live = HashSet::new();
        for pod in &pods {
            if let Some(name) = &pod.metadata.name {
                live.insert(name.clone());
            }
            self.reconcile_pod(pod, now).await;
        }
        let due: Vec<Target> = {
            let mut pending = self.pending.lock();
            pending
                .retain(|t, since| since.elapsed() < PENDING_FOR && !live.contains(&t.pod_name()));
            pending.keys().cloned().collect()
        };
        for target in due {
            self.ensure(&target, true).await;
        }
        Ok(())
    }

    async fn reconcile_pod(&self, pod: &k8s_openapi::api::core::v1::Pod, now: DateTime<Utc>) {
        let Some(name) = pod.metadata.name.clone() else {
            return;
        };
        let Some(assignment) = pods::assignment_of(pod) else {
            if pod.metadata.deletion_timestamp.is_none() {
                tracing::warn!(pod = name, "a managed pod without a readable assignment");
                self.stop(&name, "malformed").await;
            }
            return;
        };
        match pods::health(pod, self.restart_budget) {
            Health::Terminating => return,
            Health::Completed => return self.stop(&name, "completed").await,
            Health::Failed => {
                self.guards
                    .cool_down(&assignment.entity_hash, Instant::now());
                return self.stop(&name, "failed").await;
            }
            Health::Running => {}
        }
        let since = pods::empty_since(pod);
        let occupied = match self
            .content
            .activity(
                &assignment.realm,
                &assignment.entity_hash,
                assignment.base_parcel,
            )
            .await
        {
            Err(error) => {
                tracing::warn!(%error, pod = name, "checking the scene is active");
                return;
            }
            Ok(Activity::Superseded { current }) => {
                // Drain: no new client joins a superseded scene's room. Start its replacement
                // when players are already in the new one.
                if let Some(next) = current.and_then(|h| Target::of(&assignment.realm, &h)) {
                    self.ensure(&next, true).await;
                }
                if since.is_some_and(|t| t + self.grace <= now) {
                    return self.stop(&name, "superseded").await;
                }
                false
            }
            Ok(Activity::Active) => match self
                .gatekeeper
                .participants(&assignment.realm, assignment.base_parcel)
                .await
            {
                Ok(Some(wallets)) => !wallets.is_empty(),
                Ok(None) => false,
                Err(error) => {
                    tracing::warn!(%error, pod = name, "reading the room roster");
                    return;
                }
            },
        };
        match (occupied, since) {
            (true, Some(_)) => {
                if let Err(error) = self.pods.set_empty_since(&name, None).await {
                    tracing::warn!(%error, pod = name, "clearing room-empty-since");
                }
            }
            (false, None) => self.stamp(&name, now).await,
            (false, Some(t)) if t + self.grace <= now => self.stop(&name, "empty").await,
            _ => {}
        }
    }

    async fn stop(&self, name: &str, reason: &'static str) {
        match self.pods.delete(name).await {
            Ok(()) => {
                metrics::stop(reason);
                tracing::info!(pod = name, reason, "scene pod stopped");
            }
            Err(error) => tracing::warn!(%error, pod = name, "deleting the scene pod"),
        }
    }

    /// Takes `comms.room_events.v1` until the subscription ends. Each event is handled on its
    /// own task, at most `concurrency` at once; past that it is dropped and counted.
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
