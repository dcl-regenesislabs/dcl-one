//! `/v1/users/{address}/{wearables,emotes,names}` and their `grouped`,
//! `urn-token` and `names-only` forms over the `nft` index
//! (`owned_items::owned_copies`, the unavailable envelope until it is
//! published and recent) and the names subgraph reader
//! (`graph::owned_names`; 30 s each). Pages are 1-based as the old
//! `PaginatedResponse::new_1based` made them; `totalItems` counts distinct
//! URNs on the flat wearable and emote lists.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::graph;
use super::owned_items::{self, OwnedCopy};
use super::readers;
use super::wire::Params;
use super::{MarketplaceState, SharedState};

pub const FIRST_DEFAULT: i64 = 100;
pub const SKIP_DEFAULT: i64 = 0;

#[derive(Debug, Clone, Default)]
pub struct UserAssetsFilters {
    pub first: i64,
    pub skip: i64,
    pub category: Option<String>,
    pub rarity: Option<String>,
    pub name: Option<String>,
    pub order_by: Option<String>,
    pub direction: Option<String>,
    pub item_type: Option<Vec<String>>,
}

pub fn parse_user_assets_params(pairs: &[(String, String)]) -> UserAssetsFilters {
    const MAX_LIMIT: i64 = 1000;
    let p = Params::new(pairs);
    let limit = p.get_integer("limit");
    let offset = p.get_integer("offset");
    let first = p.get_integer("first");
    let skip = p.get_integer("skip");
    let requested_limit = limit.or(first).unwrap_or(FIRST_DEFAULT);
    let requested_skip = offset.or(skip).unwrap_or(SKIP_DEFAULT).max(0);
    let item_type_list = p.get_list("itemType", &[]);
    UserAssetsFilters {
        first: requested_limit.clamp(0, MAX_LIMIT),
        skip: requested_skip,
        category: p.get_string("category", None),
        rarity: p.get_string("rarity", None),
        name: p.get_string("name", None),
        order_by: p.get_string("orderBy", None),
        direction: p.get_string("direction", None),
        item_type: if item_type_list.is_empty() {
            None
        } else {
            Some(item_type_list)
        },
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct AssetsHttpResponse<T> {
    pub ok: bool,
    pub data: PaginatedAssetsBody<T>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct PaginatedAssetsBody<T> {
    pub elements: Vec<T>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub page: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub pages: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub limit: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total: i64,
    #[serde(rename = "totalItems", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "number", optional))]
    pub total_items: Option<i64>,
}

/// The old `PaginatedResponse::new_1based` over `limit`/`skip`.
pub fn create_paginated_response<T>(
    elements: Vec<T>,
    total: i64,
    first: i64,
    skip: i64,
    total_items: Option<i64>,
) -> AssetsHttpResponse<T> {
    let limit = if first == 0 { 1 } else { first };
    let page = skip / limit + 1;
    let pages = (total + limit - 1) / limit;
    AssetsHttpResponse {
        ok: true,
        data: PaginatedAssetsBody {
            elements,
            page,
            pages,
            limit,
            total,
            total_items,
        },
    }
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct ProfileWearable {
    pub urn: String,
    pub id: String,
    #[serde(rename = "tokenId")]
    pub token_id: String,
    pub category: String,
    #[serde(rename = "transferredAt")]
    pub transferred_at: Option<String>,
    pub name: String,
    pub rarity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub price: Option<String>,
}

pub type ProfileEmote = ProfileWearable;

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct ProfileName {
    pub name: String,
    #[serde(rename = "contractAddress")]
    pub contract_address: String,
    #[serde(rename = "tokenId")]
    pub token_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub price: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct UrnToken {
    pub urn: String,
    #[serde(rename = "tokenId")]
    pub token_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct NameOnly {
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct IndividualData {
    pub id: String,
    #[serde(rename = "tokenId")]
    pub token_id: String,
    #[serde(rename = "transferredAt")]
    pub transferred_at: String,
    pub price: String,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct GroupedWearable {
    pub urn: String,
    pub amount: String,
    #[serde(rename = "individualData")]
    pub individual_data: Vec<IndividualData>,
    pub name: String,
    pub rarity: String,
    #[serde(rename = "minTransferredAt")]
    pub min_transferred_at: String,
    #[serde(rename = "maxTransferredAt")]
    pub max_transferred_at: String,
    pub category: String,
    #[serde(rename = "itemType", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub item_type: Option<String>,
}

fn profile_row(c: &OwnedCopy) -> ProfileWearable {
    ProfileWearable {
        urn: c.urn.clone(),
        id: format!("{}:{}", c.urn, c.token_id),
        token_id: c.token_id.clone(),
        category: c.category.clone(),
        transferred_at: Some(c.transferred_at.to_string()),
        name: c.name.clone(),
        rarity: c.rarity.clone(),
        price: Some(c.price.clone()),
    }
}

async fn owned_or_unavailable(
    state: &MarketplaceState,
    owner: &str,
    category: &str,
) -> Result<std::sync::Arc<Vec<OwnedCopy>>, Response> {
    let gate =
        owned_items::require_inventory(state, category, super::internal_server_error).await?;
    owned_items::owned_copies(state, gate, owner, category)
        .await
        .map_err(|e| e.into_response(|m| readers::upstream_failed("/v1/users", m)))
}

/// The flat list: owned copies newest first.
pub async fn profile_assets(
    state: &MarketplaceState,
    owner: &str,
    category: &str,
    first: i64,
    skip: i64,
) -> Result<(Vec<ProfileWearable>, i64, i64), Response> {
    let owned = owned_or_unavailable(state, owner, category).await?;
    let page: Vec<_> = owned
        .iter()
        .skip(crate::market::casts::page(skip))
        .take(crate::market::casts::page(first))
        .map(profile_row)
        .collect();
    let total = crate::market::casts::len_i64(owned.len());
    let total_items = crate::market::casts::len_i64(
        owned
            .iter()
            .map(|c| c.urn.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
    );
    Ok((page, total, total_items))
}

/// One row per URN over owned copies, with the old filters
/// (`category`, `rarity`, `name`, `itemType`) and sorts.
pub async fn grouped_assets(
    state: &MarketplaceState,
    owner: &str,
    category: &str,
    f: &UserAssetsFilters,
) -> Result<(Vec<GroupedWearable>, i64), Response> {
    let owned = owned_or_unavailable(state, owner, category).await?;
    let mut groups: BTreeMap<String, GroupedWearable> = BTreeMap::new();
    for c in owned.iter() {
        let g = groups
            .entry(c.urn.clone())
            .or_insert_with(|| GroupedWearable {
                urn: c.urn.clone(),
                amount: "0".to_string(),
                individual_data: Vec::new(),
                name: c.name.clone(),
                rarity: c.rarity.clone(),
                min_transferred_at: c.transferred_at.to_string(),
                max_transferred_at: c.transferred_at.to_string(),
                category: c.category.clone(),
                item_type: (category == "wearable").then(|| c.item_type.clone()),
            });
        g.individual_data.push(IndividualData {
            id: format!("{}:{}", c.urn, c.token_id),
            token_id: c.token_id.clone(),
            transferred_at: c.transferred_at.to_string(),
            price: c.price.clone(),
        });
        g.amount = g.individual_data.len().to_string();
        let min = g
            .min_transferred_at
            .parse::<i64>()
            .unwrap_or(0)
            .min(c.transferred_at);
        let max = g
            .max_transferred_at
            .parse::<i64>()
            .unwrap_or(0)
            .max(c.transferred_at);
        g.min_transferred_at = min.to_string();
        g.max_transferred_at = max.to_string();
    }
    let mut rows: Vec<GroupedWearable> = groups.into_values().collect();
    if let Some(cat) = &f.category {
        rows.retain(|g| g.category.eq_ignore_ascii_case(cat));
    }
    if let Some(rarity) = &f.rarity {
        rows.retain(|g| g.rarity.eq_ignore_ascii_case(rarity));
    }
    if let Some(name) = f
        .name
        .as_deref()
        .map(str::to_lowercase)
        .filter(|n| !n.is_empty())
    {
        rows.retain(|g| g.name.to_lowercase().contains(&name));
    }
    if let Some(types) = &f.item_type {
        rows.retain(|g| {
            g.item_type
                .as_ref()
                .is_some_and(|t| types.iter().any(|w| w == t))
        });
    }
    let desc = f
        .direction
        .as_deref()
        .is_none_or(|d| !d.eq_ignore_ascii_case("asc"));
    rows.sort_by(|a, b| {
        let ord = match f.order_by.as_deref() {
            Some("name") => a.name.cmp(&b.name),
            Some("rarity") => a.rarity.cmp(&b.rarity),
            _ => a
                .max_transferred_at
                .parse::<i64>()
                .unwrap_or(0)
                .cmp(&b.max_transferred_at.parse::<i64>().unwrap_or(0)),
        };
        let ord = if desc { ord.reverse() } else { ord };
        ord.then_with(|| a.urn.cmp(&b.urn))
    });
    let total = crate::market::casts::len_i64(rows.len());
    Ok((
        rows.into_iter()
            .skip(crate::market::casts::page(f.skip))
            .take(crate::market::casts::page(f.first))
            .collect(),
        total,
    ))
}

pub async fn urn_tokens(
    state: &MarketplaceState,
    owner: &str,
    category: &str,
    first: i64,
    skip: i64,
) -> Result<(Vec<UrnToken>, i64), Response> {
    let owned = owned_or_unavailable(state, owner, category).await?;
    let total = crate::market::casts::len_i64(owned.len());
    Ok((
        owned
            .iter()
            .skip(crate::market::casts::page(skip))
            .take(crate::market::casts::page(first))
            .map(|c| UrnToken {
                urn: c.urn.clone(),
                token_id: c.token_id.clone(),
            })
            .collect(),
        total,
    ))
}

/// The owner's NAMEs from the node's NAME source, a display read.
async fn names_of(
    state: &MarketplaceState,
    owner: &str,
) -> Result<Vec<graph::OwnedName>, Response> {
    use crate::chain_index::names::{NamesError, Purpose};
    let source = state.name_source();
    let authority = state
        .names()
        .map_err(|e| super::unavailable(source, &e.to_string()))?;
    authority
        .owned_names(owner, Purpose::Display)
        .await
        .map(|answer| (*answer.value).clone())
        .map_err(|e| match e {
            NamesError::NotEstablished(message) | NamesError::Ambiguous(message) => {
                super::unavailable(source, &message)
            }
            NamesError::Failed(message) | NamesError::Transient(message) => {
                readers::upstream_failed("/v1/users/names", &message)
            }
        })
}

fn respond<T: Serialize>(
    elements: Vec<T>,
    total: i64,
    f: &UserAssetsFilters,
    total_items: Option<i64>,
) -> Response {
    Json(create_paginated_response(
        elements,
        total,
        f.first,
        f.skip,
        total_items,
    ))
    .into_response()
}

pub async fn get_user_wearables(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match profile_assets(&state, &address.to_lowercase(), "wearable", f.first, f.skip).await {
        Ok((data, total, total_items)) => respond(data, total, &f, Some(total_items)),
        Err(r) => r,
    }
}

pub async fn get_user_emotes(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match profile_assets(&state, &address.to_lowercase(), "emote", f.first, f.skip).await {
        Ok((data, total, total_items)) => respond(data, total, &f, Some(total_items)),
        Err(r) => r,
    }
}

pub async fn get_user_grouped_wearables(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match grouped_assets(&state, &address.to_lowercase(), "wearable", &f).await {
        Ok((data, total)) => respond(data, total, &f, None),
        Err(r) => r,
    }
}

pub async fn get_user_grouped_emotes(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match grouped_assets(&state, &address.to_lowercase(), "emote", &f).await {
        Ok((data, total)) => respond(data, total, &f, None),
        Err(r) => r,
    }
}

pub async fn get_user_wearables_urn_token(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match urn_tokens(&state, &address.to_lowercase(), "wearable", f.first, f.skip).await {
        Ok((data, total)) => respond(data, total, &f, None),
        Err(r) => r,
    }
}

pub async fn get_user_emotes_urn_token(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match urn_tokens(&state, &address.to_lowercase(), "emote", f.first, f.skip).await {
        Ok((data, total)) => respond(data, total, &f, None),
        Err(r) => r,
    }
}

pub async fn get_user_names(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match names_of(&state, &address.to_lowercase()).await {
        Ok(names) => {
            let total = crate::market::casts::len_i64(names.len());
            let data: Vec<ProfileName> = names
                .into_iter()
                .skip(crate::market::casts::page(f.skip))
                .take(crate::market::casts::page(f.first))
                .map(|n| ProfileName {
                    name: n.name,
                    contract_address: n.contract_address,
                    token_id: n.token_id,
                    price: n.price,
                })
                .collect();
            respond(data, total, &f, None)
        }
        Err(r) => r,
    }
}

pub async fn get_user_names_only(
    State(state): State<SharedState>,
    Path(address): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let f = parse_user_assets_params(&pairs);
    match names_of(&state, &address.to_lowercase()).await {
        Ok(names) => {
            let total = crate::market::casts::len_i64(names.len());
            let data: Vec<NameOnly> = names
                .into_iter()
                .skip(crate::market::casts::page(f.skip))
                .take(crate::market::casts::page(f.first))
                .map(|n| NameOnly { name: n.name })
                .collect();
            respond(data, total, &f, None)
        }
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paginated_body_keeps_its_wire_shape() {
        let page = create_paginated_response(vec!["a", "b"], 10, 5, 5, Some(12));
        assert_eq!(
            serde_json::to_value(page).unwrap(),
            json!({ "ok": true, "data": { "elements": ["a", "b"], "page": 2, "pages": 2, "limit": 5, "total": 10, "totalItems": 12 } })
        );
        let page = create_paginated_response(Vec::<&str>::new(), 7, 0, 3, None);
        assert_eq!(
            serde_json::to_value(page).unwrap(),
            json!({ "ok": true, "data": { "elements": [], "page": 4, "pages": 7, "limit": 1, "total": 7 } })
        );
        let body = serde_json::to_value(create_paginated_response(
            Vec::<&str>::new(),
            0,
            100,
            0,
            None,
        ))
        .unwrap();
        assert_eq!(
            (
                body["data"]["page"].as_i64(),
                body["data"]["pages"].as_i64()
            ),
            (Some(1), Some(0))
        );
    }

    #[test]
    fn an_owned_row_keeps_its_wire_shape_and_the_params_clamp() {
        let copy = OwnedCopy {
            urn: "urn:decentraland:ethereum:collections-v2:0xabc:0".into(),
            token_id: "3".into(),
            transferred_at: 300,
            price: "10".into(),
            rarity: "common".into(),
            name: "Item".into(),
            category: "eyewear".into(),
            item_type: "wearable_v2".into(),
        };
        let owned = serde_json::to_value(profile_row(&copy)).unwrap();
        assert_eq!(
            owned,
            json!({ "urn": copy.urn, "id": format!("{}:3", copy.urn), "tokenId": "3", "category": "eyewear", "transferredAt": "300", "name": "Item", "rarity": "common", "price": "10" })
        );
        let f = parse_user_assets_params(&[
            ("limit".to_string(), "5000".to_string()),
            ("offset".to_string(), "-2".to_string()),
            ("itemType".to_string(), "wearable_v2".to_string()),
        ]);
        assert_eq!(
            (f.first, f.skip, f.item_type.as_deref()),
            (1000, 0, Some(&["wearable_v2".to_string()][..]))
        );
    }
}
