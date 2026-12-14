//! The campaign banners' images: the operator uploads the raw bytes
//! (`POST /admin/campaign-images`, the market's admin bearer, behind
//! `DATA_WRITES_ENABLED`), the node keeps them in the one blob store under
//! their `hash_bytes_v1` cid, and anyone reads them by the sha256 of the
//! bytes (`GET /v1/campaign-images/{hash}`), the id a banner names.
//! `shop.campaign_images` maps that id to the cid and keeps the sniffed
//! type; its `blob_cid` is a reference source of the blob collector, so a
//! stored image stays while its row does.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::market::admin::require_admin;
use crate::market::wire::ApiError;
use crate::market::{DataWrites, MarketplaceState};
use crate::outfits::sniff_image_type;
use crate::shared::routing::{get, post};
use crate::shared::{cors, nul_guard};
use crate::storage::Storage;

use super::content::is_sha256_hex;

/// Upload ceiling: a banner is a full-width image, and the clients load it
/// on the first screen.
pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;

pub struct ImageState {
    pub market: Arc<MarketplaceState>,
    pub storage: Arc<Storage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignImage {
    pub hash: String,
    pub blob_cid: String,
    pub content_type: String,
    pub size: i32,
}

/// The images among `hashes` this node does not hold, in their order.
pub async fn missing(
    conn: &mut sqlx::PgConnection,
    hashes: &[String],
) -> Result<Vec<String>, ApiError> {
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let held: Vec<String> =
        sqlx::query_scalar("SELECT hash FROM shop.campaign_images WHERE hash = ANY($1)")
            .bind(hashes)
            .fetch_all(&mut *conn)
            .await?;
    Ok(hashes
        .iter()
        .filter(|h| !held.contains(h))
        .cloned()
        .collect())
}

async fn get_image(pool: &PgPool, hash: &str) -> Result<Option<CampaignImage>, ApiError> {
    let row: Option<(String, String, String, i32)> = sqlx::query_as(
        "SELECT hash, blob_cid, content_type, size FROM shop.campaign_images WHERE hash = $1",
    )
    .bind(hash)
    .fetch_optional(pool)
    .await?;
    Ok(
        row.map(|(hash, blob_cid, content_type, size)| CampaignImage {
            hash,
            blob_cid,
            content_type,
            size,
        }),
    )
}

/// Stores the bytes and the row in one transaction, under the store lock's
/// shared side (`gc::store_for_row`): an unlink batch either ran before the
/// existence check or sees the row. Content-addressed, so a second upload
/// of the same bytes is a no-op.
async fn put_image(
    pool: &PgPool,
    storage: &Storage,
    bytes: bytes::Bytes,
    image: &CampaignImage,
    actor: &str,
) -> Result<(), crate::storage::gc::GcError> {
    let mut tx = pool.begin().await?;
    crate::storage::gc::store_for_row(&mut tx, storage, &image.blob_cid, bytes).await?;
    sqlx::query(
        "INSERT INTO shop.campaign_images (hash, blob_cid, content_type, size, added_by) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (hash) DO NOTHING",
    )
    .bind(&image.hash)
    .bind(&image.blob_cid)
    .bind(&image.content_type)
    .bind(image.size)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

fn too_large() -> Response {
    ApiError::http(
        413,
        format!("a campaign image is at most {MAX_IMAGE_BYTES} bytes"),
    )
    .into_response()
}

/// `POST /admin/campaign-images`: the raw image as the body (no
/// multipart). 411 without a Content-Length, 413 over the cap (declared or
/// actual), 415 unless the magic bytes are png, jpeg or webp (an SVG, a
/// text body or an empty one), 201 with `{hash}` once stored.
async fn upload(State(state): State<Arc<ImageState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let actor = match require_admin(&state.market, &parts.headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(declared) = parts.headers.get(header::CONTENT_LENGTH) else {
        return ApiError::http(411, "a Content-Length is required").into_response();
    };
    let declared: Option<usize> = declared.to_str().ok().and_then(|s| s.trim().parse().ok());
    if !declared.is_some_and(|n| n <= MAX_IMAGE_BYTES) {
        return too_large();
    }
    let bytes = match axum::body::to_bytes(body, MAX_IMAGE_BYTES).await {
        Ok(bytes) => bytes,
        Err(error) => {
            return if error.into_inner().is::<http_body_util::LengthLimitError>() {
                too_large()
            } else {
                // The client stopped sending it.
                ApiError::bad_request("the image could not be read").into_response()
            };
        }
    };
    let Some(content_type) = sniff_image_type(&bytes) else {
        return ApiError::http(415, "a campaign image is a png, jpeg or webp").into_response();
    };
    let Ok(size) = i32::try_from(bytes.len()) else {
        return too_large();
    };
    let image = CampaignImage {
        hash: hex::encode(Sha256::digest(&bytes)),
        blob_cid: crate::auth::hash_bytes_v1(&bytes),
        content_type: content_type.to_string(),
        size,
    };
    match put_image(&state.market.pool, &state.storage, bytes, &image, &actor).await {
        Ok(()) => (
            StatusCode::CREATED,
            Json(json!({ "ok": true, "data": { "hash": image.hash, "contentType": image.content_type, "size": image.size } })),
        )
            .into_response(),
        Err(crate::storage::gc::GcError::LockTimeout) => {
            ApiError::http(503, "the blob store is busy; retry").into_response()
        }
        Err(e) => ApiError::internal(format!("blob store: {e}")).into_response(),
    }
}

/// `GET /v1/campaign-images/{hash}`: the bytes under the type sniffed at
/// upload. The content never changes under its hash, hence the immutable
/// cache; `nosniff` keeps a polyglot an image.
async fn serve(State(state): State<Arc<ImageState>>, Path(hash): Path<String>) -> Response {
    let hash = hash.to_ascii_lowercase();
    if !is_sha256_hex(&hash) {
        return ApiError::not_found("campaign image not found").into_response();
    }
    let row = match get_image(&state.market.pool, &hash).await {
        Ok(Some(row)) => row,
        Ok(None) => return ApiError::not_found("campaign image not found").into_response(),
        Err(e) => return e.into_response(),
    };
    let bytes = match state.storage.retrieve(&row.blob_cid).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            tracing::error!(hash = %hash, cid = %row.blob_cid, "campaign image row without its blob");
            return ApiError::not_found("campaign image not found").into_response();
        }
        Err(e) => return ApiError::internal(format!("blob store: {e}")).into_response(),
    };
    let mut res = Response::new(Body::from(bytes));
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&row.content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    if let Ok(size) = u64::try_from(row.size) {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}

/// The image routes under the canonical `/shop-api`, behind the market's
/// write gate.
pub fn shop_router(state: Arc<ImageState>) -> Router {
    let writes_enabled = state.market.settings.data_writes_enabled;
    let app = Router::new()
        .route("/v1/campaign-images/{hash}", get(serve))
        .route("/admin/campaign-images", post(upload))
        .layer(axum::middleware::from_fn(nul_guard::nul_guard_middleware))
        .layer(axum::middleware::from_fn(cors::cors_middleware))
        .with_state(state);
    DataWrites::guard(app, writes_enabled)
}
