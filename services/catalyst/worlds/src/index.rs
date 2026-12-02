use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::SecondsFormat;
use serde::Serialize;
use serde_json::Value;

use super::SharedState;
use super::queries::{self, WorldScene};
use crate::content::errors::{AppError, AppResult};
use crate::core::http::{QueryPairs, js_parse_int, query_param};
use crate::shared::cache::TtlMap;

const MAX_INDEX_LIMIT: i64 = 10_000;
/// The whole index is one wide scan; pages are served from a short memo with an ETag.
const INDEX_MEMO_TTL: Duration = Duration::from_secs(30);
const INDEX_MEMO_PAGES: usize = 256;

struct IndexPage {
    revision: i64,
    body: bytes::Bytes,
    etag: HeaderValue,
}

pub struct IndexState {
    pages: TtlMap<(i64, i64), Arc<IndexPage>>,
    revision: std::sync::atomic::AtomicI64,
}

impl Default for IndexState {
    fn default() -> Self {
        Self {
            pages: TtlMap::bounded(INDEX_MEMO_TTL, INDEX_MEMO_PAGES),
            revision: std::sync::atomic::AtomicI64::new(0),
        }
    }
}

async fn load_page(state: &SharedState, limit: i64, offset: i64) -> AppResult<Arc<IndexPage>> {
    let revision = state
        .index
        .revision
        .load(std::sync::atomic::Ordering::Acquire);
    let index = build_index(state, limit, offset).await?;
    let body = serde_json::to_vec(&index)
        .map_err(|e| AppError::Internal(format!("serialize index: {e}")))?;
    let page = Arc::new(IndexPage {
        revision,
        etag: etag_for(&body),
        body: body.into(),
    });
    Ok(page)
}

pub(crate) fn spawn_reload(state: &SharedState, jobs: &crate::jobs::Jobs) {
    let state = state.clone();
    jobs.spawn_periodic(
        "world-index-reload",
        crate::jobs::PeriodicCfg::every(Duration::from_secs(5)).after_first_interval(),
        move |_ctx| {
            let state = state.clone();
            async move { reload_revision(&state.index, &state.pool).await }
        },
    );
}

async fn reload_revision(index: &IndexState, pool: &sqlx::PgPool) -> anyhow::Result<()> {
    let revision: i64 = tokio::time::timeout(
        Duration::from_secs(5),
        sqlx::query_scalar(
            "SELECT COALESCE((SELECT revision FROM worlds.index_revision WHERE singleton), 0)",
        )
        .fetch_one(pool),
    )
    .await??;
    index
        .revision
        .store(revision, std::sync::atomic::Ordering::Release);
    Ok(())
}

fn etag_for(body: &[u8]) -> HeaderValue {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut h);
    HeaderValue::from_str(&format!("\"{:016x}\"", h.finish())).expect("hex etag")
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "worlds/"))]
pub struct IndexSceneSummary {
    pub id: String,
    /// `display.title || ''`, as upstream's indexer.
    pub title: String,
    pub description: String,
    /// Absent when the scene names no thumbnail file in its content.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub thumbnail: Option<String>,
    pub pointers: Vec<String>,
    /// Absent when the metadata has no such key; an explicit `null` is kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "string | null"))]
    pub runtime_version: Option<Value>,
    /// `entity.timestamp || Date.now()`: the page's build time when missing or 0.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub timestamp: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "worlds/"))]
pub struct WorldIndexEntry {
    pub name: String,
    pub scenes: Vec<IndexSceneSummary>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "worlds/"))]
pub struct IndexResponse {
    pub data: Vec<WorldIndexEntry>,
    pub last_updated: String,
}

/// GET /index: every unblocked world with scenes, name order, paged by
/// `limit`/`offset`. The protocol a downstream worlds mirror reads.
pub async fn get_index(
    State(state): State<SharedState>,
    Query(q): Query<QueryPairs>,
    headers: HeaderMap,
) -> AppResult<Response> {
    // `searchParams.get`: the first of a repeated key. Unparsable values fall
    // back to the defaults, like the old `parseInt`.
    let (limit, offset) = bound_index_params(
        query_param(&q, "limit").and_then(js_parse_int),
        query_param(&q, "offset").and_then(js_parse_int),
    );
    let page = match state
        .index
        .pages
        .get_fresh(&(limit, offset))
        .filter(|page| {
            page.revision
                == state
                    .index
                    .revision
                    .load(std::sync::atomic::Ordering::Acquire)
        }) {
        Some(hit) => hit,
        None => {
            let refreshed = tokio::time::timeout(
                Duration::from_secs(5),
                state.index.pages.get_or_fetch_if(
                    (limit, offset),
                    |page| {
                        page.revision
                            == state
                                .index
                                .revision
                                .load(std::sync::atomic::Ordering::Acquire)
                    },
                    || load_page(&state, limit, offset),
                ),
            )
            .await
            .unwrap_or_else(|_| Err(AppError::Internal("world index refresh timed out".into())));
            match refreshed {
                Ok(page) => page,
                Err(error) => state.index.pages.get_stale(&(limit, offset)).ok_or(error)?,
            }
        }
    };
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|v| v == page.etag)
    {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, page.etag.clone())],
        )
            .into_response());
    }
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::ETAG, page.etag.clone()),
        ],
        page.body.clone(),
    )
        .into_response())
}

async fn build_index(state: &SharedState, limit: i64, offset: i64) -> AppResult<IndexResponse> {
    let base_url = state.settings.content_server_url();
    let banned = state.names.snapshot(&state.pool).await.banned_names();
    let scenes = queries::list_index_scenes(&state.pool, limit, offset, &banned).await?;
    let now = chrono::Utc::now();

    let mut data: Vec<WorldIndexEntry> = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_scenes: Vec<IndexSceneSummary> = Vec::new();
    for (world_name, scene) in scenes {
        if cur_name.as_deref() != Some(world_name.as_str()) {
            if let Some(name) = cur_name.take() {
                data.push(WorldIndexEntry {
                    name,
                    scenes: std::mem::take(&mut cur_scenes),
                });
            }
            cur_name = Some(world_name);
        }
        cur_scenes.push(scene_summary(&scene, &base_url, now.timestamp_millis()));
    }
    if let Some(name) = cur_name.take() {
        data.push(WorldIndexEntry {
            name,
            scenes: cur_scenes,
        });
    }
    Ok(IndexResponse {
        data,
        last_updated: now.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

fn bound_index_params(limit: Option<i64>, offset: Option<i64>) -> (i64, i64) {
    let limit = limit
        .filter(|&l| l > 0)
        .map(|l| l.min(MAX_INDEX_LIMIT))
        .unwrap_or(MAX_INDEX_LIMIT);
    let offset = offset.filter(|&o| o >= 0).unwrap_or(0);
    (limit, offset)
}

fn scene_summary(scene: &WorldScene, base_url: &str, now_ms: i64) -> IndexSceneSummary {
    let display = scene.entity.get("metadata").and_then(|m| m.get("display"));
    let text = |key: &str| {
        display
            .and_then(|d| d.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let (title, description) = (text("title"), text("description"));
    let thumbnail = display
        .and_then(|d| d.get("navmapThumbnail"))
        .and_then(Value::as_str)
        .and_then(|file| content_file_hash(&scene.entity, file))
        .map(|hash| format!("{base_url}/contents/{hash}"));
    let timestamp = crate::core::store::entity_timestamp_ms(&scene.entity)
        .filter(|&t| t != 0)
        .unwrap_or(now_ms);
    // `entity.metadata?.runtimeVersion`: absent when the key is, an explicit `null` kept.
    let runtime_version = scene
        .entity
        .get("metadata")
        .and_then(|m| m.get("runtimeVersion"))
        .cloned();
    IndexSceneSummary {
        id: scene.entity_id.clone(),
        title,
        description,
        thumbnail,
        pointers: scene.parcels.clone(),
        runtime_version,
        timestamp,
    }
}

/// The hash of the entity's content file named `file`: the first content
/// entry with that name, as `entity.content.find(c => c.file === file).hash`.
pub(crate) fn content_file_hash<'a>(entity: &'a Value, file: &str) -> Option<&'a str> {
    entity
        .get("content")?
        .as_array()?
        .iter()
        .find(|c| c.get("file").and_then(Value::as_str) == Some(file))?
        .get("hash")?
        .as_str()
}

#[cfg(test)]
mod tests {
    use super::{MAX_INDEX_LIMIT, bound_index_params, scene_summary};
    use crate::queries::WorldScene;
    use serde_json::json;

    #[tokio::test]
    async fn index_revision_preserves_hot_hits_and_old_page_fallback() {
        let Some(writer) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let reader = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*writer.connect_options()).clone())
            .await
            .unwrap();
        let dir =
            std::env::temp_dir().join(format!("catalyst-index-revision-{}", uuid::Uuid::new_v4()));
        let state = std::sync::Arc::new(crate::WorldsState::new(
            reader.clone(),
            std::sync::Arc::new(catalyst_storage::Storage::from_config(&dir).await.unwrap()),
            crate::Settings::for_tests("https://worlds.example.org"),
            None,
            crate::http::Outbound::for_tests(),
        ));
        let old = std::sync::Arc::new(super::IndexPage {
            revision: 0,
            body: bytes::Bytes::from_static(b"old-page"),
            etag: super::etag_for(b"old-page"),
        });
        state
            .index
            .pages
            .insert((super::MAX_INDEX_LIMIT, 0), old.clone());
        let held = reader.acquire().await.unwrap();
        let response = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            super::get_index(
                axum::extract::State(state.clone()),
                axum::extract::Query(vec![]),
                axum::http::HeaderMap::new(),
            ),
        )
        .await
        .expect("hot index must not acquire SQL")
        .unwrap();
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 100)
                .await
                .unwrap(),
            "old-page"
        );
        drop(held);
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES ('index-revision.dcl.eth')")
            .execute(&writer)
            .await
            .unwrap();
        super::reload_revision(&state.index, &reader).await.unwrap();
        assert_ne!(
            state
                .index
                .revision
                .load(std::sync::atomic::Ordering::Acquire),
            old.revision
        );
        // The probe marks pages; it does not scan/rebuild unused catalogue pages.
        assert!(std::sync::Arc::ptr_eq(
            &state
                .index
                .pages
                .get_stale(&(super::MAX_INDEX_LIMIT, 0))
                .unwrap(),
            &old
        ));
        reader.close().await;
        assert!(super::reload_revision(&state.index, &reader).await.is_err());
        let response = super::get_index(
            axum::extract::State(state),
            axum::extract::Query(vec![]),
            axum::http::HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 100)
                .await
                .unwrap(),
            "old-page"
        );
        writer.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn index_statement_deadline_releases_a_single_connection_pool() {
        let Some(writer) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let reader = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*writer.connect_options()).clone())
            .await
            .unwrap();
        let mut lock = writer.begin().await.unwrap();
        sqlx::query("LOCK TABLE worlds.world_scenes IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            crate::queries::list_index_scenes(&reader, 1, 0, &[]),
        )
        .await
        .expect("server cancels before request deadline");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("statement timeout")
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            sqlx::query("SELECT 1").execute(&reader),
        )
        .await
        .expect("cancelled statement releases the pool connection")
        .unwrap();
        lock.rollback().await.unwrap();
        reader.close().await;
        writer.close().await;
    }

    #[test]
    fn scene_summary_includes_runtime_version_from_metadata() {
        let scene = WorldScene {
            entity_id: "bafy-scene".into(),
            entity: json!({
                "timestamp": 111,
                "metadata": { "runtimeVersion": "7", "display": { "title": "Hello" } }
            }),
            parcels: vec!["0,0".into()],
            deployer: "0xowner".into(),
            mirror_source: None,
        };
        let body =
            serde_json::to_value(scene_summary(&scene, "https://worlds.example", 5)).unwrap();
        assert_eq!(body["runtimeVersion"], json!("7"));
        assert_eq!(body["title"], json!("Hello"));
        assert_eq!(body["id"], json!("bafy-scene"));
    }

    /// `worlds-indexer.ts`: `title`/`description` `''`, `thumbnail` and `runtimeVersion` left
    /// out, `timestamp` `Date.now()` (`test/integration/index-handler.spec.ts:86`).
    #[test]
    fn scene_summary_fills_missing_fields_as_upstream() {
        let scene = WorldScene {
            entity_id: "s".into(),
            entity: json!({ "timestamp": 0, "metadata": { "display": {} } }),
            parcels: vec![],
            deployer: "0xowner".into(),
            mirror_source: None,
        };
        let body = serde_json::to_value(scene_summary(&scene, "https://x", 1234)).unwrap();
        assert_eq!(
            body,
            json!({ "id": "s", "title": "", "description": "", "pointers": [], "timestamp": 1234 })
        );
    }

    /// `runtimeVersion: entity.metadata?.runtimeVersion`: a stored `null` is
    /// serialized, only a missing key is left out.
    #[test]
    fn scene_summary_keeps_an_explicit_null_runtime_version() {
        let scene = WorldScene {
            entity_id: "s".into(),
            entity: json!({ "timestamp": 9, "metadata": { "runtimeVersion": null } }),
            parcels: vec![],
            deployer: "0xowner".into(),
            mirror_source: None,
        };
        let body = serde_json::to_value(scene_summary(&scene, "https://x", 1)).unwrap();
        assert_eq!(body.get("runtimeVersion"), Some(&serde_json::Value::Null));
    }

    #[test]
    fn scene_summary_links_the_thumbnail_under_the_given_base() {
        let scene = WorldScene {
            entity_id: "s".into(),
            entity: json!({
                "timestamp": 7,
                "content": [{ "file": "t.png", "hash": "bafkreithumb" }],
                "metadata": { "display": { "navmapThumbnail": "t.png" } }
            }),
            parcels: vec![],
            deployer: "0xowner".into(),
            mirror_source: None,
        };
        let body = serde_json::to_value(scene_summary(&scene, "https://x/wcs", 1)).unwrap();
        assert_eq!(
            body["thumbnail"],
            json!("https://x/wcs/contents/bafkreithumb")
        );
        assert_eq!(body["timestamp"], json!(7));
    }

    #[test]
    fn index_params_default_when_absent() {
        assert_eq!(bound_index_params(None, None), (MAX_INDEX_LIMIT, 0));
    }

    #[test]
    fn index_limit_clamps_at_max() {
        assert_eq!(bound_index_params(Some(1_000_000), None).0, MAX_INDEX_LIMIT);
        assert_eq!(
            bound_index_params(Some(MAX_INDEX_LIMIT + 1), None).0,
            MAX_INDEX_LIMIT
        );
        assert_eq!(
            bound_index_params(Some(MAX_INDEX_LIMIT), None).0,
            MAX_INDEX_LIMIT
        );
        assert_eq!(bound_index_params(Some(50), None).0, 50);
        assert_eq!(bound_index_params(Some(0), None).0, MAX_INDEX_LIMIT);
        assert_eq!(bound_index_params(Some(-5), None).0, MAX_INDEX_LIMIT);
    }

    #[test]
    fn index_offset_parses_and_defaults() {
        assert_eq!(bound_index_params(None, Some(25)).1, 25);
        assert_eq!(bound_index_params(None, Some(0)).1, 0);
        assert_eq!(bound_index_params(None, Some(-1)).1, 0);
        assert_eq!(bound_index_params(None, Some(i64::MIN)).1, 0);
        assert_eq!(bound_index_params(Some(10), Some(20)), (10, 20));
    }
}
