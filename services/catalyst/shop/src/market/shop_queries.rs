//! Shop queries implementation.

use super::*;
use crate::market::catalog::is_canonical_item_id;
use crate::market::trending_sales::ItemKey;

/// Where a branch's rows come from.
#[derive(Clone, Copy)]
pub(super) enum BranchRows<'a> {
    /// `unified_trades` joined to `shop.items`, or `shop.items` for the
    /// store, restricted by the item-key predicate over `i` when given.
    Live(Option<&'a str>),
    /// The stored item offers ([`StoredRows`]).
    Stored(StoredRows<'a>),
}

/// The offers `shop.item_offer` holds that a read at `now_p` with trades
/// floor `since_p` serves: a trade row not expired, effective, past the
/// floor, its verdict published by its network's ready trade-events cursor
/// (`item_offer_cursor`) and, for an NFT order, backed over its stored copy
/// of `shop.nft` (`catalog::nft_leg_backed_sql`); a store row as stored.
/// `dirty`, when given, is a predicate over `t` naming the keys the read
/// takes live instead, which this source leaves out.
#[derive(Clone, Copy)]
pub(super) struct StoredRows<'a> {
    pub now_p: &'a str,
    pub since_p: &'a str,
    pub dirty: Option<&'a str>,
}

/// One source of listings shaped like the old `mv_trades` join: an open
/// trade whose sent asset resolves to a mirrored item, or a CollectionStore
/// mint. The columns are what every feed's filters and projection read.
fn branch_base(
    source: UnifiedSource,
    acquisition: UnifiedAcquisition,
    filters: &UnifiedCatalogFilters,
    rows: BranchRows<'_>,
) -> String {
    let key_filter = match rows {
        BranchRows::Live(key_filter) => key_filter,
        BranchRows::Stored(stored) => {
            return stored_branch_base(source, acquisition, filters, stored);
        }
    };
    let keys = key_filter
        .map(|pred| format!(" AND {pred}"))
        .unwrap_or_default();
    match acquisition {
        UnifiedAcquisition::Trade => {
            let asset_type = match source {
                UnifiedSource::Native => ASSET_TYPE_USD_PEGGED_MANA,
                UnifiedSource::Legacy => ASSET_TYPE_ERC20,
            };
            let primary = if source == UnifiedSource::Legacy && legacy_primaries_only(filters) {
                " AND u.type = 'public_item_order'"
            } else {
                ""
            };
            const ITEM_KEY: &str = TRADE_ITEM_KEY;
            // A creator or item-key filter can discard the item within its index scan.
            // Otherwise keep the decoded ID inside the per-trade lookup:
            // OFFSET 0 prevents flattening it into a collection-wide join.
            let item_join = if filters.base.creator.is_empty() && key_filter.is_none() {
                format!(
                    "JOIN LATERAL (SELECT i.* FROM shop.items i WHERE {ITEM_KEY} OFFSET 0) i ON TRUE"
                )
            } else {
                format!("JOIN shop.items i ON {ITEM_KEY}")
            };
            format!(
                "SELECT '{source}'::text AS source, 'trade'::text AS acquisition, u.id::text AS trade_id, u.type AS trade_type, u.signer, \
                        i.contract_address, i.item_id::text AS item_id, u.token_id::text AS token_id, i.name, i.image, i.rarity, i.item_type, \
                        i.category AS wearable_category, i.body_shapes, i.emote_loop, i.emote_outcome_type, i.emote_has_sound, i.emote_has_geometry, i.creator, \
                        CASE WHEN u.type = 'public_item_order' THEN i.available END AS available, \
                        u.amount_received::numeric AS amount, i.network, u.created_at, i.search_is_collection_approved AS approved, \
                        u.chain_id, lower(u.trade_contract) AS trade_contract, \
                        CASE WHEN u.type = 'public_nft_order' THEN u.signer END AS seller, \
                        CASE WHEN u.token_id IS NOT NULL THEN mod(u.token_id::numeric, {shift}::numeric)::text END AS issued_id \
                 FROM unified_trades u \
                 {item_join} \
                 WHERE u.received_asset_type = {asset_type} AND {TRADE_ITEM_AVAILABLE}{primary}{keys}",
                source = source.as_str(),
                shift = ITEM_ID_SHIFT,
            )
        }
        UnifiedAcquisition::Store => format!(
            "SELECT 'legacy'::text AS source, 'store'::text AS acquisition, i.contract_address || '-' || i.item_id::text AS trade_id, 'public_item_order'::text AS trade_type, i.creator AS signer, \
                    i.contract_address, i.item_id::text AS item_id, NULL::text AS token_id, i.name, i.image, i.rarity, i.item_type, \
                    i.category AS wearable_category, i.body_shapes, i.emote_loop, i.emote_outcome_type, i.emote_has_sound, i.emote_has_geometry, i.creator, \
                    i.available, i.price::numeric AS amount, i.network, (to_timestamp(i.created_at) AT TIME ZONE 'UTC') AS created_at, i.search_is_collection_approved AS approved, \
                    NULL::integer AS chain_id, NULL::text AS trade_contract, \
                    NULL::text AS seller, NULL::text AS issued_id \
             FROM shop.items i \
             WHERE {store}{keys}",
            store = store_items_predicate(),
        ),
    }
}

/// [`branch_base`] over the stored offers ([`StoredRows`]), in its columns
/// and spelling: the item's columns as the decision stored them, a store
/// row's identity, signer, amount and creation as the store branch derives
/// them from the item.
fn stored_branch_base(
    source: UnifiedSource,
    acquisition: UnifiedAcquisition,
    filters: &UnifiedCatalogFilters,
    stored: StoredRows<'_>,
) -> String {
    let fresh = stored
        .dirty
        .map(|dirty| format!(" AND NOT {dirty}"))
        .unwrap_or_default();
    const ITEM: &str = "t.contract_address, t.item_id::text AS item_id";
    const ITEM_COLUMNS: &str = "t.name, t.image, t.rarity, t.item_type, t.category AS wearable_category, \
        t.body_shapes, t.emote_loop, t.emote_outcome_type, t.emote_has_sound, t.emote_has_geometry, t.creator";
    match acquisition {
        UnifiedAcquisition::Trade => {
            let asset_type = match source {
                UnifiedSource::Native => ASSET_TYPE_USD_PEGGED_MANA,
                UnifiedSource::Legacy => ASSET_TYPE_ERC20,
            };
            let primary = if source == UnifiedSource::Legacy && legacy_primaries_only(filters) {
                " AND t.type = 'public_item_order'"
            } else {
                ""
            };
            let (eth, matic) = crate::market::catalog::served_chains();
            format!(
                "SELECT '{source}'::text AS source, 'trade'::text AS acquisition, t.trade_id::text AS trade_id, t.type AS trade_type, t.signer, \
                        {ITEM}, t.token_id, {ITEM_COLUMNS}, \
                        CASE WHEN t.type = 'public_item_order' THEN t.available END AS available, \
                        t.amount_received::numeric AS amount, t.network_key AS network, t.created_at, t.approved, \
                        t.chain_id, lower(t.trade_contract) AS trade_contract, \
                        CASE WHEN t.type = 'public_nft_order' THEN t.signer END AS seller, \
                        CASE WHEN t.token_id IS NOT NULL THEN mod(t.token_id::numeric, {shift}::numeric)::text END AS issued_id \
                 FROM (SELECT o.*, false AS land_branch FROM shop.item_offer o) t \
                 WHERE t.acquisition = 'trade' AND t.received_asset_type = {asset_type}{primary}{fresh} \
                   AND {served} \
                   AND (t.type <> 'public_nft_order' OR {backed})",
                source = source.as_str(),
                shift = ITEM_ID_SHIFT,
                served = stored_trade_served_sql(stored.now_p, stored.since_p),
                backed = crate::market::catalog::nft_leg_backed_sql(stored.now_p, eth, matic, true),
            )
        }
        UnifiedAcquisition::Store => format!(
            "SELECT 'legacy'::text AS source, 'store'::text AS acquisition, t.contract_address || '-' || t.item_id::text AS trade_id, \
                    'public_item_order'::text AS trade_type, t.creator AS signer, {ITEM}, NULL::text AS token_id, {ITEM_COLUMNS}, \
                    t.available, t.price::numeric AS amount, t.network_key AS network, \
                    (to_timestamp(t.item_created_at) AT TIME ZONE 'UTC') AS created_at, t.approved, \
                    NULL::integer AS chain_id, NULL::text AS trade_contract, NULL::text AS seller, NULL::text AS issued_id \
             FROM shop.item_offer t WHERE t.acquisition = 'store'{fresh}"
        ),
    }
}

/// Whether a stored trade offer `t` (a `shop.item_offer` row) serves a read
/// at `now_p` with trades floor `since_p`: not expired, effective, past the
/// floor (`trades::counted_sql`), and its verdict published by its network's
/// ready trade-events cursor (`item_offer_cursor`, [`item_offer_cursor_cte_sql`]).
/// The one spelling of these clauses: the grouped read's stored branch and
/// the items grid's winners both take it. An NFT order is also backed over
/// its stored copy of `shop.nft`, which the caller adds.
pub(crate) fn stored_trade_served_sql(now_p: &str, since_p: &str) -> String {
    format!(
        "t.expires_at > {now_p} AND t.effective_since <= {now_p} AND {counted} \
         AND EXISTS (SELECT 1 FROM item_offer_cursor c WHERE c.network = t.network_key AND c.chain_id = t.chain_id \
                     AND t.verdict_block BETWEEN 0 AND c.folded_block)",
        counted = super::super::trades::counted_sql("t.", since_p),
    )
}

/// The CTE item [`StoredRows`] reads the verdict publication from: each
/// served network's trade-events cursor, ready at `now_p`.
pub(crate) fn item_offer_cursor_cte_sql(now_p: &str) -> String {
    format!(
        "item_offer_cursor AS MATERIALIZED ( \
           SELECT c.network, c.chain_id, c.folded_block FROM shop.chain_cursor c \
           WHERE c.indexer = 'trade_events' AND {ready})",
        ready = crate::market::trade_events::verdicts_ready_sql("c", now_p),
    )
}

/// The `shop.items` row `i` a row `u` of `unified_trades` sells: the item
/// of its sent leg, on the trade's own network.
pub(crate) const TRADE_ITEM_KEY: &str = "i.contract_address = u.contract_address_sent AND i.item_id = u.item_id AND i.network = lower(u.network)";

/// A trade row `u` of an item `i` is offered: an item order only while the
/// item has supply left.
pub(crate) const TRADE_ITEM_AVAILABLE: &str = "(u.type <> 'public_item_order' OR i.available > 0)";

/// The items `i` a CollectionStore offers: minted by the store, approved, in
/// supply, priced (not the unpriced sentinel), not a social emote, and off
/// Ethereum.
pub(crate) fn store_items_predicate() -> String {
    format!(
        "i.search_is_store_minter = true AND i.search_is_collection_approved = true AND i.available > 0 AND i.price > 0 \
         AND i.price <> {MAX_NUMERIC_NUMBER}::numeric AND i.emote_outcome_type IS NULL AND i.network <> 'ethereum'"
    )
}

const GENDER_EXPR: &str = "CASE WHEN mv.item_type = 'emote_v1' THEN NULL \
                                WHEN mv.body_shapes @> ARRAY['BaseMale','BaseFemale']::text[] THEN 'unisex' \
                                WHEN mv.body_shapes @> ARRAY['BaseMale']::text[] THEN 'male' \
                                WHEN mv.body_shapes @> ARRAY['BaseFemale']::text[] THEN 'female' \
                                ELSE NULL END";

/// The campaign selection: whole collections, individual items, or both
/// UNIONED. Fails closed (an empty page, never the unfiltered catalogue) only
/// when both named sets resolved empty. The item half leads with the
/// contracts so the index narrows before the composite matches exactly.
pub(super) fn unified_selection(
    b: &mut Builder,
    unified: &UnifiedCatalogFilters,
) -> Option<String> {
    if unified.contract_addresses.is_none() && unified.item_ids.is_none() {
        return None;
    }
    let collections = unified.contract_addresses.as_deref().unwrap_or_default();
    let items = unified.item_ids.as_deref().unwrap_or_default();
    if collections.is_empty() && items.is_empty() {
        return Some("FALSE".to_string());
    }
    let mut alternatives = Vec::new();
    if !collections.is_empty() {
        let p = b.bind_strings(
            &collections
                .iter()
                .map(|a| a.to_lowercase())
                .collect::<Vec<_>>(),
        );
        alternatives.push(format!("mv.contract_address = ANY({p})"));
    }
    if !items.is_empty() {
        let contracts_p = b.bind_strings(&id_contracts(items));
        let items_p = b.bind_strings(&items.iter().map(|id| id.to_lowercase()).collect::<Vec<_>>());
        alternatives.push(format!("(mv.contract_address = ANY({contracts_p}) AND mv.contract_address || '-' || mv.item_id::text = ANY({items_p}))"));
    }
    Some(format!("({})", alternatives.join(" OR ")))
}

/// The distinct lowercase contracts of `<contract>-<itemId>` ids.
pub(super) fn id_contracts(ids: &[String]) -> Vec<String> {
    let mut contracts: Vec<String> = ids
        .iter()
        .filter_map(|id| id.rsplit_once('-').map(|(c, _)| c.to_lowercase()))
        .collect();
    contracts.sort();
    contracts.dedup();
    contracts
}

/// The contracts a read names, lowercase: its `contractAddress`, else every
/// contract of its selection ([`unified_selection`]); `None` when it names
/// none. Every trade row the read keeps sells from one of them, so the
/// open-trades CTE can read only those.
pub(super) fn named_contracts(f: &UnifiedCatalogFilters) -> Option<Vec<String>> {
    if let Some(ca) = f.base.contract_address.as_deref().filter(|c| !c.is_empty()) {
        return Some(vec![ca.to_lowercase()]);
    }
    if f.contract_addresses.is_none() && f.item_ids.is_none() {
        return None;
    }
    let mut contracts = id_contracts(f.item_ids.as_deref().unwrap_or_default());
    contracts.extend(
        f.contract_addresses
            .iter()
            .flatten()
            .map(|c| c.to_lowercase()),
    );
    contracts.sort();
    contracts.dedup();
    Some(contracts)
}

/// The filters every feed shares, over the `mv` alias of [`branch_base`].
fn append_unified_filters(
    b: &mut Builder,
    wheres: &mut Vec<String>,
    unified: &UnifiedCatalogFilters,
) {
    let f = &unified.base;
    wheres.push("mv.approved = true".to_string());
    if let Some(ca) = f.contract_address.as_deref().filter(|c| !c.is_empty()) {
        let p = b.bind_string(ca.to_lowercase());
        wheres.push(format!("mv.contract_address = {p}"));
    }
    if let Some(selection) = unified_selection(b, unified) {
        wheres.push(selection);
    }
    if let Some(iid) = &f.item_id {
        let p = b.bind_string(iid.clone());
        wheres.push(format!("mv.item_id = {p}"));
    }
    if !f.creator.is_empty() {
        let p = b.bind_strings(
            &f.creator
                .iter()
                .map(|c| c.to_lowercase())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!("lower(mv.creator) = ANY({p})"));
    }
    match f.category.as_deref() {
        Some("emote") => wheres.push("mv.item_type ILIKE 'emote%'".to_string()),
        Some("wearable") => wheres.push("mv.item_type NOT ILIKE 'emote%'".to_string()),
        _ => {}
    }
    if !f.rarities.is_empty() {
        let p = b.bind_strings(
            &f.rarities
                .iter()
                .map(|r| r.to_lowercase())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!("lower(mv.rarity) = ANY({p})"));
    }
    if !f.wearable_categories.is_empty() {
        let p = b.bind_strings(
            &f.wearable_categories
                .iter()
                .map(|c| c.to_lowercase())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!("lower(mv.wearable_category) = ANY({p})"));
    }
    if f.is_smart {
        wheres.push("mv.item_type = 'smart_wearable_v1'".to_string());
    }
    // A wearable's emote columns are NULL, so these keep emotes only.
    if let Some(looped) = f.emote_loop {
        wheres.push(format!("mv.emote_loop = {looped}"));
    }
    if f.emote_has_sound {
        wheres.push("mv.emote_has_sound = true".to_string());
    }
    if f.emote_has_geometry {
        wheres.push("mv.emote_has_geometry = true".to_string());
    }
    if let Some(shapes) = body_shapes_for_genders(&f.wearable_genders) {
        let p = b.bind_strings(&shapes);
        wheres.push(format!(
            "(mv.item_type <> 'emote_v1' AND mv.body_shapes @> {p}::text[])"
        ));
    }
    if let Some(term) = f.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        for word in term.split_whitespace().take(8) {
            let p = b.bind_string(format!("%{}%", escape_like(word)));
            wheres.push(format!("mv.name ILIKE {p}"));
        }
    }
    if !f.include_social_emotes {
        wheres.push("mv.emote_outcome_type IS NULL".to_string());
    }
    match f.listing_type {
        Some(ShopListingType::Primary) => {
            wheres.push("mv.trade_type = 'public_item_order'".to_string())
        }
        Some(ShopListingType::Secondary) => {
            wheres.push("mv.trade_type <> 'public_item_order'".to_string())
        }
        None => {}
    }
}

/// The chains this deployment sells on, each (chain, marketplace, coupon
/// manager) pairing of them: a coupon is redeemable only by the marketplace
/// version its manager is wired into, on the chain it was signed for.
pub(crate) fn coupon_pairings() -> Vec<(i64, String, String)> {
    use super::super::listings::{offchain_marketplace_v2, offchain_marketplace_v3};
    use crate::coupons::contracts::{CouponMarketplace, coupon_contracts};
    let served = [
        super::super::wire::polygon_chain_id() as i64,
        super::super::wire::ethereum_chain_id() as i64,
    ];
    served
        .into_iter()
        .flat_map(|chain| {
            coupon_contracts(chain)
                .into_iter()
                .filter_map(move |contracts| {
                    let marketplace = match contracts.marketplace {
                        CouponMarketplace::OffChainMarketplaceV3 => offchain_marketplace_v3(chain),
                        CouponMarketplace::OffChainMarketplaceV2 => offchain_marketplace_v2(chain),
                    }?;
                    Some((
                        chain,
                        marketplace.address.to_lowercase(),
                        contracts.coupon_manager.address.to_lowercase(),
                    ))
                })
        })
        .collect()
}

/// The best live creator coupon for the listing `mv`, as `cp`: signed by the
/// listing's signer against the manager paired with the marketplace the
/// listing settles on, on the listing's own chain, covering its collection,
/// inside its window, neither cancelled nor revoked, with uses left as of the
/// last on-chain read. Biggest discount wins, then the one ending soonest.
/// Primaries only: the coupon contract mints collection items. The pairings
/// are the static registry, inlined.
fn coupon_join(now_p: &str) -> String {
    let pairings: Vec<String> = coupon_pairings()
        .into_iter()
        .map(|(chain, marketplace, manager)| format!("({chain}, '{marketplace}', '{manager}')"))
        .collect();
    let paired = if pairings.is_empty() {
        "FALSE".to_string()
    } else {
        format!(
            "(c.chain_id, mv.trade_contract, lower(c.coupon_manager)) IN (VALUES {})",
            pairings.join(", ")
        )
    };
    format!(
        " LEFT JOIN LATERAL ( \
           SELECT c.id, c.signer, c.coupon_manager, c.coupon_address, c.checks, c.discount_type, c.discount_ppm, c.root, \
                  c.collections, c.signature, c.expires_at, COALESCE(cs.uses, 0) AS used \
           FROM shop.coupons c \
           LEFT JOIN shop.coupon_state cs ON cs.coupon_id = c.id \
           WHERE mv.trade_type = 'public_item_order' \
             AND c.signer = lower(mv.signer) \
             AND c.chain_id = mv.chain_id \
             AND {paired} \
             AND c.effective_since <= {now_p} AND c.expires_at > {now_p} \
             AND lower(mv.contract_address) = ANY(c.collections) \
             AND c.discount_type = 1 AND c.discount_ppm > 0 AND c.discount_ppm < 1000000 \
             AND NOT COALESCE(cs.cancelled, false) AND NOT COALESCE(cs.revoked, false) \
             AND COALESCE(cs.uses, 0) < (c.checks->>'uses')::numeric \
           ORDER BY c.discount_ppm DESC, c.expires_at ASC, c.id ASC \
           LIMIT 1 \
         ) cp ON true"
    )
}

/// Which open trades a read of discounted rows alone (`discounted=true`)
/// takes when it names no contracts.
#[derive(Clone, Copy)]
enum CouponScope {
    /// Those of the live coupons' collections ([`coupon_collections_sql`]).
    Live,
    /// Every open trade: the parity oracle's.
    #[cfg(test)]
    All,
}

/// Every collection some coupon live at `now_p` covers, as a `text[]`
/// expression: each collection [`coupon_join`] can match, and more (the
/// join also checks the signer, chain, manager, discount and uses). A read
/// that keeps discounted rows only reads the open trades of these alone.
///
/// The trades CTE compares the raw `sent.contract_address`, which keeps its
/// index, where `coupon_join` compares `lower(mv.contract_address)`. They
/// agree on every row a branch keeps: the branch joins `shop.items` on that
/// address, and `items_contract_lowercase` holds it lowercase.
fn coupon_collections_sql(now_p: &str) -> String {
    format!(
        "(SELECT COALESCE(array_agg(DISTINCT x.collection), '{{}}'::text[]) \
          FROM shop.coupons c CROSS JOIN LATERAL unnest(c.collections) x(collection) \
          WHERE c.effective_since <= {now_p} AND c.expires_at > {now_p})"
    )
}

/// The coupon columns of a branch that can carry one: what the coupon
/// contract leaves (`price - floor(price * ppm / 1e6)`), the list price as
/// the compare-at, the units left at the sale price, and the buy-side payload.
const COUPON_COLUMNS: &str = "cp.id::text AS coupon_id, cp.discount_ppm AS coupon_discount_ppm, \
     EXTRACT(EPOCH FROM cp.expires_at)::bigint AS sale_ends_at, \
     CASE WHEN cp.id IS NOT NULL THEN LEAST((cp.checks->>'uses')::numeric - cp.used, \
          COALESCE(mv.available::numeric, (cp.checks->>'uses')::numeric - cp.used))::bigint END AS sale_units_left, \
     CASE WHEN cp.id IS NOT NULL THEN jsonb_build_object( \
          'id', cp.id, 'signer', cp.signer, 'couponManager', cp.coupon_manager, 'couponAddress', cp.coupon_address, \
          'checks', cp.checks, 'discountType', cp.discount_type, 'discount', cp.discount_ppm, 'root', cp.root, \
          'collections', to_jsonb(cp.collections), 'signature', cp.signature, 'used', cp.used) END AS coupon";
const NULL_COUPON_COLUMNS: &str = "NULL::text AS coupon_id, NULL::integer AS coupon_discount_ppm, NULL::bigint AS sale_ends_at, NULL::bigint AS sale_units_left, NULL::jsonb AS coupon";

/// One UNION branch: the base filtered, projected into the feed columns.
/// `rate_p` converts a MANA amount to USD wei; the native branch is USD already.
pub(super) fn unified_branch(
    b: &mut Builder,
    source: UnifiedSource,
    acquisition: UnifiedAcquisition,
    rate_p: Option<&str>,
    filters: &UnifiedCatalogFilters,
    now_p: &str,
) -> String {
    unified_branch_scoped(
        b,
        source,
        acquisition,
        rate_p,
        filters,
        now_p,
        BranchRows::Live(None),
    )
}

fn unified_branch_scoped(
    b: &mut Builder,
    source: UnifiedSource,
    acquisition: UnifiedAcquisition,
    rate_p: Option<&str>,
    filters: &UnifiedCatalogFilters,
    now_p: &str,
    rows: BranchRows<'_>,
) -> String {
    let base = branch_base(source, acquisition, filters, rows);
    // Creator coupons discount native primaries only: the coupon contract
    // mints collection items and settles in USD-pegged MANA.
    let with_coupons = source == UnifiedSource::Native && acquisition == UnifiedAcquisition::Trade;
    let usd_wei = match (rate_p, with_coupons) {
        (Some(rate_p), _) => format!("(mv.amount * {rate_p}::numeric)"),
        (None, true) => {
            "COALESCE(mv.amount - FLOOR(mv.amount * cp.discount_ppm / 1000000), mv.amount)"
                .to_string()
        }
        (None, false) => "mv.amount".to_string(),
    };
    let (compare_at, coupon_columns, join) = if with_coupons {
        (
            "CASE WHEN cp.id IS NOT NULL THEN mv.amount END",
            COUPON_COLUMNS,
            coupon_join(now_p),
        )
    } else {
        ("NULL::numeric", NULL_COUPON_COLUMNS, String::new())
    };
    let mana_wei = match source {
        UnifiedSource::Native => "NULL::text",
        UnifiedSource::Legacy => "mv.amount::text",
    };
    let mut wheres = Vec::new();
    append_unified_filters(b, &mut wheres, filters);
    match (filters.base.discounted, with_coupons) {
        (Some(true), true) => wheres.push("cp.id IS NOT NULL".to_string()),
        (Some(true), false) => wheres.push("FALSE".to_string()),
        (Some(false), true) => wheres.push("cp.id IS NULL".to_string()),
        _ => {}
    }
    format!(
        "SELECT mv.source, mv.acquisition, mv.trade_id, mv.trade_type, mv.signer, mv.contract_address, mv.item_id, mv.token_id, mv.name, mv.image, \
                mv.rarity, mv.item_type, mv.wearable_category, mv.emote_loop, mv.creator, mv.seller, mv.issued_id, \
                {usd_wei} AS usd_wei, {compare_at} AS compare_at_usd_wei, mv.available::text AS available, upper(mv.network) AS network, \
                (EXTRACT(EPOCH FROM mv.created_at) * 1000)::bigint AS created_at, {mana_wei} AS mana_wei, \
                {coupon_columns}, \
                {GENDER_EXPR} AS gender \
         FROM ({base}) mv{join} {where_clause}",
        where_clause = where_from(&wheres),
    )
}

/// Whether the legacy trade branch of `filters` takes primaries only ([`unified_branch`]).
fn legacy_primaries_only(filters: &UnifiedCatalogFilters) -> bool {
    !filters.include_legacy_secondary
}

/// The rows of `unified_trades` some trade branch of `filters` takes ([`branch_base`]) of the
/// trades of `kind` (`Primary`: item orders, `Secondary`: NFT orders), as a predicate over the
/// CTE's received asset `recv`: a USD-pegged trade for the native branch, and a MANA one for the
/// legacy branch, a primary only unless the read includes legacy resales. The CTE verifies no
/// other row: none of them could reach the read.
pub(crate) fn trades_read_by(filters: &UnifiedCatalogFilters, kind: ShopListingType) -> String {
    let mut reads = Vec::new();
    if filters.source.is_none_or(|s| s == UnifiedSource::Native) {
        reads.push(format!("recv.asset_type = {ASSET_TYPE_USD_PEGGED_MANA}"));
    }
    if filters.source.is_none_or(|s| s == UnifiedSource::Legacy)
        && (kind == ShopListingType::Primary || !legacy_primaries_only(filters))
    {
        reads.push(format!("recv.asset_type = {ASSET_TYPE_ERC20}"));
    }
    match reads.as_slice() {
        [] => "FALSE".to_string(),
        _ => format!("({})", reads.join(" OR ")),
    }
}

/// The branches the request's `source` keeps, each over every source of
/// `rows`, joined by UNION ALL.
fn unified_inner(
    b: &mut Builder,
    filters: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    now_p: &str,
    rows: &[BranchRows<'_>],
) -> String {
    let rate_p = (filters.source != Some(UnifiedSource::Native))
        .then(|| b.bind_string(rate_to_numeric_string(rate)));
    let branches = [
        (UnifiedSource::Native, UnifiedAcquisition::Trade),
        (UnifiedSource::Legacy, UnifiedAcquisition::Trade),
        (UnifiedSource::Legacy, UnifiedAcquisition::Store),
    ];
    branches
        .into_iter()
        .filter(|(source, _)| filters.source.is_none_or(|s| s == *source))
        .flat_map(|(source, acquisition)| {
            let rate = match source {
                UnifiedSource::Native => None,
                UnifiedSource::Legacy => rate_p.clone(),
            };
            rows.iter()
                .map(|r| {
                    unified_branch_scoped(
                        b,
                        source,
                        acquisition,
                        rate.as_deref(),
                        filters,
                        now_p,
                        *r,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

/// The outer price bounds, sort and page over the subquery `alias`.
fn outer_page_clauses(
    b: &mut Builder,
    alias: &str,
    f: &ShopCatalogFilters,
    mut wheres: Vec<String>,
) -> (String, String, String, String) {
    if let Some(bound) = f.min_price_credits.and_then(unified_min_price_bound_wei) {
        let p = b.bind_string(bound.to_string());
        wheres.push(format!("{alias}.usd_wei > {p}::numeric"));
    }
    if let Some(max_wei) = f.max_price_credits.and_then(credits_to_wei) {
        let p = b.bind_string(max_wei.to_string());
        wheres.push(format!("{alias}.usd_wei <= {p}::numeric"));
    }
    let explicit = f.sort_by.map(|s| s == ShopSortBy::Relevance);
    let relevance = match f.search.as_deref() {
        Some(search) if super::super::items::ranks_by_relevance(explicit, Some(search)) => {
            super::super::items::search_relevance_rank(b, &format!("{alias}.name"), search)
        }
        _ => None,
    };
    let sort_key = match f.sort_by {
        _ if relevance.is_some() => {
            format!("{}, {alias}.created_at DESC", relevance.unwrap_or_default())
        }
        Some(ShopSortBy::Cheapest) => format!("{alias}.usd_wei ASC"),
        Some(ShopSortBy::MostExpensive) => format!("{alias}.usd_wei DESC"),
        Some(ShopSortBy::Name) => format!("{alias}.name ASC"),
        Some(ShopSortBy::Discount) => format!(
            "{alias}.coupon_discount_ppm DESC NULLS LAST, {alias}.sale_ends_at ASC NULLS LAST, {alias}.created_at DESC"
        ),
        Some(ShopSortBy::Newest | ShopSortBy::Relevance) | None => {
            format!("{alias}.created_at DESC")
        }
    };
    let limit_p = b.bind_i64(shop_clamp_first(f.first));
    let offset_p = b.bind_i64(shop_clamp_skip(f.skip));
    (
        where_from(&wheres),
        format!("ORDER BY {sort_key}, {alias}.trade_id"),
        limit_p,
        offset_p,
    )
}

/// The `unified_trades` CTE at the clock's instant, counting mirrored
/// trades from its floor, over the trades of `contracts` when given
/// ([`named_contracts`]), else of the live coupons' collections when
/// `reads` keeps discounted rows alone ([`CouponScope::Live`]). Answers the
/// instant's parameter, which the coupon window binds too.
fn with_trades(
    b: &mut Builder,
    clock: FeedClock,
    contracts: Option<Vec<String>>,
    listing_type: Option<ShopListingType>,
    reads: &UnifiedCatalogFilters,
) -> String {
    with_scoped_trades(b, clock, contracts, listing_type, reads, CouponScope::Live)
}

/// [`with_trades`], over the open trades `coupons` names when `reads` keeps
/// discounted rows alone and names no contracts.
fn with_scoped_trades(
    b: &mut Builder,
    clock: FeedClock,
    contracts: Option<Vec<String>>,
    listing_type: Option<ShopListingType>,
    reads: &UnifiedCatalogFilters,
    coupons: CouponScope,
) -> String {
    with_keyed_trades(b, clock, contracts, None, listing_type, reads, coupons).0
}

/// [`with_trades`], with its item orders and listing legs restricted to the
/// canonical keys among `keys` when given (`catalog::ItemKeysSql`). Answers
/// the instant's parameter and those keys, bound once for the caller's own
/// key predicates; `None` when no key is canonical, and then the trades keep
/// the contract scope alone.
fn with_keyed_trades(
    b: &mut Builder,
    clock: FeedClock,
    contracts: Option<Vec<String>>,
    keys: Option<&[ItemKey]>,
    listing_type: Option<ShopListingType>,
    reads: &UnifiedCatalogFilters,
    coupons: CouponScope,
) -> (String, Option<BoundItemKeys>) {
    let now_p = b.bind_time(clock.now);
    let since_p = b.bind_opt_time(clock.since);
    // Every branch of a read of discounted rows alone keeps a trade only
    // when `coupon_join` finds it a live coupon (`unified_branch_scoped`),
    // and such a coupon covers the trade's collection.
    let contracts_p = match (contracts, coupons) {
        (Some(c), _) => Some(b.bind_strings(&c)),
        (None, CouponScope::Live) if reads.base.discounted == Some(true) => {
            Some(coupon_collections_sql(&now_p))
        }
        (None, _) => None,
    };
    let bound = keys.and_then(|keys| BoundItemKeys::bind(b, keys));
    b.push("WITH ");
    b.push(&unified_trades_cte_for_items(
        &now_p,
        &since_p,
        contracts_p.as_deref(),
        bound.as_ref().map(BoundItemKeys::sql),
        listing_type,
        Some(&|kind| trades_read_by(reads, kind)),
    ));
    b.push(" ");
    (now_p, bound)
}

/// The canonical keys among an [`ItemKey`] list, bound as three `text[]`s of
/// one length: networks, contracts and item IDs.
struct BoundItemKeys {
    networks: String,
    contracts: String,
    items: String,
}

impl BoundItemKeys {
    /// `None` when no key is canonical ([`is_canonical_item_id`]): no item
    /// can match one, so there is nothing to bind.
    fn bind(b: &mut Builder, keys: &[ItemKey]) -> Option<Self> {
        let (mut nets, mut contracts, mut items) = (Vec::new(), Vec::new(), Vec::new());
        for (n, c, i) in keys {
            if is_canonical_item_id(i) {
                nets.push(n.clone());
                contracts.push(c.clone());
                items.push(i.clone());
            }
        }
        if items.is_empty() {
            return None;
        }
        Some(Self {
            networks: b.bind_strings(&nets),
            contracts: b.bind_strings(&contracts),
            items: b.bind_strings(&items),
        })
    }

    fn sql(&self) -> crate::market::catalog::ItemKeysSql<'_> {
        crate::market::catalog::ItemKeysSql {
            networks: &self.networks,
            contracts: &self.contracts,
            items: &self.items,
        }
    }
}

/// The instant a feed is read at and the trades floor it sets
/// ([`super::super::trades::mirrored_since`]). A catalogue read's clock: the
/// trades check, the floor, the open trades and the coupon window of its rows
/// all decide on one instant, every page of the read alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedClock {
    pub now: chrono::NaiveDateTime,
    pub since: Option<chrono::NaiveDateTime>,
}

impl FeedClock {
    /// The clock of a read taken at `now`.
    pub(super) fn of(state: &MarketplaceState, now: chrono::DateTime<Utc>) -> Self {
        let now = now.naive_utc();
        Self {
            now,
            since: super::super::trades::mirrored_since(&state.settings, now),
        }
    }

    /// Now, counting every mirrored trade.
    #[cfg(test)]
    pub fn unbounded() -> Self {
        Self {
            now: Utc::now().naive_utc(),
            since: None,
        }
    }
}

fn compare_at_credits_expr(alias: &str) -> String {
    format!(
        "CASE WHEN {alias}.compare_at_usd_wei IS NOT NULL THEN CEIL({alias}.compare_at_usd_wei / {USD_WEI_PER_CREDIT}::numeric)::bigint END"
    )
}

pub fn build_shop_listings_sql(f: &ShopCatalogFilters, clock: FeedClock) -> Builder {
    shop_listings_sql(f, clock, CouponScope::Live)
}

/// [`build_shop_listings_sql`] over every open trade: the parity oracle of
/// its coupon scope.
#[cfg(test)]
pub(super) fn build_shop_listings_unscoped_sql(
    f: &ShopCatalogFilters,
    clock: FeedClock,
) -> Builder {
    shop_listings_sql(f, clock, CouponScope::All)
}

fn shop_listings_sql(f: &ShopCatalogFilters, clock: FeedClock, coupons: CouponScope) -> Builder {
    let mut b = Builder::new();
    let unified = UnifiedCatalogFilters {
        base: f.clone(),
        source: Some(UnifiedSource::Native),
        contract_addresses: None,
        item_ids: None,
        include_legacy_secondary: false,
    };
    let now_p = with_scoped_trades(
        &mut b,
        clock,
        named_contracts(&unified),
        None,
        &unified,
        coupons,
    );
    let inner = unified_branch(
        &mut b,
        UnifiedSource::Native,
        UnifiedAcquisition::Trade,
        None,
        &unified,
        &now_p,
    );
    let (where_clause, order, limit_p, offset_p) = outer_page_clauses(
        &mut b,
        "sub",
        f,
        vec![
            "sub.usd_wei > 0".to_string(),
            format!("sub.usd_wei <= {MAX_USD_WEI}::numeric"),
        ],
    );
    b.push(&format!(
        ", filtered AS (SELECT sub.*, CEIL(sub.usd_wei / {USD_WEI_PER_CREDIT}::numeric)::bigint AS price_credits, {compare_at} AS compare_at_credits \
         FROM ({inner}) sub {where_clause}) \
         SELECT page.*, counted.total FROM (SELECT count(*) AS total FROM filtered) counted \
         LEFT JOIN LATERAL (SELECT sub.*, true AS page_present FROM filtered sub {order} LIMIT {limit_p} OFFSET {offset_p}) page ON true {page_order}",
        compare_at = compare_at_credits_expr("sub"),
        page_order = order.replace("sub.", "page."),
    ));
    b
}

pub fn build_legacy_listings_sql(f: &LegacyCatalogFilters, clock: FeedClock) -> Builder {
    let mut b = Builder::new();
    let unified = UnifiedCatalogFilters {
        base: ShopCatalogFilters {
            category: f.category.clone(),
            rarities: f.rarities.clone(),
            wearable_categories: f.wearable_categories.clone(),
            search: f.search.clone(),
            listing_type: Some(ShopListingType::Primary),
            ..Default::default()
        },
        source: Some(UnifiedSource::Legacy),
        contract_addresses: None,
        item_ids: None,
        include_legacy_secondary: false,
    };
    let now_p = with_trades(&mut b, clock, None, None, &unified);
    let inner = unified_branch(
        &mut b,
        UnifiedSource::Legacy,
        UnifiedAcquisition::Trade,
        None,
        &unified,
        &now_p,
    );
    let order = match f.sort_by {
        Some(ShopSortBy::Cheapest) => "ORDER BY sub.usd_wei ASC",
        Some(ShopSortBy::MostExpensive) => "ORDER BY sub.usd_wei DESC",
        Some(ShopSortBy::Name) => "ORDER BY sub.name ASC",
        _ => "ORDER BY sub.created_at DESC",
    };
    let limit_p = b.bind_i64(shop_clamp_first(f.first));
    let offset_p = b.bind_i64(shop_clamp_skip(f.skip));
    b.push(&format!(", filtered AS (SELECT sub.* FROM ({inner}) sub) SELECT page.*, counted.total FROM (SELECT count(*) AS total FROM filtered) counted LEFT JOIN LATERAL (SELECT sub.*, true AS page_present FROM filtered sub {order}, sub.trade_id LIMIT {limit_p} OFFSET {offset_p}) page ON true {page_order}, page.trade_id", page_order = order.replace("sub.", "page.")));
    b
}

pub fn build_importable_listings_sql(seller: &str, clock: FeedClock) -> Builder {
    let mut b = Builder::new();
    let unified = UnifiedCatalogFilters {
        source: Some(UnifiedSource::Legacy),
        include_legacy_secondary: true,
        ..Default::default()
    };
    let now_p = with_trades(&mut b, clock, None, None, &unified);
    let inner = unified_branch(
        &mut b,
        UnifiedSource::Legacy,
        UnifiedAcquisition::Trade,
        None,
        &unified,
        &now_p,
    );
    let seller_p = b.bind_string(seller.to_lowercase());
    let limit_p = b.bind_i64(SHOP_MAX_PAGE_SIZE);
    b.push(&format!("SELECT sub.* FROM ({inner}) sub WHERE sub.signer = {seller_p} ORDER BY sub.created_at DESC, sub.trade_id LIMIT {limit_p}"));
    b
}

pub fn build_unified_listings_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    unified_listings_sql(f, rate, clock, CouponScope::Live)
}

/// Every row the branches of `f` keep at `now`, before the item core
/// collapses them, over `unified_trades` read live from `shop.trades` with
/// no trades floor: the item offers' oracle.
#[cfg(test)]
pub(crate) fn unified_rows_live_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    now: chrono::NaiveDateTime,
) -> Builder {
    let mut b = Builder::new();
    let now_p = b.bind_time(now);
    let since_p = b.bind_opt_time(None);
    b.push("WITH ");
    b.push(&crate::market::catalog::unified_trades_live_cte_sql(
        &now_p,
        &since_p,
        &|kind| trades_read_by(f, kind),
    ));
    let inner = unified_inner(&mut b, f, rate, &now_p, &[BranchRows::Live(None)]);
    b.push(&format!(" SELECT u.* FROM ({inner}) u"));
    b
}

/// [`build_unified_items_sql`] over `unified_trades` read live from
/// `shop.trades`, whatever `TRADE_LISTING_LEGS_READS` says: the grouped
/// read's oracle with the legs off.
#[cfg(test)]
pub(crate) fn build_unified_items_live_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    let mut b = Builder::new();
    let now_p = b.bind_time(clock.now);
    let since_p = b.bind_opt_time(clock.since);
    b.push("WITH ");
    b.push(&crate::market::catalog::unified_trades_live_cte_sql(
        &now_p,
        &since_p,
        &|kind| trades_read_by(f, kind),
    ));
    b.push(" ");
    let core = item_unified_core(&mut b, f, rate, &now_p, &[BranchRows::Live(None)]);
    push_items_page(&mut b, f, &core);
    b
}

/// [`build_unified_listings_sql`] over every open trade: the parity oracle
/// of its coupon scope.
#[cfg(test)]
pub(super) fn build_unified_listings_unscoped_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    unified_listings_sql(f, rate, clock, CouponScope::All)
}

fn unified_listings_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
    coupons: CouponScope,
) -> Builder {
    let mut b = Builder::new();
    let now_p = with_scoped_trades(
        &mut b,
        clock,
        named_contracts(f),
        f.base.listing_type,
        f,
        coupons,
    );
    let inner = unified_inner(&mut b, f, rate, &now_p, &[BranchRows::Live(None)]);
    let (where_clause, order, limit_p, offset_p) = outer_page_clauses(
        &mut b,
        "sub",
        &f.base,
        vec![
            "sub.usd_wei > 0".to_string(),
            format!("sub.usd_wei <= {MAX_USD_WEI}::numeric"),
        ],
    );
    b.push(&format!(
        ", filtered AS (SELECT sub.*, CEIL(sub.usd_wei / {USD_WEI_PER_CREDIT}::numeric)::bigint AS price_credits, {compare_at} AS compare_at_credits \
         FROM ({inner}) sub {where_clause}) \
         SELECT page.*, counted.total FROM (SELECT count(*) AS total FROM filtered) counted \
         LEFT JOIN LATERAL (SELECT sub.*, true AS page_present FROM filtered sub {order} LIMIT {limit_p} OFFSET {offset_p}) page ON true {page_order}",
        compare_at = compare_at_credits_expr("sub"),
        page_order = order.replace("sub.", "page."),
    ));
    b
}

/// A predicate on `shop.items` (`i`) matching the bound `keys` through its
/// PK `(network, contract_address, item_id)`, or `FALSE` when none is valid.
fn item_keys_predicate(keys: Option<&BoundItemKeys>) -> String {
    let Some(keys) = keys else {
        return "FALSE".to_string();
    };
    format!(
        "(i.network, i.contract_address, i.item_id) IN (\
         SELECT k.network, k.contract_address, k.item_id::numeric \
         FROM unnest({}::text[], {}::text[], {}::text[]) \
         AS k(network, contract_address, item_id))",
        keys.networks, keys.contracts, keys.items
    )
}

/// The UNION collapsed to one representative row per item, on its own
/// network: primary before secondary, native before legacy, cheapest, trade
/// before store; with the per-item `listing_count` window. The two
/// networks' contracts can share an address, so an item is its network,
/// contract and item ID, and a listing on one network never shadows or
/// counts for the other's item. Callers wrap it as `d`.
fn item_unified_core(
    b: &mut Builder,
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    now_p: &str,
    rows: &[BranchRows<'_>],
) -> String {
    let inner = unified_inner(b, f, rate, now_p, rows);
    format!(
        "SELECT DISTINCT ON (f.network, f.contract_address, f.item_id) f.*, CEIL(f.usd_wei / {USD_WEI_PER_CREDIT}::numeric)::bigint AS price_credits, {compare_at} AS compare_at_credits \
         FROM (SELECT u.*, COUNT(*) OVER (PARTITION BY u.network, u.contract_address, u.item_id) AS listing_count FROM ({inner}) u WHERE u.usd_wei > 0 AND u.usd_wei <= {MAX_USD_WEI}::numeric) f \
         ORDER BY f.network, f.contract_address, f.item_id, (CASE WHEN f.trade_type = 'public_item_order' THEN 0 ELSE 1 END), (CASE WHEN f.source = 'native' THEN 0 ELSE 1 END), \
                  f.usd_wei ASC, (CASE WHEN f.acquisition = 'trade' THEN 0 ELSE 1 END), f.trade_id",
        compare_at = compare_at_credits_expr("f"),
    )
}

pub fn build_unified_items_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    unified_items_sql(f, rate, clock, CouponScope::Live)
}

/// [`build_unified_items_sql`] over every open trade: the parity oracle of
/// its coupon scope.
#[cfg(test)]
pub(super) fn build_unified_items_unscoped_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    unified_items_sql(f, rate, clock, CouponScope::All)
}

fn unified_items_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
    coupons: CouponScope,
) -> Builder {
    let mut b = Builder::new();
    let now_p = with_scoped_trades(
        &mut b,
        clock,
        named_contracts(f),
        f.base.listing_type,
        f,
        coupons,
    );
    let core = item_unified_core(&mut b, f, rate, &now_p, &[BranchRows::Live(None)]);
    push_items_page(&mut b, f, &core);
    b
}

/// The grouped read's page over the per-item rows `core`: the price
/// bounds, the total, the sort and the page ([`outer_page_clauses`]).
fn push_items_page(b: &mut Builder, f: &UnifiedCatalogFilters, core: &str) {
    let (where_clause, order, limit_p, offset_p) =
        outer_page_clauses(b, "d", &f.base, vec!["d.usd_wei > 0".to_string()]);
    b.push(&format!(", filtered AS (SELECT d.* FROM ({core}) d {where_clause}) SELECT page.*, counted.total FROM (SELECT count(*) AS total FROM filtered) counted LEFT JOIN LATERAL (SELECT d.*, true AS page_present FROM filtered d {order} LIMIT {limit_p} OFFSET {offset_p}) page ON true {page_order}", page_order = order.replace("d.", "page.")));
}

/// [`build_unified_items_sql`] on the stored item offers, for a read whose
/// gate (`item_offer::gate`) passed on this snapshot and named `live`, the
/// keys it takes live: every other key's stored offers through the
/// read-time clauses ([`StoredRows`]), and `live`'s rows read as
/// [`build_items_by_keys_sql`] reads them, in the listing legs'
/// composition; then the same winner, count, filters, sort and page. The
/// two sources are disjoint by key and the winner and `listing_count` are
/// per item, so on a snapshot the gate passes the rows are the live read's.
/// `None` for a read of legacy MANA resales (`includeLegacySecondary`),
/// which the offers do not store.
pub fn build_unified_items_offers_sql(
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
    live: &[ItemKey],
) -> Option<Builder> {
    if !legacy_primaries_only(f) {
        return None;
    }
    let mut b = Builder::new();
    let now_p = b.bind_time(clock.now);
    let since_p = b.bind_opt_time(clock.since);
    let bound = BoundItemKeys::bind(&mut b, live);
    b.push(&format!(
        "WITH {gate}, {tail}, {cursor}",
        gate = crate::market::trade_listing::gate_ctes_sql(),
        tail = crate::market::catalog::listing_nft_tail_ctes_sql(),
        cursor = item_offer_cursor_cte_sql(&now_p),
    ));
    if let Some(keys) = &bound {
        let ids: Vec<String> = live.iter().map(|(_, c, i)| format!("{c}-{i}")).collect();
        let contracts_p = b.bind_strings(&id_contracts(&ids));
        b.push(", ");
        b.push(&crate::market::catalog::unified_trades_cte_for_offer_keys(
            &now_p,
            &since_p,
            &contracts_p,
            keys.sql(),
            f.base.listing_type,
            Some(&|kind| trades_read_by(f, kind)),
        ));
    }
    b.push(" ");
    let dirty = bound.as_ref().map(|keys| {
        format!(
            "(t.network_key, t.contract_address, t.item_id) IN (\
             SELECT k.network, k.contract_address, k.item_id::numeric \
             FROM unnest({}::text[], {}::text[], {}::text[]) AS k(network, contract_address, item_id))",
            keys.networks, keys.contracts, keys.items
        )
    });
    let key_filter = item_keys_predicate(bound.as_ref());
    let stored = BranchRows::Stored(StoredRows {
        now_p: &now_p,
        since_p: &since_p,
        dirty: dirty.as_deref(),
    });
    let rows = match bound {
        Some(_) => vec![stored, BranchRows::Live(Some(&key_filter))],
        None => vec![stored],
    };
    let core = item_unified_core(&mut b, f, rate, &now_p, &rows);
    push_items_page(&mut b, f, &core);
    Some(b)
}

/// The item core restricted to `keys`, each item on its own network (the
/// network, contract and item ID of [`ItemKey`]); order is the caller's.
///
/// Each key costs its own rows, not its contract's. The open trades are
/// those of the request's listing type and of the keys' contracts; their
/// item orders and listing legs are those of the keys
/// (`catalog::ItemKeysSql`), and every branch reads `shop.items` by the keys
/// (`item_keys_predicate`). NFT orders keep the contract scope: a token's
/// item comes from its ID. No row depends on another item's (the winner and
/// `listing_count` are per item), so a batch of keys answers each key as a
/// batch of one would.
pub fn build_items_by_keys_sql(
    keys: &[ItemKey],
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    let ids: Vec<String> = keys.iter().map(|(_, c, i)| format!("{c}-{i}")).collect();
    let mut b = Builder::new();
    let (now_p, bound) = with_keyed_trades(
        &mut b,
        clock,
        Some(id_contracts(&ids)),
        Some(keys),
        f.base.listing_type,
        f,
        CouponScope::Live,
    );
    let key_filter = item_keys_predicate(bound.as_ref());
    let core = item_unified_core(
        &mut b,
        f,
        rate,
        &now_p,
        &[BranchRows::Live(Some(&key_filter))],
    );
    items_by_keys_page(&mut b, keys, &core);
    b
}

/// `core`'s rows of `keys`, by the full key: the outer filter that keeps
/// each item on its own network.
fn items_by_keys_page(b: &mut Builder, keys: &[ItemKey], core: &str) {
    let keyed: Vec<String> = keys
        .iter()
        .map(|(n, c, i)| format!("{n}:{c}-{i}"))
        .collect();
    let keys_p = b.bind_strings(&keyed);
    b.push(&format!("SELECT d.* FROM ({core}) d WHERE d.usd_wei > 0 AND (lower(d.network) || ':' || d.contract_address || '-' || d.item_id) = ANY({keys_p})"));
}

/// The contract-scoped lookup by key, the parity oracle of
/// [`build_items_by_keys_sql`]: every open trade of both kinds of the keys'
/// contracts, every branch over all of `shop.items`, the keys applied only
/// in the outer filter.
#[cfg(test)]
pub(super) fn build_items_by_keys_contract_scoped_sql(
    keys: &[ItemKey],
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    let ids: Vec<String> = keys.iter().map(|(_, c, i)| format!("{c}-{i}")).collect();
    let mut b = Builder::new();
    let now_p = with_trades(&mut b, clock, Some(id_contracts(&ids)), None, f);
    let core = item_unified_core(&mut b, f, rate, &now_p, &[BranchRows::Live(None)]);
    items_by_keys_page(&mut b, keys, &core);
    b
}

const RARITY_ORDER: &[&str] = &[
    "unique",
    "mythic",
    "exotic",
    "legendary",
    "epic",
    "rare",
    "uncommon",
    "common",
];
const UNKNOWN_RARITY_DISTANCE: usize = RARITY_ORDER.len();

fn rarity_rank(rarity: &str) -> Option<usize> {
    let lower = rarity.to_ascii_lowercase();
    RARITY_ORDER.iter().position(|tier| *tier == lower)
}

/// A distance from the anchor's tier; `None` when the anchor's rarity is
/// unknown, so the caller omits the key (a bare integer in ORDER BY is a column position).
pub(super) fn related_rarity_sort_key(reference_rarity: Option<&str>) -> Option<String> {
    let anchor = reference_rarity.and_then(rarity_rank)?;
    let mut expr = String::from("CASE lower(d.rarity)");
    for (rank, tier) in RARITY_ORDER.iter().enumerate() {
        expr.push_str(&format!(" WHEN '{tier}' THEN {}", anchor.abs_diff(rank)));
    }
    expr.push_str(&format!(" ELSE {UNKNOWN_RARITY_DISTANCE} END"));
    Some(expr)
}

pub(super) struct ReferenceItem {
    pub(super) category: &'static str,
    pub(super) wearable_category: Option<String>,
    pub(super) rarity: Option<String>,
}

/// The rail of items like the anchor (`network`'s item at `contract_address`
/// and `item_id`): its category, then its rarity's tier. The anchor itself
/// is left out, and only on its own network: the other network's item at
/// the same contract and item ID is another item.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per related-items query parameter"
)]
pub fn build_related_items_sql(
    network: Network,
    contract_address: &str,
    item_id: &str,
    reference_category: &str,
    reference_wearable_category: Option<&str>,
    reference_rarity: Option<&str>,
    first: Option<i64>,
    rail: &RelatedItemsFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Builder {
    let mut b = Builder::new();
    let f = UnifiedCatalogFilters {
        base: ShopCatalogFilters {
            category: Some(reference_category.to_string()),
            wearable_categories: reference_wearable_category
                .map(|c| vec![c.to_string()])
                .unwrap_or_default(),
            listing_type: rail.listing_type,
            ..Default::default()
        },
        source: None,
        contract_addresses: None,
        item_ids: None,
        include_legacy_secondary: rail.include_legacy_secondary,
    };
    let now_p = with_trades(&mut b, clock, None, rail.listing_type, &f);
    let core = item_unified_core(&mut b, &f, rate, &now_p, &[BranchRows::Live(None)]);
    let net_p = b.bind_string(network.wire().to_string());
    let addr_p = b.bind_string(contract_address.to_lowercase());
    let item_p = b.bind_string(item_id.to_string());
    let limit_p = b.bind_i64(related_clamp_first(first));
    let order = match related_rarity_sort_key(reference_rarity) {
        Some(rarity_expr) => format!("ORDER BY {rarity_expr}, d.created_at DESC, d.trade_id"),
        None => "ORDER BY d.created_at DESC, d.trade_id".to_string(),
    };
    b.push(&format!("SELECT d.* FROM ({core}) d WHERE d.usd_wei > 0 AND (d.network <> {net_p} OR d.contract_address <> {addr_p} OR COALESCE(d.item_id, '') <> {item_p}) {order} LIMIT {limit_p}"));
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every part of the open-trade CTE filters the trade kinds the read lists before it
    /// verifies anything. A read of both kinds reads each kind's live trades apart, so each part
    /// can start from its kind's open trades; the listing legs read both at once.
    #[test]
    fn feeds_limit_trade_proofs_to_the_requested_listing_type() {
        const ITEM: &str = "= 'public_item_order'";
        const NFT: &str = "= 'public_nft_order'";
        for (listing_type, predicates) in [
            (Some(ShopListingType::Primary), &[ITEM][..]),
            (Some(ShopListingType::Secondary), &[NFT][..]),
            (
                None,
                &[ITEM, NFT, "IN ('public_item_order', 'public_nft_order')"][..],
            ),
        ] {
            let rate = ManaUsdRate::parse_usd_per_mana("0.02").unwrap();
            let clock = FeedClock::unbounded();
            let unified = UnifiedCatalogFilters {
                base: ShopCatalogFilters {
                    listing_type,
                    ..Default::default()
                },
                ..Default::default()
            };
            let related = build_related_items_sql(
                Network::Matic,
                "0xabc",
                "1",
                "wearable",
                Some("hat"),
                Some("rare"),
                Some(15),
                &RelatedItemsFilters {
                    listing_type,
                    ..Default::default()
                },
                rate,
                clock,
            );
            for query in [
                related,
                build_unified_items_sql(&unified, rate, clock),
                build_unified_listings_sql(&unified, rate, clock),
            ] {
                let kinds: Vec<&str> = query
                    .sql
                    .split("WHERE t.type ")
                    .skip(1)
                    .filter_map(|rest| rest.split(" AND ").next())
                    .collect();
                assert!(
                    !kinds.is_empty() && kinds.iter().all(|kind| predicates.contains(kind)),
                    "{listing_type:?}: {kinds:?}"
                );
                if listing_type.is_none() {
                    assert!(
                        kinds.contains(&ITEM) && kinds.contains(&NFT),
                        "the live trades of each kind are read apart: {kinds:?}"
                    );
                }
            }
        }
    }

    /// The open trades and the coupon window are decided at the clock's
    /// instant, the one parameter `with_trades` binds and answers.
    #[tokio::test]
    async fn the_trades_and_coupons_bind_the_clocks_instant() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 123_000)
            .unwrap()
            .naive_utc();
        let mut b = Builder::new();
        let now_p = with_trades(
            &mut b,
            FeedClock { now, since: None },
            None,
            None,
            &UnifiedCatalogFilters::default(),
        );
        assert_eq!(now_p, "$1");
        assert!(coupon_join(&now_p).contains("c.expires_at > $1"));
        assert!(!coupon_join(&now_p).contains("now()"));
        let bound: chrono::NaiveDateTime =
            sqlx::query_scalar_with("SELECT $1::timestamp WHERE $2::timestamp IS NULL", b.args)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(bound, now);
    }

    #[test]
    fn items_by_keys_pushes_valid_keys_into_shop_items_pk_and_guards_malformed_ids() {
        let rate = ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
        let clock = FeedClock::unbounded();
        let key = |n: &str, c: &str, i: &str| (n.to_string(), c.to_string(), i.to_string());
        let max_uint256 = "9".repeat(78);
        let too_long = "9".repeat(79);
        assert!(is_canonical_item_id("0") && is_canonical_item_id(&max_uint256));
        for bad in ["", "00", "007", "-1", "not-a-number", &too_long] {
            assert!(!is_canonical_item_id(bad), "{bad:?}");
        }

        let filters = UnifiedCatalogFilters {
            contract_addresses: Some(vec!["0xaa".to_string()]),
            item_ids: Some(vec!["0xbb-3".to_string()]),
            ..Default::default()
        };
        let mixed = [
            key("matic", "0xaa", "0"),
            key("ethereum", "0xbb", &max_uint256),
            key("matic", "0xcc", "007"),
            key("matic", "0xdd", "not-a-number"),
            key("matic", "0xee", "-1"),
            key("matic", "0xff", ""),
            key("matic", "0x11", &too_long),
        ];
        let sql = build_items_by_keys_sql(&mixed, &filters, rate, clock).sql;
        let pk_pred = "(i.network, i.contract_address, i.item_id) IN (SELECT k.network, k.contract_address, k.item_id::numeric FROM unnest($4::text[], $5::text[], $6::text[]) AS k(network, contract_address, item_id))";
        assert_eq!(
            sql.matches(pk_pred).count(),
            3,
            "every branch pushes the PK filter into shop.items: {sql}"
        );
        assert!(
            !sql.contains("OFFSET 0) i ON TRUE"),
            "trade branches drop the lateral fence when keys filter shop.items: {sql}"
        );
        assert!(
            sql.contains("mv.contract_address = ANY(")
                && sql.contains("mv.contract_address || '-' || mv.item_id::text = ANY("),
            "existing filters intersect with the key pushdown: {sql}"
        );

        let empty =
            build_items_by_keys_sql(&[], &UnifiedCatalogFilters::default(), rate, clock).sql;
        let malformed = build_items_by_keys_sql(
            &[
                key("matic", "0xaa", "007"),
                key("matic", "0xbb", "bad"),
                key("matic", "0xcc", &too_long),
            ],
            &UnifiedCatalogFilters::default(),
            rate,
            clock,
        )
        .sql;
        for q in [&empty, &malformed] {
            assert_eq!(q.matches(" AND FALSE").count(), 3, "{q}");
            assert!(!q.contains("k.item_id::numeric"), "{q}");
        }
    }
}
