//! World avatar admission for authenticated Pulse connections. The client sends the realm it
//! received, while Pulse supplies the wallet and session it verified during authentication.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::Address;
use crate::access::{Access, WorldAdmission};
use crate::gatekeeper::SharedState;
use crate::interfaces::AvatarWorld;
use crate::world_identity::WorldName;

pub(crate) const PATH: &str = "/internal/pulse/avatar-admission/v1";
const MAX_LEASE_MS: i64 = 10_000;

#[derive(Serialize, Deserialize)]
pub(crate) struct Request<'a> {
    pub realm: &'a str,
    pub wallet: &'a str,
    pub session: &'a str,
}

#[derive(Deserialize)]
pub(crate) struct IncomingRequest {
    realm: String,
    wallet: String,
    session: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Lease {
    pub valid_for_ms: u64,
}

pub(crate) async fn authorize(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(request): Json<IncomingRequest>,
) -> Result<Json<Lease>, StatusCode> {
    if !crate::auth::admin_bearer::matches(state.settings.moderator_token.as_deref(), &headers) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let (Ok(wallet), Ok(session)) = (
        Address::parse(&request.wallet),
        Address::parse(&request.session),
    ) else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if request.realm.trim().is_empty() || request.realm.len() > 1024 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let verdict = tokio::time::timeout(
        std::time::Duration::from_millis(850),
        admission(&state, &request.realm, &wallet, &session),
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    match verdict {
        Ok(lease) => Ok(Json(lease)),
        Err(StatusCode::FORBIDDEN) => Ok(Json(Lease { valid_for_ms: 0 })),
        Err(status) => Err(status),
    }
}

async fn admission(
    state: &SharedState,
    realm: &str,
    wallet: &Address,
    session: &Address,
) -> Result<Lease, StatusCode> {
    let unavailable = |_| StatusCode::SERVICE_UNAVAILABLE;
    let world = match state
        .scenes
        .avatar_world(realm)
        .await
        .map_err(unavailable)?
    {
        AvatarWorld::Ambiguous | AvatarWorld::OtherRealm => return Err(StatusCode::FORBIDDEN),
        AvatarWorld::World(world) => world,
    };
    let now = chrono::Utc::now().naive_utc();
    let ban = crate::gatekeeper::moderation::admission_ban(
        state.policy.as_ref(),
        state.bans.as_ref(),
        wallet,
        None,
        None,
        now,
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if ban.is_some()
        || state.deny_list.is_denied(wallet.as_str()).await
        || !matches!(
            state
                .policy
                .world_admission(&world, now)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
            WorldAdmission::Open(_)
        )
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let valid_for_ms = match state
        .policy
        .can_access(&world, wallet, None, None, None, now)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    {
        Access::Allowed(_) => Ok(MAX_LEASE_MS as u64),
        Access::InvalidSecret => password_lease(&state.pool, &world, wallet, session)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .ok_or(StatusCode::FORBIDDEN),
        Access::NotAllowed | Access::Banned(_) => Err(StatusCode::FORBIDDEN),
    }?;
    Ok(Lease { valid_for_ms })
}

pub(super) async fn record_password_admission(
    pool: &PgPool,
    world: &WorldName,
    wallet: &Address,
    session: &str,
    started: chrono::NaiveDateTime,
    expires: chrono::DateTime<chrono::Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO social.pulse_world_password_admissions AS permit (world_name, wallet, session, authorized_at, expires_at) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (world_name,wallet,session) DO UPDATE SET authorized_at=EXCLUDED.authorized_at, expires_at=EXCLUDED.expires_at WHERE permit.authorized_at < EXCLUDED.authorized_at")
        .bind(world.key()).bind(wallet.as_str()).bind(session).bind(started).bind(expires)
        .execute(pool).await?;
    Ok(())
}

async fn password_lease(
    pool: &PgPool,
    world: &WorldName,
    wallet: &Address,
    session: &Address,
) -> Result<Option<u64>, sqlx::Error> {
    let ttl = sqlx::query_scalar::<_, i64>(
        "SELECT LEAST($4, floor(extract(epoch FROM (p.expires_at-clock_timestamp()))*1000)::bigint)
         FROM social.pulse_world_password_admissions p
         LEFT JOIN social.world_access_rechecks r USING (world_name)
         WHERE p.world_name=$1 AND p.wallet=$2 AND p.session=$3
           AND p.expires_at>clock_timestamp()
           AND (r.changed_at IS NULL OR p.authorized_at>r.changed_at)",
    )
    .bind(world.key())
    .bind(wallet.as_str())
    .bind(session.as_str())
    .bind(MAX_LEASE_MS)
    .fetch_optional(pool)
    .await?;
    Ok(ttl
        .and_then(|ms| u64::try_from(ms).ok())
        .filter(|ms| *ms > 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeDelta, Utc};

    #[tokio::test]
    async fn pulse_password_admission_is_bound_to_world_wallet_and_session_and_revoked_by_edits() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let world = WorldName::parse(&format!("pulse-{}.dcl.eth", uuid::Uuid::new_v4())).unwrap();
        let other_world = WorldName::parse("another.dcl.eth").unwrap();
        let wallet = Address::parse("0x1111111111111111111111111111111111111111").unwrap();
        let session = Address::parse("0x2222222222222222222222222222222222222222").unwrap();
        let stranger = Address::parse("0x3333333333333333333333333333333333333333").unwrap();
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES($1)")
            .bind(world.key())
            .execute(&pool)
            .await
            .unwrap();
        let issued = Utc::now();
        record_password_admission(
            &pool,
            &world,
            &wallet,
            session.as_str(),
            issued.naive_utc(),
            issued + TimeDelta::hours(1),
        )
        .await
        .unwrap();
        assert_eq!(
            password_lease(&pool, &world, &wallet, &session)
                .await
                .unwrap(),
            Some(MAX_LEASE_MS as u64)
        );
        assert!(
            password_lease(&pool, &world, &wallet, &stranger)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            password_lease(&pool, &world, &stranger, &session)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            password_lease(&pool, &other_world, &wallet, &session)
                .await
                .unwrap()
                .is_none()
        );
        sqlx::query("INSERT INTO social.world_access_rechecks(world_name, changed_at) VALUES($1,$2) ON CONFLICT(world_name) DO UPDATE SET changed_at=EXCLUDED.changed_at")
            .bind(world.key()).bind(issued.naive_utc()).execute(&pool).await.unwrap();
        assert!(
            password_lease(&pool, &world, &wallet, &session)
                .await
                .unwrap()
                .is_none()
        );
    }
}
