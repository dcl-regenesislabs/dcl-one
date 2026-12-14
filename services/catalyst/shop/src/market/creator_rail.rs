//! Native 30-day standings. Each publisher attests its own marker only. Both
//! networks add their contributions to the same revenue and catalogue totals.

use std::sync::LazyLock;

use axum::response::Response;
use sqlx::{Connection, PgConnection, Row};
use uuid::Uuid;

use super::chain_walk::ChainNet;
use super::shop::{
    TOP_CREATORS_DEFAULT_DAYS, TOP_CREATORS_MIN_ITEMS, TopCreator, top_creators_min_sales,
};
use super::{items, listings, readers, trending_sales};

const BUILD_PARTS: &str = concat!(
    "WITH signals AS MATERIALIZED (SELECT e.block_time, ",
    include_str!("trending_signals.sql"),
    include_str!("creator_rail_publish.sql")
);

pub(super) enum Writer {
    Sales,
    Catalogue,
}

#[derive(sqlx::FromRow)]
struct Inputs {
    catalogue_block: Option<i64>,
    catalogue_generation: Option<i64>,
    sale_block: Option<i64>,
    sale_generation: Option<Uuid>,
    changes: serde_json::Value,
    old_window: Option<i64>,
    roster_changes: serde_json::Value,
    rebuild_roster: bool,
    rebuild: bool,
}

/// Called after the source marker is updated, before its transaction commits.
/// Serialize the two publishers for this network before taking the input
/// witnesses. A repair committed during the calculation has a newer witness.
pub(super) async fn publish(
    c: &mut PgConnection,
    net: ChainNet,
    writer: Writer,
) -> sqlx::Result<()> {
    let mut build = c.begin().await?;
    match publish_in(&mut build, net, writer).await {
        Ok(()) => build.commit().await,
        Err(error) => {
            build.rollback().await?;
            tracing::warn!(network = net.db_name(), %error, "creator standings unavailable; continuing source publication");
            // If another publisher holds this row, its attestation can cover
            // this commit only if its source markers and witnesses still match.
            // A missing derived table must not stop the source writer either.
            let mut clear = c.begin().await?;
            let result = sqlx::query(
                "UPDATE shop.creator_rail_publication SET window_start=NULL
                WHERE network IN (SELECT network FROM shop.creator_rail_publication
                    WHERE network=$1 AND window_start IS NOT NULL FOR UPDATE SKIP LOCKED)",
            )
            .bind(net.db_name())
            .execute(&mut *clear)
            .await;
            match result {
                Ok(_) => clear.commit().await,
                Err(error) => {
                    tracing::warn!(network = net.db_name(), %error, "could not clear creator standings attestation");
                    clear.rollback().await
                }
            }
        }
    }
}

async fn publish_in(c: &mut PgConnection, net: ChainNet, writer: Writer) -> sqlx::Result<()> {
    let name = net.db_name();
    let from = items::midnight_days_ago(30);
    sqlx::query(
        "INSERT INTO shop.creator_rail_publication(network) VALUES ($1) ON CONFLICT DO NOTHING",
    )
    .bind(name)
    .execute(&mut *c)
    .await?;
    sqlx::query("SELECT network FROM shop.creator_rail_publication WHERE network=$1 FOR UPDATE")
        .bind(name)
        .fetch_one(&mut *c)
        .await?;
    let x = sqlx::query_as::<_, Inputs>(
        "WITH changes AS (SELECT coalesce(jsonb_object_agg(slot,changed::text),'{}') AS current,
             coalesce(jsonb_object_agg(slot,changed::text) FILTER (WHERE slot BETWEEN 32 AND 63),'{}') AS roster
          FROM shop.creator_rail_change WHERE network=$1)
         SELECT CASE WHEN k.owned_at IS NOT NULL THEN k.projected_through END AS catalogue_block,
                k.generation AS catalogue_generation, s.block_number AS sale_block, s.generation AS sale_generation,
                changes.current AS changes,changes.roster AS roster_changes,p.window_start AS old_window,
                (p.window_start IS NULL OR changes.roster IS DISTINCT FROM p.roster_changes) AS rebuild_roster,
                (p.window_start IS DISTINCT FROM $2 OR p.changes IS DISTINCT FROM changes.current
                 OR s.block_number IS NULL OR p.built_sale_block IS NULL OR s.block_number<p.built_sale_block
                 OR (s.block_number>p.built_sale_block AND EXISTS (
                      SELECT FROM shop.sale_execution e WHERE e.network=$1 AND e.block_number>p.built_sale_block
                      AND e.block_number<=s.block_number AND e.block_time>$2))) AS rebuild
         FROM shop.creator_rail_publication p CROSS JOIN changes
         LEFT JOIN shop.sale_publication s ON s.network=p.network
         LEFT JOIN shop.collection_projection k ON k.network=p.network WHERE p.network=$1")
        .bind(name).bind(from).fetch_one(&mut *c).await?;
    if let (Some(_), Some(through)) = (x.catalogue_block, x.sale_block) {
        if x.rebuild {
            build_parts(
                c,
                net,
                through,
                from,
                trending_sales::TRENDING_SALES_SAFETY_CAP,
                x.old_window.filter(|_| !x.rebuild_roster),
            )
            .await?;
            sqlx::query(
                "DELETE FROM shop.creator_rail_part WHERE network=$1 AND sales=0 AND items=0",
            )
            .bind(name)
            .execute(&mut *c)
            .await?;
            // Each network retires its own previous day. The last to retire it
            // also removes the combined rows whose contributions are now zero.
            sqlx::query("WITH retired AS MATERIALIZED (SELECT window_start,creator FROM shop.creator_rail_standing
                    WHERE window_start<$1 AND sales=0 AND items=0 ORDER BY window_start,creator FOR UPDATE SKIP LOCKED)
                 DELETE FROM shop.creator_rail_standing s USING retired r
                 WHERE (s.window_start,s.creator)=(r.window_start,r.creator)")
                .bind(from).execute(&mut *c).await?;
        }
        sqlx::query("UPDATE shop.creator_rail_publication SET window_start=$2,changes=$3,built_sale_block=$4,roster_changes=$5
                     WHERE network=$1 AND (window_start,changes,built_sale_block,roster_changes) IS DISTINCT FROM ($2,$3,$4,$5)")
            .bind(name).bind(from).bind(x.changes).bind(through).bind(x.roster_changes).execute(&mut *c).await?;
    } else {
        sqlx::query("UPDATE shop.creator_rail_publication SET window_start=NULL WHERE network=$1 AND window_start IS NOT NULL")
            .bind(name).execute(&mut *c).await?;
    }
    match writer {
        Writer::Catalogue => sqlx::query(
            "UPDATE shop.creator_rail_publication SET catalogue_block=$2,catalogue_generation=$3
            WHERE network=$1 AND (catalogue_block,catalogue_generation) IS DISTINCT FROM ($2,$3)",
        )
        .bind(name)
        .bind(x.catalogue_block)
        .bind(x.catalogue_generation)
        .execute(c)
        .await?,
        Writer::Sales => {
            sqlx::query(
                "UPDATE shop.creator_rail_publication SET sale_block=$2,sale_generation=$3
            WHERE network=$1 AND (sale_block,sale_generation) IS DISTINCT FROM ($2,$3)",
            )
            .bind(name)
            .bind(x.sale_block)
            .bind(x.sale_generation)
            .execute(c)
            .await?
        }
    };
    Ok(())
}

/// The materialized signal supplies both the contributions and the cap count.
pub(super) async fn build_parts(
    c: &mut PgConnection,
    net: ChainNet,
    through: i64,
    from: i64,
    cap: i64,
    previous_roster: Option<i64>,
) -> sqlx::Result<()> {
    let count: i64 = sqlx::query_scalar(BUILD_PARTS)
        .bind(net.db_name())
        .bind(through)
        .bind(from)
        .bind(listings::mana_token(net.chain_id()))
        .bind(net.chain_id())
        .bind(cap)
        .bind(previous_roster.is_none())
        .bind(previous_roster)
        .fetch_one(c)
        .await?;
    trending_sales::warn_if_capped(net, from, cap, count);
    Ok(())
}

pub(super) enum Lookup {
    Page(Vec<TopCreator>),
    Miss(String),
    Unavailable,
}

/// The optional index and coverage check share the request's snapshot. If
/// either fails, recover the snapshot and tally without a witness memo key.
pub(super) async fn lookup(
    c: &mut PgConnection,
    from: i64,
    first: i64,
) -> Result<Lookup, Response> {
    let mut sp = c.begin().await.map_err(readers::index_read_error)?;
    let result = async {
        let (covered, witness) = coverage(&mut sp, from).await?;
        if covered {
            page(&mut sp, from, first).await.map(Lookup::Page)
        } else {
            Ok(Lookup::Miss(witness))
        }
    }
    .await;
    match result {
        Ok(answer) => {
            sp.commit().await.map_err(readers::index_read_error)?;
            Ok(answer)
        }
        Err(error) => {
            sp.rollback().await.map_err(readers::index_read_error)?;
            tracing::warn!(%error, "creator standings read failed; using the exact tally");
            Ok(Lookup::Unavailable)
        }
    }
}

pub(super) async fn coverage(c: &mut PgConnection, from: i64) -> sqlx::Result<(bool, String)> {
    sqlx::query_as(include_str!("creator_rail_check.sql"))
        .bind(from)
        .fetch_one(c)
        .await
}

// Keep the floors visible to PostgreSQL when it plans a prepared page against
// the partial index. Both the tally and the indexed page use the same policy.
static PAGE_SQL: LazyLock<String> = LazyLock::new(|| {
    format!("SELECT creator,least(volume,{max_volume}::numeric)::text AS volume_wei,
        sales,items,collections FROM shop.creator_rail_standing WHERE window_start=$1 AND sales>={min_sales} AND items>={TOP_CREATORS_MIN_ITEMS}
        ORDER BY least(volume,{max_volume}::numeric) DESC,creator LIMIT $2", min_sales=top_creators_min_sales(TOP_CREATORS_DEFAULT_DAYS), max_volume=u128::MAX)
});

pub(super) async fn page(
    c: &mut PgConnection,
    from: i64,
    first: i64,
) -> sqlx::Result<Vec<TopCreator>> {
    let rows = sqlx::query(PAGE_SQL.as_str())
        .bind(from)
        .bind(first)
        .fetch_all(c)
        .await?;
    Ok(rows
        .iter()
        .map(|r| TopCreator {
            id: r.get("creator"),
            volume_wei: r.get("volume_wei"),
            sales: r.get("sales"),
            total_sales: r.get("sales"),
            items: r.get("items"),
            collections: r.get("collections"),
            profile: None,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creator_rail_page_can_seek_its_partial_index_with_a_generic_plan() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql("SET LOCAL enable_seqscan=off; SET LOCAL enable_sort=off")
            .execute(&mut *tx)
            .await
            .unwrap();
        let explain = format!(
            "EXPLAIN (GENERIC_PLAN, COSTS OFF, FORMAT JSON) {}",
            PAGE_SQL.as_str()
        );
        let plan: serde_json::Value = sqlx::raw_sql(sqlx::AssertSqlSafe(explain))
            .fetch_one(&mut *tx)
            .await
            .unwrap()
            .get(0);
        let limit = &plan[0]["Plan"];
        assert_eq!(limit["Node Type"], "Limit", "{plan}");
        let scan = &limit["Plans"][0];
        assert!(
            matches!(
                scan["Node Type"].as_str(),
                Some("Index Scan" | "Index Only Scan")
            ),
            "{plan}"
        );
        assert_eq!(scan["Index Name"], "creator_rail_page", "{plan}");
    }
}
