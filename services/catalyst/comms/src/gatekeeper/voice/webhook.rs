//! Transactional voice transitions and snapshots for deferred media work.
use super::*;
use crate::gatekeeper::webhook::{EventKind, ValidatedEvent, durable};
use futures::TryStreamExt;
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

async fn lock_scopes(
    conn: &mut PgConnection,
    community: bool,
    scopes: &[Uuid],
) -> Result<(), sqlx::Error> {
    let query = if community {
        "SELECT id FROM social.communities WHERE id=ANY($1) ORDER BY id FOR UPDATE"
    } else {
        "SELECT id FROM social.private_voice_chats WHERE id=ANY($1) ORDER BY id FOR UPDATE"
    };
    let mut rows = sqlx::query_scalar::<_, Uuid>(query)
        .bind(scopes)
        .fetch(conn);
    while rows.try_next().await?.is_some() {}
    Ok(())
}

async fn members_on(
    conn: &mut PgConnection,
    community: bool,
    scopes: &[Uuid],
) -> Result<Vec<Member>, sqlx::Error> {
    lock_scopes(conn, community, scopes).await?;
    // Stream the initial snapshot and stop at its encoded payload budget. An
    // oversized stored address is refused without transferring its full value.
    let query = if community {
        "SELECT community_id,CASE WHEN octet_length(address)<=$2 THEN address END,webhook_version FROM social.community_voice_chat_users WHERE community_id=ANY($1) ORDER BY community_id,address FOR UPDATE"
    } else {
        "SELECT call_id,CASE WHEN octet_length(address)<=$2 THEN address END,webhook_version FROM social.private_voice_chat_participants WHERE call_id=ANY($1) ORDER BY call_id,address FOR UPDATE"
    };
    let mut rows = sqlx::query_as::<_, (Uuid, Option<String>, Uuid)>(query)
        .bind(scopes)
        .bind(crate::casts::len_i64(durable::MAX_PAYLOAD_BYTES))
        .fetch(conn);
    let mut members = Vec::new();
    let mut bytes = 0;
    while let Some((scope, address, version)) = rows.try_next().await? {
        let address =
            address.ok_or_else(|| sqlx::Error::Protocol("voice snapshot too large".into()))?;
        let member = Member {
            scope,
            address,
            version,
        };
        bytes += serde_json::to_vec(&member)
            .map_err(|_| sqlx::Error::Protocol("voice snapshot encoding failed".into()))?
            .len();
        if bytes > durable::MAX_PAYLOAD_BYTES {
            return Err(sqlx::Error::Protocol("voice snapshot too large".into()));
        }
        members.push(member);
    }
    Ok(members)
}

async fn members_match_on(
    conn: &mut PgConnection,
    community: bool,
    scopes: &[Uuid],
    members: &[Member],
    address: Option<&str>,
) -> Result<bool, sqlx::Error> {
    lock_scopes(conn, community, scopes).await?;
    let expected: Vec<Uuid> = members
        .iter()
        .filter(|m| scopes.contains(&m.scope) && address.is_none_or(|a| m.address == a))
        .map(|m| m.version)
        .collect();
    // The server compares and locks current rows; a growing room never requires
    // building a replacement plan or another unbounded client-side snapshot.
    let query = if community {
        "SELECT count(*)=$2 AND COALESCE(bool_and(webhook_version=ANY($3)),true) FROM (SELECT webhook_version FROM social.community_voice_chat_users WHERE community_id=ANY($1) AND ($4::text IS NULL OR address=$4) ORDER BY community_id,address FOR UPDATE) current"
    } else {
        "SELECT count(*)=$2 AND COALESCE(bool_and(webhook_version=ANY($3)),true) FROM (SELECT webhook_version FROM social.private_voice_chat_participants WHERE call_id=ANY($1) AND ($4::text IS NULL OR address=$4) ORDER BY call_id,address FOR UPDATE) current"
    };
    sqlx::query_scalar(query)
        .bind(scopes)
        .bind(crate::casts::len_i64(expected.len()))
        .bind(expected)
        .bind(address)
        .fetch_one(conn)
        .await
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
        if event.joined() {
            sqlx::query("UPDATE social.community_voice_chat_users SET status='connected',sid=$3,status_updated_at=$4 WHERE community_id=$1 AND address=$2")
                .bind(community).bind(&p.voice_address).bind(&p.sid).bind(now_utc()).execute(&mut *conn).await?;
            return Ok(());
        }
        lock_scopes(conn, true, &[target]).await?;
        let mut rows = Vec::new();
        {
            let mut stream = sqlx::query_as::<_,(Option<String>,bool,String,chrono::NaiveDateTime,chrono::NaiveDateTime,Option<String>)>("SELECT CASE WHEN octet_length(address)+COALESCE(octet_length(sid),0)<=$2 THEN address END,is_moderator,status,joined_at,status_updated_at,CASE WHEN octet_length(sid)<=$2 THEN sid END FROM social.community_voice_chat_users WHERE community_id=$1 ORDER BY address FOR UPDATE")
                .bind(community).bind(crate::casts::len_i64(durable::MAX_PAYLOAD_BYTES)).fetch(&mut *conn);
            let mut bytes = 0;
            while let Some((address, moderator, status, joined, updated, sid)) =
                stream.try_next().await?
            {
                let address =
                    address.ok_or_else(|| ApiError::http(503, "Voice snapshot too large"))?;
                // Each eventual Member contains two serialized UUIDs (72 bytes)
                // in addition to its address. Sid/status are temporary read cost.
                bytes += 72 + address.len() + status.len() + sid.as_ref().map_or(0, String::len);
                if bytes > durable::MAX_PAYLOAD_BYTES {
                    return Err(ApiError::http(503, "Voice snapshot too large"));
                }
                rows.push((address, moderator, status, joined, updated, sid));
            }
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
        let limit = durable::MAX_PAYLOAD_BYTES / 36 + 1;
        let calls:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM social.private_voice_chats WHERE id=$1 OR id IN(SELECT call_id FROM social.private_voice_chat_participants WHERE address=$2) ORDER BY id LIMIT $3 FOR UPDATE")
            .bind(target).bind(&p.voice_address).bind(crate::casts::len_i64(limit)).fetch_all(&mut *conn).await?;
        if calls.len() == limit {
            return Err(ApiError::http(503, "Private call snapshot too large"));
        }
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
    let address = (!plan.delete_rows && plan.status.is_some()).then_some(plan.address.as_str());
    members_match_on(conn, plan.community, &plan.scopes, &plan.members, address).await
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
    let mut teardown_superseded = false;
    for deletion in &plan.delete_rooms {
        let effect = "voice_delete";
        // Dispatch authorization and membership validation share the room lock.
        let mut tx = durable::begin(&state.pool).await?;
        let completed: Option<bool> = sqlx::query_scalar("SELECT superseded FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect=$2 AND completed")
            .bind(&receipt.event.id).bind(effect).fetch_optional(&mut *tx).await?;
        if let Some(superseded) = completed {
            // Completion is a retained external fact. A later join can stop
            // another dispatch or SQL cleanup, never erase that fact's handoff.
            tx.commit().await?;
            if superseded {
                teardown_superseded = true;
                break;
            }
            continue;
        }
        let session = receipt
            .session
            .as_ref()
            .ok_or_else(|| ApiError::internal("voice plan has no session"))?;
        let mut rooms = vec![session.room.as_str(), deletion.room.as_str()];
        rooms.sort();
        rooms.dedup();
        for room in rooms {
            durable::lock_room(&mut tx, room).await?;
        }
        let current = session.is_current_on(&mut tx).await?;
        let revision: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM social.livekit_webhook_rooms WHERE room=$1")
                .bind(&deletion.room)
                .fetch_optional(&mut *tx)
                .await?;
        let snapshot_matches = members_match_on(
            &mut tx,
            plan.community,
            &[deletion.scope],
            &plan.members,
            None,
        )
        .await?;
        if !current
            || revision != deletion.revision
            || !snapshot_matches
            || !plan_current_on(&mut tx, &plan).await?
        {
            durable::ensure_owned_on(&mut tx, receipt).await?;
            durable::put_effect(&mut tx, &receipt.event.id, effect, &serde_json::json!({})).await?;
            sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true,superseded=true WHERE event_id=$1 AND effect=$2")
                .bind(&receipt.event.id).bind(effect).execute(&mut *tx).await?;
            tx.commit().await?;
            teardown_superseded = true;
            break;
        }
        // Keep this same transaction through attempt recording. It ends before RPC.
        let attempt = durable::start_effect_on(&mut tx, receipt, effect).await?;
        tx.commit().await?;
        if let Some(attempt) = attempt {
            super::lifecycle::delete_webhook_room(state, &deletion.room).await?;
            durable::finish_effect(&state.pool, &receipt.event.id, effect, attempt).await?;
        }
    }
    // Rankings use their captured timestamp/count and stable event key. They do
    // not authorize any membership mutation and can retry independently.
    if plan.community && plan.delete_rows && !plan.members.is_empty() && !teardown_superseded {
        let mut tx = durable::begin(&state.pool).await?;
        let session = receipt
            .session
            .as_ref()
            .ok_or_else(|| ApiError::internal("voice plan has no session"))?;
        // A completed authorized deletion remains a fact even if a join raced
        // its response. Without that deletion, an old RoomDeleted observation
        // must still match the captured membership before ending its ranking.
        let deleted: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='voice_delete' AND completed AND NOT superseded)")
            .bind(&receipt.event.id).fetch_one(&mut *tx).await?;
        let current = deleted
            || (session.room_current_on(&mut tx).await? && plan_current_on(&mut tx, &plan).await?);
        durable::ensure_owned_on(&mut tx, receipt).await?;
        let attempt = if current {
            durable::start_effect_on(&mut tx, receipt, "voice_ranking").await?
        } else {
            durable::put_effect(
                &mut tx,
                &receipt.event.id,
                "voice_ranking",
                &serde_json::json!({}),
            )
            .await?;
            sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true,superseded=true WHERE event_id=$1 AND effect='voice_ranking'")
                .bind(&receipt.event.id).execute(&mut *tx).await?;
            None
        };
        tx.commit().await?;
        if let Some(attempt) = attempt {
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
