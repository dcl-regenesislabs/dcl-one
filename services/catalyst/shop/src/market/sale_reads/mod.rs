//! Marketplace sales served from a common published prefix of the requested chains.
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;
use sqlx::types::Json;
use std::collections::BTreeMap;

use super::chain_walk::ChainNet;
use super::sales::{Sale, SaleFilters, SaleSortBy};
use super::wire::{ApiError, Network};
use super::{MarketplaceState, Source, listings, nft_index, readers, sale_fold, unavailable};
use crate::land_authz::{ESTATE_REGISTRY_MAINNET, LAND_REGISTRY_MAINNET};

macro_rules! sales_query {
    ($nets:expr, wallet $param:literal; $($path:literal),+) => {
        sales_query!(@query $nets, concat!(", requested_wallet AS (SELECT ", $param, "::text AS address)",
            include_str!("wallet_assets.sql"),
            ", scoped_assets AS NOT MATERIALIZED (SELECT a.* FROM wallet_keys k JOIN shop.sale_asset a USING(network,block_number,log_index,ordinal))"); $($path),+)
    };
    ($nets:expr, summary; $($path:literal),+) => {
        sales_query!(@query $nets, concat!(", requested_wallet AS (SELECT $7::text AS address)",
            include_str!("wallet_assets.sql"),include_str!("v1_resale_items.sql"),include_str!("summary_assets.sql")); $($path),+)
    };
    ($nets:expr, scope $file:literal; $($path:literal),+) => {
        sales_query!(@query $nets, include_str!($file); $($path),+)
    };
    ($nets:expr, $($path:literal),+) => {
        sales_query!(@query $nets, ", scoped_assets AS NOT MATERIALIZED (SELECT * FROM shop.sale_asset)"; $($path),+)
    };
    (@query $nets:expr, $scope:expr; $($path:literal),+) => {
        sales_query!(@tail $nets, $scope, concat!($(include_str!($path)),+))
    };
    (@tail $nets:expr, $scope:expr, $tail:expr) => {
        sales_query!(@bind $nets,concat!(include_str!("seller_evidence.sql"), $scope, include_str!("public_sales.sql"), $tail))
    };
    (@bind $nets:expr,$sql:expr) => {
        sqlx::query_as($sql)
            .bind($nets.iter().map(|n|n.db_name()).collect::<Vec<_>>())
            .bind(listings::mana_token(1)).bind(listings::mana_token(137))
            .bind(LAND_REGISTRY_MAINNET).bind(ESTATE_REGISTRY_MAINNET).bind(nft_index::DCL_REGISTRAR)
    };
}

mod proceeds;
mod royalties;
pub(crate) use proceeds::{proceeds_page, proceeds_summary};
pub(super) use royalties::get as get_royalties;

fn db_error(error: impl Into<anyhow::Error>) -> Response {
    let error = error.into();
    if matches!(
        error.downcast_ref::<sqlx::Error>(),
        Some(sqlx::Error::PoolTimedOut)
    ) {
        return analytics_busy();
    }
    if error
        .downcast_ref::<sqlx::Error>()
        .is_some_and(crate::db::read_scope::observe)
    {
        tracing::warn!("published marketplace sales query exceeded its statement timeout");
        return super::nft_reads::timed_out();
    }
    tracing::error!(%error, "reading published marketplace sales");
    ApiError::internal("database error").into_response()
}

fn analytics_busy() -> Response {
    unavailable(Source::SalesIndex, "sales analytics is busy")
}

fn read_slot(slots: &tokio::sync::Semaphore) -> Result<tokio::sync::SemaphorePermit<'_>, Response> {
    slots.try_acquire().map_err(|_| analytics_busy())
}

async fn cached_analytics<T>(
    state: &MarketplaceState,
    slots: &tokio::sync::Semaphore,
    key: String,
    deadline: impl Into<ReadDeadline>,
    fetch: impl std::future::Future<Output = Result<T, Response>>,
) -> Result<T, Response>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let deadline = deadline.into();
    let ttl = readers::Ttl::S30;
    let value = if let Some(value) = state.readers.fresh(ttl, &key) {
        value
    } else {
        // A cold request already holds a read transaction. Bound the number
        // that can wait for another request's cache fill as well as leaders.
        let _slot = read_slot(slots)?;
        readers::memoized_response(state, ttl, key, || async {
            let result = fetch.await?;
            deadline.ensure_fresh()?;
            serde_json::to_value(result).map_err(db_error)
        })
        .await?
    };
    deadline.ensure_fresh()?;
    serde_json::from_value(value.as_ref().clone()).map_err(db_error)
}

pub(crate) fn ensure_fresh(expires_at: DateTime<Utc>) -> Result<(), Response> {
    ReadDeadline::from(expires_at).ensure_fresh()
}

#[derive(Clone, Copy)]
struct ReadDeadline {
    expires_at: DateTime<Utc>,
    source: Source,
}

impl From<DateTime<Utc>> for ReadDeadline {
    fn from(expires_at: DateTime<Utc>) -> Self {
        Self {
            expires_at,
            source: Source::SalesIndex,
        }
    }
}

impl ReadDeadline {
    fn limit(&mut self, expires_at: DateTime<Utc>, source: Source) {
        if expires_at < self.expires_at {
            *self = Self { expires_at, source };
        }
    }

    fn ensure_fresh(self) -> Result<(), Response> {
        if Utc::now() <= self.expires_at {
            return Ok(());
        }
        let message = match self.source {
            Source::SalesIndex => "the sales publication expired during the read",
            Source::ItemsMirror | Source::CollectionsMirror => {
                "the marketplace metadata copy expired during the read"
            }
            _ => "the index publication expired during the read",
        };
        Err(unavailable(self.source, message))
    }
}

pub(super) async fn top_owners(
    state: &MarketplaceState,
    creator: &str,
    sort: &str,
    ascending: bool,
    first: i64,
    skip: i64,
) -> Result<super::wire::DataTotal<super::owners::TopOwner>, Response> {
    if !super::owned_items::walks_here(state) {
        return Err(super::owned_items::not_ready(
            "this node does not walk the nft index",
        ));
    }
    // The sales snapshot requires a fresh, full NFT publication on both
    // chains. The owner and spend reads share the same snapshot.
    let (mut snap, nets) = snapshot(state, None).await?;
    let nft =
        super::owned_items::Publications::read(&mut snap.transaction, state.settings.catalogue())
            .await
            .map_err(db_error)?;
    let items = require_metadata(&mut snap, nets, "items", Source::ItemsMirror).await?;
    let collections = require_metadata(
        &mut snap,
        &[ChainNet::Ethereum],
        "collections",
        Source::CollectionsMirror,
    )
    .await?;
    // Native catalogue rows can advance while their history revision and
    // the sales publication stay the same.
    let projections: Vec<(String, i64, Option<i64>)> = sqlx::query_as(
        "SELECT network, generation, projected_through FROM shop.collection_projection
         WHERE owned_at IS NOT NULL ORDER BY network",
    )
    .fetch_all(&mut *snap.transaction)
    .await
    .map_err(db_error)?;
    let key = format!(
        "published-top-owners/{creator}/{sort}/{ascending}/{first}/{skip}/{nft:?}/{items:?}/{collections:?}/{projections:?}/{:?}/{:?}",
        snap.generations, snap.published_through,
    );
    let (data, total) = cached_analytics(
        state,
        &state.top_owners_slots,
        key,
        snap.expires_at,
        async {
            sqlx::query("SET LOCAL statement_timeout = '5s'")
                .execute(&mut *snap.transaction)
                .await
                .map_err(db_error)?;
            let (Json(data), total) =
                sales_query!(nets, scope "creator_sales_scope.sql"; "top_owners.sql")
                    .bind(creator)
                    .bind(sort)
                    .bind(ascending)
                    .bind(first)
                    .bind(skip)
                    .bind(nft_index::ZERO_ADDRESS)
                    .fetch_one(&mut *snap.transaction)
                    .await
                    .map_err(db_error)?;
            Ok((data, total))
        },
    )
    .await?;
    Ok(super::wire::DataTotal { data, total })
}

pub(crate) async fn seller_slot(
    state: &MarketplaceState,
) -> Result<tokio::sync::SemaphorePermit<'_>, Response> {
    // The 7-day and 30-day dashboards each ask for two windows. Wait
    // briefly for a slot before opening a database connection.
    let slot = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        state.sales_seller_slots.acquire(),
    )
    .await;
    match slot {
        Ok(Ok(permit)) => Ok(permit),
        _ => Err(unavailable(
            Source::SalesIndex,
            "seller sales queries are busy",
        )),
    }
}

pub(crate) fn enabled(state: &MarketplaceState) -> bool {
    state.settings.market.indexes.sales_enabled
        && crate::shared::network::ChainPair::from_eth_network(&state.settings.eth_network)
            == Some(crate::shared::network::ChainPair::Mainnet)
}

/// `503 sales-index` unless this node serves the mainnet sales index.
pub(crate) fn require_enabled(state: &MarketplaceState) -> Result<(), Response> {
    if enabled(state) {
        Ok(())
    } else {
        Err(unavailable(
            Source::SalesIndex,
            "the mainnet sales index is disabled",
        ))
    }
}

/// The refusal of a read whose networks lack a valid, fresh publication.
pub(crate) fn no_fresh_publication() -> Response {
    unavailable(
        Source::SalesIndex,
        "the requested sales history has no fresh publication",
    )
}

pub(crate) async fn snapshot(
    state: &MarketplaceState,
    network: Option<Network>,
) -> Result<(sale_fold::SalesSnapshot, &'static [ChainNet]), Response> {
    page_snapshot(state, network, false).await
}

async fn page_snapshot(
    state: &MarketplaceState,
    network: Option<Network>,
    category: bool,
) -> Result<(sale_fold::SalesSnapshot, &'static [ChainNet]), Response> {
    let nets: &'static [ChainNet] = match network {
        Some(Network::Ethereum) => &[ChainNet::Ethereum],
        Some(Network::Matic) => &[ChainNet::Matic],
        None => &ChainNet::ALL,
    };
    require_enabled(state)?;
    let now = Utc::now();
    let snap = sale_fold::page_snapshot(&state.pool, nets, now, category)
        .await
        .map_err(|error| {
            if category && matches!(error.downcast_ref::<sqlx::Error>(), Some(sqlx::Error::Database(db)) if db.code().as_deref()==Some("55P03")) {
                unavailable(Source::SalesIndex, "sale category sources are locked for maintenance")
            } else {
                db_error(error)
            }
        })?
        .ok_or_else(no_fresh_publication)?;
    Ok((snap, nets))
}

#[derive(Debug)]
pub(crate) struct MetadataProofs {
    identities: Vec<String>,
    mirror_completions: Vec<NaiveDateTime>,
}

impl MetadataProofs {
    fn require_fresh(
        self,
        state: &MarketplaceState,
        deadline: &mut ReadDeadline,
        mirror: super::mirrors::Mirror,
    ) -> Result<Vec<String>, Response> {
        let now = Utc::now().naive_utc();
        let budget =
            chrono::Duration::from_std(super::mirrors::stale_after(&state.settings, mirror))
                .unwrap_or(chrono::Duration::MAX);
        for at in self.mirror_completions {
            let expires = at.checked_add_signed(budget).unwrap_or(NaiveDateTime::MAX);
            if now + super::chain_walk::MAX_CLOCK_SKEW < at || now > expires {
                return Err(unavailable(
                    mirror.source(),
                    "the marketplace metadata copy is stale",
                ));
            }
            deadline.limit(expires.and_utc(), mirror.source());
        }
        Ok(self.identities)
    }
}

// A wallet can be linked to an unresolved sale by either its item or its collection.
async fn require_wallet_metadata(
    snap: &mut sale_fold::SalesSnapshot,
    nets: &[ChainNet],
) -> Result<(), Response> {
    require_metadata(snap, nets, "items", Source::ItemsMirror).await?;
    require_metadata(snap, nets, "collections", Source::CollectionsMirror).await?;
    Ok(())
}

pub(crate) async fn require_metadata(
    snap: &mut sale_fold::SalesSnapshot,
    nets: &[ChainNet],
    mirror: &'static str,
    source: Source,
) -> Result<MetadataProofs, Response> {
    let now = Utc::now();
    let proofs: Vec<(bool, Option<String>, Option<NaiveDateTime>)> = sqlx::query_as(
        "SELECT projection.owned_at IS NOT NULL,
           CASE WHEN projection.owned_at IS NOT NULL THEN
             CASE WHEN projection.pending=0 AND projection.projected_through>=sales.block_number
                        AND walk.folded_block>=sales.block_number AND walk.full_history
                        AND walk.chain_id=CASE WHEN sales.network='matic' THEN 137 ELSE 1 END
                        AND walk.folded_at BETWEEN $3 AND $4
                        AND walk.diverged_at IS NULL AND walk.quarantined_at IS NULL
                        AND walk.rebuild_requested_at IS NULL THEN concat('index:', projection.owned_at,
                            '/',walk.sale_input_epoch,'/',walk.sale_history_revision,'/',coalesce(collection.epoch,0)) END
           ELSE 'mirror:'||copy.last_complete_pass_at||'/'||coalesce(copy.pass_block_hash,'') END AS proof,
           CASE WHEN projection.owned_at IS NOT NULL THEN walk.folded_at ELSE copy.last_complete_pass_at END
         FROM shop.sale_publication sales
         LEFT JOIN shop.collection_projection projection USING(network)
         LEFT JOIN shop.collection_walk collection USING(network)
         LEFT JOIN shop.chain_cursor walk ON walk.network=sales.network AND walk.indexer='collections'
         LEFT JOIN shop.mirror_state copy ON copy.network=sales.network AND copy.mirror=$1
           AND (copy.chain_id=CASE sales.network WHEN 'ethereum' THEN 1 ELSE 137 END
                OR (copy.chain_id IS NULL AND copy.pass_block_hash IS NULL))
         WHERE sales.network=ANY($2)
         ORDER BY sales.network",
    )
    .bind(mirror).bind(nets.iter().map(|n|n.db_name()).collect::<Vec<_>>())
    .bind((now-super::chain_walk::READY_WINDOW).naive_utc()).bind(now.naive_utc())
    .fetch_all(&mut *snap.transaction).await.map_err(db_error)?;
    let mut identities = Vec::with_capacity(proofs.len());
    let mut mirror_completions = Vec::new();
    for (native, proof, at) in proofs {
        let identity = proof.ok_or_else(|| {
            if native {
                unavailable(
                    Source::CollectionsIndex,
                    "the native catalogue does not cover the published sales",
                )
            } else {
                unavailable(
                    source,
                    "the requested marketplace metadata has no complete mirror pass",
                )
            }
        })?;
        if let Some(at) = at {
            if native {
                snap.expires_at = snap
                    .expires_at
                    .min(at.and_utc() + super::chain_walk::READY_WINDOW);
            } else {
                mirror_completions.push(at);
            }
        }
        identities.push(identity);
    }
    Ok(MetadataProofs {
        identities,
        mirror_completions,
    })
}

async fn require_collections(
    state: &MarketplaceState,
    snap: &mut sale_fold::SalesSnapshot,
) -> Result<String, Response> {
    require_polygon_cursor(
        snap,
        super::chain_walk::INDEXER_COLLECTIONS,
        super::collections_index::START_BLOCK,
        state.settings.market.indexes.collections_enabled,
        Source::CollectionsIndex,
    )
    .await
}

async fn require_polygon_cursor(
    snap: &mut sale_fold::SalesSnapshot,
    indexer: &'static str,
    start_block: u64,
    enabled: bool,
    source: Source,
) -> Result<String, Response> {
    use super::chain_walk;
    if !enabled {
        return Err(unavailable(source, "the Polygon index is disabled"));
    }
    let now = Utc::now();
    let (identity, folded_at): (String, NaiveDateTime) = sqlx::query_as(
        "SELECT concat(c.sale_input_epoch,'/',c.sale_history_revision,'/',coalesce(w.epoch,0)), c.folded_at
         FROM shop.sale_publication p JOIN shop.chain_cursor c USING(network)
         LEFT JOIN shop.collection_walk w ON w.network=c.network AND c.indexer='collections'
         WHERE p.network='matic' AND c.indexer=$1 AND c.chain_id=137 AND c.full_history
           AND c.start_block<=$2 AND c.folded_at BETWEEN $3 AND $4
           AND c.folded_block BETWEEN p.block_number AND c.last_block
           AND c.diverged_at IS NULL AND c.quarantined_at IS NULL AND c.rebuild_requested_at IS NULL
           AND c.last_block_hash IS NOT NULL AND (c.last_block>p.block_number OR c.last_block_hash=p.block_hash)",
    )
    .bind(indexer)
    .bind(i64::try_from(start_block).map_err(|_| unavailable(source, "the Polygon index start block is out of range"))?)
    .bind((now - chain_walk::READY_WINDOW).naive_utc())
    .bind(now.naive_utc())
    .fetch_optional(&mut *snap.transaction)
    .await
    .map_err(db_error)?
    .ok_or_else(|| unavailable(source, "the Polygon index does not cover the published sales"))?;
    snap.expires_at = snap
        .expires_at
        .min(folded_at.and_utc() + chain_walk::READY_WINDOW);
    Ok(identity)
}

pub(crate) struct SellerStats {
    pub summary: super::sales::SalesSummary,
    pub window: BTreeMap<(String, String), (i64, String)>,
}

#[derive(serde::Deserialize)]
struct MintTotals {
    contract_address: String,
    item_id: String,
    lifetime: i64,
    sold: i64,
    earned: String,
}

#[derive(sqlx::FromRow)]
struct SellerTotals {
    total: i64,
    mints: i64,
    resales: i64,
    earned: String,
    earned_usd: String,
    unpriced_sales: i64,
    royalty_resales: i64,
    volume: String,
    royalty_paid: Option<String>,
    by_collection: Json<Vec<super::sales::SalesSummaryCollection>>,
    items: Json<Vec<MintTotals>>,
    incomplete: bool,
}

pub(crate) async fn seller_stats(
    snap: &mut sale_fold::SalesSnapshot,
    nets: &[ChainNet],
    f: &super::sales::SalesSummaryFilters,
) -> Result<SellerStats, Response> {
    use super::sales::{SalesSummary, SalesSummaryItem, SalesSummaryRoyalties};
    require_metadata(snap, nets, "items", Source::ItemsMirror).await?;
    let seller = f.seller.to_lowercase();
    let row: SellerTotals = sales_query!(nets, summary; "settled_sales.sql", "summary.sql")
        .bind(seller)
        .bind(f.from)
        .bind(f.to)
        .fetch_one(&mut *snap.transaction)
        .await
        .map_err(db_error)?;
    if row.incomplete {
        return Err(unavailable(
            Source::SalesIndex,
            "the published sales history contains an unresolved seller",
        ));
    }
    let mut by_item = Vec::with_capacity(row.items.len());
    let mut window = BTreeMap::new();
    for i in row.items.0 {
        window.insert(
            (i.contract_address.clone(), i.item_id.clone()),
            (i.sold, i.earned),
        );
        by_item.push(SalesSummaryItem {
            contract_address: i.contract_address,
            item_id: i.item_id,
            sold_lifetime: i.lifetime,
        });
    }
    ensure_fresh(snap.expires_at)?;
    Ok(SellerStats {
        summary: SalesSummary {
            total: row.total,
            mints: row.mints,
            resales: row.resales,
            earned_wei: row.earned,
            earned_usd: row.earned_usd,
            unpriced_sales: row.unpriced_sales,
            by_collection: row.by_collection.0,
            by_item,
            royalties: SalesSummaryRoyalties {
                resales: row.royalty_resales,
                volume_wei: row.volume,
                royalties_wei: row.royalty_paid,
            },
        },
        window,
    })
}

pub(super) async fn list(
    state: &MarketplaceState,
    f: &SaleFilters,
) -> Result<(Vec<Sale>, i64), Response> {
    let (first, skip) = readers::deep_page(f.first, f.skip, 100)?;
    for (field, value) in [
        ("minPrice", &f.min_price),
        ("maxPrice", &f.max_price),
        ("itemId", &f.item_id),
        ("tokenId", &f.token_id),
    ] {
        if let Some(value) = value
            && (value.is_empty() || value.len() > 78 || !value.bytes().all(|c| c.is_ascii_digit()))
        {
            return Err(
                ApiError::bad_request(format!("{field} must be an unsigned integer"))
                    .into_response(),
            );
        }
    }
    let _slot = read_slot(&state.sales_pages_slots)?;
    let (mut snap, nets) = page_snapshot(state, f.network, !f.categories.is_empty()).await?;
    if f.seller.is_some() {
        require_wallet_metadata(&mut snap, nets).await?;
    } else if f
        .categories
        .iter()
        .any(|c| matches!(c.as_str(), "wearable" | "emote"))
    {
        require_metadata(&mut snap, nets, "items", Source::ItemsMirror).await?;
        if nets.contains(&ChainNet::Ethereum) && f.categories.iter().any(|c| c == "wearable") {
            require_metadata(
                &mut snap,
                &[ChainNet::Ethereum],
                "collections",
                Source::CollectionsMirror,
            )
            .await?;
        }
    }
    sale_page(&mut snap, nets, f, first, skip, false).await
}

#[derive(Default)]
pub(super) struct ActivitySales {
    pub bought: Vec<Sale>,
    pub sold: Vec<Sale>,
    pub partial: Option<&'static str>,
}

impl ActivitySales {
    fn omitted(reason: &'static str) -> Self {
        Self {
            partial: Some(reason),
            ..Self::default()
        }
    }
}

pub(super) async fn activity_sales(
    state: &MarketplaceState,
    address: &str,
    limit: i64,
) -> ActivitySales {
    if !enabled(state) {
        return ActivitySales::omitted("disabled");
    }
    let Ok(_slot) = seller_slot(state).await else {
        tracing::warn!("activity omitted sales while seller sales queries were busy");
        return ActivitySales::omitted("busy");
    };
    let (mut snap, nets) = match snapshot(state, None).await {
        Ok(snapshot) => snapshot,
        Err(response) => {
            tracing::debug!(status=%response.status(), "activity omitted sales without a usable publication");
            return ActivitySales::omitted("snapshot");
        }
    };
    // A SQL error on the buyer read aborts its transaction. A savepoint lets
    // the seller read continue on the same publication.
    if let Err(error) = sqlx::query("SAVEPOINT activity_buyer")
        .execute(&mut *snap.transaction)
        .await
    {
        tracing::warn!(%error, "activity could not start the buyer sales read");
        return ActivitySales::omitted("read");
    }
    let mut result = ActivitySales::default();
    let bought = SaleFilters {
        buyer: Some(address.to_owned()),
        ..Default::default()
    };
    match sale_page(&mut snap, nets, &bought, limit, 0, true).await {
        Ok((rows, _)) => result.bought = rows,
        Err(response) => {
            tracing::warn!(status=%response.status(), "activity omitted buyer sales");
            result.partial = Some("read");
            if let Err(error) = sqlx::query("ROLLBACK TO SAVEPOINT activity_buyer")
                .execute(&mut *snap.transaction)
                .await
            {
                tracing::warn!(%error, "activity could not restore the sales snapshot");
                return result;
            }
        }
    }
    let sold = SaleFilters {
        seller: Some(address.to_owned()),
        ..Default::default()
    };
    match sale_page(&mut snap, nets, &sold, limit, 0, true).await {
        Ok((rows, _)) => result.sold = rows,
        Err(response) => {
            tracing::warn!(status=%response.status(), "activity omitted seller sales");
            result.partial = Some("read");
        }
    }
    result
}

async fn sale_page(
    snap: &mut sale_fold::SalesSnapshot,
    nets: &[ChainNet],
    f: &SaleFilters,
    first: i64,
    skip: i64,
    allow_partial: bool,
) -> Result<(Vec<Sale>, i64), Response> {
    let unfiltered = f.sale_type.is_none()
        && f.buyer.is_none()
        && f.seller.is_none()
        && f.contract_address.is_none()
        && f.token_id.is_none()
        && f.item_id.is_none()
        && f.from.is_none()
        && f.to.is_none()
        && f.min_price.is_none()
        && f.max_price.is_none()
        && f.categories.is_empty();
    let recent_lane = f.buyer.is_none()
        && f.seller.is_none()
        && f.contract_address.is_none()
        && f.token_id.is_none()
        && f.item_id.is_none()
        && f.min_price.is_none()
        && f.max_price.is_none()
        && f.categories.is_empty()
        && f.sort_by != Some(SaleSortBy::MostExpensive);
    // Buyer, seller and asset identifiers have selective ledger indexes. Start
    // both the page and its count there, even when category keys are standing.
    let selective = f.buyer.is_some()
        || f.seller.is_some()
        || f.contract_address.is_some()
        || f.token_id.is_some()
        || f.item_id.is_some();
    // A generic plan cannot distinguish a token lookup from a wide page
    // when the predicates are optional. Keep the index paths parameter-aware.
    sqlx::query("SET LOCAL plan_cache_mode = force_custom_plan")
        .execute(&mut *snap.transaction)
        .await
        .map_err(db_error)?;
    let pending = if selective || f.categories.is_empty() {
        None
    } else {
        Some(
            super::category_jobs::pending(&mut snap.transaction, nets, &snap.published_through)
                .await
                .map_err(db_error)?
                .ok_or_else(|| {
                    unavailable(Source::SalesIndex, "the sale category index is catching up")
                })?,
        )
    };
    let has_changes = pending.as_ref().is_some_and(|keys| !keys.is_empty());
    let query = if pending.is_some() && !has_changes {
        // Keep catalogue history and Issue evidence out of the standing page's
        // plan. Its keys already reflect those sources on this snapshot.
        sales_query!(@bind nets,concat!(include_str!("seller_evidence.sql"),
            ", saved AS NOT MATERIALIZED (SELECT k.* FROM shop.sale_category k ",include_str!("category_filters.sql"),
            "), fresh AS (SELECT * FROM shop.sale_category WHERE false ",include_str!("category_page.sql"),include_str!("sale_page_json.sql")))
    } else if has_changes {
        sales_query!(@tail nets, ", pending_keys AS MATERIALIZED (SELECT * FROM unnest($24::text[],$25::bigint[],$26::integer[]) AS p(network,block_number,log_index)),
            scoped_assets AS NOT MATERIALIZED (SELECT a.* FROM pending_keys p JOIN shop.sale_asset a USING(network,block_number,log_index))",
            concat!(include_str!("v1_resale_items.sql"), include_str!("classified_categories.sql"),
                ", saved AS NOT MATERIALIZED (SELECT k.* FROM shop.sale_category k ", include_str!("category_filters.sql"),
                " AND (cardinality($24::text[])=0 OR NOT EXISTS (SELECT FROM pending_keys p
                    WHERE (p.network,p.block_number,p.log_index)=(k.network,k.block_number,k.log_index)))
                 ), fresh AS NOT MATERIALIZED (SELECT k.* FROM (SELECT network,block_number,log_index,ordinal,
                    public_id,sale_category AS category,block_time,price FROM classified_categories) k ",
                include_str!("category_filters.sql"), include_str!("category_page.sql"), include_str!("sale_page_json.sql")))
    } else if f.seller.is_some() {
        sales_query!(nets, wallet "$9"; "v1_resale_items.sql","list.sql","sale_page_json.sql")
    } else if recent_lane {
        sales_query!(@query nets, include_str!("recent_assets.sql"); "v1_resale_items.sql","list.sql","sale_page_json.sql")
    } else {
        sales_query!(
            nets,
            "v1_resale_items.sql",
            "list.sql",
            "sale_page_json.sql"
        )
    };
    let query = query
        .bind(f.sale_type.map(|t| t.as_str()))
        .bind(&f.buyer)
        .bind(&f.seller)
        .bind(&f.contract_address)
        .bind(&f.item_id)
        .bind(&f.token_id)
        .bind(
            f.from
                .map(|t| t.div_euclid(1000) + i64::from(t.rem_euclid(1000) != 0)),
        )
        .bind(f.to.map(|t| t.div_euclid(1000)))
        .bind(&f.min_price)
        .bind(&f.max_price)
        .bind(&f.categories)
        .bind(f.sort_by == Some(SaleSortBy::MostExpensive))
        .bind(first)
        .bind(skip)
        .bind(unfiltered)
        .bind(readers::count_cap(first, skip))
        .bind(allow_partial);
    let query = if let Some(keys) = pending.filter(|keys| !keys.is_empty()) {
        let networks: Vec<_> = keys.iter().map(|(net, _, _)| net.clone()).collect();
        let blocks: Vec<_> = keys.iter().map(|(_, b, _)| *b).collect();
        let logs: Vec<_> = keys.iter().map(|(_, _, l)| *l).collect();
        query.bind(networks).bind(blocks).bind(logs)
    } else {
        query
    };
    let (total, incomplete, rows): (i64, bool, Value) = query
        .fetch_one(&mut *snap.transaction)
        .await
        .map_err(db_error)?;
    if incomplete {
        return Err(unavailable(
            Source::SalesIndex,
            "the requested sales are missing seller evidence",
        ));
    }
    ensure_fresh(snap.expires_at)?;
    Ok((serde_json::from_value(rows).map_err(db_error)?, total))
}

pub(super) async fn volume(
    state: &MarketplaceState,
    from_ms: i64,
) -> Result<super::rankings::VolumeData, Response> {
    let (mut snap, nets) = snapshot(state, None).await?;
    let key = format!("published-volume/{:?}/{from_ms}", snap.generations);
    cached_analytics(
        state,
        &state.sales_analytics_slots,
        key,
        snap.expires_at,
        async {
            let (sales, volume, creators_earnings, dao_earnings): (i64, String, String, String) =
                sales_query!(nets, "volume.sql")
                    .bind(from_ms / 1000)
                    .fetch_one(&mut *snap.transaction)
                    .await
                    .map_err(db_error)?;
            Ok(super::rankings::VolumeData {
                sales,
                volume,
                creators_earnings,
                dao_earnings,
            })
        },
    )
    .await
}

mod rankings;
pub(super) use rankings::{collector_rankings, creator_rankings, item_rankings};

mod accounts;
pub(super) use accounts::accounts;
