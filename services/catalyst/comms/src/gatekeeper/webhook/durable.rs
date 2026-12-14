//! Shared webhook admission and recoverable effect checkpoints.
use super::{ApiError, CommsState, EventKind, ValidatedEvent};
use crate::gatekeeper::events::{RoomEventReceiver, RoomEventReceivers};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

const EVENT_CAPACITY: i64 = 1_000_000;
const PAYLOAD_CAPACITY: i64 = 1_073_741_824;
pub(in crate::gatekeeper) const MAX_PAYLOAD_BYTES: usize = 512 * 1024;
// The deferred room fact is stored as [Vec<u8>, bool], not as event strings.
// PostgreSQL JSON text uses at most three digits plus comma/space per byte.
// The remaining 64 bytes cover both array envelopes, boolean and the seven
// possible empty checkpoint payloads. All other payloads exist at intake.
const DEFERRED_EFFECT_BYTES: usize = crate::protocol::bus::room_events::MAX_BYTES * 5 + 64;
pub(in crate::gatekeeper) const PROCESS_DEADLINE: std::time::Duration =
    std::time::Duration::from_secs(40);

/// Evidence from verified, committed admission, never from a caller's metadata.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct WebhookSession {
    pub(crate) event_id: String,
    pub(crate) room: String,
    pub(crate) room_sid: Option<String>,
    identity_key: String,
    pub(crate) participant_sid: String,
    revision: i64,
    #[serde(default)]
    incarnation_revision: i64,
    pub(crate) joined: bool,
}

pub(in crate::gatekeeper) async fn begin(
    pool: &PgPool,
) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = tokio::time::timeout(std::time::Duration::from_secs(3), pool.begin())
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)??;
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL READ COMMITTED; SET LOCAL statement_timeout = '2s'; SET LOCAL lock_timeout = '1s'; SET LOCAL idle_in_transaction_session_timeout = '3s'")
        .execute(&mut *tx).await?;
    Ok(tx)
}

pub(in crate::gatekeeper) async fn lock_room(
    conn: &mut PgConnection,
    room: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('livekit-webhook:' || $1, 0))")
        .bind(room)
        .execute(conn)
        .await?;
    Ok(())
}

impl WebhookSession {
    /// Check and the caller's SQL mutation must share a READ COMMITTED transaction.
    /// The room lock is released before any external call.
    pub(crate) async fn is_current_on(&self, conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
        lock_room(conn, &self.room).await?;
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_sessions s JOIN social.livekit_webhook_rooms r ON r.room=s.room WHERE s.identity_key=$1 AND s.event_id=$2 AND s.participant_sid=$3 AND ($4::text IS NULL OR r.sid=$4) AND r.incarnation_revision=$5 AND (NOT r.finished OR NOT $6))")
            .bind(&self.identity_key).bind(&self.event_id).bind(&self.participant_sid)
            .bind(&self.room_sid).bind(self.incarnation_revision).bind(self.joined).fetch_one(conn).await
    }

    pub(in crate::gatekeeper) async fn room_current_on(
        &self,
        conn: &mut PgConnection,
    ) -> Result<bool, sqlx::Error> {
        if !self.is_current_on(conn).await? {
            return Ok(false);
        }
        sqlx::query_scalar("SELECT revision=$2 FROM social.livekit_webhook_rooms WHERE room=$1")
            .bind(&self.room)
            .bind(self.revision)
            .fetch_one(conn)
            .await
    }
}

#[derive(Clone)]
pub(in crate::gatekeeper) struct Receipt {
    pub event: ValidatedEvent,
    pub session: Option<WebhookSession>,
    pub superseded: bool,
    pub completed: bool,
    pub claim: Uuid,
    pub required_receivers: RoomEventReceivers,
    pub accepted_receivers: RoomEventReceivers,
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|_| ApiError::internal("invalid stored webhook state"))
}

// A single current identity and room fact are enough: any different physical
// session/incarnation must be positively observed and recheck these revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Authority {
    room: Option<(Option<String>, i64, bool, i64)>,
    identity: Option<(String, bool, i64, i64)>,
}
struct Observation {
    guard: Authority,
    room_sid: String,
    participant: ObservedParticipant,
}
enum ObservedParticipant {
    Active { sid: String },
    Absent,
}
impl Observation {
    fn matches(&self, sid: &str) -> bool {
        matches!(&self.participant, ObservedParticipant::Active { sid: current } if current == sid)
    }
}
async fn authority_on(
    conn: &mut PgConnection,
    room: &str,
    key: &str,
) -> Result<Authority, sqlx::Error> {
    let room=sqlx::query_as("SELECT sid,incarnation_revision,finished,observation_revision FROM social.livekit_webhook_rooms WHERE room=$1")
        .bind(room).fetch_optional(&mut *conn).await?;
    let identity=sqlx::query_as("SELECT participant_sid,left_room,observation_revision,incarnation_revision FROM social.livekit_webhook_sessions WHERE identity_key=$1")
        .bind(key).fetch_optional(conn).await?;
    Ok(Authority { room, identity })
}
fn needs_observation(event: &ValidatedEvent, authority: &Authority) -> bool {
    let Some(p) = event.participant() else {
        return false;
    };
    if !event.joined() || authority.identity.as_ref().is_some_and(|s| s.0 == p.sid) {
        return false;
    }
    if let Some((sid, _, finished, _)) = &authority.room {
        if *finished {
            if sid.is_some() && sid == &event.room_sid {
                return false;
            }
            return true;
        }
        if sid.is_none() || event.room_sid.is_none() || sid != &event.room_sid {
            return true;
        }
    }
    authority.identity.is_some()
}
async fn observation_if_needed(
    state: &CommsState,
    event: &ValidatedEvent,
) -> Result<Option<Observation>, ApiError> {
    let Some(p) = event.participant() else {
        return Ok(None);
    };
    let mut tx = begin(&state.pool).await?;
    let retained: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_events WHERE event_id=$1)",
    )
    .bind(&event.id)
    .fetch_one(&mut *tx)
    .await?;
    if retained {
        tx.commit().await?;
        return Ok(None);
    }
    let guard = authority_on(&mut tx, &p.room, &p.current_key).await?;
    tx.commit().await?;
    if !needs_observation(event, &guard) {
        return Ok(None);
    }
    state.require_live_participant_reads()?;
    // The signed event links this exact PA SID to its RM SID. A provider's
    // persisted ListRooms snapshot cannot establish that historical binding.
    let room_sid = event.room_sid.clone().ok_or_else(|| {
        ApiError::http(
            503,
            "Legacy replacement has no established room incarnation",
        )
    })?;
    let unavailable = || ApiError::http(503, "Current LiveKit session is unavailable");
    let read = async {
        let participants = state
            .room_service()
            .participant_observations(&p.room)
            .await
            .map_err(|_| unavailable())?;
        let mut matching = participants.iter().filter(|candidate| {
            super::identity_key(&p.room, &candidate.participant().identity) == p.current_key
        });
        let current = matching.next();
        if matching.next().is_some() {
            return Err(unavailable());
        }
        Ok(Observation {
            guard,
            room_sid,
            participant: match current {
                Some(crate::shared::livekit::ParticipantObservation::Active(current)) => {
                    ObservedParticipant::Active {
                        sid: current.sid.clone(),
                    }
                }
                Some(crate::shared::livekit::ParticipantObservation::Unknown(_)) => {
                    return Err(unavailable());
                }
                None => ObservedParticipant::Absent,
            },
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), read)
        .await
        .map_err(|_| unavailable())?
        .map(Some)
}

/// Immutable payload and session admission commit before independent effects.
/// Auth expiry is checked before this call, never while recovering accepted work.
pub(in crate::gatekeeper) async fn admit(
    state: &CommsState,
    event: &ValidatedEvent,
    deadline: u64,
) -> Result<(), ApiError> {
    let required_receivers = event
        .participant()
        .and(state.room_event_store.as_ref())
        .map_or_else(RoomEventReceivers::default, |store| store.receivers());
    let evidence = observation_if_needed(state, event).await?;
    let payload =
        serde_json::to_value(event).map_err(|_| ApiError::internal("webhook encoding failed"))?;
    let deadline = i64::try_from(deadline)
        .map_err(|_| ApiError::bad_request("webhook expiry out of range"))?;
    if payload.to_string().len() > MAX_PAYLOAD_BYTES {
        return Err(ApiError::bad_request("webhook too large"));
    }
    let resource = if matches!(
        event.kind,
        EventKind::IngressStarted | EventKind::IngressEnded
    ) {
        event.ingress_id.as_deref()
    } else {
        event.room.as_deref()
    }
    .unwrap_or("");
    let mut tx = begin(&state.pool).await?;
    // The event ID and room have a fixed lock order for duplicate delivery.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('livekit-event:' || $1, 0))")
        .bind(&event.id)
        .execute(&mut *tx)
        .await?;
    if let Some(old) = sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM social.livekit_webhook_events WHERE event_id=$1",
    )
    .bind(&event.id)
    .fetch_optional(&mut *tx)
    .await?
    {
        if old != payload {
            return Err(ApiError::bad_request(
                "livekit event id has different contents",
            ));
        }
        sqlx::query("UPDATE social.livekit_webhook_events SET retain_until=GREATEST(retain_until,$2) WHERE event_id=$1").bind(&event.id).bind(deadline).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(());
    }
    lock_room(&mut tx, resource).await?;
    sqlx::query(
        "INSERT INTO social.livekit_webhook_budget(singleton) VALUES(true) ON CONFLICT DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let mut superseded = false;
    let mut session = None;
    if let Some(p) = event.participant() {
        let authority = authority_on(&mut tx, &p.room, &p.current_key).await?;
        if let Some(evidence) = &evidence {
            if authority != evidence.guard {
                return Err(ApiError::http(
                    503,
                    "Webhook authority changed during provider observation",
                ));
            }
        } else if needs_observation(event, &authority) {
            return Err(ApiError::http(
                503,
                "Webhook requires a current provider observation",
            ));
        }
        let known_sid = authority.room.as_ref().and_then(|r| r.0.as_deref());
        let finished = authority.room.as_ref().is_some_and(|r| r.2);
        let room_matches = event
            .room_sid
            .as_deref()
            .is_some_and(|sid| Some(sid) == known_sid);
        let current = authority.identity.as_ref();
        superseded = evidence.as_ref().is_some_and(|e| !e.matches(&p.sid))
            || (event.joined() && finished && room_matches)
            || if event.joined() {
                current.is_some_and(|s| s.0 == p.sid)
            } else {
                current.is_some_and(|s| {
                    s.0 != p.sid || s.1 || authority.room.as_ref().is_some_and(|r| s.3 != r.1)
                }) || matches!((known_sid,event.room_sid.as_deref()),(Some(a),Some(b)) if a!=b)
            };
        if event.left() && event.room_sid.is_none() && current.is_none() && authority.room.is_some()
        {
            return Err(ApiError::http(503, "Legacy leave has no bound session"));
        }
        let effective_sid = evidence
            .as_ref()
            .filter(|e| e.matches(&p.sid))
            .map(|e| e.room_sid.clone())
            .or_else(|| event.room_sid.clone())
            .or_else(|| known_sid.map(str::to_owned));
        sqlx::query("INSERT INTO social.livekit_webhook_rooms(room,sid,creation_time_ms,event_at) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(&p.room).bind(&effective_sid).bind(event.room_created_at_ms).bind(event.at).execute(&mut *tx).await?;
        if !superseded {
            let (revision,incarnation_revision):(i64,i64)=sqlx::query_as("UPDATE social.livekit_webhook_rooms SET revision=revision+1,incarnation_revision=incarnation_revision+CASE WHEN sid IS DISTINCT FROM $2::text THEN 1 ELSE 0 END,creation_time_ms=CASE WHEN sid IS DISTINCT FROM $2::text THEN $3 ELSE COALESCE(creation_time_ms,$3) END,sid=$2,finished=false,event_at=GREATEST(event_at,$4) WHERE room=$1 RETURNING revision,incarnation_revision")
                .bind(&p.room).bind(&effective_sid).bind(event.room_created_at_ms).bind(event.at).fetch_one(&mut *tx).await?;
            sqlx::query("INSERT INTO social.livekit_webhook_sessions(identity_key,room,participant_sid,joined_at_ms,event_at,left_room,event_id,incarnation_revision,observation_revision) VALUES($1,$2,$3,$4,$5,$6,$7,$8,1) ON CONFLICT(identity_key) DO UPDATE SET joined_at_ms=CASE WHEN livekit_webhook_sessions.participant_sid=excluded.participant_sid THEN COALESCE(livekit_webhook_sessions.joined_at_ms,excluded.joined_at_ms) ELSE excluded.joined_at_ms END,participant_sid=excluded.participant_sid,event_at=excluded.event_at,left_room=excluded.left_room,event_id=excluded.event_id,incarnation_revision=excluded.incarnation_revision,observation_revision=livekit_webhook_sessions.observation_revision+1")
                .bind(&p.current_key).bind(&p.room).bind(&p.sid).bind(p.joined_at_ms).bind(event.at).bind(event.left()).bind(&event.id).bind(incarnation_revision).execute(&mut *tx).await?;
            session = Some(WebhookSession {
                event_id: event.id.clone(),
                room: p.room.clone(),
                room_sid: effective_sid,
                identity_key: p.current_key.clone(),
                participant_sid: p.sid.clone(),
                revision,
                incarnation_revision,
                joined: event.joined(),
            });
        } else {
            // Even an obsolete leave invalidates an earlier provider read for
            // that candidate SID. Only the current identity fact is retained.
            sqlx::query("INSERT INTO social.livekit_webhook_sessions(identity_key,room,participant_sid,joined_at_ms,event_at,left_room,event_id,observation_revision) VALUES($1,$2,$3,$4,$5,true,$6,1) ON CONFLICT(identity_key) DO UPDATE SET observation_revision=livekit_webhook_sessions.observation_revision+1")
                .bind(&p.current_key).bind(&p.room).bind(&p.sid).bind(p.joined_at_ms).bind(event.at).bind(&event.id).execute(&mut *tx).await?;
        }
    }
    if matches!(event.kind, EventKind::RoomFinished)
        && let Some(room) = &event.room
    {
        // A finish for a candidate incarnation also invalidates observations
        // taken before it, even while another SID remains the SQL authority.
        sqlx::query("INSERT INTO social.livekit_webhook_rooms(room,sid,creation_time_ms,event_at,finished,observation_revision) VALUES($1,$2,$3,$4,true,1) ON CONFLICT(room) DO UPDATE SET observation_revision=livekit_webhook_rooms.observation_revision+1,finished=livekit_webhook_rooms.finished OR COALESCE(livekit_webhook_rooms.sid=excluded.sid,false)")
            .bind(room).bind(&event.room_sid).bind(event.room_created_at_ms).bind(event.at).execute(&mut *tx).await?;
    }
    if matches!(
        event.kind,
        EventKind::IngressStarted | EventKind::IngressEnded
    ) && let Some(ingress) = event.ingress_id.as_deref().filter(|id| !id.is_empty())
    {
        let ended = matches!(event.kind, EventKind::IngressEnded);
        // Emission seconds do not order ingress lifecycle. Distinct receipts
        // advance the shared completion guard; ends retain their provider check.
        sqlx::query("INSERT INTO social.livekit_webhook_ingress(ingress_id,event_at,ended,event_id) VALUES($1,$2,$3,$4) ON CONFLICT(ingress_id) DO UPDATE SET event_at=excluded.event_at,ended=excluded.ended,event_id=excluded.event_id")
            .bind(ingress).bind(event.at).bind(ended).bind(&event.id).execute(&mut *tx).await?;
        if !ended {
            sqlx::query("UPDATE social.scene_stream_access SET streaming=true,streaming_start_time=CASE WHEN streaming THEN COALESCE(streaming_start_time,$2) ELSE $2 END,streaming_state_version=streaming_state_version+1 WHERE ingress_id=$1 AND active")
                .bind(ingress).bind(crate::shared::now_utc()).execute(&mut *tx).await?;
        }
    }
    sqlx::query("INSERT INTO social.livekit_webhook_events(event_id,payload,session,superseded,retain_until,storage_bytes,required_receivers) VALUES($1,$2,$3,$4,$5,0,$6)")
        .bind(&event.id).bind(payload).bind(session.as_ref().map(serde_json::to_value).transpose().map_err(|_|ApiError::internal("webhook session encoding failed"))?).bind(superseded).bind(deadline).bind(required_receivers.bits()).execute(&mut *tx).await?;
    if !superseded
        && matches!(event.kind, EventKind::IngressEnded)
        && let Some(ingress) = &event.ingress_id
    {
        // Every serialized tuple contains at least the UUID's 36 bytes. One
        // extra row proves the snapshot cannot fit without fetching the rest.
        let limit = MAX_PAYLOAD_BYTES / 36 + 1;
        let versions:Vec<(Uuid,i64)>=sqlx::query_as("SELECT id,streaming_state_version FROM social.scene_stream_access WHERE ingress_id=$1 AND active ORDER BY id LIMIT $2")
            .bind(ingress).bind(crate::casts::len_i64(limit)).fetch_all(&mut *tx).await?;
        if versions.len() == limit {
            return Err(ApiError::http(503, "Ingress snapshot too large"));
        }
        put_effect(
            &mut tx,
            &event.id,
            "ingress_snapshot",
            &serde_json::json!(versions),
        )
        .await?;
    }
    if !superseded {
        super::super::voice::prepare_webhook_on(state, &mut tx, event, session.as_ref()).await?;
    }
    // Reserve all later payloads before this transaction publishes any session
    // or voice mutation. A full fleet budget refuses only this new admission.
    let initial:i64=sqlx::query_scalar("SELECT octet_length(payload::text)::bigint+COALESCE(octet_length(session::text),0)::bigint+COALESCE((SELECT sum(octet_length(payload::text)) FROM social.livekit_webhook_effects WHERE event_id=$1),0)::bigint FROM social.livekit_webhook_events WHERE event_id=$1")
        .bind(&event.id).fetch_one(&mut *tx).await?;
    let reserved = initial
        + i64::try_from(if event.participant().is_some() {
            DEFERRED_EFFECT_BYTES
        } else {
            64
        })
        .map_err(|_| ApiError::internal("Webhook reservation exceeds database range"))?;
    let accepted=sqlx::query("UPDATE social.livekit_webhook_budget SET events=events+1,payload_bytes=payload_bytes+$1 WHERE singleton AND events<$2 AND payload_bytes+$1<=$3")
        .bind(reserved).bind(EVENT_CAPACITY).bind(PAYLOAD_CAPACITY).execute(&mut *tx).await?.rows_affected();
    if accepted == 0 {
        return Err(ApiError::http(503, "Webhook retention capacity reached"));
    }
    sqlx::query("UPDATE social.livekit_webhook_events SET storage_bytes=$2 WHERE event_id=$1")
        .bind(&event.id)
        .bind(reserved)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn claim(
    pool: &PgPool,
    id: &str,
) -> Result<Option<Receipt>, ApiError> {
    let mut tx = begin(pool).await?;
    let receipt = claim_on(&mut tx, id).await?;
    tx.commit().await?;
    Ok(receipt)
}

async fn claim_on(tx: &mut sqlx::PgConnection, id: &str) -> Result<Option<Receipt>, ApiError> {
    let claim = Uuid::new_v4();
    let row:Option<(Value,Option<Value>,bool,bool,i16,i16)>=sqlx::query_as("UPDATE social.livekit_webhook_events SET claim=$2,claimed_until=clock_timestamp()+interval '60 seconds',attempts=CASE WHEN completed THEN attempts WHEN attempts<2147483647 THEN attempts+1 ELSE attempts END WHERE event_id=$1 AND (completed OR (retry_at<=clock_timestamp() AND (claimed_until IS NULL OR claimed_until<clock_timestamp()))) RETURNING payload,session,superseded,completed,required_receivers,accepted_receivers")
        .bind(id).bind(claim).fetch_optional(&mut *tx).await?;
    row.map(
        |(event, session, superseded, completed, required, accepted)| {
            Ok(Receipt {
                event: decode(event)?,
                session: session.map(decode).transpose()?,
                superseded,
                completed,
                claim,
                required_receivers: RoomEventReceivers::from_bits(required)
                    .ok_or_else(|| ApiError::internal("Invalid admitted receivers"))?,
                accepted_receivers: RoomEventReceivers::from_bits(accepted)
                    .ok_or_else(|| ApiError::internal("Invalid accepted receivers"))?,
            })
        },
    )
    .transpose()
}

pub(in crate::gatekeeper) async fn release(
    pool: &PgPool,
    receipt: &Receipt,
    complete: bool,
) -> Result<(), ApiError> {
    let mut tx = begin(pool).await?;
    sqlx::query("UPDATE social.livekit_webhook_events SET completed=$3,claim=NULL,claimed_until=NULL,retry_at=clock_timestamp()+make_interval(secs=>LEAST(300,5*(1<<LEAST(GREATEST(attempts-1,0),6)))) WHERE event_id=$1 AND claim=$2 AND claimed_until>clock_timestamp()")
        .bind(&receipt.event.id).bind(receipt.claim).bind(complete).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn put_effect(
    conn: &mut PgConnection,
    id: &str,
    effect: &str,
    payload: &Value,
) -> Result<(), sqlx::Error> {
    match effect {
        "voice_plan" | "ingress_snapshot" => {
            if payload.to_string().len() > MAX_PAYLOAD_BYTES {
                return Err(sqlx::Error::Protocol("webhook snapshot too large".into()));
            }
            let reserved: i64 = sqlx::query_scalar(
                "SELECT storage_bytes FROM social.livekit_webhook_events WHERE event_id=$1",
            )
            .bind(id)
            .fetch_one(&mut *conn)
            .await?;
            if reserved != 0 {
                return Err(sqlx::Error::Protocol(
                    "webhook snapshot is immutable after admission".into(),
                ));
            }
        }
        "room_event" => {
            let (bytes, _): (Vec<u8>, bool) = serde_json::from_value(payload.clone())
                .map_err(|_| sqlx::Error::Protocol("invalid room-event checkpoint".into()))?;
            if bytes.len() > crate::protocol::bus::room_events::MAX_BYTES {
                return Err(sqlx::Error::Protocol(
                    "room-event checkpoint too large".into(),
                ));
            }
        }
        "metadata" | "cast_guard" | "cast_join" | "cast_leave" | "voice_delete"
        | "voice_ranking" | "room_handoff" => {
            if payload != &serde_json::json!({}) {
                return Err(sqlx::Error::Protocol(
                    "webhook checkpoint has unexpected payload".into(),
                ));
            }
        }
        _ => {
            return Err(sqlx::Error::Protocol(
                "unreserved webhook checkpoint".into(),
            ));
        }
    }
    sqlx::query("INSERT INTO social.livekit_webhook_effects(event_id,effect,payload) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(id).bind(effect).bind(payload).execute(&mut *conn).await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn effect_payload(
    pool: &PgPool,
    id: &str,
    effect: &str,
    pending_only: bool,
) -> Result<Option<Value>, ApiError> {
    let mut tx = begin(pool).await?;
    let value = sqlx::query_scalar(
        "SELECT payload FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect=$2 AND (NOT $3 OR NOT completed)",
    )
    .bind(id)
    .bind(effect)
    .bind(pending_only)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(value)
}

/// Each retry obtains new authorization. A recorded attempt remains uncertain
/// until completed; expiration alone never bypasses the current-session check.
pub(in crate::gatekeeper) async fn start_effect(
    pool: &PgPool,
    receipt: &Receipt,
    effect: &str,
    room_wide: bool,
) -> Result<Option<Uuid>, ApiError> {
    let mut tx = begin(pool).await?;
    if let Some(session) = &receipt.session {
        let current = if room_wide {
            session.room_current_on(&mut tx).await?
        } else {
            session.is_current_on(&mut tx).await?
        };
        if !current {
            ensure_owned_on(&mut tx, receipt).await?;
            put_effect(&mut tx, &receipt.event.id, effect, &serde_json::json!({})).await?;
            sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true,superseded=true WHERE event_id=$1 AND effect=$2")
                .bind(&receipt.event.id).bind(effect).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(None);
        }
    }
    let attempt = start_effect_on(&mut tx, receipt, effect).await?;
    tx.commit().await?;
    Ok(attempt)
}

pub(in crate::gatekeeper) async fn ensure_owned_on(
    conn: &mut PgConnection,
    receipt: &Receipt,
) -> Result<(), ApiError> {
    let owned:Option<bool>=sqlx::query_scalar("SELECT true FROM social.livekit_webhook_events WHERE event_id=$1 AND claim=$2 AND claimed_until>clock_timestamp() FOR UPDATE")
        .bind(&receipt.event.id).bind(receipt.claim).fetch_optional(conn).await?;
    if owned != Some(true) {
        return Err(ApiError::http(503, "Webhook claim changed"));
    }
    Ok(())
}

pub(in crate::gatekeeper) async fn start_effect_on(
    conn: &mut PgConnection,
    receipt: &Receipt,
    effect: &str,
) -> Result<Option<Uuid>, ApiError> {
    ensure_owned_on(conn, receipt).await?;
    put_effect(conn, &receipt.event.id, effect, &serde_json::json!({})).await?;
    let attempt = Uuid::new_v4();
    let updated=sqlx::query("UPDATE social.livekit_webhook_effects SET attempt=$3,attempts=CASE WHEN attempts<9223372036854775807 THEN attempts+1 ELSE attempts END,started_at=clock_timestamp() WHERE event_id=$1 AND effect=$2 AND NOT completed")
        .bind(&receipt.event.id).bind(effect).bind(attempt).execute(conn).await?.rows_affected();
    Ok((updated != 0).then_some(attempt))
}

/// A receiver's durable acceptance is recorded only by the still-owned attempt.
pub(in crate::gatekeeper) async fn accept_receiver(
    pool: &PgPool,
    receipt: &Receipt,
    attempt: Uuid,
    receiver: RoomEventReceiver,
) -> Result<(), ApiError> {
    let mut tx = begin(pool).await?;
    ensure_owned_on(&mut tx, receipt).await?;
    let updated = sqlx::query("UPDATE social.livekit_webhook_events SET accepted_receivers=accepted_receivers | $3 WHERE event_id=$1 AND (required_receivers & $3)=$3 AND EXISTS(SELECT 1 FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='room_handoff' AND attempt=$2 AND NOT completed)")
        .bind(&receipt.event.id).bind(attempt).bind(receiver.bits()).execute(&mut *tx).await?.rows_affected();
    if updated != 1 {
        return Err(ApiError::http(503, "Webhook handoff attempt changed"));
    }
    tx.commit().await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn finish_handoff(
    pool: &PgPool,
    receipt: &Receipt,
    attempt: Uuid,
) -> Result<(), ApiError> {
    let mut tx = begin(pool).await?;
    ensure_owned_on(&mut tx, receipt).await?;
    let updated = sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true WHERE event_id=$1 AND effect='room_handoff' AND attempt=$2 AND NOT completed AND EXISTS(SELECT 1 FROM social.livekit_webhook_events WHERE event_id=$1 AND accepted_receivers=required_receivers)")
        .bind(&receipt.event.id).bind(attempt).execute(&mut *tx).await?.rows_affected();
    if updated != 1 {
        return Err(ApiError::http(
            503,
            "Required room event receivers remain pending",
        ));
    }
    tx.commit().await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn finish_effect(
    pool: &PgPool,
    id: &str,
    effect: &str,
    attempt: Uuid,
) -> Result<(), ApiError> {
    let mut tx = begin(pool).await?;
    sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true WHERE event_id=$1 AND effect=$2 AND attempt=$3")
        .bind(id).bind(effect).bind(attempt).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Lock one due receipt and claim it in the same transaction. Its delivery
/// window starts only when this worker is ready to process it.
pub(in crate::gatekeeper) async fn claim_due(pool: &PgPool) -> Result<Option<Receipt>, ApiError> {
    let mut tx = begin(pool).await?;
    let id: Option<String> = sqlx::query_scalar(
        "SELECT event_id FROM social.livekit_webhook_events WHERE NOT completed
         AND retry_at<=clock_timestamp() AND (claimed_until IS NULL OR claimed_until<clock_timestamp())
         ORDER BY retry_at,event_id LIMIT 1 FOR UPDATE SKIP LOCKED",
    ).fetch_optional(&mut *tx).await?;
    let receipt = match id {
        Some(id) => claim_on(&mut tx, &id).await?,
        None => None,
    };
    tx.commit().await?;
    Ok(receipt)
}

const COMPACT_SQL: &str = "
    WITH due AS (
        SELECT event_id FROM social.livekit_webhook_events
        WHERE completed AND retain_until < extract(epoch FROM statement_timestamp())::bigint
        ORDER BY retain_until,event_id LIMIT 256 FOR UPDATE SKIP LOCKED
    ), deleted AS (
        DELETE FROM social.livekit_webhook_events e USING due
        WHERE e.event_id = due.event_id RETURNING storage_bytes
    )
    SELECT count(*)::bigint, COALESCE(sum(storage_bytes),0)::bigint FROM deleted";

/// Finished events retain the original authenticated deduplication window.
/// Unfinished work and durable session watermarks have no JWT-based expiry.
pub(in crate::gatekeeper) async fn compact(
    pool: &PgPool,
    fence: Option<&crate::jobs::Fence>,
) -> anyhow::Result<(i64, i64)> {
    let mut tx = begin(pool).await?;
    let released: (i64, i64) = sqlx::query_as(COMPACT_SQL).fetch_one(&mut *tx).await?;
    if released.0 > 0 {
        sqlx::query("UPDATE social.livekit_webhook_budget SET events=events-$1,payload_bytes=payload_bytes-$2 WHERE singleton")
            .bind(released.0).bind(released.1).execute(&mut *tx).await?;
        crate::jobs::check_fence(fence, &mut tx).await?;
    }
    tx.commit().await?;
    Ok(released)
}

/// At most four short transactions per pass, independently of effect recovery.
pub(in crate::gatekeeper) async fn compact_pass(
    pool: &PgPool,
    fence: Option<&crate::jobs::Fence>,
) -> anyhow::Result<std::time::Duration> {
    use crate::metrics::declarations;
    for _ in 0..4 {
        let (count, bytes) = compact(pool, fence).await?;
        declarations::WEBHOOK_COMPACTED_RECEIPTS
            .handle([])
            .increment(u64::try_from(count).unwrap_or(0));
        declarations::WEBHOOK_COMPACTED_BYTES
            .handle([])
            .increment(u64::try_from(bytes).unwrap_or(0));
        if count < 256 {
            return Ok(std::time::Duration::from_secs(5));
        }
    }
    Ok(std::time::Duration::from_millis(50))
}

pub(in crate::gatekeeper) async fn sample_budget(pool: &PgPool) -> Result<(), sqlx::Error> {
    use crate::metrics::declarations;
    declarations::WEBHOOK_BUDGET_SAMPLE_OK.handle([]).set(0.0);
    let mut tx = begin(pool).await?;
    let budget: Option<(i64, i64)> = sqlx::query_as(
        "SELECT events,payload_bytes FROM social.livekit_webhook_budget WHERE singleton",
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let (count, bytes) = budget.unwrap_or_default();
    declarations::WEBHOOK_RECEIPTS
        .handle([])
        .set(crate::casts::i64_f64(count));
    declarations::WEBHOOK_RESERVED_BYTES
        .handle([])
        .set(crate::casts::i64_f64(bytes));
    declarations::WEBHOOK_BUDGET_SAMPLE_OK.handle([]).set(1.0);
    Ok(())
}

pub(in crate::gatekeeper) async fn ingress_end(
    state: &CommsState,
    receipt: &Receipt,
) -> Result<(), ApiError> {
    let Some(ingress) = receipt
        .event
        .ingress_id
        .as_deref()
        .filter(|id| !id.is_empty())
    else {
        return Ok(());
    };
    let saved = effect_payload(&state.pool, &receipt.event.id, "ingress_snapshot", true).await?;
    let Some(saved) = saved else { return Ok(()) };
    let versions: Vec<(Uuid, i64)> = decode(saved)?;
    let live = state
        .ingress()
        .is_ingress_streaming(ingress)
        .await
        .map_err(|_| ApiError::http(503, "Ingress observation unavailable"))?;
    let mut tx = begin(&state.pool).await?;
    lock_room(&mut tx, ingress).await?;
    ensure_owned_on(&mut tx, receipt).await?;
    let current:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_ingress WHERE ingress_id=$1 AND event_id=$2)")
        .bind(ingress).bind(&receipt.event.id).fetch_one(&mut *tx).await?;
    if current && live != Some(true) {
        for (id, version) in versions {
            sqlx::query("UPDATE social.scene_stream_access SET streaming=false,streaming_state_version=streaming_state_version+1 WHERE id=$1 AND active AND streaming_state_version=$2")
                .bind(id).bind(version).execute(&mut *tx).await?;
        }
    }
    sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true WHERE event_id=$1 AND effect='ingress_snapshot'")
        .bind(&receipt.event.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test assertions")]
mod tests {
    use super::*;
    use crate::gatekeeper::{CommsState, Settings};
    use crate::interfaces::test_support::{StubDirectory, StubPolicy, StubScenes};
    use std::sync::Arc;

    fn state(pool: PgPool) -> CommsState {
        CommsState::new(
            pool,
            crate::http::Outbound::for_tests(),
            Settings::for_tests(),
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(StubScenes::default()),
            Arc::new(crate::presence::Presence::new()),
            Arc::new(StubDirectory::default()),
        )
    }
    async fn observed_provider(
        raw: &Value,
        pause: bool,
    ) -> (String, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let mut participant = raw.get("participant").unwrap().clone();
        participant
            .as_object_mut()
            .unwrap()
            .insert("state".into(), serde_json::json!("ACTIVE"));
        inventory_provider(serde_json::json!({"participants":[participant]}), pause).await
    }
    async fn inventory_provider(
        inventory: Value,
        pause: bool,
    ) -> (String, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = entered.clone();
        let release = resume.clone();
        let app = axum::Router::new().route(
            "/twirp/livekit.RoomService/ListParticipants",
            axum::routing::post(move || {
                let inventory = inventory.clone();
                let seen = seen.clone();
                let release = release.clone();
                let reads = reads.clone();
                async move {
                    if pause && reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        seen.notify_one();
                        release.notified().await;
                    }
                    axum::Json(inventory)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, entered, resume)
    }
    async fn observes(state: &mut CommsState, raw: &Value) {
        let url = observed_provider(raw, false).await.0;
        state.settings.livekit_live_participants_api_url = Some(url.clone());
        state.livekit.api_url = url;
    }
    async fn replica(pool: &PgPool) -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .unwrap()
    }
    fn event(
        id: &str,
        room: &str,
        sid: &str,
        joined: bool,
        at: i64,
        reason: i64,
    ) -> ValidatedEvent {
        ValidatedEvent::parse(&serde_json::json!({"id":id,"event":if joined{"participant_joined"}else{"participant_left"},"createdAt":at,"room":{"name":room,"sid":"RM_test"},"participant":{"identity":"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","sid":sid,"disconnectReason":reason}})).unwrap()
    }
    fn raw_event(id: &str, room: &str, sid: &str, joined: bool, at: i64, reason: i64) -> Value {
        serde_json::json!({"id":id,"event":if joined{"participant_joined"}else{"participant_left"},"createdAt":at,"room":{"name":room,"sid":"RM_test"},"participant":{"identity":"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","sid":sid,"disconnectReason":reason}})
    }
    async fn post(state: Arc<CommsState>, raw: &Value) -> axum::http::StatusCode {
        use tower::ServiceExt;
        let body = serde_json::to_vec(raw).unwrap();
        let jwt = super::super::test_support::webhook_jwt(
            &body,
            &state.livekit.api_key,
            &state.livekit.api_secret,
        );
        crate::gatekeeper::webhook_router(state)
            .oneshot(
                axum::http::Request::post("/livekit-webhook")
                    .header("authorization", jwt)
                    .body(axum::body::Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }
    fn lobby_state(pool: PgPool) -> CommsState {
        let mut state = state(pool);
        let world = crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap();
        state.scenes = Arc::new(StubScenes {
            room: Ok(crate::rooms::ResolvedRoom {
                room: crate::rooms::worlds_service_world_room(&world),
                realm: crate::world_identity::RealmId::World(world),
                scene_id: None,
                deployment: None,
            }),
            scene: Ok(None),
        });
        state
    }
    async fn community(pool: &PgPool) -> String {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO social.communities(id,name,owner_address) VALUES($1,'webhook test','0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')").bind(id).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO social.community_voice_chat_users(community_id,address,is_moderator,status) VALUES($1,'0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',true,'not_connected')").bind(id).execute(pool).await.unwrap();
        crate::rooms::community_voice_chat_room_name(&crate::CommunityId::from_uuid(id))
    }

    #[tokio::test]
    async fn durable_session_rejects_old_leave_on_another_replica_for_every_reason() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let second = replica(&pool).await;
        let a = state(pool.clone());
        let b = state(second.clone());
        let room = community(&pool).await;
        let now = chrono::Utc::now().timestamp_millis();
        let join = event("current", &room, "PA_new", true, now, 0);
        admit(&a, &join, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        for reason in 0..=14 {
            let leave = event(
                &format!("old-{reason}"),
                &room,
                "PA_old",
                false,
                now + 1,
                reason,
            );
            admit(&b, &leave, crate::casts::unix_secs() + 300)
                .await
                .unwrap();
            let receipt = claim(&second, &leave.id).await.unwrap().unwrap();
            assert!(receipt.superseded);
            super::super::process_effects(&b, &receipt).await.unwrap();
        }
        let (status, sid): (String, Option<String>) = sqlx::query_as(
            "SELECT status,sid FROM social.community_voice_chat_users WHERE community_id=$1",
        )
        .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(status, "connected");
        assert_eq!(sid.as_deref(), Some("PA_new"));
        second.close().await;
        let restarted = state(replica(&pool).await);
        let leave = event("after-restart", &room, "PA_old", false, now + 2, 5);
        admit(&restarted, &leave, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        assert!(claim(&pool, &leave.id).await.unwrap().unwrap().superseded);
    }

    #[tokio::test]
    async fn queued_teardown_and_sql_finalization_do_not_delete_replacement_membership() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let a = state(pool.clone());
        let mut b = state(replica(&pool).await);
        let room = community(&pool).await;
        let now = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(
            &a,
            &event("old-join", &room, "PA_old", true, now, 0),
            deadline,
        )
        .await
        .unwrap();
        let leave = event("old-leave", &room, "PA_old", false, now + 1, 1);
        admit(&a, &leave, deadline).await.unwrap();
        let receipt = claim(&pool, &leave.id).await.unwrap().unwrap();
        observes(
            &mut b,
            &raw_event("new-join", &room, "PA_new", true, now + 2, 0),
        )
        .await;
        admit(
            &b,
            &event("new-join", &room, "PA_new", true, now + 2, 0),
            deadline,
        )
        .await
        .unwrap();
        // The fixture has no reachable DeleteRoom endpoint: a dispatched call fails.
        crate::gatekeeper::voice::apply_webhook_plan(&a, &receipt)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT sid FROM social.community_voice_chat_users WHERE community_id=$1"
            )
            .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_new"
        );
        assert!(
            start_effect(&pool, &receipt, "voice_delete", true)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn pending_work_survives_jwt_expiry_and_terminal_cleanup_keeps_ordering() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let state = state(pool.clone());
        let room = community(&pool).await;
        let now = chrono::Utc::now().timestamp_millis();
        let old_deadline = crate::casts::unix_secs() - 1;
        let pending = event("pending", &room, "PA_1", true, now, 0);
        admit(&state, &pending, old_deadline).await.unwrap();
        compact(&pool, None).await.unwrap();
        assert!(claim(&pool, &pending.id).await.unwrap().is_some());
        sqlx::query("UPDATE social.livekit_webhook_events SET completed=true,claim=NULL,claimed_until=NULL WHERE event_id=$1").bind(&pending.id).execute(&pool).await.unwrap();
        compact(&pool, None).await.unwrap();
        assert!(claim(&pool, &pending.id).await.unwrap().is_none());
        let leave = event("finished", &room, "PA_1", false, now + 1, 0);
        admit(&state, &leave, old_deadline).await.unwrap();
        let receipt = claim(&pool, &leave.id).await.unwrap().unwrap();
        release(&pool, &receipt, true).await.unwrap();
        compact(&pool, None).await.unwrap();
        // A newly authenticated same-SID join does not erase the retained leave.
        admit(&state, &pending, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        assert!(claim(&pool, &pending.id).await.unwrap().unwrap().superseded);
    }

    #[tokio::test]
    async fn physical_replacements_keep_one_current_fact_and_reject_displaced_replays() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let room = community(&pool).await;
        let mut s = state(pool.clone());
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        let old = event("old", &room, "PA_zzzz", true, at, 0);
        admit(&s, &old, deadline).await.unwrap();
        let newer = raw_event("new", &room, "PA_aaaa", true, at, 0);
        observes(&mut s, &newer).await;
        admit(&s, &ValidatedEvent::parse(&newer).unwrap(), deadline)
            .await
            .unwrap();
        let replay = event("old-replay", &room, "PA_zzzz", true, at, 0);
        admit(&s, &replay, deadline).await.unwrap();
        assert!(claim(&pool, &replay.id).await.unwrap().unwrap().superseded);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM social.livekit_webhook_sessions")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT participant_sid FROM social.livekit_webhook_sessions"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_aaaa"
        );
        let leave = event("left", &room, "PA_aaaa", false, at, 0);
        admit(&s, &leave, deadline).await.unwrap();
        // Current left tombstone wins even if a delayed provider view still
        // contains that same SID. Reconnection always needs a different SID.
        let repeat = event("repeat", &room, "PA_aaaa", true, at, 0);
        admit(&s, &repeat, deadline).await.unwrap();
        assert!(claim(&pool, &repeat.id).await.unwrap().unwrap().superseded);
    }
    #[tokio::test]
    async fn verified_routes_share_sessions_across_independent_single_connection_pools() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let a = Arc::new(state(pool.clone()));
        let b = Arc::new(state(replica(&pool).await));
        let room = community(&pool).await;
        let now = chrono::Utc::now().timestamp_millis();
        assert_eq!(
            post(a, &raw_event("joined", &room, "PA_current", true, now, 0)).await,
            axum::http::StatusCode::OK
        );
        for reason in 0..=14 {
            assert_eq!(
                post(
                    b.clone(),
                    &raw_event(
                        &format!("old-leave-{reason}"),
                        &room,
                        "PA_previous",
                        false,
                        now + 1,
                        reason
                    )
                )
                .await,
                axum::http::StatusCode::OK
            );
        }
        let row: (String, String) = sqlx::query_as(
            "SELECT status,sid FROM social.community_voice_chat_users WHERE community_id=$1",
        )
        .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row, ("connected".into(), "PA_current".into()));
    }

    #[tokio::test]
    async fn reserved_checkpoints_finish_at_full_budget_and_maximal_encoded_fact_fits() {
        use crate::protocol::bus::room_events::{MAX_BYTES, RoomEvent};
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let mut state = lobby_state(pool.clone());
        let room = "world-checkpoint.dcl.eth";
        let now = chrono::Utc::now().timestamp_millis();
        let e = event("reserved", room, "PA_reserved", true, now, 0);
        admit(&state, &e, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        let reserved: i64 = sqlx::query_scalar(
            "SELECT storage_bytes FROM social.livekit_webhook_events WHERE event_id=$1",
        )
        .bind(&e.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        // Reserve the remainder for other retained work without allocating a GiB fixture.
        sqlx::query("UPDATE social.livekit_webhook_budget SET payload_bytes=$1 WHERE singleton")
            .bind(PAYLOAD_CAPACITY)
            .execute(&pool)
            .await
            .unwrap();
        observes(
            &mut state,
            &raw_event("refused", room, "PA_next", true, now + 1, 0),
        )
        .await;
        assert_eq!(
            admit(
                &state,
                &event("refused", room, "PA_next", true, now + 1, 0),
                crate::casts::unix_secs() + 300
            )
            .await
            .unwrap_err()
            .message,
            "Webhook retention capacity reached"
        );
        let authority: String = sqlx::query_scalar(
            "SELECT participant_sid FROM social.livekit_webhook_sessions WHERE room=$1",
        )
        .bind(room)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            authority, "PA_reserved",
            "refused intake rolls back its session change"
        );
        assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_events WHERE event_id='refused')").fetch_one(&pool).await.unwrap());
        let fact = RoomEvent {
            room: "r".repeat(MAX_BYTES - 3),
            ..RoomEvent::default()
        };
        let bytes = fact.encode().unwrap();
        assert_eq!(bytes.len(), MAX_BYTES);
        let maximal = serde_json::json!([bytes, false]);
        let mut tx = begin(&pool).await.unwrap();
        put_effect(&mut tx, &e.id, "room_event", &maximal)
            .await
            .unwrap();
        for slot in [
            "metadata",
            "cast_guard",
            "cast_join",
            "cast_leave",
            "voice_delete",
            "voice_ranking",
            "room_handoff",
        ] {
            put_effect(&mut tx, &e.id, slot, &serde_json::json!({}))
                .await
                .unwrap();
        }
        let used:i64=sqlx::query_scalar("SELECT sum(octet_length(payload::text))::bigint FROM social.livekit_webhook_effects WHERE event_id=$1").bind(&e.id).fetch_one(&mut *tx).await.unwrap();
        assert!(
            used <= i64::try_from(DEFERRED_EFFECT_BYTES).unwrap(),
            "{used} > {DEFERRED_EFFECT_BYTES}"
        );
        tx.commit().await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT payload_bytes FROM social.livekit_webhook_budget WHERE singleton"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            PAYLOAD_CAPACITY
        );
        let receipt = claim(&pool, &e.id).await.unwrap().unwrap();
        for slot in ["metadata", "cast_join", "room_handoff"] {
            let attempt = start_effect(&pool, &receipt, slot, false)
                .await
                .unwrap()
                .unwrap();
            finish_effect(&pool, &e.id, slot, attempt).await.unwrap();
        }
        release(&pool, &receipt, true).await.unwrap();
        sqlx::query("UPDATE social.livekit_webhook_events SET retain_until=0 WHERE event_id=$1")
            .bind(&e.id)
            .execute(&pool)
            .await
            .unwrap();
        compact(&pool, None).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT payload_bytes FROM social.livekit_webhook_budget WHERE singleton"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            PAYLOAD_CAPACITY - reserved
        );
        assert!(claim(&pool, &e.id).await.unwrap().is_none());
    }

    async fn delayed_room_service() -> (
        String,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let arrival = entered.clone();
        let release = resume.clone();
        let app = axum::Router::new().route(
            "/twirp/livekit.RoomService/DeleteRoom",
            axum::routing::post(move || {
                let arrival = arrival.clone();
                let release = release.clone();
                async move {
                    arrival.notify_one();
                    release.notified().await;
                    axum::Json(serde_json::json!({}))
                }
            }),
        );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        (url, entered, resume, server)
    }

    #[tokio::test]
    async fn a_delayed_delete_response_cannot_remove_the_new_join_and_holds_no_checkout() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let (url, entered, resume, server) = delayed_room_service().await;
        let mut first = state(pool.clone());
        first.livekit.api_url = url;
        let first = Arc::new(first);
        let mut second = state(replica(&pool).await);
        let room = community(&pool).await;
        let now = chrono::Utc::now().timestamp_millis();
        assert_eq!(
            post(
                first.clone(),
                &raw_event("old-join", &room, "PA_old", true, now, 0)
            )
            .await,
            axum::http::StatusCode::OK
        );
        let leave = raw_event("old-leave", &room, "PA_old", false, now + 1, 1);
        let task = tokio::spawn({
            let first = first.clone();
            async move { post(first, &leave).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        // Same pool with one connection can serve SQL while DeleteRoom is blocked.
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(500),
                sqlx::query("SELECT 1").execute(&pool)
            )
            .await
            .unwrap()
            .is_ok()
        );
        observes(
            &mut second,
            &raw_event("new-join", &room, "PA_new", true, now + 2, 0),
        )
        .await;
        assert_eq!(
            post(
                Arc::new(second),
                &raw_event("new-join", &room, "PA_new", true, now + 2, 0)
            )
            .await,
            axum::http::StatusCode::OK
        );
        resume.notify_one();
        assert_eq!(task.await.unwrap(), axum::http::StatusCode::OK);
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT sid FROM social.community_voice_chat_users WHERE community_id=$1"
            )
            .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_new"
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_paused_worker_losing_its_claim_cannot_finalize_voice_sql() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let (url, entered, resume, server) = delayed_room_service().await;
        let mut s = state(pool.clone());
        s.livekit.api_url = url;
        let s = Arc::new(s);
        let room = community(&pool).await;
        let now = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(&s, &event("join", &room, "PA_same", true, now, 0), deadline)
            .await
            .unwrap();
        let leave = event("leave", &room, "PA_same", false, now + 1, 1);
        admit(&s, &leave, deadline).await.unwrap();
        let old = claim(&pool, &leave.id).await.unwrap().unwrap();
        let task = tokio::spawn({
            let s = s.clone();
            async move { crate::gatekeeper::voice::apply_webhook_plan(&s, &old).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        sqlx::query("UPDATE social.livekit_webhook_events SET claimed_until=clock_timestamp()-interval '1 second' WHERE event_id=$1").bind(&leave.id).execute(&pool).await.unwrap();
        let successor = claim(&pool, &leave.id).await.unwrap().unwrap();
        let attempt = start_effect(&pool, &successor, "voice_delete", true)
            .await
            .unwrap()
            .unwrap();
        resume.notify_one();
        assert_eq!(task.await.unwrap().unwrap_err().code, 503);
        let (saved,done):(Uuid,bool)=sqlx::query_as("SELECT attempt,completed FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='voice_delete'").bind(&leave.id).fetch_one(&pool).await.unwrap();
        assert_eq!(saved, attempt);
        assert!(!done);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM social.community_voice_chat_users WHERE community_id=$1"
            )
            .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
        server.abort();
    }

    async fn private_call(pool: &PgPool, a: &str, b: &str, status: &str) -> String {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES($1,$2,$3)")
            .bind(id).bind(a).bind(b).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO social.private_voice_chat_participants(call_id,address,status) VALUES($1,$2,$4),($1,$3,$4)")
            .bind(id).bind(a).bind(b).bind(status).execute(pool).await.unwrap();
        crate::rooms::private_voice_chat_room_name(&id)
    }

    #[tokio::test]
    async fn concurrent_private_joins_finalize_independently() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let first = state(pool.clone());
        let second = state(replica(&pool).await);
        let a = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let b = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let room = private_call(&pool, a, b, "not_connected").await;
        let at = chrono::Utc::now().timestamp_millis();
        let join_a = event("join-a", &room, "PA_a", true, at, 0);
        let mut raw_b = raw_event("join-b", &room, "PA_b", true, at + 1, 0);
        raw_b
            .get_mut("participant")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("identity".into(), serde_json::json!(b));
        let join_b = ValidatedEvent::parse(&raw_b).unwrap();
        admit(&first, &join_a, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        admit(&second, &join_b, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        let receipt_a = claim(&first.pool, &join_a.id).await.unwrap().unwrap();
        let receipt_b = claim(&second.pool, &join_b.id).await.unwrap().unwrap();
        crate::gatekeeper::voice::apply_webhook_plan(&first, &receipt_a)
            .await
            .unwrap();
        crate::gatekeeper::voice::apply_webhook_plan(&second, &receipt_b)
            .await
            .unwrap();
        let statuses:Vec<String>=sqlx::query_scalar("SELECT status FROM social.private_voice_chat_participants WHERE call_id=$1 ORDER BY address")
            .bind(crate::rooms::private_call_id_from_room_name(&room).unwrap()).fetch_all(&pool).await.unwrap();
        assert_eq!(statuses, ["connected", "connected"]);
    }

    #[tokio::test]
    async fn token_preparation_supersedes_the_immutable_leave_snapshot() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let s = state(pool.clone());
        let room = community(&pool).await;
        let id = crate::rooms::community_id_from_room_name(&room).unwrap();
        let at = chrono::Utc::now().timestamp_millis();
        admit(
            &s,
            &event("join", &room, "PA_old", true, at, 0),
            crate::casts::unix_secs() + 300,
        )
        .await
        .unwrap();
        let leave = event("leave", &room, "PA_old", false, at + 1, 1);
        admit(&s, &leave, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        let receipt = claim(&pool, &leave.id).await.unwrap().unwrap();
        s.voice_db
            .join_user_to_community_room(
                id,
                &"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .parse()
                    .unwrap(),
                true,
            )
            .await
            .unwrap();
        // No provider is listening. Replanning the old leave would dispatch a
        // deletion and fail, instead of preserving the new token's NULL SID.
        crate::gatekeeper::voice::apply_webhook_plan(&s, &receipt)
            .await
            .unwrap();
        let (status, sid): (String, Option<String>) = sqlx::query_as(
            "SELECT status,sid FROM social.community_voice_chat_users WHERE community_id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(status, "not_connected");
        assert_eq!(sid, None);
        let (completed,superseded):(bool,bool)=sqlx::query_as("SELECT completed,superseded FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='voice_plan'")
            .bind(&leave.id).fetch_one(&pool).await.unwrap();
        assert!(completed && superseded);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect LIKE 'voice_plan:%'")
            .bind(&leave.id).fetch_one(&pool).await.unwrap(),0);
    }

    #[tokio::test]
    async fn a_changed_previous_call_suppresses_teardown_but_not_the_wallet_transition() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let s = state(pool.clone());
        let other = state(replica(&pool).await);
        let a = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let b = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let c = "0xcccccccccccccccccccccccccccccccccccccccc";
        let old = private_call(&pool, a, b, "connected").await;
        let at = chrono::Utc::now().timestamp_millis();
        let initial = event("initial", &old, "PA_old", true, at, 0);
        admit(&s, &initial, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        let receipt = claim(&pool, &initial.id).await.unwrap().unwrap();
        crate::gatekeeper::voice::apply_webhook_plan(&s, &receipt)
            .await
            .unwrap();
        let new = private_call(&pool, a, c, "not_connected").await;
        let joined = event("new-call", &new, "PA_new", true, at + 1, 0);
        admit(&s, &joined, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        let receipt = claim(&pool, &joined.id).await.unwrap().unwrap();
        let mut raw = raw_event("other-reconnect", &old, "PA_b", true, at + 2, 0);
        raw.get_mut("participant")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("identity".into(), serde_json::json!(b));
        let reconnected = ValidatedEvent::parse(&raw).unwrap();
        admit(&other, &reconnected, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        let other_receipt = claim(&other.pool, &reconnected.id).await.unwrap().unwrap();
        crate::gatekeeper::voice::apply_webhook_plan(&other, &other_receipt)
            .await
            .unwrap();
        crate::gatekeeper::voice::apply_webhook_plan(&s, &receipt)
            .await
            .unwrap();
        let current:String=sqlx::query_scalar("SELECT status FROM social.private_voice_chat_participants WHERE call_id=$1 AND address=$2")
            .bind(crate::rooms::private_call_id_from_room_name(&new).unwrap()).bind(a).fetch_one(&pool).await.unwrap();
        assert_eq!(current, "connected");
        let previous:String=sqlx::query_scalar("SELECT status FROM social.private_voice_chat_participants WHERE call_id=$1 AND address=$2")
            .bind(crate::rooms::private_call_id_from_room_name(&old).unwrap()).bind(a).fetch_one(&pool).await.unwrap();
        assert_eq!(previous, "disconnected");
        let superseded:bool=sqlx::query_scalar("SELECT superseded FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='voice_delete'")
            .bind(&joined.id).fetch_one(&pool).await.unwrap();
        assert!(superseded);
    }

    struct RequiredReceivers {
        pool: PgPool,
        enabled: RoomEventReceivers,
        fail_first: std::sync::atomic::AtomicBool,
        fail_second: std::sync::atomic::AtomicBool,
    }
    #[async_trait::async_trait]
    impl crate::gatekeeper::events::RoomEventStore for RequiredReceivers {
        fn receivers(&self) -> RoomEventReceivers {
            self.enabled
        }

        async fn store_room_event(
            &self,
            event: &crate::protocol::bus::room_events::RoomEvent,
            receiver: RoomEventReceiver,
        ) -> anyhow::Result<()> {
            anyhow::ensure!(self.enabled.contains(receiver), "receiver disabled");
            let (consumer, fail) = match receiver {
                RoomEventReceiver::Badges => ("badge", &self.fail_first),
                RoomEventReceiver::Credits => ("credit", &self.fail_second),
            };
            if fail.swap(false, std::sync::atomic::Ordering::SeqCst) {
                anyhow::bail!("receiver unavailable");
            }
            sqlx::query("INSERT INTO public.webhook_receiver_test(consumer,event_id,session_id) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
                .bind(consumer).bind(&event.event_id).bind(&event.participant_sid).execute(&self.pool).await?;
            Ok(())
        }
    }
    fn receiver_set(
        pool: &PgPool,
        enabled: RoomEventReceivers,
        fail_first: bool,
        fail_second: bool,
    ) -> Arc<RequiredReceivers> {
        Arc::new(RequiredReceivers {
            pool: pool.clone(),
            enabled,
            fail_first: std::sync::atomic::AtomicBool::new(fail_first),
            fail_second: std::sync::atomic::AtomicBool::new(fail_second),
        })
    }
    async fn make_due(pool: &PgPool, id: &str) {
        sqlx::query(
            "UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id=$1",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }
    async fn receivers(pool: &PgPool, fail: bool) -> Arc<RequiredReceivers> {
        sqlx::query("CREATE TABLE public.webhook_receiver_test(consumer text,event_id text,session_id text,PRIMARY KEY(consumer,event_id))")
            .execute(pool).await.unwrap();
        receiver_set(pool, RoomEventReceivers::ALL, false, fail)
    }

    #[tokio::test]
    async fn superseded_guards_use_current_principal_policy_without_restoring_presenters() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let requests = Arc::new(parking_lot::Mutex::new(Vec::<Value>::new()));
        let captured = requests.clone();
        let app = axum::Router::new()
            .route(
                "/twirp/livekit.RoomService/ListParticipants",
                axum::routing::post(|| async {
                    axum::Json(serde_json::json!({"participants":[]}))
                }),
            )
            .route(
                "/twirp/livekit.RoomService/RemoveParticipant",
                axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                    let captured = captured.clone();
                    async move {
                        captured.lock().push(body);
                        axum::Json(serde_json::json!({}))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut worker = state(pool.clone());
        worker.livekit.api_url = url.clone();
        worker.settings.livekit_live_participants_api_url = Some(url);
        let worker = Arc::new(worker);
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        let wallet = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        for publisher in [true, false] {
            let room = if publisher {
                "publisher-room"
            } else {
                "watcher-room"
            };
            let credential = Uuid::new_v4();
            let identity = if publisher {
                format!("stream:place:{credential}:{}", Uuid::new_v4())
            } else {
                format!("watch:{}", Uuid::new_v4())
            };
            let mut current = raw_event(
                &format!("current-{publisher}"),
                room,
                "PA_current",
                true,
                at,
                0,
            );
            let participant = current
                .get_mut("participant")
                .unwrap()
                .as_object_mut()
                .unwrap();
            participant.insert("identity".into(), serde_json::json!(identity));
            if !publisher {
                participant.insert(
                    "attributes".into(),
                    serde_json::json!({"dcl.castWatcher":wallet}),
                );
            }
            admit(&worker, &ValidatedEvent::parse(&current).unwrap(), deadline)
                .await
                .unwrap();
            if !publisher {
                sqlx::query("INSERT INTO social.user_bans(banned_address,banned_by,reason) VALUES($1,$1,'test')").bind(wallet).execute(&pool).await.unwrap();
            }
            let mut historical = current.clone();
            historical.as_object_mut().unwrap().insert(
                "id".into(),
                serde_json::json!(format!("denied-{publisher}")),
            );
            historical
                .get_mut("participant")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("sid".into(), serde_json::json!("PA_history"));
            assert_eq!(
                post(worker.clone(), &historical).await,
                axum::http::StatusCode::OK
            );
            assert_eq!(
                requests.lock().last().unwrap(),
                &serde_json::json!({"room":room,"identity":identity})
            );
            if publisher {
                sqlx::query("INSERT INTO social.scene_stream_access(id,place_id,streaming_url,streaming_key,ingress_id,room_id,generated_by,expiration_time,active) VALUES($1,'place','rtmp://ingress.example/live','test','IN_test',$2,$3,timezone('UTC',now())+interval '1 day',true)")
                    .bind(credential).bind(room).bind(wallet).execute(&pool).await.unwrap();
            } else {
                sqlx::query("UPDATE social.user_bans SET lifted_at=timezone('UTC',now()),lifted_by=$1 WHERE banned_address=$1").bind(wallet).execute(&pool).await.unwrap();
            }
            let count = requests.lock().len();
            historical.as_object_mut().unwrap().insert(
                "id".into(),
                serde_json::json!(format!("allowed-{publisher}")),
            );
            assert_eq!(
                post(worker.clone(), &historical).await,
                axum::http::StatusCode::OK
            );
            assert_eq!(
                requests.lock().len(),
                count,
                "authorized replacement must survive the historical join"
            );
        }
        assert_eq!(requests.lock().len(), 2);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM social.livekit_webhook_effects WHERE effect='cast_guard' AND completed").fetch_one(&pool).await.unwrap(),4);
        assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_effects WHERE effect IN ('cast_join','voice_plan','metadata'))").fetch_one(&pool).await.unwrap());
        server.abort();
    }

    #[tokio::test]
    async fn departed_short_session_delivers_both_facts_without_replacing_authority() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let store = receivers(&pool, false).await;
        let room = crate::rooms::worlds_service_world_room(
            &crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap(),
        );
        let mut worker = lobby_state(pool.clone()).with_room_event_store(store.clone());
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(
            &worker,
            &event("current", &room, "PA_current", true, at, 0),
            deadline,
        )
        .await
        .unwrap();
        let before: (String, String, bool) = sqlx::query_as(
            "SELECT participant_sid,event_id,left_room FROM social.livekit_webhook_sessions",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let url = inventory_provider(serde_json::json!({"participants":[]}), false)
            .await
            .0;
        worker.settings.livekit_live_participants_api_url = Some(url.clone());
        worker.livekit.api_url = url;
        let join = event("short-join", &room, "PA_short", true, at, 0);
        admit(&worker, &join, deadline).await.unwrap();
        let leave = event("short-leave", &room, "PA_short", false, at, 0);
        admit(&worker, &leave, deadline).await.unwrap();
        drop(worker);
        let recovered = lobby_state(replica(&pool).await).with_room_event_store(store);
        for id in [&join.id, &leave.id] {
            super::super::process_event(&recovered, id).await.unwrap();
            super::super::process_event(&recovered, id).await.unwrap();
        }
        let after: (String, String, bool) = sqlx::query_as(
            "SELECT participant_sid,event_id,left_room FROM social.livekit_webhook_sessions",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(before, after);
        let facts: Vec<(String,i64)> = sqlx::query_as("SELECT event_id,count(*) FROM public.webhook_receiver_test GROUP BY event_id ORDER BY event_id").fetch_all(&pool).await.unwrap();
        assert_eq!(
            facts,
            vec![("short-join".into(), 2), ("short-leave".into(), 2)]
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM social.livekit_webhook_events WHERE event_id LIKE 'short-%' AND superseded AND session IS NULL AND completed AND required_receivers=accepted_receivers").fetch_one(&pool).await.unwrap(),2);
        assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_effects WHERE event_id LIKE 'short-%' AND effect IN ('cast_join','voice_plan','metadata'))").fetch_one(&pool).await.unwrap());
    }

    #[tokio::test]
    async fn unknown_or_ambiguous_live_entries_never_become_absence() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let room = community(&pool).await;
        let mut worker = state(pool.clone());
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(
            &worker,
            &event("current", &room, "PA_current", true, at, 0),
            deadline,
        )
        .await
        .unwrap();
        let raw = raw_event("candidate", &room, "PA_candidate", true, at, 0);
        let candidate = ValidatedEvent::parse(&raw).unwrap();
        let participant = raw.get("participant").unwrap().clone();
        let mut joined = participant.clone();
        joined
            .as_object_mut()
            .unwrap()
            .insert("state".into(), serde_json::json!("JOINED"));
        let mut uppercase = participant.clone();
        let uppercase_fields = uppercase.as_object_mut().unwrap();
        uppercase_fields.insert(
            "identity".into(),
            serde_json::json!("0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        );
        uppercase_fields.insert("sid".into(), serde_json::json!("PA_other"));
        uppercase_fields.insert("state".into(), serde_json::json!("ACTIVE"));
        for inventory in [
            serde_json::json!({"participants":[participant.clone()]}),
            serde_json::json!({"participants":[joined]}),
            serde_json::json!({"participants":[participant,uppercase]}),
            serde_json::json!({"participants":null}),
        ] {
            let url = inventory_provider(inventory, false).await.0;
            worker.settings.livekit_live_participants_api_url = Some(url.clone());
            worker.livekit.api_url = url;
            assert_eq!(
                admit(&worker, &candidate, deadline).await.unwrap_err().code,
                503
            );
        }
        assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_events WHERE event_id='candidate')").fetch_one(&pool).await.unwrap());
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT participant_sid FROM social.livekit_webhook_sessions"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_current"
        );
    }

    #[tokio::test]
    async fn retries_persist_backoff_reject_http_bypass_and_fence_stale_owners() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let worker = state(pool.clone());
        let raw = serde_json::json!({"id":"retry", "event":"room_finished", "room":{"name":"retry-room","sid":"RM_retry"},"createdAt":1});
        let event = ValidatedEvent::parse(&raw).unwrap();
        admit(&worker, &event, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        for (attempt, seconds) in [
            (1, 5),
            (2, 10),
            (3, 20),
            (4, 40),
            (5, 80),
            (6, 160),
            (7, 300),
            (8, 300),
        ] {
            make_due(&pool, "retry").await;
            let owned = claim(&pool, "retry").await.unwrap().unwrap();
            assert_eq!(
                sqlx::query_scalar::<_, i32>(
                    "SELECT attempts FROM social.livekit_webhook_events WHERE event_id='retry'"
                )
                .fetch_one(&pool)
                .await
                .unwrap(),
                attempt
            );
            let before: chrono::DateTime<chrono::Utc> =
                sqlx::query_scalar("SELECT clock_timestamp()")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            release(&pool, &owned, false).await.unwrap();
            let bounded: bool=sqlx::query_scalar("SELECT retry_at BETWEEN $2+make_interval(secs=>$1) AND clock_timestamp()+make_interval(secs=>$1) FROM social.livekit_webhook_events WHERE event_id='retry'").bind(seconds).bind(before).fetch_one(&pool).await.unwrap();
            assert!(bounded);
            // Admission of another authenticated delivery cannot reset the retry deadline.
            admit(&worker, &event, crate::casts::unix_secs() + 300)
                .await
                .unwrap();
            assert!(claim(&pool, "retry").await.unwrap().is_none());
        }
        assert_eq!(
            post(Arc::new(worker), &raw).await,
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        make_due(&pool, "retry").await;
        let old = claim(&pool, "retry").await.unwrap().unwrap();
        sqlx::query("UPDATE social.livekit_webhook_events SET claimed_until=clock_timestamp()-interval '1 second',attempts=2147483647 WHERE event_id='retry'").execute(&pool).await.unwrap();
        let next = claim(&replica(&pool).await, "retry")
            .await
            .unwrap()
            .unwrap();
        release(&pool, &old, true).await.unwrap();
        let row:(i32,bool,Option<Uuid>)=sqlx::query_as("SELECT attempts,completed,claim FROM social.livekit_webhook_events WHERE event_id='retry'").fetch_one(&pool).await.unwrap();
        assert_eq!(row, (i32::MAX, false, Some(next.claim)));
        release(&pool, &next, true).await.unwrap();
        assert!(claim(&pool, "retry").await.unwrap().unwrap().completed);
    }

    #[tokio::test]
    async fn webhook_compaction_has_one_owner_and_survives_with_only_a_reader() {
        use crate::gatekeeper::{WEBHOOK_COMPACTION_JOB, standby_cleanup_jobs, webhook};
        use crate::jobs::{JobState, Jobs, LeaseSettings};
        use std::time::Duration;

        let Some(pool) = crate::db::scratch::isolated_pool(6).await else {
            return;
        };
        let settings = LeaseSettings::from_millis(Uuid::new_v4().to_string(), 3000, 3000).unwrap();
        let state = Arc::new(state(pool.clone()));
        let jobs = |fleet| {
            Jobs::with_leases(pool.clone(), settings.clone())
                .with_fleet_jobs(fleet)
                .with_standby_jobs(standby_cleanup_jobs(false))
                .with_first_pass_now(true)
        };
        async fn wait_for(predicate: impl Fn() -> bool) {
            tokio::time::timeout(Duration::from_secs(15), async {
                while !predicate() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
        }
        fn ran(jobs: &Jobs, name: &str) -> bool {
            jobs.report()
                .iter()
                .any(|r| r.name == name && r.passes > 0 && r.last_error.is_none())
        }

        let writer = jobs(true);
        webhook::spawn_recovery(&state, &writer);
        wait_for(|| ran(&writer, WEBHOOK_COMPACTION_JOB)).await;
        let reader = jobs(false);
        webhook::spawn_recovery(&state, &reader);
        wait_for(|| {
            reader.report().iter().any(|r| {
                r.name == WEBHOOK_COMPACTION_JOB && r.state == JobState::Standby && r.passes == 0
            }) && ran(&reader, "comms-webhook-budget-sample")
                && ran(&reader, "comms-webhook-recovery")
        })
        .await;
        assert!(writer.shutdown(Duration::from_secs(5)).await.is_empty());
        wait_for(|| ran(&reader, WEBHOOK_COMPACTION_JOB)).await;
        assert!(reader.shutdown(Duration::from_secs(5)).await.is_empty());

        // Without leases even a fleet-disabled process still runs all three jobs.
        // A failed local sample must remain visible independently of retention.
        sqlx::query("ALTER TABLE social.livekit_webhook_budget RENAME TO unavailable_budget")
            .execute(&pool)
            .await
            .unwrap();
        let unleased = Jobs::new().with_fleet_jobs(false).with_first_pass_now(true);
        webhook::spawn_recovery(&state, &unleased);
        wait_for(|| {
            ran(&unleased, WEBHOOK_COMPACTION_JOB)
                && ran(&unleased, "comms-webhook-recovery")
                && unleased
                    .report()
                    .iter()
                    .any(|r| r.name == "comms-webhook-budget-sample" && r.last_error.is_some())
        })
        .await;
        assert!(unleased.shutdown(Duration::from_secs(5)).await.is_empty());
    }

    #[tokio::test]
    async fn idle_compaction_leaves_the_admission_budget_row_untouched() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let inserted: String = sqlx::query_scalar(
            "INSERT INTO social.livekit_webhook_budget(singleton) VALUES(true) RETURNING ctid::text",
        ).fetch_one(&pool).await.unwrap();
        // A stable cutoff lets an idle pass stop before the first unexpired row.
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan=off")
            .execute(&mut *tx)
            .await
            .unwrap();
        let plan: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {COMPACT_SQL}")))
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert!(
            plan.iter()
                .any(|line| line.contains("Index Cond:") && line.contains("retain_until")),
            "{plan:?}"
        );
        tx.rollback().await.unwrap();
        assert_eq!(
            compact_pass(&pool, None).await.unwrap(),
            std::time::Duration::from_secs(5)
        );
        assert_eq!(compact(&pool, None).await.unwrap(), (0, 0));
        let retained: String = sqlx::query_scalar(
            "SELECT ctid::text FROM social.livekit_webhook_budget WHERE singleton",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(inserted, retained);
    }

    #[tokio::test]
    async fn compaction_is_bounded_and_releases_only_expired_completed_reservations() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::query("INSERT INTO social.livekit_webhook_budget(singleton,events,payload_bytes) VALUES(true,1102,110200)").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO social.livekit_webhook_events(event_id,payload,superseded,completed,retain_until,storage_bytes) SELECT 'expired-'||n,'{}',false,true,0,100 FROM generate_series(1,1100) n").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO social.livekit_webhook_events(event_id,payload,superseded,completed,retain_until,storage_bytes) VALUES('pending','{}',false,false,0,100),('unexpired','{}',false,true,9223372036854775807,100)").execute(&pool).await.unwrap();
        let started = std::time::Instant::now();
        assert_eq!(
            compact_pass(&pool, None).await.unwrap(),
            std::time::Duration::from_millis(50)
        );
        eprintln!(
            "webhook compaction fixture: 1024 of 1100 eligible receipts, {:?}",
            started.elapsed()
        );
        assert_eq!(
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT events,payload_bytes FROM social.livekit_webhook_budget"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            (78, 7800)
        );
        // Another recovery replica can compact while a receipt's work is held.
        let mut held = pool.begin().await.unwrap();
        sqlx::query("SELECT event_id FROM social.livekit_webhook_events WHERE event_id='pending' FOR UPDATE").execute(&mut *held).await.unwrap();
        let other = replica(&pool).await;
        let (left, right) = tokio::join!(compact(&pool, None), compact(&other, None));
        let (left, right) = (left.unwrap(), right.unwrap());
        assert_eq!((left.0 + right.0, left.1 + right.1), (76, 7600));
        held.rollback().await.unwrap();
        assert_eq!(
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT events,payload_bytes FROM social.livekit_webhook_budget"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            (2, 200)
        );
    }

    #[tokio::test]
    async fn nonparticipant_reserves_only_checkpoint_envelopes() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let worker = state(pool.clone());
        let event=ValidatedEvent::parse(&serde_json::json!({"id":"room-start", "event":"room_started", "room":{"name":"room","sid":"RM_room"},"createdAt":1})).unwrap();
        admit(&worker, &event, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT storage_bytes-octet_length(payload::text) FROM social.livekit_webhook_events WHERE event_id='room-start'").fetch_one(&pool).await.unwrap(),64);
        let mut tx = begin(&pool).await.unwrap();
        put_effect(&mut tx, &event.id, "metadata", &serde_json::json!({}))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let reserved: i64 = sqlx::query_scalar(
            "SELECT storage_bytes FROM social.livekit_webhook_events WHERE event_id='room-start'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE social.livekit_webhook_budget SET payload_bytes=$1")
            .bind(PAYLOAD_CAPACITY - reserved)
            .execute(&pool)
            .await
            .unwrap();
        let another=ValidatedEvent::parse(&serde_json::json!({"id":"room-other", "event":"room_started", "room":{"name":"room","sid":"RM_room"},"createdAt":1})).unwrap();
        admit(&worker, &another, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT payload_bytes FROM social.livekit_webhook_budget")
                .fetch_one(&pool)
                .await
                .unwrap(),
            PAYLOAD_CAPACITY
        );
        let participant = super::super::ValidatedEvent::parse(&raw_event(
            "participant-full",
            "new-room",
            "PA_refused",
            true,
            1,
            0,
        ))
        .unwrap();
        assert_eq!(
            admit(&worker, &participant, crate::casts::unix_secs() + 300)
                .await
                .unwrap_err()
                .message,
            "Webhook retention capacity reached"
        );
        assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_sessions WHERE room='new-room') OR EXISTS(SELECT 1 FROM social.livekit_webhook_rooms WHERE room='new-room') OR EXISTS(SELECT 1 FROM social.livekit_webhook_events WHERE event_id='participant-full')").fetch_one(&pool).await.unwrap());
        assert_eq!(
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT events,payload_bytes FROM social.livekit_webhook_budget"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            (2, PAYLOAD_CAPACITY)
        );
    }

    #[tokio::test]
    async fn admitted_receivers_survive_none_and_complementary_replica_configuration() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        receivers(&pool, false).await;
        let room = crate::rooms::worlds_service_world_room(
            &crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap(),
        );
        for (n, initial) in [
            RoomEventReceivers::ALL,
            RoomEventReceivers::BADGES,
            RoomEventReceivers::CREDITS,
            RoomEventReceivers::default(),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("receivers-{n}");
            let raw = raw_event(
                &id,
                &room,
                &format!("PA_{n}"),
                true,
                chrono::Utc::now().timestamp_millis(),
                0,
            );
            let event = ValidatedEvent::parse(&raw).unwrap();
            let mut first = lobby_state(replica(&pool).await)
                .with_room_event_store(receiver_set(&pool, initial, false, false));
            observes(&mut first, &raw).await;
            admit(&first, &event, crate::casts::unix_secs() + 300)
                .await
                .unwrap();
            // Restart before the first effect; a changed configuration cannot replace the obligation.
            let none = lobby_state(replica(&pool).await);
            admit(&none, &event, crate::casts::unix_secs() + 300)
                .await
                .unwrap();
            let result = super::super::process_event(&none, &id).await;
            assert_eq!(result.is_ok(), initial == RoomEventReceivers::default());
            let required: i16 = sqlx::query_scalar(
                "SELECT required_receivers FROM social.livekit_webhook_events WHERE event_id=$1",
            )
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(required, initial.bits());
            let badges = lobby_state(replica(&pool).await).with_room_event_store(receiver_set(
                &pool,
                RoomEventReceivers::BADGES,
                false,
                false,
            ));
            make_due(&pool, &id).await;
            let first_attempt = super::super::process_event(&badges, &id).await;
            assert_eq!(first_attempt.is_ok(), !initial.credits);
            let credits = lobby_state(replica(&pool).await).with_room_event_store(receiver_set(
                &pool,
                RoomEventReceivers::CREDITS,
                false,
                false,
            ));
            make_due(&pool, &id).await;
            super::super::process_event(&credits, &id).await.unwrap();
            let all = lobby_state(replica(&pool).await).with_room_event_store(receiver_set(
                &pool,
                RoomEventReceivers::ALL,
                false,
                false,
            ));
            super::super::process_event(&all, &id).await.unwrap();
            let actual:Vec<String>=sqlx::query_scalar("SELECT consumer FROM public.webhook_receiver_test WHERE event_id=$1 ORDER BY consumer").bind(&id).fetch_all(&pool).await.unwrap();
            let expected: Vec<&str> = initial
                .iter()
                .map(|r| match r {
                    RoomEventReceiver::Badges => "badge",
                    RoomEventReceiver::Credits => "credit",
                })
                .collect();
            assert_eq!(
                actual, expected,
                "newly enabled receivers acquire no retrospective obligation"
            );
            let progress:(i16,i16,bool)=sqlx::query_as("SELECT required_receivers,accepted_receivers,completed FROM social.livekit_webhook_events WHERE event_id=$1").bind(&id).fetch_one(&pool).await.unwrap();
            assert_eq!(progress, (initial.bits(), initial.bits(), true));
        }
    }

    #[tokio::test]
    async fn an_unavailable_first_receiver_does_not_block_the_other_receivers_progress() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        receivers(&pool, false).await;
        let store = receiver_set(&pool, RoomEventReceivers::ALL, true, false);
        let first = Arc::new(lobby_state(pool.clone()).with_room_event_store(store));
        let room = crate::rooms::worlds_service_world_room(
            &crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap(),
        );
        let raw = raw_event(
            "first-failed",
            &room,
            "PA_fact",
            true,
            chrono::Utc::now().timestamp_millis(),
            0,
        );
        assert_eq!(
            post(first, &raw).await,
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        let accepted:i16=sqlx::query_scalar("SELECT accepted_receivers FROM social.livekit_webhook_events WHERE event_id='first-failed'").fetch_one(&pool).await.unwrap();
        assert_eq!(accepted, RoomEventReceivers::CREDITS.bits());
        let badges = lobby_state(replica(&pool).await).with_room_event_store(receiver_set(
            &pool,
            RoomEventReceivers::BADGES,
            false,
            false,
        ));
        make_due(&pool, "first-failed").await;
        super::super::process_event(&badges, "first-failed")
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.webhook_receiver_test")
                .fetch_one(&pool)
                .await
                .unwrap(),
            2
        );
    }

    #[tokio::test]
    async fn a_saved_no_fact_disposition_does_not_fabricate_receiver_acceptance() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let store = receivers(&pool, false).await;
        let first = Arc::new(lobby_state(pool.clone()).with_room_event_store(store));
        let raw = raw_event(
            "no-fact",
            "unrecognized-room",
            "PA_fact",
            true,
            chrono::Utc::now().timestamp_millis(),
            0,
        );
        assert_eq!(post(first, &raw).await, axum::http::StatusCode::OK);
        let progress: (i16, i16, bool) = sqlx::query_as(
            "SELECT required_receivers,accepted_receivers,completed FROM social.livekit_webhook_events WHERE event_id='no-fact'",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(progress, (RoomEventReceivers::ALL.bits(), 0, true));
        let saved: Value = sqlx::query_scalar(
            "SELECT payload FROM social.livekit_webhook_effects WHERE event_id='no-fact' AND effect='room_event'",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(saved, serde_json::json!([[], false]));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.webhook_receiver_test",)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn receiver_masks_reject_unknown_bits_and_acceptance_outside_admission() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let state = lobby_state(pool.clone()).with_room_event_store(receivers(&pool, false).await);
        let room = crate::rooms::worlds_service_world_room(
            &crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap(),
        );
        admit(
            &state,
            &event("mask", &room, "PA_fact", true, 100, 0),
            crate::casts::unix_secs() + 300,
        )
        .await
        .unwrap();
        for (required, accepted) in [(-1_i16, 0_i16), (4, 0), (3, -1), (3, 4), (1, 2), (0, 1)] {
            let error = sqlx::query("UPDATE social.livekit_webhook_events SET required_receivers=$1,accepted_receivers=$2 WHERE event_id='mask'")
                .bind(required).bind(accepted).execute(&pool).await.unwrap_err();
            assert_eq!(
                error.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("23514")
            );
        }
        for (required, accepted) in [(0_i16, 0_i16), (1, 1), (2, 2), (3, 1), (3, 2), (3, 3)] {
            sqlx::query("UPDATE social.livekit_webhook_events SET required_receivers=$1,accepted_receivers=$2 WHERE event_id='mask'")
                .bind(required).bind(accepted).execute(&pool).await.unwrap();
        }
    }

    struct PausedReceiver {
        inner: Arc<RequiredReceivers>,
        entered: Arc<tokio::sync::Notify>,
        resume: Arc<tokio::sync::Notify>,
    }
    #[async_trait::async_trait]
    impl crate::gatekeeper::events::RoomEventStore for PausedReceiver {
        fn receivers(&self) -> RoomEventReceivers {
            self.inner.enabled
        }
        async fn store_room_event(
            &self,
            event: &crate::protocol::bus::room_events::RoomEvent,
            receiver: RoomEventReceiver,
        ) -> anyhow::Result<()> {
            crate::gatekeeper::events::RoomEventStore::store_room_event(
                self.inner.as_ref(),
                event,
                receiver,
            )
            .await?;
            self.entered.notify_one();
            self.resume.notified().await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn receiver_acceptance_after_claim_loss_cannot_ack_and_retries_the_same_fact() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        receivers(&pool, false).await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let store = receiver_set(&pool, RoomEventReceivers::BADGES, false, false);
        let first = Arc::new(lobby_state(pool.clone()).with_room_event_store(Arc::new(
            PausedReceiver {
                inner: store.clone(),
                entered: entered.clone(),
                resume: resume.clone(),
            },
        )));
        let room = crate::rooms::worlds_service_world_room(
            &crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap(),
        );
        let raw = raw_event(
            "lost-receiver-claim",
            &room,
            "PA_fact",
            true,
            chrono::Utc::now().timestamp_millis(),
            0,
        );
        let worker = tokio::spawn(async move { post(first, &raw).await });
        entered.notified().await;
        // The owner has committed and released its only connection, but the worker lost its claim.
        sqlx::query("UPDATE social.livekit_webhook_events SET claim=$1,claimed_until=now()-interval '1 second' WHERE event_id='lost-receiver-claim'").bind(Uuid::new_v4()).execute(&pool).await.unwrap();
        resume.notify_one();
        assert_eq!(
            worker.await.unwrap(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        let before:(i16,bool)=sqlx::query_as("SELECT accepted_receivers,completed FROM social.livekit_webhook_events WHERE event_id='lost-receiver-claim'").fetch_one(&pool).await.unwrap();
        assert_eq!(before, (0, false));
        let restarted = lobby_state(replica(&pool).await).with_room_event_store(store);
        super::super::process_event(&restarted, "lost-receiver-claim")
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.webhook_receiver_test")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn admitted_handoff_recovers_after_partial_consumption_expiry_restart_and_full_budget() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let store = receivers(&pool, true).await;
        let first = Arc::new(lobby_state(pool.clone()).with_room_event_store(store.clone()));
        let room = crate::rooms::worlds_service_world_room(
            &crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap(),
        );
        let raw = raw_event(
            "handoff",
            &room,
            "PA_fact",
            true,
            chrono::Utc::now().timestamp_millis(),
            0,
        );
        assert_eq!(
            post(first.clone(), &raw).await,
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        let before:Value=sqlx::query_scalar("SELECT payload FROM social.livekit_webhook_effects WHERE event_id='handoff' AND effect='room_event'").fetch_one(&pool).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.webhook_receiver_test")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        sqlx::query("UPDATE social.livekit_webhook_events SET retain_until=0,retry_at=now() WHERE event_id='handoff'").execute(&pool).await.unwrap();
        sqlx::query("UPDATE social.livekit_webhook_budget SET payload_bytes=$1")
            .bind(PAYLOAD_CAPACITY)
            .execute(&pool)
            .await
            .unwrap();
        drop(first);
        let restarted = lobby_state(replica(&pool).await).with_room_event_store(store);
        compact(&restarted.pool, None).await.unwrap();
        let claimed = claim_due(&restarted.pool).await.unwrap().unwrap();
        assert_eq!(claimed.event.id, "handoff");
        // This is the recovery worker's production path: no new JWT or provider
        // redelivery, using an independent one-connection replica after expiry.
        super::super::process_receipt(&restarted, &claimed)
            .await
            .unwrap();
        let after:Value=sqlx::query_scalar("SELECT payload FROM social.livekit_webhook_effects WHERE event_id='handoff' AND effect='room_event'").fetch_one(&pool).await.unwrap();
        assert_eq!(before, after);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.webhook_receiver_test WHERE event_id='handoff' AND session_id='PA_fact'").fetch_one(&pool).await.unwrap(),2);
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT completed FROM social.livekit_webhook_events WHERE event_id='handoff'"
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT payload_bytes FROM social.livekit_webhook_budget")
                .fetch_one(&pool)
                .await
                .unwrap(),
            PAYLOAD_CAPACITY
        );
    }

    #[tokio::test]
    async fn failed_handoff_checkpoint_retries_the_same_receivers_and_fact() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let store = receivers(&pool, false).await;
        sqlx::raw_sql("CREATE FUNCTION public.fail_handoff_test() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.effect='room_handoff' AND NEW.completed THEN RAISE EXCEPTION 'checkpoint unavailable'; END IF; RETURN NEW; END $$; CREATE TRIGGER fail_handoff_test BEFORE UPDATE ON social.livekit_webhook_effects FOR EACH ROW EXECUTE FUNCTION public.fail_handoff_test();").execute(&pool).await.unwrap();
        let first = Arc::new(lobby_state(pool.clone()).with_room_event_store(store.clone()));
        let room = crate::rooms::worlds_service_world_room(
            &crate::world_identity::WorldName::parse("checkpoint.dcl.eth").unwrap(),
        );
        let raw = raw_event(
            "checkpoint",
            &room,
            "PA_fact",
            true,
            chrono::Utc::now().timestamp_millis(),
            0,
        );
        assert_eq!(
            post(first, &raw).await,
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.webhook_receiver_test")
                .fetch_one(&pool)
                .await
                .unwrap(),
            2
        );
        sqlx::query("DROP TRIGGER fail_handoff_test ON social.livekit_webhook_effects")
            .execute(&pool)
            .await
            .unwrap();
        let restarted = lobby_state(replica(&pool).await).with_room_event_store(store);
        make_due(&pool, "checkpoint").await;
        super::super::process_event(&restarted, "checkpoint")
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.webhook_receiver_test")
                .fetch_one(&pool)
                .await
                .unwrap(),
            2
        );
        let attempts:i64=sqlx::query_scalar("SELECT attempts FROM social.livekit_webhook_effects WHERE event_id='checkpoint' AND effect='room_handoff'").fetch_one(&pool).await.unwrap();
        assert_eq!(attempts, 2);
    }

    #[tokio::test]
    async fn fresh_auth_for_the_same_sid_after_receipt_expiry_cannot_repeat_join_effects() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let first = Arc::new(state(pool.clone()));
        let room = community(&pool).await;
        let id = crate::rooms::community_id_from_room_name(&room).unwrap();
        let at = chrono::Utc::now().timestamp_millis();
        let joined = raw_event("original-join", &room, "PA_same", true, at, 0);
        assert_eq!(post(first, &joined).await, axum::http::StatusCode::OK);
        let version:Uuid=sqlx::query_scalar("UPDATE social.community_voice_chat_users SET status='disconnected' WHERE community_id=$1 RETURNING webhook_version")
            .bind(id).fetch_one(&pool).await.unwrap();
        sqlx::query("UPDATE social.livekit_webhook_events SET retain_until=0 WHERE event_id='original-join'").execute(&pool).await.unwrap();
        compact(&pool, None).await.unwrap();
        let restarted = Arc::new(state(replica(&pool).await));
        assert_eq!(
            post(restarted.clone(), &joined).await,
            axum::http::StatusCode::OK
        );
        let after:(String,Uuid)=sqlx::query_as("SELECT status,webhook_version FROM social.community_voice_chat_users WHERE community_id=$1")
            .bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(after, ("disconnected".into(), version));
        assert!(sqlx::query_scalar::<_,bool>("SELECT superseded FROM social.livekit_webhook_events WHERE event_id='original-join'").fetch_one(&pool).await.unwrap());
        let mut replacement = state(replica(&pool).await);
        observes(
            &mut replacement,
            &raw_event("reconnect", &room, "PA_reconnected", true, at + 1, 0),
        )
        .await;
        assert_eq!(
            post(
                Arc::new(replacement),
                &raw_event("reconnect", &room, "PA_reconnected", true, at + 1, 0)
            )
            .await,
            axum::http::StatusCode::OK
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT status FROM social.community_voice_chat_users WHERE community_id=$1"
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap(),
            "connected"
        );
    }

    #[tokio::test]
    async fn room_lock_timeout_refuses_intake_without_local_fallback() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let room = community(&pool).await;
        let second = Arc::new(state(replica(&pool).await));
        let mut held = pool.begin().await.unwrap();
        lock_room(&mut held, &room).await.unwrap();
        let start = std::time::Instant::now();
        let response = post(
            second,
            &raw_event(
                "locked",
                &room,
                "PA_locked",
                true,
                chrono::Utc::now().timestamp_millis(),
                0,
            ),
        )
        .await;
        assert_eq!(response, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        held.rollback().await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM social.livekit_webhook_events")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT status FROM social.community_voice_chat_users WHERE community_id=$1"
            )
            .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
            "not_connected"
        );
    }

    #[tokio::test]
    async fn private_old_session_disconnects_never_change_the_new_call() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let first = Arc::new(state(pool.clone()));
        let other = Arc::new(state(replica(&pool).await));
        let room = private_call(
            &pool,
            "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "not_connected",
        )
        .await;
        let at = chrono::Utc::now().timestamp_millis();
        assert_eq!(
            post(
                first,
                &raw_event("private-current", &room, "PA_private_current", true, at, 0)
            )
            .await,
            axum::http::StatusCode::OK
        );
        for reason in 0..=14 {
            assert_eq!(
                post(
                    other.clone(),
                    &raw_event(
                        &format!("private-old-{reason}"),
                        &room,
                        "PA_private_old",
                        false,
                        at + 1,
                        reason
                    )
                )
                .await,
                axum::http::StatusCode::OK
            );
        }
        let statuses:Vec<String>=sqlx::query_scalar("SELECT status FROM social.private_voice_chat_participants WHERE call_id=$1 ORDER BY address")
            .bind(crate::rooms::private_call_id_from_room_name(&room).unwrap()).fetch_all(&pool).await.unwrap();
        assert_eq!(statuses, ["connected", "not_connected"]);
    }

    #[tokio::test]
    async fn another_participants_join_supersedes_room_wide_teardown() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let first = state(pool.clone());
        let second = state(replica(&pool).await);
        let room = community(&pool).await;
        let community_id = crate::rooms::community_id_from_room_name(&room).unwrap();
        sqlx::query("INSERT INTO social.community_voice_chat_users(community_id,address,is_moderator,status) VALUES($1,'0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',false,'not_connected')")
            .bind(community_id).execute(&pool).await.unwrap();
        let at = chrono::Utc::now().timestamp_millis();
        admit(
            &first,
            &event("moderator-join", &room, "PA_moderator", true, at, 0),
            crate::casts::unix_secs() + 300,
        )
        .await
        .unwrap();
        let leave = event("moderator-leave", &room, "PA_moderator", false, at + 1, 1);
        admit(&first, &leave, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        let receipt = claim(&pool, &leave.id).await.unwrap().unwrap();
        let mut raw = raw_event("member-join", &room, "PA_member", true, at + 2, 0);
        raw.get_mut("participant")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(
                "identity".into(),
                serde_json::json!("0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            );
        admit(
            &second,
            &ValidatedEvent::parse(&raw).unwrap(),
            crate::casts::unix_secs() + 300,
        )
        .await
        .unwrap();
        crate::gatekeeper::voice::apply_webhook_plan(&first, &receipt)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM social.community_voice_chat_users WHERE community_id=$1"
            )
            .bind(community_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
            2
        );
        assert!(sqlx::query_scalar::<_,bool>("SELECT superseded FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='voice_delete'")
            .bind(&leave.id).fetch_one(&pool).await.unwrap());
    }

    #[tokio::test]
    async fn opaque_sid_and_host_clock_order_cannot_select_the_current_session() {
        for older_first in [true, false] {
            let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
                return;
            };
            let room = community(&pool).await;
            let at = 1_700_000_000;
            let mut old = raw_event("old", &room, "PA_zzzzzzzzzzzz", true, at, 0);
            let mut new = raw_event("new", &room, "PA_aaaaaaaaaaaa", true, at, 0);
            old.get_mut("participant")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("joinedAtMs".into(), serde_json::json!("1700000000999"));
            new.get_mut("participant")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("joinedAtMs".into(), serde_json::json!("1700000000001"));
            let mut first = state(pool.clone());
            observes(&mut first, &new).await;
            let first = Arc::new(first);
            let mut second = state(replica(&pool).await);
            observes(&mut second, &new).await;
            let second = Arc::new(second);
            for (index, raw) in if older_first {
                [old.clone(), new.clone()]
            } else {
                [new.clone(), old.clone()]
            }
            .iter()
            .enumerate()
            {
                assert_eq!(
                    post(
                        if index == 0 {
                            first.clone()
                        } else {
                            second.clone()
                        },
                        raw
                    )
                    .await,
                    axum::http::StatusCode::OK
                );
            }
            for reason in [0, 1, 5] {
                assert_eq!(
                    post(
                        second.clone(),
                        &raw_event(
                            &format!("old-left-{reason}"),
                            &room,
                            "PA_zzzzzzzzzzzz",
                            false,
                            at,
                            reason
                        )
                    )
                    .await,
                    axum::http::StatusCode::OK
                );
            }
            let row: (String, String) = sqlx::query_as(
                "SELECT status,sid FROM social.community_voice_chat_users WHERE community_id=$1",
            )
            .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                row,
                ("connected".into(), "PA_aaaaaaaaaaaa".into()),
                "older_first={older_first}"
            );
            assert_eq!(
                sqlx::query_scalar::<_, i64>(
                    "SELECT joined_at_ms FROM social.livekit_webhook_sessions"
                )
                .fetch_one(&pool)
                .await
                .unwrap(),
                1_700_000_000_001
            );
        }
    }

    #[tokio::test]
    async fn reused_room_names_cannot_roll_back_to_an_old_incarnation_at_equal_event_time() {
        for older_first in [true, false] {
            let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
                return;
            };
            let room = community(&pool).await;
            let id = crate::rooms::community_id_from_room_name(&room).unwrap();
            let b = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
            sqlx::query("INSERT INTO social.community_voice_chat_users(community_id,address,is_moderator,status) VALUES($1,$2,true,'not_connected')").bind(id).bind(b).execute(&pool).await.unwrap();
            let mut old = raw_event("old-room-join", &room, "PA_old", true, 1_700_000_000, 0);
            old.get_mut("room")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("sid".into(), serde_json::json!("RM_old"));
            old.get_mut("room")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("creationTimeMs".into(), serde_json::json!("1700000000999"));
            let mut new = raw_event("new-room-join", &room, "PA_new", true, 1_700_000_000, 0);
            new.get_mut("room")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("sid".into(), serde_json::json!("RM_new"));
            new.get_mut("room")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("creationTimeMs".into(), serde_json::json!("1700000000001"));
            new.get_mut("participant")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("identity".into(), serde_json::json!(b));
            let mut s = state(pool.clone());
            observes(&mut s, &new).await;
            let s = Arc::new(s);
            for raw in if older_first {
                [old.clone(), new.clone()]
            } else {
                [new.clone(), old.clone()]
            } {
                assert_eq!(post(s.clone(), &raw).await, axum::http::StatusCode::OK);
                if !older_first && raw.get("id").and_then(Value::as_str) == Some("old-room-join") {
                    assert!(sqlx::query_scalar::<_,bool>("SELECT superseded AND session IS NULL FROM social.livekit_webhook_events WHERE event_id='old-room-join'").fetch_one(&pool).await.unwrap());
                }
            }
            let mut left = old;
            left.as_object_mut()
                .unwrap()
                .insert("id".into(), serde_json::json!("old-room-left"));
            left.as_object_mut()
                .unwrap()
                .insert("event".into(), serde_json::json!("participant_left"));
            left.get_mut("participant")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("disconnectReason".into(), serde_json::json!(5));
            assert_eq!(post(s, &left).await, axum::http::StatusCode::OK);
            assert_eq!(
                sqlx::query_scalar::<_, String>(
                    "SELECT sid FROM social.livekit_webhook_rooms WHERE room=$1"
                )
                .bind(&room)
                .fetch_one(&pool)
                .await
                .unwrap(),
                "RM_new"
            );
            assert_eq!(sqlx::query_scalar::<_,String>("SELECT status FROM social.community_voice_chat_users WHERE community_id=$1 AND address=$2").bind(id).bind(b).fetch_one(&pool).await.unwrap(),"connected");
        }
    }

    async fn paused_observation_scenario(interruption: &str, absent: bool) {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let room = community(&pool).await;
        let first = state(pool.clone());
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(
            &first,
            &event("initial", &room, "PA_initial", true, at, 0),
            deadline,
        )
        .await
        .unwrap();
        let mut candidate = raw_event("candidate", &room, "PA_candidate", true, at, 0);
        if interruption == "room-finish" {
            candidate
                .get_mut("room")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("sid".into(), serde_json::json!("RM_candidate"));
        }
        let (url, entered, resume) = if absent {
            inventory_provider(serde_json::json!({"participants":[]}), true).await
        } else {
            observed_provider(&candidate, true).await
        };
        let mut worker = state(pool.clone());
        worker.settings.livekit_live_participants_api_url = Some(url.clone());
        worker.livekit.api_url = url;
        let normalized = ValidatedEvent::parse(&candidate).unwrap();
        let task = tokio::spawn(async move { admit(&worker, &normalized, deadline).await });
        tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_millis(500),
            sqlx::query("SELECT 1").execute(&pool),
        )
        .await
        .unwrap()
        .unwrap();
        let mut other = state(replica(&pool).await);
        match interruption {
            "replacement" => {
                let replacement = raw_event("replacement", &room, "PA_replacement", true, at, 0);
                observes(&mut other, &replacement).await;
                admit(
                    &other,
                    &ValidatedEvent::parse(&replacement).unwrap(),
                    deadline,
                )
                .await
                .unwrap();
            }
            "leave" => {
                let leave = event("candidate-left", &room, "PA_candidate", false, at, 0);
                admit(&other, &leave, deadline).await.unwrap();
            }
            "room-finish" => {
                let finished=ValidatedEvent::parse(&serde_json::json!({"id":"candidate-finished","event":"room_finished","createdAt":at,"room":{"name":room,"sid":"RM_candidate"}})).unwrap();
                admit(&other, &finished, deadline).await.unwrap();
            }
            _ => panic!("unknown test case"),
        }
        resume.notify_one();
        assert_eq!(task.await.unwrap().unwrap_err().code, 503);
        assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_events WHERE event_id='candidate')").fetch_one(&pool).await.unwrap());
        let expected = if interruption == "replacement" {
            "PA_replacement"
        } else {
            "PA_initial"
        };
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT participant_sid FROM social.livekit_webhook_sessions"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            expected
        );
        if interruption == "room-finish" {
            assert_eq!(
                sqlx::query_scalar::<_, String>(
                    "SELECT sid FROM social.livekit_webhook_rooms WHERE room=$1"
                )
                .bind(&room)
                .fetch_one(&pool)
                .await
                .unwrap(),
                "RM_test"
            );
        }
    }
    #[tokio::test]
    async fn absence_cannot_outlive_authority_leave_or_room_finish() {
        for interruption in ["replacement", "leave", "room-finish"] {
            paused_observation_scenario(interruption, true).await;
        }
    }

    #[tokio::test]
    async fn a_positive_observation_cannot_outlive_a_committed_replacement() {
        paused_observation_scenario("replacement", false).await;
    }
    #[tokio::test]
    async fn leave_before_join_invalidates_an_in_flight_positive_observation() {
        paused_observation_scenario("leave", false).await;
    }
    #[tokio::test]
    async fn finish_before_room_switch_invalidates_an_in_flight_positive_observation() {
        paused_observation_scenario("room-finish", false).await;
    }

    async fn ranking_retry_after_replacement(fail_checkpoint: bool) {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let (url, entered, resume, server) = delayed_room_service().await;
        let social = Arc::new(StubDirectory::default());
        if !fail_checkpoint {
            social
                .fail_community_notifications
                .store(1, std::sync::atomic::Ordering::SeqCst);
        }
        let mut first = state(pool.clone());
        first.livekit.api_url = url;
        first.social = social.clone();
        let room = community(&pool).await;
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(
            &first,
            &event("initial", &room, "PA_old", true, at, 0),
            deadline,
        )
        .await
        .unwrap();
        let leave = event("leave", &room, "PA_old", false, at + 1, 1);
        admit(&first, &leave, deadline).await.unwrap();
        if fail_checkpoint {
            sqlx::raw_sql("CREATE FUNCTION public.fail_ranking_test() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.effect='voice_ranking' AND NEW.completed THEN RAISE EXCEPTION 'checkpoint unavailable'; END IF; RETURN NEW; END $$; CREATE TRIGGER fail_ranking_test BEFORE UPDATE ON social.livekit_webhook_effects FOR EACH ROW EXECUTE FUNCTION public.fail_ranking_test();").execute(&pool).await.unwrap();
        }
        resume.notify_one();
        assert_eq!(
            super::super::process_event(&first, &leave.id)
                .await
                .unwrap_err()
                .code,
            500
        );
        entered.notified().await;
        let completed:(bool,bool)=sqlx::query_as("SELECT completed,superseded FROM social.livekit_webhook_effects WHERE event_id='leave' AND effect='voice_delete'").fetch_one(&pool).await.unwrap();
        assert_eq!(completed, (true, false));
        let mut second = state(replica(&pool).await);
        let replacement = raw_event("replacement", &room, "PA_new", true, at + 2, 0);
        observes(&mut second, &replacement).await;
        admit(
            &second,
            &ValidatedEvent::parse(&replacement).unwrap(),
            deadline,
        )
        .await
        .unwrap();
        if fail_checkpoint {
            sqlx::query("DROP TRIGGER fail_ranking_test ON social.livekit_webhook_effects")
                .execute(&pool)
                .await
                .unwrap();
        }
        let mut restarted = state(replica(&pool).await);
        restarted.social = social.clone();
        // Its media endpoint is closed: another DeleteRoom would fail.
        make_due(&pool, &leave.id).await;
        super::super::process_event(&restarted, &leave.id)
            .await
            .unwrap();
        assert_eq!(social.community_events.lock().len(), 1);
        let deletion:(bool,bool,i64)=sqlx::query_as("SELECT completed,superseded,attempts FROM social.livekit_webhook_effects WHERE event_id='leave' AND effect='voice_delete'").fetch_one(&pool).await.unwrap();
        assert_eq!(deletion, (true, false, 1));
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT sid FROM social.community_voice_chat_users WHERE community_id=$1"
            )
            .bind(crate::rooms::community_id_from_room_name(&room).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_new"
        );
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT completed FROM social.livekit_webhook_events WHERE event_id='leave'"
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        );
        server.abort();
    }
    #[tokio::test]
    async fn successful_delete_keeps_its_required_ranking_after_receiver_failure_and_replacement() {
        ranking_retry_after_replacement(false).await;
    }
    #[tokio::test]
    async fn successful_ranking_retries_its_checkpoint_after_replacement_without_another_delete() {
        ranking_retry_after_replacement(true).await;
    }

    #[tokio::test]
    async fn a_stored_leave_cannot_authorize_an_unobserved_rejoin() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let s = state(pool.clone());
        let room = community(&pool).await;
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(&s, &event("joined", &room, "PA_old", true, at, 0), deadline)
            .await
            .unwrap();
        admit(
            &s,
            &event("left", &room, "PA_old", false, at + 1, 0),
            deadline,
        )
        .await
        .unwrap();
        let before: (String, bool, i64) = sqlx::query_as(
            "SELECT participant_sid,left_room,observation_revision FROM social.livekit_webhook_sessions"
        ).fetch_one(&pool).await.unwrap();
        assert_eq!((&before.0, before.1), (&"PA_old".to_owned(), true));
        // The same authenticated room SID and a prior leave do not prove this
        // different physical participant SID, including a delayed old join.
        assert_eq!(
            admit(
                &s,
                &event("returning", &room, "PA_new", true, at + 2, 0),
                deadline
            )
            .await
            .unwrap_err()
            .code,
            503
        );
        let after: (String, bool, i64) = sqlx::query_as(
            "SELECT participant_sid,left_room,observation_revision FROM social.livekit_webhook_sessions"
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(after, before);
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_events WHERE event_id='returning')"
        ).fetch_one(&pool).await.unwrap());
    }

    #[tokio::test]
    async fn unknown_or_changed_endpoint_cannot_authorize_session_replacement() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let mut s = state(pool.clone());
        let room = community(&pool).await;
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(
            &s,
            &event("initial", &room, "PA_initial", true, at, 0),
            deadline,
        )
        .await
        .unwrap();
        let replacement = raw_event("replacement", &room, "PA_replacement", true, at, 0);
        let parsed = ValidatedEvent::parse(&replacement).unwrap();
        // A successful inventory endpoint is insufficient without its explicit
        // capability. This handler's positive response must not be consulted.
        s.livekit.api_url = observed_provider(&replacement, false).await.0;
        assert_eq!(admit(&s, &parsed, deadline).await.unwrap_err().code, 503);
        s.settings.livekit_live_participants_api_url = Some("http://127.0.0.1:1".into());
        assert_eq!(admit(&s, &parsed, deadline).await.unwrap_err().code, 503);
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT participant_sid FROM social.livekit_webhook_sessions"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_initial"
        );
        s.settings.livekit_live_participants_api_url = Some(s.livekit.api_url.clone());
        admit(&s, &parsed, deadline).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT participant_sid FROM social.livekit_webhook_sessions"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_replacement"
        );
    }

    #[tokio::test]
    async fn legacy_replacement_cannot_borrow_an_unrelated_room_binding() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let mut s = state(pool.clone());
        let room = community(&pool).await;
        let at = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        admit(
            &s,
            &event("initial", &room, "PA_initial", true, at, 0),
            deadline,
        )
        .await
        .unwrap();
        let mut legacy = raw_event("legacy", &room, "PA_legacy", true, at, 0);
        legacy
            .get_mut("room")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("sid");
        observes(&mut s, &legacy).await;
        assert_eq!(
            admit(&s, &ValidatedEvent::parse(&legacy).unwrap(), deadline)
                .await
                .unwrap_err()
                .code,
            503
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT participant_sid FROM social.livekit_webhook_sessions"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            "PA_initial"
        );
    }
}
