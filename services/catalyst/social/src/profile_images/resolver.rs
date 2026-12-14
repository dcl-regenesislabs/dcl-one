//! What the images are made from, read from the ONE database instead of the
//! old `GET {content}/contents/{entity}` hop: the profile entity's own
//! snapshot files (`face256.png`, `body.png` in `content.content_files`).
//! The avatar the worker draws comes from the same row
//! ([`super::worker`]).

use bytes::Bytes;
use sqlx::PgPool;

use super::cache::ImageKind;
use crate::storage::Storage;

/// The deployed snapshot for `kind`, when the entity is a profile this node
/// holds, it lists that file, the blob is present and the store withholds
/// neither the entity nor the hash (`Storage::retrieve_of`). `Ok(None)` is
/// a definite miss; `Err` is a store the answer cannot be read from.
pub async fn snapshot_from_content(
    pool: &PgPool,
    storage: &Storage,
    entity: &str,
    kind: ImageKind,
) -> anyhow::Result<Option<Bytes>> {
    // One probe on deployments_entity_id_key, then the (deployment, key)
    // unique index for the entity's handful of files; the key match is
    // case-insensitive in Rust over those few rows.
    let files: Vec<(String, String)> = sqlx::query_as(
        "SELECT cf.key, cf.content_hash \
         FROM content.deployments d \
         JOIN content.content_files cf ON cf.deployment = d.id \
         WHERE d.entity_id = $1 AND d.entity_type = 'profile'",
    )
    .bind(entity)
    .fetch_all(pool)
    .await?;
    let wanted = kind.content_key();
    let Some((_, hash)) = files
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
    else {
        return Ok(None);
    };
    Ok(storage.retrieve_of(entity, hash).await?)
}
