//! Artwork served by every API replica, including nodes with social writes disabled.
use axum::{
    extract::Path,
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde_json::Value;

use super::{DEFAULT_CDN_URL, cdn_asset};

macro_rules! pngs {
    ($($path:literal),+ $(,)?) => {
        &[$(($path, include_bytes!(concat!("assets/", $path)) as &[u8])),+]
    };
}

const ICONS: &[(&str, &[u8])] = pngs![
    "credits/notification-icon.png",
    "referral/referral-invited-user-accepted-icon.png",
    "streaming/streaming-notification.png",
];

const EMAIL: &[(&str, &[u8])] = pngs![
    "email/hero-credits.png",
    "email/credit-glyph.png",
    "email/logo.png",
    "email/top-bar.png",
    "email/social-discord.png",
    "email/social-github.png",
    "email/social-x.png",
    "email/social-instagram.png",
    "email/social-youtube.png",
    "email/social-tiktok.png",
    "email/social-linkedin.png",
    "email/seasonal-icon.png",
    "email/seasonal-banner.png",
];

pub(super) async fn get(Path(path): Path<String>) -> Result<impl IntoResponse, StatusCode> {
    let (_, bytes) = ICONS
        .iter()
        .chain(EMAIL)
        .find(|(name, _)| *name == path)
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        *bytes,
    ))
}

/// Resolve only known icons in a copy of inbox or outbox metadata. Other images
/// (including reward art on the same hosts) and navigation links keep their URLs.
pub(crate) fn resolve_icon(metadata: &mut Value, base: &str) {
    let Some(Value::String(image)) = metadata.get_mut("image") else {
        return;
    };
    let Some(path) = [
        DEFAULT_CDN_URL,
        "https://assets-cdn.decentraland.org",
        "https://assets-cdn.decentraland.zone",
        "http://assets-cdn.decentraland.org",
        "http://assets-cdn.decentraland.zone",
    ]
    .into_iter()
    .find_map(|prefix| image.strip_prefix(prefix)?.strip_prefix('/')) else {
        return;
    };
    if ICONS.iter().any(|(name, _)| *name == path) {
        *image = cdn_asset(base, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn notification_artwork_only_projects_exact_icons() {
        for &(path, _) in ICONS {
            for prefix in [
                DEFAULT_CDN_URL,
                "https://assets-cdn.decentraland.org",
                "https://assets-cdn.decentraland.zone",
                "http://assets-cdn.decentraland.org",
                "http://assets-cdn.decentraland.zone",
            ] {
                let url = format!("{prefix}/{path}");
                let mut data = json!({"image":url, "url":url});
                resolve_icon(&mut data, "https://cdn.example.org/icons/");
                assert_eq!(
                    data,
                    json!({"image":format!("https://cdn.example.org/icons/{path}"), "url":url})
                );
            }
        }
        for mut data in [
            json!({"image":"https://assets-cdn.decentraland.org/credits/notification-icon.png?custom"}),
            json!({"image":"https://assets-cdn.decentraland.org/rewards/1.png"}),
            json!({"image":"https://assets-cdn.decentraland.org.example.com/credits/notification-icon.png"}),
            json!({"image":null}),
            json!({}),
            json!(null),
        ] {
            let original = data.clone();
            resolve_icon(&mut data, "https://node.example.org/notifications/assets");
            assert_eq!(data, original);
        }
    }

    #[tokio::test]
    async fn notification_artwork_is_public_png_only() {
        use axum::{
            body::{Body, to_bytes},
            http::Request,
        };
        use tower::ServiceExt;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres:///unused")
            .unwrap();
        let state = super::super::State::new(
            pool,
            Default::default(),
            crate::http::Outbound::for_tests(),
            None,
        );
        let app = axum::Router::new().nest(
            "/notifications",
            crate::writes::guard(super::super::router(state.into()), false),
        );
        for &(path, bytes) in ICONS.iter().chain(EMAIL) {
            let response = app
                .clone()
                .oneshot(
                    Request::get(format!("{DEFAULT_CDN_URL}/{path}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
            let body = to_bytes(response.into_body(), bytes.len()).await.unwrap();
            assert_eq!(body.as_ref(), bytes);
            image::load_from_memory_with_format(&body, image::ImageFormat::Png).unwrap();
        }
        let response = app
            .oneshot(
                Request::get("/notifications/assets/email/missing.png")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
