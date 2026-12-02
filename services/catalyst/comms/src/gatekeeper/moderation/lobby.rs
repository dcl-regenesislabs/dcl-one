//! Desired World lobby moderation, independent of physical room incarnation.
use crate::gatekeeper::{errors::ApiError, webhook::durable};
use chrono::NaiveDateTime;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};

pub(super) async fn prepare(
    conn: &mut PgConnection,
    room: Option<&str>,
) -> Result<NaiveDateTime, sqlx::Error> {
    if let Some(room) = room {
        if !matches!(
            crate::rooms::parse_room(room),
            Some(crate::rooms::ParsedRoom::WorldLobby(_))
        ) {
            return Err(sqlx::Error::Protocol(
                "Invalid canonical World lobby".into(),
            ));
        }
        durable::lock_room(conn, room).await?;
        sqlx::query(
            "INSERT INTO social.world_lobby_metadata(room_name) VALUES($1) ON CONFLICT DO NOTHING",
        )
        .bind(room)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query_scalar("SELECT timezone('UTC',clock_timestamp())")
        .fetch_one(conn)
        .await
}

async fn dirty(conn: &mut PgConnection, room: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE social.world_lobby_metadata SET revision=revision+1,next_attempt_at=now() WHERE room_name=$1")
        .bind(room).execute(&mut *conn).await?;
    sqlx::query("UPDATE social.room_metadata_projection SET revision=revision+1,next_attempt_at=now() WHERE room_name=$1")
        .bind(room).execute(conn).await?;
    Ok(())
}

pub(super) async fn apply(
    conn: &mut PgConnection,
    room: Option<&str>,
    field: &str,
    address: &str,
    enabled: bool,
    at: NaiveDateTime,
) -> Result<(), sqlx::Error> {
    let Some(room) = room else { return Ok(()) };
    let initialized: bool = sqlx::query_scalar(
        "SELECT initialized FROM social.world_lobby_metadata WHERE room_name=$1",
    )
    .bind(room)
    .fetch_one(&mut *conn)
    .await?;
    if initialized && !enabled {
        sqlx::query(
            "DELETE FROM social.world_lobby_members WHERE room_name=$1 AND field=$2 AND address=$3",
        )
        .bind(room)
        .bind(field)
        .bind(address)
        .execute(&mut *conn)
        .await?;
    } else {
        sqlx::query("INSERT INTO social.world_lobby_members(room_name,field,address,enabled,explicit_at) VALUES($1,$2,$3,$4,$5) ON CONFLICT(room_name,field,address) DO UPDATE SET enabled=EXCLUDED.enabled,explicit_at=EXCLUDED.explicit_at")
            .bind(room).bind(field).bind(address).bind(enabled).bind(at).execute(&mut *conn).await?;
    }
    dirty(conn, room).await
}

pub(in crate::gatekeeper) async fn registered(
    pool: &PgPool,
    room: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = durable::begin(pool).await?;
    let found = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM social.world_lobby_metadata WHERE room_name=$1)",
    )
    .bind(room)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(found)
}

/// Called only after the projector checked its observed SID under the room lock.
pub(in crate::gatekeeper) async fn seed_on(
    conn: &mut PgConnection,
    room: &str,
    metadata: &Map<String, Value>,
) -> Result<(), ApiError> {
    let initialized: Option<bool> = sqlx::query_scalar(
        "SELECT initialized FROM social.world_lobby_metadata WHERE room_name=$1",
    )
    .bind(room)
    .fetch_optional(&mut *conn)
    .await?;
    if initialized != Some(false) {
        return Ok(());
    }
    for field in ["sceneAdmins", "bannedAddresses"] {
        let values: Vec<String> = match metadata.get(field) {
            None => Vec::new(),
            Some(Value::Array(values)) => values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| ApiError::http(503, "Invalid World lobby metadata"))
                })
                .collect::<Result<_, _>>()?,
            _ => return Err(ApiError::http(503, "Invalid World lobby metadata")),
        };
        sqlx::query("INSERT INTO social.world_lobby_members(room_name,field,address,enabled) SELECT $1,$2,value,true FROM unnest($3::text[]) AS value ON CONFLICT DO NOTHING")
            .bind(room).bind(field).bind(values).execute(&mut *conn).await?;
    }
    sqlx::query("UPDATE social.world_lobby_metadata SET initialized=true WHERE room_name=$1")
        .bind(room)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM social.world_lobby_members WHERE room_name=$1 AND NOT enabled")
        .bind(room)
        .execute(&mut *conn)
        .await?;
    dirty(conn, room).await?;
    Ok(())
}

pub(in crate::gatekeeper) async fn fields(
    pool: &PgPool,
    room: &str,
) -> Result<Option<Map<String, Value>>, ApiError> {
    let mut tx = durable::begin(pool).await?;
    durable::lock_room(&mut tx, room).await?;
    let initialized: Option<bool> = sqlx::query_scalar(
        "SELECT initialized FROM social.world_lobby_metadata WHERE room_name=$1",
    )
    .bind(room)
    .fetch_optional(&mut *tx)
    .await?;
    let fields = match initialized {
        None => None,
        Some(false) => Some(Map::new()),
        Some(true) => {
            let rows: Vec<(String,String)> = sqlx::query_as("SELECT field,address FROM social.world_lobby_members WHERE room_name=$1 AND enabled ORDER BY field,address")
                .bind(room).fetch_all(&mut *tx).await?;
            Some(Map::from_iter(
                ["sceneAdmins", "bannedAddresses"].into_iter().map(|field| {
                    (
                        field.to_owned(),
                        json!(
                            rows.iter()
                                .filter(|(key, _)| key == field)
                                .map(|(_, address)| address)
                                .collect::<Vec<_>>()
                        ),
                    )
                }),
            ))
        }
    };
    tx.commit().await?;
    Ok(fields)
}

pub(super) async fn remove_on(
    conn: &mut PgConnection,
    room: &str,
    cutoff: NaiveDateTime,
) -> Result<(), sqlx::Error> {
    let previous: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query("SELECT set_config('lock_timeout',CASE WHEN current_setting('lock_timeout')::interval=interval '0' OR current_setting('lock_timeout')::interval>interval '1 second' THEN '1s' ELSE current_setting('lock_timeout') END,true)")
        .execute(&mut *conn).await?;
    prepare(conn, Some(room)).await?;
    sqlx::query("SELECT set_config('lock_timeout',$1,true)")
        .bind(previous)
        .execute(&mut *conn)
        .await?;
    let effective: NaiveDateTime = sqlx::query_scalar("UPDATE social.world_lobby_metadata SET initialized=true,removal_cutoff=GREATEST(removal_cutoff,$2) WHERE room_name=$1 RETURNING removal_cutoff")
        .bind(room).bind(cutoff).fetch_one(&mut *conn).await?;
    sqlx::query("DELETE FROM social.world_lobby_members WHERE room_name=$1 AND (NOT enabled OR explicit_at IS NULL OR explicit_at<=$2)")
        .bind(room).bind(effective).execute(&mut *conn).await?;
    dirty(conn, room).await
}
