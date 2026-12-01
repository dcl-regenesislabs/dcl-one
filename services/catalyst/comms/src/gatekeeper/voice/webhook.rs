//! Transactional voice transitions and snapshots for deferred media work.
use super::*;
use crate::gatekeeper::webhook::{EventKind, ValidatedEvent, durable};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct Member {
    scope: Uuid,
    address: String,
    version: Uuid,
}

#[derive(Debug, Deserialize, Serialize)]
struct Deletion {
    room: String,
    scope: Uuid,
    revision: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Plan {
    id: Uuid,
    community: bool,
    scopes: Vec<Uuid>,
    members: Vec<Member>,
    address: String,
    target: Uuid,
    status: Option<String>,
    delete_rows: bool,
    delete_rooms: Vec<Deletion>,
    at: i64,
}

async fn members_on(
    conn: &mut PgConnection,
    community: bool,
    scopes: &[Uuid],
) -> Result<Vec<Member>, sqlx::Error> {
    if community {
        let _: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM social.communities WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        )
        .bind(scopes)
        .fetch_all(&mut *conn)
        .await?;
    } else {
        let _: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM social.private_voice_chats WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        )
        .bind(scopes)
        .fetch_all(&mut *conn)
        .await?;
    }
    let rows: Vec<(Uuid, String, Uuid)> = if community {
        sqlx::query_as("SELECT community_id,address,webhook_version FROM social.community_voice_chat_users WHERE community_id=ANY($1) ORDER BY community_id,address FOR UPDATE")
            .bind(scopes).fetch_all(conn).await?
    } else {
        sqlx::query_as("SELECT call_id,address,webhook_version FROM social.private_voice_chat_participants WHERE call_id=ANY($1) ORDER BY call_id,address FOR UPDATE")
            .bind(scopes).fetch_all(conn).await?
    };
    Ok(rows
        .into_iter()
        .map(|(scope, address, version)| Member {
            scope,
            address,
            version,
        })
        .collect())
}

/// Called inside admission's room lock, before the receipt commits. External
/// work keeps immutable membership stamps; no connection survives this transaction.
pub(in crate::gatekeeper) async fn prepare_webhook_on(
    state: &CommsState,
    conn: &mut PgConnection,
    event: &ValidatedEvent,
    session: Option<&durable::WebhookSession>,
) -> Result<(), ApiError> {
    let Some(p) = event.participant() else {
        return Ok(());
    };
    let Some(_session) = session else {
        return Ok(());
    };
    let reason = match event.kind {
        EventKind::ParticipantLeft(_, reason) => Some(reason),
        _ => None,
    };
    if reason == Some(DisconnectReason::DuplicateIdentity) {
        return Ok(());
    }
    let community = crate::rooms::community_id_from_room_name(&p.room);
    let private = crate::rooms::private_call_id_from_room_name(&p.room);
    let Some(target) = community.map(|id| id.as_uuid()).or(private) else {
        return Ok(());
    };
    let mut deletion_rooms = Vec::new();
    let mut plan = Plan {
        id: Uuid::new_v4(),
        community: community.is_some(),
        scopes: vec![target],
        members: Vec::new(),
        address: p.voice_address.clone(),
        target,
        status: None,
        delete_rows: false,
        delete_rooms: Vec::new(),
        at: event.at,
    };
    if let Some(community) = community {
        let rows:Vec<(String,bool,String,chrono::NaiveDateTime,chrono::NaiveDateTime,Option<String>)>=sqlx::query_as("SELECT address,is_moderator,status,joined_at,status_updated_at,sid FROM social.community_voice_chat_users WHERE community_id=$1 ORDER BY address FOR UPDATE")
            .bind(community).fetch_all(&mut *conn).await?;
        if event.joined() {
            sqlx::query("UPDATE social.community_voice_chat_users SET status='connected',sid=$3,status_updated_at=$4 WHERE community_id=$1 AND address=$2")
                .bind(community).bind(&p.voice_address).bind(&p.sid).bind(now_utc()).execute(&mut *conn).await?;
            return Ok(());
        }
        let leaving = rows.iter().find(|row| row.0 == p.voice_address);
        if let Some(row) = leaving
            && super::lifecycle::is_stale_leave(
                row.5.as_deref(),
                Some(&p.sid),
                row.4.and_utc().timestamp_millis(),
                Some(event.at),
            )
        {
            return Ok(());
        }
        let last_moderator = leaving.is_some_and(|row| row.1)
            && !rows.iter().any(|row| {
                row.0 != p.voice_address
                    && row.1
                    && state.voice_db.is_active_community_user(
                        &db::CommunityVoiceChatUserRow {
                            address: row.0.clone(),
                            is_moderator: row.1,
                            status: row.2.clone(),
                            joined_at: row.3.and_utc().timestamp_millis(),
                            status_updated_at: row.4.and_utc().timestamp_millis(),
                            sid: row.5.clone(),
                        },
                        now_ms(),
                    )
            });
        if reason == Some(DisconnectReason::RoomDeleted)
            || (reason == Some(DisconnectReason::ClientInitiated) && last_moderator)
        {
            plan.delete_rows = true;
            if reason != Some(DisconnectReason::RoomDeleted) {
                deletion_rooms.push(p.room.clone());
            }
        } else {
            let status = if reason == Some(DisconnectReason::ClientInitiated) {
                "disconnected"
            } else {
                "connection_interrupted"
            };
            sqlx::query("UPDATE social.community_voice_chat_users SET status=$3,status_updated_at=$4 WHERE community_id=$1 AND address=$2")
                .bind(community).bind(&p.voice_address).bind(status).bind(now_utc()).execute(&mut *conn).await?;
            return Ok(());
        }
    } else if event.joined() {
        // Lock calls before participants in the same order as direct admission.
        let calls:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM social.private_voice_chats WHERE id=$1 OR id IN(SELECT call_id FROM social.private_voice_chat_participants WHERE address=$2) ORDER BY id FOR UPDATE")
            .bind(target).bind(&p.voice_address).fetch_all(&mut *conn).await?;
        plan.scopes = calls;
        plan.members = members_on(conn, false, &plan.scopes).await?;
        let (interrupted, initial) = state.voice_db.config().sql_cutoffs();
        let (active,old,belongs):(bool,Option<Uuid>,bool)=sqlx::query_as("WITH room AS(SELECT count(*)>=2 AND NOT bool_or(status='disconnected' OR(status='connection_interrupted' AND status_updated_at<$1) OR(status='not_connected' AND joined_at<$2)) AS active FROM social.private_voice_chat_participants WHERE call_id=$4),cur AS(SELECT call_id FROM social.private_voice_chat_participants WHERE address=$3 AND(status='connected' OR(status='connection_interrupted' AND status_updated_at>$1) OR(status='not_connected' AND joined_at>$2)) ORDER BY CASE status WHEN 'connected' THEN 1 WHEN 'connection_interrupted' THEN 2 WHEN 'not_connected' THEN 3 ELSE 4 END,status_updated_at DESC LIMIT 1) SELECT COALESCE((SELECT active FROM room),false),(SELECT call_id FROM cur),EXISTS(SELECT 1 FROM social.private_voice_chat_participants WHERE call_id=$4 AND address=$3)")
            .bind(interrupted).bind(initial).bind(&p.voice_address).bind(target).fetch_one(&mut *conn).await?;
        if !active {
            deletion_rooms.push(p.room.clone());
        } else if !belongs || old.is_none() {
            return Err(ApiError::internal("voice participant is not in the call"));
        } else if let Some(old) = old {
            if !plan.scopes.contains(&old) {
                return Err(ApiError::http(
                    503,
                    "Private call changed during webhook admission",
                ));
            }
            if old != target {
                deletion_rooms.push(private_voice_chat_room_name(&old));
            }
            plan.status = Some("connected".into());
            plan.scopes.retain(|id| *id == old || *id == target);
            plan.members.retain(|m| plan.scopes.contains(&m.scope));
        }
    } else {
        if reason == Some(DisconnectReason::RoomDeleted) {
            plan.delete_rows = true;
        } else {
            plan.status = Some(
                if reason == Some(DisconnectReason::ClientInitiated) {
                    "disconnected"
                } else {
                    "connection_interrupted"
                }
                .into(),
            );
            if reason == Some(DisconnectReason::ClientInitiated) {
                deletion_rooms.push(p.room.clone());
            }
        }
    }
    if plan.members.is_empty() {
        plan.members = members_on(conn, plan.community, &plan.scopes).await?;
    }
    for room in deletion_rooms {
        let scope = crate::rooms::private_call_id_from_room_name(&room).unwrap_or(target);
        let revision =
            sqlx::query_scalar("SELECT revision FROM social.livekit_webhook_rooms WHERE room=$1")
                .bind(&room)
                .fetch_optional(&mut *conn)
                .await?;
        plan.delete_rooms.push(Deletion {
            room,
            scope,
            revision,
        });
    }
    let payload =
        serde_json::to_value(plan).map_err(|_| ApiError::internal("voice plan encoding failed"))?;
    durable::put_effect(conn, &event.id, "voice_plan", &payload).await?;
    Ok(())
}

async fn plan_current_on(conn: &mut PgConnection, plan: &Plan) -> Result<bool, sqlx::Error> {
    let mut current = members_on(conn, plan.community, &plan.scopes).await?;
    let mut expected = plan.members.clone();
    if !plan.delete_rows && plan.status.is_some() {
        current.retain(|m| m.address == plan.address);
        expected.retain(|m| m.address == plan.address);
    }
    Ok(current == expected)
}

async fn reprepare(
    state: &CommsState,
    receipt: &durable::Receipt,
    plan: &Plan,
) -> Result<(), ApiError> {
    let mut tx = durable::begin(&state.pool).await?;
    let Some(session) = &receipt.session else {
        return Ok(());
    };
    if session.is_current_on(&mut tx).await? {
        durable::ensure_owned_on(&mut tx, receipt).await?;
        // Preserve the old plan and attempts as evidence of possibly sent work.
        sqlx::query("UPDATE social.livekit_webhook_effects SET effect=$2,completed=true WHERE event_id=$1 AND effect='voice_plan' AND payload->>'id'=$3")
            .bind(&receipt.event.id).bind(format!("voice_plan_{}",plan.id)).bind(plan.id.to_string()).execute(&mut *tx).await?;
        prepare_webhook_on(state, &mut tx, &receipt.event, Some(session)).await?;
        tx.commit().await?;
        return Err(ApiError::http(
            503,
            "Voice membership changed; current plan retained",
        ));
    }
    tx.commit().await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn apply_webhook_plan(
    state: &CommsState,
    receipt: &durable::Receipt,
) -> Result<(), ApiError> {
    let Some(payload) =
        durable::effect_payload(&state.pool, &receipt.event.id, "voice_plan", true).await?
    else {
        return Ok(());
    };
    let plan: Plan =
        serde_json::from_value(payload).map_err(|_| ApiError::internal("invalid voice plan"))?;
    for (index, deletion) in plan.delete_rooms.iter().enumerate() {
        let effect = format!("voice_delete_{}_{index}", plan.id);
        // Dispatch authorization and membership validation share the room lock.
        let mut tx = durable::begin(&state.pool).await?;
        let Some(session) = &receipt.session else {
            return Ok(());
        };
        let mut rooms = vec![session.room.as_str(), deletion.room.as_str()];
        rooms.sort();
        rooms.dedup();
        for room in rooms {
            durable::lock_room(&mut tx, room).await?;
        }
        if !session.is_current_on(&mut tx).await? {
            tx.commit().await?;
            return Ok(());
        }
        let revision: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM social.livekit_webhook_rooms WHERE room=$1")
                .bind(&deletion.room)
                .fetch_optional(&mut *tx)
                .await?;
        let snapshot = members_on(&mut tx, plan.community, &[deletion.scope]).await?;
        let expected: Vec<_> = plan
            .members
            .iter()
            .filter(|m| m.scope == deletion.scope)
            .cloned()
            .collect();
        if revision != deletion.revision
            || snapshot != expected
            || !plan_current_on(&mut tx, &plan).await?
        {
            tx.commit().await?;
            return reprepare(state, receipt, &plan).await;
        }
        // Keep this same transaction through attempt recording. It ends before RPC.
        let attempt = durable::start_effect_on(&mut tx, receipt, &effect).await?;
        tx.commit().await?;
        if let Some(attempt) = attempt {
            super::lifecycle::delete_webhook_room(state, &deletion.room).await?;
            durable::finish_effect(&state.pool, &receipt.event.id, &effect, attempt).await?;
        }
    }
    // Rankings use their captured timestamp/count and stable event key. They do
    // not authorize any membership mutation and can retry independently.
    if plan.community && plan.delete_rows && !plan.members.is_empty() {
        let mut independent = receipt.clone();
        independent.session = None;
        if let Some(attempt) =
            durable::start_effect(&state.pool, &independent, "voice_ranking", false).await?
        {
            let community_id = CommunityId::from_uuid(plan.target);
            let key = format!("community-streaming-ended-{}", receipt.event.id);
            let event = super::lifecycle::community_streaming_ended_event(
                &community_id.to_string(),
                crate::casts::len_i64(plan.members.len()),
                &key,
                plan.at,
            );
            let time = chrono::DateTime::from_timestamp_millis(plan.at)
                .ok_or_else(|| ApiError::bad_request("voice event time out of range"))?
                .naive_utc();
            state
                .social
                .record_community_voice_ended(community_id, &key, &event, time)
                .await?;
            durable::finish_effect(&state.pool, &receipt.event.id, "voice_ranking", attempt)
                .await?;
        }
    }
    let mut tx = durable::begin(&state.pool).await?;
    let current = if let Some(session) = &receipt.session {
        if plan.delete_rows {
            session.room_current_on(&mut tx).await?
        } else {
            session.is_current_on(&mut tx).await?
        }
    } else {
        false
    };
    let applies = current && plan_current_on(&mut tx, &plan).await?;
    durable::ensure_owned_on(&mut tx, receipt).await?;
    if current && !applies {
        tx.commit().await?;
        return reprepare(state, receipt, &plan).await;
    }
    if applies {
        if plan.community {
            if plan.delete_rows {
                sqlx::query("DELETE FROM social.community_voice_chat_users WHERE community_id=$1 AND webhook_version=ANY($2)")
                    .bind(plan.target).bind(plan.members.iter().map(|m|m.version).collect::<Vec<_>>()).execute(&mut *tx).await?;
            }
        } else if plan.delete_rows {
            sqlx::query("DELETE FROM social.private_voice_chats WHERE id=$1")
                .bind(plan.target)
                .execute(&mut *tx)
                .await?;
        } else if let Some(status) = &plan.status {
            sqlx::query("UPDATE social.private_voice_chat_participants SET status=CASE WHEN call_id=$1 THEN $3 ELSE 'disconnected' END,status_updated_at=$5 WHERE address=$2 AND call_id=ANY($4) AND webhook_version=ANY($6)")
                .bind(plan.target).bind(&plan.address).bind(status).bind(&plan.scopes).bind(now_utc()).bind(plan.members.iter().map(|m|m.version).collect::<Vec<_>>()).execute(&mut *tx).await?;
        }
    }
    sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true,superseded=$3 WHERE event_id=$1 AND effect='voice_plan' AND payload->>'id'=$2")
        .bind(&receipt.event.id).bind(plan.id.to_string()).bind(!applies).execute(&mut *tx).await?;
    tx.commit().await?;
    if applies && plan.community && plan.delete_rows {
        state
            .social
            .community_voice_room_closed(CommunityId::from_uuid(plan.target))
            .await;
    }
    Ok(())
}
