//! SQL presenter authority and complete, repeatable LiveKit metadata projection.
use super::webhook::durable::WebhookSession;
use super::{CommsState, SharedState, errors::ApiError, webhook::durable};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use uuid::Uuid;

const PROJECT_TIMEOUT: Duration = Duration::from_secs(20);

/// The 503 every room metadata failure answers. `why` goes to the log only:
/// the response names no cause, and without the log a failure here says
/// nothing about which read or check refused.
fn unavailable(why: impl std::fmt::Display) -> ApiError {
    tracing::warn!(reason = %why, "room metadata is temporarily unavailable");
    ApiError::http(503, "Room metadata is temporarily unavailable")
}

fn incarnation(info: &Value) -> Result<&str, ApiError> {
    info.get("sid")
        .and_then(Value::as_str)
        .filter(|sid| !sid.is_empty() && sid.len() <= 128)
        .ok_or_else(|| unavailable("the provider's room has no valid incarnation id"))
}

fn observed_metadata(info: &Value) -> Result<Map<String, Value>, ApiError> {
    let metadata = match info.get("metadata") {
        None => Map::new(),
        Some(Value::String(value)) if value.is_empty() => Map::new(),
        Some(Value::String(value)) => serde_json::from_str(value)
            .map_err(|e| unavailable(format_args!("the room's metadata is not JSON: {e}")))?,
        _ => return Err(unavailable("the room's metadata is not a string")),
    };
    Ok(metadata)
}

fn observed_presenters(info: &Value) -> Result<Vec<String>, ApiError> {
    let metadata = observed_metadata(info)?;
    match metadata.get("presenters") {
        None => Ok(Vec::new()),
        Some(Value::Array(values)) => Ok(values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()),
        _ => Err(unavailable("the room's presenters are not a list")),
    }
}

/// A provider observation may initialize only the SQL generation it started on.
/// Only the first adoption imports metadata. Stored room inventory cannot
/// replace an established incarnation or erase its grants.
async fn adopt(
    pool: &PgPool,
    room: &str,
    before: Option<&str>,
    info: &Value,
) -> Result<String, ApiError> {
    let sid = incarnation(info)?;
    let mut seeds = observed_presenters(info)?;
    let mut tx = durable::begin(pool).await?;
    durable::lock_room(&mut tx, room).await?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT room_sid FROM social.room_metadata_projection WHERE room_name=$1 FOR UPDATE",
    )
    .bind(room)
    .fetch_optional(&mut *tx)
    .await?;
    if current.as_deref() != Some(sid) {
        if current.is_some() || current.as_deref() != before {
            return Err(unavailable(
                "the room's stored incarnation changed during the provider read",
            ));
        }
        let allowed = super::streaming::cast::presenter_grants_on(&mut tx, room, &seeds).await?;
        seeds.retain(|identity| allowed.contains(identity));
        sqlx::query(
            "INSERT INTO social.room_metadata_projection(room_name,room_sid) VALUES($1,$2)",
        )
        .bind(room)
        .bind(sid)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled) SELECT $1,$2,value,true FROM unnest($3::text[]) WITH ORDINALITY AS seeds(value,n) ORDER BY n ON CONFLICT DO NOTHING")
            .bind(room).bind(sid).bind(&seeds).execute(&mut *tx).await?;
    }
    super::moderation::lobby::seed_on(&mut tx, room, &observed_metadata(info)?).await?;
    tx.commit().await?;
    Ok(sid.to_owned())
}

#[derive(Debug, PartialEq, Eq)]
struct CreateGuard {
    projection: Option<(String, i64)>,
    lifecycle: Option<(Option<String>, i64, i64, i64, bool)>,
}

async fn create_guard(conn: &mut PgConnection, room: &str) -> Result<CreateGuard, sqlx::Error> {
    let projection = sqlx::query_as(
        "SELECT room_sid,revision FROM social.room_metadata_projection WHERE room_name=$1",
    )
    .bind(room)
    .fetch_optional(&mut *conn)
    .await?;
    let lifecycle = sqlx::query_as("SELECT sid,revision,incarnation_revision,observation_revision,finished FROM social.livekit_webhook_rooms WHERE room=$1")
        .bind(room).fetch_optional(conn).await?;
    Ok(CreateGuard {
        projection,
        lifecycle,
    })
}

/// Explicit create-or-get observes the live RTC room even when it is empty.
/// Both SQL authorities must remain unchanged across the provider call.
pub(super) async fn create_or_get(state: &CommsState, room: &str) -> Result<String, ApiError> {
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    let before = create_guard(&mut tx, room).await?;
    tx.commit().await?;
    let info = state
        .room_service()
        .create_or_get_room_info(room)
        .await
        .map_err(|e| unavailable(format_args!("the provider's create-or-get failed: {e}")))?;
    if info.get("name").and_then(Value::as_str) != Some(room) {
        return Err(unavailable("the provider answered for another room"));
    }
    let sid = incarnation(&info)?.to_owned();
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    if create_guard(&mut tx, room).await? != before {
        return Err(unavailable(
            "the room's stored state changed during the provider call",
        ));
    }
    match before.projection {
        Some((old, _)) if old != sid => {
            sqlx::query("UPDATE social.room_metadata_projection SET room_sid=$2,revision=revision+1,applied_revision=-1,next_attempt_at=now(),claim_id=NULL,claim_until=NULL,verified_at=NULL WHERE room_name=$1")
                .bind(room).bind(&sid).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM social.room_presenters WHERE room_name=$1")
                .bind(room)
                .execute(&mut *tx)
                .await?;
        }
        None => {
            let mut seeds = observed_presenters(&info)?;
            let allowed =
                super::streaming::cast::presenter_grants_on(&mut tx, room, &seeds).await?;
            seeds.retain(|identity| allowed.contains(identity));
            sqlx::query(
                "INSERT INTO social.room_metadata_projection(room_name,room_sid) VALUES($1,$2)",
            )
            .bind(room)
            .bind(&sid)
            .execute(&mut *tx)
            .await?;
            sqlx::query("INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled) SELECT $1,$2,value,true FROM unnest($3::text[]) WITH ORDINALITY AS seeds(value,n) ORDER BY n ON CONFLICT DO NOTHING")
                .bind(room).bind(&sid).bind(&seeds).execute(&mut *tx).await?;
            super::moderation::lobby::seed_on(&mut tx, room, &observed_metadata(&info)?).await?;
        }
        Some(_) => {}
    }
    tx.commit().await?;
    Ok(sid)
}

pub(super) async fn observe(
    state: &CommsState,
    room: &str,
    expected_sid: Option<&str>,
    initialize_empty: bool,
) -> Result<Option<String>, ApiError> {
    let mut tx = durable::begin(&state.pool).await?;
    let before: Option<String> = sqlx::query_scalar(
        "SELECT room_sid FROM social.room_metadata_projection WHERE room_name=$1",
    )
    .bind(room)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some(info) = state
        .room_service()
        .get_room_info(room)
        .await
        .map_err(|e| unavailable(format_args!("the provider's room read failed: {e}")))?
    else {
        // ListRooms is stored inventory, not a terminal incarnation fact.
        // Keep established authority pending until an independently proved change.
        if before.is_some() {
            return Err(unavailable(
                "the provider lists no room while an incarnation is stored",
            ));
        }
        return Ok(None);
    };
    if expected_sid
        .is_some_and(|expected| Some(expected) != info.get("sid").and_then(Value::as_str))
    {
        return Err(unavailable(
            "the provider's room is not the expected incarnation",
        ));
    }
    if before.is_none()
        && !initialize_empty
        && !observed_metadata(&info)?.contains_key("presenters")
    {
        return Ok(None);
    }
    adopt(&state.pool, room, before.as_deref(), &info)
        .await
        .map(Some)
}

async fn dirty(conn: &mut PgConnection, room: &str, sid: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE social.room_metadata_projection SET revision=revision+1,next_attempt_at=now() WHERE room_name=$1 AND room_sid=$2")
        .bind(room).bind(sid).execute(conn).await?;
    Ok(())
}

pub(super) async fn list(pool: &PgPool, room: &str, sid: &str) -> Result<Vec<String>, sqlx::Error> {
    let mut tx = durable::begin(pool).await?;
    let rows=sqlx::query_scalar("SELECT p.identity FROM social.room_presenters p JOIN social.room_metadata_projection r USING(room_name,room_sid) WHERE p.room_name=$1 AND p.room_sid=$2 AND p.enabled ORDER BY p.position")
        .bind(room).bind(sid).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows)
}

/// Final command authority, bound to the incarnation the bot actually joined.
/// A failed or uninitialized read never falls back to the projected array.
pub(crate) async fn is_presenter(
    pool: &PgPool,
    room: &str,
    sid: &str,
    identity: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = durable::begin(pool).await?;
    let allowed = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.room_presenters p JOIN social.room_metadata_projection r USING(room_name,room_sid) WHERE p.room_name=$1 AND p.room_sid=$2 AND lower(p.identity)=lower($3) AND p.enabled)")
        .bind(room).bind(sid).bind(identity).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(allowed)
}

/// The endpoint declaration is required: the ordinary provider inventory may
/// lag active sessions. Room incarnation authority comes from SQL/authenticated
/// session facts, not from ListRooms around this observation.
async fn physical_session(
    state: &CommsState,
    room: &str,
    identity: &str,
    active_only: bool,
) -> Result<Option<String>, ApiError> {
    state.require_live_participant_reads()?;
    tokio::time::timeout(Duration::from_secs(2), async {
        let api = state.room_service();
        let participants = if active_only {
            api.active_participants(room).await
        } else {
            // A demotion also suppresses a live JOINED participant that has not
            // become ACTIVE yet. This SID is never positive grant authority.
            api.occupancy_participants(room).await
        }
        .map_err(|e| unavailable(format_args!("the provider's participant read failed: {e}")))?;
        let key = super::webhook::identity_key(room, identity);
        let mut matching = participants
            .into_iter()
            .filter(|p| super::webhook::identity_key(room, &p.identity) == key);
        let participant = matching.next();
        if matching.next().is_some() {
            return Err(unavailable("two provider participants share the identity"));
        }
        Ok(participant.map(|p| p.sid))
    })
    .await
    .map_err(|_| unavailable("the provider's participant read timed out"))?
}

/// A signed initial webhook can precede any shared webhook authority. Therefore
/// changing an established presenter incarnation always needs a fresh active PA
/// observation, even when intake previously checked the session.
pub(super) async fn prepare_join(
    state: &CommsState,
    proof: &WebhookSession,
    identity: &str,
) -> Result<bool, ApiError> {
    let mut tx = durable::begin(&state.pool).await?;
    if !proof.joined || !proof.is_current_on(&mut tx).await? {
        return Ok(false);
    }
    let before: Option<(String, i64)> = sqlx::query_as(
        "SELECT room_sid,revision FROM social.room_metadata_projection WHERE room_name=$1",
    )
    .bind(&proof.room)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((sid, _)) = &before
        && proof.room_sid.is_none()
    {
        // A legacy receipt may reuse a grant's exact historical PA/RM binding,
        // but the current room row alone cannot provide that missing evidence.
        let bound: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND identity=$3 AND participant_sid=$4)")
            .bind(&proof.room).bind(sid).bind(identity).bind(&proof.participant_sid).fetch_one(&mut *tx).await?;
        if !bound {
            return Err(unavailable(
                "a legacy receipt has no exact presenter binding in the room",
            ));
        }
        tx.commit().await?;
        return Ok(true);
    }
    tx.commit().await?;
    let Some((previous_sid, revision)) = before else {
        return Ok(true);
    };
    let next_sid = proof
        .room_sid
        .as_deref()
        .ok_or_else(|| unavailable("the receipt names no room incarnation"))?;
    if previous_sid == next_sid {
        return Ok(true);
    }
    if physical_session(state, &proof.room, identity, true)
        .await?
        .as_deref()
        != Some(proof.participant_sid.as_str())
    {
        return Err(unavailable(
            "the provider's session for the identity is not the receipt's",
        ));
    }
    let mut tx = durable::begin(&state.pool).await?;
    if !proof.is_current_on(&mut tx).await? {
        return Ok(false);
    }
    let changed = sqlx::query("UPDATE social.room_metadata_projection SET room_sid=$4,revision=revision+1,applied_revision=-1,next_attempt_at=now(),claim_id=NULL,claim_until=NULL,verified_at=NULL WHERE room_name=$1 AND room_sid=$2 AND revision=$3")
        .bind(&proof.room).bind(&previous_sid).bind(revision).bind(next_sid).execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(unavailable(
            "the room's stored incarnation changed before it could move",
        ));
    }
    sqlx::query("DELETE FROM social.room_presenters WHERE room_name=$1")
        .bind(&proof.room)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// Manual edits retain a tombstone for the current session. Recovering its old
/// join effect or receiving another signature for that SID cannot undo them.
pub(super) async fn edit(
    state: &CommsState,
    room: &str,
    identity: &str,
    enabled: bool,
) -> Result<(), ApiError> {
    let sid = if enabled {
        create_or_get(state, room).await?
    } else {
        let Some(sid) = observe(state, room, None, true).await? else {
            return Ok(());
        };
        sid
    };
    let physical = if enabled {
        None
    } else {
        physical_session(state, room, identity, false).await?
    };
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    if enabled
        && !super::streaming::cast::presenter_grants_on(&mut tx, room, &[identity.to_owned()])
            .await?
            .contains(identity)
    {
        return Err(ApiError::http(
            403,
            "Presenter credential is no longer active in this room",
        ));
    }
    let session: Option<(String,String)> = sqlx::query_as("SELECT participant_sid,event_id FROM social.livekit_webhook_sessions WHERE identity_key=$1")
        .bind(super::webhook::identity_key(room, identity)).fetch_optional(&mut *tx).await?;
    let (participant, event) = session
        .map(|(sid, event)| (Some(sid), Some(event)))
        .unwrap_or_default();
    let changed = sqlx::query("INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled,manual_revision,manual_event_id,suppressed_sid,observed_suppressed_sid) SELECT $1,$2,$3,$4,1,$5,$6,$7 FROM social.room_metadata_projection WHERE room_name=$1 AND room_sid=$2 ON CONFLICT(room_name,room_sid,identity) DO UPDATE SET position=CASE WHEN $4 AND NOT room_presenters.enabled THEN excluded.position ELSE room_presenters.position END,enabled=$4,manual_revision=room_presenters.manual_revision+1,manual_event_id=$5,suppressed_sid=$6,observed_suppressed_sid=$7")
        .bind(room).bind(&sid).bind(identity).bind(enabled).bind(event).bind(if enabled { None } else { participant }).bind(physical)
        .execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        return Err(unavailable(
            "the room has no metadata projection for the incarnation",
        ));
    }
    dirty(&mut tx, room, &sid).await?;
    tx.commit().await?;
    project(state, room, Some(&sid))
        .await?
        .ok_or_else(|| unavailable("the metadata projection found no room to write"))?;
    Ok(())
}

/// Capture the identity's edit version before an asynchronous owner/admin lookup.
/// No row is created for an unprivileged admission; a later manual edit wins.
pub(super) async fn admission_revision(
    state: &CommsState,
    room: &str,
    identity: &str,
) -> Result<Option<(String, i64)>, ApiError> {
    let sid = create_or_get(state, room).await?;
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    let current: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.room_metadata_projection WHERE room_name=$1 AND room_sid=$2)")
        .bind(room).bind(&sid).fetch_one(&mut *tx).await?;
    let revision: Option<i64> = sqlx::query_scalar("SELECT manual_revision FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND identity=$3")
        .bind(room).bind(&sid).bind(identity).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(current.then_some((sid, revision.unwrap_or(0))))
}

pub(super) async fn finish_admission(
    state: &CommsState,
    room: &str,
    identity: &str,
    captured: &(String, i64),
) -> Result<(), ApiError> {
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    if !super::streaming::cast::presenter_grants_on(&mut tx, room, &[identity.to_owned()])
        .await?
        .contains(identity)
    {
        return Ok(());
    }
    let changed = sqlx::query("INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled) SELECT $1,$2,$3,true FROM social.room_metadata_projection WHERE room_name=$1 AND room_sid=$2 AND ($4::bigint=0 OR EXISTS(SELECT 1 FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND identity=$3 AND manual_revision=$4)) ON CONFLICT(room_name,room_sid,identity) DO UPDATE SET enabled=true,position=CASE WHEN room_presenters.enabled THEN room_presenters.position ELSE excluded.position END WHERE room_presenters.manual_revision=$4")
        .bind(room).bind(&captured.0).bind(identity).bind(captured.1).execute(&mut *tx).await?.rows_affected();
    if changed > 0 {
        dirty(&mut tx, room, &captured.0).await?;
    }
    tx.commit().await?;
    if changed > 0 {
        project(state, room, Some(&captured.0)).await?;
    }
    Ok(())
}

/// Rewrites only this room's presenter facts while holding the same lock as
/// authenticated session admission. The caller's pruning cannot lose a manual
/// edit in another process. No provider call runs inside this transaction.
pub(super) async fn rewrite<F>(
    state: &CommsState,
    room: &str,
    event: Option<(&WebhookSession, &str, Uuid)>,
    update: F,
) -> Result<(), ApiError>
where
    F: FnOnce(Vec<String>) -> Vec<String>,
{
    rewrite_for_sid(state, room, event, None, update).await
}

pub(super) async fn rewrite_for_sid<F>(
    state: &CommsState,
    room: &str,
    event: Option<(&WebhookSession, &str, Uuid)>,
    live_sid: Option<&str>,
    update: F,
) -> Result<(), ApiError>
where
    F: FnOnce(Vec<String>) -> Vec<String>,
{
    let proof = event.map(|(proof, _, _)| proof);
    if let Some((proof, _, attempt)) = event {
        let mut tx = durable::begin(&state.pool).await?;
        if proof.room != room || !proof.is_current_on(&mut tx).await? {
            supersede(&mut tx, proof, attempt).await?;
            tx.commit().await?;
            return Ok(());
        }
        tx.commit().await?;
    }
    let sid = if let Some(sid) = live_sid {
        sid.to_owned()
    } else {
        let Some(sid) =
            observe(state, room, proof.and_then(|p| p.room_sid.as_deref()), true).await?
        else {
            return if event.is_some() {
                Err(unavailable("the provider lists no room for the event"))
            } else {
                Ok(())
            };
        };
        sid
    };
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    if let Some((proof, identity, attempt)) = event {
        let current = proof.room == room && proof.is_current_on(&mut tx).await?;
        let legacy_bound = if proof.room_sid.is_none() {
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND identity=$3 AND participant_sid=$4)")
                .bind(room).bind(&sid).bind(identity).bind(&proof.participant_sid).fetch_one(&mut *tx).await?
        } else {
            true
        };
        if current && proof.joined && !legacy_bound {
            return Err(unavailable(
                "a legacy join receipt has no exact presenter binding in the room",
            ));
        }
        if !current || !legacy_bound {
            supersede(&mut tx, proof, attempt).await?;
            tx.commit().await?;
            return Ok(());
        }
    }
    let current_sid: String = sqlx::query_scalar(
        "SELECT room_sid FROM social.room_metadata_projection WHERE room_name=$1 FOR UPDATE",
    )
    .bind(room)
    .fetch_one(&mut *tx)
    .await?;
    if current_sid != sid {
        if let Some((proof, _, attempt)) = event {
            supersede(&mut tx, proof, attempt).await?;
            tx.commit().await?;
            return Ok(());
        }
        return Err(unavailable(
            "the room's stored incarnation changed during the edit",
        ));
    }
    let current:Vec<String>=sqlx::query_scalar("SELECT identity FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND enabled ORDER BY position")
        .bind(room).bind(&sid).fetch_all(&mut *tx).await?;
    let desired = update(current.clone());
    let wanted: std::collections::HashSet<&str> = desired.iter().map(String::as_str).collect();
    let previous: std::collections::HashSet<&str> = current.iter().map(String::as_str).collect();
    let removed: Vec<&str> = current
        .iter()
        .map(String::as_str)
        .filter(|id| !wanted.contains(id))
        .collect();
    let added: Vec<&str> = desired
        .iter()
        .map(String::as_str)
        .filter(|id| !previous.contains(id))
        .collect();
    let additions: Vec<String> = added
        .iter()
        .map(|identity| (*identity).to_owned())
        .collect();
    let allowed = super::streaming::cast::presenter_grants_on(&mut tx, room, &additions).await?;
    if additions.iter().any(|identity| !allowed.contains(identity)) {
        if let Some((proof, _, attempt)) = event {
            supersede(&mut tx, proof, attempt).await?;
            tx.commit().await?;
            return Ok(());
        }
        return Err(ApiError::http(
            403,
            "Presenter credential is no longer active in this room",
        ));
    }
    if !removed.is_empty() {
        // A manually changed session retains its edit even if an unfinished
        // leave effect is recovered after the operator's request.
        sqlx::query("UPDATE social.room_presenters SET enabled=false WHERE room_name=$1 AND room_sid=$2 AND identity=ANY($3::text[]) AND ($4::text IS NULL OR manual_event_id IS DISTINCT FROM $4)")
            .bind(room).bind(&sid).bind(&removed).bind(proof.map(|p|p.event_id.as_str())).execute(&mut *tx).await?;
    }
    if !removed.is_empty() {
        // Automatic pruning/leave does not accumulate one tombstone per token.
        // Manual edits retain their causal boundary for the incarnation.
        sqlx::query("DELETE FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND identity=ANY($3::text[]) AND NOT enabled AND manual_revision=0")
            .bind(room).bind(&sid).bind(&removed).execute(&mut *tx).await?;
    }
    if !added.is_empty() {
        sqlx::query("INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled,participant_sid) SELECT $1,$2,value,true,$4 FROM unnest($3::text[]) WITH ORDINALITY AS added(value,n) ORDER BY n ON CONFLICT(room_name,room_sid,identity) DO UPDATE SET enabled=true,position=CASE WHEN room_presenters.enabled THEN room_presenters.position ELSE excluded.position END,participant_sid=$4 WHERE ($5::text IS NULL OR (room_presenters.manual_event_id IS DISTINCT FROM $5 AND room_presenters.suppressed_sid IS DISTINCT FROM $4 AND room_presenters.observed_suppressed_sid IS DISTINCT FROM $4))")
            .bind(room).bind(&sid).bind(&added).bind(proof.map(|p|p.participant_sid.as_str())).bind(proof.map(|p|p.event_id.as_str())).execute(&mut *tx).await?;
    }
    if let Some((proof, identity, _)) = event.filter(|(proof, _, _)| proof.joined) {
        // The positive join observation binds even a pre-minted or manually
        // suppressed fact, so a legacy leave can identify its own incarnation.
        sqlx::query("UPDATE social.room_presenters SET participant_sid=$4 WHERE room_name=$1 AND room_sid=$2 AND identity=$3")
            .bind(room).bind(&sid).bind(identity).bind(&proof.participant_sid).execute(&mut *tx).await?;
    }
    dirty(&mut tx, room, &sid).await?;
    tx.commit().await?;
    project(state, room, Some(&sid)).await?;
    Ok(())
}

/// Credential revocation removes known SQL authority even when stored room
/// inventory is absent. The caller retains legacy uncertainty if no scope exists.
pub(super) async fn remove_matching(
    state: &CommsState,
    room: &str,
    removed: impl Fn(&str) -> bool,
) -> Result<Option<String>, ApiError> {
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    let sid: Option<String> = sqlx::query_scalar(
        "SELECT room_sid FROM social.room_metadata_projection WHERE room_name=$1 FOR UPDATE",
    )
    .bind(room)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(sid) = sid else { return Ok(None) };
    let current: Vec<String> = sqlx::query_scalar("SELECT identity FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND enabled")
        .bind(room).bind(&sid).fetch_all(&mut *tx).await?;
    let identities: Vec<String> = current
        .into_iter()
        .filter(|identity| removed(identity))
        .collect();
    if !identities.is_empty() {
        sqlx::query("UPDATE social.room_presenters SET enabled=false WHERE room_name=$1 AND room_sid=$2 AND identity=ANY($3::text[])")
            .bind(room).bind(&sid).bind(&identities).execute(&mut *tx).await?;
        // Manual tombstones keep their causal boundary; only automatic rows retire.
        sqlx::query("DELETE FROM social.room_presenters WHERE room_name=$1 AND room_sid=$2 AND identity=ANY($3::text[]) AND NOT enabled AND manual_revision=0")
            .bind(room).bind(&sid).bind(&identities).execute(&mut *tx).await?;
    }
    dirty(&mut tx, room, &sid).await?;
    tx.commit().await?;
    Ok(Some(sid))
}

async fn supersede(
    conn: &mut PgConnection,
    proof: &WebhookSession,
    attempt: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE social.livekit_webhook_effects SET completed=true,superseded=true WHERE event_id=$1 AND effect=$2 AND attempt=$3")
        .bind(&proof.event_id).bind(if proof.joined { "cast_join" } else { "cast_leave" }).bind(attempt).execute(conn).await?;
    Ok(())
}

/// Every owned-field writer uses this full projection. Claims reduce overlap;
/// readback on later passes repairs RPCs that complete after a claim expires.
pub(super) async fn project(
    state: &CommsState,
    room: &str,
    expected_sid: Option<&str>,
) -> Result<Option<String>, ApiError> {
    tokio::time::timeout(PROJECT_TIMEOUT, project_inner(state, room, expected_sid))
        .await
        .map_err(|_| unavailable("the metadata projection timed out"))?
}

async fn project_inner(
    state: &CommsState,
    room: &str,
    expected_sid: Option<&str>,
) -> Result<Option<String>, ApiError> {
    // Current moderation authority is resolved before adopting an empty room.
    // Historical/unpublished scenes without presenter facts remain untouched.
    let moderation = super::moderation::maintenance::owned_fields(state, room).await?;
    if moderation.is_none() {
        let mut tx = durable::begin(&state.pool).await?;
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM social.room_metadata_projection WHERE room_name=$1)",
        )
        .bind(room)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        if !known {
            return Ok(None);
        }
    }
    let Some(sid) = observe(state, room, expected_sid, moderation.is_some()).await? else {
        return Ok(None);
    };
    let claim = Uuid::new_v4();
    let (revision, lobby_revision) = loop {
        let mut tx = durable::begin(&state.pool).await?;
        durable::lock_room(&mut tx, room).await?;
        let revision:Option<i64>=sqlx::query_scalar("UPDATE social.room_metadata_projection SET claim_id=$3,claim_until=now()+interval '30 seconds' WHERE room_name=$1 AND room_sid=$2 AND (claim_id IS NULL OR claim_until<now()) RETURNING revision")
            .bind(room).bind(&sid).bind(claim).fetch_optional(&mut *tx).await?;
        let lobby_revision: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM social.world_lobby_metadata WHERE room_name=$1",
        )
        .bind(room)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        if let Some(revision) = revision {
            break (revision, lobby_revision);
        }
        // A competing ordinary edit can finish within this request's outer
        // deadline. No pool checkout or SQL transaction is held while waiting.
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let result = async {
        // Refresh after a possible claim wait so roles are not the pre-wait snapshot.
        let mut fields = super::moderation::maintenance::owned_fields(state, room)
            .await?
            .unwrap_or_default();
        fields.insert(
            "presenters".to_owned(),
            json!(list(&state.pool, room, &sid).await?),
        );
        state
            .room_service()
            .merge_room_metadata_for_incarnation(room, Some(&sid), fields)
            .await
            .map_err(|e| unavailable(format_args!("the provider's metadata merge failed: {e}")))?
            .filter(|actual| actual == &sid)
            .ok_or_else(|| unavailable("the provider merged into another incarnation"))?;
        Ok::<_, ApiError>(())
    }
    .await;
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    if let Some(lobby_revision) = lobby_revision {
        sqlx::query("UPDATE social.world_lobby_metadata l SET applied_revision=CASE WHEN $5 THEN $4 ELSE l.applied_revision END,next_attempt_at=CASE WHEN $5 AND l.revision=$4 THEN now()+interval '60 seconds' ELSE now()+interval '5 seconds' END WHERE l.room_name=$1 AND EXISTS(SELECT 1 FROM social.room_metadata_projection p WHERE p.room_name=$1 AND p.room_sid=$2 AND p.claim_id=$3)")
            .bind(room).bind(&sid).bind(claim).bind(lobby_revision).bind(result.is_ok()).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE social.room_metadata_projection SET claim_id=NULL,claim_until=NULL,applied_revision=CASE WHEN $5 THEN $4 ELSE applied_revision END,verified_at=CASE WHEN $5 THEN now() ELSE verified_at END,next_attempt_at=CASE WHEN $5 AND revision=$4 THEN now()+interval '60 seconds' ELSE now()+interval '5 seconds' END WHERE room_name=$1 AND room_sid=$2 AND claim_id=$3")
        .bind(room).bind(&sid).bind(claim).bind(revision).bind(result.is_ok()).execute(&mut *tx).await?;
    tx.commit().await?;
    result?;
    Ok(Some(sid))
}

pub(super) fn spawn_recovery(state: &SharedState, jobs: &crate::jobs::Jobs) {
    if !state.livekit.configured {
        return;
    }
    let inventory = state.clone();
    jobs.spawn_periodic(
        "comms-room-inventory",
        crate::jobs::PeriodicCfg::every(Duration::from_secs(60)),
        move |_ctx| {
            let state = inventory.clone();
            async move {
                super::moderation::maintenance::refresh(&state)
                    .await
                    .map_err(|error| anyhow::anyhow!("{}", error.message))
            }
        },
    );
    let state = state.clone();
    jobs.spawn_periodic(
        "comms-room-metadata",
        crate::jobs::PeriodicCfg::every(Duration::from_secs(5)),
        move |_ctx| {
            let state = state.clone();
            async move {
                recover(&state)
                    .await
                    .map_err(|error| anyhow::anyhow!("{}", error.message))
            }
        },
    );
}

async fn recover(state: &CommsState) -> Result<(), ApiError> {
    // Durable due work includes apparently successful writes: a successful
    // acknowledgement is not proof that an older request cannot arrive later.
    let mut tx = durable::begin(&state.pool).await?;
    let due:Vec<String>=sqlx::query_scalar("SELECT room_name FROM ((SELECT room_name,next_attempt_at FROM social.room_metadata_projection WHERE next_attempt_at<=now() AND (claim_id IS NULL OR claim_until<now()) ORDER BY next_attempt_at,room_name LIMIT 16) UNION ALL (SELECT l.room_name,l.next_attempt_at FROM social.world_lobby_metadata l WHERE l.next_attempt_at<=now() AND NOT EXISTS(SELECT 1 FROM social.room_metadata_projection p WHERE p.room_name=l.room_name AND p.claim_id IS NOT NULL AND p.claim_until>=now()) ORDER BY l.next_attempt_at,l.room_name LIMIT 16)) due GROUP BY room_name ORDER BY min(next_attempt_at),room_name LIMIT 16")
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;
    use futures::StreamExt;
    futures::stream::iter(due)
        .for_each_concurrent(4, |room| async move {
            if let Err(error) = recover_room(state, &room).await {
                tracing::warn!(room, %error, "room metadata remains pending");
            }
        })
        .await;
    Ok(())
}

#[derive(PartialEq)]
struct ScheduleGuard {
    projection: Option<Value>,
    lobby: Option<Value>,
}

async fn schedule_guard(conn: &mut PgConnection, room: &str) -> Result<ScheduleGuard, sqlx::Error> {
    let projection = sqlx::query_scalar(
        "SELECT to_jsonb(p) FROM social.room_metadata_projection p WHERE room_name=$1",
    )
    .bind(room)
    .fetch_optional(&mut *conn)
    .await?;
    let lobby = sqlx::query_scalar(
        "SELECT to_jsonb(l) FROM social.world_lobby_metadata l WHERE room_name=$1",
    )
    .bind(room)
    .fetch_optional(conn)
    .await?;
    Ok(ScheduleGuard { projection, lobby })
}

async fn schedule_unchanged(
    pool: &PgPool,
    room: &str,
    before: &ScheduleGuard,
    absent: bool,
) -> Result<(), ApiError> {
    let mut tx = durable::begin(pool).await?;
    durable::lock_room(&mut tx, room).await?;
    if schedule_guard(&mut tx, room).await? == *before {
        // Inventory absence parks attempts, never physical or logical authority.
        // Exact snapshots also protect a concurrent claim, acknowledgement or wake.
        sqlx::query("UPDATE social.room_metadata_projection SET next_attempt_at=CASE WHEN $2 THEN 'infinity'::timestamptz ELSE now()+interval '30 seconds' END WHERE room_name=$1 AND (claim_id IS NULL OR claim_until<now())")
            .bind(room).bind(absent).execute(&mut *tx).await?;
        sqlx::query("UPDATE social.world_lobby_metadata SET next_attempt_at=CASE WHEN $2 THEN 'infinity'::timestamptz ELSE now()+interval '30 seconds' END WHERE room_name=$1 AND NOT EXISTS(SELECT 1 FROM social.room_metadata_projection p WHERE p.room_name=$1 AND p.claim_id IS NOT NULL AND p.claim_until>=now())")
            .bind(room).bind(absent).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn recover_room(state: &CommsState, room: &str) -> Result<(), ApiError> {
    let mut tx = durable::begin(&state.pool).await?;
    durable::lock_room(&mut tx, room).await?;
    let before = schedule_guard(&mut tx, room).await?;
    tx.commit().await?;
    let inventory = state.room_service().get_room_info(room).await;
    match inventory {
        Ok(None) => schedule_unchanged(&state.pool, room, &before, true).await,
        Ok(Some(_)) => {
            let result = project(state, room, None).await;
            if !matches!(result, Ok(Some(_))) {
                schedule_unchanged(&state.pool, room, &before, false).await?;
            }
            result.map(|_| ())
        }
        Err(e) => {
            schedule_unchanged(&state.pool, room, &before, false).await?;
            Err(unavailable(format_args!(
                "the provider's room read failed: {e}"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn parking_absent_scopes_preserves_authority_and_concurrent_wakes() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        sqlx::query("INSERT INTO social.room_metadata_projection(room_name,room_sid) SELECT 'absent-'||n,'RM_old' FROM generate_series(1,300) n").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled) SELECT room_name,room_sid,'retained',true FROM social.room_metadata_projection").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO social.world_lobby_metadata(room_name,initialized) VALUES('logical-only',true)").execute(&pool).await.unwrap();
        let began = std::time::Instant::now();
        for room in (1..=300)
            .map(|n| format!("absent-{n}"))
            .chain(["logical-only".to_owned()])
        {
            let mut conn = pool.acquire().await.unwrap();
            let before = schedule_guard(&mut conn, &room).await.unwrap();
            drop(conn);
            schedule_unchanged(&pool, &room, &before, true)
                .await
                .unwrap();
        }
        let due: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.room_metadata_projection WHERE next_attempt_at<=now()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(due, 0);
        let retained: i64 =
            sqlx::query_scalar("SELECT count(*) FROM social.room_presenters WHERE enabled")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(retained, 300);
        let logical_parked: bool = sqlx::query_scalar("SELECT initialized AND next_attempt_at='infinity'::timestamptz FROM social.world_lobby_metadata WHERE room_name='logical-only'").fetch_one(&pool).await.unwrap();
        assert!(logical_parked);
        for room in ["absent-1", "logical-only"] {
            let mut conn = pool.acquire().await.unwrap();
            let before = schedule_guard(&mut conn, room).await.unwrap();
            drop(conn);
            let mut tx = durable::begin(&pool).await.unwrap();
            durable::lock_room(&mut tx, room).await.unwrap();
            if room == "logical-only" {
                sqlx::query("UPDATE social.world_lobby_metadata SET revision=revision+1,next_attempt_at=now() WHERE room_name=$1").bind(room).execute(&mut *tx).await.unwrap();
            } else {
                dirty(&mut tx, room, "RM_old").await.unwrap();
            }
            tx.commit().await.unwrap();
            schedule_unchanged(&pool, room, &before, true)
                .await
                .unwrap();
            schedule_unchanged(&pool, room, &before, false)
                .await
                .unwrap();
        }
        let due: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.room_metadata_projection WHERE next_attempt_at<=now()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(due, 1);
        let logical_due: bool = sqlx::query_scalar("SELECT next_attempt_at<=now() FROM social.world_lobby_metadata WHERE room_name='logical-only'").fetch_one(&pool).await.unwrap();
        assert!(logical_due);
        eprintln!(
            "absent_scope_parking scopes=301 elapsed_ms={}",
            began.elapsed().as_millis()
        );
    }
}
