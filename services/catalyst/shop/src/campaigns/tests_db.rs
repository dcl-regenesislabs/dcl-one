//! The campaign writes against a database: the single items, the banner's
//! image references and the image routes.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::images::{ImageState, MAX_IMAGE_BYTES, shop_router};
use super::*;
use crate::market::graph::Network;
use crate::market::mirrors;
use crate::storage::Storage;

const APPROVED: &str = "0x00000000000000000000000000000000000000a1";
const UNAPPROVED: &str = "0x00000000000000000000000000000000000000b2";
const TOKEN: &str = "s3cr3t";

fn png(extra: usize) -> Vec<u8> {
    let mut bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.extend(std::iter::repeat_n(7u8, extra));
    bytes
}

fn upsert_body(v: Value) -> CampaignUpsert {
    serde_json::from_value(v).unwrap()
}

/// A market over a scratch database whose mirrors hold one approved
/// collection with items 0 and 1, and one collection not approved with
/// item 0; writes on, the admin bearer set.
async fn market() -> Option<Arc<MarketplaceState>> {
    let pool = crate::db::scratch::isolated_pool(4).await?;
    mirrors::collections::upsert(
        &pool,
        Network::Matic,
        137,
        false,
        &[
            mirrors::collections::fixture(APPROVED, "Approved", APPROVED, true),
            mirrors::collections::fixture(UNAPPROVED, "Pending", UNAPPROVED, false),
        ],
    )
    .await
    .unwrap();
    mirrors::items::upsert(
        &pool,
        Network::Matic,
        137,
        false,
        &[
            mirrors::items::fixture(APPROVED, "0", "wearable_v2", "Hat"),
            mirrors::items::fixture(APPROVED, "1", "wearable_v2", "Scarf"),
            mirrors::items::fixture(UNAPPROVED, "0", "wearable_v2", "Draft"),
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
    let mut settings = crate::market::Settings::for_tests();
    settings.data_writes_enabled = true;
    settings.market.admin_token = Some(TOKEN.to_string());
    Some(Arc::new(MarketplaceState::new(
        pool,
        crate::http::Outbound::for_tests(),
        settings,
    )))
}

async fn campaign(
    state: &MarketplaceState,
    id: &str,
    banner: Option<Value>,
) -> Result<Campaign, ApiError> {
    let mut body = json!({ "name": "JollyDays", "mainTag": "jollydays", "enabled": true, "label": { "en": "JollyDays" } });
    if let Some(banner) = banner {
        body["banner"] = banner;
    }
    upsert_campaign(&state.pool, id, &upsert_body(body), "test").await
}

fn failed_message(r: Result<Vec<CampaignItem>, Replace>) -> String {
    match r {
        Err(Replace::Failed(e)) => e.message(),
        Err(Replace::Refused(res)) => format!("refused {}", res.status()),
        Ok(rows) => format!("ok ({} rows)", rows.len()),
    }
}

#[tokio::test]
async fn a_campaigns_items_are_items_of_approved_collections() {
    let Some(state) = market().await else {
        return;
    };
    campaign(&state, "jollydays", None).await.unwrap();

    let rows = replace_campaign_items(
        &state,
        "jollydays",
        &[
            format!("{}-1", APPROVED.to_uppercase()),
            format!("{APPROVED}-0"),
            format!("{APPROVED}-01"),
        ],
        "test",
    )
    .await
    .ok()
    .unwrap();
    assert_eq!(rows.len(), 2, "deduplicated: {rows:?}");

    let err = failed_message(
        replace_campaign_items(&state, "jollydays", &[format!("{UNAPPROVED}-0")], "test").await,
    );
    assert!(
        err.contains("not an item of an approved collection"),
        "{err}"
    );
    let err = failed_message(
        replace_campaign_items(&state, "jollydays", &[format!("{APPROVED}-9")], "test").await,
    );
    assert!(
        err.contains(&format!("{APPROVED}-9")),
        "an unknown item: {err}"
    );
    let err = failed_message(
        replace_campaign_items(&state, "jollydays", &["nope".to_string()], "test").await,
    );
    assert!(err.contains("is not an item"), "{err}");
    let too_many: Vec<String> = (0..=MAX_ITEMS).map(|i| format!("{APPROVED}-{i}")).collect();
    let err = failed_message(replace_campaign_items(&state, "jollydays", &too_many, "test").await);
    assert!(err.contains(&format!("at most {MAX_ITEMS}")), "{err}");
    let err = failed_message(
        replace_campaign_items(&state, "nobody", &[format!("{APPROVED}-0")], "test").await,
    );
    assert!(err.contains("campaign not found"), "{err}");

    let read = get_campaign(&state.pool, "jollydays")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        read.items,
        [
            CampaignItem {
                network: "matic".into(),
                contract_address: APPROVED.into(),
                item_id: "0".into()
            },
            CampaignItem {
                network: "matic".into(),
                contract_address: APPROVED.into(),
                item_id: "1".into()
            },
        ],
        "a refused write keeps the stored set"
    );

    assert!(delete_campaign(&state.pool, "jollydays").await.unwrap());
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.campaign_items")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "the items go with their campaign");
}

fn upload(bytes: Vec<u8>, bearer: Option<&str>) -> Request<Body> {
    let mut req = Request::builder()
        .method("POST")
        .uri("/shop-api/admin/campaign-images")
        .header(header::CONTENT_LENGTH, bytes.len());
    if let Some(b) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {b}"));
    }
    req.body(Body::from(bytes)).unwrap()
}

async fn send(
    app: &Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, bytes::Bytes) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    (
        status,
        headers,
        to_bytes(res.into_body(), 4 * MAX_IMAGE_BYTES)
            .await
            .unwrap(),
    )
}

#[tokio::test]
async fn banner_images_upload_serve_and_back_the_banners_refs() {
    let Some(state) = market().await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!(
        "catalyst-campaign-images-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let storage = Arc::new(Storage::from_config(&dir).await.unwrap());
    let app = Router::new().nest(
        "/shop-api",
        shop_router(Arc::new(ImageState {
            market: state.clone(),
            storage,
        })),
    );

    let (status, _, _) = send(&app, upload(png(16), None)).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the admin bearer is required"
    );
    let svg =
        br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#.to_vec();
    let (status, _, _) = send(&app, upload(svg, Some(TOKEN))).await;
    assert_eq!(
        status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "an SVG is refused"
    );
    let (status, _, _) = send(&app, upload(b"GIF89a....".to_vec(), Some(TOKEN))).await;
    assert_eq!(
        status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "a type outside png/jpeg/webp is refused"
    );
    let (status, _, _) = send(&app, upload(png(MAX_IMAGE_BYTES), Some(TOKEN))).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let mut declared = upload(png(16), Some(TOKEN));
    declared.headers_mut().insert(
        header::CONTENT_LENGTH,
        (MAX_IMAGE_BYTES + 1).to_string().parse().unwrap(),
    );
    let (status, _, _) = send(&app, declared).await;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "refused on the declared length, before reading"
    );
    let mut lying = upload(png(MAX_IMAGE_BYTES), Some(TOKEN));
    lying
        .headers_mut()
        .insert(header::CONTENT_LENGTH, "16".parse().unwrap());
    let (status, _, _) = send(&app, lying).await;
    assert_ne!(
        status,
        StatusCode::CREATED,
        "a body past its declared length is not stored"
    );

    let bytes = png(64);
    let (status, _, body) = send(&app, upload(bytes.clone(), Some(TOKEN))).await;
    assert_eq!(status, StatusCode::CREATED);
    let hash = serde_json::from_slice::<Value>(&body).unwrap()["data"]["hash"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, _, _) = send(&app, upload(bytes.clone(), Some(TOKEN))).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a second upload of the same bytes is a no-op"
    );

    let get = |h: &str| {
        Request::builder()
            .uri(format!("/shop-api/v1/campaign-images/{h}"))
            .body(Body::empty())
            .unwrap()
    };
    let (status, headers, body) = send(&app, get(&hash)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_ref(), bytes.as_slice());
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    let (status, _, _) = send(&app, get(&"0".repeat(64))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let banner = |desktop: &str| json!({ "images": { "en": { "desktop": desktop } }, "alt": { "en": "JollyDays" } });
    let err = campaign(&state, "jollydays", Some(banner(&"c".repeat(64))))
        .await
        .unwrap_err()
        .message();
    assert!(err.contains("does not hold"), "{err}");
    assert!(
        get_campaign(&state.pool, "jollydays")
            .await
            .unwrap()
            .is_none(),
        "nothing written"
    );
    let stored = campaign(&state, "jollydays", Some(banner(&hash)))
        .await
        .unwrap();
    assert_eq!(stored.banner.unwrap().images["en"].desktop, hash);
    let _ = std::fs::remove_dir_all(&dir);
}

/// With data writes off the upload is refused and the read still answers.
#[tokio::test]
async fn the_upload_is_behind_the_write_switch() {
    let Some(state) = market().await else {
        return;
    };
    let mut settings = state.settings.clone();
    settings.data_writes_enabled = false;
    let off = Arc::new(MarketplaceState::new(
        state.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    let dir = std::env::temp_dir().join(format!(
        "catalyst-campaign-images-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let storage = Arc::new(Storage::from_config(&dir).await.unwrap());
    let app = Router::new().nest(
        "/shop-api",
        shop_router(Arc::new(ImageState {
            market: off,
            storage,
        })),
    );
    let (status, _, _) = send(&app, upload(png(8), Some(TOKEN))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Step 0130 gives a row written before labels its tab name, or else its
/// name, as the English label, and leaves a row that has a label alone.
#[tokio::test]
async fn the_step_backfills_the_label_from_the_tab_name() {
    let Some(state) = market().await else {
        return;
    };
    let step = std::fs::read_to_string(
        std::path::Path::new(env!("DCL_ONE_ROOT"))
            .join("schemas/migrations/0130_shop_campaign_content.sql"),
    )
    .unwrap();
    let backfill = step
        .lines()
        .find(|l| l.starts_with("UPDATE "))
        .expect("the step backfills");
    sqlx::query(
        "INSERT INTO shop.campaigns (id, name, tab_name, main_tag, updated_by, label) VALUES \
         ('tabbed', 'Holidays', 'Fiestas', 't', 'x', '{}'), ('untabbed', 'Holidays', ' ', 't', 'x', '{}'), \
         ('labelled', 'Holidays', 'Old', 't', 'x', '{\"en\": \"JollyDays\"}')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(backfill.to_string()))
        .execute(&state.pool)
        .await
        .unwrap();
    for (id, en) in [
        ("tabbed", "Fiestas"),
        ("untabbed", "Holidays"),
        ("labelled", "JollyDays"),
    ] {
        let label: Value = sqlx::query_scalar("SELECT label FROM shop.campaigns WHERE id = $1")
            .bind(id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(label, json!({ "en": en }), "{id}");
    }
}
