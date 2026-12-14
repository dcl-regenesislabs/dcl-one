//! `GET /world-manifest.json`: the genesis `WorldManifest.json` explorers
//! resolve for every realm that is not decentraland.org itself (its
//! `occupied` set drives genesis terrain generation and gates scene loading;
//! the web client's fetch shim rewrites
//! `places-dcf8abb.s3.amazonaws.com/WorldManifest.json` to this path).
//!
//! One document is held: its bytes in the ONE blob store, keyed by the
//! one-row `explore.world_manifest`, loaded by every process. Which job
//! writes that row follows `WORLD_MANIFEST_UPSTREAM_URL`
//! ([`super::Settings::world_manifest_copied`]):
//!
//! - **Unset**: the node computes the manifest from its own active scenes
//!   and road list ([`native`]) and serves it for revalidation on every use.
//! - **Set** (the mirror posture): the `world-manifest` pass (a periodic
//!   job, daily by default, with the explorer mirrors) copies the document
//!   verbatim from decentraland's places pipeline, sending the held copy's
//!   validators, and it is served for a day (the old `expires 1d`). A body
//!   that is not a JSON object whose `occupied`, `roads` and `empty` are
//!   arrays (or absent), or that has no occupied parcel, never replaces the
//!   held copy (explorers treat `occupied` as the whole city). The computed
//!   manifest is then only compared with the copy ([`native`]).
//!
//! While no document is held the route answers the unavailable envelope.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use chrono::NaiveDateTime;
use parking_lot::RwLock;
use serde_json::Value;
use sqlx::PgPool;

use super::Shared;
use super::mirror::{self, Conditional};
use crate::jobs::JobContext;
use crate::storage::Storage;

pub mod native;
pub mod universe;

pub const MIRROR: &str = "world-manifest";
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(24 * 3600);

const BODY_CAP: usize = 32 << 20;
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_AGE_SECS: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub occupied: i32,
    pub roads: i32,
    pub empty: i32,
}

/// The old jq gate: an object whose three lists are arrays or absent, with
/// at least one occupied parcel.
pub fn validate(body: &[u8]) -> anyhow::Result<Counts> {
    let doc: Value = serde_json::from_slice(body).context("manifest is not JSON")?;
    let obj = doc
        .as_object()
        .context("manifest is not a JSON object with occupied/roads/empty arrays")?;
    let len = |key: &str| -> anyhow::Result<i32> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(0),
            Some(Value::Array(a)) => Ok(i32::try_from(a.len()).unwrap_or(i32::MAX)),
            Some(_) => anyhow::bail!("manifest `{key}` is not an array"),
        }
    };
    let counts = Counts {
        occupied: len("occupied")?,
        roads: len("roads")?,
        empty: len("empty")?,
    };
    anyhow::ensure!(
        counts.occupied > 0,
        "manifest has no occupied parcels; refusing to publish"
    );
    Ok(counts)
}

pub struct Held {
    pub body: Bytes,
    pub cid: String,
    pub counts: Counts,
    pub fetched_at: NaiveDateTime,
}

#[derive(Default)]
pub struct WorldManifestState {
    current: RwLock<Option<Arc<Held>>>,
    reload: tokio::sync::Mutex<()>,
}

/// A known replacement must not leave the previous document current on error
/// or cancellation. Successful reads install their bytes before disarming this.
struct PendingReplacement<'a>(Option<&'a WorldManifestState>);

impl Drop for PendingReplacement<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.0 {
            *state.current.write() = None;
        }
    }
}

impl WorldManifestState {
    pub fn snapshot(&self) -> Option<Arc<Held>> {
        self.current.read().clone()
    }

    fn set(&self, held: Held) {
        *self.current.write() = Some(Arc::new(held));
    }

    /// The persisted copy, if a pass ever stored one and the store still
    /// holds its bytes (a lost blob is refetched unconditionally by the next pass).
    pub async fn load(&self, pool: &PgPool, storage: &Storage) -> anyhow::Result<()> {
        let _reload = self.reload.lock().await;
        let row: Option<(String, i32, i32, i32, NaiveDateTime)> = sqlx::query_as(
            "SELECT blob_cid, occupied_count, roads_count, empty_count, fetched_at FROM explore.world_manifest WHERE id = 1",
        )
        .fetch_optional(pool)
        .await
        .context("reading explore.world_manifest")?;
        let Some((cid, occupied, roads, empty, fetched_at)) = row else {
            *self.current.write() = None;
            return Ok(());
        };
        let counts = Counts {
            occupied,
            roads,
            empty,
        };
        if let Some(held) = self.snapshot().filter(|held| held.cid == cid) {
            if held.fetched_at != fetched_at || held.counts != counts {
                self.set(Held {
                    body: held.body.clone(),
                    cid,
                    counts,
                    fetched_at,
                });
            }
            return Ok(());
        }
        // Keep serving during the read, then atomically install the replacement.
        // Failed or cancelled reads clear the superseded document.
        let mut replacement = PendingReplacement(Some(self));
        match storage
            .retrieve(&cid)
            .await
            .context("reading the world manifest blob")?
        {
            Some(body) => self.set(Held {
                body,
                cid,
                counts,
                fetched_at,
            }),
            None => anyhow::bail!("world manifest blob {cid} is unavailable"),
        }
        replacement.0 = None;
        Ok(())
    }
}

/// One pass: a conditional GET against the held copy's validators.
pub async fn run_pass(state: &Shared, ctx: &JobContext) -> anyhow::Result<()> {
    mirror::run(&state.pool, MIRROR, ctx, || async {
        let counts = pass_body(state).await?;
        Ok(mirror::PassOutcome {
            items: counts.occupied as i64,
            cursor: state.world_manifest.snapshot().map(|h| h.cid.clone()),
        })
    })
    .await
}

/// etag, last_modified, occupied, roads, empty.
type HeldValidators = (Option<String>, Option<String>, i32, i32, i32);

pub async fn pass_body(state: &Shared) -> anyhow::Result<Counts> {
    let url = state.settings.world_manifest_upstream.clone();
    let row: Option<HeldValidators> =
        sqlx::query_as("SELECT etag, last_modified, occupied_count, roads_count, empty_count FROM explore.world_manifest WHERE id = 1")
            .fetch_optional(&state.pool)
            .await
            .context("reading explore.world_manifest")?;
    let held = state.world_manifest.snapshot();
    let (etag, last_modified) = match (&row, &held) {
        (Some((etag, last_modified, ..)), Some(_)) => (etag.clone(), last_modified.clone()),
        _ => (None, None),
    };
    match mirror::fetch_conditional(
        &state.http,
        &state.settings,
        &url,
        etag.as_deref(),
        last_modified.as_deref(),
        BODY_CAP,
        FETCH_TIMEOUT,
        mirror::Reach::Public,
    )
    .await?
    {
        Conditional::NotModified => {
            let (_, _, occupied, roads, empty) = row.context("304 without a held manifest")?;
            sqlx::query("UPDATE explore.world_manifest SET checked_at = timezone('UTC', now()) WHERE id = 1")
                .execute(&state.pool)
                .await
                .context("restamping explore.world_manifest")?;
            Ok(Counts {
                occupied,
                roads,
                empty,
            })
        }
        Conditional::Missing(status) => anyhow::bail!(
            "{} answered {status}; keeping the held copy",
            mirror::shown(&url)
        ),
        Conditional::Fetched {
            body,
            etag,
            last_modified,
            ..
        } => {
            let body = Bytes::from(body);
            let (counts, cid) = {
                let body = body.clone();
                tokio::task::spawn_blocking(move || {
                    (validate(&body), crate::auth::hash::hash_bytes_v1(&body))
                })
                .await
                .context("manifest verify task")?
            };
            let counts = counts.with_context(|| mirror::shown(&url))?;
            let storage = &state.content.storage;
            if !storage
                .exist(&cid)
                .await
                .context("probing the manifest blob")?
            {
                storage
                    .store(&cid, body.clone())
                    .await
                    .context("storing the manifest blob")?;
            }
            let (_fetched_at,): (NaiveDateTime,) = sqlx::query_as(
                "INSERT INTO explore.world_manifest
                     (id, blob_cid, byte_size, occupied_count, roads_count, empty_count, etag, last_modified, fetched_at, checked_at)
                 VALUES (1, $1, $2, $3, $4, $5, $6, $7, timezone('UTC', now()), timezone('UTC', now()))
                 ON CONFLICT (id) DO UPDATE
                 SET blob_cid = EXCLUDED.blob_cid, byte_size = EXCLUDED.byte_size,
                     occupied_count = EXCLUDED.occupied_count, roads_count = EXCLUDED.roads_count,
                     empty_count = EXCLUDED.empty_count, etag = EXCLUDED.etag,
                     last_modified = EXCLUDED.last_modified, fetched_at = EXCLUDED.fetched_at,
                     checked_at = EXCLUDED.checked_at
                 RETURNING fetched_at",
            )
            .bind(&cid)
            .bind(crate::casts::len_i64(body.len()))
            .bind(counts.occupied)
            .bind(counts.roads)
            .bind(counts.empty)
            .bind(etag)
            .bind(last_modified)
            .fetch_one(&state.pool)
            .await
            .context("recording explore.world_manifest")?;
            tracing::info!(
                occupied = counts.occupied,
                roads = counts.roads,
                empty = counts.empty,
                bytes = body.len(),
                "world-manifest.json mirrored"
            );
            state.world_manifest.load(&state.pool, storage).await?;
            Ok(counts)
        }
    }
}

fn http_date(t: chrono::DateTime<chrono::Utc>) -> String {
    t.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// `GET /world-manifest.json`: the held bytes, the blob id as the ETag. A
/// copy is served `max-age` one day (the old `expires 1d`): it is fetched
/// once a day. A computed manifest follows deployments within minutes, so it
/// is served `no-cache`: a client asks before every use and an unchanged one
/// costs a 304 with no body. A `max-age`, however short, would hide a parcel
/// that just became occupied from a client that gates scene loading on the
/// list (the places server uploads its own `no-store, no-cache`).
pub async fn get(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let copied = state.settings.world_manifest_copied();
    let Some(held) = state.world_manifest.snapshot() else {
        return if copied {
            super::unavailable(
                MIRROR,
                Some("EXPLORER_MIRRORS_ENABLED"),
                "the world manifest has not been mirrored yet (the world-manifest pass runs with the explorer mirrors)",
            )
        } else {
            super::unavailable(
                MIRROR,
                None,
                "the world manifest has not been computed yet: this node computes it from its active Genesis \
                 scenes once it holds them all, and holds none while no Genesis scene is active",
            )
        };
    };
    let etag = format!("\"{}\"", held.cid);
    let now = chrono::Utc::now();
    // Compared weakly: a CDN that compresses on the fly weakens the tag, and
    // `no-cache` costs a full body on every revalidation without the 304.
    let mut resp = if super::map::http_cache::if_none_match(&headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut r = Response::new(axum::body::Body::from(held.body.clone()));
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        r
    };
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    if let Ok(v) = HeaderValue::from_str(&http_date(held.fetched_at.and_utc())) {
        h.insert(header::LAST_MODIFIED, v);
    }
    if !copied {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return resp;
    }
    if let Ok(v) = HeaderValue::from_str(&http_date(now + chrono::Duration::seconds(MAX_AGE_SECS)))
    {
        h.insert(header::EXPIRES, v);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("max-age=86400"),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_is_the_old_jq_rule() {
        assert_eq!(
            validate(br#"{"occupied":[[0,0],[1,0]],"roads":[[2,0]],"empty":[]}"#).unwrap(),
            Counts {
                occupied: 2,
                roads: 1,
                empty: 0
            }
        );
        assert_eq!(
            validate(br#"{"occupied":[[0,0]]}"#).unwrap(),
            Counts {
                occupied: 1,
                roads: 0,
                empty: 0
            },
            "absent lists count as empty"
        );
        assert_eq!(
            validate(br#"{"occupied":[[0,0]],"roads":null}"#)
                .unwrap()
                .roads,
            0
        );
        for bad in [
            &br#"{"occupied":[],"roads":[[1,1]]}"#[..],
            br#"{"roads":[[1,1]]}"#,
            br#"[[0,0]]"#,
            br#"{"occupied":"0,0"}"#,
            br#"{"occupied":[[0,0]],"empty":{}}"#,
            b"not json",
            br#"{"occupied":[[0,0]"#,
        ] {
            assert!(validate(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn http_dates_are_imf_fixdate() {
        let t = chrono::DateTime::parse_from_rfc3339("2026-09-25T11:57:32Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(http_date(t), "Fri, 25 Sep 2026 11:57:32 GMT");
    }
}
