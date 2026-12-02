//! The event poster bucket serves `/poster/{file}` and `/poster-vertical/{file}`
//! at the root and under `/events-assets-099ac00`. Event records with a
//! rewrite domain point at the prefixed paths on that domain. The root
//! paths also serve operators that configure a dedicated poster vhost.
//!
//! The old vhost asked the events service's own poster store first and, on
//! its 404, proxied the upstream bucket on the same origin (never a redirect:
//! the browser's resource policy and original-image recovery need the same
//! origin), caching nothing. Here a name is looked up in `explore.poster`, a
//! keyed index into the ONE blob store; a miss reads the upstream bucket
//! through `http::Outbound` once per name at a time, lands the bytes in the
//! store and indexes them, so the next request never leaves the node. An
//! upstream miss is remembered for a minute. Read-through accepts the four
//! upload formats plus AVIF. The bytes determine the response and indexed
//! media type even when the bucket sends an incorrect or generic header.
//! The read-through runs where the old one did: when the events catalogue is
//! mirrored (`EVENTS_MIRROR_UPSTREAM`), from `EVENTS_POSTER_UPSTREAM_URL`.
//! Local uploads (`origin = 'local'`, the old `<sha256>.<ext>` names) are
//! rows of the same index, written by the events write routes.

// Decodes untrusted input: malformed bytes must not panic.
#![deny(clippy::indexing_slicing, clippy::expect_used)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::shared::routing::get;
use anyhow::Context as _;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use parking_lot::Mutex;
use serde_json::json;

use super::Shared;
use super::mirror::{self, Conditional};

/// The vhost this bucket answered on, and the gateway prefix it maps to.
pub const HOST_PREFIX: &str = "events-assets-099ac00";

const BODY_CAP: usize = 16 << 20;
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const MISS_TTL: Duration = Duration::from_secs(60);
const MISS_MAX_ENTRIES: usize = 16_384;
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Poster,
    Vertical,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Poster => "poster",
            Kind::Vertical => "poster-vertical",
        }
    }
}

/// A poster file name: one plain path segment (the old vhost's `[^/]+`),
/// restricted to the characters the bucket's names use (uuids, hex hashes,
/// an extension), so a key can never address anything but one object.
pub fn valid_file(file: &str) -> bool {
    let bytes = file.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 200
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The image type the bytes are, among the four the events service accepted.
pub fn sniff(body: &[u8]) -> Option<&'static str> {
    if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if body.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if body.starts_with(b"GIF87a") || body.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if body.get(..4) == Some(b"RIFF".as_slice())
        && body.get(8..12) == Some(b"WEBP".as_slice())
    {
        Some("image/webp")
    } else {
        None
    }
}

/// Recognize AVIF from a complete leading ISO-BMFF file-type box. The
/// payload contains a major brand, a minor version, then whole brand codes.
fn avif_file_type(body: &[u8]) -> bool {
    let Some(header) = body.first_chunk::<8>() else {
        return false;
    };
    if &header[4..] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let (size, offset) = if size == 1 {
        let Some(extended) = body.get(8..16).and_then(|bytes| bytes.try_into().ok()) else {
            return false;
        };
        (u64::from_be_bytes(extended), 16)
    } else {
        (u64::from(size), 8)
    };
    let Ok(size) = usize::try_from(size) else {
        return false;
    };
    let Some(payload) = body.get(offset..size) else {
        return false;
    };
    let Some((brand_and_version, compatible)) = payload.split_first_chunk::<8>() else {
        return false;
    };
    let (compatible_brands, remainder) = compatible.as_chunks::<4>();
    remainder.is_empty()
        && (matches!(&brand_and_version[..4], b"avif" | b"avis")
            || compatible_brands
                .iter()
                .any(|brand| matches!(brand, b"avif" | b"avis")))
}

#[derive(Default)]
pub struct PosterState {
    locks: crate::keyed_locks::KeyedLocks<(Kind, String)>,
    misses: Mutex<HashMap<(Kind, String), Instant>>,
}

impl PosterState {
    fn is_known_miss(&self, key: &(Kind, String)) -> bool {
        let mut misses = self.misses.lock();
        match misses.get(key) {
            Some(until) if *until > Instant::now() => true,
            Some(_) => {
                misses.remove(key);
                false
            }
            None => false,
        }
    }

    fn remember_miss(&self, key: (Kind, String)) {
        let mut misses = self.misses.lock();
        let now = Instant::now();
        if misses.len() >= MISS_MAX_ENTRIES {
            misses.retain(|_, until| *until > now);
            if misses.len() >= MISS_MAX_ENTRIES {
                misses.clear();
            }
        }
        misses.insert(key, now + MISS_TTL);
    }
}

pub enum Served {
    Hit {
        body: Bytes,
        content_type: String,
        cid: String,
    },
    Miss,
}

async fn lookup(state: &Shared, kind: Kind, file: &str) -> anyhow::Result<Option<Served>> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT blob_cid, content_type FROM explore.poster WHERE kind = $1 AND file = $2",
    )
    .bind(kind.as_str())
    .bind(file)
    .fetch_optional(&state.pool)
    .await
    .context("reading explore.poster")?;
    let Some((cid, content_type)) = row else {
        return Ok(None);
    };
    let Some(checked) = state.content.storage.check(&cid).await? else {
        return Ok(Some(Served::Miss));
    };
    match checked
        .retrieve()
        .await
        .context("reading the poster blob")?
    {
        Some(body) => Ok(Some(Served::Hit {
            body,
            content_type,
            cid,
        })),
        None => {
            tracing::warn!(kind = kind.as_str(), file, blob = %cid, "poster blob missing from the store; reading through again");
            Ok(None)
        }
    }
}

/// The index, then (once per name at a time) the upstream bucket.
pub async fn serve(state: &Shared, kind: Kind, file: &str) -> anyhow::Result<Served> {
    if let Some(hit) = lookup(state, kind, file).await? {
        return Ok(hit);
    }
    let Some(upstream) = state.settings.poster_upstream.clone() else {
        return Ok(Served::Miss);
    };
    let key = (kind, file.to_string());
    if state.posters.is_known_miss(&key) {
        return Ok(Served::Miss);
    }
    let lock = state.posters.locks.claim(&key);
    async {
        let _guard = lock.lock().await;
        if let Some(hit) = lookup(state, kind, file).await? {
            return Ok(hit);
        }
        let url = format!("{}/{}/{file}", upstream.trim_end_matches('/'), kind.as_str());
        match mirror::fetch_conditional(&state.http, &state.settings, &url, None, None, BODY_CAP, FETCH_TIMEOUT, mirror::Reach::Public).await? {
            Conditional::Fetched { body, .. } => {
                let content_type = sniff(&body)
                    .or_else(|| avif_file_type(&body).then_some("image/avif"))
                    .with_context(|| format!("{} is not a poster image", mirror::shown(&url)))?;
                let body = Bytes::from(body);
                let cid = {
                    let body = body.clone();
                    tokio::task::spawn_blocking(move || crate::auth::hash::hash_bytes_v1(&body)).await.context("poster hash task")?
                };
                let storage = &state.content.storage;
                if !storage.exist(&cid).await.context("probing the poster blob")? {
                    storage.store(&cid, body.clone()).await.context("storing the poster blob")?;
                }
                sqlx::query(
                    "INSERT INTO explore.poster (kind, file, blob_cid, content_type, byte_size, origin, fetched_at)
                     VALUES ($1, $2, $3, $4, $5, 'upstream', timezone('UTC', now()))
                     ON CONFLICT (kind, file) DO UPDATE
                     SET blob_cid = EXCLUDED.blob_cid, content_type = EXCLUDED.content_type,
                         byte_size = EXCLUDED.byte_size, fetched_at = EXCLUDED.fetched_at
                     WHERE explore.poster.origin = 'upstream'",
                )
                .bind(kind.as_str())
                .bind(file)
                .bind(&cid)
                .bind(content_type)
                .bind(crate::casts::len_i64(body.len()))
                .execute(&state.pool)
                .await
                .context("recording explore.poster")?;
                if storage.check(&cid).await?.is_none() {
                    return Ok(Served::Miss);
                }
                Ok(Served::Hit { body, content_type: content_type.to_owned(), cid })
            }
            Conditional::Missing(_) => {
                state.posters.remember_miss(key.clone());
                Ok(Served::Miss)
            }
            Conditional::NotModified => anyhow::bail!("{} answered 304 to an unconditional GET", mirror::shown(&url)),
        }
    }
    .await
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({ "ok": false, "error": "Not found" })),
    )
        .into_response()
}

async fn answer(state: Shared, kind: Kind, file: String) -> Response {
    if !valid_file(&file) {
        return not_found();
    }
    match serve(&state, kind, &file).await {
        Ok(Served::Hit {
            body,
            content_type,
            cid,
        }) => {
            let mut resp = Response::new(axum::body::Body::from(body));
            let h = resp.headers_mut();
            if let Ok(v) = HeaderValue::from_str(&content_type) {
                h.insert(header::CONTENT_TYPE, v);
            }
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE));
            if let Ok(v) = HeaderValue::from_str(&format!("\"{cid}\"")) {
                h.insert(header::ETAG, v);
            }
            h.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            resp
        }
        Ok(Served::Miss) => not_found(),
        Err(e) => {
            tracing::warn!(kind = kind.as_str(), file, error = %format!("{e:#}"), "poster read-through failed");
            (
                if e.downcast_ref::<crate::storage::StorageError>()
                    .is_some_and(|error| {
                        matches!(error, crate::storage::StorageError::Authority(_))
                    })
                {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::BAD_GATEWAY
                },
                [(header::CACHE_CONTROL, "no-store")],
                axum::Json(json!({ "ok": false, "error": "the poster bucket could not be read" })),
            )
                .into_response()
        }
    }
}

async fn get_poster(State(state): State<Shared>, Path(file): Path<String>) -> Response {
    answer(state, Kind::Poster, file).await
}

async fn get_poster_vertical(State(state): State<Shared>, Path(file): Path<String>) -> Response {
    answer(state, Kind::Vertical, file).await
}

/// The bucket's routes (the vhost's own paths).
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/poster/{file}", get(get_poster))
        .route("/poster-vertical/{file}", get(get_poster_vertical))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stored_posters_use_one_authority_statement_and_sql_failure_is_uncacheable() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let state = super::super::tests::node_on_pool_state(
            super::super::Settings::for_tests(super::super::Sources::defaults()),
            pool.clone(),
        )
        .await;
        let authority = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        state
            .content
            .storage
            .denylist()
            .bind_authority(authority.clone());
        let body = Bytes::from_static(b"poster bytes");
        let cid = crate::auth::hash::hash_bytes_v1(&body);
        state.content.storage.store(&cid, body).await.unwrap();
        sqlx::query("INSERT INTO explore.poster(kind,file,blob_cid,content_type,byte_size,origin,fetched_at) VALUES('poster','authority.png',$1,'image/png',12,'upstream',now())")
            .bind(&cid).execute(&pool).await.unwrap();
        let before = state.content.storage.denylist().authority_statement_count();
        let response = answer(state.clone(), Kind::Poster, "authority.png".into()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            state.content.storage.denylist().authority_statement_count() - before,
            1
        );
        sqlx::query("INSERT INTO content.denylist(id,added_by) VALUES($1,'test')")
            .bind(&cid)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            answer(state.clone(), Kind::Poster, "authority.png".into())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        sqlx::query("DELETE FROM content.denylist WHERE id=$1")
            .bind(&cid)
            .execute(&pool)
            .await
            .unwrap();
        authority.close().await;
        let response = answer(state, Kind::Poster, "authority.png".into()).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }

    #[test]
    fn file_names_are_one_plain_segment() {
        for ok in [
            "85c9f954-9529-453a-9777-90778bf46f94.webp",
            "1ad0d5dd6a03ac29.jpg",
            "a",
            "x_y.PNG",
        ] {
            assert!(valid_file(ok), "{ok}");
        }
        for bad in [
            "",
            ".hidden",
            "../etc/passwd",
            "a/b",
            "a b",
            "a%2Fb",
            "a\\b",
            &"x".repeat(201),
        ] {
            assert!(!valid_file(bad), "{bad}");
        }
    }

    #[test]
    fn only_the_four_upload_formats_pass() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\x00\x00\x00\x00WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(b"<svg xmlns=...>"), None);
        assert_eq!(sniff(b"<html>"), None);
        assert_eq!(sniff(b"\0\0\0\x10ftypavif\0\0\0\0"), None);
    }
}
