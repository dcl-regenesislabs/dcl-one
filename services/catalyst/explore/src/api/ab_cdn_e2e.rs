//! `/ab-cdn` end to end over two replicas: two node states built by
//! `State::new` (the Postgres publication ledger and the node's holdings) on
//! one scratch database and one `ASSET_BUNDLES_DIR`, each served through the
//! real router, with loopback stand-ins for the upstream CDN and the
//! conversion results. Skipped without `CATALYST_TEST_DATABASE_URL`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use parking_lot::Mutex;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use super::ab_cdn::RESULT_IN_FLIGHT;
use super::tests::{ScratchDb, scratch_database};
use super::{Settings, Shared, Sources, State, router};
use crate::content::ContentState;
use crate::publication::Record;
use crate::publication::manifests::Put;

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NO_CACHE: &str = "private, max-age=0, no-cache";

/// What a stand-in CDN answers for one request.
#[derive(Clone)]
enum Answer {
    Body(Vec<u8>),
    Status(u16),
    /// Announces `.1` bytes, sends the body and closes.
    Short(Vec<u8>, usize),
    Gzip(Vec<u8>),
    /// Announces more than the route's body cap.
    Oversized,
    /// Fixed at arrival, sent once the gate gives a permit.
    Gated(Arc<tokio::sync::Semaphore>, Box<Answer>),
    Delayed(Duration, Box<Answer>),
}

/// A loopback CDN over raw HTTP/1.1, one request per connection: per key a
/// queue of one-off answers, then a standing answer, else 404.
struct Cdn {
    origin: String,
    standing: Mutex<HashMap<String, Answer>>,
    once: Mutex<HashMap<String, VecDeque<Answer>>>,
    hits: Mutex<HashMap<String, usize>>,
    encodings: Mutex<Vec<String>>,
}

impl Cdn {
    async fn start() -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cdn = Arc::new(Self {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            standing: Default::default(),
            once: Default::default(),
            hits: Default::default(),
            encodings: Default::default(),
        });
        let serving = cdn.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serving.clone().answer(socket));
            }
        });
        cdn
    }

    fn set(&self, key: &str, answer: Answer) {
        self.standing.lock().insert(key.to_string(), answer);
    }

    fn body(&self, key: &str, body: &[u8]) {
        self.set(key, Answer::Body(body.to_vec()));
    }

    fn then(&self, key: &str, answer: Answer) {
        self.once
            .lock()
            .entry(key.to_string())
            .or_default()
            .push_back(answer);
    }

    fn hits(&self, key: &str) -> usize {
        self.hits.lock().get(key).copied().unwrap_or(0)
    }

    async fn wait_hits(&self, key: &str, at_least: usize) {
        self.wait_asked(&[key], at_least).await;
    }

    /// Waits until `keys` have been asked `at_least` times between them.
    async fn wait_asked(&self, keys: &[impl AsRef<str>], at_least: usize) {
        let asked = || {
            keys.iter()
                .map(|key| self.hits(key.as_ref()))
                .sum::<usize>()
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            while asked() < at_least {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let shown = keys.first().map_or("", AsRef::as_ref);
            let others = match keys.len().saturating_sub(1) {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            };
            panic!("{shown}{others} asked {} times, never {at_least}", asked())
        });
    }

    async fn answer(self: Arc<Self>, mut socket: tokio::net::TcpStream) {
        let mut head = Vec::new();
        let mut buf = [0u8; 2048];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match socket.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => head.extend_from_slice(&buf[..n]),
            }
        }
        let head = String::from_utf8_lossy(&head).to_string();
        let key = head
            .split(' ')
            .nth(1)
            .unwrap_or("/")
            .trim_start_matches('/')
            .to_string();
        let encoding = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("accept-encoding")
                    .then(|| value.trim().to_string())
            })
            .unwrap_or_default();
        self.encodings.lock().push(encoding);
        *self.hits.lock().entry(key.clone()).or_default() += 1;
        let once = self.once.lock().get_mut(&key).and_then(VecDeque::pop_front);
        let mut answer = once
            .or_else(|| self.standing.lock().get(&key).cloned())
            .unwrap_or(Answer::Status(404));
        let bytes = loop {
            match answer {
                Answer::Gated(gate, next) => {
                    let _permit = gate.acquire().await;
                    answer = *next;
                }
                Answer::Delayed(delay, next) => {
                    tokio::time::sleep(delay).await;
                    answer = *next;
                }
                Answer::Body(body) => break raw(200, &[], body.len(), &body),
                Answer::Status(status) => break raw(status, &[], 0, &[]),
                Answer::Short(body, announced) => break raw(200, &[], announced, &body),
                Answer::Gzip(body) => {
                    break raw(200, &[("Content-Encoding", "gzip")], body.len(), &body);
                }
                Answer::Oversized => break raw(200, &[], super::ab_cdn::BODY_CAP + 1, b"x"),
            }
        };
        let _ = socket.write_all(&bytes).await;
        let _ = socket.shutdown().await;
    }
}

fn raw(status: u16, headers: &[(&str, &str)], length: usize, body: &[u8]) -> Vec<u8> {
    let mut out =
        format!("HTTP/1.1 {status} X\r\nContent-Length: {length}\r\nConnection: close\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(what: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "catalyst-ab-cdn-e2e-{what}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One replica: its state and router.
struct Pod {
    state: Shared,
    app: Router,
    _tmp: TmpDir,
}

impl Pod {
    /// A replica over `pool` publishing into `mount`, reading `upstream`
    /// first and `results` next.
    async fn start(pool: PgPool, mount: &Path, upstream: &Cdn, results: &Cdn) -> Self {
        Self::with(pool, mount, upstream, results, |_| {}).await
    }

    async fn with(
        pool: PgPool,
        mount: &Path,
        upstream: &Cdn,
        results: &Cdn,
        adjust: impl FnOnce(&mut Settings),
    ) -> Self {
        let tmp = TmpDir::new("pod");
        let mut settings = Settings::for_tests(Sources {
            lists: String::new(),
            denylist: String::new(),
            feature_flags: String::new(),
            registry: String::new(),
            ab_cdn: upstream.origin.clone(),
            satellite_maps: String::new(),
        });
        settings.ab_cdn_cache_dir = tmp.0.join("cache");
        settings.ab_cdn_publication_dir = Some(mount.to_path_buf());
        settings.ab_cdn_results = results.origin.clone();
        adjust(&mut settings);
        let storage = Arc::new(
            crate::storage::Storage::from_config(&tmp.0.join("storage"))
                .await
                .unwrap(),
        );
        let content = Arc::new(ContentState::new(
            pool.clone(),
            crate::content::Settings::for_tests(),
            storage,
        ));
        let state = State::new(settings, pool, crate::http::Outbound::for_tests(), content)
            .await
            .unwrap();
        let app = router(state.clone());
        Self {
            state,
            app,
            _tmp: tmp,
        }
    }

    async fn get(&self, key: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        self.call("GET", key, &[]).await
    }

    async fn call(
        &self,
        method: &str,
        key: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/ab-cdn/{key}"));
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = self
            .app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, headers, body.to_vec())
    }

    /// Waits until its publications and manifest refreshes have ended.
    async fn settled(&self) {
        self.state.ab_cdn.landed().await;
        self.state.ab_cdn.refreshed().await;
    }

    /// Reloads its content denylist from `content.denylist`, as its reload job does.
    async fn reload_denylist(&self) {
        self.state.content.load_denylist().await.unwrap();
    }
}

/// Two replicas sharing one database and one mount.
struct Fleet {
    db: ScratchDb,
    mount: TmpDir,
    upstream: Arc<Cdn>,
    results: Arc<Cdn>,
    a: Pod,
    b: Pod,
}

impl Fleet {
    async fn start() -> Option<Self> {
        let Some(db) = scratch_database().await else {
            crate::publication::no_test_database();
            return None;
        };
        let mount = TmpDir::new("mount");
        let (upstream, results) = (Cdn::start().await, Cdn::start().await);
        let a = Pod::start(db.pool.clone(), &mount.0, &upstream, &results).await;
        let b = Pod::start(db.second_pool().await, &mount.0, &upstream, &results).await;
        Some(Self {
            db,
            mount,
            upstream,
            results,
            a,
            b,
        })
    }

    /// The ledger's row of `key`: its record and generation.
    async fn row(&self, key: &str) -> Option<(Record, i64)> {
        let row: Option<(Vec<u8>, i64, i64)> = sqlx::query_as(
            "SELECT sha256, size, generation FROM ops.file_publications \
             WHERE namespace = 'asset-bundles' AND key = $1",
        )
        .bind(key)
        .fetch_optional(&self.db.pool)
        .await
        .unwrap();
        row.map(|(sha256, size, generation)| {
            let record = Record {
                sha256: sha256.try_into().unwrap(),
                size: u64::try_from(size).unwrap(),
            };
            (record, generation)
        })
    }

    async fn rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM ops.file_publications")
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    /// The bytes on the mount at `key`.
    fn file(&self, key: &str) -> Option<Vec<u8>> {
        std::fs::read(self.mount.0.join(key)).ok()
    }

    /// The stored manifest at `key`: its body (none for a tombstone) and generation.
    async fn manifest_row(&self, key: &str) -> Option<(Option<Vec<u8>>, i64)> {
        sqlx::query_as("SELECT body, generation FROM ops.asset_bundle_manifests WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.db.pool)
            .await
            .unwrap()
    }

    async fn manifest_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM ops.asset_bundle_manifests")
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    /// Asserts the manifest at `key` is stored with `body`, in its row and
    /// not on the mount.
    async fn assert_stored(&self, key: &str, body: &[u8]) {
        let (stored, _) = self
            .manifest_row(key)
            .await
            .unwrap_or_else(|| panic!("{key} row"));
        assert_eq!(stored.as_deref(), Some(body), "{key} stored");
        assert_eq!(self.file(key), None, "{key} is not a file");
        assert_eq!(self.row(key).await, None, "{key} has no ledger row");
    }

    /// Asserts `key` is published with `body`: the file and its row.
    async fn assert_published(&self, key: &str, body: &[u8]) {
        assert_eq!(self.file(key).as_deref(), Some(body), "{key} on the mount");
        let (record, _) = self.row(key).await.unwrap_or_else(|| panic!("{key} row"));
        assert_eq!(record, Record::of(body), "{key} recorded");
    }

    async fn assert_unpublished(&self, key: &str) {
        assert_eq!(self.file(key), None, "{key} on the mount");
        assert_eq!(self.row(key).await, None, "{key} row");
    }

    /// Ages each replica's memory copy of the rewritten `key` past its lifetime.
    fn expire(&self, key: &str) {
        self.a.state.ab_cdn.expire_rewritten(key);
        self.b.state.ab_cdn.expire_rewritten(key);
    }

    async fn settled(&self) {
        self.a.settled().await;
        self.b.settled().await;
    }

    async fn teardown(self) {
        let Self { db, a, b, .. } = self;
        drop((a, b));
        db.teardown().await;
    }
}

/// A key gone upstream while the conversion results fail or do not answer
/// is a quick 404, asked of neither source again for a short while; a
/// manifest key too. Results reads that do not answer hold slots of their
/// own, never the upstream's: a key the upstream has is served at once.
#[tokio::test]
async fn a_results_outage_answers_gone_keys_404_and_holds_no_upstream_slot() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let quick = Pod::with(
        f.db.pool.clone(),
        &f.mount.0,
        &f.upstream,
        &f.results,
        |s| {
            s.ab_cdn_results_wait = Duration::from_millis(300);
        },
    )
    .await;
    let never = Arc::new(tokio::sync::Semaphore::new(0));
    let failing = "v49/assets/failing_mac";
    let hanging = "v49/assets/hanging_mac";
    let manifest = format!("manifest/{}_mac.json", cid("resultsdown"));
    f.results.set(failing, Answer::Status(500));
    f.results.set(
        hanging,
        Answer::Gated(never.clone(), Box::new(Answer::Status(200))),
    );
    f.results.set(&manifest, Answer::Status(503));
    for key in [failing, hanging, manifest.as_str()] {
        let started = tokio::time::Instant::now();
        assert_eq!(quick.get(key).await.0, StatusCode::NOT_FOUND, "{key}");
        assert!(started.elapsed() < Duration::from_secs(5), "{key}");
        assert_eq!(quick.get(key).await.0, StatusCode::NOT_FOUND, "{key}");
        assert_eq!(f.upstream.hits(key), 1, "{key}: remembered a short while");
    }

    // A results CDN that never answers, asked for more keys than the
    // upstream has slots: a key the upstream has is still served at once.
    let slow = Arc::new(
        Pod::with(
            f.db.pool.clone(),
            &f.mount.0,
            &f.upstream,
            &f.results,
            |s| {
                s.ab_cdn_results_wait = Duration::from_secs(60);
            },
        )
        .await,
    );
    let keys: Vec<_> = (0..24)
        .map(|n| format!("v49/assets/stuck{n}_mac"))
        .collect();
    let stuck: Vec<_> = keys
        .iter()
        .map(|key| {
            f.results.set(
                key,
                Answer::Gated(never.clone(), Box::new(Answer::Status(200))),
            );
            let (pod, key) = (slow.clone(), key.clone());
            tokio::spawn(async move { pod.get(&key).await.0 })
        })
        .collect();
    // Which keys get the results slots is not ordered: wait for them all to be taken.
    f.upstream.wait_asked(&keys, keys.len()).await;
    f.results.wait_asked(&keys, RESULT_IN_FLIGHT).await;
    f.upstream.body("v49/assets/found_mac", b"found");
    let started = tokio::time::Instant::now();
    let (status, _, body) = slow.get("v49/assets/found_mac").await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, &b"found"[..]));
    assert!(started.elapsed() < Duration::from_secs(5));
    for request in &stuck {
        request.abort();
    }
    for request in stuck {
        let _ = request.await;
    }
    drop((quick, slow));
    f.teardown().await;
}

/// A canonical CIDv1 named by `tag` (letters a-z only).
fn cid(tag: &str) -> String {
    format!("bafk{tag}{}", "q".repeat(56 - tag.len()))
}

fn manifest(files: &[&str]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "version": "v49", "files": files, "exitCode": 0 }))
        .unwrap()
}

/// A live content deployment of `entity`; `deleted` marks it overwritten.
async fn deploy(pool: &PgPool, entity: &str, deleted: bool) {
    sqlx::query(
        "INSERT INTO content.deployments \
           (id, deployer_address, version, entity_type, entity_id, entity_timestamp, \
            entity_pointers, local_timestamp, auth_chain, deleter_deployment) \
         SELECT n, '0xaa', 'v3', 'scene', $1, now(), ARRAY['0,0'], now(), '[]', \
                CASE WHEN $2 THEN n ELSE NULL END \
         FROM (SELECT coalesce(max(id), 0) + 1 AS n FROM content.deployments) next",
    )
    .bind(entity)
    .bind(deleted)
    .execute(pool)
    .await
    .unwrap();
}

/// A scene of the world `world`, blocked or not.
async fn world_scene(pool: &PgPool, world: &str, blocked: bool, entity: &str) {
    sqlx::query(
        "INSERT INTO worlds.worlds (name, blocked_since) \
         VALUES ($1, CASE WHEN $2 THEN now() ELSE NULL END) ON CONFLICT DO NOTHING",
    )
    .bind(world)
    .bind(blocked)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO worlds.world_scenes \
           (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
         VALUES ($1, $2, '[]', '{}', '0xaa', ARRAY['0,0'], 1)",
    )
    .bind(world)
    .bind(entity)
    .execute(pool)
    .await
    .unwrap();
}

/// A held entity published on pod A (its manifest with a scene bundle, a
/// source file and a LOD key) is served by pod B from the mount, and its
/// manifest from its row, with the upstream and the results failing: every
/// key `published`, each with its
/// family's `Cache-Control`. HEAD answers the headers with no body, and a
/// `Range` request gets the whole body (no 206).
#[tokio::test]
async fn a_held_entity_published_on_one_replica_is_served_by_the_other_from_the_mount() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("held");
    deploy(&f.db.pool, &entity, false).await;
    let manifest_key = format!("manifest/{entity}_mac.json");
    let bundle = "v49/assets/bundlea_mac";
    let source = format!("v49/{entity}/scene.json");
    let lod = format!("LOD/1/{entity}_1_mac");
    let body = manifest(&["bundlea_mac"]);
    f.upstream.body(&manifest_key, &body);
    f.upstream.body(bundle, b"bundle a");
    f.upstream.body(&source, b"{\"scene\":1}");
    f.upstream.body(&lod, b"lod 1");

    let (status, headers, got) = f.a.get(&manifest_key).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got, body);
    assert_eq!(headers["x-ab-cdn-source"], "upstream");
    assert_eq!(headers[header::CACHE_CONTROL], NO_CACHE);
    for key in [source.as_str(), lod.as_str()] {
        let (status, headers, _) = f.a.get(key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "upstream", "{key}");
        assert_eq!(headers[header::CACHE_CONTROL], IMMUTABLE, "{key}");
    }
    f.settled().await;
    f.assert_stored(&manifest_key, &body).await;
    f.assert_published(bundle, b"bundle a").await;
    f.assert_published(&source, b"{\"scene\":1}").await;
    f.assert_published(&lod, b"lod 1").await;
    let staged = f.mount.0.join(crate::publication::STAGING_DIR);
    assert!(
        std::fs::read_dir(&staged).map_or(true, |mut d| d.next().is_none()),
        "nothing left in staging"
    );

    for cdn in [&f.upstream, &f.results] {
        for key in [manifest_key.as_str(), bundle, source.as_str(), lod.as_str()] {
            cdn.set(key, Answer::Status(500));
        }
    }
    let asked = f.upstream.hits(bundle) + f.upstream.hits(&source) + f.upstream.hits(&lod);
    for (key, expected, cache_control, content_type) in [
        (
            manifest_key.as_str(),
            body.as_slice(),
            NO_CACHE,
            "application/json",
        ),
        (
            bundle,
            b"bundle a".as_slice(),
            IMMUTABLE,
            "application/wasm",
        ),
        (
            source.as_str(),
            b"{\"scene\":1}".as_slice(),
            IMMUTABLE,
            "application/json",
        ),
        (
            lod.as_str(),
            b"lod 1".as_slice(),
            IMMUTABLE,
            "application/wasm",
        ),
    ] {
        let (status, headers, got) = f.b.get(key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(got, expected, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "published", "{key}");
        assert_eq!(headers[header::CACHE_CONTROL], cache_control, "{key}");
        assert_eq!(headers[header::CONTENT_TYPE], content_type, "{key}");
    }
    assert_eq!(
        f.upstream.hits(bundle) + f.upstream.hits(&source) + f.upstream.hits(&lod),
        asked,
        "pod B asked no source for a published file"
    );

    let (status, headers, got) = f.b.call("HEAD", bundle, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(got.is_empty(), "HEAD has no body");
    assert_eq!(headers[header::CACHE_CONTROL], IMMUTABLE);
    let (status, headers, got) = f.b.call("GET", bundle, &[("range", "bytes=0-1")]).await;
    assert_eq!(status, StatusCode::OK, "a range is not honoured");
    assert_eq!(got, b"bundle a");
    assert!(headers.get(header::CONTENT_RANGE).is_none());
    f.teardown().await;
}

/// HEAD on a cold held key reads the whole body upstream and publishes it,
/// as a GET does.
#[tokio::test]
async fn a_head_miss_reads_and_publishes_the_whole_body() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("head");
    deploy(&f.db.pool, &entity, false).await;
    let key = format!("v49/{entity}/model_mac");
    f.upstream.body(&key, b"model");
    let (status, headers, got) = f.a.call("HEAD", &key, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(got.is_empty());
    assert_eq!(headers["x-ab-cdn-source"], "upstream");
    assert_eq!(f.upstream.hits(&key), 1);
    f.settled().await;
    f.assert_published(&key, b"model").await;
    f.teardown().await;
}

/// Only held entities are written. An overwritten deployment's and a
/// blocked world's manifest, files and LOD keys, a scene bundle asked for
/// alone, a flat `v<n>/<cid>_<platform>` and a key of an unknown entity are
/// served from the upstream on both replicas and leave no file and no row;
/// an unblocked world's scene file (the control) is published.
#[tokio::test]
async fn keys_of_entities_not_held_and_lone_scene_bundles_are_streamed_and_never_written() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let (overwritten, blocked, open, unknown) =
        (cid("over"), cid("blocked"), cid("open"), cid("unknown"));
    deploy(&f.db.pool, &overwritten, true).await;
    world_scene(&f.db.pool, "shut.dcl.eth", true, &blocked).await;
    world_scene(&f.db.pool, "open.dcl.eth", false, &open).await;
    let mut streamed = vec![
        "v49/assets/lonebundle_mac".to_string(),
        format!("v49/{unknown}_mac"),
        format!("v49/{unknown}/scene.json"),
    ];
    for entity in [&overwritten, &blocked] {
        streamed.push(format!("manifest/{entity}_mac.json"));
        streamed.push(format!("v49/{entity}/scene.json"));
        streamed.push(format!("LOD/1/{entity}_1_mac"));
    }
    for key in &streamed {
        let body = if key.starts_with("manifest/") {
            manifest(&["lonebundle_mac"])
        } else {
            key.as_bytes().to_vec()
        };
        f.upstream.body(key, &body);
    }
    let control = format!("v49/{open}/scene.json");
    f.upstream.body(&control, b"open");

    for pod in [&f.a, &f.b] {
        for key in &streamed {
            let (status, headers, _) = pod.get(key).await;
            assert_eq!(status, StatusCode::OK, "{key}");
            assert_eq!(headers["x-ab-cdn-source"], "upstream", "{key}");
        }
        pod.settled().await;
    }
    for key in &streamed {
        f.assert_unpublished(key).await;
        assert_eq!(f.upstream.hits(key), 2, "{key} read once per replica");
    }
    let (status, _, _) = f.b.get(&control).await;
    assert_eq!(status, StatusCode::OK);
    f.settled().await;
    f.assert_published(&control, b"open").await;
    assert_eq!(f.rows().await, 1, "only the held entity's file has a row");
    assert_eq!(f.manifest_rows().await, 0);
    f.teardown().await;
}

/// A stored manifest past its 60 s lifetime asks the upstream first on
/// either replica: gone upstream but found on the conversion results is
/// served from them; an upstream failure, and gone from both, serve the
/// stored row. No answer of a source retires or rewrites the row, and a
/// rewritten key's sources are asked again on every request past its
/// lifetime.
#[tokio::test]
async fn a_manifest_past_its_lifetime_asks_both_sources_and_a_404_retires_nothing() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("revalidated");
    deploy(&f.db.pool, &entity, false).await;
    let key = format!("manifest/{entity}_mac.json");
    let body = manifest(&["revbundle_mac"]);
    f.upstream.body(&key, &body);
    f.upstream.body("v49/assets/revbundle_mac", b"rev");
    assert_eq!(f.a.get(&key).await.0, StatusCode::OK);
    f.settled().await;
    f.assert_stored(&key, &body).await;
    let (_, generation) = f.manifest_row(&key).await.unwrap();

    // Gone upstream, found on the results.
    f.upstream.set(&key, Answer::Status(404));
    f.results.body(&key, &body);
    for pod in [&f.a, &f.b] {
        f.expire(&key);
        let (status, headers, got) = pod.get(&key).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(got, body);
        assert_eq!(headers["x-ab-cdn-source"], "upstream");
        pod.settled().await;
    }
    assert_eq!(f.results.hits(&key), 2);

    // An upstream failure, then gone from both: the stored row.
    for (upstream, results) in [(500, 200), (404, 404), (403, 404)] {
        f.upstream.set(&key, Answer::Status(upstream));
        if results != 200 {
            f.results.set(&key, Answer::Status(results));
        }
        let asked = f.upstream.hits(&key);
        for pod in [&f.a, &f.b, &f.a] {
            f.expire(&key);
            let (status, headers, got) = pod.get(&key).await;
            assert_eq!(status, StatusCode::OK, "{upstream}");
            assert_eq!(got, body);
            assert_eq!(headers["x-ab-cdn-source"], "published", "{upstream}");
        }
        assert_eq!(f.upstream.hits(&key), asked + 3, "asked every time");
    }
    f.settled().await;
    f.assert_stored(&key, &body).await;
    assert_eq!(
        f.manifest_row(&key).await.unwrap().1,
        generation,
        "neither retired nor rewritten"
    );
    f.teardown().await;
}

/// Pod B fetches a rewritten manifest and starts its refresh; pod A retires
/// the manifest (its entity is denied) before B's refresh stores it. The
/// tombstone's generation refuses B's write, and B's memory copy keeps
/// serving the fetched manifest until its lifetime ends.
#[tokio::test]
async fn a_retirement_on_one_replica_refuses_a_refresh_the_other_started_before_it() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("raced");
    deploy(&f.db.pool, &entity, false).await;
    let key = format!("manifest/{entity}_mac.json");
    let (v1, v2) = (manifest(&["one_mac"]), manifest(&["two_mac"]));
    f.upstream.body(&key, &v1);
    f.upstream.body("v49/assets/one_mac", b"one");
    assert_eq!(f.a.get(&key).await.0, StatusCode::OK);
    f.settled().await;
    f.assert_stored(&key, &v1).await;
    let (_, generation) = f.manifest_row(&key).await.unwrap();

    f.expire(&key);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    f.upstream.body(&key, &v2);
    f.upstream.set(
        "v49/assets/two_mac",
        Answer::Gated(gate.clone(), Box::new(Answer::Body(b"two".to_vec()))),
    );
    let (status, _, got) = f.b.get(&key).await;
    assert_eq!((status, got.as_slice()), (StatusCode::OK, v2.as_slice()));
    f.upstream.wait_hits("v49/assets/two_mac", 1).await;

    crate::content::denylist::add(&f.db.pool, &entity, "test")
        .await
        .unwrap();
    f.a.reload_denylist().await;
    assert_eq!(f.a.get(&key).await.0, StatusCode::NOT_FOUND);
    let tombstone = f.manifest_row(&key).await.unwrap();
    assert_eq!(tombstone.0, None);
    assert!(tombstone.1 > generation);

    gate.add_permits(1);
    f.settled().await;
    assert_eq!(
        f.manifest_row(&key).await,
        Some(tombstone),
        "the tombstone stands"
    );
    let (status, headers, got) = f.b.get(&key).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "B's memory copy, within its lifetime"
    );
    assert_eq!(got, v2);
    assert_eq!(headers["x-ab-cdn-source"], "store");
    f.teardown().await;
}

/// Pod B's read of an immutable key gets other bytes than pod A published
/// meanwhile: B serves the published copy and the record stands.
#[tokio::test]
async fn conflicting_bytes_for_an_immutable_key_serve_the_published_copy() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("conflict");
    deploy(&f.db.pool, &entity, false).await;
    let key = format!("v49/{entity}/model_mac");
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    f.upstream.then(
        &key,
        Answer::Gated(gate.clone(), Box::new(Answer::Body(b"other".to_vec()))),
    );
    f.upstream.body(&key, b"first");
    let b = {
        let (app, key) = (f.b.app.clone(), key.clone());
        tokio::spawn(async move {
            let resp = app
                .oneshot(
                    Request::get(format!("/ab-cdn/{key}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, body.to_vec())
        })
    };
    f.upstream.wait_hits(&key, 1).await;
    let (status, _, got) = f.a.get(&key).await;
    assert_eq!((status, got.as_slice()), (StatusCode::OK, &b"first"[..]));
    f.a.settled().await;
    f.assert_published(&key, b"first").await;
    gate.add_permits(1);
    let (status, got) = b.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got, b"first", "the published copy wins");
    f.settled().await;
    f.assert_published(&key, b"first").await;
    f.teardown().await;
}

/// An entity denylisted after its publication answers 404 for its
/// manifest, files and LOD keys on both replicas and is retired (rows
/// deleted, the manifest a tombstone, files gone), and so is the scene
/// bundle only its manifest listed; the one another held entity's manifest
/// also lists stays, served by both. Lifted from the denylist, its files
/// are published again on request.
#[tokio::test]
async fn an_entity_denied_after_publication_is_404_and_retired_on_both_replicas() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("denied");
    deploy(&f.db.pool, &entity, false).await;
    let manifest_key = format!("manifest/{entity}_mac.json");
    let source = format!("v49/{entity}/scene.json");
    let lod = format!("LOD/1/{entity}_1_mac");
    let bundle = "v49/assets/deniedbundle_mac";
    let common = "v49/assets/commonbundle_mac";
    let body = manifest(&["deniedbundle_mac", "commonbundle_mac"]);
    let keeper = cid("keeper");
    deploy(&f.db.pool, &keeper, false).await;
    let keeper_key = format!("manifest/{keeper}_mac.json");
    let keeper_body = manifest(&["commonbundle_mac"]);
    f.upstream.body(&manifest_key, &body);
    f.upstream.body(&keeper_key, &keeper_body);
    f.upstream.body(bundle, b"shared");
    f.upstream.body(common, b"common");
    f.upstream.body(&source, b"scene");
    f.upstream.body(&lod, b"lod");
    for key in [&manifest_key, &source, &lod, &keeper_key] {
        assert_eq!(f.a.get(key).await.0, StatusCode::OK);
        f.settled().await;
    }
    f.assert_published(&source, b"scene").await;
    f.assert_stored(&manifest_key, &body).await;
    f.assert_stored(&keeper_key, &keeper_body).await;
    f.assert_published(bundle, b"shared").await;
    f.assert_published(common, b"common").await;

    crate::content::denylist::add(&f.db.pool, &entity, "test")
        .await
        .unwrap();
    f.a.reload_denylist().await;
    f.b.reload_denylist().await;
    let asked = f.upstream.hits(&source);
    for pod in [&f.b, &f.a] {
        for key in [&manifest_key, &source, &lod] {
            assert_eq!(pod.get(key).await.0, StatusCode::NOT_FOUND, "{key}");
        }
    }
    assert_eq!(
        f.upstream.hits(&source),
        asked,
        "a denied key asks no source"
    );
    f.assert_unpublished(&source).await;
    f.assert_unpublished(&lod).await;
    assert_eq!(
        f.manifest_row(&manifest_key).await.unwrap().0,
        None,
        "a tombstone"
    );
    assert!(
        // The background task unlinks the file before deleting its ledger row.
        crate::shared::test_wait::until(async || {
            f.file(bundle).is_none() && f.row(bundle).await.is_none()
        })
        .await,
        "the bundle only the denied manifest listed is retired"
    );
    f.assert_unpublished(bundle).await;
    f.assert_published(common, b"common").await;
    let served = f.upstream.hits(common);
    for pod in [&f.a, &f.b] {
        let (status, headers, got) = pod.get(common).await;
        assert_eq!(
            (status, got.as_slice()),
            (StatusCode::OK, b"common".as_slice())
        );
        assert_eq!(headers["x-ab-cdn-source"], "published");
    }
    assert_eq!(f.upstream.hits(common), served, "served from the mount");

    crate::content::denylist::remove(&f.db.pool, &entity)
        .await
        .unwrap();
    f.a.reload_denylist().await;
    assert_eq!(f.a.get(&source).await.0, StatusCode::OK);
    f.a.settled().await;
    f.assert_published(&source, b"scene").await;
    f.teardown().await;
}

/// Waits until `n` sessions of the test database wait for a lock (none:
/// until no session does).
async fn lock_waiters(pool: &PgPool, n: i64) {
    let waiting = crate::shared::test_wait::until(async || {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if n == 0 { waiting == 0 } else { waiting >= n }
    })
    .await;
    assert!(waiting, "never {n} sessions waiting for a lock");
}

/// Replica A writes a held entity's manifest that relies on a shared bundle
/// while replica B retires a denied manifest listing it. A's write holds
/// the bundle's ledger row from before B's retirement takes it: B waits,
/// then sees A's row and keeps the bundle, which both replicas serve.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_bundle_a_manifest_written_meanwhile_relies_on_outlives_a_denial() {
    use crate::publication::manifests::{Assets, Manifests, PgManifests};
    let Some(f) = Fleet::start().await else {
        return;
    };
    let (denied, held) = (cid("deniedrace"), cid("heldrace"));
    deploy(&f.db.pool, &denied, false).await;
    deploy(&f.db.pool, &held, false).await;
    let (denied_key, held_key) = (
        format!("manifest/{denied}_mac.json"),
        format!("manifest/{held}_mac.json"),
    );
    let bundle = "v49/assets/racebundle_mac";
    let denied_body = manifest(&["racebundle_mac"]);
    f.upstream.body(&denied_key, &denied_body);
    f.upstream.body(bundle, b"race");
    assert_eq!(f.b.get(&denied_key).await.0, StatusCode::OK);
    f.settled().await;
    f.assert_stored(&denied_key, &denied_body).await;
    f.assert_published(bundle, b"race").await;

    // The held entity's row exists, listing nothing yet; a lock on it stops
    // A's next write after it took the bundle's row.
    let table = PgManifests::new(f.db.pool.clone());
    assert_eq!(
        table
            .put(&held_key, &held, b"{}", None, Assets::default())
            .await
            .unwrap(),
        Put::Written
    );
    let held_body = manifest(&["racebundle_mac"]);
    f.upstream.body(&held_key, &held_body);
    let mut gate = f.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM ops.asset_bundle_manifests WHERE key = $1 FOR UPDATE")
        .bind(&held_key)
        .execute(&mut *gate)
        .await
        .unwrap();
    assert_eq!(f.a.get(&held_key).await.0, StatusCode::OK);
    lock_waiters(&f.db.pool, 1).await;

    crate::content::denylist::add(&f.db.pool, &denied, "test")
        .await
        .unwrap();
    f.b.reload_denylist().await;
    assert_eq!(f.b.get(&denied_key).await.0, StatusCode::NOT_FOUND);
    lock_waiters(&f.db.pool, 2).await;
    gate.commit().await.unwrap();

    f.settled().await;
    f.assert_stored(&held_key, &held_body).await;
    // The retirement ran its check once A's write committed.
    lock_waiters(&f.db.pool, 0).await;
    f.assert_published(bundle, b"race").await;
    for pod in [&f.a, &f.b] {
        let (status, _, got) = pod.get(bundle).await;
        assert_eq!(
            (status, got.as_slice()),
            (StatusCode::OK, b"race".as_slice())
        );
    }
    f.teardown().await;
}

/// A retirement that holds a shared bundle's ledger row first refuses the
/// write of a manifest that relied on it ([`Put::Unpublished`]): nothing is
/// stored that lists a bundle no longer there. The manifest is still served
/// from the source, and its next refresh publishes the bundle again and
/// stores the manifest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_manifest_write_after_a_retirement_of_its_shared_bundle_stores_nothing_until_republished()
{
    let Some(f) = Fleet::start().await else {
        return;
    };
    let held = cid("heldlate");
    deploy(&f.db.pool, &held, false).await;
    let held_key = format!("manifest/{held}_mac.json");
    let bundle = "v49/assets/latebundle_mac";
    f.upstream.body(bundle, b"late");
    // A lone scene bundle is streamed; publish it as a manifest would.
    f.b.state
        .ab_cdn
        .published
        .as_ref()
        .unwrap()
        .publish(bundle, bytes::Bytes::from_static(b"late"))
        .await
        .unwrap();
    f.assert_published(bundle, b"late").await;

    // A retirement holds the bundle's row: the write waits, then finds it gone.
    let mut retirement = f.db.pool.begin().await.unwrap();
    sqlx::query(
        "SELECT 1 FROM ops.file_publications \
         WHERE namespace = 'asset-bundles' AND key = $1 FOR UPDATE",
    )
    .bind(bundle)
    .execute(&mut *retirement)
    .await
    .unwrap();
    let held_body = manifest(&["latebundle_mac"]);
    f.upstream.body(&held_key, &held_body);
    let (status, _, got) = f.a.get(&held_key).await;
    assert_eq!((status, got), (StatusCode::OK, held_body.clone()));
    lock_waiters(&f.db.pool, 1).await;
    std::fs::remove_file(f.mount.0.join(bundle)).unwrap();
    sqlx::query("DELETE FROM ops.file_publications WHERE namespace = 'asset-bundles' AND key = $1")
        .bind(bundle)
        .execute(&mut *retirement)
        .await
        .unwrap();
    retirement.commit().await.unwrap();
    f.settled().await;
    assert_eq!(f.manifest_row(&held_key).await, None, "nothing stored");

    // The next refresh places the bundle again from the source.
    f.expire(&held_key);
    assert_eq!(f.a.get(&held_key).await.0, StatusCode::OK);
    f.settled().await;
    f.assert_stored(&held_key, &held_body).await;
    f.assert_published(bundle, b"late").await;
    f.teardown().await;
}

/// What the sources lose is kept: a published `LOD/…` key and a stored
/// manifest gone from the upstream and the results are still served by both
/// replicas. What the node stops holding is removed by the holding sweep,
/// which refuses until the content sync is complete and retires nothing
/// for an entity in neither catalogue while the worlds one is empty: the
/// overwritten
/// entity's manifest, file and LOD are retired, the other entity's and the
/// shared bundle stay, and the retired keys are streamed from the sources
/// afterwards and not stored again.
#[tokio::test]
async fn the_holding_sweep_retires_what_the_node_stopped_holding_and_a_source_404_nothing() {
    use super::ab_cdn::Swept;
    let Some(f) = Fleet::start().await else {
        return;
    };
    let (kept, left) = (cid("kept"), cid("left"));
    let bundle = "v49/assets/sweepbundle_mac";
    let body = manifest(&["sweepbundle_mac"]);
    f.upstream.body(bundle, b"shared");
    let keys = |entity: &str| {
        [
            format!("manifest/{entity}_mac.json"),
            format!("v49/{entity}/scene.json"),
            format!("LOD/1/{entity}_1_mac"),
        ]
    };
    for entity in [&kept, &left] {
        deploy(&f.db.pool, entity, false).await;
        let [manifest_key, source, lod] = keys(entity);
        f.upstream.body(&manifest_key, &body);
        f.upstream.body(&source, b"scene");
        f.upstream.body(&lod, b"lod");
        for key in keys(entity) {
            assert_eq!(f.a.get(&key).await.0, StatusCode::OK, "{key}");
        }
    }
    f.settled().await;

    // Both sources lose the kept entity's keys.
    let [kept_manifest, kept_source, kept_lod] = keys(&kept);
    for key in keys(&kept) {
        f.upstream.set(&key, Answer::Status(404));
        f.results.set(&key, Answer::Status(404));
    }
    f.expire(&kept_manifest);
    for pod in [&f.a, &f.b] {
        for key in keys(&kept) {
            let (status, headers, _) = pod.get(&key).await;
            assert_eq!(status, StatusCode::OK, "{key}");
            assert_eq!(headers["x-ab-cdn-source"], "published", "{key}");
        }
    }

    sqlx::query("UPDATE content.deployments SET deleter_deployment = id WHERE entity_id = $1")
        .bind(&left)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let [left_manifest, left_source, left_lod] = keys(&left);
    let sweep = || f.a.state.ab_cdn.sweep_not_held();
    assert!(sweep().await.unwrap().refused, "the sync is not complete");
    f.assert_published(&left_lod, b"lod").await;
    f.a.state
        .content
        .sync
        .set_state(crate::content::SyncState::Syncing);
    assert_eq!(
        sweep().await.unwrap(),
        Swept {
            worlds_unknown: Some("no world scene"),
            left_manifests: 1,
            left_files: 2,
            ..Default::default()
        },
        "an empty worlds catalogue cannot say the entity is in no world"
    );
    f.assert_published(&left_lod, b"lod").await;
    sqlx::raw_sql(
        "INSERT INTO worlds.worlds (name) VALUES ('sweep.dcl.eth'); \
         INSERT INTO worlds.world_scenes \
           (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
         VALUES ('sweep.dcl.eth', 'bafkanotherscene', '[]', '{}', '0xaa', ARRAY['0,0'], 1)",
    )
    .execute(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        sweep().await.unwrap(),
        Swept {
            manifests: 1,
            files: 2,
            ..Default::default()
        }
    );
    f.assert_unpublished(&left_source).await;
    f.assert_unpublished(&left_lod).await;
    assert_eq!(f.manifest_row(&left_manifest).await.unwrap().0, None);
    f.assert_stored(&kept_manifest, &body).await;
    f.assert_published(&kept_source, b"scene").await;
    f.assert_published(&kept_lod, b"lod").await;
    f.assert_published(bundle, b"shared").await;
    assert_eq!(sweep().await.unwrap(), Swept::default());

    for key in keys(&left) {
        let (status, headers, _) = f.b.get(&key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "upstream", "{key}");
    }
    f.settled().await;
    f.assert_unpublished(&left_source).await;
    f.assert_unpublished(&left_lod).await;
    assert_eq!(f.manifest_row(&left_manifest).await.unwrap().0, None);
    f.teardown().await;
}

/// A replica with request storing off serves a held entity's keys from the
/// sources and writes neither the mount nor a row; what another replica
/// stored it serves from there.
#[tokio::test]
async fn a_replica_with_request_storing_off_serves_and_writes_nothing() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let reading = Pod::with(
        f.db.second_pool().await,
        &f.mount.0,
        &f.upstream,
        &f.results,
        |settings| settings.ab_cdn_store_on_request = false,
    )
    .await;
    let entity = cid("readthrough");
    deploy(&f.db.pool, &entity, false).await;
    let manifest_key = format!("manifest/{entity}_mac.json");
    let source = format!("v49/{entity}/scene.json");
    let lod = format!("LOD/1/{entity}_1_mac");
    let body = manifest(&["readbundle_mac"]);
    f.upstream.body(&manifest_key, &body);
    f.upstream.body("v49/assets/readbundle_mac", b"shared");
    f.upstream.body(&source, b"scene");
    f.upstream.body(&lod, b"lod");
    for key in [&manifest_key, &source, &lod] {
        let (status, headers, _) = reading.get(key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "upstream", "{key}");
    }
    reading.settled().await;
    assert_eq!((f.rows().await, f.manifest_rows().await), (0, 0));
    assert_eq!(f.file(&source), None);

    assert_eq!(f.a.get(&lod).await.0, StatusCode::OK);
    f.settled().await;
    f.assert_published(&lod, b"lod").await;
    let cold = Pod::with(
        f.db.second_pool().await,
        &f.mount.0,
        &f.upstream,
        &f.results,
        |settings| settings.ab_cdn_store_on_request = false,
    )
    .await;
    let (status, headers, _) = cold.get(&lod).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-ab-cdn-source"], "published");
    drop((reading, cold));
    f.teardown().await;
}

/// A body shorter than its `Content-Length`, a compressed body, one
/// announcing more than the body cap and an upstream 5xx answer 502 and keep
/// nothing, and the next request asks again; a 403 is gone (404). Every
/// request asks for an uncompressed body.
#[tokio::test]
async fn bad_upstream_bodies_answer_502_and_keep_nothing() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("badbodies");
    deploy(&f.db.pool, &entity, false).await;
    let short = format!("v49/{entity}/short_mac");
    let zipped = format!("v49/{entity}/zipped_mac");
    let huge = format!("v49/{entity}/huge_mac");
    let failed = format!("v49/{entity}/failed_mac");
    let zipped_manifest = format!("manifest/{entity}_mac.json");
    let forbidden = format!("v49/{entity}/forbidden_mac");
    f.upstream.set(&short, Answer::Short(b"half".to_vec(), 100));
    f.upstream
        .set(&zipped, Answer::Gzip(b"\x1f\x8b\x08\x00zz".to_vec()));
    f.upstream.set(&huge, Answer::Oversized);
    f.upstream.set(&failed, Answer::Status(503));
    f.upstream
        .set(&zipped_manifest, Answer::Gzip(manifest(&["x_mac"])));
    f.upstream.set(&forbidden, Answer::Status(403));
    for key in [&short, &zipped, &huge, &failed, &zipped_manifest] {
        for attempt in 1..=2 {
            let (status, _, body) = f.a.get(key).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{key}");
            assert_eq!(body, b"asset-bundle CDN upstream failed");
            assert_eq!(f.upstream.hits(key), attempt, "{key} not remembered");
        }
    }
    assert_eq!(f.a.get(&forbidden).await.0, StatusCode::NOT_FOUND);
    f.settled().await;
    assert_eq!(f.rows().await, 0);
    for key in [&short, &zipped, &huge, &failed, &zipped_manifest] {
        assert_eq!(f.file(key), None, "{key}");
    }
    let encodings = f.upstream.encodings.lock().clone();
    assert!(encodings.iter().all(|e| e == "identity"), "{encodings:?}");
    f.teardown().await;
}

/// Anonymous requests for manifests under random platforms, non-content
/// ids, uppercase ids and content ids nobody holds, found or gone upstream,
/// write no row and no file; a held manifest afterwards does.
#[tokio::test]
async fn an_anonymous_manifest_spray_writes_no_publication() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let body = manifest(&["spray_mac"]);
    f.upstream.body("v49/assets/spray_mac", b"spray");
    let mut keys = Vec::new();
    for i in 0..40u32 {
        let tag: String = format!("{i:03}")
            .bytes()
            .map(|b| char::from(b'a' + (b - b'0')))
            .collect();
        let held_like = cid(&format!("spray{tag}"));
        keys.push(match i % 5 {
            0 => format!("manifest/{held_like}_random{tag}.json"),
            1 => format!("manifest/notacid{tag}_mac.json"),
            2 => format!("manifest/{}_mac.json", held_like.to_ascii_uppercase()),
            3 => format!("manifest/{held_like}_mac.json"),
            _ => format!("manifest/{held_like}_bevy.json"),
        });
    }
    for (i, key) in keys.iter().enumerate() {
        if i % 2 == 0 {
            f.upstream.body(key, &body);
        }
        let pod = if i % 3 == 0 { &f.a } else { &f.b };
        let (status, _, _) = pod.get(key).await;
        let expected = if i % 2 == 0 {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        };
        assert_eq!(status, expected, "{key}");
    }
    f.settled().await;
    assert_eq!(f.rows().await, 0, "the spray wrote no row");
    assert_eq!(f.manifest_rows().await, 0, "and stored no manifest");
    assert_eq!(f.file("v49/assets/spray_mac"), None);

    let entity = cid("sprayheld");
    deploy(&f.db.pool, &entity, false).await;
    let key = format!("manifest/{entity}_mac.json");
    f.upstream.body(&key, &body);
    assert_eq!(f.b.get(&key).await.0, StatusCode::OK);
    f.settled().await;
    f.assert_stored(&key, &body).await;
    f.teardown().await;
}

/// 32 parallel requests for one cold held key, split over both replicas,
/// all get its bytes and leave one publication whose file matches its row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_requests_for_one_cold_key_on_both_replicas_publish_once() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("parallel");
    deploy(&f.db.pool, &entity, false).await;
    let key = format!("v49/{entity}/big_mac");
    let body: Vec<u8> = (0..256 * 1024u32)
        .map(|i| (i % 251).to_le_bytes()[0])
        .collect();
    f.upstream.set(
        &key,
        Answer::Delayed(
            Duration::from_millis(200),
            Box::new(Answer::Body(body.clone())),
        ),
    );
    let requests = (0..32).map(|i| {
        let app = if i % 2 == 0 {
            f.a.app.clone()
        } else {
            f.b.app.clone()
        };
        let key = key.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::get(format!("/ab-cdn/{key}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let got = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, got.to_vec())
        }
    });
    for (status, got) in futures::future::join_all(requests).await {
        assert_eq!(status, StatusCode::OK);
        assert!(got == body, "every request gets the bytes");
    }
    f.settled().await;
    f.assert_published(&key, &body).await;
    assert_eq!(f.rows().await, 1);
    assert!(f.upstream.hits(&key) <= 2, "one read per replica at most");
    f.teardown().await;
}

/// A replica whose ledger database is gone, with the entity's holding
/// already known, serves a held key's bytes and a held manifest and keeps
/// nothing: no file on the mount, no row.
#[tokio::test]
async fn a_replica_without_its_ledger_serves_and_keeps_nothing() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("ledgerdown");
    deploy(&f.db.pool, &entity, false).await;
    let pool = f.db.second_pool().await;
    let c = Pod::start(pool.clone(), &f.mount.0, &f.upstream, &f.results).await;
    let (warm, cold) = (
        format!("v49/{entity}/warm_mac"),
        format!("v49/{entity}/cold_mac"),
    );
    let key = format!("manifest/{entity}_mac.json");
    f.upstream.body(&warm, b"warm");
    f.upstream.body(&cold, b"cold");
    f.upstream.body(&key, &manifest(&["cold_mac"]));
    assert_eq!(c.get(&warm).await.0, StatusCode::OK);
    c.settled().await;
    f.assert_published(&warm, b"warm").await;

    pool.close().await;
    for key in [&cold, &key] {
        let (status, headers, _) = c.get(key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "upstream", "{key}");
    }
    c.settled().await;
    f.assert_unpublished(&cold).await;
    f.assert_unpublished(&key).await;
    drop(c);
    f.teardown().await;
}

/// `AB_CDN_ENABLED=false` answers 404 for every object and asks no source.
#[tokio::test]
async fn a_replica_with_the_cdn_disabled_answers_404() {
    let Some(f) = Fleet::start().await else {
        return;
    };
    let entity = cid("disabled");
    deploy(&f.db.pool, &entity, false).await;
    let key = format!("v49/{entity}/scene.json");
    f.upstream.body(&key, b"scene");
    let off = Pod::with(
        f.db.pool.clone(),
        &f.mount.0,
        &f.upstream,
        &f.results,
        |s| {
            s.ab_cdn_enabled = false;
        },
    )
    .await;
    let (status, _, body) = off.get(&key).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, b"asset-bundle CDN disabled on this node");
    assert_eq!(f.upstream.hits(&key), 0);
    drop(off);
    f.teardown().await;
}
