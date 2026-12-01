//! Shared webhook admission and recoverable effect checkpoints.
use super::{ApiError, CommsState, EventKind, ValidatedEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

const EVENT_CAPACITY: i64 = 1_000_000;
const PAYLOAD_CAPACITY: i64 = 1_073_741_824;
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
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_sessions s JOIN social.livekit_webhook_rooms r ON r.room=s.room WHERE s.identity_key=$1 AND s.event_id=$2 AND s.participant_sid=$3 AND ($4::text IS NULL OR r.sid=$4))")
            .bind(&self.identity_key).bind(&self.event_id).bind(&self.participant_sid)
            .bind(&self.room_sid).fetch_one(conn).await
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
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|_| ApiError::internal("invalid stored webhook state"))
}

/// Immutable payload and session admission commit before independent effects.
/// Auth expiry is checked before this call, never while recovering accepted work.
pub(in crate::gatekeeper) async fn admit(
    state: &CommsState,
    event: &ValidatedEvent,
    deadline: u64,
) -> Result<(), ApiError> {
    let payload =
        serde_json::to_value(event).map_err(|_| ApiError::internal("webhook encoding failed"))?;
    let deadline = i64::try_from(deadline)
        .map_err(|_| ApiError::bad_request("webhook expiry out of range"))?;
    let bytes = i64::try_from(payload.to_string().len())
        .map_err(|_| ApiError::bad_request("webhook too large"))?;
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
    let accepted = sqlx::query("UPDATE social.livekit_webhook_budget SET events=events+1,payload_bytes=payload_bytes+$1 WHERE singleton AND events<$2 AND payload_bytes+$1<=$3")
        .bind(bytes).bind(EVENT_CAPACITY).bind(PAYLOAD_CAPACITY).execute(&mut *tx).await?.rows_affected();
    if accepted == 0 {
        return Err(ApiError::http(503, "Webhook retention capacity reached"));
    }
    let mut superseded = false;
    let mut session = None;
    if let Some(p) = event.participant() {
        sqlx::query("INSERT INTO social.livekit_webhook_rooms(room,sid,event_at) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
            .bind(&p.room).bind(&event.room_sid).bind(event.at).execute(&mut *tx).await?;
        let (room_sid, room_at): (Option<String>, i64) =
            sqlx::query_as("SELECT sid,event_at FROM social.livekit_webhook_rooms WHERE room=$1")
                .bind(&p.room)
                .fetch_one(&mut *tx)
                .await?;
        if let (Some(known), Some(incoming)) = (&room_sid, &event.room_sid) {
            superseded = known != incoming && (event.left() || event.at < room_at);
        }
        let history: Option<(i64,bool)> = sqlx::query_as("SELECT event_at,left_room FROM social.livekit_webhook_participants WHERE participant_sid=$1")
            .bind(&p.sid).fetch_optional(&mut *tx).await?;
        superseded |= history.is_some_and(|(at, left)| {
            event.at < at || (left && (event.joined() || event.at == at))
        });
        let current: Option<(String,i64,bool)> = sqlx::query_as("SELECT participant_sid,event_at,left_room FROM social.livekit_webhook_sessions WHERE identity_key=$1")
            .bind(&p.current_key).fetch_optional(&mut *tx).await?;
        if let Some((sid, at, left)) = &current {
            superseded |= (sid == &p.sid && (event.joined() || event.at < *at))
                || (event.left() && sid != &p.sid)
                || (event.joined()
                    && (event.at < *at
                        || (event.at == *at && (&p.sid < sid || (&p.sid == sid && *left)))));
        }
        if event.left() || !superseded {
            sqlx::query("INSERT INTO social.livekit_webhook_participants(participant_sid,event_at,left_room,identity_key) VALUES($1,$2,$3,$4) ON CONFLICT(participant_sid) DO UPDATE SET event_at=GREATEST(livekit_webhook_participants.event_at,excluded.event_at),left_room=livekit_webhook_participants.left_room OR excluded.left_room")
                .bind(&p.sid).bind(event.at).bind(event.left()).bind(&p.current_key).execute(&mut *tx).await?;
        }
        if !superseded {
            let revision: i64 = sqlx::query_scalar("UPDATE social.livekit_webhook_rooms SET revision=revision+1,sid=COALESCE($2,sid),event_at=GREATEST(event_at,$3) WHERE room=$1 RETURNING revision")
                .bind(&p.room).bind(&event.room_sid).bind(event.at).fetch_one(&mut *tx).await?;
            sqlx::query("INSERT INTO social.livekit_webhook_sessions(identity_key,room,participant_sid,event_at,left_room,event_id) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(identity_key) DO UPDATE SET participant_sid=excluded.participant_sid,event_at=excluded.event_at,left_room=excluded.left_room,event_id=excluded.event_id")
                .bind(&p.current_key).bind(&p.room).bind(&p.sid).bind(event.at).bind(event.left()).bind(&event.id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM social.livekit_webhook_participants WHERE identity_key=$1 AND event_at<$2")
                .bind(&p.current_key).bind(event.at).execute(&mut *tx).await?;
            session = Some(WebhookSession {
                event_id: event.id.clone(),
                room: p.room.clone(),
                room_sid: event.room_sid.clone(),
                identity_key: p.current_key.clone(),
                participant_sid: p.sid.clone(),
                revision,
                joined: event.joined(),
            });
        }
    }
    if matches!(
        event.kind,
        EventKind::IngressStarted | EventKind::IngressEnded
    ) && let Some(ingress) = event.ingress_id.as_deref().filter(|id| !id.is_empty())
    {
        let ended = matches!(event.kind, EventKind::IngressEnded);
        let old: Option<(i64, bool)> = sqlx::query_as(
            "SELECT event_at,ended FROM social.livekit_webhook_ingress WHERE ingress_id=$1",
        )
        .bind(ingress)
        .fetch_optional(&mut *tx)
        .await?;
        superseded =
            old.is_some_and(|(at, was_ended)| event.at < at || (event.at == at && was_ended));
        if !superseded {
            sqlx::query("INSERT INTO social.livekit_webhook_ingress(ingress_id,event_at,ended,event_id) VALUES($1,$2,$3,$4) ON CONFLICT(ingress_id) DO UPDATE SET event_at=excluded.event_at,ended=excluded.ended,event_id=excluded.event_id")
                .bind(ingress).bind(event.at).bind(ended).bind(&event.id).execute(&mut *tx).await?;
            if !ended {
                sqlx::query("UPDATE social.scene_stream_access SET streaming=true,streaming_start_time=CASE WHEN streaming THEN COALESCE(streaming_start_time,$2) ELSE $2 END,streaming_state_version=streaming_state_version+1 WHERE ingress_id=$1 AND active")
                    .bind(ingress).bind(crate::shared::now_utc()).execute(&mut *tx).await?;
            }
        }
    }
    sqlx::query("INSERT INTO social.livekit_webhook_events(event_id,payload,session,superseded,retain_until,storage_bytes) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(&event.id).bind(payload).bind(session.as_ref().map(serde_json::to_value).transpose().map_err(|_|ApiError::internal("webhook session encoding failed"))?).bind(superseded).bind(deadline).bind(bytes).execute(&mut *tx).await?;
    if !superseded
        && matches!(event.kind, EventKind::IngressEnded)
        && let Some(ingress) = &event.ingress_id
    {
        let versions:Vec<(Uuid,i64)>=sqlx::query_as("SELECT id,streaming_state_version FROM social.scene_stream_access WHERE ingress_id=$1 AND active")
            .bind(ingress).fetch_all(&mut *tx).await?;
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
    tx.commit().await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn claim(
    pool: &PgPool,
    id: &str,
) -> Result<Option<Receipt>, ApiError> {
    let claim = Uuid::new_v4();
    let mut tx = begin(pool).await?;
    let row:Option<(Value,Option<Value>,bool,bool)>=sqlx::query_as("UPDATE social.livekit_webhook_events SET claim=$2,claimed_until=clock_timestamp()+interval '60 seconds' WHERE event_id=$1 AND (completed OR claimed_until IS NULL OR claimed_until<clock_timestamp()) RETURNING payload,session,superseded,completed")
        .bind(id).bind(claim).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    row.map(|(event, session, superseded, completed)| {
        Ok(Receipt {
            event: decode(event)?,
            session: session.map(decode).transpose()?,
            superseded,
            completed,
            claim,
        })
    })
    .transpose()
}

pub(in crate::gatekeeper) async fn release(
    pool: &PgPool,
    receipt: &Receipt,
    complete: bool,
) -> Result<(), ApiError> {
    let mut tx = begin(pool).await?;
    sqlx::query("UPDATE social.livekit_webhook_events SET completed=$3,claim=NULL,claimed_until=NULL,retry_at=clock_timestamp()+interval '5 seconds' WHERE event_id=$1 AND claim=$2")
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
    let added=sqlx::query("INSERT INTO social.livekit_webhook_effects(event_id,effect,payload) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(id).bind(effect).bind(payload).execute(&mut *conn).await?.rows_affected();
    if added != 0 {
        let bytes = i64::try_from(payload.to_string().len())
            .map_err(|_| sqlx::Error::Protocol("webhook effect too large".into()))?;
        let accepted=sqlx::query("UPDATE social.livekit_webhook_budget SET payload_bytes=payload_bytes+$1 WHERE singleton AND payload_bytes+$1<=$2")
            .bind(bytes).bind(PAYLOAD_CAPACITY).execute(&mut *conn).await?.rows_affected();
        if accepted == 0 {
            return Err(sqlx::Error::Protocol(
                "webhook retention capacity reached".into(),
            ));
        }
        sqlx::query("UPDATE social.livekit_webhook_events SET storage_bytes=storage_bytes+$2 WHERE event_id=$1")
            .bind(id).bind(bytes).execute(conn).await?;
    }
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
    let updated=sqlx::query("UPDATE social.livekit_webhook_effects SET attempt=$3,attempts=attempts+1,started_at=clock_timestamp() WHERE event_id=$1 AND effect=$2 AND NOT completed")
        .bind(&receipt.event.id).bind(effect).bind(attempt).execute(conn).await?.rows_affected();
    Ok((updated != 0).then_some(attempt))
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

pub(in crate::gatekeeper) async fn due(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let mut tx = begin(pool).await?;
    let ids=sqlx::query_scalar("SELECT event_id FROM social.livekit_webhook_events WHERE NOT completed AND retry_at<=clock_timestamp() AND (claimed_until IS NULL OR claimed_until<clock_timestamp()) ORDER BY retry_at,event_id LIMIT 8")
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(ids)
}

/// Finished events retain the original authenticated deduplication window.
/// Unfinished work and durable session watermarks have no JWT-based expiry.
pub(in crate::gatekeeper) async fn compact(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = begin(pool).await?;
    let released:(i64,i64)=sqlx::query_as("WITH due AS(SELECT event_id FROM social.livekit_webhook_events WHERE completed AND retain_until<extract(epoch FROM clock_timestamp())::bigint ORDER BY retain_until,event_id LIMIT 256 FOR UPDATE SKIP LOCKED),deleted AS(DELETE FROM social.livekit_webhook_events e USING due WHERE e.event_id=due.event_id RETURNING storage_bytes) SELECT count(*)::bigint,COALESCE(sum(storage_bytes),0)::bigint FROM deleted")
        .fetch_one(&mut *tx).await?;
    sqlx::query("UPDATE social.livekit_webhook_budget SET events=events-$1,payload_bytes=payload_bytes-$2 WHERE singleton")
        .bind(released.0).bind(released.1).execute(&mut *tx).await?;
    tx.commit().await?;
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
        let b = state(replica(&pool).await);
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
            start_effect(&pool, &receipt, "old-teardown", true)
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
        compact(&pool).await.unwrap();
        assert!(claim(&pool, &pending.id).await.unwrap().is_some());
        sqlx::query("UPDATE social.livekit_webhook_events SET completed=true,claim=NULL,claimed_until=NULL WHERE event_id=$1").bind(&pending.id).execute(&pool).await.unwrap();
        compact(&pool).await.unwrap();
        assert!(claim(&pool, &pending.id).await.unwrap().is_none());
        let leave = event("finished", &room, "PA_1", false, now + 1, 0);
        admit(&state, &leave, old_deadline).await.unwrap();
        let receipt = claim(&pool, &leave.id).await.unwrap().unwrap();
        release(&pool, &receipt, true).await.unwrap();
        compact(&pool).await.unwrap();
        // A newly authenticated same-SID join does not erase the retained leave.
        admit(&state, &pending, crate::casts::unix_secs() + 300)
            .await
            .unwrap();
        assert!(claim(&pool, &pending.id).await.unwrap().unwrap().superseded);
    }

    #[tokio::test]
    async fn equal_time_tombstones_survive_and_strictly_older_facts_compact() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let state = state(pool.clone());
        let room = community(&pool).await;
        let now = chrono::Utc::now().timestamp_millis();
        let deadline = crate::casts::unix_secs() + 300;
        for e in [
            event("a", &room, "PA_A", true, now, 0),
            event("b", &room, "PA_B", true, now, 0),
            event("la", &room, "PA_A", false, now, 0),
        ] {
            admit(&state, &e, deadline).await.unwrap();
        }
        let same = event("late-a", &room, "PA_A", true, now, 0);
        admit(&state, &same, deadline).await.unwrap();
        assert!(claim(&pool, &same.id).await.unwrap().unwrap().superseded);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM social.livekit_webhook_participants WHERE participant_sid='PA_A'").fetch_one(&pool).await.unwrap(),1);
        admit(
            &state,
            &event("c", &room, "PA_C", true, now + 1, 0),
            deadline,
        )
        .await
        .unwrap();
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM social.livekit_webhook_participants WHERE participant_sid IN('PA_A','PA_B')").fetch_one(&pool).await.unwrap(),0);
        let delayed = event("delayed-a", &room, "PA_A", true, now, 0);
        admit(&state, &delayed, deadline).await.unwrap();
        assert!(claim(&pool, &delayed.id).await.unwrap().unwrap().superseded);
    }
}
