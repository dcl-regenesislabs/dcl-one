//! The `poi` category of derived places, kept equal to the points-of-interest
//! list (`explore_api.lists` with the `lists_local` overlay, served at
//! `POST /pois`).
//!
//! An enabled Genesis place derived from content (`raw.source = "content"`)
//! carries `poi` exactly when one of its parcels is on the list. Mirrored rows
//! take their categories from the upstream on every mirror pass, so they are
//! left alone, as are disabled places and worlds. Scene authors cannot set
//! `poi` themselves (`derive::creator_categories` drops the tag), and a derive
//! pass keeps the category a row already holds; this sync is what adds and
//! removes it. Each derive pass checks additions against the current merged list.
//! Removal checks use previously tagged scene IDs after successful reconciliation.
//! Unrestricted repair runs on lease acquisition, after failure and once a day
//! ([`JOB_NAME`], first a day after boot).

use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::api::lists::POIS;
use crate::jobs::{Jobs, PeriodicCfg};

pub const JOB_NAME: &str = "places-poi-category";
pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
pub const CATEGORY: &str = "poi";

/// What one sync changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncSummary {
    pub added: u64,
    pub removed: u64,
}

/// The rows the sync owns, in each statement below: enabled, derived,
/// Genesis places. A listed parcel is matched by one probe per value (`$1`,
/// one-element jsonb arrays). ADD finds its rows through
/// `place_positions_path_gin` (a bitmap index scan on `@> ANY($1)`); REMOVE
/// asks which rows match no probe, which no index answers, so it scans the
/// place table in an unrestricted repair. After a derive pass it can use the
/// primary keys of rows observed with the tag instead.
const ADD: &str = "UPDATE explore.place SET categories = array_append(categories, $2)
    WHERE raw->>'source' = 'content' AND disabled IS FALSE AND world IS FALSE
      AND NOT ($2 = ANY(categories)) AND raw->'positions' @> ANY($1::jsonb[])";
const REMOVE: &str = "UPDATE explore.place SET categories = array_remove(categories, $2)
    WHERE raw->>'source' = 'content' AND disabled IS FALSE AND world IS FALSE
      AND $2 = ANY(categories) AND (raw->'positions' @> ANY($1::jsonb[])) IS NOT TRUE";
static REMOVE_DERIVED: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("{REMOVE} AND id = ANY($3::text[])"));
const MIRRORED: &str = "SELECT EXISTS (SELECT 1 FROM explore_api.lists WHERE list = $1)";

/// Adds `poi` to the owned rows whose parcels are listed and removes it from
/// the owned rows whose parcels are not, in one transaction. Nothing is
/// removed while the mirror holds no `pois` rows (no lists source, or a
/// mirror that has not filled yet): the operator overlay alone is a few
/// additions, not the whole list, and must not strip every other place.
///
/// Each statement reads its own snapshot, so the mirror check runs before the
/// list is read: a first fill that commits between the two then leaves the
/// check false over the whole list, which only skips this pass's removal. The
/// other order would pair a true check with the overlay alone. Once filled,
/// the mirror is replaced whole and never emptied (`lists::run_pass` refuses
/// an empty upstream list), so a true check is followed by a whole list.
pub async fn sync(pool: &PgPool) -> Result<SyncSummary> {
    sync_after_derive(pool, None).await
}

pub(super) async fn sync_after_derive(
    pool: &PgPool,
    tagged: Option<&[String]>,
) -> Result<SyncSummary> {
    let mut tx = pool.begin().await?;
    let mirrored: bool = sqlx::query_scalar(MIRRORED)
        .bind(POIS)
        .fetch_one(&mut *tx)
        .await?;
    let pois = crate::api::lists::values(&mut *tx, POIS).await?;
    let probes: Vec<Value> = pois.iter().map(|p| json!([p])).collect();
    let added = sqlx::query(ADD)
        .bind(&probes)
        .bind(CATEGORY)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let removed = if !mirrored {
        tracing::debug!("no mirrored points-of-interest list; the poi category is only added");
        0
    } else if let Some(ids) = tagged {
        if ids.is_empty() {
            0
        } else {
            sqlx::query(REMOVE_DERIVED.as_str())
                .bind(&probes)
                .bind(CATEGORY)
                .bind(ids)
                .execute(&mut *tx)
                .await?
                .rows_affected()
        }
    } else {
        sqlx::query(REMOVE)
            .bind(&probes)
            .bind(CATEGORY)
            .execute(&mut *tx)
            .await?
            .rows_affected()
    };
    tx.commit().await?;
    Ok(SyncSummary { added, removed })
}

/// Registers the daily sync (`places-poi-category`). Its first run waits a
/// day: the derive job's first full pass already syncs at boot, and running
/// beside that pass's upserts could deadlock one of them.
pub fn spawn_job(jobs: &Jobs, pool: PgPool) {
    let cfg = PeriodicCfg::every(INTERVAL)
        .after_first_interval()
        .with_jitter(Duration::from_secs(300))
        .with_error_backoff(INTERVAL);
    jobs.spawn_periodic_leased(JOB_NAME, cfg, move |ctx| {
        let pool = pool.clone();
        async move {
            let out = sync(&pool).await?;
            ctx.progress(format!(
                "poi category: {} added, {} removed",
                out.added, out.removed
            ));
            Ok(())
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn place(pool: &PgPool, id: &str, positions: &[&str], raw_extra: Value) {
        let mut raw = json!({
            "id": id,
            "positions": positions,
            "base_position": positions[0],
            "source": "content",
            "world": false,
        });
        for (k, v) in raw_extra.as_object().unwrap() {
            raw[k] = v.clone();
        }
        sqlx::query(
            "INSERT INTO explore.place (id, base_position, categories, raw, origin)
             VALUES ($1, $2, ARRAY['art'], $3, 'local')",
        )
        .bind(id)
        .bind(positions[0])
        .bind(raw)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn categories(pool: &PgPool, id: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT categories FROM explore.place WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn mirror(pool: &PgPool, values: &[&str]) {
        let values: Vec<String> = values.iter().map(|v| v.to_string()).collect();
        crate::api::lists::replace(pool, POIS, &values)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_poi_category_follows_the_list() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        place(&pool, "derived", &["10,10", "10,11"], json!({})).await;
        place(&pool, "other", &["20,20"], json!({})).await;
        place(&pool, "mirrored", &["30,30"], json!({ "source": null })).await;
        place(&pool, "off", &["40,40"], json!({})).await;
        sqlx::query("UPDATE explore.place SET disabled = true WHERE id = 'off'")
            .execute(&pool)
            .await
            .unwrap();
        place(
            &pool,
            "world",
            &["50,50"],
            json!({ "world": true, "world_name": "poi.dcl.eth" }),
        )
        .await;

        // A listed parcel adds the category once, after the existing ones;
        // mirrored, disabled and world rows stay as they are.
        mirror(&pool, &["10,11", "30,30", "40,40", "50,50"]).await;
        assert_eq!(
            sync(&pool).await.unwrap(),
            SyncSummary {
                added: 1,
                removed: 0
            }
        );
        assert_eq!(categories(&pool, "derived").await, ["art", "poi"]);
        for id in ["other", "mirrored", "off", "world"] {
            assert_eq!(categories(&pool, id).await, ["art"], "{id}");
        }
        assert_eq!(sync(&pool).await.unwrap(), SyncSummary::default());
        assert_eq!(categories(&pool, "derived").await, ["art", "poi"]);

        // The mirror dropping the value removes the category; rows outside
        // the sync's scope keep a poi they hold.
        for id in ["mirrored", "off", "world"] {
            sqlx::query("UPDATE explore.place SET categories = ARRAY['poi'] WHERE id = $1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        }
        mirror(&pool, &["99,99"]).await;
        assert_eq!(
            sync(&pool).await.unwrap(),
            SyncSummary {
                added: 0,
                removed: 1
            }
        );
        assert_eq!(categories(&pool, "derived").await, ["art"]);
        for id in ["mirrored", "off", "world"] {
            assert_eq!(categories(&pool, id).await, ["poi"], "{id}");
        }

        // The operator overlay adds a parcel and hides a mirrored one.
        crate::api::lists::set_local(&pool, POIS, "10,10", true)
            .await
            .unwrap();
        sync(&pool).await.unwrap();
        assert_eq!(categories(&pool, "derived").await, ["art", "poi"]);
        mirror(&pool, &["99,99", "20,20"]).await;
        crate::api::lists::set_local(&pool, POIS, "10,10", false)
            .await
            .unwrap();
        assert_eq!(
            sync(&pool).await.unwrap(),
            SyncSummary {
                added: 1,
                removed: 1
            }
        );
        assert_eq!(categories(&pool, "derived").await, ["art"]);
        assert_eq!(categories(&pool, "other").await, ["art", "poi"]);

        // An empty list removes nothing.
        crate::api::lists::clear_local(&pool, POIS, "10,10")
            .await
            .unwrap();
        sqlx::query("DELETE FROM explore_api.lists")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(sync(&pool).await.unwrap(), SyncSummary::default());
        assert_eq!(categories(&pool, "other").await, ["art", "poi"]);
    }

    #[tokio::test]
    async fn targeted_poi_removal_uses_place_ids_and_daily_repair_covers_other_rows() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        mirror(&pool, &["99,99"]).await;
        for (id, pos) in [("visited", "11,11"), ("outside", "12,12")] {
            place(&pool, id, &[pos], json!({})).await;
        }
        sqlx::query("UPDATE explore.place SET categories=ARRAY['poi']")
            .execute(&pool)
            .await
            .unwrap();
        let ids = vec!["visited".to_string()];
        assert_eq!(
            sync_after_derive(&pool, Some(&ids)).await.unwrap().removed,
            1
        );
        assert!(categories(&pool, "visited").await.is_empty());
        assert_eq!(categories(&pool, "outside").await, ["poi"]);
        assert_eq!(sync(&pool).await.unwrap().removed, 1);
        assert!(categories(&pool, "outside").await.is_empty());

        // The plan as on a node that derives every scene, where the targeted
        // removal matters: nearly every row is the node's own, and the
        // statistics say so (`place_source_fetched_idx` keeps them). Where
        // derived rows are few, the planner may read them through that index
        // instead, which is as bounded. Inserted 100 a statement: the removal
        // capture takes an advisory lock per row.
        for batch in 0..4 {
            sqlx::query(
                "INSERT INTO explore.place (id, base_position, raw, origin)
                 SELECT 'bulk-' || g, g || ',0', jsonb_build_object('source', 'content', 'positions', jsonb_build_array(g || ',0')), 'local'
                 FROM generate_series($1 * 100 + 1, $1 * 100 + 100) g",
            )
            .bind(batch)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query("ANALYZE explore.place")
            .execute(&pool)
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan=off")
            .execute(&mut *tx)
            .await
            .unwrap();
        let sql = format!("EXPLAIN {}", REMOVE_DERIVED.as_str());
        let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(vec![json!(["99,99"])])
            .bind(CATEGORY)
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert!(
            plan.iter()
                .any(|line| line.contains("Index Cond:") && line.contains("(id = ANY")),
            "{plan:?}"
        );
    }

    #[tokio::test]
    async fn the_overlay_alone_adds_but_never_removes() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        place(&pool, "held", &["20,20"], json!({})).await;
        place(&pool, "added", &["10,10"], json!({})).await;
        sqlx::query("UPDATE explore.place SET categories = ARRAY['poi'] WHERE id = 'held'")
            .execute(&pool)
            .await
            .unwrap();

        // No mirrored list (no lists source, or a mirror not yet filled): one
        // operator-added parcel gains the category, and no other place loses it.
        crate::api::lists::set_local(&pool, POIS, "10,10", true)
            .await
            .unwrap();
        assert_eq!(
            sync(&pool).await.unwrap(),
            SyncSummary {
                added: 1,
                removed: 0
            }
        );
        assert_eq!(categories(&pool, "held").await, ["poi"]);
        assert_eq!(categories(&pool, "added").await, ["art", "poi"]);

        // Once the mirror holds the list, the merged list decides removals.
        mirror(&pool, &["30,30"]).await;
        assert_eq!(
            sync(&pool).await.unwrap(),
            SyncSummary {
                added: 0,
                removed: 1
            }
        );
        assert!(categories(&pool, "held").await.is_empty());
        assert_eq!(categories(&pool, "added").await, ["art", "poi"]);
    }

    #[tokio::test]
    async fn a_derive_pass_keeps_the_poi_the_sync_added() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let meta = json!({ "v": {
            "scene": { "base": "60,60", "parcels": ["60,60", "60,61"] },
            "tags": ["game", "poi"]
        }});
        let derived = || {
            super::super::derive::derive("0xauthor", &[], None, &meta, None, "/content", true)
                .unwrap()
        };
        let id = derived().id;
        super::super::derive::upsert_page(&pool, vec![derived()], None)
            .await
            .unwrap();
        assert_eq!(categories(&pool, &id).await, ["game"]);
        mirror(&pool, &["60,61"]).await;
        sync(&pool).await.unwrap();
        assert_eq!(categories(&pool, &id).await, ["game", "poi"]);
        super::super::derive::upsert_page(&pool, vec![derived()], None)
            .await
            .unwrap();
        assert_eq!(categories(&pool, &id).await, ["game", "poi"]);
        assert_eq!(sync(&pool).await.unwrap(), SyncSummary::default());
    }
}
