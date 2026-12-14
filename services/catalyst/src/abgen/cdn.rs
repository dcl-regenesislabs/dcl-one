//! The asset-bundle CDN as the conversion's result: a converted entity has a
//! manifest for each platform at `manifest/<entityId>_<platform>.json`, which the
//! converter writes once that platform's bundles are published, a scene with no
//! convertible model included (its manifest lists no files). The rule comes from the
//! converter, `decentraland/abgen` at commit `66774a1f42d5`: `crate/src/manifest.rs`
//! (the manifest's fields and its `exitCode` values 0 and 12), `crate/src/live.rs` (the
//! `manifest/` key and the write after each platform's bundles, made whatever the bundle
//! count), `lambda/src/output.rs` and `lambda/src/notify.rs` (the failure manifest, whose
//! other `exitCode` names no bundle). It has been checked against one published manifest,
//! not against a full run. The node reads the
//! address the function publishes to, `ABGEN_RESULT_CDN`, itself: not the
//! upstream of its own `/ab-cdn` route, which is another CDN (that route asks
//! this address too when its upstream has no such key), and not through that
//! route, whose cache would keep an absent or failed answer. The address
//! must be a passive store: a GET of a missing manifest must start no work. The
//! layout is the same for a Genesis scene, a world scene, a wearable and an emote: the
//! converter's wearable lane writes the same two manifests at the same keys (its
//! `lambda/src/output.rs`, read at commit `2ffe978`, not checked against a published
//! wearable manifest). The Bevy lane's
//! manifest is not read: its failure does not fail the conversion. A failure tombstone
//! whose `Last-Modified` is later than the send being verified ends that send's wait
//! ([`Seen::Failed`]); one with no readable date, or an older one, is [`Seen::Absent`].
//!
//! A finished conversion's manifests are then stored as the node's manifest rows
//! (`ops.asset_bundle_manifests`), and the files they list published into its
//! asset-bundle publications (`ASSET_BUNDLES_DIR`), read from the same address
//! ([`Cdn::publish`], through the `/ab-cdn` route's own publication path,
//! `explore::api::ab_cdn::refresh_manifest`), while the node still holds the
//! entity. Each manifest is read again after its row's generation, and the
//! holding and the denylist are asked again right before its write: a row
//! retired after its generation was read stays retired, and an entity that
//! stopped being held while its files were fetched is not written. One entity is
//! published at a time, each cut at [`PUBLICATION_DEADLINE`] once its turn
//! comes. Every read asks for an uncompressed body.

use std::time::Duration;

use anyhow::Context;
use chrono::NaiveDateTime;

use crate::explore::api::ab_cdn;
use crate::explore::publication::PublishedStore;
use crate::explore::publication::manifests::Manifests;
use crate::http::{self, HttpClientCfg, Outbound};
use crate::worlds::core::reprocess::PLATFORMS;

/// One request's budget, connection included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// A manifest is read up to this many bytes.
const MANIFEST_BODY_CAP: usize = 4 << 20;
/// An answer that is no manifest has up to this many bytes read and dropped, so the
/// connection returns to the pool instead of being closed.
const DRAIN_CAP: usize = 4 * 1024;
/// How long one entity's result publication may take once its turn comes, so a
/// slow CDN cannot hold every later entity behind it. A publication cut here
/// leaves its manifest unpublished; the `/ab-cdn` route publishes it on request.
pub const PUBLICATION_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// `exitCode` of a manifest whose conversion left bundles standing: all
/// converted, or some assets tolerated as failed (the converter's `12`). A
/// failure tombstone carries another code and names no bundle.
fn standing(exit_code: i64) -> bool {
    matches!(exit_code, 0 | 12)
}

/// What the CDN says about an entity's conversion.
#[derive(Debug, PartialEq, Eq)]
pub enum Seen {
    /// Every platform's manifest is there and stands: each one's key and body.
    Converted(Vec<(String, Vec<u8>)>),
    /// A manifest is missing (404, or 403 as a bucket answers a missing
    /// key) or is a failure tombstone that is not known to follow the send: the
    /// conversion has not finished.
    Absent,
    /// A failure tombstone whose `Last-Modified` is later than the send being
    /// verified: the conversion of that send ended without bundles. The manifest may
    /// also be an earlier send's, which the caller rules out before it ends the wait.
    Failed,
    /// No answer to count: a transport error, another status or a manifest
    /// that does not parse. The reason names no URL.
    Unknown(String),
}

#[derive(Clone)]
pub struct Cdn {
    client: Outbound,
    base: String,
    /// One result publication at a time ([`Cdn::publish`]): each buffers whole
    /// bundles, so converted entities wait their turn rather than fetch at once.
    publications: std::sync::Arc<tokio::sync::Semaphore>,
    /// [`PUBLICATION_DEADLINE`], shorter in tests.
    publication_deadline: Duration,
}

impl Cdn {
    /// A reader of the CDN at `base`: a public `http(s)` URL with no credentials, query
    /// or fragment; the message names no value.
    pub fn new(base: &str) -> anyhow::Result<Self> {
        // The request path refuses private, internal and single-label hosts and follows no
        // redirect, so such an address would answer `Unknown` for every check: refuse it here.
        let valid = http::is_safe_http_url(base)
            && url::Url::parse(base.trim()).is_ok_and(|url| {
                url.query().is_none()
                    && url.fragment().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
            });
        anyhow::ensure!(
            valid,
            "ABGEN_RESULT_CDN is not a public http(s) URL without credentials, query or fragment"
        );
        let client = Outbound::new(HttpClientCfg::default().with_total_timeout(REQUEST_TIMEOUT))
            .context("building the asset-bundle CDN client")?;
        Ok(Self::with_client(client, base))
    }

    pub(super) fn with_client(client: Outbound, base: &str) -> Self {
        Self {
            client,
            base: base.trim().trim_end_matches('/').to_string(),
            publications: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            publication_deadline: PUBLICATION_DEADLINE,
        }
    }

    #[cfg(test)]
    pub(super) fn with_publication_deadline(mut self, deadline: Duration) -> Self {
        self.publication_deadline = deadline;
        self
    }

    /// Whether the conversion of `entity_id` has published its result. One
    /// request while the first platform's manifest is missing, one for each
    /// platform once it is there. `sent` is when the send being verified was accepted
    /// (UTC): a failure tombstone modified after it is [`Seen::Failed`].
    pub async fn seen(&self, entity_id: &str, sent: NaiveDateTime) -> Seen {
        if entity_id.is_empty() || !entity_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Seen::Unknown("the entity id is not a content id".to_string());
        }
        // The converter publishes the platforms in this order, so the last one is written last:
        // checked first, a conversion still running is seen at the first request.
        let mut manifests = Vec::with_capacity(PLATFORMS.len());
        for platform in PLATFORMS.iter().rev() {
            let key = format!("manifest/{entity_id}_{platform}.json");
            match self.manifest(&key, sent).await {
                Seen::Converted(found) => manifests.extend(found),
                other => return other,
            }
        }
        Seen::Converted(manifests)
    }

    async fn manifest(&self, key: &str, sent: NaiveDateTime) -> Seen {
        let url = format!("{}/{key}", self.base);
        let request = ab_cdn::accept_identity(self.client.get(url)).timeout(REQUEST_TIMEOUT);
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) => return Seen::Unknown(format!("the CDN request failed: {e}")),
        };
        let status = response.status();
        if matches!(status.as_u16(), 403 | 404) {
            drain(response).await;
            return Seen::Absent;
        }
        if status.as_u16() != 200 {
            drain(response).await;
            return Seen::Unknown(format!("the CDN answered {}", status.as_u16()));
        }
        // An HTTP date is read as an RFC 2822 one: `GMT` is a zone that format names.
        let modified = response
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| chrono::DateTime::parse_from_rfc2822(value).ok())
            .map(|time| time.naive_utc());
        let body = match http::read_body_capped(response, MANIFEST_BODY_CAP).await {
            Ok(body) => body,
            Err(e) => return Seen::Unknown(format!("reading the manifest: {e}")),
        };
        let code = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|manifest| manifest.get("exitCode").and_then(serde_json::Value::as_i64));
        match code {
            Some(code) if standing(code) => Seen::Converted(vec![(key.to_string(), body)]),
            Some(_) if modified.is_some_and(|time| time > sent) => Seen::Failed,
            Some(_) => Seen::Absent,
            None => Seen::Unknown("the manifest has no exit code".to_string()),
        }
    }
}

impl Cdn {
    /// The object at `key`: `None` when the CDN answers 404 or 403. Read up
    /// to the route's body cap, checked against its `Content-Length`, and
    /// refused when compressed ([`ab_cdn::read_answer`]).
    pub async fn object(&self, key: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let response = ab_cdn::accept_identity(self.client.get(format!("{}/{key}", self.base)))
            .timeout(ab_cdn::UPSTREAM_TIMEOUT)
            .send()
            .await
            .with_context(|| format!("reading {key} from the asset-bundle results"))?;
        match ab_cdn::read_answer(response, key).await? {
            ab_cdn::Upstream::Found(body) => Ok(Some(body)),
            ab_cdn::Upstream::Gone | ab_cdn::Upstream::Unconfigured => Ok(None),
        }
    }

    /// Stores `entity`'s manifests at `keys` in `manifests`, each after the
    /// files it lists are published into `published`, read from this CDN, one
    /// entity at a time. `held` is asked once the entity's turn comes and
    /// again right before each manifest's write; an entity the node no
    /// longer holds, or whose holding cannot be read, is skipped. Each
    /// manifest is read again after its row's generation, and `denied` is
    /// asked around each file's publication and right before the manifest's
    /// write. A manifest that lists
    /// no files, or whose files cannot all be had, is left unstored; each
    /// outcome is logged, and nothing is retried. The work after the turn is
    /// cut at [`PUBLICATION_DEADLINE`]; a ledger write already started
    /// finishes in its own task.
    pub async fn publish<H, HFut>(
        &self,
        published: &PublishedStore,
        manifests: &dyn Manifests,
        entity: &str,
        keys: Vec<String>,
        held: H,
        denied: impl Fn(&str) -> bool,
    ) where
        H: Fn() -> HFut,
        HFut: std::future::Future<Output = anyhow::Result<bool>>,
    {
        let Ok(_turn) = self.publications.acquire().await else {
            return;
        };
        let work = self.publish_held(published, manifests, entity, keys, held, denied);
        if tokio::time::timeout(self.publication_deadline, work)
            .await
            .is_err()
        {
            tracing::warn!(
                entity,
                deadline_secs = self.publication_deadline.as_secs(),
                "asset-bundle conversion result publication cut at its deadline"
            );
        }
    }

    async fn publish_held<H, HFut>(
        &self,
        published: &PublishedStore,
        manifests: &dyn Manifests,
        entity: &str,
        keys: Vec<String>,
        held: H,
        denied: impl Fn(&str) -> bool,
    ) where
        H: Fn() -> HFut,
        HFut: std::future::Future<Output = anyhow::Result<bool>>,
    {
        match held().await {
            Ok(true) => {}
            Ok(false) => {
                tracing::info!(
                    entity,
                    "asset-bundle conversion result not published: the entity is no longer held"
                );
                return;
            }
            Err(e) => {
                tracing::warn!(
                    entity,
                    error = %format!("{e:#}"),
                    "asset-bundle conversion result not published: holding unknown"
                );
                return;
            }
        }
        for key in keys {
            let read = match manifests.generation(&key).await {
                Ok(read) => read,
                Err(e) => {
                    tracing::warn!(key, error = %format!("{e:#}"), "publishing an asset-bundle conversion result failed");
                    continue;
                }
            };
            let body = match self.object(&key).await {
                Ok(Some(body)) => body,
                Ok(None) => {
                    tracing::info!(
                        key,
                        "asset-bundle conversion result gone before its publication"
                    );
                    continue;
                }
                Err(e) => {
                    tracing::warn!(key, error = %format!("{e:#}"), "publishing an asset-bundle conversion result failed");
                    continue;
                }
            };
            let fetch = |rel: String| async move { self.object(&rel).await };
            let refreshed = ab_cdn::refresh_manifest(
                published, manifests, &key, &body, read, fetch, &denied, &held,
            );
            match refreshed.await {
                Ok(Ok(())) => tracing::info!(key, "published an asset-bundle conversion result"),
                Ok(Err(reason)) => {
                    tracing::debug!(key, reason, "asset-bundle conversion result not published")
                }
                Err(e) => tracing::warn!(
                    key,
                    error = %format!("{e:#}"),
                    "publishing an asset-bundle conversion result failed"
                ),
            }
        }
    }
}

/// Reads and drops a small, capped part of an answer that is not used.
async fn drain(response: reqwest::Response) {
    let _ = http::read_body_capped(response, DRAIN_CAP).await;
}

#[cfg(test)]
pub(super) mod fake {
    use std::collections::HashMap;
    use std::sync::Arc;

    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use parking_lot::Mutex;

    /// What the stand-in serves for one key: status, body and `Last-Modified`.
    type Object = (u16, String, Option<String>);

    /// A local stand-in for the CDN: serves `manifest/<name>` from a table
    /// (status and body), 404 for what it does not hold, counting requests.
    #[derive(Clone, Default)]
    pub struct Fake {
        pub origin: String,
        objects: Arc<Mutex<HashMap<String, Object>>>,
        hits: Arc<Mutex<Vec<String>>>,
        fallback: Arc<Mutex<u16>>,
        delays: Arc<Mutex<HashMap<String, std::time::Duration>>>,
        encodings: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        pub async fn start() -> Self {
            let fake = Self {
                fallback: Arc::new(Mutex::new(404)),
                ..Self::default()
            };
            let app = axum::Router::new()
                .route("/manifest/{name}", axum::routing::get(serve))
                .route("/v1/{*rest}", axum::routing::get(serve_object))
                .with_state(fake.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self { origin, ..fake }
        }

        /// Serves a manifest with `exit_code` for `entity_id` on `platform`.
        pub fn publish(&self, entity_id: &str, platform: &str, exit_code: i64) {
            self.answer(
                entity_id,
                platform,
                200,
                &serde_json::json!({ "version": "v1", "files": [], "exitCode": exit_code })
                    .to_string(),
            );
        }

        /// Serves a standing manifest for `entity_id` on `platform` listing `files`, and
        /// each file under the scene lane, `v1/assets/<name>`.
        pub fn publish_listing(&self, entity_id: &str, platform: &str, files: &[(&str, &str)]) {
            let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
            self.answer(
                entity_id,
                platform,
                200,
                &serde_json::json!({ "version": "v1", "files": names, "exitCode": 0 }).to_string(),
            );
            for (name, body) in files {
                self.objects.lock().insert(
                    format!("v1/assets/{name}"),
                    (200, (*body).to_string(), None),
                );
            }
        }

        pub fn answer(&self, entity_id: &str, platform: &str, status: u16, body: &str) {
            self.objects.lock().insert(
                format!("{entity_id}_{platform}.json"),
                (status, body.to_string(), None),
            );
        }

        /// Serves a manifest with `exit_code` and the `Last-Modified` header `modified`.
        pub fn publish_modified(
            &self,
            entity_id: &str,
            platform: &str,
            exit_code: i64,
            modified: &str,
        ) {
            self.objects.lock().insert(
                format!("{entity_id}_{platform}.json"),
                (
                    200,
                    serde_json::json!({ "version": "v1", "files": [], "exitCode": exit_code })
                        .to_string(),
                    Some(modified.to_string()),
                ),
            );
        }

        /// The status for every object not set with [`Fake::answer`].
        pub fn fall_back_to(&self, status: u16) {
            *self.fallback.lock() = status;
        }

        pub fn hits(&self) -> usize {
            self.hits.lock().len()
        }

        /// The requests for `name` (a manifest's `<entity>_<platform>.json` or an
        /// object's full key).
        pub fn hits_of(&self, name: &str) -> usize {
            self.hits.lock().iter().filter(|hit| *hit == name).count()
        }

        /// The `Accept-Encoding` of every request, in order (empty when absent).
        pub fn accepted_encodings(&self) -> Vec<String> {
            self.encodings.lock().clone()
        }

        /// Answers `name` only after `delay`.
        pub fn delay(&self, name: &str, delay: std::time::Duration) {
            self.delays.lock().insert(name.to_string(), delay);
        }

        /// Serves the object at the full key `key` (`v1/assets/<name>`).
        pub fn object(&self, key: &str, status: u16, body: &str) {
            self.objects
                .lock()
                .insert(key.to_string(), (status, body.to_string(), None));
        }
    }

    async fn serve_object(
        State(fake): State<Fake>,
        Path(rest): Path<String>,
        request: HeaderMap,
    ) -> (StatusCode, HeaderMap, String) {
        serve(State(fake), Path(format!("v1/{rest}")), request).await
    }

    async fn serve(
        State(fake): State<Fake>,
        Path(name): Path<String>,
        request: HeaderMap,
    ) -> (StatusCode, HeaderMap, String) {
        fake.hits.lock().push(name.clone());
        let encoding = request
            .get(axum::http::header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        fake.encodings.lock().push(encoding);
        let delay = fake.delays.lock().get(&name).copied();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        let held = fake.objects.lock().get(&name).cloned();
        let (status, body, modified) = held.unwrap_or((*fake.fallback.lock(), String::new(), None));
        let mut headers = HeaderMap::new();
        if let Some(value) = modified.and_then(|text| HeaderValue::from_str(&text).ok()) {
            headers.insert(axum::http::header::LAST_MODIFIED, value);
        }
        (StatusCode::from_u16(status).unwrap(), headers, body)
    }
}
