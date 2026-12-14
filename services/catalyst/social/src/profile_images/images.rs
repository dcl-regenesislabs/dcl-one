//! `GET /entities/{entity}/{face,body}.png`: the answer of
//! [`ProfileImagesState::image`] (`produce.rs`). 404 only when the entity is
//! not a profile or no source has an image; a store or source that failed or
//! ran out of time is a 503 with `Retry-After`, never a 404. An entity the
//! store withholds (`content::Denylist`) is 404 before any source: the store
//! refuses its snapshot bytes itself, and the check here keeps a stored
//! image, a fresh render and the origin's copy off the wire.
//!
//! A 404 is `no-store`, as a 503 is: it is only "no image yet", since the
//! worker stores a profile's pictures a minute or so after its deployment,
//! and clients ask for them right away and then retry. A CDN in front of the
//! node (Cloudflare caches `.png` by extension) would otherwise keep that 404
//! and hand it to every retry, and tell browsers to keep it for hours.

use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;

use super::SharedState;
use super::cache::ImageKind;
use super::produce::Answer;
use crate::auth::is_canonical_cid;

pub async fn face(State(state): State<SharedState>, Path(entity): Path<String>) -> Response {
    serve(&state, &entity, ImageKind::Face).await
}

pub async fn body(State(state): State<SharedState>, Path(entity): Path<String>) -> Response {
    serve(&state, &entity, ImageKind::Body).await
}

async fn serve(state: &SharedState, entity: &str, kind: ImageKind) -> Response {
    if !is_canonical_cid(entity) {
        return (StatusCode::BAD_REQUEST, "invalid entity id").into_response();
    }
    match state
        .storage
        .denylist()
        .contains_authoritative(entity)
        .await
    {
        Ok(true) => return not_found(),
        Err(_) => return unavailable(),
        Ok(false) => {}
    }
    match state.image(entity, kind).await {
        Answer::Image(bytes) => png_response(bytes),
        Answer::NotFound => not_found(),
        Answer::Unavailable => unavailable(),
    }
}

/// The HUD's neutral portrait is always available, even on a node with no
/// profile origin, renderer or uploaded snapshots.
pub async fn default_avatar() -> Response {
    png_response(Bytes::from_static(include_bytes!(concat!(
        env!("DCL_ONE_ROOT"),
        "/library/ui/apps/hud/assets/lobby/default-profile-thumbnail.png"
    ))))
}

/// Never cache a placeholder under a profile's URL. The picture can appear
/// on the next request. Invalid IDs and transient failures keep their status.
pub async fn event_fallback(response: Response) -> Response {
    if response.status() != StatusCode::NOT_FOUND {
        return response;
    }
    let mut image = default_avatar().await;
    image
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    image
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::RETRY_AFTER, HeaderValue::from_static("5")),
        ],
        "profile image temporarily unavailable",
    )
        .into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        "image not available",
    )
        .into_response()
}

fn png_response(bytes: Bytes) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400"),
            ),
        ],
        bytes,
    )
        .into_response()
}
