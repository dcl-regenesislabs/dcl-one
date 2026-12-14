//! What a scene reward program reads of a world (`shop::credits::scene_rewards`,
//! through `serve`'s adapter): the scene active at a parcel and whether a
//! wallet holds a role over the world. Both read on the caller's connection,
//! which holds the reward's transaction, so they never take a second one.

use sqlx::PgConnection;

/// A scene row: entity, deployer, base, parcels, published here.
type SceneRow = (String, String, Option<String>, Vec<String>, bool);

/// The newest scene covering a parcel of a world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewardScene {
    pub entity_id: String,
    /// Lowercased.
    pub deployer: String,
    pub base: Option<String>,
    pub parcels: Vec<String>,
    /// Published on this node, not mirrored: a mirrored world grants nobody
    /// authority here.
    pub local: bool,
}

/// The scene of `world` (its stored lowercase key) covering `parcel`
/// (canonical `x,y`), newest first, or `None`. World blocking, the shared
/// name policy and content moderation apply before a retained scene can
/// authorize a new payment. Every database read uses the grant's connection.
pub async fn active_scene_on(
    conn: &mut PgConnection,
    world: &str,
    parcel: &str,
    names: &super::names::NameDenyList,
    denylist: &crate::content::Denylist,
) -> Result<Option<RewardScene>, sqlx::Error> {
    if !names.check_name_deny_list_on(conn, world).await {
        return Ok(None);
    }
    let row: Option<SceneRow> = sqlx::query_as(
        "SELECT s.entity_id, lower(s.deployer), s.entity->'metadata'->'scene'->>'base', s.parcels, \
                s.mirror_source IS NULL \
         FROM worlds.world_scenes s JOIN worlds.worlds w ON w.name = s.world_name \
         WHERE s.world_name = $1 AND $2 = ANY(s.parcels) AND w.blocked_since IS NULL \
         ORDER BY s.created_at DESC LIMIT 1",
    )
    .bind(world)
    .bind(parcel)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((entity_id, ..)) = &row
        && (entity_id.is_empty() || denylist.contains_authoritative_on(conn, entity_id).await?)
    {
        return Ok(None);
    }
    Ok(
        row.map(|(entity_id, deployer, base, parcels, local)| RewardScene {
            entity_id,
            deployer,
            base,
            parcels,
            local,
        }),
    )
}

/// Whether `wallet` (lowercased) is the owner this node holds for `world`
/// or holds its deployment or streaming permission, world-wide or for any
/// parcel. The on-chain NAME holder is the caller's to ask the NAME
/// authority. Two primary-key probes.
pub async fn holds_role_on(
    conn: &mut PgConnection,
    world: &str,
    wallet: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM worlds.worlds WHERE name = $1 AND owner = $2) \
             OR EXISTS (SELECT 1 FROM worlds.world_permissions \
                        WHERE world_name = $1 AND permission IN ('deployment', 'streaming') AND address = $2)",
    )
    .bind(world)
    .bind(wallet)
    .fetch_one(conn)
    .await
}
