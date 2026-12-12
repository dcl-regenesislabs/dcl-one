// from: shop@94584a5c:app/src/lib/campaign.ts (the campaign's collections by Builder tag), app/src/lib/contentful.ts (the ADMIN entry: the seasonal campaign and its banner slots); marketplace@f3956826:webapp/src/modules/event/{actions,sagas}.ts (FETCH_EVENT), webapp/src/modules/vendor/decentraland/builder/api.ts (fetchAddressesByTag: GET /v1/addresses?tag=, the {ok, data: string[]} envelope)
//! Campaigns: the seasonal storefront (`/shop/event`, the Overview hero and
//! the campaign tab) and the collections it selects. Upstream read two
//! services for it: the marketing CMS (Contentful) for the campaign entry
//! and its banners, and the Builder for the collections carrying the
//! campaign's tags (`GET /v1/addresses?tag=`). Neither is a Shop authority
//! v2 has: the Builder here answers `GET /v1/addresses?tag=` from the tags
//! creators write in their items' `data.tags`, which any creator sets, not
//! from a selection the operator curates, and a CMS is not configured on
//! every node. So the Shop owns the campaign as data
//! (`shop.campaigns`: one row per campaign, its window, its tags and the
//! banner content; `shop.campaign_collections`: the approved collections a
//! tag selects), written by the operator behind the market's admin bearer
//! (`MARKET_ADMIN_TOKEN`) and `DATA_WRITES_ENABLED`, read publicly:
//!
//! | route | answer |
//! | --- | --- |
//! | `GET /v1/campaigns/active` | the campaign whose window contains now (`data: null` when none: an empty campaign is not a filter) |
//! | `GET /v1/campaigns/{id}` | one campaign, window or not |
//! | `GET /v1/campaign-collections?tag=` | the Builder's `{ok, data: [address]}`: the collections of every tag named, deduplicated |
//! | `PUT`/`DELETE /admin/campaigns/{id}` | the operator upserts or removes a campaign |
//! | `PUT /admin/campaigns/{id}/collections` | the operator sets the collections of the campaign's main tag, each an approved collection of the mirror |
//! | `PUT /admin/campaigns/{id}/items` | the operator sets the campaign's single items, each an item of an approved collection of the mirror |
//! | `POST /admin/campaign-images`, `GET /v1/campaign-images/{hash}` | the banner art ([`images`]) |
//!
//! A campaign's content (its label per locale, its banner, its accent and
//! theme) is typed and validated on write ([`content`]), so both clients,
//! the web Shop and the in-world Shop, read one shape and show the banner
//! and the campaign's items only while `/v1/campaigns/active` answers one.
//!
//! A campaign's collections feed the catalog's own `contractAddress`
//! selection (`GET /v3/catalog/unified?contractAddress=`), which fails
//! closed when the set is empty; nothing here filters the catalog itself.

use crate::shared::routing::{erase, get, put};
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::market::admin::require_admin;
use super::market::catalogue::{self, Access, Purpose};
use super::market::mirrors::Mirror;
use super::market::wire::ApiError;
use super::market::{MarketplaceState, SharedState, is_valid_eth_address};

pub mod content;
pub mod images;
#[cfg(test)]
mod tests_db;

use content::{Accent, Banner, Localized};

pub const MAX_TAGS: usize = 16;
pub const MAX_COLLECTIONS_PER_TAG: usize = 120;
pub const MAX_ITEMS: usize = 120;
pub const MAX_BANNER_BYTES: usize = 32 * 1024;

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CampaignCollection {
    pub tag: String,
    pub network: String,
    pub contract_address: String,
}

/// A single item a campaign shows beside its collections'.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CampaignItem {
    pub network: String,
    pub contract_address: String,
    pub item_id: String,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Campaign {
    pub id: String,
    pub name: String,
    /// The tab, rail and page title, per locale.
    pub label: Localized,
    /// `label.en`, for the readers of the single tab name.
    pub tab_name: Option<String>,
    pub theme: Option<String>,
    pub main_tag: String,
    pub tags: Vec<String>,
    /// Milliseconds; `None` = open-ended.
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub starts_at: Option<i64>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub ends_at: Option<i64>,
    pub enabled: bool,
    /// Whether the window contains now and the campaign is enabled.
    pub active: bool,
    /// `None` without a banner, or for a document stored before banners
    /// were typed.
    pub banner: Option<Banner>,
    pub accent: Option<Accent>,
    pub collections: Vec<CampaignCollection>,
    pub items: Vec<CampaignItem>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub updated_at: i64,
}

fn ms(t: Option<NaiveDateTime>) -> Option<i64> {
    t.map(|t| t.and_utc().timestamp_millis())
}

fn active_now(
    enabled: bool,
    starts_at: Option<NaiveDateTime>,
    ends_at: Option<NaiveDateTime>,
    now: NaiveDateTime,
) -> bool {
    enabled && starts_at.is_none_or(|s| s <= now) && ends_at.is_none_or(|e| now < e)
}

const CAMPAIGN_COLUMNS: &str = "id, name, tab_name, label, theme, main_tag, tags, starts_at, ends_at, enabled, banner, accent, updated_at";

/// The stored label, or one made of the tab name (or the name) for a row
/// written before labels.
fn label_of(stored: &Value, tab_name: Option<&str>, name: &str) -> Localized {
    serde_json::from_value::<Localized>(stored.clone())
        .ok()
        .and_then(|l| content::localized("label", &l, usize::MAX).ok())
        .unwrap_or_else(|| Localized::en(tab_name.filter(|t| !t.trim().is_empty()).unwrap_or(name)))
}

fn campaign_row(r: &sqlx::postgres::PgRow, now: NaiveDateTime) -> Campaign {
    let starts_at: Option<NaiveDateTime> = r.get("starts_at");
    let ends_at: Option<NaiveDateTime> = r.get("ends_at");
    let enabled: bool = r.get("enabled");
    let name: String = r.get("name");
    let tab_name: Option<String> = r.get("tab_name");
    let label = label_of(&r.get::<Value, _>("label"), tab_name.as_deref(), &name);
    Campaign {
        id: r.get("id"),
        tab_name: label.fallback().map(str::to_string),
        name,
        label,
        theme: r.get("theme"),
        main_tag: r.get("main_tag"),
        tags: r.get("tags"),
        starts_at: ms(starts_at),
        ends_at: ms(ends_at),
        enabled,
        active: active_now(enabled, starts_at, ends_at, now),
        banner: serde_json::from_value(r.get::<Value, _>("banner")).ok(),
        accent: r
            .get::<Option<Value>, _>("accent")
            .and_then(|a| serde_json::from_value(a).ok()),
        collections: Vec::new(),
        items: Vec::new(),
        updated_at: r
            .get::<NaiveDateTime, _>("updated_at")
            .and_utc()
            .timestamp_millis(),
    }
}

async fn with_collections(pool: &PgPool, mut campaign: Campaign) -> Result<Campaign, ApiError> {
    let mut tags = campaign.tags.clone();
    if !tags.contains(&campaign.main_tag) {
        tags.insert(0, campaign.main_tag.clone());
    }
    let rows = sqlx::query("SELECT tag, network, contract_address FROM shop.campaign_collections WHERE tag = ANY($1) ORDER BY tag, network, contract_address")
        .bind(&tags)
        .fetch_all(pool)
        .await?;
    campaign.collections = rows
        .iter()
        .map(|r| CampaignCollection {
            tag: r.get("tag"),
            network: r.get("network"),
            contract_address: r.get("contract_address"),
        })
        .collect();
    let rows = sqlx::query("SELECT network, contract_address, item_id::text AS item_id FROM shop.campaign_items WHERE campaign_id = $1 ORDER BY network, contract_address, item_id")
        .bind(&campaign.id)
        .fetch_all(pool)
        .await?;
    campaign.items = rows
        .iter()
        .map(|r| CampaignItem {
            network: r.get("network"),
            contract_address: r.get("contract_address"),
            item_id: r.get("item_id"),
        })
        .collect();
    Ok(campaign)
}

pub async fn get_campaign(pool: &PgPool, id: &str) -> Result<Option<Campaign>, ApiError> {
    let now = Utc::now().naive_utc();
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {CAMPAIGN_COLUMNS} FROM shop.campaigns WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(r) => Ok(Some(with_collections(pool, campaign_row(&r, now)).await?)),
        None => Ok(None),
    }
}

/// The enabled campaign whose window contains now; the most recently
/// updated when several overlap (one storefront at a time).
pub async fn active_campaign(pool: &PgPool) -> Result<Option<Campaign>, ApiError> {
    let now = Utc::now().naive_utc();
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {CAMPAIGN_COLUMNS} FROM shop.campaigns WHERE enabled AND (starts_at IS NULL OR starts_at <= $1) AND (ends_at IS NULL OR $1 < ends_at) ORDER BY updated_at DESC LIMIT 1"
    )))
    .bind(now)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(r) => Ok(Some(with_collections(pool, campaign_row(&r, now)).await?)),
        None => Ok(None),
    }
}

/// The Builder's answer: every collection of any of the tags, once each,
/// in address order.
pub async fn collections_by_tags(pool: &PgPool, tags: &[String]) -> Result<Vec<String>, ApiError> {
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(String,)> = sqlx::query_as("SELECT DISTINCT contract_address FROM shop.campaign_collections WHERE tag = ANY($1) ORDER BY contract_address").bind(tags).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(a,)| a).collect())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CampaignUpsert {
    pub name: String,
    /// The tab, rail and page title per locale; without it, `tabName` (or
    /// the name) is the English one.
    #[serde(default)]
    pub label: Option<Localized>,
    #[serde(default)]
    pub tab_name: Option<String>,
    #[serde(default)]
    pub theme: Option<String>,
    pub main_tag: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub starts_at: Option<i64>,
    #[serde(default)]
    pub ends_at: Option<i64>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub banner: Option<Banner>,
    #[serde(default)]
    pub accent: Option<Accent>,
}

/// An upsert as it is stored: every content field validated and
/// normalized.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidUpsert {
    pub label: Localized,
    pub theme: Option<String>,
    pub banner: Option<Banner>,
    pub accent: Option<Accent>,
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
}

pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn ms_to_naive(v: Option<i64>, field: &str) -> Result<Option<NaiveDateTime>, ApiError> {
    match v {
        None => Ok(None),
        Some(ms) => chrono::DateTime::from_timestamp_millis(ms)
            .map(|t| Some(t.naive_utc()))
            .ok_or_else(|| ApiError::bad_request(format!("{field} must be epoch milliseconds"))),
    }
}

pub fn validate_upsert(body: &CampaignUpsert) -> Result<ValidUpsert, ApiError> {
    if body.name.trim().is_empty() || body.name.chars().count() > 120 {
        return Err(ApiError::bad_request(
            "name must be between 1 and 120 characters",
        ));
    }
    if !valid_tag(&body.main_tag) {
        return Err(ApiError::bad_request(
            "mainTag must be a tag (letters, digits, - _ .)",
        ));
    }
    if body.tags.len() > MAX_TAGS || body.tags.iter().any(|t| !valid_tag(t)) {
        return Err(ApiError::bad_request(format!(
            "tags must be at most {MAX_TAGS} tags"
        )));
    }
    if let (Some(s), Some(e)) = (body.starts_at, body.ends_at)
        && s >= e
    {
        return Err(ApiError::bad_request("startsAt must be before endsAt"));
    }
    // Without a label, the tab name (or the name) is its English text, and an error names the field that was sent.
    let tab_name = body
        .tab_name
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let (label, source) = match (&body.label, tab_name) {
        (Some(label), _) => (label.clone(), None),
        (None, Some(tab)) => (Localized::en(tab), Some("tabName")),
        (None, None) => (Localized::en(body.name.trim()), Some("name")),
    };
    // A derived label too long for the tab says how to send a longer one; any other failure of it (a control character)
    // keeps its own message, under the field that was sent.
    if let Some(field) = source
        && label
            .0
            .values()
            .any(|t| t.trim().chars().count() > content::MAX_LABEL_CHARS)
    {
        return Err(ApiError::bad_request(format!(
            "{field} is the tab's English text when no label is sent, so it must be at most {} characters; send a label for a longer {field}",
            content::MAX_LABEL_CHARS
        )));
    }
    let label = content::localized("label", &label, content::MAX_LABEL_CHARS).map_err(|e| {
        ApiError::bad_request(match source {
            None => e,
            Some(field) => e.replacen("label.en", field, 1),
        })
    })?;
    let theme = body
        .theme
        .as_deref()
        .map(content::theme)
        .transpose()
        .map_err(ApiError::bad_request)?;
    let banner = body
        .banner
        .as_ref()
        .map(content::banner)
        .transpose()
        .map_err(ApiError::bad_request)?;
    if let Some(banner) = &banner
        && serde_json::to_vec(banner)
            .map(|b| b.len())
            .unwrap_or(usize::MAX)
            > MAX_BANNER_BYTES
    {
        return Err(ApiError::bad_request(format!(
            "banner must be at most {MAX_BANNER_BYTES} bytes"
        )));
    }
    let accent = body
        .accent
        .as_ref()
        .map(content::accent)
        .transpose()
        .map_err(ApiError::bad_request)?;
    Ok(ValidUpsert {
        label,
        theme,
        banner,
        accent,
    })
}

pub async fn upsert_campaign(
    pool: &PgPool,
    id: &str,
    body: &CampaignUpsert,
    actor: &str,
) -> Result<Campaign, ApiError> {
    let valid = validate_upsert(body)?;
    let starts_at = ms_to_naive(body.starts_at, "startsAt")?;
    let ends_at = ms_to_naive(body.ends_at, "endsAt")?;
    let mut tags = body.tags.clone();
    tags.dedup();
    let mut tx = pool.begin().await?;
    // No image row is ever deleted, so an image held here stays held.
    let refs = valid
        .banner
        .as_ref()
        .map(content::image_refs)
        .unwrap_or_default();
    if let Some(missing) = images::missing(&mut tx, &refs).await?.first() {
        return Err(ApiError::bad_request(format!(
            "banner names the image {missing}, which this node does not hold: upload it to /admin/campaign-images first"
        )));
    }
    sqlx::query(
        "INSERT INTO shop.campaigns (id, name, tab_name, label, theme, main_tag, tags, starts_at, ends_at, enabled, banner, accent, updated_by, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, timezone('UTC', now())) \
         ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, tab_name = EXCLUDED.tab_name, label = EXCLUDED.label, theme = EXCLUDED.theme, \
             main_tag = EXCLUDED.main_tag, tags = EXCLUDED.tags, starts_at = EXCLUDED.starts_at, ends_at = EXCLUDED.ends_at, enabled = EXCLUDED.enabled, \
             banner = EXCLUDED.banner, accent = EXCLUDED.accent, updated_by = EXCLUDED.updated_by, updated_at = timezone('UTC', now())",
    )
    .bind(id)
    .bind(body.name.trim())
    .bind(valid.label.fallback())
    .bind(sqlx::types::Json(&valid.label))
    .bind(valid.theme.as_deref())
    .bind(&body.main_tag)
    .bind(&tags)
    .bind(starts_at)
    .bind(ends_at)
    .bind(body.enabled)
    .bind(
        valid
            .banner
            .as_ref()
            .map_or_else(|| json!({}), |b| serde_json::to_value(b).unwrap_or_else(|_| json!({}))),
    )
    .bind(valid.accent.as_ref().map(sqlx::types::Json))
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    get_campaign(pool, id)
        .await?
        .ok_or_else(|| ApiError::internal("the campaign vanished after its upsert"))
}

pub async fn delete_campaign(pool: &PgPool, id: &str) -> Result<bool, ApiError> {
    Ok(sqlx::query("DELETE FROM shop.campaigns WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?
        .rows_affected()
        > 0)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionsBody {
    pub contracts: Vec<String>,
}

/// Replaces the tag's set with the approved collections named, in `conn`
/// (the catalogue read's transaction, so the approval it checks and the set
/// it writes are one snapshot's); a contract the catalogue does not hold as
/// an approved collection is a 400 naming it (a campaign never points at a
/// collection the catalog cannot show).
pub async fn set_tag_collections(
    conn: &mut sqlx::PgConnection,
    tag: &str,
    contracts: &[String],
    actor: &str,
) -> Result<Vec<CampaignCollection>, ApiError> {
    if contracts.len() > MAX_COLLECTIONS_PER_TAG {
        return Err(ApiError::bad_request(format!(
            "at most {MAX_COLLECTIONS_PER_TAG} collections per tag"
        )));
    }
    let mut wanted: Vec<String> = contracts.iter().map(|c| c.trim().to_lowercase()).collect();
    wanted.sort();
    wanted.dedup();
    if let Some(bad) = wanted.iter().find(|c| !is_valid_eth_address(c)) {
        return Err(ApiError::bad_request(format!(
            "{bad} is not a contract address"
        )));
    }
    let approved: Vec<(String, String)> = sqlx::query_as("SELECT contract_address, network FROM shop.collections WHERE contract_address = ANY($1) AND is_approved ORDER BY contract_address, network")
        .bind(&wanted)
        .fetch_all(&mut *conn)
        .await?;
    if let Some(missing) = wanted
        .iter()
        .find(|c| !approved.iter().any(|(a, _)| a == *c))
    {
        return Err(ApiError::bad_request(format!(
            "{missing} is not an approved collection in this node's mirror"
        )));
    }
    let (addresses, networks): (Vec<String>, Vec<String>) = approved.iter().cloned().unzip();
    sqlx::query("DELETE FROM shop.campaign_collections WHERE tag = $1")
        .bind(tag)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO shop.campaign_collections (tag, network, contract_address, added_by) \
         SELECT $1, n, a, $4 FROM UNNEST($2::text[], $3::text[]) AS s(a, n) ON CONFLICT DO NOTHING",
    )
    .bind(tag)
    .bind(&addresses)
    .bind(&networks)
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    Ok(approved
        .into_iter()
        .map(|(contract_address, network)| CampaignCollection {
            tag: tag.to_string(),
            network,
            contract_address,
        })
        .collect())
}

fn ok<T: Serialize>(data: T) -> Response {
    Json(json!({ "ok": true, "data": data })).into_response()
}

/// `GET /v1/campaigns/active`.
pub async fn get_active(State(state): State<SharedState>) -> Response {
    match active_campaign(&state.pool).await {
        Ok(c) => (
            [(axum::http::header::CACHE_CONTROL, "public, max-age=60")],
            ok(c),
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

/// `GET /v1/campaigns/{id}`.
pub async fn get_one(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    if !valid_id(&id) {
        return ApiError::not_found("campaign not found").into_response();
    }
    match get_campaign(&state.pool, &id).await {
        Ok(Some(c)) => ok(c),
        Ok(None) => ApiError::not_found("campaign not found").into_response(),
        Err(e) => e.into_response(),
    }
}

/// `GET /v1/campaign-collections?tag=a&tag=b`: `{ok, data: [address]}`, an
/// empty list for a tag nobody set (upstream's Builder answered the same).
pub async fn get_collections_by_tag(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let tags: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "tag")
        .map(|(_, v)| v.trim().to_string())
        .filter(|t| valid_tag(t))
        .take(MAX_TAGS)
        .collect();
    if tags.is_empty() {
        return ApiError::bad_request("at least one tag query parameter is required")
            .into_response();
    }
    match collections_by_tags(&state.pool, &tags).await {
        Ok(addresses) => (
            [(axum::http::header::CACHE_CONTROL, "public, max-age=60")],
            ok(addresses),
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

async fn admin(state: &MarketplaceState, headers: &HeaderMap) -> Result<String, Response> {
    require_admin(state, headers)
}

/// `PUT /admin/campaigns/{id}` (operator bearer, behind the write switch).
pub async fn put_campaign(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (actor, body) = match admin_body(&state, request, MAX_CAMPAIGN_BODY_BYTES).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    if !valid_id(&id) {
        return ApiError::bad_request(
            "the campaign id is a lowercase slug of at most 64 characters",
        )
        .into_response();
    }
    if body.is_empty() {
        return ApiError::bad_request("a campaign body is required").into_response();
    }
    let body: CampaignUpsert = match serde_json::from_slice(&body) {
        Ok(b) => b,
        Err(e) => return ApiError::bad_request(format!("invalid campaign: {e}")).into_response(),
    };
    match upsert_campaign(&state.pool, &id, &body, &actor).await {
        Ok(c) => ok(c),
        Err(e) => e.into_response(),
    }
}

/// A campaign body: its documents at their caps (the banner's 32 KiB first) and the rest, with room to spare.
pub const MAX_CAMPAIGN_BODY_BYTES: usize = 64 * 1024;
/// An items body: at most [`MAX_ITEMS`] ids of about 50 characters.
pub const MAX_ITEMS_BODY_BYTES: usize = 16 * 1024;

/// The admin bearer first, then the body, read up to `limit`: a caller without the bearer has nothing of its body
/// buffered or parsed, and one with it cannot make the node hold more than the route takes.
async fn admin_body(
    state: &MarketplaceState,
    request: Request,
    limit: usize,
) -> Result<(String, axum::body::Bytes), Response> {
    let (parts, body) = request.into_parts();
    let actor = admin(state, &parts.headers).await?;
    let bytes = axum::body::to_bytes(body, limit).await.map_err(|error| {
        // Only a body past the cap is too large; one the client stopped sending is not.
        if error.into_inner().is::<http_body_util::LengthLimitError>() {
            ApiError::http(413, format!("the body is at most {limit} bytes")).into_response()
        } else {
            ApiError::bad_request("the body could not be read").into_response()
        }
    })?;
    Ok((actor, bytes))
}

/// `DELETE /admin/campaigns/{id}`.
pub async fn delete_campaign_route(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = admin(&state, &headers).await {
        return r;
    }
    match delete_campaign(&state.pool, &id).await {
        Ok(true) => ok(Value::Null),
        Ok(false) => ApiError::not_found("campaign not found").into_response(),
        Err(e) => e.into_response(),
    }
}

/// `PUT /admin/campaigns/{id}/collections`: the campaign's main tag gets
/// exactly the approved collections in `contracts`.
pub async fn put_collections(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<CollectionsBody>>,
) -> Response {
    let actor = match admin(&state, &headers).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    // The campaign and the body first, on the pool: the catalogue read below
    // holds its connection until it commits.
    let campaign = match get_campaign(&state.pool, &id).await {
        Ok(Some(c)) => c,
        Ok(None) => return ApiError::not_found("campaign not found").into_response(),
        Err(e) => return e.into_response(),
    };
    let Some(Json(body)) = body else {
        return ApiError::bad_request("contracts is required").into_response();
    };
    match replace_tag_collections(&state, &campaign.main_tag, &body.contracts, &actor).await {
        Ok(rows) => (StatusCode::OK, ok(rows)).into_response(),
        Err(Replace::Refused(envelope)) => envelope,
        Err(Replace::Failed(e)) => e.into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemsBody {
    /// `<contract>-<itemId>`, as the catalogue's ids read.
    pub items: Vec<String>,
}

/// `<contract>-<itemId>` as a lowercased contract and a decimal item id.
pub fn parse_item_ref(raw: &str) -> Option<(String, String)> {
    let (contract, item) = raw.trim().rsplit_once('-')?;
    let contract = contract.to_ascii_lowercase();
    if !is_valid_eth_address(&contract)
        || item.is_empty()
        || item.len() > 78
        || !item.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let item = item.trim_start_matches('0');
    Some((
        contract,
        if item.is_empty() { "0" } else { item }.to_string(),
    ))
}

/// Replaces the campaign's single items with those named, in `conn` (the
/// catalogue read's transaction): each must be an item of an approved
/// collection in this node's mirror, on whichever network holds it, or the
/// write is a 400 naming it. The campaign row is locked first, so two
/// replacements of one campaign's set run one after the other.
pub async fn set_campaign_items(
    conn: &mut sqlx::PgConnection,
    campaign_id: &str,
    items: &[String],
    actor: &str,
) -> Result<Vec<CampaignItem>, ApiError> {
    if items.len() > MAX_ITEMS {
        return Err(ApiError::bad_request(format!(
            "at most {MAX_ITEMS} items per campaign"
        )));
    }
    let mut wanted = Vec::with_capacity(items.len());
    for raw in items {
        let Some(parsed) = parse_item_ref(raw) else {
            return Err(ApiError::bad_request(format!(
                "{raw} is not an item (<contract>-<itemId>)"
            )));
        };
        wanted.push(parsed);
    }
    wanted.sort();
    wanted.dedup();
    let locked: Option<String> =
        sqlx::query_scalar("SELECT id FROM shop.campaigns WHERE id = $1 FOR UPDATE")
            .bind(campaign_id)
            .fetch_optional(&mut *conn)
            .await?;
    if locked.is_none() {
        return Err(ApiError::not_found("campaign not found"));
    }
    let (contracts, ids): (Vec<String>, Vec<String>) = wanted.iter().cloned().unzip();
    let found: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT i.network, i.contract_address, i.item_id::text \
         FROM UNNEST($1::text[], $2::numeric[]) AS w(contract_address, item_id) \
         JOIN shop.items i ON i.contract_address = w.contract_address AND i.item_id = w.item_id \
         JOIN shop.collections c ON c.network = i.network AND c.contract_address = i.contract_address AND c.is_approved \
         ORDER BY i.network, i.contract_address, i.item_id",
    )
    .bind(&contracts)
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?;
    if let Some((contract, id)) = wanted
        .iter()
        .find(|(c, i)| !found.iter().any(|(_, fc, fi)| fc == c && fi == i))
    {
        return Err(ApiError::bad_request(format!(
            "{contract}-{id} is not an item of an approved collection in this node's mirror"
        )));
    }
    sqlx::query("DELETE FROM shop.campaign_items WHERE campaign_id = $1")
        .bind(campaign_id)
        .execute(&mut *conn)
        .await?;
    let (networks, (addresses, item_ids)): (Vec<String>, (Vec<String>, Vec<String>)) = found
        .iter()
        .map(|(n, a, i)| (n.clone(), (a.clone(), i.clone())))
        .unzip();
    sqlx::query(
        "INSERT INTO shop.campaign_items (campaign_id, network, contract_address, item_id, added_by) \
         SELECT $1, n, a, i, $5 FROM UNNEST($2::text[], $3::text[], $4::numeric[]) AS s(n, a, i)",
    )
    .bind(campaign_id)
    .bind(&networks)
    .bind(&addresses)
    .bind(&item_ids)
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    Ok(found
        .into_iter()
        .map(|(network, contract_address, item_id)| CampaignItem {
            network,
            contract_address,
            item_id,
        })
        .collect())
}

/// [`set_campaign_items`] in a catalogue read that commits, retried on a
/// serialization failure as [`replace_tag_collections`] is.
pub async fn replace_campaign_items(
    state: &MarketplaceState,
    campaign_id: &str,
    items: &[String],
    actor: &str,
) -> Result<Vec<CampaignItem>, Replace> {
    for attempt in 1..=TAG_WRITE_ATTEMPTS {
        let written = {
            let mut read = catalogue::begin(
                state,
                Purpose::Describe,
                &[Mirror::Collections, Mirror::Items],
                None,
                Access::ReadWrite,
            )
            .await
            .map_err(Replace::Refused)?;
            match set_campaign_items(&mut read.tx, campaign_id, items, actor).await {
                Ok(rows) => read
                    .tx
                    .commit()
                    .await
                    .map(|()| rows)
                    .map_err(ApiError::from),
                Err(e) => Err(e),
            }
        };
        match written {
            Err(ApiError::Database(e))
                if attempt < TAG_WRITE_ATTEMPTS && serialization_failure(&e) =>
            {
                tokio::time::sleep(retry_pause(attempt)).await;
            }
            written => return written.map_err(Replace::Failed),
        }
    }
    unreachable!("the last attempt returns")
}

/// `PUT /admin/campaigns/{id}/items`: the campaign's single items are
/// exactly those in `items`.
pub async fn put_items(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (actor, body) = match admin_body(&state, request, MAX_ITEMS_BODY_BYTES).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    if !valid_id(&id) {
        return ApiError::not_found("campaign not found").into_response();
    }
    let body: ItemsBody = match serde_json::from_slice(&body) {
        Ok(b) => b,
        Err(_) => return ApiError::bad_request("items is required").into_response(),
    };
    match replace_campaign_items(&state, &id, &body.items, &actor).await {
        Ok(rows) => ok(rows),
        Err(Replace::Refused(envelope)) => envelope,
        Err(Replace::Failed(e)) => e.into_response(),
    }
}

/// Why a tag's set was not replaced: the catalogue gate's envelope, or the
/// write's error.
pub enum Replace {
    Refused(Response),
    Failed(ApiError),
}

/// [`set_tag_collections`] in a read-write catalogue read that commits. Two
/// replacements of one tag at once conflict under `SERIALIZABLE` (40001, on a
/// write or at commit), whether or not the tag held rows: the one that loses
/// waits [`retry_pause`] and starts again on a new snapshot, up to
/// [`TAG_WRITE_ATTEMPTS`] attempts (60 ms of pauses at most in all), so the
/// stored set is always one request's whole set.
pub async fn replace_tag_collections(
    state: &MarketplaceState,
    tag: &str,
    contracts: &[String],
    actor: &str,
) -> Result<Vec<CampaignCollection>, Replace> {
    for attempt in 1..=TAG_WRITE_ATTEMPTS {
        // The attempt's read ends with this block: a failed transaction rolls
        // back and its connection returns to the pool before any pause.
        let written = {
            let mut read = catalogue::begin(
                state,
                Purpose::Describe,
                &[Mirror::Collections],
                None,
                Access::ReadWrite,
            )
            .await
            .map_err(Replace::Refused)?;
            match set_tag_collections(&mut read.tx, tag, contracts, actor).await {
                Ok(rows) => read
                    .tx
                    .commit()
                    .await
                    .map(|()| rows)
                    .map_err(ApiError::from),
                Err(e) => Err(e),
            }
        };
        match written {
            Err(ApiError::Database(e))
                if attempt < TAG_WRITE_ATTEMPTS && serialization_failure(&e) =>
            {
                let pause = retry_pause(attempt);
                tracing::info!(
                    tag,
                    attempt,
                    ?pause,
                    "campaign tag write conflicted; retrying"
                );
                tokio::time::sleep(pause).await;
            }
            written => return written.map_err(Replace::Failed),
        }
    }
    unreachable!("the last attempt returns")
}

/// Attempts of a tag write that keeps conflicting.
const TAG_WRITE_ATTEMPTS: u32 = 3;

/// The pause after a conflicting tag write's `attempt`, before the next:
/// half of 20 ms doubled per attempt, plus a random share of the other half
/// ("equal jitter"). Two writers that conflicted rarely start again in step
/// (their windows overlap, so they still can), and the one that lost waits
/// long enough for the other to commit: 10–20 ms after the first attempt and
/// 20–40 ms after the second.
fn retry_pause(attempt: u32) -> std::time::Duration {
    let full = std::time::Duration::from_millis(20) * 2u32.pow(attempt.saturating_sub(1).min(8));
    let half = full / 2;
    half + half.mul_f64(rand::random_range(0.0..1.0))
}

fn serialization_failure(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|code| code == "40001")
}

/// The public routes, for `market::market_router` (both mounts).
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/v1/campaigns/active", get(get_active))
        .route("/v1/campaigns/{id}", get(get_one))
        .route("/v1/campaign-collections", get(get_collections_by_tag))
        .route(
            "/v1/admin/campaigns/{id}",
            put(put_campaign).delete(erase(delete_campaign_route)),
        )
        .route("/v1/admin/campaigns/{id}/collections", put(put_collections))
        .route("/v1/admin/campaigns/{id}/items", put(put_items))
}

/// The operator routes under the canonical `/shop-api/admin` (`market::shop_admin_router`).
pub fn admin_router() -> Router<SharedState> {
    Router::new()
        .route(
            "/admin/campaigns/{id}",
            put(put_campaign).delete(erase(delete_campaign_route)),
        )
        .route("/admin/campaigns/{id}/collections", put(put_collections))
        .route("/admin/campaigns/{id}/items", put(put_items))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A replacement's outcome, for an assertion's message: the rows written,
    /// the catalogue gate's refusal, or the write's error.
    fn outcome(r: &Result<Vec<CampaignCollection>, Replace>) -> String {
        match r {
            Ok(rows) => format!("ok ({} rows)", rows.len()),
            Err(Replace::Refused(response)) => format!("refused {}", response.status()),
            Err(Replace::Failed(ApiError::Database(e))) => format!("failed: {e}"),
            Err(Replace::Failed(e)) => format!("failed: {e}"),
        }
    }

    /// Two replacements of an empty tag with disjoint sets: neither deletes a
    /// row, so only `SERIALIZABLE` makes them conflict. The stored set is one
    /// request's whole set, never their union.
    #[tokio::test]
    async fn disjoint_replacements_of_an_empty_tag_keep_one_whole_set() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let (a, b) = (
            "0x00000000000000000000000000000000000000a1".to_string(),
            "0x00000000000000000000000000000000000000b2".to_string(),
        );
        super::super::market::mirrors::collections::upsert(
            &pool,
            super::super::market::graph::Network::Matic,
            137,
            false,
            &[
                super::super::market::mirrors::collections::fixture(&a, "A", &a, true),
                super::super::market::mirrors::collections::fixture(&b, "B", &b, true),
            ],
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
             SELECT m, 'matic', 'test', timezone('UTC', now()) FROM unnest(ARRAY['collections', 'items']) m",
        )
        .execute(&pool)
        .await
        .unwrap();
        let state = std::sync::Arc::new(MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            super::super::market::Settings::for_tests(),
        ));
        let stored = |tag: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT contract_address FROM shop.campaign_collections WHERE tag = $1 ORDER BY 1",
                )
                .bind(tag)
                .fetch_all(&pool)
                .await
                .unwrap()
            }
        };

        // By hand: the first writes A and holds it uncommitted while the
        // second replaces the set with B whole; the first cannot commit.
        let mut first = catalogue::begin(
            &state,
            Purpose::Describe,
            &[Mirror::Collections],
            None,
            Access::ReadWrite,
        )
        .await
        .ok()
        .unwrap();
        set_tag_collections(&mut first.tx, "fresh", std::slice::from_ref(&a), "first")
            .await
            .unwrap();
        assert!(
            replace_tag_collections(&state, "fresh", std::slice::from_ref(&b), "second")
                .await
                .is_ok()
        );
        let err = first.tx.commit().await.unwrap_err();
        assert!(serialization_failure(&err), "{err}");
        assert_eq!(stored("fresh").await, std::slice::from_ref(&b));

        // Through the retrying writer, at once: each round keeps one set.
        for tag in ["r0", "r1", "r2", "r3", "r4", "r5"] {
            let (x, y) = tokio::join!(
                replace_tag_collections(&state, tag, std::slice::from_ref(&a), "x"),
                replace_tag_collections(&state, tag, std::slice::from_ref(&b), "y"),
            );
            assert!(
                x.is_ok() && y.is_ok(),
                "{tag}: both requests land: x {}, y {}",
                outcome(&x),
                outcome(&y)
            );
            let set = stored(tag).await;
            assert!(set == [a.clone()] || set == [b.clone()], "{tag}: {set:?}");
        }
        drop(state);
        pool.close().await;
    }

    /// A tag write that conflicts with another committed meanwhile (40001
    /// under `SERIALIZABLE`) starts again on a new snapshot and lands; with a
    /// single attempt the second write fails, so landing needs the retry.
    #[tokio::test]
    async fn a_conflicting_tag_write_retries_on_a_new_snapshot() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let contract = "0x00000000000000000000000000000000000000c1";
        super::super::market::mirrors::collections::upsert(
            &pool,
            super::super::market::graph::Network::Matic,
            137,
            false,
            &[super::super::market::mirrors::collections::fixture(
                contract, "C", contract, true,
            )],
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
             SELECT m, 'matic', 'test', timezone('UTC', now()) FROM unnest(ARRAY['collections', 'items']) m",
        )
        .execute(&pool)
        .await
        .unwrap();
        let state = std::sync::Arc::new(MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            super::super::market::Settings::for_tests(),
        ));
        let wanted = vec![contract.to_string()];
        replace_tag_collections(&state, "summer", &wanted, "first")
            .await
            .ok()
            .unwrap();
        // A first write holds the tag's rows; the second blocks on them with
        // its snapshot taken, then conflicts when the first commits.
        let mut first = catalogue::begin(
            &state,
            Purpose::Describe,
            &[Mirror::Collections],
            None,
            Access::ReadWrite,
        )
        .await
        .ok()
        .unwrap();
        set_tag_collections(&mut first.tx, "summer", &wanted, "first")
            .await
            .unwrap();
        let second = {
            let (state, wanted) = (state.clone(), wanted.clone());
            tokio::spawn(async move {
                replace_tag_collections(&state, "summer", &wanted, "second")
                    .await
                    .is_ok()
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!second.is_finished(), "the second write waits on the rows");
        first.tx.commit().await.unwrap();
        assert!(second.await.unwrap(), "the second write retried and landed");
        let by: Vec<String> = sqlx::query_scalar(
            "SELECT added_by FROM shop.campaign_collections WHERE tag = 'summer'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(by, ["second"]);
        drop(state);
        pool.close().await;
    }

    /// Each pause is within its attempt's bounds, and a write that conflicts
    /// on every attempt pauses 60 ms at most in all: the longest pause drawn
    /// after each of [`TAG_WRITE_ATTEMPTS`]' retries, summed, so more
    /// attempts or a longer base fail it.
    #[test]
    fn a_conflicting_tag_writes_pauses_are_bounded() {
        use std::time::Duration;
        let mut longest = Duration::ZERO;
        for attempt in 1..TAG_WRITE_ATTEMPTS {
            let full = Duration::from_millis(20 << (attempt - 1));
            let mut most = Duration::ZERO;
            for _ in 0..200 {
                let pause = retry_pause(attempt);
                assert!(
                    pause >= full / 2 && pause <= full,
                    "attempt {attempt}: {pause:?}"
                );
                most = most.max(pause);
            }
            longest += most;
        }
        assert!(longest <= Duration::from_millis(60), "{longest:?}");
    }

    #[test]
    fn ids_tags_and_windows_are_validated() {
        assert!(
            valid_id("summer-2026")
                && valid_id("x")
                && !valid_id("")
                && !valid_id("-a")
                && !valid_id("Summer")
                && !valid_id(&"a".repeat(65))
        );
        assert!(
            valid_tag("summer_2026")
                && valid_tag("dcl.event")
                && !valid_tag("")
                && !valid_tag("a b")
        );
        let body: CampaignUpsert = serde_json::from_value(
            json!({ "name": "Summer", "mainTag": "summer", "startsAt": 10, "endsAt": 5 }),
        )
        .unwrap();
        assert!(
            validate_upsert(&body).is_err(),
            "a window that ends before it starts"
        );
        assert!(
            serde_json::from_value::<CampaignUpsert>(
                json!({ "name": "Summer", "mainTag": "summer", "tags": ["a"], "banner": [] })
            )
            .is_err(),
            "a banner is the typed object"
        );
        let body: CampaignUpsert = serde_json::from_value(
            json!({ "name": " Summer ", "mainTag": "summer", "enabled": true, "tabName": " Fiestas " }),
        )
        .unwrap();
        let valid = validate_upsert(&body).unwrap();
        assert_eq!(
            valid.label,
            Localized::en("Fiestas"),
            "tabName stands in for the label"
        );
        assert!(!body.tags.iter().any(|t| t.is_empty()));
    }

    /// Each content rejection reaches the caller as a 400 from the upsert's
    /// validation, before any write.
    #[test]
    fn the_upserts_content_is_validated() {
        let h = "a".repeat(64);
        let base = || {
            json!({
                "name": "JollyDays", "mainTag": "jollydays", "theme": "holidays",
                "label": { "en": "JollyDays", "es": "JollyDays" },
                "banner": { "images": { "en": { "desktop": h } }, "alt": { "en": "JollyDays" },
                            "cta": { "label": { "en": "Explore collection" }, "target": "event" } },
                "accent": { "from": "#ff3355", "to": "#33ff99" }
            })
        };
        let check = |v: serde_json::Value| {
            validate_upsert(&serde_json::from_value::<CampaignUpsert>(v).unwrap())
        };
        assert!(check(base()).is_ok());
        let reject = |mutate: &dyn Fn(&mut serde_json::Value), needle: &str| {
            let mut v = base();
            mutate(&mut v);
            let err = check(v).unwrap_err().message();
            assert!(err.contains(needle), "{err:?} should mention {needle:?}");
        };
        reject(&|v| v["accent"]["from"] = json!("#ff335"), "accent.from");
        reject(
            &|v| v["label"]["pt"] = json!("Festas"),
            "unknown locale \"pt\"",
        );
        reject(
            &|v| v["label"] = json!({ "es": "Fiestas" }),
            "label must have an \"en\"",
        );
        reject(
            &|v| v["label"]["en"] = json!("x".repeat(content::MAX_LABEL_CHARS + 1)),
            "label.en",
        );
        reject(
            &|v| v["banner"]["cta"]["target"] = json!("http://example.org"),
            "https URL",
        );
        reject(&|v| v["theme"] = json!("xmas"), "theme");
    }

    /// Without a label, a name or tab name too long for the tab is refused by the field that was sent.
    #[test]
    fn a_derived_label_names_its_source() {
        let long = "x".repeat(content::MAX_LABEL_CHARS + 1);
        let err = |v: serde_json::Value| {
            validate_upsert(&serde_json::from_value::<CampaignUpsert>(v).unwrap())
                .unwrap_err()
                .message()
        };
        assert!(
            err(json!({ "name": long, "mainTag": "t" }))
                .starts_with("name is the tab's English text")
        );
        assert!(
            err(json!({ "name": "Short", "tabName": long, "mainTag": "t" }))
                .starts_with("tabName is the tab's English text")
        );
        assert!(
            validate_upsert(
                &serde_json::from_value::<CampaignUpsert>(
                    json!({ "name": long, "mainTag": "t", "label": { "en": "Short" } })
                )
                .unwrap()
            )
            .is_ok(),
            "a label lets the name be longer"
        );
        // A short one with a control character is refused for that, by the field that was sent.
        assert_eq!(
            err(json!({ "name": "Bad\u{7}name", "mainTag": "t" })),
            "name must not hold control characters"
        );
        assert_eq!(
            err(json!({ "name": "Short", "tabName": "Bad\u{7}tab", "mainTag": "t" })),
            "tabName must not hold control characters"
        );
    }

    #[test]
    fn the_window_decides_active() {
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        let before = chrono::DateTime::from_timestamp(1_600_000_000, 0)
            .unwrap()
            .naive_utc();
        let after = chrono::DateTime::from_timestamp(1_800_000_000, 0)
            .unwrap()
            .naive_utc();
        assert!(active_now(true, None, None, now));
        assert!(active_now(true, Some(before), Some(after), now));
        assert!(!active_now(false, Some(before), Some(after), now));
        assert!(!active_now(true, Some(after), None, now));
        assert!(!active_now(true, None, Some(before), now));
        assert!(
            !active_now(true, None, Some(now), now),
            "the end is exclusive"
        );
    }

    #[test]
    fn the_wire_is_camel_case_with_the_builder_envelope_for_addresses() {
        let c = Campaign {
            id: "summer".into(),
            name: "Summer".into(),
            label: Localized::en("Summer"),
            tab_name: Some("Summer".into()),
            theme: None,
            main_tag: "summer".into(),
            tags: vec!["summer".into()],
            starts_at: None,
            ends_at: Some(5),
            enabled: true,
            active: true,
            banner: None,
            accent: None,
            collections: vec![CampaignCollection {
                tag: "summer".into(),
                network: "matic".into(),
                contract_address: "0xabc".into(),
            }],
            items: vec![CampaignItem {
                network: "matic".into(),
                contract_address: "0xabc".into(),
                item_id: "3".into(),
            }],
            updated_at: 1,
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["mainTag"], "summer");
        assert_eq!(v["label"]["en"], "Summer");
        assert_eq!(v["collections"][0]["contractAddress"], "0xabc");
        assert_eq!(v["items"][0]["itemId"], "3");
        assert!(v["banner"].is_null() && v["theme"].is_null());
    }

    #[test]
    fn an_item_ref_is_a_contract_and_a_decimal_id() {
        let c = "0x00000000000000000000000000000000000000A1";
        assert_eq!(
            parse_item_ref(&format!("{c}-007")),
            Some((c.to_lowercase(), "7".into()))
        );
        assert_eq!(parse_item_ref(&format!("{c}-0")).unwrap().1, "0");
        assert!(parse_item_ref(&format!("{c}-")).is_none());
        assert!(parse_item_ref(&format!("{c}-1a")).is_none());
        assert!(parse_item_ref("0xabc-1").is_none());
    }

    /// A row stored before labels reads its tab name (or its name) as the
    /// English label; a stored opaque banner reads as none.
    #[test]
    fn a_row_before_labels_reads_a_label_and_no_banner() {
        assert_eq!(
            label_of(&json!({}), Some("Fiestas"), "Holidays"),
            Localized::en("Fiestas")
        );
        assert_eq!(
            label_of(&json!({}), None, "Holidays"),
            Localized::en("Holidays")
        );
        assert_eq!(
            label_of(
                &json!({ "en": "JollyDays", "es": "Fiestas" }),
                Some("x"),
                "y"
            )
            .0["es"],
            "Fiestas"
        );
        assert!(serde_json::from_value::<Banner>(json!({})).is_err());
        assert!(serde_json::from_value::<Banner>(json!({ "desktopTitle": "Hi" })).is_err());
    }
}
