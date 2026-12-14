//! The stable identity of a world scene (`explore.world_scene_place`), its
//! shared place UUID used by discovery and storage, kept by
//! Places' overlap rule (`decentraland/places` at
//! `ba6674f6f13c2715be3e480d4b01b6979cde79fc`,
//! `src/entities/CheckScenes/task/resolveWorldDeployment.ts`, the source of the
//! place id the old world-storage keyed rows on): a scene now standing on a
//! footprint that overlaps exactly one active identity of its world keeps it,
//! and the identity takes the new footprint (a moved base included); one
//! overlapping none or several gets a new identity, and every overlapped one
//! is deactivated. A new identity is derived from the deployment that creates
//! it ([`super::world_deployment_place_id`]), the value Places derives too;
//! the identities minted before that rule are random and stay as they are.
//! Every `worlds.world_scenes` write calls [`assign`] for the scenes it wrote
//! and [`retire_orphans`] after its deletes, in its own transaction under the
//! world row; storage rows are never deleted here.

use sqlx::PgConnection;
use uuid::Uuid;

/// Shared read binding: an active place refers to precisely one live
/// deployment in the same world. Catalogue freshness and discovery use this
/// same relation rather than guessing locality from the world alone.
pub const BOUND_WORLD_SCENE_FROM: &str = "FROM explore.world_scene_place p \
    JOIN worlds.world_scenes s ON p.active AND s.world_name = p.world_name AND s.entity_id = p.entity_id \
    JOIN worlds.worlds w ON w.name = p.world_name";

/// Whether catalogue id `column` names a world-scene identity, in any UUID
/// spelling (`urn:uuid:`, any case); such a scene shadows that row.
pub fn is_scene_id_sql(column: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM explore.world_scene_place scene WHERE scene.identity = CASE WHEN pg_input_is_valid(regexp_replace({column}, '^urn:uuid:', '', 'i'), 'uuid') THEN regexp_replace({column}, '^urn:uuid:', '', 'i')::uuid END)"
    )
}

pub const LOCAL_WORLD_SCENE: &str = "(s.mirror_source IS NULL AND w.mirror_source IS NULL)";

/// Locks the active identities of `worlds` in identity order, the order the
/// ranking writes take, so a reconcile and a ranking replace cannot deadlock.
async fn lock_worlds(conn: &mut PgConnection, worlds: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT 1 FROM explore.world_scene_place WHERE world_name = ANY($1) AND active ORDER BY identity FOR UPDATE",
    )
    .bind(worlds)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Applies the overlap rule to a scene of `world` now standing on `parcels`
/// and returns its identity; `None` for an empty footprint (no scope).
pub async fn assign(
    conn: &mut PgConnection,
    world: &str,
    entity_id: &str,
    parcels: &[String],
) -> Result<Option<Uuid>, sqlx::Error> {
    if parcels.is_empty() {
        return Ok(None);
    }
    lock_worlds(conn, std::slice::from_ref(&world.to_string())).await?;
    // A world can hold tens of thousands of active parcels, and this runs
    // under the locks taken above, so its parcels are probed against this
    // footprint as a hash semi-join. `FOR UPDATE` cannot take `DISTINCT`,
    // hence `identity IN (…)`, bounded to the world's active rows on both
    // sides so that a generic plan cannot read other worlds.
    let overlapped: Vec<Uuid> = sqlx::query_scalar(
        "SELECT identity FROM explore.world_scene_place WHERE world_name = $1 AND active AND identity IN ( \
           SELECT p.identity FROM explore.world_scene_place p CROSS JOIN LATERAL unnest(p.parcels) AS x(parcel) \
           WHERE p.world_name = $1 AND p.active AND x.parcel IN (SELECT unnest($2::text[]))) \
         ORDER BY identity FOR UPDATE",
    )
    .bind(world)
    .bind(parcels)
    .fetch_all(&mut *conn)
    .await?;
    if let [kept] = overlapped[..] {
        sqlx::query(
            "UPDATE explore.world_scene_place SET parcels = $2::text[], entity_id = $3, updated_at = timezone('UTC', now()) \
             WHERE identity = $1 AND (parcels IS DISTINCT FROM $2::text[] OR entity_id IS DISTINCT FROM $3)",
        )
        .bind(kept)
        .bind(parcels)
        .bind(entity_id)
        .execute(&mut *conn)
        .await?;
        return Ok(Some(kept));
    }
    sqlx::query(
        "UPDATE explore.world_scene_place SET active = false, entity_id = NULL, updated_at = timezone('UTC', now()) \
         WHERE identity = ANY($1)",
    )
    .bind(&overlapped)
    .execute(&mut *conn)
    .await?;
    // A new identity is the one Places derives for the same deployment. An
    // identity already on record under that id was created by this entity in
    // this world earlier: it moved to other parcels and is still active, or it
    // was retired. Neither is bound to this deployment (a retired identity
    // never is again), so the scene gets a random one, as Places does for a
    // world place whose derived id is taken.
    let derived = super::world_deployment_place_id(world, entity_id);
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM explore.world_scene_place WHERE identity = $1)",
    )
    .bind(derived)
    .fetch_one(&mut *conn)
    .await?;
    let minted = if taken { Uuid::new_v4() } else { derived };
    sqlx::query(
        "INSERT INTO explore.world_scene_place (world_name, identity, parcels, entity_id) VALUES ($1, $2, $3::text[], $4)",
    )
    .bind(world)
    .bind(minted)
    .bind(parcels)
    .bind(entity_id)
    .execute(&mut *conn)
    .await?;
    Ok(Some(minted))
}

/// Deactivates the active identities of `worlds` no scene stands on any more
/// (an undeploy, an unlist, a retired mirrored scene).
pub async fn retire_orphans(
    conn: &mut PgConnection,
    worlds: &[String],
) -> Result<u64, sqlx::Error> {
    if worlds.is_empty() {
        return Ok(0);
    }
    lock_worlds(conn, worlds).await?;
    Ok(sqlx::query(
        "UPDATE explore.world_scene_place i SET active = false, entity_id = NULL, updated_at = timezone('UTC', now()) \
         WHERE i.world_name = ANY($1) AND i.active AND NOT EXISTS ( \
           SELECT 1 FROM worlds.world_scenes s WHERE s.world_name = i.world_name AND s.entity_id = i.entity_id)",
    )
    .bind(worlds)
    .execute(conn)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A footprint overlaps an identity of its world when they share any
    /// parcel, wherever it sits in either array and however often it repeats;
    /// another world's identity and a retired one never count.
    #[tokio::test]
    async fn assign_overlaps_an_active_identity_of_its_world_on_any_shared_parcel() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let world = "overlap.dcl.eth";
        let seed = |world: &'static str, parcels: &'static [&'static str], active: bool| {
            let pool = pool.clone();
            async move {
                let identity = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO explore.world_scene_place (world_name, identity, parcels, entity_id, active) \
                     VALUES ($1, $2, $3, $4, $5)",
                )
                .bind(world)
                .bind(identity)
                .bind(parcels.iter().map(|p| p.to_string()).collect::<Vec<_>>())
                .bind(active.then(|| format!("seed-{identity}")))
                .bind(active)
                .execute(&pool)
                .await
                .unwrap();
                identity
            }
        };
        // Shares only its last parcel with the first footprint below.
        let a = seed(world, &["0,0", "0,1", "0,2", "0,9"], true).await;
        let b = seed(world, &["5,5", "5,6"], true).await;
        let elsewhere = seed("other.dcl.eth", &["0,9", "9,9", "7,7"], true).await;
        let retired = seed(world, &["0,9", "9,9", "7,7"], false).await;
        let active = |identity: Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, bool>(
                    "SELECT active FROM explore.world_scene_place WHERE identity = $1",
                )
                .bind(identity)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let footprint =
            |parcels: &[&str]| parcels.iter().map(|p| p.to_string()).collect::<Vec<_>>();

        // One overlapped (`a`, on its last parcel, named twice here): it is kept.
        let mut tx = pool.begin().await.unwrap();
        let kept = assign(&mut tx, world, "e1", &footprint(&["9,9", "0,9", "0,9"]))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(kept, Some(a));

        // Two overlapped (`a` now on 9,9 and `b` on 5,6): a new identity, both retired.
        let mut tx = pool.begin().await.unwrap();
        let minted = assign(&mut tx, world, "e2", &footprint(&["5,6", "9,9"]))
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        assert!(minted != a && minted != b);
        assert_eq!((active(a).await, active(b).await), (false, false));

        // None of its world overlapped: a new identity.
        let mut tx = pool.begin().await.unwrap();
        let fresh = assign(&mut tx, world, "e3", &footprint(&["7,7"]))
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        assert!(![a, b, minted, elsewhere, retired].contains(&fresh));
        assert_eq!(
            (
                active(elsewhere).await,
                active(retired).await,
                active(minted).await
            ),
            (true, false, true)
        );
    }
}
