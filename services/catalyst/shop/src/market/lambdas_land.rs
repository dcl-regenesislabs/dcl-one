//! `/lambdas/users/{address}/lands`, `/lambdas/users/{address}/genesis-parcels`
//! and `/lambdas/names/{name}/owner`. The old handlers read the squid's `nft`,
//! `parcel`, `estate`, `data` and `order` tables; here the LAND index
//! (`land_authz.token_right`, `estate_land`, the transfer log) holds the
//! ownership and the transfer order, the `nft` index the LAND names and
//! descriptions (`shop.land_data`), the legacy orders
//! (`shop.nft_order`) and the DCL names (`shop.nft` rows of
//! the DCLRegistrar). Before the indexes are published `/lands` and the
//! name owner read the marketplace subgraph (`graph::owned_lands`,
//! `graph::name_owner`), as the old lambdas did before the squid; a route
//! with neither answers the unavailable envelope naming the index.

use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use crate::chain_index::names::{NamesError, Purpose};
use crate::land_authz::{LandNetwork, land_network};
use crate::shared::http_util::{fetcher_error, lambdas_internal_error};
use crate::shared::query_params::{
    JsPagination, MAX_PAGE_SIZE, NonPositivePolicy, OversizePolicy, Pagination,
    parse_pagination_with, parse_query_string,
};

use super::chain_walk::{ChainNet, INDEXER_NFT, cursor, fresh_fold_on};
use super::graph::{self, OwnedLand};
use super::nft_reads::land_snapshot;
use super::{SharedState, Source, bad_request, unavailable};

/// `/genesis-parcels`' pagination: a page over `max` clamps to it, a
/// non-positive page or size to 1. `/lands` pages as lamb2 does
/// ([`JsPagination`], no maximum: `paginationObject(url, Number.MAX_VALUE)`).
fn parse_pagination(req: &Request, max: i64) -> (i64, i64) {
    let params = parse_query_string(req.uri().query().unwrap_or(""));
    let p = parse_pagination_with(
        &params,
        max,
        OversizePolicy::Clamp,
        NonPositivePolicy::ClampToOne,
    )
    .unwrap_or(Pagination {
        page_size: 1,
        page_num: 1,
        offset: 0,
        limit: 1,
    });
    (p.page_size, p.page_num)
}

fn page_offset(page_num: i64, page_size: i64) -> i64 {
    page_num.saturating_sub(1).saturating_mul(page_size)
}

fn land_index_unavailable() -> Response {
    unavailable(
        Source::LandAuthzIndex,
        "LAND ownership reads the land-authz index, which is not published yet",
    )
}

/// [`nft_index_ready`] on the caller's connection: the land snapshot a
/// LAND read already holds, so the check takes no second connection from the
/// pool and sees the state the read does. A database error is an error, not
/// an index that is not ready.
async fn nft_index_ready_on(conn: &mut PgConnection, chain_id: i64) -> Result<bool, sqlx::Error> {
    Ok(cursor(conn, INDEXER_NFT, ChainNet::Ethereum)
        .await?
        .and_then(|c| fresh_fold_on(&c, chain_id, Utc::now()))
        .is_some())
}

/// The owner's parcels and estates, newest transfer first (the old
/// `transferred_at DESC`): each with its LAND data (name, description) and
/// its open legacy order's price, the image the squid stored (the map
/// service's parcel or estate PNG, under `LAND_IMAGE_BASE_URL`). The price
/// is the marketplace subgraph's `activeOrder.price`: the latest legacy
/// order while it is neither sold nor cancelled, also once it expired or
/// its seller sold the LAND elsewhere (the subgraph's `transferred` status;
/// captured 2026-11-04).
const USER_LANDS_SQL: &str = "\
SELECT ld.name, tr.token_address AS contract_address, tr.token_id::text AS token_id, \
       CASE WHEN tr.token_address = $4 THEN 'parcel' ELSE 'estate' END AS category, \
       tr.x, tr.y, ld.description, (ld.token_id IS NOT NULL) AS has_data, o.price::text AS price, \
       count(*) OVER () AS total \
FROM land_authz.token_right tr \
LEFT JOIN shop.land_data ld ON ld.token_address = tr.token_address AND ld.token_id = tr.token_id \
LEFT JOIN shop.nft_order o ON o.network = 'ethereum' AND o.contract_address = tr.token_address AND o.token_id = tr.token_id \
      AND o.status = 'open' \
LEFT JOIN LATERAL (SELECT e.block_number, e.log_index FROM land_authz.authz_event e \
                   WHERE e.token_address = tr.token_address AND e.token_id = tr.token_id AND e.kind = 'transfer' \
                   ORDER BY e.block_number DESC, e.log_index DESC LIMIT 1) moved ON true \
WHERE tr.token_address IN ($4, $5) AND tr.owner = $1 \
ORDER BY moved.block_number DESC NULLS LAST, moved.log_index DESC NULLS LAST, tr.token_address, tr.token_id \
LIMIT $2 OFFSET $3";

const USER_LANDS_COUNT_SQL: &str = "SELECT count(*) FROM land_authz.token_right tr WHERE tr.token_address IN ($2, $3) AND tr.owner = $1";

async fn user_lands_count(
    conn: &mut PgConnection,
    net: LandNetwork,
    owner: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(USER_LANDS_COUNT_SQL)
        .bind(owner)
        .bind(net.land_registry)
        .bind(net.estate_registry)
        .fetch_one(conn)
        .await
}

fn land_image(
    base: &str,
    category: &str,
    token_id: &str,
    x: Option<i32>,
    y: Option<i32>,
) -> Option<String> {
    let base = base.trim_end_matches('/');
    match (category, x, y) {
        ("parcel", Some(x), Some(y)) => Some(format!("{base}/v1/parcels/{x}/{y}/map.png")),
        ("estate", _, _) => Some(format!("{base}/v1/estates/{token_id}/map.png")),
        _ => None,
    }
}

fn land_element(base: &str, land: &OwnedLand) -> Value {
    let mut obj = json!({
        "contractAddress": land.contract_address,
        "tokenId": land.token_id,
        "category": land.category,
    });
    if let Some(n) = &land.name {
        obj["name"] = json!(n);
    }
    if land.category == "parcel" {
        if let Some(x) = land.x {
            obj["x"] = json!(x.to_string());
        }
        if let Some(y) = land.y {
            obj["y"] = json!(y.to_string());
        }
    }
    if let Some(d) = &land.description {
        obj["description"] = json!(d);
    }
    if let Some(p) = &land.price {
        obj["price"] = json!(p);
    }
    // The reader can supply the same map PNG as the index, with the
    // upstream host attached. Keep custom and signed images verbatim.
    let map = |base: &str| land_image(base, &land.category, &land.token_id, land.x, land.y);
    let image = match &land.image {
        Some(url) if map("https://api.decentraland.org").as_ref() != Some(url) => Some(url.clone()),
        _ => map(base),
    };
    if let Some(img) = image {
        obj["image"] = json!(img);
    }
    obj
}

fn lands_page(base: &str, lands: &[OwnedLand], page: JsPagination) -> Response {
    let elements: Vec<Value> = lands[page.range(lands.len())]
        .iter()
        .map(|l| land_element(base, l))
        .collect();
    Json(json!({ "elements": elements, "totalAmount": crate::market::casts::len_i64(lands.len()), "pageNum": page.page_num, "pageSize": page.page_size })).into_response()
}

/// The owner's lands from the marketplace subgraph, paged here (the reader
/// holds the whole holding for 30 s, so `totalAmount` is the same count the
/// index path reports). A failed reader answers the owner's last good list,
/// as lamb2 does (`graph::owned_lands_or_stale`), else lamb2's 502.
async fn user_lands_from_reader(
    state: &SharedState,
    requested: &str,
    owner: &str,
    page: JsPagination,
) -> Response {
    match graph::owned_lands_or_stale(&state.index, owner).await {
        Ok(lands) => lands_page(&state.settings.land_image_base_url, &lands, page),
        Err(e) => {
            tracing::warn!(owner = %owner, error = %e, "marketplace LAND reader failed");
            fetcher_error(requested)
        }
    }
}

/// `GET /lambdas/users/{address}/lands`: the indexes once both are
/// published, the marketplace subgraph reader before that.
pub async fn user_lands(
    State(state): State<SharedState>,
    Path(addr): Path<String>,
    req: Request,
) -> Response {
    let params = parse_query_string(req.uri().query().unwrap_or(""));
    let page = match JsPagination::parse(&params, i64::MAX) {
        Ok(p) => p,
        Err(msg) => return bad_request(&msg),
    };
    let owner = addr.to_lowercase();
    // The nft index check, the count and the page all read the land
    // snapshot: one connection, one state.
    let net = land_network(&state.settings.eth_network);
    let mut land = match net {
        Some(net) => land_snapshot(&state.pool, net).await,
        None => None,
    };
    let land_ready = land.is_some();
    let nft_ready = match land.as_mut() {
        Some(snapshot) => match nft_index_ready_on(
            &mut snapshot.tx,
            state.settings.market.indexes.chain_id_ethereum,
        )
        .await
        {
            Ok(ready) => ready,
            Err(e) => {
                crate::db::read_scope::observe(&e);
                tracing::error!(error = %e, "user lands: cannot read the nft index cursor");
                return lambdas_internal_error();
            }
        },
        None => false,
    };
    // A snapshot that will not be read is released before any fallback.
    let (Some(mut land), Some(net)) = (land.filter(|_| nft_ready), net) else {
        if state.settings.marketplace_subgraph_url.is_some() {
            return user_lands_from_reader(&state, &addr, &owner, page).await;
        }
        if !land_ready {
            return land_index_unavailable();
        }
        return unavailable(
            Source::NftIndex,
            "LAND names, descriptions and orders read the ethereum nft index, which is not published yet",
        );
    };
    // A negative bound counts from the end of the list: its length first.
    let (offset, limit, counted) = match page.sql_window() {
        Some((offset, limit)) => (offset, limit, None),
        None => match user_lands_count(&mut land.tx, net, &owner).await {
            Ok(total) => {
                let r = page.range(crate::market::casts::page(total));
                (
                    crate::market::casts::len_i64(r.start),
                    crate::market::casts::len_i64(r.len()),
                    Some(total),
                )
            }
            Err(e) => {
                crate::db::read_scope::observe(&e);
                tracing::error!(error = %e, "user lands count failed");
                return lambdas_internal_error();
            }
        },
    };
    let rows = match sqlx::query(USER_LANDS_SQL)
        .bind(&owner)
        .bind(limit)
        .bind(offset)
        .bind(net.land_registry)
        .bind(net.estate_registry)
        .fetch_all(&mut *land.tx)
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            crate::db::read_scope::observe(&e);
            tracing::error!(error = %e, "user lands query failed");
            return lambdas_internal_error();
        }
    };
    let total: i64 = match (counted, rows.first()) {
        (Some(total), _) => total,
        (None, Some(r)) => r.get("total"),
        (None, None) => match user_lands_count(&mut land.tx, net, &owner).await {
            Ok(total) => total,
            Err(e) => {
                crate::db::read_scope::observe(&e);
                tracing::error!(error = %e, "user lands count failed");
                return lambdas_internal_error();
            }
        },
    };
    let base = &state.settings.land_image_base_url;
    let elements: Vec<Value> = rows
        .iter()
        .map(|r| {
            let land = OwnedLand {
                contract_address: r.get("contract_address"),
                token_id: r.get("token_id"),
                category: r.get("category"),
                name: r.get("name"),
                x: r.get("x"),
                y: r.get("y"),
                // For parcels, parse_land_data stores empty and missing
                // descriptions as NULL; has_data makes that answer an empty string.
                description: r.get::<bool, _>("has_data").then(|| {
                    Some(
                        r.get::<Option<String>, _>("description")
                            .unwrap_or_default(),
                    )
                }),
                price: r.get("price"),
                image: None,
                transferred_at: 0,
            };
            land_element(base, &land)
        })
        .collect();
    Json(json!({ "elements": elements, "totalAmount": total, "pageNum": page.page_num, "pageSize": page.page_size })).into_response()
}

/// Every Genesis parcel owned directly or through an owned estate: a parcel
/// in an estate belongs to the estate registry on chain, so the two legs are
/// disjoint.
const GENESIS_PARCELS_SQL: &str = "\
WITH owned AS ( \
    SELECT tr.token_id, tr.x, tr.y, false AS via_estate FROM land_authz.token_right tr \
    WHERE tr.token_address = $2 AND tr.owner = $1 AND tr.x IS NOT NULL \
  UNION ALL \
    SELECT p.token_id, p.x, p.y, true AS via_estate FROM land_authz.token_right e \
    JOIN land_authz.estate_land el ON el.estate_token_id = e.token_id \
    JOIN land_authz.token_right p ON p.token_address = $2 AND p.token_id = el.land_token_id \
    WHERE e.token_address = $3 AND e.owner = $1 AND p.x IS NOT NULL \
) \
SELECT token_id::text AS token_id, x, y, via_estate, count(*) OVER () AS total FROM owned ORDER BY x, y LIMIT $4 OFFSET $5";

const GENESIS_PARCELS_COUNT_SQL: &str = "\
SELECT (SELECT count(*) FROM land_authz.token_right tr WHERE tr.token_address = $2 AND tr.owner = $1 AND tr.x IS NOT NULL) \
     + (SELECT count(*) FROM land_authz.token_right e \
        JOIN land_authz.estate_land el ON el.estate_token_id = e.token_id \
        JOIN land_authz.token_right p ON p.token_address = $2 AND p.token_id = el.land_token_id \
        WHERE e.token_address = $3 AND e.owner = $1 AND p.x IS NOT NULL)";

/// One page of `owner`'s Genesis parcels and their total, on the land
/// snapshot the caller checked ([`land_snapshot`]): both legs read one state,
/// so the estate leg never joins these registries' estates to another
/// registry's links.
pub(crate) async fn genesis_parcels_page(
    conn: &mut PgConnection,
    net: LandNetwork,
    owner: &str,
    limit: i64,
    offset: i64,
) -> Result<(Vec<PgRow>, i64), sqlx::Error> {
    let rows = sqlx::query(GENESIS_PARCELS_SQL)
        .bind(owner)
        .bind(net.land_registry)
        .bind(net.estate_registry)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *conn)
        .await?;
    let total: i64 = match rows.first() {
        Some(r) => r.get("total"),
        None => {
            sqlx::query_scalar(GENESIS_PARCELS_COUNT_SQL)
                .bind(owner)
                .bind(net.land_registry)
                .bind(net.estate_registry)
                .fetch_one(&mut *conn)
                .await?
        }
    };
    Ok((rows, total))
}

/// `GET /lambdas/users/{address}/genesis-parcels`: an ownership list, not a
/// claim about delegated deployment permissions.
pub async fn user_genesis_parcels(
    State(state): State<SharedState>,
    Path(addr): Path<String>,
    req: Request,
) -> Response {
    let owner = addr.to_lowercase();
    if !super::is_valid_eth_address(&owner) {
        return bad_request("Address must be a valid Ethereum address");
    }
    let Some(net) = land_network(&state.settings.eth_network) else {
        return land_index_unavailable();
    };
    let Some(mut land) = land_snapshot(&state.pool, net).await else {
        return land_index_unavailable();
    };
    let (page_size, page_num) = parse_pagination(&req, MAX_PAGE_SIZE as i64);
    let (rows, total) = match genesis_parcels_page(
        &mut land.tx,
        net,
        &owner,
        page_size,
        page_offset(page_num, page_size),
    )
    .await
    {
        Ok(page) => page,
        Err(err) => {
            crate::db::read_scope::observe(&err);
            tracing::warn!(owner = %owner, error = %err, "owned Genesis parcels lookup failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let elements: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "tokenId": r.get::<String, _>("token_id"),
                "x": r.get::<i32, _>("x").to_string(),
                "y": r.get::<i32, _>("y").to_string(),
                "viaEstate": r.get::<bool, _>("via_estate"),
            })
        })
        .collect();
    Json(json!({ "elements": elements, "totalAmount": total, "pageNum": page_num, "pageSize": page_size })).into_response()
}

/// `GET /lambdas/names/{name}/owner`: the holder of the DCL name (`.dcl.eth`
/// optional), matched case-insensitively, from the node's NAME source as a
/// display read; 404 when nobody holds it.
pub async fn name_owner(State(state): State<SharedState>, Path(name): Path<String>) -> Response {
    match read_name_owner(&state, &name, Purpose::Display).await {
        Ok(Some(owner)) => Json(json!({"owner":owner.as_str()})).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(NameOwnerError::Unavailable(source, message)) => unavailable(source, &message),
        Err(NameOwnerError::Fetcher(name)) => fetcher_error(&name),
        Err(NameOwnerError::Store(error)) => {
            tracing::error!(%error, "name owner query failed");
            lambdas_internal_error()
        }
    }
}

enum NameOwnerError {
    /// The source cannot answer for this purpose now.
    Unavailable(Source, String),
    /// The NAME source failed for this (normalized) name: lamb2's 502.
    Fetcher(String),
    Store(String),
}

/// One owner lookup through the node's NAME source, shared by the public
/// lambdas route (a display read) and comms' Admin Toolkit (an
/// authorization: it picks the target of a moderation write). The index
/// reads a published database whether or not this process walks it.
async fn read_name_owner(
    state: &super::MarketplaceState,
    name: &str,
    purpose: Purpose,
) -> Result<Option<crate::shared::identity::Address>, NameOwnerError> {
    let normalized = name.trim().to_lowercase();
    let dcl_name = normalized.strip_suffix(".dcl.eth").unwrap_or(&normalized);
    let source = state.name_source();
    let authority = state
        .names()
        .map_err(|e| NameOwnerError::Unavailable(source, e.to_string()))?;
    match authority.name_owner(dcl_name, purpose).await {
        Ok(answer) => answer
            .value
            .map(|owner| {
                crate::shared::identity::Address::parse(&owner)
                    .map_err(|error| NameOwnerError::Store(error.to_string()))
            })
            .transpose(),
        Err(NamesError::NotEstablished(message) | NamesError::Ambiguous(message)) => {
            Err(NameOwnerError::Unavailable(source, message))
        }
        // A failed read, of either source, is lamb2's 502 for the name.
        Err(NamesError::Failed(e) | NamesError::Transient(e)) => {
            tracing::warn!(name = %dcl_name, error = %e, "DCL NAME source failed");
            Err(NameOwnerError::Fetcher(dcl_name.to_string()))
        }
    }
}

impl super::MarketplaceState {
    /// The owner of `name` as the gatekeeper's Admin Toolkit asks it (`serve`
    /// hands it to comms as its `NameOwnerReader`): an authorization, so the
    /// index must be current, and an unavailable source is an error, never a
    /// verified absence.
    pub async fn name_owner(
        &self,
        name: &str,
    ) -> Result<Option<crate::shared::identity::Address>, String> {
        read_name_owner(self, name, Purpose::Authorize)
            .await
            .map_err(|error| match error {
                NameOwnerError::Unavailable(_, message) => message,
                NameOwnerError::Fetcher(name) => {
                    format!("the DCL NAME source did not answer for {name}")
                }
                NameOwnerError::Store(error) => error,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn moderation_name_owner_store_fault_is_unavailable_even_with_a_fallback() {
        let pool = sqlx::PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap();
        pool.close().await;
        let state = super::super::MarketplaceState::new(
            pool,
            crate::http::Outbound::for_tests(),
            super::super::Settings {
                marketplace_subgraph_url: Some("https://reader.example/subgraph".into()),
                ..super::super::Settings::for_tests()
            },
        );
        assert!(state.name_owner("Alice").await.is_err());
    }

    #[test]
    fn land_images_are_the_map_service_pngs() {
        assert_eq!(
            land_image(
                "https://api.decentraland.org/",
                "parcel",
                "1",
                Some(-3),
                Some(12)
            )
            .as_deref(),
            Some("https://api.decentraland.org/v1/parcels/-3/12/map.png")
        );
        assert_eq!(
            land_image("https://maps.example", "estate", "42", None, None).as_deref(),
            Some("https://maps.example/v1/estates/42/map.png")
        );
        assert!(land_image("https://x", "parcel", "1", None, None).is_none());
    }

    #[test]
    fn reader_land_images_use_the_same_base_as_indexed_land() {
        let base = "https://node.example/prefix/api/";
        let mut land = OwnedLand {
            contract_address: "0xabc".into(),
            token_id: "42".into(),
            category: "parcel".into(),
            name: None,
            x: Some(-3),
            y: Some(12),
            description: None,
            price: None,
            image: Some("https://api.decentraland.org/v1/parcels/-3/12/map.png".into()),
            transferred_at: 0,
        };
        assert_eq!(
            land_element(base, &land)["image"],
            "https://node.example/prefix/api/v1/parcels/-3/12/map.png"
        );
        land.category = "estate".into();
        land.image = Some("https://api.decentraland.org/v1/estates/42/map.png".into());
        assert_eq!(
            land_element(base, &land)["image"],
            "https://node.example/prefix/api/v1/estates/42/map.png"
        );
        for other in [
            "https://other.example/custom.png",
            "https://api.decentraland.org/v1/estates/42/map.png?signed=1",
        ] {
            land.image = Some(other.into());
            assert_eq!(land_element(base, &land)["image"], other);
        }
    }

    #[test]
    fn pages_clamp_to_the_route_maximum() {
        let req = |q: &str| {
            Request::get(format!("/x?{q}"))
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let genesis = MAX_PAGE_SIZE as i64;
        assert_eq!(
            parse_pagination(&req("pageSize=5000&pageNum=0"), genesis),
            (1000, 1)
        );
        assert_eq!(
            parse_pagination(&req("pageSize=10&pageNum=3"), genesis),
            (10, 3)
        );
        assert_eq!(page_offset(3, 10), 20);
    }
}
