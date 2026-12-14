//! `POST /livekit-webhook`: the one LiveKit webhook route and its dispatch.
//! The verified participant events drive the voice rooms' presence
//! (`gatekeeper::voice`), the ingress events the stream rows
//! (`gatekeeper::streaming`), then the live presence and the room event sink.
//! The room event store receives every verified participant event.

// Decodes untrusted input: malformed bytes must not panic.
#![deny(clippy::indexing_slicing, clippy::expect_used)]

use crate::metrics::declarations;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

use crate::protocol::bus::room_events::MAX_PARTICIPANT_SID_BYTES;

use super::bus::PublishOutcome;
use super::errors::{ApiError, unauthorized};
use super::livekit::{address_from_identity, verify_webhook_token};
use super::voice::{DisconnectReason, require_livekit};
use super::{CommsState, SharedState};

// Metadata cooldowns only reduce redundant provider reads. Their eviction never
// discards event ordering or required work, which are retained in PostgreSQL.
const MAX_ENTRIES: usize = 100_000;
const METADATA_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);

struct History<V> {
    values: HashMap<String, (V, u64)>,
    order: BTreeMap<u64, String>,
    sequence: u64,
    capacity: usize,
}

impl<V> Default for History<V> {
    fn default() -> Self {
        Self {
            values: HashMap::new(),
            order: BTreeMap::new(),
            sequence: 0,
            capacity: MAX_ENTRIES,
        }
    }
}

impl<V> History<V> {
    fn get(&self, key: &str) -> Option<&V> {
        self.values.get(key).map(|(value, _)| value)
    }
    fn insert(&mut self, key: String, value: V) {
        if let Some((_, order)) = self.values.remove(&key) {
            self.order.remove(&order);
        }
        while self.values.len() >= self.capacity {
            if let Some((_, key)) = self.order.pop_first() {
                self.values.remove(&key);
            }
        }
        self.sequence += 1;
        self.order.insert(self.sequence, key.clone());
        self.values.insert(key, (value, self.sequence));
    }
}

#[derive(Default)]
struct WebhookState {
    metadata: History<(String, tokio::time::Instant)>,
}

#[derive(Default)]
pub(super) struct WebhookCoordinator {
    // This cooldown only avoids redundant metadata repair calls. Event/session
    // authority and required progress are always read from PostgreSQL.
    state: Mutex<WebhookState>,
}

pub(crate) mod durable;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(in crate::gatekeeper) struct ParticipantEvent {
    pub(in crate::gatekeeper) sid: String,
    #[serde(default)]
    pub(in crate::gatekeeper) joined_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::gatekeeper) world_admission_grant: Option<uuid::Uuid>,
    pub(in crate::gatekeeper) identity: String,
    pub(in crate::gatekeeper) room: String,
    pub(in crate::gatekeeper) current_key: String,
    pub(in crate::gatekeeper) voice_address: String,
    /// A Cast watcher's wallet, from the attribute its token set.
    #[serde(
        serialize_with = "serialize_watcher",
        deserialize_with = "deserialize_watcher"
    )]
    pub(in crate::gatekeeper) watcher: Option<crate::Address>,
}

fn serialize_watcher<S: serde::Serializer>(
    watcher: &Option<crate::Address>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&watcher.as_ref().map(crate::Address::as_str), serializer)
}
fn deserialize_watcher<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::Address>, D::Error> {
    let watcher: Option<String> = serde::Deserialize::deserialize(deserializer)?;
    watcher
        .map(|address| crate::Address::parse(&address).map_err(serde::de::Error::custom))
        .transpose()
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(in crate::gatekeeper) enum EventKind {
    RoomStarted,
    RoomFinished,
    ParticipantJoined(ParticipantEvent),
    ParticipantLeft(ParticipantEvent, DisconnectReason),
    IngressStarted,
    IngressEnded,
    Ignored,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(in crate::gatekeeper) struct ValidatedEvent {
    pub(in crate::gatekeeper) id: String,
    pub(in crate::gatekeeper) at: i64,
    pub(in crate::gatekeeper) name: String,
    pub(in crate::gatekeeper) kind: EventKind,
    pub(in crate::gatekeeper) room: Option<String>,
    pub(in crate::gatekeeper) room_sid: Option<String>,
    #[serde(default)]
    pub(in crate::gatekeeper) room_created_at_ms: Option<i64>,
    pub(in crate::gatekeeper) ingress_id: Option<String>,
}

impl ValidatedEvent {
    pub(in crate::gatekeeper) fn parse(event: &Value) -> Result<Self, ApiError> {
        let (Some(id), Some(at)) = (
            event_id(event).filter(|id| id.len() <= 128),
            event_time_ms(event),
        ) else {
            return Err(ApiError::bad_request(
                "missing livekit webhook id or createdAt",
            ));
        };
        let name = event
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let room = room_name(event);
        let room_sid = room_sid(event).map(str::to_owned);
        if room_sid.as_ref().is_some_and(|sid| sid.len() > 128) {
            return Err(ApiError::bad_request("invalid livekit room session id"));
        }
        let kind = match name {
            "participant_joined" | "participant_left" => {
                let (Some(sid), Some(room), Some(identity)) = (
                    participant_sid(event).filter(|sid| sid.len() <= MAX_PARTICIPANT_SID_BYTES),
                    room.clone().filter(|room| room.len() <= 512),
                    participant_identity(event).filter(|identity| identity.len() <= 512),
                ) else {
                    return Err(ApiError::bad_request(
                        "missing livekit participant event fields",
                    ));
                };
                let participant = ParticipantEvent {
                    world_admission_grant: event
                        .get("participant")
                        .and_then(crate::shared::livekit::world_admission_grant),
                    joined_at_ms: lifecycle_ms(
                        event.get("participant"),
                        "joined_at_ms",
                        "joinedAtMs",
                    )?,
                    watcher: identity
                        .starts_with("watch:")
                        .then(|| {
                            event
                                .get("participant")?
                                .get("attributes")?
                                .get(super::streaming::cast::WATCHER_WALLET_ATTRIBUTE)
                        })
                        .flatten()
                        .and_then(|wallet| crate::Address::parse(wallet.as_str()?).ok()),
                    sid,
                    current_key: identity_key(&room, &identity),
                    room,
                    voice_address: address_from_identity(&identity)
                        .unwrap_or_else(|| identity.to_lowercase().chars().take(42).collect()),
                    identity,
                };
                if name == "participant_joined" {
                    EventKind::ParticipantJoined(participant)
                } else {
                    EventKind::ParticipantLeft(
                        participant,
                        DisconnectReason::parse(
                            event
                                .get("participant")
                                .and_then(|p| p.get("disconnectReason")),
                        ),
                    )
                }
            }
            "room_started" => {
                if room
                    .as_ref()
                    .is_none_or(|room| room.is_empty() || room.len() > 512)
                    || room_sid.as_ref().is_some_and(|sid| sid.len() > 128)
                {
                    return Err(ApiError::bad_request("invalid livekit room event fields"));
                }
                EventKind::RoomStarted
            }
            "room_finished" => EventKind::RoomFinished,
            "ingress_started" => EventKind::IngressStarted,
            "ingress_ended" => EventKind::IngressEnded,
            _ => EventKind::Ignored,
        };
        Ok(Self {
            id: id.to_owned(),
            at,
            name: name.to_owned(),
            kind,
            room,
            room_sid,
            room_created_at_ms: lifecycle_ms(
                event.get("room"),
                "creation_time_ms",
                "creationTimeMs",
            )?,
            ingress_id: event
                .get("ingressInfo")
                .and_then(|i| i.get("ingressId"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    pub(in crate::gatekeeper) fn participant(&self) -> Option<&ParticipantEvent> {
        match &self.kind {
            EventKind::ParticipantJoined(participant)
            | EventKind::ParticipantLeft(participant, _) => Some(participant),
            _ => None,
        }
    }

    pub(in crate::gatekeeper) fn joined(&self) -> bool {
        matches!(self.kind, EventKind::ParticipantJoined(_))
    }
    pub(in crate::gatekeeper) fn left(&self) -> bool {
        matches!(self.kind, EventKind::ParticipantLeft(_, _))
    }
}

// Host identities and counted players retain separate case-insensitive session keys.
pub(super) fn identity_key(room: &str, identity: &str) -> String {
    let class = if crate::presence::counts_as_player(identity) {
        "player"
    } else {
        "server"
    };
    format!("{}:{room}{class}:{}", room.len(), identity.to_lowercase())
}

impl WebhookState {
    fn metadata_due(&self, room: &str, sid: Option<&str>) -> bool {
        !sid.is_some_and(|sid| {
            self.metadata.get(room).is_some_and(|(current, completed)| {
                current == sid && completed.elapsed() < METADATA_COOLDOWN
            })
        })
    }
}

fn event_id(event: &Value) -> Option<&str> {
    event
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// A verified event is acknowledged only after its effects have succeeded.
pub async fn livekit_webhook(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    require_livekit(&state)?;
    let auth = headers
        .get("authorization")
        .or_else(|| headers.get("x-livekit-signature"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let deadline = verify_webhook_token(
        &state.livekit.api_key,
        &state.livekit.api_secret,
        &body,
        auth,
    )
    .ok_or_else(|| unauthorized("invalid livekit webhook signature"))?;
    let event: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("invalid livekit webhook JSON"))?;
    let event = ValidatedEvent::parse(&event)?;
    if crate::casts::unix_secs() > deadline {
        return Err(unauthorized("expired livekit webhook signature"));
    }
    if matches!(event.kind, EventKind::RoomStarted)
        && event
            .room
            .as_deref()
            .is_some_and(|room| !super::moderation::maintenance::metadata_room_applicable(room))
    {
        return Ok(axum::http::StatusCode::OK.into_response());
    }
    if matches!(event.kind, EventKind::Ignored) {
        return Ok(axum::http::StatusCode::OK.into_response());
    }
    tokio::time::timeout(
        std::time::Duration::from_secs(8),
        durable::admit(&state, &event, deadline),
    )
    .await
    .map_err(|_| ApiError::http(503, "Webhook admission timed out"))?
    .map_err(|error| {
        if error.code >= 500 {
            ApiError::http(503, "Webhook authority unavailable")
        } else {
            error
        }
    })?;
    let mut result = process_event(&state, &event.id).await;
    for _ in 0..10 {
        if !matches!(&result,Err(error) if error.message=="Webhook is being processed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        result = process_event(&state, &event.id).await;
    }
    result?;
    Ok(axum::http::StatusCode::OK.into_response())
}

async fn process_event(state: &CommsState, id: &str) -> Result<(), ApiError> {
    let Some(receipt) = durable::claim(&state.pool, id).await? else {
        return Err(ApiError::http(503, "Webhook is being processed"));
    };
    process_receipt(state, &receipt).await
}

async fn process_receipt(state: &CommsState, receipt: &durable::Receipt) -> Result<(), ApiError> {
    if receipt.completed {
        return Ok(());
    }
    let result = tokio::time::timeout(durable::PROCESS_DEADLINE, async {
        let effects = process_effects(state, receipt).await;
        // Required independent stores can progress even while media is down.
        let handoff = handoff_event(state, receipt).await;
        effects?;
        handoff
    })
    .await
    .map_err(|_| ApiError::http(503, "Webhook effects timed out"))
    .and_then(|r| r);
    durable::release(&state.pool, receipt, result.is_ok()).await?;
    result
}

async fn process_effects(state: &CommsState, receipt: &durable::Receipt) -> Result<(), ApiError> {
    let event = &receipt.event;
    if let Some(room) = &event.room {
        state.presence.invalidate_room(room);
    }
    // A signed join or leave records a matching World session after the grant
    // was issued. The room, wallet, grant id and session start fence replay.
    if let Some(p) = event.participant()
        && let (Some(grant), Some(joined)) = (p.world_admission_grant, p.joined_at_ms)
    {
        super::admission::world_capacity::observe(
            &state.pool,
            &[(p.room.as_str(), p.identity.as_str(), grant, joined)],
        )
        .await?;
    }
    if receipt.superseded {
        if let EventKind::ParticipantJoined(p) = &event.kind
            && let Some(attempt) =
                durable::start_effect(&state.pool, receipt, "cast_guard", false).await?
        {
            super::streaming::cast::refuse_on_join(state, &p.room, &p.identity, p.watcher.as_ref())
                .await?;
            durable::finish_effect(&state.pool, &event.id, "cast_guard", attempt).await?;
        }
        return Ok(());
    }
    if (matches!(event.kind, EventKind::RoomStarted) || event.joined())
        && let Some(room) = &event.room
    {
        let sid = event.room_sid.as_deref();
        let due = state.webhooks.state.lock().metadata_due(room, sid);
        if due
            && let Some(attempt) =
                durable::start_effect(&state.pool, receipt, "metadata", false).await?
        {
            let joined = event
                .participant()
                .filter(|_| event.joined())
                .and_then(|p| {
                    receipt
                        .session
                        .as_ref()
                        .map(|proof| (proof, p.identity.as_str()))
                });
            // A start hint has no participant proof with which to replace an
            // established incarnation. Its metadata effect is not applicable.
            let unrelated_start = if matches!(event.kind, EventKind::RoomStarted)
                && receipt.session.is_none()
                && let Some(sid) = sid.filter(|sid| !sid.is_empty())
            {
                let mut tx = durable::begin(&state.pool).await?;
                durable::lock_room(&mut tx, room).await?;
                let different: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.room_metadata_projection WHERE room_name=$1 AND room_sid<>$2)")
                    .bind(room).bind(sid).fetch_one(&mut *tx).await?;
                tx.commit().await?;
                different
            } else {
                false
            };
            let updated = if unrelated_start {
                None
            } else {
                super::moderation::maintenance::initialize_room(state, room, sid, joined).await?
            };
            if let Some(updated) = updated.filter(|updated| sid == Some(updated.as_str())) {
                state
                    .webhooks
                    .state
                    .lock()
                    .metadata
                    .insert(room.clone(), (updated, tokio::time::Instant::now()));
            }
            durable::finish_effect(&state.pool, &event.id, "metadata", attempt).await?;
        }
    }
    match &event.kind {
        EventKind::ParticipantJoined(p) => {
            if let Some(attempt) =
                durable::start_effect(&state.pool, receipt, "cast_join", false).await?
            {
                super::streaming::cast::on_publisher_joined(
                    state,
                    &p.room,
                    &p.identity,
                    p.watcher.as_ref(),
                    receipt
                        .session
                        .as_ref()
                        .ok_or_else(|| ApiError::internal("missing webhook session"))?,
                    attempt,
                )
                .await?;
                durable::finish_effect(&state.pool, &event.id, "cast_join", attempt).await?;
            }
            super::voice::apply_webhook_plan(state, receipt).await?;
        }
        EventKind::ParticipantLeft(p, reason) => {
            if !matches!(reason, DisconnectReason::DuplicateIdentity)
                && let Some(attempt) =
                    durable::start_effect(&state.pool, receipt, "cast_leave", false).await?
            {
                super::streaming::cast::forget_departed_streamer(
                    state,
                    &p.room,
                    &p.identity,
                    receipt
                        .session
                        .as_ref()
                        .ok_or_else(|| ApiError::internal("missing webhook session"))?,
                    attempt,
                )
                .await?;
                durable::finish_effect(&state.pool, &event.id, "cast_leave", attempt).await?;
            }
            super::voice::apply_webhook_plan(state, receipt).await?;
        }
        EventKind::RoomFinished => {
            if let (Some(room), Some(sid)) = (&event.room, &event.room_sid) {
                super::removal::room_closed(&state.pool, room, sid).await?;
            }
        }
        EventKind::IngressEnded => durable::ingress_end(state, receipt).await?,
        _ => {}
    }
    Ok(())
}

async fn handoff_event(state: &CommsState, receipt: &durable::Receipt) -> Result<(), ApiError> {
    use crate::protocol::bus::room_events::RoomEvent;
    if receipt.event.participant().is_none() {
        return Ok(());
    }
    let saved =
        durable::effect_payload(&state.pool, &receipt.event.id, "room_event", false).await?;
    let resolved = if let Some(saved) = saved {
        let (bytes, canonical): (Vec<u8>, bool) = serde_json::from_value(saved)
            .map_err(|_| ApiError::internal("invalid stored room event"))?;
        if bytes.is_empty() {
            None
        } else {
            Some((
                RoomEvent::decode(&bytes)
                    .map_err(|_| ApiError::internal("invalid stored room event bytes"))?,
                canonical,
            ))
        }
    } else {
        let resolved = room_event(state, &receipt.event).await?;
        let saved = match &resolved {
            Some((event, canonical)) => serde_json::json!([
                event
                    .encode()
                    .map_err(|_| ApiError::internal("room event encoding failed"))?,
                canonical
            ]),
            None => serde_json::json!([[], false]),
        };
        let mut tx = durable::begin(&state.pool).await?;
        durable::ensure_owned_on(&mut tx, receipt).await?;
        durable::put_effect(&mut tx, &receipt.event.id, "room_event", &saved).await?;
        tx.commit().await?;
        resolved
    };
    let Some((event, canonical)) = resolved else {
        return Ok(());
    };
    let mut independent = receipt.clone();
    independent.session = None;
    if let Some(attempt) =
        durable::start_effect(&state.pool, &independent, "room_handoff", false).await?
    {
        store_room_event(state, receipt, attempt, &event).await?;
        durable::finish_handoff(&state.pool, receipt, attempt).await?;
        if !receipt.superseded
            && let Some(sink) = state.room_events.as_ref()
        {
            sink.observe_room_event(&event);
        }
    }
    if canonical {
        share_room_event(state, &event).await;
    }
    Ok(())
}

pub(super) fn spawn_recovery(state: &SharedState, jobs: &crate::jobs::Jobs) {
    let pool = state.pool.clone();
    let cadence = crate::jobs::PeriodicCfg::every(std::time::Duration::from_secs(5));
    let compact = move |ctx: crate::jobs::JobContext| {
        let pool = pool.clone();
        async move { durable::compact_pass(&pool, ctx.fence()).await }
    };
    if jobs.leases().is_some() {
        jobs.spawn_periodic_leased_with_delay(
            super::WEBHOOK_COMPACTION_JOB,
            cadence.clone(),
            compact,
        );
    } else {
        // Unleased reader-only deployments still need to reclaim their admission budget.
        jobs.spawn_periodic(super::WEBHOOK_COMPACTION_JOB, cadence.clone(), move |ctx| {
            let pass = compact(ctx);
            async move { pass.await.map(drop) }
        });
    }
    let pool = state.pool.clone();
    jobs.spawn_periodic(
        "comms-webhook-budget-sample",
        cadence.clone(),
        move |_ctx| {
            let pool = pool.clone();
            async move { Ok(durable::sample_budget(&pool).await?) }
        },
    );
    let state = state.clone();
    jobs.spawn_periodic(
        "comms-webhook-recovery",
        cadence,
        move |_ctx| {
            let state = state.clone();
            async move {
                let mut failures = 0;
                for _ in 0..8 {
                    let Some(receipt) = durable::claim_due(&state.pool).await? else { break };
                    if let Err(error) = process_receipt(&state, &receipt).await {
                        failures += 1;
                        tracing::warn!(event_id=receipt.event.id,%error,"webhook recovery remains pending");
                    }
                }
                anyhow::ensure!(failures == 0, "{failures} webhook deliveries remain pending");
                Ok(())
            }
        },
    );
}

/// The participant event the store and the sink consume, with one resolved
/// identity, and whether the room carries its canonical name (the only rooms
/// occupancy reads count). A world scene's complete name is resolved without
/// guessing a hyphen boundary; a failed resolution leaves the webhook unapplied for retry.
async fn room_event(
    state: &CommsState,
    event: &ValidatedEvent,
) -> Result<Option<(crate::protocol::bus::room_events::RoomEvent, bool)>, ApiError> {
    use crate::protocol::bus::room_events::{RoomEvent, RoomEventKind, RoomType};
    let Some(participant) = event.participant() else {
        return Ok(None);
    };
    let room = &participant.room;
    let Some(parsed) = crate::rooms::resolve_room_name(state.scenes.as_ref(), room)
        .await
        .map_err(|error| {
            tracing::warn!(%error, room, "canonical room identity unavailable");
            ApiError::http(503, "Room identity is temporarily unavailable")
        })?
    else {
        return Ok(None);
    };
    let canonical = parsed.room == *room;
    Ok(Some((
        RoomEvent {
            kind: if event.joined() {
                RoomEventKind::Joined
            } else {
                RoomEventKind::Left
            } as i32,
            room: room.clone(),
            room_type: if parsed.realm.is_world() {
                RoomType::World
            } else {
                RoomType::Scene
            } as i32,
            realm_name: parsed
                .realm
                .world()
                .map(|w| w.key())
                .unwrap_or_else(|| parsed.realm.as_str())
                .to_owned(),
            scene_id: parsed
                .scene_id
                .as_ref()
                .map(|s| s.as_str())
                .unwrap_or("")
                .to_owned(),
            identity: participant.identity.clone(),
            participant_sid: participant.sid.clone(),
            event_time_ms: crate::casts::non_negative(event.at),
            event_id: event.id.clone(),
        },
        canonical,
    )))
}

/// Applies the event to this replica's World presence, then publishes it for every
/// other replica (and `multiplayer-hosting`). Never fails the webhook: each replica's
/// periodic LiveKit read corrects a lost one.
async fn share_room_event(
    state: &CommsState,
    event: &crate::protocol::bus::room_events::RoomEvent,
) {
    state.presence.apply_room_event(event);
    let Ok(payload) = event.encode() else {
        return;
    };
    let outcome = state
        .bus
        .publish(crate::protocol::bus::room_events::SUBJECT, payload)
        .await;
    let reason = match outcome {
        PublishOutcome::Submitted => return,
        PublishOutcome::NoConnection => "no_connection",
        PublishOutcome::Failed => "failed",
        PublishOutcome::Unconfirmed => "unconfirmed",
    };
    if state.bus.is_enabled() {
        declarations::ROOM_EVENT_PUBLISH_FAILED
            .handle([reason])
            .increment(1);
        tracing::debug!(
            ?outcome,
            event_id = event.event_id,
            "room event not published"
        );
    }
}

/// Stores the event before the webhook is acknowledged; a failure is a 503.
async fn store_room_event(
    state: &CommsState,
    receipt: &durable::Receipt,
    attempt: uuid::Uuid,
    event: &crate::protocol::bus::room_events::RoomEvent,
) -> Result<(), ApiError> {
    let mut failure = None;
    for receiver in receipt.required_receivers.iter() {
        if receipt.accepted_receivers.contains(receiver) {
            continue;
        }
        let Some(store) = state
            .room_event_store
            .as_ref()
            .filter(|store| store.receivers().contains(receiver))
        else {
            failure = Some(ApiError::http(
                503,
                "Required room event receiver is disabled",
            ));
            continue;
        };
        match store.store_room_event(event, receiver).await {
            Ok(()) => durable::accept_receiver(&state.pool, receipt, attempt, receiver).await?,
            Err(error) => {
                tracing::warn!(%error,?receiver,event_id=event.event_id,"room event not stored");
                failure = Some(ApiError::http(503, "Room event not stored"));
            }
        }
    }
    failure.map_or(Ok(()), Err)
}

/// `dispatch` of an already authenticated webhook body, for tests.
#[cfg(test)]
pub(crate) async fn dispatch_for_tests(state: &CommsState, event: &Value) -> Result<(), ApiError> {
    let event = ValidatedEvent::parse(event)?;
    durable::admit(state, &event, crate::casts::unix_secs() + 300).await?;
    process_event(state, &event.id).await
}

fn lifecycle_ms(value: Option<&Value>, snake: &str, camel: &str) -> Result<Option<i64>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let parse = |v: &Value| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    };
    let a = value.get(snake);
    let b = value.get(camel);
    if let (Some(a), Some(b)) = (a, b)
        && parse(a) != parse(b)
    {
        return Err(ApiError::bad_request("inconsistent livekit lifecycle time"));
    }
    match a.or(b) {
        None => Ok(None),
        Some(v) => match parse(v) {
            Some(0) => Ok(None),
            Some(ms) if ms > 0 => Ok(Some(ms)),
            _ => Err(ApiError::bad_request("invalid livekit lifecycle time")),
        },
    }
}

fn room_name(event: &Value) -> Option<String> {
    event
        .get("room")
        .and_then(|r| r.get("name"))
        .and_then(|n| n.as_str())
        .map(String::from)
}

fn room_sid(event: &Value) -> Option<&str> {
    event
        .get("room")?
        .get("sid")?
        .as_str()
        .filter(|sid| !sid.is_empty())
}

fn participant_identity(event: &Value) -> Option<String> {
    event
        .get("participant")
        .and_then(|p| p.get("identity"))
        .and_then(|i| i.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

#[cfg(test)]
fn participant_address(event: &Value) -> Option<String> {
    let identity = event
        .get("participant")
        .and_then(|p| p.get("identity"))
        .and_then(|i| i.as_str())?;
    Some(
        address_from_identity(identity)
            .unwrap_or_else(|| identity.to_lowercase().chars().take(42).collect::<String>()),
    )
}

fn participant_sid(event: &Value) -> Option<String> {
    event
        .get("participant")
        .and_then(|p| p.get("sid"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn event_time_ms(event: &Value) -> Option<i64> {
    let created_at = event
        .get("createdAt")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    if created_at > 0 {
        if created_at < 1_000_000_000_000 {
            Some(created_at * 1000)
        } else {
            Some(created_at)
        }
    } else {
        None
    }
}

#[cfg(test)]
fn leave_event_time_ms(event: &Value) -> i64 {
    event_time_ms(event).unwrap_or_else(super::voice::now_ms)
}

#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::unwrap_used, reason = "test support")]
pub mod test_support {
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD as B64_STANDARD, URL_SAFE_NO_PAD};
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::{Digest, Sha256};

    /// Test-owned live roster, updated when the fixture connects a physical session.
    #[cfg(test)]
    pub(crate) async fn live_participants(
        state: &mut super::CommsState,
    ) -> std::sync::Arc<parking_lot::Mutex<std::collections::HashMap<String, serde_json::Value>>>
    {
        let roster = std::sync::Arc::new(parking_lot::Mutex::new(std::collections::HashMap::<
            String,
            serde_json::Value,
        >::new()));
        let current = roster.clone();
        let app = axum::Router::new().route(
            "/twirp/livekit.RoomService/ListParticipants",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let values: Vec<_> = current
                    .lock()
                    .get(
                        body.get("room")
                            .and_then(serde_json::Value::as_str)
                            .unwrap(),
                    )
                    .cloned()
                    .into_iter()
                    .collect();
                async move { axum::Json(serde_json::json!({"participants":values})) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        state.livekit.api_url = url.clone();
        state.settings.livekit_live_participants_api_url = Some(url);
        roster
    }

    /// Mints what LiveKit actually sends: an HS256 JWT over the body digest,
    /// bounded by `exp`/`nbf`. Sign with the wrong `secret` to mint the
    /// token a 401 needs.
    pub fn webhook_jwt(body: &[u8], key: &str, secret: &str) -> String {
        let now = crate::casts::unix_secs();
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let claims = serde_json::json!({ "iss": key, "nbf": now, "exp": now + 300, "sha256": B64_STANDARD.encode(Sha256::digest(body)) });
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let signing_input = format!("{header}.{payload}");
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(signing_input.as_bytes());
        let sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        format!("{signing_input}.{sig}")
    }
}

#[allow(clippy::indexing_slicing, clippy::expect_used, reason = "test support")]
#[cfg(test)]
mod initial_metadata_tests;

#[allow(clippy::indexing_slicing, clippy::expect_used, reason = "test support")]
#[cfg(test)]
mod tests {
    use super::*;

    fn participant_event(id: &str, kind: &str, sid: &str, at: i64) -> Value {
        serde_json::json!({"id": id, "event": kind, "createdAt": at,
            "room": {"name": "world-test.dcl.eth"},
            "participant": {"sid": sid, "identity": "wallet"}})
    }

    #[test]
    fn parsed_events_preserve_validation_precedence_and_optional_fields() {
        for (event, error) in [
            (
                serde_json::json!({"event":"participant_joined"}),
                "missing livekit webhook id or createdAt",
            ),
            (
                serde_json::json!({"id":"id","createdAt":1,"event":"participant_joined"}),
                "missing livekit participant event fields",
            ),
            (
                serde_json::json!({"id":"id","createdAt":1,"event":"room_started","room":{"name":""}}),
                "invalid livekit room event fields",
            ),
        ] {
            assert_eq!(ValidatedEvent::parse(&event).unwrap_err().message, error);
        }
        for kind in [
            "room_finished",
            "track_published",
            "ingress_started",
            "ingress_ended",
        ] {
            let parsed = ValidatedEvent::parse(
                &serde_json::json!({"id":"id","createdAt":"123","event":kind}),
            )
            .unwrap();
            assert_eq!(parsed.at, 123000);
            assert!(parsed.room.is_none());
            assert!(parsed.ingress_id.is_none());
            assert!(parsed.participant().is_none());
        }
        let parsed = ValidatedEvent::parse(&serde_json::json!({"id":"id","createdAt":1718900000123i64,"event":"participant_left","room":{"name":""},"participant":{"identity":"0x1234567890ABCDEF1234567890abcdef12345678:wss","sid":"sid","disconnectReason":"CLIENT_INITIATED"}})).unwrap();
        assert_eq!(parsed.at, 1718900000123);
        let EventKind::ParticipantLeft(participant, reason) = parsed.kind else {
            panic!("expected leave")
        };
        assert_eq!(
            participant.identity,
            "0x1234567890ABCDEF1234567890abcdef12345678:wss"
        );
        assert_eq!(
            participant.voice_address,
            "0x1234567890abcdef1234567890abcdef12345678"
        );
        assert_eq!(reason, DisconnectReason::ClientInitiated);
        assert_eq!(participant.room, "");
    }

    #[test]
    fn participant_event_enforces_the_sid_byte_limit() {
        let mut sid = "a".repeat(MAX_PARTICIPANT_SID_BYTES);
        let event = participant_event("join", "participant_joined", &sid, 100);
        let parsed = ValidatedEvent::parse(&event).unwrap();
        assert_eq!(parsed.participant().unwrap().sid, sid);

        sid.push('a');
        let event = participant_event("join", "participant_joined", &sid, 100);
        assert_eq!(ValidatedEvent::parse(&event).unwrap_err().code, 400);
    }

    #[test]
    fn webhook_field_readers() {
        let event = serde_json::json!({
            "event": "participant_left",
            "room": { "name": "voice-chat-private-x" },
            "participant": { "identity": "0x1234567890ABCDEF1234567890abcdef12345678:wss", "sid": "PA_1", "disconnectReason": "CLIENT_INITIATED" },
            "createdAt": 1_718_900_000,
        });
        assert_eq!(room_name(&event).as_deref(), Some("voice-chat-private-x"));
        assert_eq!(
            participant_address(&event).as_deref(),
            Some("0x1234567890abcdef1234567890abcdef12345678")
        );
        assert_eq!(participant_sid(&event).as_deref(), Some("PA_1"));
        assert_eq!(leave_event_time_ms(&event), 1_718_900_000_000);
        let ms_event = serde_json::json!({ "createdAt": "1718900000123" });
        assert_eq!(leave_event_time_ms(&ms_event), 1_718_900_000_123);
        assert!(leave_event_time_ms(&serde_json::json!({})) > 1_700_000_000_000);
    }
}
