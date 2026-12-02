//! `GET /convert` and `/media/convert?url=<http(s) url>[&width=]`: the
//! stand-in for `metamorph-api.decentraland.org` the web tier's image
//! derivatives call. A URL under this node's own `/content/contents/` is
//! read from the blob store. Any other source is fetched only when the node
//! allows remote sources (`MEDIA_CONVERT_REMOTE_SOURCES`, the mirror
//! posture's), through the process's guarded client ([`Outbound`]: every
//! hop resolved and pinned to a public address, redirects re-checked);
//! otherwise it is refused with 403 and nothing is sent. A content file
//! (`.../content/contents/<cid>` on any host) is read from the blob store
//! first, filled through read-through when it is on, and only then fetched
//! from the host the URL names: peers rate-limit an address that asks them
//! for many uncached files, and the sync sources are asked once per file.
//! A source is capped at 64 MiB (8 MiB for a thumbnail source). PNG, JPEG, GIF,
//! WebP, AVIF, MP4 and WebM are returned with a content type derived from their
//! bytes and `public, max-age=86400`. Videos require no `width`; they are never
//! transcoded. Upstream errors use local, non-cacheable text. HEAD follows the
//! same bounded fetch and validation as GET, with the response body removed.
//! `width` (80, 160, 320, 640, 960) renders a bounded derivative with the
//! content routes' renderer. At most [`THUMBNAIL_SLOTS`] thumbnail sources
//! are in hand at once (the memory bound); up to [`THUMBNAIL_QUEUE`] more
//! wait in line for [`THUMBNAIL_WAIT`], so a page's burst is served rather
//! than refused, and a request past the line, or one that waited out its
//! turn, answers 503 `Retry-After: 1`. Successful answers up to 2 MiB are
//! memoized for 5 minutes per representation and URL, 256 of them, and a memoized
//! answer never waits for a slot; concurrent misses of one key share one
//! fetch. The native route serves a final JPEG or PNG for WebP and GIF event
//! posters, using the same source limits and slots as a thumbnail.

// Decodes untrusted input: malformed bytes must not panic.
#![deny(clippy::indexing_slicing, clippy::expect_used)]

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::http::read_body_capped;
use crate::shared::cache::TtlMap;

use super::{ConvertSources, SharedState};

const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const MAX_THUMBNAIL_SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub const CONVERT_CACHE_TTL: Duration = Duration::from_secs(300);
pub const CONVERT_CACHE_MAX_BODY: usize = 2 * 1024 * 1024;
const CONVERT_CACHE_MAX_ENTRIES: usize = 256;
/// Thumbnail sources in hand at once, each up to 8 MiB.
pub const THUMBNAIL_SLOTS: usize = 16;
/// Thumbnail requests waiting for a slot beyond those holding one.
pub const THUMBNAIL_QUEUE: usize = 256;
/// The longest a queued thumbnail request waits for its slot.
pub const THUMBNAIL_WAIT: Duration = Duration::from_secs(20);

/// One converted answer: status, content type, body.
pub type Converted = (u16, String, Bytes);

pub fn cache() -> TtlMap<String, Converted> {
    TtlMap::bounded(CONVERT_CACHE_TTL, CONVERT_CACHE_MAX_ENTRIES)
}

pub fn slots() -> Slots {
    Slots::new(THUMBNAIL_SLOTS, THUMBNAIL_QUEUE)
}

#[derive(Deserialize)]
pub struct ConvertParams {
    pub url: String,
    pub width: Option<u32>,
}

fn build_response(status: StatusCode, content_type: &str, body: Bytes) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    (status, headers, body).into_response()
}

pub async fn response_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if !response.status().is_success() {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

fn media_content_type(body: &[u8]) -> Result<String, Response> {
    let kind = match image::guess_format(body) {
        Ok(
            format @ (image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
            | image::ImageFormat::Avif),
        ) => Some(format.to_mime_type()),
        _ if is_mp4(body) => Some("video/mp4"),
        _ if is_webm(body) => Some("video/webm"),
        _ => None,
    };
    kind.map(str::to_string)
        .ok_or_else(|| StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response())
}

fn is_mp4(body: &[u8]) -> bool {
    let Some((size, rest)) = body.split_first_chunk::<4>() else {
        return false;
    };
    if rest.get(..4) != Some(b"ftyp".as_slice()) {
        return false;
    }
    let size = u32::from_be_bytes(*size);
    let (size, offset) = if size == 1 {
        let Some(extended) = rest.get(4..).and_then(<[u8]>::first_chunk::<8>) else {
            return false;
        };
        (u64::from_be_bytes(*extended), 16)
    } else {
        (u64::from(size), 8)
    };
    let Ok(size) = usize::try_from(size) else {
        return false;
    };
    if size < offset + 8 || (size - offset) % 4 != 0 {
        return false;
    }
    let Some(payload) = body.get(offset..size) else {
        return false;
    };
    let (Some(major), Some(compatible)) = (payload.get(..4), payload.get(8..)) else {
        return false;
    };
    let brands = || {
        major
            .as_chunks::<4>()
            .0
            .iter()
            .chain(compatible.as_chunks::<4>().0.iter())
    };
    if brands().any(|brand| matches!(brand, b"avif" | b"avis")) {
        return false;
    }
    brands().any(|brand| {
        brand.starts_with(b"mp4")
            || matches!(
                brand,
                b"isom"
                    | b"iso2"
                    | b"iso3"
                    | b"iso4"
                    | b"iso5"
                    | b"iso6"
                    | b"avc1"
                    | b"M4V "
                    | b"dash"
            )
    })
}

fn ebml_vint(input: &mut &[u8], id: bool) -> Option<u64> {
    let first = *input.first()?;
    let length = first.leading_zeros() as usize + 1;
    if length > if id { 4 } else { 8 } {
        return None;
    }
    let bytes = input.get(..length)?;
    let mut value = u64::from(if id {
        first
    } else {
        first & (0x7f >> (length - 1))
    });
    for byte in bytes.iter().skip(1) {
        value = (value << 8) | u64::from(*byte);
    }
    if !id && value == (1_u64 << (7 * length)) - 1 {
        return None;
    }
    *input = input.get(length..)?;
    Some(value)
}

fn is_webm(body: &[u8]) -> bool {
    let mut input = body;
    if ebml_vint(&mut input, true) != Some(0x1a45dfa3) {
        return false;
    }
    let Some(length) = ebml_vint(&mut input, false).and_then(|n| usize::try_from(n).ok()) else {
        return false;
    };
    if length > 4096 {
        return false;
    }
    let Some(mut header) = input.get(..length) else {
        return false;
    };
    let mut doctype = None;
    while !header.is_empty() {
        let Some(id) = ebml_vint(&mut header, true) else {
            return false;
        };
        let Some(length) = ebml_vint(&mut header, false).and_then(|n| usize::try_from(n).ok())
        else {
            return false;
        };
        let Some((value, rest)) = header.split_at_checked(length) else {
            return false;
        };
        if id == 0x4282 {
            if doctype.is_some() {
                return false;
            }
            doctype = Some(value);
        }
        header = rest;
    }
    doctype == Some(b"webm".as_slice())
}

/// A bounded line in front of a bounded number of slots.
pub struct Slots {
    slots: Semaphore,
    /// Slots plus line: a request that cannot take one is refused at once.
    admitted: Semaphore,
}

impl Slots {
    pub fn new(slots: usize, queue: usize) -> Self {
        Self {
            slots: Semaphore::new(slots),
            admitted: Semaphore::new(slots + queue),
        }
    }

    /// A place in line; `None` when the slots and the line are full.
    fn admit(&self) -> Option<SemaphorePermit<'_>> {
        self.admitted.try_acquire().ok()
    }

    /// A slot, waited for at most `wait`.
    async fn slot(&self, wait: Duration) -> Option<SemaphorePermit<'_>> {
        tokio::time::timeout(wait, self.slots.acquire())
            .await
            .ok()?
            .ok()
    }

    /// A slot, after waiting in line at most `wait`; `None` when the line is
    /// full or the wait ran out.
    #[cfg(test)]
    async fn acquire(&self, wait: Duration) -> Option<(SemaphorePermit<'_>, SemaphorePermit<'_>)> {
        let admitted = self.admit()?;
        let slot = self.slot(wait).await?;
        Some((admitted, slot))
    }
}

fn busy_response() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, HeaderValue::from_static("1"))],
        "Thumbnail service busy",
    )
        .into_response()
}

fn cached_response((status, content_type, body): Converted) -> Response {
    build_response(
        StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        &content_type,
        body,
    )
}

pub async fn convert(State(state): State<SharedState>, Query(p): Query<ConvertParams>) -> Response {
    let output = p.width.map_or(Output::Original, Output::Thumbnail);
    serve(&state, p.url, output).await
}

pub async fn native(State(state): State<SharedState>, Query(p): Query<ConvertParams>) -> Response {
    let output = match p.width {
        Some(width) => Output::Thumbnail(width),
        None if crate::explore::node_assets::is_event_poster_url(
            &p.url,
            state.convert_sources.own_url.as_ref(),
        ) =>
        {
            Output::EventPoster
        }
        None => Output::Original,
    };
    serve(&state, p.url, output).await
}

#[derive(Clone, Copy)]
enum Output {
    Original,
    Thumbnail(u32),
    EventPoster,
}

async fn serve(state: &SharedState, url: String, output: Output) -> Response {
    if let Output::Thumbnail(width) = output
        && !crate::content::entity_thumbnail::valid_width(width)
    {
        return (
            StatusCode::BAD_REQUEST,
            "width must be 80, 160, 320, 640 or 960",
        )
            .into_response();
    }
    let source = match reqwest::Url::parse(&url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => return (StatusCode::BAD_REQUEST, "url must be http(s)").into_response(),
    };
    let source = match state.convert_sources.own_content_hash(&source) {
        Some(hash) => Source::Own(hash),
        None if state.convert_sources.remote => Source::Remote {
            hash: ConvertSources::content_hash(&source),
            url: source,
        },
        None => {
            return (
                StatusCode::FORBIDDEN,
                "this node converts only its own /content/contents/ files",
            )
                .into_response();
        }
    };
    let hash = match &source {
        Source::Own(hash) => Some(hash.as_str()),
        Source::Remote { hash, .. } => hash.as_deref(),
    };
    if let (Some(hash), Some(storage)) = (hash, state.convert_sources.storage.as_ref()) {
        match storage.denylist().contains_authoritative(hash).await {
            Ok(true) => return (StatusCode::NOT_FOUND, "not found").into_response(),
            Err(_) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::CACHE_CONTROL, "no-store")],
                    "content authority temporarily unavailable",
                )
                    .into_response();
            }
            Ok(false) => {}
        }
    }
    let key = match output {
        Output::Original => url,
        Output::Thumbnail(width) => format!("thumbnail:{width}:{url}"),
        Output::EventPoster => format!("event-poster:{url}"),
    };
    // Only a cacheable success is an Ok: an error or an oversized body is
    // answered to its own caller and the next caller fetches again.
    let outcome = state
        .convert_cache
        .get_or_fetch(key, || fetch_and_convert(state, source, output))
        .await;
    match outcome {
        Ok(hit) => cached_response(hit),
        Err(response) => response,
    }
}

enum Source {
    /// A blob of this node's store.
    Own(String),
    /// A public URL; `hash` when it names a content file.
    Remote {
        url: reqwest::Url,
        hash: Option<String>,
    },
}

async fn fetch_and_convert(
    state: &super::MediaState,
    source: Source,
    output: Output,
) -> Result<Converted, Response> {
    // A thumbnail waits for a read-through fill or a rate-limited source with only a place in
    // line; it takes a slot (the memory bound) when the source's bytes are read, until the render.
    let slots = match output {
        Output::Original => None,
        Output::Thumbnail(_) | Output::EventPoster => Some(&state.convert_slots),
    };
    let _line = match slots {
        Some(slots) => Some(slots.admit().ok_or_else(busy_response)?),
        None => None,
    };
    let max_bytes = if slots.is_some() {
        MAX_THUMBNAIL_SOURCE_BYTES
    } else {
        MAX_BODY_BYTES
    };
    let ready = match source {
        Source::Own(hash) => Ready::Stored(
            open_stored(state, &hash, max_bytes)
                .await?
                .ok_or_else(|| (StatusCode::NOT_FOUND, "not found").into_response())?,
        ),
        Source::Remote { url, hash } => {
            let stored = match hash {
                Some(hash) => open_stored(state, &hash, max_bytes).await?,
                None => None,
            };
            match stored {
                Some(opened) => Ready::Stored(opened),
                None => Ready::Remote(send_remote(state, url).await?),
            }
        }
    };
    let _slot = match slots {
        Some(slots) => Some(slots.slot(THUMBNAIL_WAIT).await.ok_or_else(busy_response)?),
        None => None,
    };
    let (status, content_type, body) = match ready {
        Ready::Stored(opened) => read_stored(opened).await?,
        Ready::Remote(upstream) => read_remote(upstream, max_bytes).await?,
    };
    let rendered = match output {
        Output::Thumbnail(_) if content_type.starts_with("video/") => {
            return Err((
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "video resizing is not supported",
            )
                .into_response());
        }
        Output::Thumbnail(width) => crate::content::entity_thumbnail::render(body, width).await,
        Output::EventPoster if matches!(content_type.as_str(), "image/webp" | "image/gif") => {
            crate::content::entity_thumbnail::render_event_poster(body).await
        }
        Output::EventPoster
            if content_type.starts_with("image/")
                && !matches!(content_type.as_str(), "image/jpeg" | "image/png") =>
        {
            return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response());
        }
        _ => return cacheable(status, &content_type, body),
    };
    let (kind, bytes) =
        rendered.map_err(|message| (StatusCode::UNPROCESSABLE_ENTITY, message).into_response())?;
    cacheable(status, kind, bytes)
}

/// A source whose bytes are next to be read.
enum Ready {
    Stored(crate::storage::OpenedContent),
    Remote(reqwest::Response),
}

/// A content file from this node's store, filled through read-through first
/// when the store lacks it; `None` when neither holds it.
async fn open_stored(
    state: &super::MediaState,
    hash: &str,
    max_bytes: usize,
) -> Result<Option<crate::storage::OpenedContent>, Response> {
    let sources = &state.convert_sources;
    let Some(storage) = sources.storage.as_ref() else {
        return Ok(None);
    };
    let checked = match storage.check(hash).await {
        Ok(Some(checked)) => checked,
        Ok(None) => return Err((StatusCode::NOT_FOUND, "not found").into_response()),
        Err(crate::storage::StorageError::Authority(_)) => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CACHE_CONTROL, "no-store")],
                "content authority temporarily unavailable",
            )
                .into_response());
        }
        Err(_) => return Ok(None),
    };
    let mut opened = checked.open().await.ok().flatten();
    if opened.is_none()
        && let Some(read_through) = &sources.read_through
        && read_through.fill_checked(&checked).await
    {
        opened = checked.open().await.ok().flatten();
    }
    let Some(opened) = opened else {
        return Ok(None);
    };
    if opened.size > max_bytes as u64 {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "source too large").into_response());
    }
    Ok(Some(opened))
}

async fn read_stored(
    mut opened: crate::storage::OpenedContent,
) -> Result<(StatusCode, String, Bytes), Response> {
    let body = opened
        .read_range(0, opened.size.saturating_sub(1))
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "not found").into_response())?;
    let content_type = media_content_type(&body)?;
    Ok((StatusCode::OK, content_type, body))
}

/// The source's final answer, its body not yet read: a 429 or 503 is asked
/// again ([`UPSTREAM_RETRIES`]).
async fn send_remote(
    state: &super::MediaState,
    source: reqwest::Url,
) -> Result<reqwest::Response, Response> {
    let mut retries = UPSTREAM_RETRIES.iter();
    let upstream = loop {
        let upstream = match state.http.get(source.clone()).send().await {
            Ok(resp) => resp,
            Err(crate::http::SendError::Refused(_)) => {
                return Err(
                    (StatusCode::FORBIDDEN, "url host is not publicly routable").into_response()
                );
            }
            Err(e) => {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("upstream fetch failed: {e}"),
                )
                    .into_response());
            }
        };
        match retries
            .next()
            .and_then(|ladder| upstream_retry(&upstream, *ladder))
        {
            Some(wait) => tokio::time::sleep(wait).await,
            None => break upstream,
        }
    };
    if upstream.status().is_redirection() {
        return Err((StatusCode::BAD_GATEWAY, "too many redirects").into_response());
    }
    Ok(upstream)
}

async fn read_remote(
    upstream: reqwest::Response,
    max_bytes: usize,
) -> Result<(StatusCode, String, Bytes), Response> {
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if status == StatusCode::PARTIAL_CONTENT {
        return Err((
            StatusCode::BAD_GATEWAY,
            "upstream returned unsolicited partial content",
        )
            .into_response());
    }
    if !status.is_success() {
        return Err((status, "upstream media request failed").into_response());
    }
    let body = match read_body_capped(upstream, max_bytes).await {
        Ok(body) => Bytes::from(body),
        Err(e) => {
            return Err(if e.downcast_ref::<reqwest::Error>().is_some() {
                (
                    StatusCode::BAD_GATEWAY,
                    format!(
                        "upstream read failed: {}",
                        e.to_string().replace(char::is_control, " ")
                    ),
                )
                    .into_response()
            } else {
                (StatusCode::PAYLOAD_TOO_LARGE, "source too large").into_response()
            });
        }
    };
    let content_type = media_content_type(&body)?;
    Ok((StatusCode::OK, content_type, body))
}

/// The waits before each retry of a source that answered 429 or 503: peers
/// limit how fast one address may ask for files their cache lacks, and a
/// page's burst outruns that limit by a second or two.
const UPSTREAM_RETRIES: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
/// A `Retry-After` past this is a ban, not a burst: its answer stands.
const UPSTREAM_MAX_RETRY_AFTER: Duration = Duration::from_secs(3);

/// How long to wait before asking again, when the answer is worth retrying.
fn upstream_retry(upstream: &reqwest::Response, ladder: Duration) -> Option<Duration> {
    if !matches!(upstream.status().as_u16(), 429 | 503) {
        return None;
    }
    let after = upstream
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(crate::http::parse_retry_after);
    match after {
        Some(after) if after > UPSTREAM_MAX_RETRY_AFTER => None,
        Some(after) => Some(after.max(ladder)),
        None => Some(ladder),
    }
}

fn cacheable(status: StatusCode, content_type: &str, body: Bytes) -> Result<Converted, Response> {
    if body.len() > CONVERT_CACHE_MAX_BODY {
        Err(build_response(status, content_type, body))
    } else {
        Ok((status.as_u16(), content_type.to_string(), body))
    }
}

#[path = "convert"]
#[allow(clippy::indexing_slicing, clippy::expect_used, reason = "test support")]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_thumbnail_request_waits_in_line_for_a_busy_slot() {
        let slots = Arc::new(Slots::new(1, 1));
        let held = slots.acquire(Duration::ZERO).await.unwrap();
        let waiter = tokio::spawn({
            let slots = slots.clone();
            async move { slots.acquire(Duration::from_secs(30)).await.is_some() }
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        drop(held);
        assert!(waiter.await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn past_the_line_or_the_wait_a_request_gets_a_retryable_busy_answer() {
        let slots = Arc::new(Slots::new(1, 1));
        let _held = slots.acquire(Duration::ZERO).await.unwrap();
        let queued = tokio::spawn({
            let slots = slots.clone();
            async move { slots.acquire(Duration::from_millis(20)).await.is_some() }
        });
        tokio::task::yield_now().await;
        assert!(
            slots.acquire(Duration::from_secs(30)).await.is_none(),
            "the line is full: refused at once"
        );
        assert!(!queued.await.unwrap(), "the wait ran out");
        let response = busy_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    }

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use crate::media::backend::Backend;
    use crate::media::{BackendKind, ConvertSources, MediaState, Settings, router};

    fn lazy_pool() -> sqlx::PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(300))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nowhere")
            .unwrap()
    }

    fn app(http: crate::http::Outbound) -> Router {
        app_reading(
            http,
            ConvertSources {
                remote: true,
                ..ConvertSources::default()
            },
        )
    }

    fn app_reading(http: crate::http::Outbound, sources: ConvertSources) -> Router {
        app_with(http, sources, THUMBNAIL_SLOTS, THUMBNAIL_QUEUE)
    }

    fn app_with(
        http: crate::http::Outbound,
        sources: ConvertSources,
        slots: usize,
        queue: usize,
    ) -> Router {
        let settings = Settings::for_tests(BackendKind::Disabled);
        let backend = Backend::build(&settings, reqwest::Client::new());
        router(Arc::new(
            MediaState::with_backend(lazy_pool(), settings, backend)
                .with_http(http)
                .with_convert_sources(sources)
                .with_convert_slots(slots, queue),
        ))
    }

    fn png(width: u32, height: u32) -> Bytes {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(width, height, image::Rgb([200, 10, 10]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        Bytes::from(png.into_inner())
    }

    fn ftyp(major: &[u8; 4], compatible: &[[u8; 4]]) -> Vec<u8> {
        let mut body = ((16 + compatible.len() * 4) as u32).to_be_bytes().to_vec();
        body.extend_from_slice(b"ftyp");
        body.extend_from_slice(major);
        body.extend_from_slice(&[0; 4]);
        for brand in compatible {
            body.extend_from_slice(brand);
        }
        body
    }

    fn video(format: &str) -> Bytes {
        match format {
            "mp4" => Bytes::from(ftyp(b"mp42", &[*b"isom"])),
            "webm" => {
                Bytes::from_static(b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff")
            }
            _ => unreachable!(),
        }
    }

    /// A loopback source: `/img.png` and `/content/contents/{cid}` a 400x200
    /// PNG (the latter after 50 ms, as a peer across the network), `/missing`
    /// 404; counts hits.
    async fn source() -> (String, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let png = png(400, 200);
        let counter = hits.clone();
        let slow = (png.clone(), hits.clone());
        let mislabeled_png = png.clone();
        let mislabeled_hits = hits.clone();
        let video_hits = hits.clone();
        let status_png = png.clone();
        let stub = Router::new()
            .route(
                "/video/{format}",
                axum::routing::get(
                    move |axum::extract::Path(format): axum::extract::Path<String>| {
                        video_hits.fetch_add(1, Ordering::SeqCst);
                        async move { ([(header::CONTENT_TYPE, "text/html")], video(&format)) }
                    },
                ),
            )
            .route(
                "/status/{code}",
                axum::routing::get(move |axum::extract::Path(code): axum::extract::Path<u16>| {
                    let png = status_png.clone();
                    async move {
                        (
                            StatusCode::from_u16(code).unwrap(),
                            [(header::CONTENT_TYPE, "text/html")],
                            png,
                        )
                    }
                }),
            )
            .route(
                "/html",
                axum::routing::get(|| async {
                    (
                        [(header::CONTENT_TYPE, "text/html")],
                        "<script>alert(1)</script>",
                    )
                }),
            )
            .route(
                "/claimed-image",
                axum::routing::get(|| async {
                    (
                        [(header::CONTENT_TYPE, "image/png")],
                        "<script>alert(1)</script>",
                    )
                }),
            )
            .route(
                "/mislabeled.png",
                axum::routing::get(move || {
                    let png = mislabeled_png.clone();
                    mislabeled_hits.fetch_add(1, Ordering::SeqCst);
                    async move { ([(header::CONTENT_TYPE, "text/html")], png) }
                }),
            )
            .route(
                "/missing.html",
                axum::routing::get(|| async {
                    (
                        StatusCode::NOT_FOUND,
                        [(header::CONTENT_TYPE, "text/html")],
                        "<script>alert(1)</script>",
                    )
                }),
            )
            .route(
                "/img.png",
                axum::routing::get(move || {
                    let png = png.clone();
                    let counter = counter.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        ([(header::CONTENT_TYPE, "image/png")], png)
                    }
                }),
            )
            .route(
                "/content/contents/{cid}",
                axum::routing::get(move || {
                    let (png, counter) = slow.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        ([(header::CONTENT_TYPE, "image/png")], png)
                    }
                }),
            )
            .route(
                "/missing",
                axum::routing::get(|| async { (StatusCode::NOT_FOUND, "nope") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });
        (format!("http://{addr}"), hits)
    }

    async fn request(app: &Router, method: &str, uri: &str) -> (StatusCode, HeaderMap, Bytes) {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            "sandbox; default-src 'none'"
        );
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        if !status.is_success() {
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        }
        (
            status,
            headers,
            axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
    }

    async fn get(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Bytes) {
        request(app, "GET", uri).await
    }

    fn q(url: &str) -> String {
        url::form_urlencoded::byte_serialize(url.as_bytes()).collect()
    }

    #[tokio::test]
    async fn a_source_is_proxied_resized_memoized_and_its_errors_sanitized() {
        let (base, hits) = source().await;
        let app = app(crate::http::Outbound::for_tests());

        let (status, _, body) = get(&app, "/convert?url=ftp%3A%2F%2Fexample.org%2Fx").await;
        assert_eq!(
            (status, &body[..]),
            (StatusCode::BAD_REQUEST, &b"url must be http(s)"[..])
        );
        let (status, _, _) = get(
            &app,
            &format!("/convert?width=81&url={}", q(&format!("{base}/img.png"))),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, headers, body) = get(
            &app,
            &format!("/media/convert?url={}", q(&format!("{base}/img.png"))),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "image/png");
        assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=86400");
        assert!(body.starts_with(b"\x89PNG"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let thumb = format!("/convert?width=80&url={}", q(&format!("{base}/img.png")));
        let (status, headers, body) = get(&app, &thumb).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
        let decoded = image::load_from_memory(&body).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (80, 40));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let (status, _, again) = get(&app, &thumb).await;
        assert_eq!((status, again), (StatusCode::OK, body));
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "the second call is served from the memo"
        );

        let missing = format!("/convert?url={}", q(&format!("{base}/missing")));
        let (status, _, body) = get(&app, &missing).await;
        assert_eq!(
            (status, &body[..]),
            (StatusCode::NOT_FOUND, &b"upstream media request failed"[..])
        );
    }

    #[tokio::test]
    async fn remote_sources_are_classified_by_bytes_and_error_bodies_are_not_forwarded() {
        let (base, hits) = source().await;
        let app = app(crate::http::Outbound::for_tests());
        for route in ["/convert", "/media/convert"] {
            for width in ["", "&width=80"] {
                for path in ["html", "claimed-image"] {
                    let uri = format!("{route}?url={}{width}", q(&format!("{base}/{path}")));
                    let (status, _, body) = get(&app, &uri).await;
                    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
                    assert!(body.is_empty());
                }
                let uri = format!("{route}?url={}{width}", q(&format!("{base}/missing.html")));
                let (status, headers, body) = get(&app, &uri).await;
                assert_eq!(status, StatusCode::NOT_FOUND);
                assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
                assert_eq!(&body[..], b"upstream media request failed");
            }
            let uri = format!("{route}?url={}", q(&format!("{base}/mislabeled.png")));
            for _ in 0..2 {
                let (status, headers, body) = get(&app, &uri).await;
                assert_eq!(status, StatusCode::OK);
                assert_eq!(headers[header::CONTENT_TYPE], "image/png");
                assert!(body.starts_with(b"\x89PNG"));
            }
            assert_eq!(
                hits.load(Ordering::SeqCst),
                1,
                "both aliases share the cached image"
            );
            assert_eq!(get(&app, route).await.0, StatusCode::BAD_REQUEST);
            let (status, headers, body) = get(&app, &format!("{route}?url=%00")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(headers[header::CONTENT_TYPE], "application/json");
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                serde_json::json!({"error": "request path or query contains a NUL byte"})
            );
            assert_eq!(
                get(
                    &app,
                    &format!("{route}?url=https://example.org&width=invalid")
                )
                .await
                .0,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn converter_preflights_are_sandboxed_without_changing_translation() {
        let app = app(crate::http::Outbound::for_tests());
        for route in ["/convert", "/media/convert", "/translate"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("OPTIONS")
                        .uri(route)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            assert_eq!(
                response.headers().get(header::CONTENT_SECURITY_POLICY),
                (route != "/translate")
                    .then_some(&HeaderValue::from_static("sandbox; default-src 'none'"))
            );
        }
        let response = app
            .oneshot(
                Request::post("/translate?text=%00")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert!(
            !response
                .headers()
                .contains_key(header::CONTENT_SECURITY_POLICY)
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"error": "request path or query contains a NUL byte"})
        );
    }

    #[tokio::test]
    async fn video_get_and_head_detect_bytes_share_cache_and_refuse_resizing() {
        let (base, hits) = source().await;
        for route in ["/convert", "/media/convert"] {
            let app = app(crate::http::Outbound::for_tests());
            for format in ["mp4", "webm"] {
                let before = hits.load(Ordering::SeqCst);
                let uri = format!("{route}?url={}", q(&format!("{base}/video/{format}")));
                for method in ["HEAD", "GET", "HEAD", "GET"] {
                    let (status, headers, body) = request(&app, method, &uri).await;
                    assert_eq!(status, StatusCode::OK);
                    assert_eq!(headers[header::CONTENT_TYPE], format!("video/{format}"));
                    assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=86400");
                    if method == "HEAD" {
                        assert!(body.is_empty());
                    } else {
                        assert_eq!(body, video(format));
                    }
                }
                assert_eq!(hits.load(Ordering::SeqCst), before + 1);
                let (status, _, body) = get(&app, &format!("{uri}&width=80")).await;
                assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
                assert_eq!(&body[..], b"video resizing is not supported");
                let (status, _, body) = request(&app, "HEAD", &format!("{uri}&width=80")).await;
                assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
                assert!(body.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn full_media_is_normalized_and_unsolicited_partial_media_is_rejected() {
        let (base, _) = source().await;
        let app = app(crate::http::Outbound::for_tests());
        for route in ["/convert", "/media/convert"] {
            for width in ["", "&width=80"] {
                let uri = format!("{route}?url={}{width}", q(&format!("{base}/status/203")));
                assert_eq!(get(&app, &uri).await.0, StatusCode::OK);
                let uri = format!("{route}?url={}{width}", q(&format!("{base}/status/206")));
                let (status, headers, body) = get(&app, &uri).await;
                assert_eq!(status, StatusCode::BAD_GATEWAY);
                assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
                assert_eq!(&body[..], b"upstream returned unsolicited partial content");
            }
        }
    }

    #[test]
    fn media_signatures_are_allowlisted_and_container_headers_are_checked() {
        for (body, expected) in [
            (&b"\x89PNG\r\n\x1a\n"[..], "image/png"),
            (&b"\xff\xd8\xff"[..], "image/jpeg"),
            (&b"GIF89a"[..], "image/gif"),
            (&b"RIFF\x04\0\0\0WEBP"[..], "image/webp"),
        ] {
            assert_eq!(media_content_type(body).unwrap(), expected);
        }
        assert_eq!(
            media_content_type(&ftyp(b"avif", &[*b"mif1"])).unwrap(),
            "image/avif"
        );
        assert!(!is_mp4(&ftyp(b"avif", &[*b"mp42"])));
        assert!(!is_mp4(&ftyp(b"isom", &[*b"avif"])));
        assert!(is_mp4(&ftyp(b"zzzz", &[*b"mp42"])));
        let mut minor_is_not_a_brand = ftyp(b"zzzz", &[]);
        minor_is_not_a_brand[12..16].copy_from_slice(b"mp42");
        assert!(!is_mp4(&minor_is_not_a_brand));
        for body in [
            &b"P1\n<html><script>alert(1)</script>"[..],
            &b"P1\n1 1\n0\n"[..],
            &b"II*\0"[..],
        ] {
            assert!(media_content_type(body).is_err());
        }
        let mp4 = video("mp4");
        for length in 0..mp4.len() {
            assert!(!is_mp4(&mp4[..length]));
        }
        for size in [0_u32, 8, 15, 17, u32::MAX] {
            let mut invalid = mp4.to_vec();
            invalid[..4].copy_from_slice(&size.to_be_bytes());
            assert!(!is_mp4(&invalid));
        }
        let mut extended = [
            1_u32.to_be_bytes().as_slice(),
            b"ftyp",
            &24_u64.to_be_bytes(),
            b"mp42",
            &[0; 4],
        ]
        .concat();
        assert!(is_mp4(&extended));
        extended[8..16].copy_from_slice(&u64::MAX.to_be_bytes());
        assert!(!is_mp4(&extended));
        let webm = video("webm");
        for length in 0..12 {
            assert!(!is_webm(&webm[..length]));
        }
        assert!(is_webm(&webm));
        assert!(!is_webm(b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska"));
        assert!(!is_webm(b"\x1a\x45\xdf\xa3\xff\x42\x82\x84webm"));
        assert!(!is_webm(b"\x1a\x45\xdf\xa3\x87\x42\x82\xffwebm"));
        assert!(!is_webm(b"\x1a\x45\xdf\xa3\x87\x00\x82\x84webm"));
        let eight_byte_size = b"\x1a\x45\xdf\xa3\x01\0\0\0\0\0\0\x07\x42\x82\x84webm";
        assert!(is_webm(eight_byte_size));
        assert!(!is_webm(
            b"\x1a\x45\xdf\xa3\x01\0\0\0\0\0\0\x08\x42\x82\x84webm"
        ));
    }

    #[test]
    fn active_document_formats_are_not_images() {
        for body in [
            &b"<!doctype html><script>alert(1)</script>"[..],
            &b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>"[..],
            &b"%PDF-1.7"[..],
            &b"<?xml version=\"1.0\"?><html xmlns=\"http://www.w3.org/1999/xhtml\"/>"[..],
        ] {
            assert_eq!(
                media_content_type(body).unwrap_err().status(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            );
        }
    }

    #[tokio::test]
    async fn the_guarded_client_refuses_a_private_source() {
        let (base, hits) = source().await;
        let guarded = crate::http::Outbound::new(crate::http::HttpClientCfg::default()).unwrap();
        let (status, _, body) = get(
            &app(guarded),
            &format!("/convert?url={}", q(&format!("{base}/img.png"))),
        )
        .await;
        assert_eq!(
            (status, &body[..]),
            (
                StatusCode::FORBIDDEN,
                &b"url host is not publicly routable"[..]
            )
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    /// Off the mirror posture a node sends nothing for `/convert`: a remote
    /// URL is refused before any fetch, and its own content URLs are read
    /// from the blob store.
    #[tokio::test]
    async fn without_remote_sources_only_this_nodes_own_content_converts() {
        let (base, hits) = source().await;
        let dir = std::env::temp_dir().join(format!(
            "catalyst-convert-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(320, 160, image::Rgb([10, 200, 10]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let hash = "bafkreiconvertownblobaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        storage
            .store(hash, Bytes::from(png.into_inner()))
            .await
            .unwrap();
        let html_hash = cid(7);
        storage
            .store(&html_hash, Bytes::from_static(b"<script>alert(1)</script>"))
            .await
            .unwrap();
        let videos = [(cid(8), "mp4"), (cid(9), "webm")];
        for (hash, format) in &videos {
            storage.store(hash, video(format)).await.unwrap();
        }
        let own = "https://node.example.org";
        let app = app_reading(
            crate::http::Outbound::for_tests(),
            ConvertSources {
                remote: false,
                own_url: Some(url::Url::parse(own).unwrap()),
                storage: Some(storage),
                read_through: None,
            },
        );

        for remote in [
            format!("{base}/img.png"),
            format!("https://elsewhere.example.org/content/contents/{hash}"),
            format!("{own}/content/contents/{hash}?x=1"),
            format!("{own}/lambdas/x"),
        ] {
            let (status, _, body) = get(&app, &format!("/convert?url={}", q(&remote))).await;
            assert_eq!(
                (status, &body[..]),
                (
                    StatusCode::FORBIDDEN,
                    &b"this node converts only its own /content/contents/ files"[..]
                ),
                "{remote}"
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0, "nothing was fetched");

        let mine = q(&format!("{own}/content/contents/{hash}"));
        let (status, headers, body) = get(&app, &format!("/media/convert?url={mine}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "image/png");
        assert!(body.starts_with(b"\x89PNG"));
        let (status, headers, body) = get(&app, &format!("/convert?width=80&url={mine}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
        let decoded = image::load_from_memory(&body).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (80, 40));
        let absent = q(&format!("{own}/content/contents/bafkreimissing"));
        let (status, _, _) = get(&app, &format!("/convert?url={absent}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let html = q(&format!("{own}/content/contents/{html_hash}"));
        for width in ["", "&width=80"] {
            let (status, _, body) = get(&app, &format!("/convert?url={html}{width}")).await;
            assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
            assert!(body.is_empty());
        }
        for (hash, format) in videos {
            let url = q(&format!("{own}/content/contents/{hash}"));
            let uri = format!("/convert?url={url}");
            let (status, headers, body) = get(&app, &uri).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(headers[header::CONTENT_TYPE], format!("video/{format}"));
            assert_eq!(body, video(format));
            assert_eq!(
                get(&app, &format!("{uri}&width=80")).await.0,
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn local_content_moderation_guards_warm_originals_and_derivatives() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "catalyst-convert-moderation-{}",
            uuid::Uuid::new_v4()
        ));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        storage.denylist().bind_authority(pool.clone());
        let hash = cid(1);
        storage.store(&hash, png(320, 160)).await.unwrap();
        let app = app_reading(
            crate::http::Outbound::for_tests(),
            ConvertSources {
                remote: false,
                own_url: Some(url::Url::parse("https://node.example.org").unwrap()),
                storage: Some(storage),
                read_through: None,
            },
        );
        let uri = format!(
            "/convert?url={}",
            q(&format!("https://node.example.org/content/contents/{hash}"))
        );
        let thumb = format!("{uri}&width=80");
        for uri in [&uri, &thumb] {
            assert_eq!(get(&app, uri).await.0, StatusCode::OK);
        }
        sqlx::query("INSERT INTO content.denylist(id,added_by) VALUES ($1,'test')")
            .bind(&hash)
            .execute(&pool)
            .await
            .unwrap();
        for uri in [&uri, &thumb] {
            assert_eq!(get(&app, uri).await.0, StatusCode::NOT_FOUND);
        }
        sqlx::query("DELETE FROM content.denylist WHERE id=$1")
            .bind(&hash)
            .execute(&pool)
            .await
            .unwrap();
        for uri in [&uri, &thumb] {
            assert_eq!(get(&app, uri).await.0, StatusCode::OK);
        }
        pool.close().await;
        for uri in [&uri, &thumb] {
            assert_eq!(get(&app, uri).await.0, StatusCode::SERVICE_UNAVAILABLE);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A content URL: `bafkrei` and 52 base32 characters, the `n`th.
    fn cid(n: usize) -> String {
        let tag: String = n
            .to_string()
            .bytes()
            .map(|d| (d - b'0' + b'b') as char)
            .collect();
        format!("bafkrei{tag:a>52}")
    }

    #[tokio::test]
    async fn a_page_burst_of_thumbnails_waits_in_line_and_is_served() {
        let (base, hits) = source().await;
        let app = app_with(
            crate::http::Outbound::for_tests(),
            ConvertSources {
                remote: true,
                ..ConvertSources::default()
            },
            2,
            64,
        );
        let mut burst = tokio::task::JoinSet::new();
        for n in 0..40 {
            let app = app.clone();
            let url = q(&format!("{base}/content/contents/{}", cid(n)));
            burst.spawn(async move {
                get(&app, &format!("/media/convert?width=80&url={url}"))
                    .await
                    .0
            });
        }
        let statuses = burst.join_all().await;
        assert!(
            statuses.iter().all(|s| *s == StatusCode::OK),
            "{statuses:?}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 40);
    }

    #[tokio::test]
    async fn a_memoized_answer_never_waits_for_a_slot() {
        let (base, _) = source().await;
        let settings = Settings::for_tests(BackendKind::Disabled);
        let backend = Backend::build(&settings, reqwest::Client::new());
        let state = Arc::new(
            MediaState::with_backend(lazy_pool(), settings, backend)
                .with_convert_sources(ConvertSources {
                    remote: true,
                    ..ConvertSources::default()
                })
                .with_convert_slots(1, 1),
        );
        let app = router(state.clone());
        let warm = format!(
            "/media/convert?width=80&url={}",
            q(&format!("{base}/img.png"))
        );
        assert_eq!(get(&app, &warm).await.0, StatusCode::OK);

        let slot = state.convert_slots.acquire(Duration::ZERO).await.unwrap();
        let line = state.convert_slots.admitted.try_acquire().unwrap();
        assert_eq!(
            get(&app, &warm).await.0,
            StatusCode::OK,
            "served from the memo"
        );
        let cold = format!(
            "/media/convert?width=80&url={}",
            q(&format!("{base}/content/contents/{}", cid(9)))
        );
        let (status, headers, _) = get(&app, &cold).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "the line is full");
        assert_eq!(headers[header::RETRY_AFTER], "1");
        drop((slot, line));
        assert_eq!(get(&app, &cold).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_rate_limited_source_is_asked_again_unless_it_bans() {
        let flaky = Arc::new(AtomicUsize::new(0));
        let banned = Arc::new(AtomicUsize::new(0));
        let png = png(400, 200);
        let stub = Router::new()
            .route(
                "/flaky.png",
                axum::routing::get({
                    let hits = flaky.clone();
                    move || {
                        let png = png.clone();
                        let hit = hits.fetch_add(1, Ordering::SeqCst);
                        async move {
                            if hit < 2 {
                                (
                                    StatusCode::TOO_MANY_REQUESTS,
                                    [(header::RETRY_AFTER, "1")],
                                    Bytes::new(),
                                )
                            } else {
                                (StatusCode::OK, [(header::CONTENT_TYPE, "image/png")], png)
                            }
                        }
                    }
                }),
            )
            .route(
                "/banned.png",
                axum::routing::get({
                    let hits = banned.clone();
                    move || {
                        hits.fetch_add(1, Ordering::SeqCst);
                        async {
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                [(header::RETRY_AFTER, "3600")],
                                "slow down",
                            )
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });
        let app = app(crate::http::Outbound::for_tests());

        let url = q(&format!("{base}/flaky.png"));
        let (status, headers, _) = get(&app, &format!("/convert?width=80&url={url}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(flaky.load(Ordering::SeqCst), 3, "two 429s, then the file");

        let url = q(&format!("{base}/banned.png"));
        let (status, _, body) = get(&app, &format!("/convert?width=80&url={url}")).await;
        assert_eq!(
            (status, &body[..]),
            (
                StatusCode::TOO_MANY_REQUESTS,
                &b"upstream media request failed"[..]
            )
        );
        assert_eq!(
            banned.load(Ordering::SeqCst),
            1,
            "an hour's Retry-After is not waited out"
        );
    }

    /// A content file is the same bytes on every host: the copy this node
    /// holds is converted and the host the URL names is never asked.
    #[tokio::test]
    async fn a_content_url_on_any_host_is_read_from_the_store_first() {
        let (base, hits) = source().await;
        let dir = std::env::temp_dir().join(format!(
            "catalyst-convert-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        let held = cid(1);
        storage.store(&held, png(320, 160)).await.unwrap();
        let app = app_reading(
            crate::http::Outbound::for_tests(),
            ConvertSources {
                remote: true,
                storage: Some(storage),
                ..ConvertSources::default()
            },
        );

        let url = q(&format!("{base}/content/contents/{held}"));
        let (status, headers, body) = get(&app, &format!("/convert?width=80&url={url}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
        let decoded = image::load_from_memory(&body).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (80, 40));
        assert_eq!(hits.load(Ordering::SeqCst), 0, "served from the store");

        let url = q(&format!("{base}/content/contents/{}", cid(2)));
        let (status, _, body) = get(&app, &format!("/convert?width=80&url={url}")).await;
        assert_eq!(status, StatusCode::OK);
        let decoded = image::load_from_memory(&body).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (80, 40));
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "a file the store lacks is fetched"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_canonical_content_path_names_a_content_hash() {
        let hash = |s: &str| ConvertSources::content_hash(&url::Url::parse(s).unwrap());
        let cid = cid(3);
        assert_eq!(
            hash(&format!(
                "https://peer-ec1.decentraland.org/content/contents/{cid}"
            )),
            Some(cid.clone())
        );
        for other in [
            format!("https://peer.example.org/content/contents/{cid}?x=1"),
            format!("https://peer.example.org/contents/{cid}"),
            "https://peer.example.org/content/contents/not-a-cid".to_string(),
            format!("https://peer.example.org/content/contents/{cid}/x"),
        ] {
            assert_eq!(hash(&other), None, "{other}");
        }
    }

    #[test]
    fn only_a_small_success_is_cacheable() {
        assert!(cacheable(StatusCode::OK, "image/png", Bytes::from_static(b"x")).is_ok());
        let big = Bytes::from(vec![0u8; CONVERT_CACHE_MAX_BODY + 1]);
        assert!(cacheable(StatusCode::OK, "image/png", big).is_err());
    }

    mod poster_tests;
}
