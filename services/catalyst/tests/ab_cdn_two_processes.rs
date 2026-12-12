//! `/ab-cdn` on two `catalyst serve` processes sharing one database and one
//! `ASSET_BUNDLES_DIR`, with loopback stand-ins for the upstream CDN and the
//! conversion results admitted by `CATALYST_TEST_LOOPBACK_UPSTREAMS`. The
//! holding sweep, a leased hourly job, runs in the test process as a third
//! replica over the same database and mount.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use catalyst::db::scratch::{OwnedDatabase, Schema};
use catalyst::explore::api::ab_cdn::{Cache, NodeHoldings};
use catalyst::explore::publication::PgLedger;
use catalyst::explore::publication::manifests::PgManifests;
use parking_lot::Mutex;
use reqwest::StatusCode;
use reqwest::header::HeaderMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

const NO_CACHE: &str = "private, max-age=0, no-cache";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// What a stand-in CDN answers for one request.
#[derive(Clone)]
enum Answer {
    Body(Vec<u8>),
    Status(u16),
    /// Sent once the gate gives a permit.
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
}

impl Cdn {
    async fn start() -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cdn = Arc::new(Self {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            standing: Mutex::default(),
            once: Mutex::default(),
            hits: Mutex::default(),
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
        assert!(
            until(async || self.hits(key) >= at_least).await,
            "{key} never asked {at_least} times"
        );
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
        *self.hits.lock().entry(key.clone()).or_default() += 1;
        let once = self.once.lock().get_mut(&key).and_then(VecDeque::pop_front);
        let mut answer = once
            .or_else(|| self.standing.lock().get(&key).cloned())
            .unwrap_or(Answer::Status(404));
        let (status, body) = loop {
            match answer {
                Answer::Gated(gate, next) => {
                    let _permit = gate.acquire().await;
                    answer = *next;
                }
                Answer::Delayed(delay, next) => {
                    tokio::time::sleep(delay).await;
                    answer = *next;
                }
                Answer::Body(body) => break (200, body),
                Answer::Status(status) => break (status, Vec::new()),
            }
        };
        let mut out = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(&body);
        let _ = socket.write_all(&out).await;
        let _ = socket.shutdown().await;
    }
}

/// Polls `check` for up to 20 s.
async fn until(mut check: impl AsyncFnMut() -> bool) -> bool {
    for _ in 0..400 {
        if check().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap()
}

fn tail(log: &Path) -> String {
    let text = std::fs::read(log)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

struct Node {
    /// Killed on drop.
    _child: Child,
    url: String,
    log: PathBuf,
}

impl Node {
    async fn call(&self, method: reqwest::Method, key: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let resp = client()
            .request(method, format!("{}/ab-cdn/{key}", self.url))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        (status, headers, resp.bytes().await.unwrap().to_vec())
    }

    async fn get(&self, key: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        self.call(reqwest::Method::GET, key).await
    }
}

/// The `catalyst serve` command of one process over `mount`, its own state
/// under `root/name`.
fn serve_command(
    db: &OwnedDatabase,
    root: &Path,
    name: &str,
    mount: &Path,
    upstream: &Cdn,
    results: &Cdn,
) -> (Command, PathBuf, u16) {
    let home = root.join(name);
    std::fs::create_dir_all(&home).unwrap();
    let port = free_port();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_catalyst"));
    cmd.arg("serve")
        .env_clear()
        .current_dir(&home)
        .env("DATABASE_URL", &db.url)
        .env("HTTP_SERVER_HOST", "127.0.0.1")
        .env("HTTP_SERVER_PORT", port.to_string())
        .env("SERVE_METRICS_BIND", "127.0.0.1:0")
        .env("FLEET_JOBS_ENABLED", "false")
        .env("LIVEKIT_ALLOW_DEV_CREDS", "true")
        .env("ENCRYPTION_KEY", "07".repeat(32))
        .env("SESSION_SECRET", uuid::Uuid::new_v4().simple().to_string())
        .env("SERVE_UNSYNCED", "true")
        .env("SERVE_STANDALONE", "true")
        .env("FLEET_API_PROCESSES", "2")
        .env("JOB_LEASE_NAMESPACE", db.name())
        .env("AB_CDN_ENABLED", "true")
        .env("AB_CDN_CACHE_DIR", home.join("cdn"))
        .env("ASSET_BUNDLES_DIR", mount)
        .env("ABGEN_UPSTREAM_AB_CDN", &upstream.origin)
        .env("ABGEN_RESULT_CDN", &results.origin)
        .env("STORAGE_ROOT_FOLDER", home.join("content"))
        .env("BVIMPOSTERS_STORE_ROOT", home.join("imposters"))
        .env("PROFILE_IMAGES_CACHE_DIR", home.join("profiles"))
        .env("TEMP", &home)
        .env("TMP", &home)
        .env("TMPDIR", &home)
        .env("RUST_LOG", "info")
        .kill_on_drop(true);
    let log = std::fs::File::create(home.join("serve.log")).unwrap();
    cmd.stdout(log.try_clone().unwrap()).stderr(log);
    (cmd, home, port)
}

/// A serve process admitting its loopback stand-ins, once healthy. Another process may bind the
/// picked port first: startup then tries a fresh one, at most 5 times.
async fn start(
    db: &OwnedDatabase,
    root: &Path,
    name: &str,
    mount: &Path,
    upstream: &Cdn,
    results: &Cdn,
) -> Node {
    for _ in 0..5 {
        let (mut cmd, home, port) = serve_command(db, root, name, mount, upstream, results);
        cmd.env(catalyst::explore::api::LOOPBACK_UPSTREAMS_ENV, "true");
        let mut child = cmd.spawn().unwrap();
        let url = format!("http://127.0.0.1:{port}");
        let log = home.join("serve.log");
        // Only this process's listening line counts, not another server on the port.
        let listening = format!("127.0.0.1:{port}");
        let probe = client();
        let healthy = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if child.try_wait().unwrap().is_some() {
                    let tail = tail(&log);
                    assert!(
                        tail.contains("Address already in use"),
                        "serve {name} exited during startup: {tail}"
                    );
                    return false;
                }
                let own = std::fs::read(&log)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .is_ok_and(|text| {
                        text.contains("catalyst listening") && text.contains(&listening)
                    });
                if own
                    && let Ok(resp) = probe.get(format!("{url}/health")).send().await
                    && resp.status() == StatusCode::OK
                {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("serve did not become healthy");
        if healthy {
            return Node {
                _child: child,
                url,
                log,
            };
        }
    }
    panic!("serve {name} lost the port race 5 times");
}

/// Two serve processes over one database and one mount.
struct Fleet {
    db: OwnedDatabase,
    root: PathBuf,
    mount: PathBuf,
    upstream: Arc<Cdn>,
    results: Arc<Cdn>,
    a: Node,
    b: Node,
}

impl Fleet {
    async fn start(tag: &str) -> Option<Self> {
        let Some(db) = OwnedDatabase::new(tag, Schema::Full, 4).await else {
            assert_ne!(
                std::env::var("GITHUB_ACTIONS").as_deref(),
                Ok("true"),
                "set CATALYST_TEST_DATABASE_URL"
            );
            eprintln!("SKIP: two serve processes need CATALYST_TEST_DATABASE_URL");
            return None;
        };
        let root = std::env::temp_dir().join(format!("{tag}-{}", uuid::Uuid::new_v4().simple()));
        let mount = root.join("asset-bundles");
        std::fs::create_dir_all(&mount).unwrap();
        let (upstream, results) = (Cdn::start().await, Cdn::start().await);
        let a = start(&db, &root, "a", &mount, &upstream, &results).await;
        let b = start(&db, &root, "b", &mount, &upstream, &results).await;
        Some(Self {
            db,
            root,
            mount,
            upstream,
            results,
            a,
            b,
        })
    }

    /// The ledger's digest of `key`.
    async fn row(&self, key: &str) -> Option<Vec<u8>> {
        sqlx::query_scalar(
            "SELECT sha256 FROM ops.file_publications \
             WHERE namespace = 'asset-bundles' AND key = $1",
        )
        .bind(key)
        .fetch_optional(&self.db.pool)
        .await
        .unwrap()
    }

    async fn rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM ops.file_publications")
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    fn file(&self, key: &str) -> Option<Vec<u8>> {
        std::fs::read(self.mount.join(key)).ok()
    }

    /// The stored manifest at `key`: its body, `None` inside for a tombstone.
    async fn manifest_row(&self, key: &str) -> Option<Option<Vec<u8>>> {
        sqlx::query_scalar("SELECT body FROM ops.asset_bundle_manifests WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.db.pool)
            .await
            .unwrap()
    }

    /// Whether `key` is published with `body`: its file and its row.
    async fn published(&self, key: &str, body: &[u8]) -> bool {
        use sha2::Digest as _;
        self.file(key).as_deref() == Some(body)
            && self.row(key).await.as_deref() == Some(sha2::Sha256::digest(body).as_slice())
    }

    async fn wait_published(&self, key: &str, body: &[u8]) {
        assert!(
            until(async || self.published(key, body).await).await,
            "{key} published"
        );
    }

    async fn wait_stored(&self, key: &str, body: &[u8]) {
        assert!(
            until(async || self.manifest_row(key).await == Some(Some(body.to_vec()))).await,
            "{key} stored"
        );
        assert_eq!(self.file(key), None, "{key} is not a file");
    }

    async fn assert_unpublished(&self, key: &str) {
        assert_eq!(self.file(key), None, "{key} on the mount");
        assert_eq!(self.row(key).await, None, "{key} row");
    }

    async fn teardown(self) {
        let Self { db, root, a, b, .. } = self;
        drop((a, b));
        db.drop().await;
        let _ = std::fs::remove_dir_all(root);
    }
}

/// A canonical CIDv1 named by `tag` (letters a-z only).
fn cid(tag: &str) -> String {
    format!("bafk{tag}{}", "q".repeat(56 - tag.len()))
}

fn manifest(files: &[&str]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "version": "v49", "files": files, "exitCode": 0 }))
        .unwrap()
}

/// A live content deployment of `entity`.
async fn deploy(pool: &sqlx::PgPool, entity: &str) {
    sqlx::query(
        "INSERT INTO content.deployments \
           (id, deployer_address, version, entity_type, entity_id, entity_timestamp, \
            entity_pointers, local_timestamp, auth_chain) \
         SELECT n, '0xaa', 'v3', 'scene', $1, now(), ARRAY['0,0'], now(), '[]' \
         FROM (SELECT coalesce(max(id), 0) + 1 AS n FROM content.deployments) next",
    )
    .bind(entity)
    .execute(pool)
    .await
    .unwrap();
}

/// Without `CATALYST_TEST_LOOPBACK_UPSTREAMS`, a serve process refuses its
/// loopback upstream at startup: the allowance is off unless asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_serve_not_asking_for_the_loopback_refuses_a_loopback_upstream() {
    let Some(db) = OwnedDatabase::new("ab-cdn-loopback-refused", Schema::Full, 2).await else {
        eprintln!("SKIP: serve processes need CATALYST_TEST_DATABASE_URL");
        return;
    };
    let root = std::env::temp_dir().join(format!(
        "ab-cdn-loopback-refused-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let mount = root.join("asset-bundles");
    std::fs::create_dir_all(&mount).unwrap();
    let (upstream, results) = (Cdn::start().await, Cdn::start().await);
    let (mut cmd, home, _) = serve_command(&db, &root, "strict", &mount, &upstream, &results);
    let status = tokio::time::timeout(Duration::from_secs(60), cmd.status())
        .await
        .expect("serve exits")
        .unwrap();
    assert!(!status.success());
    let log = std::fs::read_to_string(home.join("serve.log")).unwrap();
    assert!(
        log.contains("ABGEN_UPSTREAM_AB_CDN") && log.contains("SSRF guard"),
        "{}",
        tail(&home.join("serve.log"))
    );
    assert_eq!(upstream.hits.lock().len(), 0);
    db.drop().await;
    let _ = std::fs::remove_dir_all(root);
}

/// A held entity's manifest, scene bundle, source file and LOD key read
/// through process A are served by process B from the mount and the
/// manifest table, with both sources failing and none asked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_one_process_publishes_the_other_serves() {
    let Some(f) = Fleet::start("ab-cdn-two-processes-served").await else {
        return;
    };
    let entity = cid("held");
    deploy(&f.db.pool, &entity).await;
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
    assert_eq!((status, got.as_slice()), (StatusCode::OK, body.as_slice()));
    assert_eq!(headers["x-ab-cdn-source"], "upstream");
    assert_eq!(headers["cache-control"], NO_CACHE);
    for key in [source.as_str(), lod.as_str()] {
        let (status, headers, _) = f.a.get(key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "upstream", "{key}");
    }
    f.wait_stored(&manifest_key, &body).await;
    f.wait_published(bundle, b"bundle a").await;
    f.wait_published(&source, b"{\"scene\":1}").await;
    f.wait_published(&lod, b"lod 1").await;

    for cdn in [&f.upstream, &f.results] {
        for key in [manifest_key.as_str(), bundle, source.as_str(), lod.as_str()] {
            cdn.set(key, Answer::Status(500));
        }
    }
    let asked = f.upstream.hits(bundle) + f.upstream.hits(&source) + f.upstream.hits(&lod);
    for (key, expected, cache_control) in [
        (manifest_key.as_str(), body.as_slice(), NO_CACHE),
        (bundle, b"bundle a".as_slice(), IMMUTABLE),
        (source.as_str(), b"{\"scene\":1}".as_slice(), IMMUTABLE),
        (lod.as_str(), b"lod 1".as_slice(), IMMUTABLE),
    ] {
        let (status, headers, got) = f.b.get(key).await;
        assert_eq!(
            (status, got.as_slice()),
            (StatusCode::OK, expected),
            "{key}"
        );
        assert_eq!(headers["x-ab-cdn-source"], "published", "{key}");
        assert_eq!(headers["cache-control"], cache_control, "{key}");
    }
    assert_eq!(
        f.upstream.hits(bundle) + f.upstream.hits(&source) + f.upstream.hits(&lod),
        asked,
        "process B asked no source for a published file"
    );
    let (status, _, got) = f.b.call(reqwest::Method::HEAD, bundle).await;
    assert_eq!(status, StatusCode::OK);
    assert!(got.is_empty(), "HEAD has no body");
    f.teardown().await;
}

/// An entity denied after its publication answers 404 on both processes
/// once each reloads its denylist, and is retired: files and rows gone, the
/// manifest a tombstone, the scene bundle only its manifest listed retired;
/// the bundle another held entity's manifest lists stays, served by both
/// from the mount.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_denial_retires_on_both_processes() {
    let Some(f) = Fleet::start("ab-cdn-two-processes-denied").await else {
        return;
    };
    let entity = cid("denied");
    let keeper = cid("keeper");
    deploy(&f.db.pool, &entity).await;
    deploy(&f.db.pool, &keeper).await;
    let manifest_key = format!("manifest/{entity}_mac.json");
    let keeper_key = format!("manifest/{keeper}_mac.json");
    let source = format!("v49/{entity}/scene.json");
    let lod = format!("LOD/1/{entity}_1_mac");
    let bundle = "v49/assets/deniedbundle_mac";
    let common = "v49/assets/commonbundle_mac";
    let body = manifest(&["deniedbundle_mac", "commonbundle_mac"]);
    let keeper_body = manifest(&["commonbundle_mac"]);
    f.upstream.body(&manifest_key, &body);
    f.upstream.body(&keeper_key, &keeper_body);
    f.upstream.body(bundle, b"only denied");
    f.upstream.body(common, b"common");
    f.upstream.body(&source, b"scene");
    f.upstream.body(&lod, b"lod");
    for key in [&manifest_key, &source, &lod] {
        assert_eq!(f.a.get(key).await.0, StatusCode::OK, "{key}");
    }
    assert_eq!(f.b.get(&keeper_key).await.0, StatusCode::OK);
    f.wait_stored(&manifest_key, &body).await;
    f.wait_stored(&keeper_key, &keeper_body).await;
    f.wait_published(&source, b"scene").await;
    f.wait_published(&lod, b"lod").await;
    f.wait_published(bundle, b"only denied").await;
    f.wait_published(common, b"common").await;

    catalyst::content::denylist::add(&f.db.pool, &entity, "test")
        .await
        .unwrap();
    let asked = f.upstream.hits(&source);
    for node in [&f.b, &f.a] {
        for key in [&manifest_key, &source, &lod] {
            assert!(
                until(async || node.get(key).await.0 == StatusCode::NOT_FOUND).await,
                "{key} is a 404 on {}",
                node.url
            );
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
        f.manifest_row(&manifest_key).await,
        Some(None),
        "a tombstone"
    );
    assert!(
        until(async || f.file(bundle).is_none() && f.row(bundle).await.is_none()).await,
        "the bundle only the denied manifest listed is retired"
    );
    assert!(f.published(common, b"common").await);
    let served = f.upstream.hits(common);
    for node in [&f.a, &f.b] {
        let (status, headers, got) = node.get(common).await;
        assert_eq!((status, got.as_slice()), (StatusCode::OK, &b"common"[..]));
        assert_eq!(headers["x-ab-cdn-source"], "published");
    }
    assert_eq!(f.upstream.hits(common), served, "served from the mount");
    f.teardown().await;
}

/// The holding sweep, run by a third replica, retires the keys of an entity
/// the node stopped holding that process A published; process B, which never
/// read them, then streams them from the upstream and stores none again, and
/// A serves its memory copies without asking a source. The
/// held entity's keys and the shared bundle stay and B serves them from the
/// mount.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_holding_sweep_retires_for_both_processes() {
    let Some(f) = Fleet::start("ab-cdn-two-processes-sweep").await else {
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
        deploy(&f.db.pool, entity).await;
        let [manifest_key, source, lod] = keys(entity);
        f.upstream.body(&manifest_key, &body);
        f.upstream.body(&source, b"scene");
        f.upstream.body(&lod, b"lod");
        for key in keys(entity) {
            assert_eq!(f.a.get(&key).await.0, StatusCode::OK, "{key}");
        }
        f.wait_stored(&manifest_key, &body).await;
        f.wait_published(&source, b"scene").await;
        f.wait_published(&lod, b"lod").await;
    }
    f.wait_published(bundle, b"shared").await;

    sqlx::query("UPDATE content.deployments SET deleter_deployment = id WHERE entity_id = $1")
        .bind(&left)
        .execute(&f.db.pool)
        .await
        .unwrap();
    // A world scene row: the worlds catalogue can say an entity is in no world.
    sqlx::raw_sql(
        "INSERT INTO worlds.worlds (name) VALUES ('sweep.dcl.eth'); \
         INSERT INTO worlds.world_scenes \
           (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
         VALUES ('sweep.dcl.eth', 'bafkanotherscene', '[]', '{}', '0xaa', ARRAY['0,0'], 1)",
    )
    .execute(&f.db.pool)
    .await
    .unwrap();
    let sync = Arc::new(catalyst::content::SyncStatus::default());
    sync.set_state(catalyst::content::SyncState::Syncing);
    let sweeper = Cache::new(
        f.root.join("sweeper"),
        0,
        Some(f.mount.clone()),
        Arc::new(PgLedger::new(f.db.pool.clone())),
    )
    .unwrap()
    .with_holdings(Arc::new(
        NodeHoldings::new(f.db.pool.clone(), Arc::default()).with_sync(sync),
    ))
    .with_manifests(Arc::new(PgManifests::new(f.db.pool.clone())));
    let swept = sweeper.sweep_not_held().await.unwrap();
    assert_eq!((swept.manifests, swept.files), (1, 2), "{swept:?}");

    let [left_manifest, left_source, left_lod] = keys(&left);
    f.assert_unpublished(&left_source).await;
    f.assert_unpublished(&left_lod).await;
    assert_eq!(f.manifest_row(&left_manifest).await, Some(None));
    for key in keys(&left) {
        let (status, headers, _) = f.b.get(&key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "upstream", "{key}");
    }
    // Process A keeps serving the copies in its memory until evicted.
    for key in keys(&left) {
        let asked = f.upstream.hits(&key);
        let (status, headers, _) = f.a.get(&key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_ne!(headers["x-ab-cdn-source"], "upstream", "{key}");
        assert_eq!(f.upstream.hits(&key), asked, "{key} from memory");
    }
    // A store would be detached: give one the time to show.
    tokio::time::sleep(Duration::from_millis(500)).await;
    f.assert_unpublished(&left_source).await;
    f.assert_unpublished(&left_lod).await;
    assert_eq!(f.manifest_row(&left_manifest).await, Some(None));
    for key in keys(&kept)
        .iter()
        .skip(1)
        .map(String::as_str)
        .chain([bundle])
    {
        let (status, headers, _) = f.b.get(key).await;
        assert_eq!(status, StatusCode::OK, "{key}");
        assert_eq!(headers["x-ab-cdn-source"], "published", "{key}");
    }
    f.teardown().await;
}

/// 16 concurrent requests for one cold held key, split over both processes,
/// all get its bytes and leave one publication; each process reads the
/// upstream at most once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_cold_requests_on_both_processes_publish_once() {
    let Some(f) = Fleet::start("ab-cdn-two-processes-cold").await else {
        return;
    };
    let entity = cid("parallel");
    deploy(&f.db.pool, &entity).await;
    let key = format!("v49/{entity}/big_mac");
    let body: Vec<u8> = (0..256 * 1024u32)
        .map(|i| (i % 251).to_le_bytes()[0])
        .collect();
    f.upstream.set(
        &key,
        Answer::Delayed(
            Duration::from_millis(300),
            Box::new(Answer::Body(body.clone())),
        ),
    );
    let requests = (0..16).map(|i| {
        let node = if i % 2 == 0 { &f.a } else { &f.b };
        node.get(&key)
    });
    for (status, _, got) in futures::future::join_all(requests).await {
        assert_eq!(
            status,
            StatusCode::OK,
            "{}\nupstream asked {} times\na: {}\nb: {}",
            String::from_utf8_lossy(&got),
            f.upstream.hits(&key),
            tail(&f.a.log),
            tail(&f.b.log),
        );
        assert!(got == body, "every request gets the bytes");
    }
    f.wait_published(&key, &body).await;
    assert_eq!(f.rows().await, 1);
    assert!(f.upstream.hits(&key) <= 2, "one read per process at most");
    f.teardown().await;
}

/// Process B's read of an immutable key gets other bytes than process A
/// published meanwhile: B serves the published copy and the record stands.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflicting_bytes_across_processes_serve_the_published_copy() {
    let Some(f) = Fleet::start("ab-cdn-two-processes-conflict").await else {
        return;
    };
    let entity = cid("conflict");
    deploy(&f.db.pool, &entity).await;
    let key = format!("v49/{entity}/model_mac");
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    f.upstream.then(
        &key,
        Answer::Gated(gate.clone(), Box::new(Answer::Body(b"other".to_vec()))),
    );
    f.upstream.body(&key, b"first");
    let b = {
        let (url, key) = (f.b.url.clone(), key.clone());
        tokio::spawn(async move {
            let resp = client()
                .get(format!("{url}/ab-cdn/{key}"))
                .send()
                .await
                .unwrap();
            (resp.status(), resp.bytes().await.unwrap().to_vec())
        })
    };
    f.upstream.wait_hits(&key, 1).await;
    let (status, _, got) = f.a.get(&key).await;
    assert_eq!((status, got.as_slice()), (StatusCode::OK, &b"first"[..]));
    f.wait_published(&key, b"first").await;
    gate.add_permits(1);
    let (status, got) = b.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got, b"first", "the published copy wins");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(f.published(&key, b"first").await, "the record stands");
    f.teardown().await;
}
