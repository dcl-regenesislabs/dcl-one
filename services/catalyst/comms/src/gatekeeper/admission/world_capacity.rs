//! Reservations for the initial player JWTs issued by Catalyst.
use crate::gatekeeper::CommsState;
use crate::presence::{ADMISSION_TTL, Presence, Scope};
use crate::shared::livekit::{AccessToken, TOKEN_LEEWAY, WORLD_ADMISSION_GRANT};
use crate::world_identity::WorldName;
use futures::TryStreamExt;
use hmac::{Hmac, KeyInit, Mac};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

const SOURCE_LIMIT: usize = 4;
const DATABASE_DEADLINE: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub(super) enum CapacityError {
    #[error("World is full")]
    Full,
    #[error("Too many pending World player grants")]
    PendingLimit,
    #[error(transparent)]
    Unavailable(anyhow::Error),
    #[error(transparent)]
    Signing(anyhow::Error),
}

#[derive(Debug)]
struct Grant {
    id: Uuid,
    issued: i64,
    marked: bool,
}

#[derive(Debug)]
enum Decision {
    Granted(Grant),
    Full,
    PendingLimit,
    Refresh,
}

fn source_key(state: &CommsState) -> Vec<u8> {
    let Some(source) = crate::shared::eip1654_budget::current_source() else {
        return Vec::new();
    };
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(state.livekit.api_secret.as_bytes())
        .expect("HMAC accepts keys of any length");
    mac.update(b"dcl-world-player-source-v1\0");
    mac.update(crate::shared::client_ip::source_key(&source).as_bytes());
    mac.finalize().into_bytes().to_vec()
}

pub(super) async fn mint(
    state: &CommsState,
    world: &WorldName,
    scenes: bool,
    token: AccessToken,
) -> Result<String, CapacityError> {
    // Every UUID has the same encoded length. Decide whether the relay can
    // carry the extra attribute at the actual signed issue time.
    let token = token.with_attribute(WORLD_ADMISSION_GRANT, Uuid::nil().to_string());
    let read = || state.presence.admission_roster(state, world.key(), scenes);
    let first = read()
        .await
        .map_err(|e| CapacityError::Unavailable(e.into()))?;
    let limit = state.world_mint.max_users_per_world;
    if first.count >= limit {
        return Err(CapacityError::Full);
    }
    let source = source_key(state);
    let issue = async {
        for attempt in 0..2 {
            if attempt > 0 {
                // The transaction has rolled back. RoomService may need another pool checkout.
                read()
                    .await
                    .map_err(|e| CapacityError::Unavailable(e.into()))?;
            }
            match reserve_on(
                &state.pool,
                world,
                scenes,
                &token,
                &state.presence,
                limit,
                &source,
            )
            .await
            .map_err(CapacityError::Unavailable)?
            {
                Decision::Granted(grant) => return Ok(grant),
                Decision::Full => return Err(CapacityError::Full),
                Decision::PendingLimit => return Err(CapacityError::PendingLimit),
                Decision::Refresh => {}
            }
        }
        Err(CapacityError::Unavailable(anyhow::anyhow!(
            "World occupancy changed during admission"
        )))
    };
    let grant = tokio::time::timeout(DATABASE_DEADLINE, issue)
        .await
        .map_err(|e| CapacityError::Unavailable(e.into()))??;
    let mut token = token;
    if grant.marked {
        token
            .attributes
            .insert(WORLD_ADMISSION_GRANT.to_owned(), grant.id.to_string());
    } else {
        token.attributes.remove(WORLD_ADMISSION_GRANT);
    }
    token
        .to_jwt_at(u64::try_from(grant.issued).map_err(|e| CapacityError::Signing(e.into()))?)
        .map_err(|e| CapacityError::Signing(e.into()))
}

fn marker_fits(token: &AccessToken, issued: i64) -> anyhow::Result<bool> {
    let jwt = token.to_jwt_at(u64::try_from(issued)?)?;
    Ok(jwt.rsplit_once('.').is_some_and(|(claims, _)| {
        claims.len() <= crate::protocol::room_authority::MAX_CLAIMS_BYTES
    }))
}

async fn reserve_on(
    pool: &PgPool,
    world: &WorldName,
    scenes: bool,
    token: &AccessToken,
    presence: &Presence,
    limit: i64,
    source: &[u8],
) -> anyhow::Result<Decision> {
    let room = token.grants.room.as_str();
    let identity = token.identity.as_str();
    let margin = i64::try_from(TOKEN_LEEWAY + 1 + ADMISSION_TTL.as_secs())?;
    let lifetime = i64::try_from(token.ttl.as_secs())? + margin;
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    sqlx::query("SET LOCAL lock_timeout = '125ms'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '500ms'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('world-admission:' || $1, $2))")
        .bind(world.key())
        .bind(i64::from(scenes))
        .execute(&mut *tx)
        .await?;
    // The catalogue can remove this World while policy is being read. Its
    // original room credentials survive removal and still charge a later
    // catalogue entry bearing the same name.
    sqlx::query("SELECT 1 FROM worlds.worlds WHERE name=$1 FOR KEY SHARE")
        .bind(world.key())
        .fetch_one(&mut *tx)
        .await?;
    // Redemption does not need the scope lock. Fence the target row so its
    // generation cannot change between this decision and the token write.
    sqlx::query(
        "SELECT 1 FROM social.world_admission_reservations
                 WHERE world_name=$1 AND scenes=$2 AND room=$3 AND identity=$4 FOR UPDATE",
    )
    .bind(world.key())
    .bind(scenes)
    .bind(room)
    .bind(identity)
    .execute(&mut *tx)
    .await?;
    let clock: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    let scope = if scenes {
        Scope::Scenes(world.key().into())
    } else {
        Scope::Lobby(world.key().into())
    };
    let Some(roster) = presence.cached_admission(&scope) else {
        return Ok(Decision::Refresh);
    };
    if roster.count >= limit {
        return Ok(Decision::Full);
    }
    // The database's clock was read before measuring this monotonic age. A
    // sample whose lower bound follows redemption can account for that seat
    // entirely through its roster. Older samples still need the SQL seat.
    let observed_after = clock - chrono::TimeDelta::from_std(roster.age())?;
    let members: HashSet<_> = roster.occupants().collect();
    let confirmed: HashMap<_, _> = roster
        .redemptions()
        .map(|(r, i, id, joined)| ((r, i), (id, joined)))
        .collect();
    let current = confirmed.get(&(room, identity)).copied();
    let mut reuse = None;
    let mut charge_source = source.to_vec();
    let observed = members.contains(&(room, identity));
    let mut reused_connection = false;
    let mut charged = roster.count;
    let mut pending_wallet = false;
    let mut pending_source = 0;
    let mut same_pending = false;
    let mut confirmations = Vec::new();
    let mut same_slot = observed;
    let mut holds = sqlx::query_as::<_, (String, String, Vec<u8>, bool, Uuid, bool, i64, i64)>(
        "SELECT room, identity, source_key, redeemed_at IS NULL, grant_id,
                redeemed_at IS NULL OR redeemed_at >= $3,
                ceil(extract(epoch FROM created_at) * 1000)::bigint,
                floor(extract(epoch FROM expires_at))::bigint
         FROM social.world_admission_reservations
         WHERE world_name=$1 AND scenes=$2 AND expires_at > $5
           AND (redeemed_at IS NULL OR redeemed_at >= $3 OR grant_id=$4)",
    )
    .bind(world.key())
    .bind(scenes)
    .bind(observed_after)
    .bind(current.map(|(id, _)| id))
    .bind(clock)
    .fetch(&mut *tx);
    while let Some((
        held_room,
        held_identity,
        held_source,
        pending,
        grant,
        charges,
        created_ms,
        expiry,
    )) = holds.try_next().await?
    {
        let target = (held_room.as_str(), held_identity.as_str());
        let exact = confirmed
            .get(&target)
            .is_some_and(|(id, joined)| *id == grant && *joined >= created_ms);
        let usable = expiry > clock.timestamp() + margin;
        if charges && !members.contains(&target) {
            charged += 1;
            if charged > limit {
                return Ok(Decision::Full);
            }
        }
        if target == (room, identity) {
            same_slot |= charges;
            reused_connection |= exact && usable;
            if usable && (pending || exact) {
                reuse = Some(Grant {
                    id: grant,
                    issued: expiry - lifetime,
                    marked: true,
                });
            }
            if pending && !exact {
                charge_source.clone_from(&held_source);
            }
        }
        if pending && exact {
            confirmations.push(grant);
        }
        if pending && !exact {
            pending_wallet |= held_identity == identity;
            pending_source += usize::from(held_source == source);
            same_pending |= target == (room, identity);
        }
    }
    drop(holds);
    if charged == limit && !same_slot {
        return Ok(Decision::Full);
    }
    let marker_allowed = marker_fits(
        token,
        reuse.as_ref().map_or(clock.timestamp(), |g| g.issued),
    )?;
    if !marker_allowed {
        // A replacement for an already-confirmed session needs a pending
        // seat of its own. A retry of a pending seat keeps its original life.
        if same_pending {
            if let Some(prior) = &mut reuse {
                prior.marked = false;
            }
        } else {
            reuse = None;
        }
        reused_connection = false;
    }
    if !reused_connection && !same_pending && (pending_wallet || pending_source >= SOURCE_LIMIT) {
        return Ok(Decision::PendingLimit);
    }
    if !confirmations.is_empty() {
        sqlx::query("UPDATE social.world_admission_reservations SET redeemed_at=$2 WHERE grant_id=ANY($1) AND redeemed_at IS NULL")
            .bind(confirmations).bind(clock).execute(&mut *tx).await?;
    }
    let grant = if let Some(grant) = reuse {
        grant
    } else {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO social.world_admission_reservations AS r
                (world_name, scenes, room, identity, grant_id, source_key, created_at, expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7, date_trunc('second', $7::timestamptz) + $8::bigint * interval '1 second')
             ON CONFLICT (world_name, scenes, room, identity) DO UPDATE SET
                grant_id=excluded.grant_id, source_key=excluded.source_key, created_at=excluded.created_at,
                expires_at=excluded.expires_at, redeemed_at=NULL"
        ).bind(world.key()).bind(scenes).bind(room).bind(identity).bind(id)
         .bind(charge_source).bind(clock).bind(lifetime).execute(&mut *tx).await?;
        Grant {
            id,
            issued: clock.timestamp(),
            marked: marker_allowed,
        }
    };
    sqlx::query(
        "DELETE FROM social.world_admission_reservations WHERE ctid IN (
            SELECT ctid FROM social.world_admission_reservations
            WHERE expires_at <= statement_timestamp() ORDER BY expires_at LIMIT 4 FOR UPDATE SKIP LOCKED)"
    ).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Decision::Granted(grant))
}

/// The roster is already published. Retain pending grants when their positive
/// evidence cannot be recorded and let later observations reconcile them.
pub(crate) async fn observe_inventory(pool: &PgPool, grants: &[(&str, &str, Uuid, i64)]) {
    if grants.is_empty() {
        return;
    }
    match tokio::time::timeout(DATABASE_DEADLINE, observe(pool, grants)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "failed to record observed World player grants"),
        Err(_) => tracing::warn!("recording observed World player grants timed out"),
    }
}

/// The provider observed a matching room and wallet session that started
/// after this grant was issued. The first confirmation fixes the handover time.
pub(crate) async fn observe(
    pool: &PgPool,
    grants: &[(&str, &str, Uuid, i64)],
) -> Result<(), sqlx::Error> {
    for batch in grants.chunks(256) {
        let rooms: Vec<_> = batch.iter().map(|(room, _, _, _)| *room).collect();
        let wallets: Vec<_> = batch.iter().map(|(_, identity, _, _)| *identity).collect();
        let ids: Vec<_> = batch.iter().map(|(_, _, id, _)| *id).collect();
        let joined: Vec<_> = batch.iter().map(|(_, _, _, ms)| *ms).collect();
        sqlx::query(
            "UPDATE social.world_admission_reservations r SET redeemed_at = statement_timestamp()
             FROM unnest($1::text[], $2::text[], $3::uuid[], $4::bigint[]) AS seen(room, identity, id, joined_ms)
             WHERE r.grant_id=seen.id AND r.room=seen.room AND r.identity=seen.identity
               AND seen.joined_ms >= ceil(extract(epoch FROM r.created_at) * 1000)
               AND r.redeemed_at IS NULL AND r.expires_at > statement_timestamp()"
        ).bind(rooms).bind(wallets).bind(ids).bind(joined)
         .execute(pool).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::livekit::join_grants;

    fn token(room: &str, identity: &str) -> AccessToken {
        AccessToken::new("key", "secret", identity, join_grants(room))
            .with_attribute(WORLD_ADMISSION_GRANT, Uuid::nil().to_string())
    }

    async fn world(pool: &PgPool) -> WorldName {
        let world = WorldName::parse(&format!("capacity-{}.dcl.eth", Uuid::new_v4())).unwrap();
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES($1)")
            .bind(world.key())
            .execute(pool)
            .await
            .unwrap();
        world
    }

    fn empty() -> Presence {
        let presence = Presence::new();
        presence.complete_empty_fixture();
        presence
    }

    impl Decision {
        fn grant(self) -> Grant {
            match self {
                Self::Granted(grant) => grant,
                _ => panic!("player should be admitted"),
            }
        }
    }

    #[test]
    fn marker_preserves_the_maximum_relay_proof() {
        use crate::protocol::room_authority::MAX_CLAIMS_BYTES;
        let at = 1_800_000_000;
        let mut player = token("scene", "wallet");
        let mut low = 0;
        let mut high = MAX_CLAIMS_BYTES;
        while low < high {
            let mid = (low + high) / 2;
            player.name = Some("x".repeat(mid));
            if marker_fits(&player, at).unwrap() {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let name = "x".repeat(low);
        player.name = Some(name.clone());
        assert!(!marker_fits(&player, at).unwrap());
        player.attributes.remove(WORLD_ADMISSION_GRANT);
        let jwt = player.to_jwt_at(u64::try_from(at).unwrap()).unwrap();
        assert!(jwt.rsplit_once('.').unwrap().0.len() <= MAX_CLAIMS_BYTES);
        assert_eq!(
            crate::shared::livekit::decode_jwt_payload(&jwt)["name"],
            name
        );
    }

    #[tokio::test]
    async fn waiting_replica_counts_a_reservation_committed_after_its_lock_request() {
        let Some(pool) = crate::db::scratch::pool(3).await else {
            return;
        };
        let label = format!("capacity-lock-{}", Uuid::new_v4());
        let replica = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(
                pool.connect_options()
                    .as_ref()
                    .clone()
                    .application_name(&label),
            )
            .await
            .unwrap();
        sqlx::query("SET default_transaction_isolation='repeatable read'")
            .execute(&replica)
            .await
            .unwrap();
        // Retry only a test-runner stall past the handler's short lock deadline.
        for _ in 0..5 {
            let w = world(&pool).await;
            let mut first = pool.begin().await.unwrap();
            sqlx::query(
                "SELECT pg_advisory_xact_lock(hashtextextended('world-admission:' || $1, 0))",
            )
            .bind(w.key())
            .execute(&mut *first)
            .await
            .unwrap();
            sqlx::query("INSERT INTO social.world_admission_reservations(world_name,scenes,room,identity,expires_at)
                VALUES($1,false,'lobby','one',clock_timestamp()+interval '5 minutes')")
                .bind(w.key()).execute(&mut *first).await.unwrap();
            let next = replica.clone();
            let waiter = tokio::spawn(async move {
                reserve_on(
                    &next,
                    &w,
                    false,
                    &token("lobby", "two"),
                    &empty(),
                    1,
                    b"source",
                )
                .await
            });
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                    WHERE application_name=$1 AND wait_event_type='Lock')",
                )
                .bind(&label)
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting || waiter.is_finished() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            first.commit().await.unwrap();
            match waiter.await.unwrap() {
                Ok(Decision::Full) => return,
                Err(error)
                    if error
                        .downcast_ref::<sqlx::Error>()
                        .and_then(sqlx::Error::as_database_error)
                        .is_some_and(|db| db.code().as_deref() == Some("55P03")) => {}
                other => panic!("the waiter did not see the first reservation: {other:?}"),
            }
        }
        panic!("no waiter acquired the released scope lock within its deadline");
    }

    #[tokio::test]
    async fn pending_source_and_wallet_budgets_allow_exact_retries_and_expiry_rotation() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let world = world(&pool).await;
        let p = empty();
        let a = token("scene-a", "one");
        let first = reserve_on(&pool, &world, true, &a, &p, 10, b"source")
            .await
            .unwrap()
            .grant();
        let retry = reserve_on(&pool, &world, true, &a, &p, 10, b"other")
            .await
            .unwrap()
            .grant();
        assert_eq!((retry.id, retry.issued), (first.id, first.issued));
        let b = token("scene-b", "one");
        assert!(matches!(
            reserve_on(&pool, &world, true, &b, &p, 10, b"other")
                .await
                .unwrap(),
            Decision::PendingLimit
        ));
        for i in 1..SOURCE_LIMIT {
            reserve_on(
                &pool,
                &world,
                true,
                &token("scene-a", &format!("wallet-{i}")),
                &p,
                10,
                b"source",
            )
            .await
            .unwrap()
            .grant();
        }
        assert!(matches!(
            reserve_on(
                &pool,
                &world,
                true,
                &token("scene-a", "extra"),
                &p,
                10,
                b"source"
            )
            .await
            .unwrap(),
            Decision::PendingLimit
        ));
        // Even an already-charged wallet is refused when the operator lowers the ceiling below usage.
        assert!(matches!(
            reserve_on(&pool, &world, true, &a, &p, 2, b"other")
                .await
                .unwrap(),
            Decision::Full
        ));
        let margin = i64::try_from(TOKEN_LEEWAY + 1 + ADMISSION_TTL.as_secs()).unwrap();
        sqlx::query("UPDATE social.world_admission_reservations SET expires_at=date_trunc('second',clock_timestamp())+$2::bigint*interval '1 second' WHERE grant_id=$1")
            .bind(first.id).bind(margin).execute(&pool).await.unwrap();
        let rotated = reserve_on(&pool, &world, true, &a, &p, 10, b"other")
            .await
            .unwrap()
            .grant();
        assert_ne!(rotated.id, first.id);
        let (source, expires): (Vec<u8>,i64) = sqlx::query_as("SELECT source_key,extract(epoch FROM expires_at)::bigint FROM social.world_admission_reservations WHERE grant_id=$1")
            .bind(rotated.id).fetch_one(&pool).await.unwrap();
        assert_eq!(source, b"source");
        assert_eq!(
            expires,
            rotated.issued + i64::try_from(a.ttl.as_secs()).unwrap() + margin
        );
    }

    #[tokio::test]
    async fn a_redeemed_seat_counts_through_the_roster_observation_boundary() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let world = world(&pool).await;
        // Pin the database clock on this fixture's only connection.
        sqlx::raw_sql(
            "CREATE SCHEMA fixture;
             CREATE FUNCTION fixture.clock_timestamp() RETURNS timestamptz
               LANGUAGE sql AS $$ SELECT timestamptz '2025-01-01 00:00:02+00' $$;
             SET search_path = fixture, pg_catalog, content, meta",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO social.world_admission_reservations
               (world_name, scenes, room, identity, created_at, redeemed_at, expires_at)
             VALUES ($1, true, 'scene-a', 'one', clock_timestamp() - interval '3 seconds',
                     clock_timestamp() - interval '2 seconds', clock_timestamp() + interval '5 minutes')",
        )
        .bind(world.key())
        .execute(&pool)
        .await
        .unwrap();

        // Keep paused time from auto-advancing while PostgreSQL handles I/O.
        tokio::time::pause();
        let keep_awake = tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        });
        let older = empty();
        tokio::time::advance(Duration::from_micros(1)).await;
        let equal = empty();
        tokio::time::advance(Duration::from_micros(1)).await;
        let newer = empty();
        tokio::time::advance(Duration::from_secs(2) - Duration::from_micros(1)).await;
        let next = token("scene-b", "two");
        for (when, roster) in [("before", &older), ("at", &equal)] {
            let decision = reserve_on(&pool, &world, true, &next, roster, 1, b"other")
                .await
                .unwrap();
            assert!(
                matches!(decision, Decision::Full),
                "roster sampled {when} redemption must still charge the seat, got {decision:?}"
            );
        }
        reserve_on(&pool, &world, true, &next, &newer, 1, b"other")
            .await
            .unwrap()
            .grant();
        keep_awake.abort();
    }

    #[tokio::test]
    async fn scene_hop_requires_matching_grant_and_session_and_respects_earlier_empty_rosters() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let world = world(&pool).await;
        let before = empty();
        let a = token("scene-a", "one");
        let b = token("scene-b", "one");
        let first = reserve_on(&pool, &world, true, &a, &before, 1, b"source")
            .await
            .unwrap()
            .grant();
        let start: i64 = sqlx::query_scalar("SELECT ceil(extract(epoch FROM created_at)*1000)::bigint FROM social.world_admission_reservations WHERE grant_id=$1")
            .bind(first.id).fetch_one(&pool).await.unwrap();
        let wrong = [
            ("scene-a", "one", first.id, start - 1),
            ("scene-b", "one", first.id, start),
            ("scene-a", "two", first.id, start),
            ("scene-a", "one", Uuid::new_v4(), start),
        ];
        observe(&pool, &wrong).await.unwrap();
        assert!(matches!(
            reserve_on(&pool, &world, true, &b, &empty(), 2, b"other")
                .await
                .unwrap(),
            Decision::PendingLimit
        ));
        observe(&pool, &[("scene-a", "one", first.id, start)])
            .await
            .unwrap();
        assert!(matches!(
            reserve_on(&pool, &world, true, &b, &before, 1, b"other")
                .await
                .unwrap(),
            Decision::Full
        ));
        // Model a later roster after the redeemed hold has aged. The SQL clock
        // precedes the response, so subtracting the roster's monotonic age can
        // otherwise put the sample before redemption on a busy runner.
        let aged = sqlx::query(
            "UPDATE social.world_admission_reservations
             SET created_at=created_at-interval '10 seconds',
                 redeemed_at=redeemed_at-interval '10 seconds'
             WHERE grant_id=$1 AND redeemed_at IS NOT NULL",
        )
        .bind(first.id)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(aged.rows_affected(), 1);
        let moved = reserve_on(&pool, &world, true, &b, &empty(), 1, b"other")
            .await
            .unwrap()
            .grant();
        observe(&pool, &[("scene-b", "one", first.id, start)])
            .await
            .unwrap();
        let pending: bool = sqlx::query_scalar(
            "SELECT redeemed_at IS NULL FROM social.world_admission_reservations WHERE grant_id=$1",
        )
        .bind(moved.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(pending);
    }

    #[tokio::test]
    async fn confirmed_reissues_keep_the_expiry_and_unmarked_replacements_hold_a_pending_slot() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let world = world(&pool).await;
        let p = empty();
        let token = token("scene-a", "one");
        let first = reserve_on(&pool, &world, true, &token, &p, 2, b"source")
            .await
            .unwrap()
            .grant();
        let start: i64 = sqlx::query_scalar("SELECT ceil(extract(epoch FROM created_at)*1000)::bigint FROM social.world_admission_reservations WHERE grant_id=$1")
            .bind(first.id).fetch_one(&pool).await.unwrap();
        p.peer_joined_with_grant("one", world.key(), "scene-a", true, first.id, start);
        let reused = reserve_on(&pool, &world, true, &token, &p, 2, b"source")
            .await
            .unwrap()
            .grant();
        assert_eq!((reused.id, reused.issued), (first.id, first.issued));
        assert!(reused.marked);
        let confirmed: bool = sqlx::query_scalar("SELECT redeemed_at IS NOT NULL FROM social.world_admission_reservations WHERE grant_id=$1")
            .bind(first.id).fetch_one(&pool).await.unwrap();
        assert!(confirmed);
        let mut large = token;
        large.name = Some("a".repeat(crate::protocol::room_authority::MAX_CLAIMS_BYTES));
        let next = reserve_on(&pool, &world, true, &large, &p, 2, b"source")
            .await
            .unwrap()
            .grant();
        assert!(!next.marked);
        assert_ne!(next.id, first.id);
        let retried = reserve_on(&pool, &world, true, &large, &empty(), 2, b"other")
            .await
            .unwrap()
            .grant();
        assert!(!retried.marked);
        assert_eq!((next.id, next.issued), (retried.id, retried.issued));
        let pending: bool = sqlx::query_scalar(
            "SELECT redeemed_at IS NULL FROM social.world_admission_reservations WHERE grant_id=$1",
        )
        .bind(next.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(pending);
    }

    #[tokio::test]
    async fn presence_of_a_previous_session_cannot_redeem_a_new_grant() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let world = world(&pool).await;
        let prior = empty();
        prior.peer_joined("one", world.key(), "scene-a", true);
        let grant = reserve_on(
            &pool,
            &world,
            true,
            &token("scene-a", "one"),
            &prior,
            2,
            b"source",
        )
        .await
        .unwrap()
        .grant();
        let other_replica = crate::db::scratch::pool(1).await.unwrap();
        assert!(matches!(
            reserve_on(
                &other_replica,
                &world,
                true,
                &token("scene-b", "two"),
                &empty(),
                1,
                b"source"
            )
            .await
            .unwrap(),
            Decision::Full
        ));
        let pending: bool = sqlx::query_scalar(
            "SELECT redeemed_at IS NULL FROM social.world_admission_reservations WHERE grant_id=$1",
        )
        .bind(grant.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(pending);
    }

    #[tokio::test]
    async fn expiration_is_bounded_and_recreated_worlds_keep_still_usable_room_grants() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let w = world(&pool).await;
        sqlx::query("INSERT INTO social.world_admission_reservations(world_name,scenes,room,identity,expires_at)
             SELECT $1,true,'scene',n::text,clock_timestamp()-interval '1 hour' FROM generate_series(1,7) n")
            .bind(w.key()).execute(&pool).await.unwrap();
        reserve_on(
            &pool,
            &w,
            true,
            &token("scene", "admitted"),
            &empty(),
            1,
            b"source",
        )
        .await
        .unwrap()
        .grant();
        let remaining: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.world_admission_reservations WHERE world_name=$1",
        )
        .bind(w.key())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(remaining, 4);
        sqlx::query("DELETE FROM worlds.worlds WHERE name=$1")
            .bind(w.key())
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            reserve_on(
                &pool,
                &w,
                true,
                &token("scene", "later"),
                &empty(),
                1,
                b"source"
            )
            .await
            .is_err()
        );
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES($1)")
            .bind(w.key())
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            reserve_on(
                &pool,
                &w,
                true,
                &token("scene", "later"),
                &empty(),
                1,
                b"source"
            )
            .await
            .unwrap(),
            Decision::Full
        ));
        sqlx::query("UPDATE social.world_admission_reservations SET expires_at=statement_timestamp() WHERE world_name=$1").bind(w.key()).execute(&pool).await.unwrap();
        reserve_on(
            &pool,
            &w,
            true,
            &token("scene", "later"),
            &empty(),
            1,
            b"source",
        )
        .await
        .unwrap()
        .grant();
    }
}
