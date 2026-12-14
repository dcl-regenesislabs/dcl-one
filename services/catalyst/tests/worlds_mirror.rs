//! The worlds mirror against an in-process upstream (`/index`,
//! `/world/{name}/about`, `/world/{name}/scenes`, `/world/{name}/settings`,
//! `/world/{name}/permissions`, `/contents/{hash}`) on a scratch database and a
//! temp blob store: a complete
//! pass with its marker, the read routes over the mirrored rows, an unchanged
//! pass making no /about calls, a local publish refused (never overwritten,
//! also when it lands mid-download), a world unlisted upstream retired, an
//! interrupted pass resumed from its persisted cursor, the loop/hash guards,
//! and the deploy times, signed chains, world settings, thumbnails and access
//! setting a pass copies, also for a world whose scenes are all held.
//! Needs CATALYST_TEST_DATABASE_URL; skipped without it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use alloy::signers::{Signer, local::PrivateKeySigner};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use catalyst::auth::hash::hash_bytes_v1;
use catalyst::jobs::{JobContext, Jobs};
use catalyst::storage::Storage;
use catalyst::worlds::core::{CoreState, Settings as CoreSettings};
use catalyst::worlds::mirror::{MirrorSettings, run_pass};
use catalyst::worlds::policy::{PersonalWorldsPolicy, Policy};
use catalyst::worlds::{Settings, WorldsState, ZERO_ADDRESS};

use crate::db;

// ── the fake upstream ──────────────────────────────────────────────────────

struct Scene {
    id: String,
    entity: Value,
    /// What `/scenes` lists for the deployment: `createdAt`/`updatedAt` (left out when `None`;
    /// the listing pages by `createdAt`), `deploymentAuthChain`, `deployer` and `size`.
    created_at: Option<String>,
    updated_at: Option<String>,
    chain: Value,
    deployer: Option<String>,
    size: String,
}

impl Scene {
    /// Listed with no times, an empty chain, no deployer and size `"0"`.
    fn new(id: String, entity: Value) -> Self {
        Self {
            id,
            entity,
            created_at: None,
            updated_at: None,
            chain: json!([]),
            deployer: None,
            size: "0".to_string(),
        }
    }
}

#[derive(Default)]
struct Upstream {
    /// name -> scenes; a world with none is not in the index.
    worlds: BTreeMap<String, Vec<Scene>>,
    blobs: HashMap<String, Vec<u8>>,
    content_calls: HashSet<String>,
    restrict_on_content: Option<(String, String)>,
    about_calls: BTreeMap<String, usize>,
    blocked_about: HashSet<String>,
    /// Scene base URL override per world (the loop-guard check).
    base_override: HashMap<String, String>,
    /// While set, /about for this world cancels `hold_token` and then waits on `hold`.
    hold_world: Option<String>,
    hold_token: Option<CancellationToken>,
    /// While set, `/scenes` answers this status instead of the listing.
    scenes_status: Option<StatusCode>,
    /// `/scenes` faults: every page from the start (a proxy that drops `offset`), a page without
    /// its `scenes`, and a scene left out of the pages and the total but listed by id (a listing
    /// that moved while it was read).
    scenes_ignore_offset: bool,
    scenes_without_rows: bool,
    scenes_hide: Option<String>,
    /// name -> the `/world/{name}/settings` body; a world without one answers 404.
    settings: HashMap<String, Value>,
    /// name -> the `/world/{name}/permissions` body; a world without one answers the default
    /// (unrestricted, no grants), as upstream does for any name.
    permissions: HashMap<String, Value>,
    /// While set, `/permissions` answers this status instead.
    permissions_status: Option<StatusCode>,
    permissions_calls: usize,
}

type Shared = Arc<Mutex<Upstream>>;

struct Fake {
    state: Shared,
    base: String,
    hold: Arc<Notify>,
}

fn blob(state: &mut Upstream, bytes: &[u8]) -> String {
    let hash = hash_bytes_v1(bytes);
    state.blobs.insert(hash.clone(), bytes.to_vec());
    hash
}

/// A scene entity whose files are real blobs on the upstream; returns the entity id.
fn add_scene(
    state: &mut Upstream,
    world: &str,
    title: &str,
    base: &str,
    files: &[(&str, &[u8])],
) -> String {
    let entity = scene_entity(state, world, title, base, files);
    push_scene(state, world, entity)
}

/// A scene entity whose files are stored as blobs on the upstream; the entity itself is not.
fn scene_entity(
    state: &mut Upstream,
    world: &str,
    title: &str,
    base: &str,
    files: &[(&str, &[u8])],
) -> Value {
    let content: Vec<Value> = files
        .iter()
        .map(|(file, bytes)| json!({"file": file, "hash": blob(state, bytes)}))
        .collect();
    json!({
        "version": "v3",
        "type": "scene",
        "pointers": [base],
        "timestamp": 1_700_000_000_000i64 + i64::try_from(state.blobs.len()).unwrap(),
        "content": content,
        "metadata": {
            "display": {"title": title, "navmapThumbnail": files.first().map(|f| f.0)},
            "scene": {"base": base, "parcels": [base]},
            "worldConfiguration": {"name": world, "skyboxConfig": {"fixedTime": 36000}},
            "runtimeVersion": "7"
        }
    })
}

/// Stores `entity` as a blob and lists it as the world's newest scene; returns its id.
fn push_scene(state: &mut Upstream, world: &str, entity: Value) -> String {
    let bytes = serde_json::to_vec(&entity).unwrap();
    let id = blob(state, &bytes);
    state
        .worlds
        .entry(world.to_string())
        .or_default()
        .push(Scene::new(id.clone(), entity));
    id
}

fn scene_mut<'a>(state: &'a mut Upstream, world: &str, id: &str) -> &'a mut Scene {
    state
        .worlds
        .get_mut(world)
        .and_then(|scenes| scenes.iter_mut().find(|sc| sc.id == id))
        .unwrap()
}

const DEPLOYER_KEY: &str = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";

fn address(key: &str) -> String {
    format!("{:#x}", key.parse::<PrivateKeySigner>().unwrap().address())
}

/// A SIGNER + ECDSA_SIGNED_ENTITY chain naming `entity_id`, signed by `key` over `signed_id`.
async fn chain(key: &str, entity_id: &str, signed_id: &str) -> Value {
    let key: PrivateKeySigner = key.parse().unwrap();
    let signature = key.sign_message(signed_id.as_bytes()).await.unwrap();
    json!([
        {"type": "SIGNER", "payload": format!("{:#x}", key.address())},
        {"type": "ECDSA_SIGNED_ENTITY", "payload": entity_id, "signature": signature.to_string()}
    ])
}

/// title, base parcel, (file, bytes) pairs.
type SceneSpec<'a> = (&'a str, &'a str, &'a [(&'a str, &'a [u8])]);

fn set_scenes(state: &mut Upstream, world: &str, scenes: &[SceneSpec]) -> Vec<String> {
    state.worlds.remove(world);
    scenes
        .iter()
        .map(|(title, base, files)| add_scene(state, world, title, base, files))
        .collect()
}

async fn fake_index(State(s): State<(Shared, String)>) -> Json<Value> {
    let st = s.0.lock();
    let data: Vec<Value> = st
        .worlds
        .iter()
        .filter(|(_, scenes)| !scenes.is_empty())
        .map(|(name, scenes)| {
            json!({"name": name, "scenes": scenes.iter().map(|sc| json!({
                "id": sc.id, "title": sc.entity["metadata"]["display"]["title"],
                "pointers": sc.entity["pointers"], "timestamp": sc.entity["timestamp"]
            })).collect::<Vec<_>>()})
        })
        .collect();
    Json(json!({"data": data, "lastUpdated": "2026-09-24T00:00:00.000Z"}))
}

async fn fake_about(
    State((s, base)): State<(Shared, String)>,
    Path(name): Path<String>,
    hold: axum::Extension<Arc<Notify>>,
) -> axum::response::Response {
    let (urns, held) = {
        let mut st = s.lock();
        *st.about_calls.entry(name.clone()).or_default() += 1;
        if st.blocked_about.contains(&name) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let Some(scenes) = st.worlds.get(&name).filter(|s| !s.is_empty()) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let content_base = st
            .base_override
            .get(&name)
            .cloned()
            .unwrap_or_else(|| format!("{base}/contents/"));
        // The newest scene only, as upstream's /about answers (the last listed on a tie).
        let urns: Vec<String> = scenes
            .iter()
            .max_by_key(|sc| sc.created_at.clone())
            .map(|sc| format!("urn:decentraland:entity:{}?=&baseUrl={content_base}", sc.id))
            .into_iter()
            .collect();
        let held = st.hold_world.as_deref() == Some(name.as_str());
        if held && let Some(token) = st.hold_token.take() {
            token.cancel();
        }
        (urns, held)
    };
    if held {
        hold.0.notified().await;
    }
    Json(json!({
        "healthy": true, "acceptingUsers": true, "spawnCoordinates": "0,0",
        "configurations": {"scenesUrn": urns, "skybox": {"fixedHour": 43200}},
        "comms": {"adapter": "fixed-adapter:signed-login:https://x/comms"}
    }))
    .into_response()
}

#[derive(serde::Deserialize)]
struct Page {
    limit: Option<usize>,
    offset: Option<usize>,
    entity_id: Option<String>,
}

/// Every scene of the world, oldest first by `createdAt` and paged, as upstream's `/scenes`
/// answers.
async fn fake_scenes(
    State((s, _)): State<(Shared, String)>,
    Path(name): Path<String>,
    axum::extract::Query(page): axum::extract::Query<Page>,
) -> axum::response::Response {
    let st = s.lock();
    if let Some(status) = st.scenes_status {
        return status.into_response();
    }
    if st.scenes_without_rows {
        return Json(json!({"total": 1})).into_response();
    }
    let mut all: Vec<&Scene> = st
        .worlds
        .get(&name)
        .into_iter()
        .flatten()
        .filter(|sc| match &page.entity_id {
            Some(wanted) => *wanted == sc.id,
            None => st.scenes_hide.as_ref() != Some(&sc.id),
        })
        .collect();
    all.sort_by_key(|sc| sc.created_at.clone());
    let offset = match st.scenes_ignore_offset {
        true => 0,
        false => page.offset.unwrap_or(0),
    };
    let scenes: Vec<Value> = all
        .iter()
        .skip(offset)
        .take(page.limit.unwrap_or(100))
        .map(|sc| {
            let mut row = json!({"worldName": name, "entityId": sc.id, "entity": sc.entity,
                   "deploymentAuthChain": sc.chain, "size": sc.size, "status": "DEPLOYED"});
            for (key, value) in [
                ("deployer", &sc.deployer),
                ("createdAt", &sc.created_at),
                ("updatedAt", &sc.updated_at),
            ] {
                if let Some(value) = value {
                    row[key] = json!(value);
                }
            }
            row
        })
        .collect();
    Json(json!({"scenes": scenes, "total": all.len()})).into_response()
}

async fn fake_settings(
    State((s, _)): State<(Shared, String)>,
    Path(name): Path<String>,
) -> axum::response::Response {
    match s.lock().settings.get(&name) {
        Some(body) => Json(body.clone()).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("World \"{name}\" not found.")})),
        )
            .into_response(),
    }
}

async fn fake_permissions(
    State((s, _)): State<(Shared, String)>,
    Path(name): Path<String>,
) -> axum::response::Response {
    let mut st = s.lock();
    st.permissions_calls += 1;
    if let Some(status) = st.permissions_status {
        return status.into_response();
    }
    let body = st.permissions.get(&name).cloned().unwrap_or_else(|| {
        json!({
            "permissions": {
                "deployment": {"type": "allow-list", "wallets": []},
                "streaming": {"type": "allow-list", "wallets": []},
                "access": {"type": "unrestricted"}
            },
            "summary": {}
        })
    });
    Json(body).into_response()
}

async fn fake_contents(
    State((s, _)): State<(Shared, String)>,
    Path(hash): Path<String>,
) -> axum::response::Response {
    let mut st = s.lock();
    st.content_calls.insert(hash.clone());
    if st
        .restrict_on_content
        .as_ref()
        .is_some_and(|(cid, _)| cid == &hash)
    {
        let (_, world) = st.restrict_on_content.take().unwrap();
        st.permissions.insert(
            world,
            json!({"permissions": {"access": {"type": "shared-secret"}}}),
        );
    }
    match st.blobs.get(&hash) {
        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn start_fake() -> Fake {
    let state: Shared = Arc::new(Mutex::new(Upstream::default()));
    let hold = Arc::new(Notify::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let app = Router::new()
        .route("/index", get(fake_index))
        .route("/world/{name}/about", get(fake_about))
        .route("/world/{name}/scenes", get(fake_scenes))
        .route("/world/{name}/settings", get(fake_settings))
        .route("/world/{name}/permissions", get(fake_permissions))
        .route("/contents/{hash}", get(fake_contents))
        .layer(axum::Extension(hold.clone()))
        .with_state((state.clone(), base.clone()));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Fake { state, base, hold }
}

struct Node {
    pool: PgPool,
    storage: Arc<Storage>,
    client: catalyst::http::Outbound,
    settings: MirrorSettings,
    public_url: String,
    jobs: Jobs,
    tmp: std::path::PathBuf,
}

impl Node {
    async fn new(pool: PgPool, source: &str, tag: &str) -> Self {
        let tmp =
            std::env::temp_dir().join(format!("catalyst-worlds-{tag}-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        let storage = Arc::new(Storage::from_config(&tmp).await.unwrap());
        let public_url = "http://127.0.0.1:5210".to_string();
        let own = vec![public_url.clone()];
        let settings = MirrorSettings::for_tests(source)
            .with_own_urls(&own)
            .with_concurrency(1);
        Self {
            pool,
            storage,
            client: catalyst::http::Outbound::for_tests(),
            settings,
            public_url,
            jobs: Jobs::new(),
            tmp,
        }
    }

    /// A job context whose token the test can cancel.
    async fn ctx(&self) -> JobContext {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.jobs.spawn("ctx", move |ctx| async move {
            let _ = tx.send(ctx.clone());
            ctx.cancel.cancelled().await;
            Ok(())
        });
        rx.await.unwrap()
    }

    /// A pass whose owner lookup is a policy without a live authority: the `owner` column.
    async fn pass(&self, ctx: &JobContext) -> catalyst::worlds::mirror::PassSummary {
        let owners = Arc::new(Policy::new(
            self.pool.clone(),
            PersonalWorldsPolicy::disabled(),
            None,
        ));
        run_pass(
            &self.client,
            &self.pool,
            &self.storage,
            &self.settings,
            Some(owners),
            ctx,
        )
        .await
        .expect("mirror pass")
    }

    fn router(&self) -> Router {
        let state = Arc::new(WorldsState::new(
            self.pool.clone(),
            self.storage.clone(),
            Settings {
                comms_online: true,
                ..Settings::for_tests(&self.public_url)
            },
            Some(self.settings.clone()),
            self.client.clone(),
        ));
        // `/worlds` and `/world/{name}/settings` are the core's routes.
        let policy = Policy::new(self.pool.clone(), PersonalWorldsPolicy::disabled(), None);
        let core = Arc::new(CoreState::new(
            self.pool.clone(),
            self.storage.clone(),
            Arc::new(policy),
            CoreSettings::for_tests(None),
            None,
        ));
        catalyst::worlds::router(state).merge(catalyst::worlds::core::root_router(core))
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let resp = self
            .router()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    async fn scene_rows(&self, world: &str) -> Vec<(String, String, Option<String>)> {
        sqlx::query_as(
            "SELECT entity_id, deployer, mirror_source FROM worlds.world_scenes WHERE lower(world_name) = lower($1) ORDER BY entity_id",
        )
        .bind(world)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn pass_row(
        &self,
        mirror: &str,
    ) -> (Option<String>, Option<chrono::NaiveDateTime>, i64, Value) {
        sqlx::query_as(
            "SELECT cursor, pass_completed_at, pass_number, stats FROM worlds.mirror_passes WHERE mirror = $1",
        )
        .bind(mirror)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

fn about_calls(fake: &Fake, world: &str) -> usize {
    fake.state
        .lock()
        .about_calls
        .get(world)
        .copied()
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mirror_passes_are_complete_resumable_and_never_touch_local_publishes() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "story").await;
    let png: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
    let big = vec![7u8; 300 * 1024];
    let (a_id, b_ids, c_id) = {
        let mut st = fake.state.lock();
        let a = set_scenes(
            &mut st,
            "a.dcl.eth",
            &[("A", "0,0", &[("thumb.png", png), ("game.js", b"a()")])],
        );
        let b = set_scenes(
            &mut st,
            "b.dcl.eth",
            &[
                ("B1", "0,0", &[("thumb.png", png), ("big.bin", &big)]),
                ("B2", "1,0", &[("t2.png", png)]),
            ],
        );
        let c = set_scenes(&mut st, "c-ens", &[("C", "5,5", &[("c.txt", b"c")])]);
        (a[0].clone(), b, c[0].clone())
    };

    // 1. A complete first pass: catalogue, scenes, files, markers.
    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!(
        (
            summary.catalogue.listed,
            summary.catalogue.unlisted,
            summary.catalogue.complete
        ),
        (3, 0, true)
    );
    assert_eq!(
        (
            summary.scenes.processed,
            summary.scenes.synced,
            summary.scenes.scenes
        ),
        (3, 3, 4)
    );
    assert!(summary.scenes.complete && !summary.scenes.interrupted);
    assert_eq!(
        summary.scenes.new_blobs,
        4 + 4,
        "4 entities and 4 distinct files; the shared PNG bytes are fetched once"
    );
    let hashes: Vec<String> = fake.state.lock().blobs.keys().cloned().collect();
    for hash in &hashes {
        assert!(
            node.storage.exist(hash).await.unwrap(),
            "{hash} must be in the blob store"
        );
    }
    let stored = node
        .storage
        .retrieve(&hash_bytes_v1(&big))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.len(),
        big.len(),
        "a chunked (dag-pb) file verifies and stores whole"
    );
    let (cursor, completed, number, stats) = node.pass_row("scenes").await;
    assert!(
        cursor.is_none() && completed.is_some(),
        "a complete pass clears the cursor and stamps completion"
    );
    assert_eq!(number, 1);
    assert_eq!(stats["synced"], 3);
    let (_, completed, number, _) = node.pass_row("catalogue").await;
    assert!(completed.is_some() && number == 1);
    let rows = node.scene_rows("b.dcl.eth").await;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|(_, d, m)| d == ZERO_ADDRESS && m.as_deref() == Some(fake.base.as_str()))
    );

    // 2. The read routes over the mirrored rows.
    let (status, about) = node.get("/world/B.DCL.ETH/about").await;
    assert_eq!(status, StatusCode::OK, "{about}");
    let urns = about["configurations"]["scenesUrn"].as_array().unwrap();
    assert_eq!(urns.len(), 1, "the newest scene only, as upstream");
    for urn in urns {
        let urn = urn.as_str().unwrap();
        assert!(
            urn.ends_with("?=&baseUrl=http://127.0.0.1:5210/worlds-content-server/contents/"),
            "{urn}"
        );
        assert!(b_ids.iter().any(|id| urn.contains(id)), "{urn}");
    }
    assert_eq!(
        about["configurations"]["realmName"], "b.dcl.eth",
        "a mirrored world keeps its ENS name"
    );
    assert_eq!(
        about["configurations"]["skybox"]["fixedHour"], 43200.0,
        "the source's /about fixedHour while it answers no world settings"
    );
    assert_eq!(about["spawnCoordinates"], "0,0");
    assert_eq!(
        about["comms"]["adapter"],
        "fixed-adapter:signed-login:http://127.0.0.1:5210/worlds/b.dcl.eth/comms",
        "this node's comms mint, not the upstream's adapter"
    );
    let (status, scenes) = node.get("/world/b.dcl.eth/scenes").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(scenes["total"], 2);
    assert_eq!(scenes["scenes"][0]["deployer"], ZERO_ADDRESS);
    assert_eq!(scenes["scenes"][0]["status"], "DEPLOYED");
    let (status, index) = node.get("/index").await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = index["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["a.dcl.eth", "b.dcl.eth", "c-ens"]);
    assert_eq!(index["data"][0]["scenes"][0]["id"], a_id);
    assert!(
        index["data"][0]["scenes"][0]["thumbnail"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:5210/worlds-content-server/contents/"),
        "{index}"
    );
    let (status, st) = node.get("/worlds/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(st["content"]["worldsCount"], json!({"ens": 1, "dcl": 2}));
    assert_eq!(st["mirror"]["enabled"], true);
    assert_eq!(st["mirror"]["source"], fake.base);
    assert_eq!(st["mirror"]["scenes"]["inProgress"], false);
    assert!(
        st["mirror"]["scenes"]["lastCompletedAt"].is_string(),
        "{st}"
    );
    assert!(st["mirror"]["scenes"]["ageSeconds"].as_i64().unwrap() >= 0);
    assert_eq!(st["mirror"]["scenes"]["stats"]["synced"], 3);
    assert_eq!(
        st["mirror"]["worlds"],
        json!({"listed": 3, "mirrored": 3, "pending": 0, "failed": 0, "unlisted": 0})
    );
    let (status, _) = node.get("/world/nothing.dcl.eth/about").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 3. An unchanged catalogue costs no /about call.
    let calls_before: BTreeMap<String, usize> = fake.state.lock().about_calls.clone();
    let summary = node.pass(&ctx).await;
    assert_eq!(
        (
            summary.scenes.unchanged,
            summary.scenes.synced,
            summary.scenes.new_blobs
        ),
        (3, 0, 0)
    );
    assert_eq!(
        fake.state.lock().about_calls,
        calls_before,
        "no world was re-fetched"
    );
    assert_eq!(node.pass_row("scenes").await.2, 2);

    // 4. A local publish is refused, never overwritten, and stays served; the
    //    mirrored scene written before it is retired, since the mirror never
    //    refreshes the world again.
    sqlx::query(
        r#"INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size, mirror_source)
           VALUES ('a.dcl.eth', 'bafkreilocal', '[]', '{"pointers":["9,9"],"metadata":{"scene":{"base":"9,9"}}}', '0xabc', '{9,9}', 1, NULL)"#,
    )
    .execute(&node.pool)
    .await
    .unwrap();
    {
        let mut st = fake.state.lock();
        set_scenes(
            &mut st,
            "a.dcl.eth",
            &[("A v2", "0,0", &[("new.js", b"a2()")])],
        );
    }
    let summary = node.pass(&ctx).await;
    assert_eq!((summary.scenes.refused, summary.scenes.unchanged), (1, 2));
    let rows = node.scene_rows("a.dcl.eth").await;
    assert_eq!(
        rows,
        vec![("bafkreilocal".to_string(), "0xabc".to_string(), None)],
        "only the local scene; the leftover mirrored {a_id} is retired"
    );
    let mirror_source: Option<String> =
        sqlx::query_scalar("SELECT mirror_source FROM worlds.worlds WHERE name = 'a.dcl.eth'")
            .fetch_one(&node.pool)
            .await
            .unwrap();
    assert_eq!(mirror_source, None, "the world row says local");
    let (status, about) = node.get("/world/a.dcl.eth/about").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        about["configurations"]["realmName"], "a",
        "a locally published world loses the ENS suffix"
    );
    let (_, st) = node.get("/worlds/status").await;
    assert_eq!(
        st["mirror"]["worlds"]["failed"], 1,
        "the refusal is visible as the world's last error"
    );

    // 5. A world the catalogue no longer lists is retired; its blobs stay.
    fake.state.lock().worlds.remove("c-ens");
    let summary = node.pass(&ctx).await;
    assert_eq!(
        (summary.catalogue.listed, summary.catalogue.unlisted),
        (2, 1)
    );
    assert_eq!(summary.scenes.retired_scenes, 1);
    assert!(node.scene_rows("c-ens").await.is_empty());
    let world_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.worlds WHERE name = 'c-ens'")
            .fetch_one(&node.pool)
            .await
            .unwrap();
    assert_eq!(world_rows, 0);
    assert!(
        node.storage.exist(&c_id).await.unwrap(),
        "blobs are content-addressed and not reaped here"
    );
    let (status, _) = node.get("/world/c-ens/about").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, index) = node.get("/index").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        index["data"].as_array().unwrap().len(),
        2,
        "the index memo is short; a fresh page after the sweep"
    );

    // 6. An interrupted pass resumes from its cursor: d is not re-fetched, e and f are.
    {
        let mut st = fake.state.lock();
        set_scenes(&mut st, "d.dcl.eth", &[("D", "0,0", &[("d.txt", b"d")])]);
        set_scenes(&mut st, "e.dcl.eth", &[("E", "0,0", &[("e.txt", b"e")])]);
        set_scenes(&mut st, "f.dcl.eth", &[("F", "0,0", &[("f.txt", b"f")])]);
        st.hold_world = Some("e.dcl.eth".to_string());
    }
    let interrupted_ctx = node.ctx().await;
    fake.state.lock().hold_token = Some(interrupted_ctx.cancel.clone());
    let summary = node.pass(&interrupted_ctx).await;
    assert!(summary.scenes.interrupted && !summary.scenes.complete);
    let (cursor, _, number, _) = node.pass_row("scenes").await;
    assert_eq!(
        cursor.as_deref(),
        Some("d.dcl.eth"),
        "the cursor is the last world completed"
    );
    assert_eq!(number, 4, "an interrupted pass does not count");
    let (_, st) = node.get("/worlds/status").await;
    assert_eq!(st["mirror"]["scenes"]["inProgress"], true);
    assert_eq!(st["mirror"]["scenes"]["cursor"], "d.dcl.eth");
    assert_eq!(
        st["mirror"]["worlds"]["pending"], 2,
        "e and f are listed but not mirrored yet"
    );
    fake.state.lock().hold_world = None;
    fake.hold.notify_waiters();
    assert_eq!(about_calls(&fake, "d.dcl.eth"), 1);
    assert_eq!(about_calls(&fake, "e.dcl.eth"), 1);
    assert_eq!(about_calls(&fake, "f.dcl.eth"), 0);

    let resumed_ctx = node.ctx().await;
    let summary = node.pass(&resumed_ctx).await;
    assert_eq!(summary.scenes.resumed_from.as_deref(), Some("d.dcl.eth"));
    assert!(summary.scenes.complete);
    assert_eq!(
        summary.scenes.processed, 5,
        "a, b, d before the interruption, then e and f"
    );
    assert_eq!(
        about_calls(&fake, "d.dcl.eth"),
        1,
        "nothing before the cursor is fetched again"
    );
    assert_eq!(about_calls(&fake, "e.dcl.eth"), 2);
    assert_eq!(about_calls(&fake, "f.dcl.eth"), 1);
    assert_eq!(node.scene_rows("f.dcl.eth").await.len(), 1);
    let (cursor, _, number, _) = node.pass_row("scenes").await;
    assert!(cursor.is_none() && number == 5);
    let listed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.remote_worlds WHERE unlisted_at IS NULL")
            .fetch_one(&node.pool)
            .await
            .unwrap();
    assert_eq!(listed, 5);

    // 7. The guards: a scene base URL that names this node is a loop, and
    //    bytes that do not hash to their CID are never stored.
    {
        let mut st = fake.state.lock();
        set_scenes(&mut st, "g.dcl.eth", &[("G", "0,0", &[("g.txt", b"g")])]);
        st.base_override.insert(
            "g.dcl.eth".to_string(),
            format!("{}/contents/", node.public_url),
        );
        let ids = set_scenes(
            &mut st,
            "h.dcl.eth",
            &[("H", "0,0", &[("h.txt", b"honest")])],
        );
        let h_file = hash_bytes_v1(b"honest");
        st.blobs.insert(h_file, b"tampered".to_vec());
        let _ = ids;
    }
    let summary = node.pass(&node.ctx().await).await;
    assert_eq!(summary.scenes.failed, 2, "{summary:?}");
    let errors: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT world_name, last_error FROM worlds.remote_worlds WHERE world_name IN ('g.dcl.eth','h.dcl.eth') ORDER BY 1")
            .fetch_all(&node.pool)
            .await
            .unwrap();
    assert!(
        errors[0].1.as_deref().unwrap().contains("will not fetch"),
        "{errors:?}"
    );
    assert!(
        errors[1].1.as_deref().unwrap().contains("does not hash"),
        "{errors:?}"
    );
    assert!(node.scene_rows("g.dcl.eth").await.is_empty());
    assert!(node.scene_rows("h.dcl.eth").await.is_empty());
    assert!(!node.storage.exist(&hash_bytes_v1(b"honest")).await.unwrap());

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// A local publish that lands while the mirror is downloading a world wins:
/// the mirror's write re-checks under the world row's lock, so it neither
/// marks the world mirrored again, nor lifts its block, nor writes its scenes
/// beside the local one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_publish_landing_mid_download_is_never_overwritten() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "race").await;
    let world = "r.dcl.eth";
    let v1 = set_scenes(
        &mut fake.state.lock(),
        world,
        &[("R", "0,0", &[("r.js", b"r()")])],
    );
    let ctx = node.ctx().await;
    assert_eq!(node.pass(&ctx).await.scenes.synced, 1);

    let about_reached = CancellationToken::new();
    {
        let mut st = fake.state.lock();
        set_scenes(&mut st, world, &[("R v2", "0,0", &[("r.js", b"r2()")])]);
        st.hold_world = Some(world.to_string());
        st.hold_token = Some(about_reached.clone());
    }
    let publish = async {
        about_reached.cancelled().await;
        // What a local publish leaves (core::store::deploy_scene), then an
        // operator's block, all while the mirror waits on /about.
        sqlx::query(
            "UPDATE worlds.worlds SET mirror_source = NULL, blocked_since = timezone('UTC', now()) WHERE name = $1",
        )
        .bind(world)
        .execute(&node.pool)
        .await
        .unwrap();
        sqlx::query("DELETE FROM worlds.world_scenes WHERE world_name = $1 AND entity_id = $2")
            .bind(world)
            .bind(&v1[0])
            .execute(&node.pool)
            .await
            .unwrap();
        sqlx::query(
            r#"INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size, mirror_source)
               VALUES ($1, 'bafkreilocalr', '[]', '{"pointers":["0,0"],"metadata":{"scene":{"base":"0,0"}}}', '0xabc', '{0,0}', 1, NULL)"#,
        )
        .bind(world)
        .execute(&node.pool)
        .await
        .unwrap();
        fake.state.lock().hold_world = None;
        fake.hold.notify_one();
    };
    let (summary, ()) = tokio::join!(node.pass(&ctx), publish);
    assert_eq!(
        (summary.scenes.refused, summary.scenes.synced),
        (1, 0),
        "{summary:?}"
    );
    assert_eq!(
        node.scene_rows(world).await,
        vec![("bafkreilocalr".to_string(), "0xabc".to_string(), None)]
    );
    let row: (Option<String>, Option<chrono::NaiveDateTime>) =
        sqlx::query_as("SELECT mirror_source, blocked_since FROM worlds.worlds WHERE name = $1")
            .bind(world)
            .fetch_one(&node.pool)
            .await
            .unwrap();
    assert_eq!(row.0, None, "the world stays local");
    assert!(row.1.is_some(), "the block stands");

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// An operator disable of a mirrored world survives the scheduled pass that
/// refreshes its scenes: the mirror never writes `blocked_since`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mirror_pass_keeps_an_operator_disable() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "disable").await;
    let world = "d.dcl.eth";
    set_scenes(
        &mut fake.state.lock(),
        world,
        &[("D", "0,0", &[("d.js", b"d()")])],
    );
    let ctx = node.ctx().await;
    assert_eq!(node.pass(&ctx).await.scenes.synced, 1);

    // Operator block, so `/about` refuses it below.
    sqlx::query("UPDATE worlds.worlds SET blocked_since = timezone('UTC', now()) - interval '3 days' WHERE name = $1")
        .bind(world)
        .execute(&node.pool)
        .await
        .unwrap();
    let v2 = set_scenes(
        &mut fake.state.lock(),
        world,
        &[("D v2", "0,0", &[("d.js", b"d2()")])],
    );
    assert_eq!(node.pass(&ctx).await.scenes.synced, 1);

    let rows = node.scene_rows(world).await;
    assert_eq!(
        rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>(),
        v2,
        "the pass refreshed the scenes"
    );
    let blocked: Option<chrono::NaiveDateTime> =
        sqlx::query_scalar("SELECT blocked_since FROM worlds.worlds WHERE name = $1")
            .bind(world)
            .fetch_one(&node.pool)
            .await
            .unwrap();
    assert!(blocked.is_some(), "the operator disable stands");
    let (status, _) = node.get(&format!("/world/{world}/about")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// `(identity, parcels, active)` of a world's storage identities, oldest first.
async fn identities(pool: &PgPool, world: &str) -> Vec<(uuid::Uuid, Vec<String>, bool)> {
    sqlx::query_as(
        "SELECT identity, parcels, active FROM explore.world_scene_place WHERE world_name = $1 ORDER BY created_at, identity",
    )
    .bind(world)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Newest-first about ordering must not give the predecessor's scope to
/// a later deployment on a parcel that its real replacement has vacated.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mirror_assigns_storage_identities_in_entity_timestamp_order() {
    let Some(scratch) = db::scratch_database().await else {
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "identity-order").await;
    let world = "ordered.dcl.eth";
    let scene = |st: &mut Upstream, timestamp: i64, base: &str, parcels: &[&str]| {
        let entity = json!({
            "version": "v3", "type": "scene", "timestamp": timestamp,
            "pointers": parcels, "content": [],
            "metadata": {"scene": {"base": base, "parcels": parcels},
                         "worldConfiguration": {"name": world}}
        });
        let id = blob(st, &serde_json::to_vec(&entity).unwrap());
        Scene::new(id, entity)
    };
    {
        let mut st = fake.state.lock();
        let original = scene(&mut st, 1000, "0,0", &["0,0", "1,0"]);
        st.worlds.insert(world.into(), vec![original]);
    }
    let ctx = node.ctx().await;
    node.pass(&ctx).await;
    let original = identities(&node.pool, world).await[0].0;
    {
        let mut st = fake.state.lock();
        let replacement = scene(&mut st, 2000, "1,0", &["1,0"]);
        let later = scene(&mut st, 3000, "0,0", &["0,0"]);
        st.worlds.insert(world.into(), vec![later, replacement]);
    }
    node.pass(&ctx).await;
    let rows = identities(&node.pool, world).await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|(_, _, active)| *active));
    assert_eq!(
        rows.iter().find(|(_, p, _)| p == &["1,0"]).unwrap().0,
        original
    );
    assert_ne!(
        rows.iter().find(|(_, p, _)| p == &["0,0"]).unwrap().0,
        original
    );
    node.pass(&ctx).await;
    assert_eq!(identities(&node.pool, world).await, rows);
    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// The mirror keeps one storage identity per mirrored scene by Places'
/// overlap rule: a republished scene over the same parcel keeps it, a scene
/// no longer listed retires its own, and an unlisted world retires them all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mirror_pass_keeps_a_storage_identity_per_scene() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "identity").await;
    {
        let mut st = fake.state.lock();
        set_scenes(&mut st, "keep.dcl.eth", &[("K", "0,0", &[("k.txt", b"k")])]);
        set_scenes(
            &mut st,
            "m.dcl.eth",
            &[
                ("M1", "0,0", &[("m1.txt", b"m1")]),
                ("M2", "1,0", &[("m2.txt", b"m2")]),
            ],
        );
    }
    let ctx = node.ctx().await;
    node.pass(&ctx).await;
    let first = identities(&node.pool, "m.dcl.eth").await;
    assert_eq!(first.len(), 2);
    assert!(first.iter().all(|(_, _, active)| *active));
    assert_ne!(first[0].0, first[1].0, "each mirrored scene has its own");
    let m1 = first
        .iter()
        .find(|(_, parcels, _)| parcels == &["0,0"])
        .unwrap()
        .0;

    // M1 republished over 0,0 (a new entity), M2 dropped upstream.
    set_scenes(
        &mut fake.state.lock(),
        "m.dcl.eth",
        &[("M1b", "0,0", &[("m1b.txt", b"m1b")])],
    );
    node.pass(&ctx).await;
    let second: Vec<(uuid::Uuid, bool)> = identities(&node.pool, "m.dcl.eth")
        .await
        .into_iter()
        .map(|(id, _, active)| (id, active))
        .collect();
    assert_eq!(second.len(), 2, "no identity minted for the republish");
    assert!(second.contains(&(m1, true)), "the republish kept M1's");
    assert_eq!(
        second.iter().filter(|(_, active)| *active).count(),
        1,
        "the dropped scene's identity retired"
    );

    // Unlisted: every identity of the world retires.
    fake.state.lock().worlds.remove("m.dcl.eth");
    node.pass(&ctx).await;
    assert!(node.scene_rows("m.dcl.eth").await.is_empty());
    assert!(
        identities(&node.pool, "m.dcl.eth")
            .await
            .iter()
            .all(|(_, _, active)| !active)
    );
    assert_eq!(identities(&node.pool, "keep.dcl.eth").await.len(), 1);
}

/// A job context under a lease of the mirror's name, in its own namespace,
/// and that namespace: bumping its fence stands for another process taking
/// the lease.
async fn leased_ctx(pool: &PgPool) -> (Jobs, JobContext, String) {
    let namespace = format!("test-{}", uuid::Uuid::new_v4().simple());
    let leased = Jobs::with_leases(
        pool.clone(),
        catalyst::jobs::LeaseSettings {
            namespace: namespace.clone(),
            ..Default::default()
        },
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    leased.spawn_leased("worlds-content-mirror", move |ctx: JobContext| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(ctx.clone());
            ctx.cancel.cancelled().await;
            Ok(())
        }
    });
    let ctx = rx.recv().await.unwrap();
    (leased, ctx, namespace)
}

async fn take_lease(pool: &PgPool, namespace: &str) {
    sqlx::query("UPDATE ops.job_lease_fence SET generation = generation + 1 WHERE namespace = $1")
        .bind(namespace)
        .execute(pool)
        .await
        .unwrap();
}

/// A pass that starts after another process took the mirror's lease read an
/// older index: it unlists no world, replaces no scene, retires no storage
/// identity, and leaves the passes' records to its successor.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mirror_pass_that_lost_its_lease_changes_no_world() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "fenced").await;
    set_scenes(
        &mut fake.state.lock(),
        "m.dcl.eth",
        &[("M1", "0,0", &[("m1.txt", b"m1")])],
    );
    set_scenes(
        &mut fake.state.lock(),
        "w.dcl.eth",
        &[("W1", "9,9", &[("w1.txt", b"w1")])],
    );
    let ctx = node.ctx().await;
    node.pass(&ctx).await;
    let stored = node.scene_rows("m.dcl.eth").await;
    let identity = identities(&node.pool, "m.dcl.eth").await;
    assert_eq!((stored.len(), identity.len()), (1, 1));
    let listed_scenes = node.scene_rows("w.dcl.eth").await;
    let pass_records = async || -> Vec<(String, i64, Option<String>, Option<String>)> {
        sqlx::query_as(
            "SELECT mirror, pass_number, cursor, last_error FROM worlds.mirror_passes ORDER BY mirror",
        )
        .fetch_all(&node.pool)
        .await
        .unwrap()
    };
    let unlisted = async || -> Vec<String> {
        sqlx::query_scalar(
            "SELECT world_name FROM worlds.remote_worlds WHERE unlisted_at IS NOT NULL",
        )
        .fetch_all(&node.pool)
        .await
        .unwrap()
    };
    let recorded = pass_records().await;

    // The index the stale pass reads no longer lists W and has a new M: the
    // pass would unlist W, replace M1 and retire it.
    fake.state.lock().worlds.remove("w.dcl.eth");
    set_scenes(
        &mut fake.state.lock(),
        "m.dcl.eth",
        &[("M2", "5,5", &[("m2.txt", b"m2")])],
    );
    let (leased, stale, namespace) = leased_ctx(&node.pool).await;
    take_lease(&node.pool, &namespace).await;
    let refused = run_pass(
        &node.client,
        &node.pool,
        &node.storage,
        &node.settings,
        None,
        &stale,
    )
    .await
    .unwrap_err();
    assert!(
        format!("{refused:#}").contains("catalogue pass lost its lease"),
        "{refused:#}"
    );
    assert!(
        unlisted().await.is_empty(),
        "the stale index unlists nothing"
    );
    assert_eq!(node.scene_rows("w.dcl.eth").await, listed_scenes);
    assert_eq!(node.scene_rows("m.dcl.eth").await, stored);
    assert_eq!(identities(&node.pool, "m.dcl.eth").await, identity);
    assert_eq!(pass_records().await, recorded, "no pass record written");

    // The holder's pass takes the new index.
    node.pass(&ctx).await;
    let catalogue: Vec<String> =
        sqlx::query_scalar("SELECT world_name FROM worlds.remote_worlds ORDER BY world_name")
            .fetch_all(&node.pool)
            .await
            .unwrap();
    assert_eq!(catalogue, vec!["m.dcl.eth".to_string()], "W is retired");
    assert!(node.scene_rows("w.dcl.eth").await.is_empty());
    let now = node.scene_rows("m.dcl.eth").await;
    assert_eq!(now.len(), 1);
    assert_ne!(now, stored);
    leased.shutdown(std::time::Duration::from_secs(5)).await;
}

/// The lease moves while a pass is fetching a world: the world's commit, its
/// record and the walk's cursor all stay as the pass found them, and the
/// pass ends without an error on the record its successor owns.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lease_taken_mid_walk_stops_the_pass_before_its_next_commit() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "fenced-mid").await;
    set_scenes(
        &mut fake.state.lock(),
        "m.dcl.eth",
        &[("M1", "0,0", &[("m1.txt", b"m1")])],
    );
    let ctx = node.ctx().await;
    node.pass(&ctx).await;
    let stored = node.scene_rows("m.dcl.eth").await;
    let identity = identities(&node.pool, "m.dcl.eth").await;
    let walk = async || -> (Option<String>, Option<String>, i64) {
        sqlx::query_as(
            "SELECT cursor, last_error, pass_number FROM worlds.mirror_passes WHERE mirror = 'scenes'",
        )
        .fetch_one(&node.pool)
        .await
        .unwrap()
    };
    let (_, _, number) = walk().await;

    set_scenes(
        &mut fake.state.lock(),
        "m.dcl.eth",
        &[("M2", "5,5", &[("m2.txt", b"m2")])],
    );
    let (leased, stale, namespace) = leased_ctx(&node.pool).await;
    let about_reached = CancellationToken::new();
    {
        let mut st = fake.state.lock();
        st.hold_world = Some("m.dcl.eth".to_string());
        st.hold_token = Some(about_reached.clone());
    }
    let pass = tokio::spawn({
        let (client, pool, storage, settings) = (
            node.client.clone(),
            node.pool.clone(),
            node.storage.clone(),
            node.settings.clone(),
        );
        async move { run_pass(&client, &pool, &storage, &settings, None, &stale).await }
    });
    // The catalogue and the walk's start committed under the lease; the
    // world's fetch is in flight when another process takes it.
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        about_reached.cancelled(),
    )
    .await
    .expect("the pass reaches the world");
    take_lease(&node.pool, &namespace).await;
    fake.state.lock().hold_world = None;
    fake.hold.notify_waiters();
    let refused = pass.await.unwrap().unwrap_err();
    assert!(
        format!("{refused:#}").contains("scenes pass lost its lease"),
        "{refused:#}"
    );
    assert_eq!(node.scene_rows("m.dcl.eth").await, stored);
    assert_eq!(identities(&node.pool, "m.dcl.eth").await, identity);
    assert_eq!(
        walk().await,
        (Some(String::new()), None, number),
        "the walk stands where it started, with no error and no completion"
    );
    let world_error: Option<String> = sqlx::query_scalar(
        "SELECT last_error FROM worlds.remote_worlds WHERE world_name = 'm.dcl.eth'",
    )
    .fetch_one(&node.pool)
    .await
    .unwrap();
    assert_eq!(world_error, None, "the world's record is its successor's");
    leased.shutdown(std::time::Duration::from_secs(5)).await;
}

/// Without a lease to check, a pass that finds the scenes cursor elsewhere
/// than where it left it stops: another pass is walking. It writes no error
/// on that pass's record.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_whose_cursor_another_pass_moved_stops_without_an_error_record() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "cursor-moved").await;
    set_scenes(
        &mut fake.state.lock(),
        "m.dcl.eth",
        &[("M1", "0,0", &[("m1.txt", b"m1")])],
    );
    let ctx = node.ctx().await;
    let about_reached = CancellationToken::new();
    {
        let mut st = fake.state.lock();
        st.hold_world = Some("m.dcl.eth".to_string());
        st.hold_token = Some(about_reached.clone());
    }
    let pass = tokio::spawn({
        let (client, pool, storage, settings) = (
            node.client.clone(),
            node.pool.clone(),
            node.storage.clone(),
            node.settings.clone(),
        );
        async move { run_pass(&client, &pool, &storage, &settings, None, &ctx).await }
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        about_reached.cancelled(),
    )
    .await
    .expect("the pass reaches the world");
    sqlx::query("UPDATE worlds.mirror_passes SET cursor = 'k.dcl.eth' WHERE mirror = 'scenes'")
        .execute(&node.pool)
        .await
        .unwrap();
    fake.state.lock().hold_world = None;
    fake.hold.notify_waiters();
    let refused = pass.await.unwrap().unwrap_err();
    assert!(
        format!("{refused:#}").contains("another pass is walking"),
        "{refused:#}"
    );
    let record: (Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT cursor, last_error, pass_number FROM worlds.mirror_passes WHERE mirror = 'scenes'",
    )
    .fetch_one(&node.pool)
    .await
    .unwrap();
    assert_eq!(record.0.as_deref(), Some("k.dcl.eth"));
    assert_eq!(record.1, None, "the walking pass's record carries no error");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_catalogue_that_would_unlist_most_of_the_mirror_is_refused() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let mut node = Node::new(scratch.pool.clone(), &fake.base, "fuse").await;
    node.settings = node.settings.clone().with_concurrency(8);
    {
        let mut st = fake.state.lock();
        for i in 0..60 {
            let name = format!("w{i:03}.dcl.eth");
            let body = format!("scene {i}");
            set_scenes(
                &mut st,
                &name,
                &[("W", "0,0", &[("w.txt", body.as_bytes())])],
            );
        }
    }
    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!((summary.catalogue.listed, summary.scenes.synced), (60, 60));

    let keep: Vec<String> = fake.state.lock().worlds.keys().take(1).cloned().collect();
    fake.state.lock().worlds.retain(|k, _| keep.contains(k));
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.catalogue.listed, 1);
    assert_eq!(summary.catalogue.unlisted, 0, "59 of 60 exceeds the fuse");
    assert!(!summary.catalogue.complete);
    let (_, completed, number, _) = node.pass_row("catalogue").await;
    assert_eq!(number, 1, "a refused pass is not a complete pass");
    assert!(completed.is_some(), "the previous completion stands");
    let still_listed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.remote_worlds WHERE unlisted_at IS NULL")
            .fetch_one(&node.pool)
            .await
            .unwrap();
    assert_eq!(still_listed, 60);
    assert_eq!(summary.scenes.retired_scenes, 0);
    let (_, st) = node.get("/worlds/status").await;
    assert!(
        st["mirror"]["catalogue"]["lastError"]
            .as_str()
            .unwrap()
            .contains("refused to unlist 59"),
        "{st}"
    );

    // A small removal still goes through.
    {
        let mut st = fake.state.lock();
        for i in 0..60 {
            let name = format!("w{i:03}.dcl.eth");
            if i >= 3 && !st.worlds.contains_key(&name) {
                let body = format!("scene {i}");
                set_scenes(
                    &mut st,
                    &name,
                    &[("W", "0,0", &[("w.txt", body.as_bytes())])],
                );
            }
        }
    }
    let summary = node.pass(&ctx).await;
    assert_eq!(
        (
            summary.catalogue.listed,
            summary.catalogue.unlisted,
            summary.catalogue.complete
        ),
        (58, 2, true)
    );
    assert_eq!(summary.scenes.retired_scenes, 2);

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_world_of_many_scenes_is_mirrored_whole_from_the_paged_listing() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "paged").await;
    let world = "many.dcl.eth";
    // More scenes than one page of the listing, while /about names the newest only.
    let specs: Vec<(String, String, Vec<u8>)> = (0..25)
        .map(|i| {
            (
                format!("S{i}"),
                format!("{i},0"),
                format!("s{i}").into_bytes(),
            )
        })
        .collect();
    let add = |st: &mut Upstream, specs: &[(String, String, Vec<u8>)]| {
        let files: Vec<[(&str, &[u8]); 1]> =
            specs.iter().map(|s| [("s.txt", s.2.as_slice())]).collect();
        let scenes: Vec<SceneSpec> = specs
            .iter()
            .zip(&files)
            .map(|(s, f)| (s.0.as_str(), s.1.as_str(), f.as_slice()))
            .collect();
        set_scenes(st, world, &scenes)
    };
    let ids = add(&mut fake.state.lock(), &specs);

    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!((summary.scenes.synced, summary.scenes.scenes), (1, 25));
    let mut held: Vec<String> = node
        .scene_rows(world)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    let mut expected = ids.clone();
    held.sort();
    expected.sort();
    assert_eq!(held, expected, "every scene, not only the one /about names");

    // A new scene upstream, and a listing that cannot be trusted: nothing is retired and the
    // world waits for the next pass. A refusal (503, or 404 from a source without the route), a
    // proxy that drops `offset`, a page without its rows, or a listing that moved while it was
    // read (a held scene left out of the pages that the source still lists by id).
    add_scene(
        &mut fake.state.lock(),
        world,
        "S25",
        "25,0",
        &[("s.txt", b"s25")],
    );
    let held_before = node.scene_rows(world).await;
    let hidden = ids[3].clone();
    type Fault = Box<dyn Fn(&mut Upstream)>;
    let faults: Vec<Fault> = vec![
        Box::new(|st| st.scenes_status = Some(StatusCode::SERVICE_UNAVAILABLE)),
        Box::new(|st| st.scenes_status = Some(StatusCode::NOT_FOUND)),
        Box::new(|st| st.scenes_ignore_offset = true),
        Box::new(|st| st.scenes_without_rows = true),
        Box::new(move |st| st.scenes_hide = Some(hidden.clone())),
    ];
    let clear = |st: &mut Upstream| {
        st.scenes_status = None;
        st.scenes_ignore_offset = false;
        st.scenes_without_rows = false;
        st.scenes_hide = None;
    };
    for (i, fault) in faults.iter().enumerate() {
        {
            let mut st = fake.state.lock();
            clear(&mut st);
            fault(&mut st);
        }
        let summary = node.pass(&ctx).await;
        assert_eq!(summary.scenes.synced, 0, "fault {i}");
        assert_eq!(node.scene_rows(world).await, held_before, "fault {i}");
    }

    clear(&mut fake.state.lock());
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.synced, 1);
    assert_eq!(node.scene_rows(world).await.len(), 26);

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// Each mirrored row keeps its deployment's times upstream (`toWorldScene`,
/// `worlds-manager.ts:66-77`): `/about` names the newest scene (`getWorldScenes` by `created_at`
/// descending, `:403-407`), `/scenes` pages by `createdAt` (`:1015-1019`) and `/worlds` sorts by
/// the newest (`:1366-1404`), not by when this node copied them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mirrored_world_keeps_the_upstream_deploy_times() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "times").await;
    let world = "times.dcl.eth";
    let mut ids = set_scenes(
        &mut fake.state.lock(),
        world,
        &[
            ("T0", "0,0", &[("a.txt", b"t0")]),
            ("T1", "1,0", &[("b.txt", b"t1")]),
            ("T2", "2,0", &[("c.txt", b"t2")]),
        ],
    );
    ids.sort();
    // The smallest id is the newest, so neither the id order nor a tie names it.
    let times = [
        (
            ids[1].clone(),
            "2026-01-01T00:00:00.000Z",
            "2026-01-01T01:00:00.000Z",
        ),
        (
            ids[2].clone(),
            "2026-02-01T00:00:00.000Z",
            "2026-02-01T01:00:00.000Z",
        ),
        (
            ids[0].clone(),
            "2026-03-01T00:00:00.000Z",
            "2026-03-01T01:00:00.000Z",
        ),
    ];
    {
        let mut st = fake.state.lock();
        for (id, created, updated) in &times {
            let scene = scene_mut(&mut st, world, id);
            scene.created_at = Some(created.to_string());
            scene.updated_at = Some(updated.to_string());
        }
    }

    let summary = node.pass(&node.ctx().await).await;
    assert_eq!(
        (summary.scenes.synced, summary.scenes.scenes),
        (1, 3),
        "{summary:?}"
    );

    let (status, about) = node.get(&format!("/world/{world}/about")).await;
    assert_eq!(status, StatusCode::OK, "{about}");
    let urns = about["configurations"]["scenesUrn"].as_array().unwrap();
    assert_eq!(urns.len(), 1, "{about}");
    assert!(
        urns[0]
            .as_str()
            .unwrap()
            .starts_with(&format!("urn:decentraland:entity:{}?", ids[0])),
        "the newest createdAt: {about}"
    );

    let (status, scenes) = node.get(&format!("/world/{world}/scenes")).await;
    assert_eq!(status, StatusCode::OK, "{scenes}");
    let listed: Vec<(String, String, String)> = scenes["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let text = |key: &str| s[key].as_str().unwrap().to_string();
            (text("entityId"), text("createdAt"), text("updatedAt"))
        })
        .collect();
    let expected: Vec<(String, String, String)> = times
        .iter()
        .map(|(id, created, updated)| (id.clone(), created.to_string(), updated.to_string()))
        .collect();
    assert_eq!(listed, expected, "upstream's order and times");

    let (status, worlds) = node.get("/worlds?sort=last_deployed_at").await;
    assert_eq!(status, StatusCode::OK, "{worlds}");
    let entry = worlds["worlds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["name"] == world)
        .cloned()
        .unwrap();
    assert_eq!(entry["last_deployed_at"], "2026-03-01T00:00:00.000Z");

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// A pass keeps each row's `deployer`, `deploymentAuthChain` and `size` as upstream stored them
/// (`toWorldScene`; `scenes-handler.ts:73-84` serves the size as a string), the chain and
/// deployer only when the chain signs the scene and its signer is the listed deployer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mirror_pass_keeps_the_upstream_deployer_and_chain() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "signed").await;
    let deployer = address(DEPLOYER_KEY);
    let (signed_id, forged_id, other_id) = {
        let mut st = fake.state.lock();
        (
            add_scene(
                &mut st,
                "signed.dcl.eth",
                "S",
                "0,0",
                &[("s.txt", b"signed")],
            ),
            add_scene(
                &mut st,
                "forged.dcl.eth",
                "F",
                "0,0",
                &[("f.txt", b"forged")],
            ),
            add_scene(&mut st, "other.dcl.eth", "O", "0,0", &[("o.txt", b"other")]),
        )
    };
    let signed_chain = chain(DEPLOYER_KEY, &signed_id, &signed_id).await;
    // Names its scene but signs another id.
    let forged_chain = chain(DEPLOYER_KEY, &forged_id, &signed_id).await;
    // Signs its scene, while the listing names someone else as the deployer.
    let other_chain = chain(DEPLOYER_KEY, &other_id, &other_id).await;
    let someone_else = "0x1111111111111111111111111111111111111111".to_string();
    {
        let mut st = fake.state.lock();
        for (world, id, chain, who) in [
            ("signed.dcl.eth", &signed_id, &signed_chain, &deployer),
            ("forged.dcl.eth", &forged_id, &forged_chain, &deployer),
            ("other.dcl.eth", &other_id, &other_chain, &someone_else),
        ] {
            let scene = scene_mut(&mut st, world, id);
            scene.chain = chain.clone();
            scene.deployer = Some(who.clone());
            scene.size = "1234".to_string();
        }
    }

    let summary = node.pass(&node.ctx().await).await;
    assert_eq!(summary.scenes.synced, 3, "{summary:?}");

    let (status, body) = node.get("/world/signed.dcl.eth/scenes").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = &body["scenes"][0];
    assert_eq!(row["deployer"], json!(deployer));
    assert_eq!(row["deploymentAuthChain"], signed_chain);
    assert_eq!(row["size"], "1234");
    for world in ["forged.dcl.eth", "other.dcl.eth"] {
        let (status, body) = node.get(&format!("/world/{world}/scenes")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let row = &body["scenes"][0];
        assert_eq!(row["deployer"], ZERO_ADDRESS, "{world}");
        assert_eq!(row["deploymentAuthChain"], json!([]), "{world}");
        assert_eq!(row["size"], "1234", "{world}");
    }

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// A pass copies the world settings upstream stores (`GET /world/:n/settings`,
/// `world-settings-handler.ts:155-178`, `worlds-manager.ts:1222-1262`), version included,
/// instead of deriving them from `/about`, whose fixed hour and offline adapter here are the
/// scene's own. Without an answer the copied settings stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mirror_pass_copies_the_upstream_world_settings() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "settings").await;
    let world = "globe.dcl.eth";
    let upstream = json!({
        "title": "Globe", "description": "d", "content_rating": "T", "spawn_coordinates": "0,0",
        "skybox_time": null, "categories": ["art"], "single_player": false,
        "show_in_places": false, "access_type": "unrestricted", "settings_version": 7
    });
    {
        let mut st = fake.state.lock();
        let mut entity = scene_entity(&mut st, world, "G", "0,0", &[("g.txt", b"globe")]);
        let configuration = &mut entity["metadata"]["worldConfiguration"];
        configuration["skyboxConfig"]["fixedTime"] = json!(43200);
        configuration["fixedAdapter"] = json!("offline:offline");
        push_scene(&mut st, world, entity);
        st.settings.insert(world.to_string(), upstream.clone());
    }

    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.synced, 1, "{summary:?}");

    let (status, settings) = node.get(&format!("/world/{world}/settings")).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    let mut expected = upstream.clone();
    expected["realm_name_override"] = Value::Null;
    expected["preview_wearable_urns"] = Value::Null;
    assert_eq!(settings, expected);

    let (status, worlds) = node.get("/worlds").await;
    assert_eq!(status, StatusCode::OK, "{worlds}");
    let entry = worlds["worlds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["name"] == world)
        .cloned()
        .unwrap();
    assert_eq!(
        (
            &entry["title"],
            &entry["description"],
            &entry["content_rating"]
        ),
        (&json!("Globe"), &json!("d"), &json!("T"))
    );

    let (status, about) = node.get(&format!("/world/{world}/about")).await;
    assert_eq!(status, StatusCode::OK, "{about}");
    assert_eq!(about["configurations"]["skybox"]["fixedHour"], 43200.0);
    assert_eq!(about["comms"]["adapter"], "fixed-adapter:offline:offline");

    // A new scene and no settings answer: the copied settings stay.
    {
        let mut st = fake.state.lock();
        st.settings.remove(world);
        add_scene(&mut st, world, "G2", "1,0", &[("g2.txt", b"globe2")]);
    }
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.synced, 1, "{summary:?}");
    let (_, kept) = node.get(&format!("/world/{world}/settings")).await;
    assert_eq!(kept, expected);

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_public_only_mirror_requires_readable_about_and_unrestricted_access() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let mut node = Node::new(scratch.pool.clone(), &fake.base, "public-only").await;
    node.settings.public_only = true;
    node.settings.limit = Some(25);
    let public = "public.dcl.eth";
    let restricted = "restricted.dcl.eth";
    let blocked = "blocked.dcl.eth";
    let unknown_access = "unknown.dcl.eth";
    let outside_batch = "outside-batch.dcl.eth";
    node.settings.scheduled_names = [public, restricted, blocked, unknown_access]
        .into_iter()
        .map(String::from)
        .collect();
    let (public_id, excluded_ids) = {
        let mut st = fake.state.lock();
        let public_id = add_scene(&mut st, public, "Public", "0,0", &[("public.bin", b"open")]);
        add_scene(&mut st, outside_batch, "Outside batch", "0,0", &[]);
        let excluded_ids: Vec<_> = [restricted, blocked, unknown_access]
            .into_iter()
            .map(|world| {
                add_scene(
                    &mut st,
                    world,
                    world,
                    "0,0",
                    &[("private.bin", world.as_bytes())],
                )
            })
            .collect();
        st.blocked_about.insert(blocked.to_string());
        st.permissions.insert(
            restricted.to_string(),
            json!({"permissions": {"access": {"type": "allow-list", "wallets": []}}}),
        );
        st.permissions.insert(
            unknown_access.to_string(),
            json!({"permissions": {"access": {"type": "members-only"}}}),
        );
        (public_id, excluded_ids)
    };

    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.catalogue.listed, 5);
    assert_eq!(
        (
            summary.scenes.synced,
            summary.scenes.skipped,
            summary.scenes.failed
        ),
        (1, 3, 0)
    );
    assert_eq!(node.scene_rows(public).await[0].0, public_id);
    for world in [restricted, blocked, unknown_access, outside_batch] {
        assert!(node.scene_rows(world).await.is_empty());
    }
    {
        let mut st = fake.state.lock();
        assert_eq!(st.about_calls.get(blocked), Some(&1));
        assert!(!st.about_calls.contains_key(restricted));
        assert!(!st.about_calls.contains_key(unknown_access));
        for (world, id) in [restricted, blocked, unknown_access]
            .into_iter()
            .zip(excluded_ids)
        {
            assert!(!st.content_calls.contains(&id));
            assert!(!st.content_calls.contains(&hash_bytes_v1(world.as_bytes())));
        }
        st.content_calls.clear();
        st.permissions_status = Some(StatusCode::SERVICE_UNAVAILABLE);
    }
    let summary = node.pass(&ctx).await;
    assert_eq!((summary.scenes.skipped, summary.scenes.failed), (4, 0));
    assert_eq!(node.scene_rows(public).await[0].0, public_id);
    {
        let mut st = fake.state.lock();
        assert!(st.content_calls.is_empty());
        st.permissions_status = None;
        st.permissions.insert(
            public.to_string(),
            json!({"permissions": {"access": {"type": "shared-secret"}}}),
        );
        let thumbnail = blob(&mut st, b"private thumbnail");
        st.settings
            .insert(public.to_string(), json!({"thumbnail_hash": thumbnail}));
    }
    let summary = node.pass(&ctx).await;
    assert_eq!(
        (summary.scenes.skipped, summary.scenes.retired_scenes),
        (4, 1)
    );
    assert!(node.scene_rows(public).await.is_empty());
    assert!(fake.state.lock().content_calls.is_empty());
    let (_, permissions) = node.get(&format!("/world/{public}/permissions")).await;
    assert_eq!(
        permissions["permissions"]["access"]["type"],
        "shared-secret"
    );

    fake.state.lock().permissions.remove(public);
    assert_eq!(node.pass(&ctx).await.scenes.synced, 1);
    fake.state.lock().blocked_about.insert(public.to_string());
    assert_eq!(node.pass(&ctx).await.scenes.retired_scenes, 1);
    assert!(node.scene_rows(public).await.is_empty());

    {
        let mut st = fake.state.lock();
        st.blocked_about.remove(public);
        let next = add_scene(
            &mut st,
            public,
            "Redeploy",
            "1,1",
            &[("new.bin", b"new file")],
        );
        st.restrict_on_content = Some((next, public.to_string()));
    }
    let summary = node.pass(&ctx).await;
    assert_eq!((summary.scenes.synced, summary.scenes.skipped), (0, 4));
    assert!(node.scene_rows(public).await.is_empty());
}

/// The source's access setting (`GET /world/{name}/permissions`, `permissions.access`) is
/// copied onto a world the mirror holds on every pass, changed scenes or not, and comms
/// admission follows it; its deployment and streaming grants are not copied. A shared secret
/// is stored as one no secret matches, an unreadable answer fails the world's sync and keeps
/// the stored setting, and a world published here keeps its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mirror_pass_copies_the_upstream_access_setting() {
    use catalyst::comms::world_identity::WorldName;
    use catalyst::shared::identity::Address;
    use catalyst::worlds::policy::{Access, AccessGrant};

    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "access").await;
    let world = "gated.dcl.eth";
    let (a, b, c, d) = (
        "0x00000000000000000000000000000000000000a1",
        "0x00000000000000000000000000000000000000b2",
        "0x00000000000000000000000000000000000000c3",
        "0x00000000000000000000000000000000000000d4",
    );
    let community = "6f1c2d3e-4b5a-4c7d-8e9f-0a1b2c3d4e5f";
    {
        let mut st = fake.state.lock();
        add_scene(&mut st, world, "G", "0,0", &[("g.txt", b"gated")]);
        st.permissions.insert(
            world.to_string(),
            json!({
                "owner": "0x00000000000000000000000000000000000000ee",
                "permissions": {
                    "deployment": {"type": "allow-list", "wallets": [a]},
                    "streaming": {"type": "allow-list", "wallets": [b]},
                    "access": {"type": "allow-list", "wallets": [c.to_uppercase().replace("0X", "0x")],
                               "communities": [community]}
                },
                "summary": {
                    a: [{"permission": "deployment", "world_wide": true}],
                    b: [{"permission": "streaming", "world_wide": true}]
                }
            }),
        );
    }

    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.synced, 1, "{summary:?}");
    let (status, permissions) = node.get(&format!("/world/{world}/permissions")).await;
    assert_eq!(status, StatusCode::OK, "{permissions}");
    assert_eq!(
        permissions["permissions"]["access"],
        json!({"type": "allow-list", "wallets": [c], "communities": [community]})
    );
    // Grants are this node's: none is taken from the source.
    assert_eq!(
        permissions["permissions"]["deployment"]["wallets"],
        json!([])
    );
    assert_eq!(
        permissions["permissions"]["streaming"]["wallets"],
        json!([])
    );
    assert_eq!(permissions["summary"], json!({}));

    let policy = Policy::new(scratch.pool.clone(), PersonalWorldsPolicy::disabled(), None);
    let name = WorldName::parse(world).unwrap();
    let now = chrono::Utc::now().naive_utc();
    let (p, n) = (&policy, &name);
    let access = move |who: &'static str| async move {
        p.can_access(n, &Address::parse(who).unwrap(), None, None, None, now)
            .await
            .unwrap()
    };
    assert_eq!(access(c).await, Access::Allowed(AccessGrant::AllowListed));
    assert_eq!(access(d).await, Access::NotAllowed);
    let rechecks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.world_access_rechecks WHERE world_name = $1",
    )
    .bind(world)
    .fetch_one(&scratch.pool)
    .await
    .unwrap();
    assert_eq!(rechecks, 1, "the change queues the access recheck");

    // The scenes are unchanged; the setting changes upstream and the next pass copies it.
    fake.state.lock().permissions.insert(
        world.to_string(),
        json!({"permissions": {"access": {"type": "shared-secret"}}, "summary": {}}),
    );
    let calls = fake.state.lock().permissions_calls;
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.unchanged, 1, "{summary:?}");
    assert_eq!(fake.state.lock().permissions_calls, calls + 1);
    let (_, permissions) = node.get(&format!("/world/{world}/permissions")).await;
    assert_eq!(
        permissions["permissions"]["access"],
        json!({"type": "shared-secret"})
    );
    let presented = policy
        .can_access(
            &name,
            &Address::parse(d).unwrap(),
            Some("any secret"),
            None,
            None,
            now,
        )
        .await
        .unwrap();
    assert_eq!(presented, Access::InvalidSecret, "no secret admits");
    let listed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.world_permissions WHERE world_name = $1")
            .bind(world)
            .fetch_one(&scratch.pool)
            .await
            .unwrap();
    assert_eq!(listed, 0, "the allow-list goes with its type");

    // An unreadable or unknown setting keeps what is stored; a world whose scenes are all held
    // still syncs the rest.
    for (status, body) in [
        (Some(StatusCode::INTERNAL_SERVER_ERROR), json!({})),
        (
            None,
            json!({"permissions": {"access": {"type": "members-only"}}}),
        ),
    ] {
        {
            let mut st = fake.state.lock();
            st.permissions_status = status;
            st.permissions.insert(world.to_string(), body);
        }
        let summary = node.pass(&ctx).await;
        assert_eq!(summary.scenes.unchanged, 1, "{summary:?}");
        let (_, permissions) = node.get(&format!("/world/{world}/permissions")).await;
        assert_eq!(
            permissions["permissions"]["access"]["type"],
            "shared-secret"
        );
    }
    fake.state.lock().permissions_status = None;

    // A world published here keeps its own setting.
    sqlx::query("UPDATE worlds.world_scenes SET mirror_source = NULL WHERE world_name = $1")
        .bind(world)
        .execute(&scratch.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE worlds.worlds SET mirror_source = NULL, access_type = 'nft-ownership', \
         access_secret_hash = NULL, access_nft = 'urn:x' WHERE name = $1",
    )
    .bind(world)
    .execute(&scratch.pool)
    .await
    .unwrap();
    fake.state.lock().permissions.insert(
        world.to_string(),
        json!({"permissions": {"access": {"type": "unrestricted"}}, "summary": {}}),
    );
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.refused, 1, "{summary:?}");
    let (_, permissions) = node.get(&format!("/world/{world}/permissions")).await;
    assert_eq!(
        permissions["permissions"]["access"],
        json!({"type": "nft-ownership", "nft": "urn:x"})
    );

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// The owner's access writes on this node stick, as upstream's `storeAccess` and
/// `modifyAccessAtomically` writes do: a world whose owner set its access here before any scene
/// keeps it when a scheduled pass takes the row over, and an allow-list edit on a mirrored world
/// is not undone by the next pass, whatever the source then reports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_access_setting_the_owner_made_here_is_kept_by_the_mirror() {
    use catalyst::comms::world_identity::WorldName;
    use catalyst::shared::identity::Address;
    use catalyst::worlds::core::store::{
        AccessCaps, AccessSetting, AllowListEdit, AllowListEditOutcome, modify_allow_list_access,
        store_access_for_owner,
    };

    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "access-here").await;
    let owner = Address::parse("0x00000000000000000000000000000000000000ee").unwrap();
    let (c, d) = (
        "0x00000000000000000000000000000000000000c3",
        "0x00000000000000000000000000000000000000d4",
    );
    let (early, edited) = ("early.dcl.eth", "edited.dcl.eth");
    {
        let mut st = fake.state.lock();
        add_scene(&mut st, early, "E", "0,0", &[("e.txt", b"early")]);
        add_scene(&mut st, edited, "F", "0,0", &[("f.txt", b"edited")]);
        st.permissions.insert(
            edited.to_string(),
            json!({"permissions": {"access": {"type": "allow-list", "wallets": [c]}}, "summary": {}}),
        );
    }
    // Set here before the mirror holds anything of the world: the source reports it open.
    store_access_for_owner(
        &scratch.pool,
        &WorldName::parse(early).unwrap(),
        &owner,
        &AccessSetting::NftOwnership {
            nft: "urn:x".into(),
        },
    )
    .await
    .unwrap();

    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.synced, 2, "{summary:?}");
    let mirrored: Option<String> =
        sqlx::query_scalar("SELECT mirror_source FROM worlds.worlds WHERE name = $1")
            .bind(early)
            .fetch_one(&scratch.pool)
            .await
            .unwrap();
    assert!(mirrored.is_some(), "the pass took the row over");
    let access = |world: &'static str| {
        let node = &node;
        async move {
            let (status, body) = node.get(&format!("/world/{world}/permissions")).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body["permissions"]["access"].clone()
        }
    };
    assert_eq!(
        access(early).await,
        json!({"type": "nft-ownership", "nft": "urn:x"})
    );
    assert_eq!(
        access(edited).await,
        json!({"type": "allow-list", "wallets": [c], "communities": []})
    );

    // The owner edits the mirrored allow-list here; the source then opens the world.
    let added = modify_allow_list_access(
        &scratch.pool,
        &WorldName::parse(edited).unwrap(),
        &owner,
        AccessCaps::default(),
        AllowListEdit::AddWallet(&Address::parse(d).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(added, AllowListEditOutcome::Applied);
    fake.state.lock().permissions.insert(
        edited.to_string(),
        json!({"permissions": {"access": {"type": "unrestricted"}}, "summary": {}}),
    );
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.unchanged, 2, "{summary:?}");
    assert_eq!(
        access(edited).await,
        json!({"type": "allow-list", "wallets": [c, d], "communities": []})
    );
    assert_eq!(
        access(early).await,
        json!({"type": "nft-ownership", "nft": "urn:x"})
    );

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

async fn world_row(pool: &PgPool, world: &str) -> (Option<String>, Option<i32>, i64) {
    sqlx::query_as("SELECT title, skybox_time, settings_version FROM worlds.worlds WHERE name = $1")
        .bind(world)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn access_type(node: &Node, world: &str) -> Value {
    let (_, body) = node.get(&format!("/world/{world}/permissions")).await;
    body["permissions"]["access"]["type"].clone()
}

async fn set_here(pool: &PgPool, world: &str) -> (bool, Option<String>, bool, Option<String>) {
    sqlx::query_as(
        "SELECT access_set_here, access_set_by, settings_set_here, settings_set_by \
         FROM worlds.worlds WHERE name = $1",
    )
    .bind(world)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The owner's settings and access writes on this node stick while that owner holds the name, as
/// this node's own owner lookup says (`Policy::current_owner`; without a live authority, the
/// `owner` column these tests set). The source's `/permissions` owner trails a sale, so it never
/// decides: a new holder's restriction survives a source that still names the seller, and a
/// later transfer lets the source's settings and access in again. A copied access change bumps
/// `settings_version`; a disabled row takes no copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_owner_edit_here_is_kept_while_that_owner_holds_the_name() {
    use catalyst::comms::world_identity::WorldName;
    use catalyst::shared::identity::Address;
    use catalyst::worlds::core::store::{
        AccessSetting, WorldSettingsUpdate, store_access_for_owner, update_world_settings,
    };
    use sha2::Digest;

    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "set-here").await;
    let world = "kept.dcl.eth";
    let (seller, buyer, third) = (
        "0x00000000000000000000000000000000000000a1",
        "0x00000000000000000000000000000000000000b2",
        "0x00000000000000000000000000000000000000c3",
    );
    let permissions = |owner: &str, access: Value| json!({"owner": owner, "permissions": {"access": access}, "summary": {}});
    let holds = |owner: &'static str| {
        let pool = node.pool.clone();
        async move {
            sqlx::query("UPDATE worlds.worlds SET owner = $2 WHERE name = $1")
                .bind(world)
                .bind(owner)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    {
        let mut st = fake.state.lock();
        add_scene(&mut st, world, "K", "0,0", &[("k.txt", b"kept")]);
        st.settings.insert(
            world.to_string(),
            json!({"title": "Source", "settings_version": 1}),
        );
        st.permissions.insert(
            world.to_string(),
            permissions(seller, json!({"type": "unrestricted"})),
        );
    }
    let ctx = node.ctx().await;
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.synced, 1, "{summary:?}");
    assert_eq!(
        world_row(&node.pool, world).await.0.as_deref(),
        Some("Source")
    );
    holds(seller).await;

    // The seller retitles the world here; the source keeps its own title.
    update_world_settings(
        &node.pool,
        &WorldName::parse(world).unwrap(),
        &Address::parse(seller).unwrap(),
        Some(&Address::parse(seller).unwrap()),
        &WorldSettingsUpdate {
            title: Some("Mine".into()),
            ..WorldSettingsUpdate::default()
        },
        None,
    )
    .await
    .unwrap();
    let edited = world_row(&node.pool, world).await;
    assert_eq!(edited.0.as_deref(), Some("Mine"));
    let thumbnail = [&b"GIF89a"[..], &[42; 256 * 1024]].concat();
    let sha256 = hex::encode(sha2::Sha256::digest(&thumbnail));
    let cid = hash_bytes_v1(&thumbnail);
    {
        let mut st = fake.state.lock();
        st.settings.insert(
            world.to_string(),
            json!({"title": "Source", "thumbnail_hash": sha256, "settings_version": 1}),
        );
        st.blobs.insert(sha256.clone(), thumbnail);
    }
    for _ in 0..2 {
        let summary = node.pass(&ctx).await;
        assert_eq!(summary.scenes.unchanged, 1, "{summary:?}");
        assert_eq!(
            world_row(&node.pool, world).await,
            edited,
            "no revert, no bump"
        );
    }
    assert_eq!(
        set_here(&node.pool, world).await,
        (false, None, true, Some(seller.into()))
    );
    let (_, settings) = node.get(&format!("/world/{world}/settings")).await;
    assert!(settings.get("thumbnail_hash").is_none(), "{settings}");
    let alias: Option<(String, bool)> = sqlx::query_as(
        "SELECT blob_cid, mirror_expires_at > now() FROM worlds.thumbnail_aliases WHERE legacy_sha256 = $1",
    )
    .bind(&sha256)
    .fetch_optional(&node.pool)
    .await
    .unwrap();
    assert_eq!(alias, Some((cid, true)));
    sqlx::query(
        "UPDATE worlds.thumbnail_aliases SET mirror_expires_at = now() - interval '1 day'
         WHERE legacy_sha256 = $1",
    )
    .bind(&sha256)
    .execute(&node.pool)
    .await
    .unwrap();
    node.pass(&ctx).await;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT mirror_expires_at > now() FROM worlds.thumbnail_aliases WHERE legacy_sha256 = $1",
        )
        .bind(&sha256)
        .fetch_one(&node.pool)
        .await
        .unwrap()
    );

    // The source restricts the world: the copied access bumps the version even though the
    // source's settings counter is not ahead.
    fake.state.lock().permissions.insert(
        world.to_string(),
        permissions(seller, json!({"type": "allow-list", "wallets": [seller]})),
    );
    node.pass(&ctx).await;
    assert_eq!(access_type(&node, world).await, "allow-list");
    assert_eq!(world_row(&node.pool, world).await.2, edited.2 + 1);

    // A marked row from before the setter was recorded takes this node's holder as it.
    sqlx::query(
        "UPDATE worlds.worlds SET access_set_here = true, access_set_by = NULL WHERE name = $1",
    )
    .bind(world)
    .execute(&node.pool)
    .await
    .unwrap();
    node.pass(&ctx).await;
    assert_eq!(
        set_here(&node.pool, world).await,
        (true, Some(seller.into()), true, Some(seller.into()))
    );

    // A disabled row takes no copy.
    sqlx::query("UPDATE worlds.worlds SET blocked_since = timezone('UTC', now()) WHERE name = $1")
        .bind(world)
        .execute(&node.pool)
        .await
        .unwrap();
    {
        let mut st = fake.state.lock();
        st.settings.insert(
            world.to_string(),
            json!({"title": "Sold", "settings_version": 2}),
        );
        st.permissions.insert(
            world.to_string(),
            permissions(seller, json!({"type": "unrestricted"})),
        );
    }
    holds(buyer).await;
    let before = world_row(&node.pool, world).await;
    node.pass(&ctx).await;
    assert_eq!(world_row(&node.pool, world).await, before);
    sqlx::query("UPDATE worlds.worlds SET blocked_since = NULL WHERE name = $1")
        .bind(world)
        .execute(&node.pool)
        .await
        .unwrap();

    // The name sold to the buyer, who restricts it here, while the source still names the
    // seller and reports the world open: the buyer's restriction stays, and the seller's
    // settings give way to the source's.
    store_access_for_owner(
        &node.pool,
        &WorldName::parse(world).unwrap(),
        &Address::parse(buyer).unwrap(),
        &AccessSetting::AllowList {
            wallets: vec![buyer.into()],
            communities: Vec::new(),
        },
    )
    .await
    .unwrap();
    for _ in 0..2 {
        node.pass(&ctx).await;
        assert_eq!(
            access_type(&node, world).await,
            "allow-list",
            "the stale owner never opens it"
        );
    }
    assert_eq!(
        set_here(&node.pool, world).await,
        (true, Some(buyer.into()), false, None)
    );
    assert_eq!(
        world_row(&node.pool, world).await.0.as_deref(),
        Some("Sold")
    );
    // The source catching up changes nothing.
    fake.state.lock().permissions.insert(
        world.to_string(),
        permissions(buyer, json!({"type": "unrestricted"})),
    );
    node.pass(&ctx).await;
    assert_eq!(access_type(&node, world).await, "allow-list");

    // Sold again: the buyer's mark gives way to the source's access.
    holds(third).await;
    node.pass(&ctx).await;
    assert_eq!(
        set_here(&node.pool, world).await,
        (false, None, false, None)
    );
    assert_eq!(access_type(&node, world).await, "unrestricted");

    // Without an owner lookup (no policy), a mark is kept.
    store_access_for_owner(
        &node.pool,
        &WorldName::parse(world).unwrap(),
        &Address::parse(third).unwrap(),
        &AccessSetting::AllowList {
            wallets: vec![third.into()],
            communities: Vec::new(),
        },
    )
    .await
    .unwrap();
    holds(seller).await;
    run_pass(
        &node.client,
        &node.pool,
        &node.storage,
        &node.settings,
        None,
        &ctx,
    )
    .await
    .expect("mirror pass");
    assert_eq!(access_type(&node, world).await, "allow-list");

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// Upstream changes a world's settings and access without a deployment and bumps
/// `settings_version` (`worlds-manager.ts:143-164`, `:768-776`), and its `/index` carries neither,
/// so a pass that finds every scene held still reads the settings and the `/scenes` listing:
/// a settings edit lands, a first pass without a settings answer is caught up, and rows written
/// before the listing's times, chain and deployer were kept take them. The copied version never
/// goes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unchanged_mirrored_world_takes_settings_and_listing_updates() {
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "unchanged").await;
    let world = "still.dcl.eth";
    let id = add_scene(
        &mut fake.state.lock(),
        world,
        "S",
        "0,0",
        &[("s.txt", b"still")],
    );
    let ctx = node.ctx().await;

    // 1. No settings answer and a listing without times or chain: the `/about` fallback.
    let summary = node.pass(&ctx).await;
    assert_eq!(summary.scenes.synced, 1, "{summary:?}");
    assert_eq!(
        world_row(&node.pool, world).await,
        (None, Some(43200), 0),
        "the source's /about fixed hour"
    );
    assert_eq!(node.scene_rows(world).await[0].1, ZERO_ADDRESS);

    // 2. Nothing redeployed; the source now answers settings and lists the deployment's
    // times, chain and deployer.
    let chain = chain(DEPLOYER_KEY, &id, &id).await;
    {
        let mut st = fake.state.lock();
        st.settings.insert(
            world.to_string(),
            json!({"title": "Still", "skybox_time": null, "settings_version": 3}),
        );
        let scene = scene_mut(&mut st, world, &id);
        scene.chain = chain.clone();
        scene.deployer = Some(address(DEPLOYER_KEY));
        scene.created_at = Some("2026-01-02T03:04:05.000Z".into());
        scene.size = "77".into();
    }
    let about_before = about_calls(&fake, world);
    let summary = node.pass(&ctx).await;
    assert_eq!(
        (summary.scenes.synced, summary.scenes.unchanged),
        (0, 1),
        "{summary:?}"
    );
    assert_eq!(about_calls(&fake, world), about_before, "no /about read");
    assert_eq!(
        world_row(&node.pool, world).await,
        (Some("Still".into()), None, 3)
    );
    let (_, scenes) = node.get(&format!("/world/{world}/scenes")).await;
    let row = &scenes["scenes"][0];
    assert_eq!(row["deployer"], json!(address(DEPLOYER_KEY)), "{scenes}");
    assert_eq!(row["deploymentAuthChain"], chain);
    assert_eq!(row["createdAt"], "2026-01-02T03:04:05.000Z");
    assert_eq!(row["size"], "77");

    // 3. A settings edit upstream, no deployment.
    fake.state.lock().settings.insert(
        world.to_string(),
        json!({"title": "Edited", "skybox_time": 600, "settings_version": 4}),
    );
    node.pass(&ctx).await;
    assert_eq!(
        world_row(&node.pool, world).await,
        (Some("Edited".into()), Some(600), 4)
    );

    // 4. A row ahead of its source (bumped by earlier ingests) never goes back: an unchanged
    // answer leaves it, a change moves it one past.
    sqlx::query("UPDATE worlds.worlds SET settings_version = 9 WHERE name = $1")
        .bind(world)
        .execute(&node.pool)
        .await
        .unwrap();
    node.pass(&ctx).await;
    assert_eq!(world_row(&node.pool, world).await.2, 9);
    fake.state.lock().settings.insert(
        world.to_string(),
        json!({"title": "Again", "skybox_time": 600, "settings_version": 5}),
    );
    node.pass(&ctx).await;
    assert_eq!(
        world_row(&node.pool, world).await,
        (Some("Again".into()), Some(600), 10)
    );

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}

/// The mirror checks a legacy thumbnail's SHA-256 and stores it under its CIDv1.
/// The worlds mount also serves the saved hex URL of a verified multi-chunk image.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mirrored_world_holds_the_thumbnail_its_settings_name() {
    use sha2::Digest;
    let Some(scratch) = db::scratch_database().await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return;
    };
    let fake = start_fake().await;
    let node = Node::new(scratch.pool.clone(), &fake.base, "thumbs").await;
    let png = [
        &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a][..],
        &[7u8; 300_000],
    ]
    .concat();
    let sha = hex::encode(sha2::Sha256::digest(&png));
    let text = b"not an image".to_vec();
    let text_sha = hex::encode(sha2::Sha256::digest(&text));
    {
        let mut st = fake.state.lock();
        for (world, key) in [
            ("upload.dcl.eth", sha.as_str()),
            ("text.dcl.eth", text_sha.as_str()),
            ("missing.dcl.eth", &"0".repeat(64)),
        ] {
            add_scene(&mut st, world, "T", "0,0", &[("t.txt", world.as_bytes())]);
            st.settings.insert(
                world.to_string(),
                json!({"title": "Thumb", "thumbnail_hash": key, "settings_version": 1}),
            );
        }
        st.blobs.insert(sha.clone(), png.clone());
        st.blobs.insert(text_sha.clone(), text);
    }
    let summary = node.pass(&node.ctx().await).await;
    assert_eq!(summary.scenes.synced, 3, "{summary:?}");

    let cid = hash_bytes_v1(&png);
    let (_, settings) = node.get("/world/upload.dcl.eth/settings").await;
    assert_eq!(settings["thumbnail_hash"], json!(cid), "{settings}");
    assert_eq!(
        node.storage.retrieve(&cid).await.unwrap().as_deref(),
        Some(&png[..])
    );
    let content_state = Arc::new(catalyst::content::ContentState::new(
        node.pool.clone(),
        catalyst::content::Settings::for_tests(),
        node.storage.clone(),
    ));
    let content = Router::new()
        .route(
            "/worlds-content-server/contents/{hash}",
            get(catalyst::content::get_content::get_world_content),
        )
        .with_state(content_state.clone());
    let get_legacy = |hash: &str| {
        content.clone().oneshot(
            Request::get(format!("/worlds-content-server/contents/{hash}"))
                .body(Body::empty())
                .unwrap(),
        )
    };
    let response = get_legacy(&sha).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["etag"], format!("\"{sha}\""));
    assert_eq!(
        axum::body::to_bytes(response.into_body(), png.len())
            .await
            .unwrap(),
        png.as_slice()
    );
    assert_eq!(
        get_legacy(&text_sha).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    content_state.denylist.add(&cid);
    assert_eq!(
        get_legacy(&sha).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    content_state.denylist.remove(&cid);
    for world in ["text.dcl.eth", "missing.dcl.eth"] {
        let (_, settings) = node.get(&format!("/world/{world}/settings")).await;
        assert_eq!(settings["title"], "Thumb", "{settings}");
        assert!(
            settings.get("thumbnail_hash").is_none(),
            "{world}: {settings}"
        );
    }

    // A world imported before alias tracking gets the mapping from its held CID
    // even when the source no longer serves the hex URL.
    sqlx::query("DELETE FROM worlds.thumbnail_aliases WHERE legacy_sha256 = $1")
        .bind(&sha)
        .execute(&node.pool)
        .await
        .unwrap();
    fake.state.lock().blobs.remove(&sha);
    node.pass(&node.ctx().await).await;
    let (_, settings) = node.get("/world/upload.dcl.eth/settings").await;
    assert_eq!(settings["thumbnail_hash"], json!(cid), "{settings}");
    assert_eq!(get_legacy(&sha).await.unwrap().status(), StatusCode::OK);

    // A row that stored the source's hex key itself takes the held copy on the next pass.
    sqlx::query("UPDATE worlds.worlds SET thumbnail_hash = $2 WHERE name = $1")
        .bind("upload.dcl.eth")
        .bind(&sha)
        .execute(&node.pool)
        .await
        .unwrap();
    fake.state.lock().blobs.insert(sha.clone(), png.clone());
    node.pass(&node.ctx().await).await;
    let (_, settings) = node.get("/world/upload.dcl.eth/settings").await;
    assert_eq!(settings["thumbnail_hash"], json!(cid), "{settings}");

    // A thumbnail the source names but fails to serve keeps the stored one and its version.
    let version = world_row(&node.pool, "upload.dcl.eth").await.2;
    fake.state.lock().settings.insert(
        "upload.dcl.eth".to_string(),
        json!({"title": "Thumb", "thumbnail_hash": "1".repeat(64), "settings_version": 1}),
    );
    node.pass(&node.ctx().await).await;
    let (_, settings) = node.get("/world/upload.dcl.eth/settings").await;
    assert_eq!(settings["thumbnail_hash"], json!(cid), "{settings}");
    assert_eq!(world_row(&node.pool, "upload.dcl.eth").await.2, version);

    // A saved hex key keeps its bytes even after the source clears the thumbnail.
    fake.state.lock().settings.insert(
        "upload.dcl.eth".to_string(),
        json!({"title": "Thumb", "settings_version": version + 1}),
    );
    node.pass(&node.ctx().await).await;
    let (_, settings) = node.get("/world/upload.dcl.eth/settings").await;
    assert!(settings.get("thumbnail_hash").is_none(), "{settings}");
    assert_eq!(get_legacy(&sha).await.unwrap().status(), StatusCode::OK);
    let pinned = catalyst::storage::gc::referenced_among(
        &node.pool,
        catalyst::storage::gc::Pins::new(&node.storage, &[]),
        std::slice::from_ref(&cid),
    )
    .await
    .unwrap();
    assert!(pinned.contains(&cid));

    node.jobs.shutdown(std::time::Duration::from_secs(1)).await;
    drop(node);
    scratch.teardown().await;
}
