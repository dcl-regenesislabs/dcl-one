use super::{
    ChainNet, ReadDeadline, cached_analytics, db_error, listings, nft_index, require_collections,
    require_metadata, snapshot,
};
use crate::land_authz::{ESTATE_REGISTRY_MAINNET, LAND_REGISTRY_MAINNET};
use crate::market::{MarketplaceState, Source, unavailable};
use axum::response::Response;
use sqlx::types::Json;

pub(in crate::market) async fn item_rankings(
    state: &MarketplaceState,
    entity: crate::market::rankings::RankingEntity,
    filters: &crate::market::rankings::RankingsFilters,
) -> Result<crate::market::rankings::RankingResponse, Response> {
    use crate::market::rankings::{RankingEntity, RankingResponse, RankingsSortBy};

    let (mut snap, nets) = snapshot(state, None).await?;
    let items = require_metadata(&mut snap, nets, "items", Source::ItemsMirror).await?;
    let key = format!(
        "published-items-rank/{entity:?}/{filters:?}/{:?}/{items:?}",
        snap.generations
    );
    let rows = cached_analytics(
        state,
        &state.sales_analytics_slots,
        key,
        snap.expires_at,
        async {
            sales_query!(nets, "item_ranks.sql")
                .bind(filters.from / 1000)
                .bind(entity == RankingEntity::Emotes)
                .bind(&filters.rarity)
                .bind(filters.sort_by == Some(RankingsSortBy::MostSales))
                .bind(ranking_limit(filters))
                .fetch_all(&mut *snap.transaction)
                .await
                .map_err(db_error)
        },
    )
    .await?;
    Ok(RankingResponse::Items(rows))
}

fn ranking_limit(filters: &crate::market::rankings::RankingsFilters) -> i64 {
    use crate::market::rankings::LIFETIME_MAX_ROWS;
    filters
        .first
        .unwrap_or(LIFETIME_MAX_ROWS)
        .clamp(0, LIFETIME_MAX_ROWS)
}

pub(in crate::market) async fn collector_rankings(
    state: &MarketplaceState,
    filters: &crate::market::rankings::RankingsFilters,
) -> Result<crate::market::rankings::RankingResponse, Response> {
    use crate::market::rankings::{RankingResponse, RankingsSortBy};
    let (mut snap, nets) = snapshot(state, None).await?;
    let items = require_metadata(&mut snap, nets, "items", Source::ItemsMirror).await?;
    let key = format!(
        "published-collector-rank/{filters:?}/{:?}/{items:?}",
        snap.generations
    );
    let rows = cached_analytics(
        state,
        &state.sales_analytics_slots,
        key,
        snap.expires_at,
        async {
            if filters.from > 0 {
                return period_collectors(&mut snap.transaction, nets, filters).await;
            }
            let (Json(rows),): (Json<Vec<crate::market::rankings::CollectorRank>>,) =
                sales_query!(nets, "collector_ranks.sql")
                    .bind(filters.from / 1000)
                    .bind(filters.sort_by == Some(RankingsSortBy::MostSales))
                    .bind(ranking_limit(filters))
                    .fetch_one(&mut *snap.transaction)
                    .await
                    .map_err(db_error)?;
            Ok(rows)
        },
    )
    .await?;
    Ok(RankingResponse::Collectors(rows))
}

async fn period_collectors(
    conn: &mut sqlx::PgConnection,
    nets: &[ChainNet],
    filters: &crate::market::rankings::RankingsFilters,
) -> Result<Vec<crate::market::rankings::CollectorRank>, Response> {
    use crate::market::rankings::{CollectorRank, RankingsSortBy};
    #[derive(sqlx::FromRow)]
    struct ActiveBuyer {
        buyer: String,
        purchases: i64,
        spent: String,
        ethereum: bool,
        matic: bool,
    }

    sqlx::query("SET LOCAL plan_cache_mode = force_custom_plan")
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
    let page: Vec<ActiveBuyer> =
        sales_query!(nets, scope "period_rank_assets.sql"; "collector_period_page.sql")
            .bind(filters.from / 1000)
            .bind(filters.sort_by == Some(RankingsSortBy::MostSales))
            .bind(ranking_limit(filters))
            .fetch_all(&mut *conn)
            .await
            .map_err(db_error)?;
    if page.is_empty() {
        return Ok(Vec::new());
    }
    let ethereum = page
        .iter()
        .filter(|row| row.ethereum)
        .map(|row| row.buyer.as_str())
        .collect::<Vec<_>>();
    let matic = page
        .iter()
        .filter(|row| row.matic)
        .map(|row| row.buyer.as_str())
        .collect::<Vec<_>>();
    let counts: Vec<(String, i64, i64)> =
        sales_query!(nets, scope "collector_history_assets.sql"; "collector_period_history.sql")
            .bind(ethereum)
            .bind(matic)
            .fetch_all(&mut *conn)
            .await
            .map_err(db_error)?;
    let mut history: std::collections::HashMap<_, _> = counts
        .into_iter()
        .map(|(id, supported, rare)| (id, (supported, rare)))
        .collect();
    page.into_iter()
        .map(|row| {
            let (creators_supported, unique_and_mythic_items) =
                history.remove(&row.buyer).ok_or_else(|| {
                    unavailable(
                        Source::SalesIndex,
                        "the ranked buyer's published history is unavailable",
                    )
                })?;
            Ok(CollectorRank {
                id: row.buyer,
                purchases: row.purchases,
                spent: row.spent,
                unique_and_mythic_items,
                creators_supported,
            })
        })
        .collect()
}

pub(in crate::market) async fn creator_rankings(
    state: &MarketplaceState,
    filters: &crate::market::rankings::RankingsFilters,
) -> Result<crate::market::rankings::RankingResponse, Response> {
    use crate::market::rankings::{CreatorRank, RankingResponse, RankingsSortBy};
    let (mut snap, nets) = snapshot(state, None).await?;
    let mut deadline = ReadDeadline::from(snap.expires_at);
    let history = require_collections(state, &mut snap).await?;
    let items = require_metadata(&mut snap, nets, "items", Source::ItemsMirror)
        .await?
        .require_fresh(state, &mut deadline, crate::market::mirrors::Mirror::Items)?;
    // Founder attribution can read the Polygon collections catalogue.
    let collections = require_metadata(
        &mut snap,
        &[ChainNet::Matic],
        "collections",
        Source::CollectionsMirror,
    )
    .await?
    .require_fresh(
        state,
        &mut deadline,
        crate::market::mirrors::Mirror::Collections,
    )?;
    deadline.limit(snap.expires_at, Source::CollectionsIndex);
    let from = filters.from / 1000;
    let sort = match filters.sort_by {
        Some(RankingsSortBy::MostSales) => "sales",
        Some(RankingsSortBy::MostVolume) => "volume",
        None => "earned",
    };
    let first = ranking_limit(filters);
    let cache_key = format!(
        "published-creator-rank/{from}/{sort}/{first}/{:?}/{history}/{items:?}/{collections:?}",
        snap.generations
    );
    let rows = cached_analytics(
        state,
        &state.sales_analytics_slots,
        cache_key,
        deadline,
        async {
            // The weekly query can use the mint index while lifetime seller
            // totals require every sale type.
            sqlx::query("SET LOCAL plan_cache_mode = force_custom_plan")
                .execute(&mut *snap.transaction)
                .await
                .map_err(db_error)?;
            let query = if from > 0 {
                sales_query!(nets, scope "period_rank_assets.sql";
                    "settled_sales.sql", "collection_counts.sql", "period_mint_inputs.sql", "mint_creators.sql",
                    "creator_period_page.sql", "public_sales.sql", "old_mint_inputs.sql", "mint_creators.sql",
                    "creator_period_history.sql")
            } else {
                sales_query!(nets, scope "creator_rank_assets.sql";
                    "settled_sales.sql", "account_values.sql", "collection_counts.sql", "period_mint_inputs.sql",
                    "mint_creators.sql", "creator_ranks.sql")
            };
            let (Json(rows), unknown_money, unknown_creator): (Json<Vec<CreatorRank>>, bool, bool) =
                query
                .bind(from)
                .bind(sort)
                .bind(first)
                .fetch_one(&mut *snap.transaction)
                .await
                .map_err(db_error)?;
            if unknown_money {
                return Err(unavailable(
                    Source::SalesIndex,
                    "the requested ranking contains an unresolved sale",
                ));
            }
            if unknown_creator {
                return Err(unavailable(
                    Source::CollectionsIndex,
                    "the collection creator at the required sale or creation is unavailable",
                ));
            }
            Ok(rows)
        },
    )
    .await?;
    Ok(RankingResponse::Creators(rows))
}
