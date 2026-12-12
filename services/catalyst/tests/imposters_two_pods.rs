//! Imposter publications across pods: several imposter `State`s over one
//! scratch Postgres (the real publication ledger) and one `IMPOSTERS_DIR`,
//! each served through its real router, against loopback upstream mocks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path as AxPath, State as AxState};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use catalyst::explore::imposters::bake::BakeConfig;
use catalyst::explore::imposters::bake_rows::PgBakeRows;
use catalyst::explore::imposters::{self, Settings, State, Upstream, key, zips};
use catalyst::explore::publication::{IMPOSTERS, Ledger, PgLedger};
use sha2::Digest as _;
use sqlx::PgPool;

use crate::db::{ScratchDb, scratch_database};

/// The upstream realm, spelled as an operator might configure it; the realm
/// table names it [`NAME`].
const REALM: &str = "https://realm-provider.example.test/main";
const NAME: &str = "main";

/// What the mock upstream answers for a tile, by its x coordinate.
const VALID: i32 = 0;
const FORGED: i32 = 2;
const SPECLESS: i32 = 4;
const ABSENT: i32 = 6;
const FORBIDDEN: i32 = 8;
const BROKEN: i32 = 10;
const SLOW: i32 = 12;
const HANGING: i32 = 14;
/// Answers this mock's own bytes, once the gate opens.
const GATED: i32 = 16;

/// A tile zip; `fill` makes different bytes for one key.
fn tile_zip(x: i32, y: i32, crc: u32, fill: u8) -> Vec<u8> {
    zips::stored_zip_bytes(&[
        (
            format!("{x},{y}-spec.json"),
            serde_json::to_vec(&serde_json::json!({"imposters": {}, "crc": crc})).unwrap(),
        ),
        (format!("{x},{y}.boimp"), vec![fill; 64]),
        (format!("{x},{y}-floor.boimp"), vec![fill; 32]),
    ])
    .unwrap()
}

struct Mock {
    /// Requests per file name.
    hits: parking_lot::Mutex<HashMap<String, usize>>,
    /// This upstream's bytes for [`GATED`] tiles.
    fill: u8,
    gate: tokio::sync::Semaphore,
}

impl Mock {
    fn hits(&self, file: &str) -> usize {
        self.hits.lock().get(file).copied().unwrap_or(0)
    }

    fn total(&self) -> usize {
        self.hits.lock().values().sum()
    }

    fn open_gate(&self) {
        self.gate.add_permits(1024);
    }
}

async fn upstream_tile(
    AxState(mock): AxState<Arc<Mock>>,
    AxPath((_realm, _level, file)): AxPath<(String, String, String)>,
) -> Response {
    *mock.hits.lock().entry(file.clone()).or_default() += 1;
    let Some((coords, crc)) = file
        .strip_suffix(".zip")
        .and_then(|stem| stem.rsplit_once('.'))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let crc: u32 = crc.parse().unwrap();
    let (x, y) = coords.split_once(',').unwrap();
    let (x, y): (i32, i32) = (x.parse().unwrap(), y.parse().unwrap());
    match x {
        VALID => tile_zip(x, y, crc, 1).into_response(),
        FORGED => tile_zip(x, y, crc + 1, 1).into_response(),
        SPECLESS => zips::stored_zip_bytes(&[(format!("{x},{y}.boimp"), vec![1; 8])])
            .unwrap()
            .into_response(),
        ABSENT => StatusCode::NOT_FOUND.into_response(),
        FORBIDDEN => StatusCode::FORBIDDEN.into_response(),
        BROKEN => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        SLOW => {
            tokio::time::sleep(Duration::from_millis(500)).await;
            tile_zip(x, y, crc, 1).into_response()
        }
        HANGING => {
            tokio::time::sleep(Duration::from_secs(30)).await;
            tile_zip(x, y, crc, 1).into_response()
        }
        GATED => {
            let _permit = mock.gate.acquire().await.unwrap();
            tile_zip(x, y, crc, mock.fill).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    base
}

async fn mock_upstream(fill: u8) -> (String, Arc<Mock>) {
    let mock = Arc::new(Mock {
        hits: Default::default(),
        fill,
        gate: tokio::sync::Semaphore::new(0),
    });
    let router = Router::new()
        .route(
            "/imposters/realms/{realm}/{level}/{file}",
            axum::routing::get(upstream_tile),
        )
        .with_state(mock.clone());
    (serve(router).await, mock)
}

/// A port nothing listens on.
fn closed_upstream() -> String {
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    format!("http://127.0.0.1:{port}")
}

/// A pool whose every acquire fails fast: the database is down.
fn down_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(300))
        .connect_lazy("postgres://postgres@127.0.0.1:1/down")
        .unwrap()
}

struct Pod {
    base: String,
    /// The pod's baker, when it has one; stopped with the test's runtime.
    jobs: Option<catalyst::jobs::Jobs>,
}

struct Cluster {
    db: ScratchDb,
    root: PathBuf,
    shared: PathBuf,
    client: reqwest::Client,
}

impl Cluster {
    async fn new(name: &str) -> Option<Self> {
        let db = scratch_database().await?;
        let root = std::env::temp_dir().join(format!("catalyst-{name}-{}", uuid::Uuid::new_v4()));
        let shared = root.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        Some(Self {
            db,
            root,
            shared,
            client,
        })
    }

    /// A pod over the shared mount: `upstream` its upstream base, `ledger`
    /// its database (the scratch one when `None`).
    async fn pod(&self, upstream: Option<String>, ledger: Option<PgPool>) -> Pod {
        self.pod_with(upstream, ledger, |_| {}).await
    }

    /// [`Cluster::pod`] whose settings `edit` changes before it starts.
    async fn pod_with(
        &self,
        upstream: Option<String>,
        ledger: Option<PgPool>,
        edit: impl FnOnce(&mut Settings),
    ) -> Pod {
        let mut settings = Settings::for_tests(self.root.join(uuid::Uuid::new_v4().to_string()));
        settings.publication_dir = Some(self.shared.clone());
        settings.realms = vec![(NAME.to_string(), vec![REALM.to_string()])];
        settings.upstream = upstream.map(|base| Upstream {
            base,
            realm: REALM.to_string(),
        });
        settings.upstream_timeout = Duration::from_secs(1);
        edit(&mut settings);
        let pool = ledger.unwrap_or_else(|| self.db.pool.clone());
        let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool.clone()));
        let state = State::new(
            settings,
            catalyst::http::Outbound::for_tests(),
            ledger,
            Arc::new(PgBakeRows::new(pool)),
        )
        .await
        .unwrap();
        let base = serve(Router::new().nest("/bvimposters", imposters::router(state))).await;
        Pod { base, jobs: None }
    }

    /// A pod with no upstream whose misses of the realm [`NAME`] ask for a
    /// bake; with `renderer` (its script and the realm it loads) it is the
    /// baker.
    async fn bake_pod(&self, renderer: Option<(&Path, &str)>) -> Pod {
        self.bake_pod_with(renderer, catalyst::jobs::Jobs::new(), 3)
            .await
    }

    /// [`Cluster::bake_pod`] whose baker runs under `jobs` and refuses a
    /// tile after `max_failures` failed bakes.
    async fn bake_pod_with(
        &self,
        renderer: Option<(&Path, &str)>,
        jobs: catalyst::jobs::Jobs,
        max_failures: u32,
    ) -> Pod {
        let mut settings = Settings::for_tests(self.root.join(uuid::Uuid::new_v4().to_string()));
        settings.publication_dir = Some(self.shared.clone());
        settings.realms = vec![(NAME.to_string(), vec![REALM.to_string()])];
        settings.bake_realm = Some(NAME.to_string());
        settings.bake_max_failures = max_failures;
        if let Some((bin, server)) = renderer {
            settings.bake_dir = Some(self.root.join("bakes"));
            settings.bake = Some(BakeConfig {
                wrapper: "/bin/sh".to_string(),
                confined: None,
                bin: bin.display().to_string(),
                server: server.to_string(),
                content_server: String::new(),
                sdk6_adaption_layer: String::new(),
                timeout: Duration::from_secs(30),
                queue_depth: 1,
                poll: Duration::from_millis(50),
            });
        }
        let state = State::new(
            settings,
            catalyst::http::Outbound::for_tests(),
            Arc::new(PgLedger::new(self.db.pool.clone())),
            Arc::new(PgBakeRows::new(self.db.pool.clone())),
        )
        .await
        .unwrap();
        let jobs = renderer.map(|_| {
            state.spawn_jobs(&jobs);
            jobs
        });
        let base = serve(Router::new().nest("/bvimposters", imposters::router(state))).await;
        Pod { base, jobs }
    }

    /// The bake rows: (x, status, failures, claims).
    async fn bakes(&self) -> Vec<(i32, String, i32, i64)> {
        sqlx::query_as("SELECT x, status, failures, claims FROM ops.imposter_bakes ORDER BY x")
            .fetch_all(&self.db.pool)
            .await
            .unwrap()
    }

    async fn get(
        &self,
        pod: &Pod,
        realm: &str,
        x: i32,
        y: i32,
        crc: u32,
    ) -> (StatusCode, Option<String>, Vec<u8>) {
        self.get_file(pod, realm, &format!("{x},{y}.{crc}.zip"))
            .await
    }

    async fn get_file(
        &self,
        pod: &Pod,
        realm: &str,
        file: &str,
    ) -> (StatusCode, Option<String>, Vec<u8>) {
        // The engine escapes the realm segment twice; the router undoes one.
        let realm = urlencoding::encode(realm).replace('%', "%25");
        let resp = self
            .client
            .get(format!(
                "{}/bvimposters/imposters/realms/{realm}/0/{file}",
                pod.base
            ))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let source = resp
            .headers()
            .get("x-bvi-source")
            .map(|v| v.to_str().unwrap().to_string());
        (status, source, resp.bytes().await.unwrap().to_vec())
    }

    /// The published path of a tile of the upstream realm: under its name.
    fn rel(x: i32, y: i32, crc: u32) -> String {
        format!("realms/{NAME}/0/{x},{y}.{crc}.zip")
    }

    /// Every file under the publications' `realms/`.
    fn files(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.path().is_dir() {
                    walk(&entry.path(), out);
                } else {
                    out.push(entry.path());
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.shared.join("realms"), &mut out);
        out
    }

    fn file(&self, x: i32, y: i32, crc: u32) -> PathBuf {
        self.shared.join(Self::rel(x, y, crc))
    }

    /// The ledger's rows for a tile of the upstream realm: (sha256, generation).
    async fn rows(&self, x: i32, y: i32, crc: u32) -> Vec<(Option<Vec<u8>>, i64)> {
        sqlx::query_as(
            "SELECT sha256, generation FROM ops.file_publications \
             WHERE namespace = $1 AND key LIKE '%/' || $2",
        )
        .bind(IMPOSTERS)
        .bind(format!("0/{x},{y}.{crc}.zip"))
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }

    /// Waits for the detached landing: the file on the mount and its row.
    async fn published(&self, x: i32, y: i32, crc: u32) -> Vec<u8> {
        let path = self.file(x, y, crc);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(bytes) = std::fs::read(&path)
                    && let [(Some(sha), _)] = self.rows(x, y, crc).await.as_slice()
                    && sha2::Sha256::digest(&bytes).as_slice() == sha.as_slice()
                {
                    return bytes;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the tile was published")
    }

    /// Waits until the pod serves a read-through tile from its memory copy.
    async fn kept_in_memory(&self, pod: &Pod, realm: &str, x: i32, y: i32, crc: u32) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.get(pod, realm, x, y, crc).await.1.as_deref() != Some("store") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the fetched tile was kept in memory");
    }

    async fn teardown(self) {
        self.db.teardown().await;
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn staged(shared: &Path) -> usize {
    std::fs::read_dir(shared.join(".staging")).map_or(0, |dir| dir.count())
}

/// Pod A publishes an upstream tile under the realm's name; pod B, with
/// cold memory and its own upstream, serves it from the mount for every
/// spelling of the realm and for its name without asking upstream; a pod
/// whose upstream is down serves the published copy and 502s only a tile
/// nobody published; a realm the table lacks is read through to the
/// upstream and keeps nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tile_one_pod_publishes_every_pod_serves_in_every_spelling() {
    let Some(cluster) = Cluster::new("imposters-two-pods").await else {
        return;
    };
    let (up_a, mock_a) = mock_upstream(1).await;
    let (up_b, mock_b) = mock_upstream(1).await;
    let pod_a = cluster.pod(Some(up_a), None).await;
    let pod_b = cluster.pod(Some(up_b), None).await;
    let down = cluster.pod(Some(closed_upstream()), None).await;

    let (status, source, body) = cluster.get(&pod_a, REALM, VALID, 2, 77).await;
    assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
    assert_eq!(body, tile_zip(VALID, 2, 77, 1));
    assert_eq!(cluster.published(VALID, 2, 77).await, body);

    for spelling in [
        REALM.to_string(),
        format!("{REALM}/"),
        format!("{REALM}/about"),
        format!("{REALM}/about/"),
        "HTTPS://Realm-Provider.Example.TEST/main/about".to_string(),
        "https://realm-provider.example.test:443/main/about".to_string(),
        NAME.to_string(),
    ] {
        for pod in [&pod_a, &pod_b, &down] {
            let (status, source, served) = cluster.get(pod, &spelling, VALID, 2, 77).await;
            assert_eq!(
                (status, source.as_deref()),
                (StatusCode::OK, Some("published")),
                "{spelling}"
            );
            assert_eq!(served, body, "{spelling}");
            let (status, _, spec) = cluster
                .get_file(pod, &spelling, &format!("{VALID},2.77-spec.json"))
                .await;
            assert_eq!(status, StatusCode::OK, "{spelling}");
            let spec: serde_json::Value = serde_json::from_slice(&spec).unwrap();
            assert_eq!(spec["crc"], 77);
        }
    }
    assert_eq!(mock_a.total(), 1, "pod A fetched the tile once");
    assert_eq!(
        mock_b.total(),
        0,
        "pod B served the mount, not its upstream"
    );

    let (status, _, _) = cluster.get(&down, REALM, VALID, 2, 78).await;
    assert_eq!(
        status,
        StatusCode::BAD_GATEWAY,
        "nothing published, upstream down"
    );
    let (status, source, served) = cluster
        .get(&pod_b, "https://other.example.test", VALID, 2, 77)
        .await;
    assert_eq!(
        (status, source.as_deref()),
        (StatusCode::OK, Some("cdn")),
        "no publication stands in for another realm"
    );
    assert_eq!(served, body);
    assert_eq!(mock_b.total(), 1);
    // A landing would be detached: give one the time to show.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(cluster.rows(VALID, 2, 77).await.len(), 1);
    assert_eq!(cluster.files(), [cluster.file(VALID, 2, 77)]);
    cluster.teardown().await;
}

/// A request whose realm the table does not name is read through to the
/// upstream by tile and crc on a pod with a working upstream, asking it once
/// for every such realm (then served from the pod's memory), and its spec is
/// a 404: no file, no ledger row and no bake row are
/// left. Without an upstream it is a 404 that asks nothing. The same tile
/// asked in the realm's own spelling is then fetched and published under the
/// realm's name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unknown_realm_leaves_no_file_and_no_ledger_row() {
    let Some(cluster) = Cluster::new("imposters-unknown-realm").await else {
        return;
    };
    let (up, mock) = mock_upstream(1).await;
    let pod = cluster.pod(Some(up), None).await;
    let bare = cluster.pod(None, None).await;
    let unknowns = [
        "https://other.example.test/main",
        "https://realm-provider.example.test/other/about",
        "https://realm-provider.example.test/Main",
        "https://worlds-content-server.example.test/world/name.dcl.eth/about",
        "unknown",
    ];
    for (asked, unknown) in unknowns.into_iter().enumerate() {
        let (status, source, body) = cluster.get(&pod, unknown, VALID, 4, 21).await;
        let from = if asked == 0 { "cdn" } else { "store" };
        assert_eq!(
            (status, source.as_deref()),
            (StatusCode::OK, Some(from)),
            "{unknown}"
        );
        assert_eq!(body, tile_zip(VALID, 4, 21, 1), "{unknown}");
        if asked == 0 {
            cluster.kept_in_memory(&pod, unknown, VALID, 4, 21).await;
        }
        assert_eq!(
            mock.hits(&format!("{VALID},4.21.zip")),
            1,
            "{unknown}: one fetch, then the memory copy"
        );
        let (status, _, _) = cluster.get(&pod, unknown, ABSENT, 4, 21).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
        for pod in [&pod, &bare] {
            let (status, _, _) = cluster
                .get_file(pod, unknown, &format!("{VALID},4.21-spec.json"))
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
        }
        let (status, _, _) = cluster.get(&bare, unknown, VALID, 4, 21).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{unknown} without an upstream"
        );
    }
    // A landing would be detached: give one the time to show.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(cluster.files().is_empty(), "{:?}", cluster.files());
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ops.file_publications WHERE namespace = $1")
            .bind(IMPOSTERS)
            .fetch_one(&cluster.db.pool)
            .await
            .unwrap();
    assert_eq!(rows, 0);
    assert!(cluster.bakes().await.is_empty());
    assert_eq!(staged(&cluster.shared), 0);

    let (status, source, body) = cluster.get(&pod, REALM, VALID, 4, 21).await;
    assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
    assert_eq!(cluster.published(VALID, 4, 21).await, body);
    assert_eq!(cluster.files(), [cluster.file(VALID, 4, 21)]);
    cluster.teardown().await;
}

/// A pod with `PUBLIC_URL` and no `BVIMPOSTERS_REALMS` answers the realm the
/// web client names Genesis by, the realm provider's about URL under the
/// node's own origin (`<PUBLIC_URL>/realm-provider-ea/main/about`), as
/// `main`: the tile is fetched and published under `realms/main/`, and every
/// other address the node answers that document at reads the same archive. A
/// world's realm stays unknown: read through to the upstream, kept nowhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_realm_the_web_client_names_resolves_without_a_realm_table() {
    let Some(cluster) = Cluster::new("imposters-own-realm").await else {
        return;
    };
    let (up, mock) = mock_upstream(1).await;
    let public = "https://play.example.test";
    let pod = cluster
        .pod_with(Some(up), None, |settings| {
            settings.realms.clear();
            settings.public_url = Some(format!("{public}/"));
        })
        .await;
    // As the engine prints the about URL it loaded the realm from.
    let named = |path: &str| String::from(url::Url::parse(&format!("{public}{path}")).unwrap());
    let web = named("/realm-provider-ea/main/about");
    assert_eq!(
        web,
        "https://play.example.test/realm-provider-ea/main/about"
    );

    let (status, source, body) = cluster.get(&pod, &web, VALID, 6, 41).await;
    assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
    assert_eq!(body, tile_zip(VALID, 6, 41, 1));
    assert_eq!(cluster.published(VALID, 6, 41).await, body);
    assert_eq!(cluster.files(), [cluster.file(VALID, 6, 41)]);
    let (status, _, spec) = cluster
        .get_file(&pod, &web, &format!("{VALID},6.41-spec.json"))
        .await;
    assert_eq!(status, StatusCode::OK);
    let spec: serde_json::Value = serde_json::from_slice(&spec).unwrap();
    assert_eq!(spec["crc"], 41);

    for path in [
        "/about",
        "/main",
        "/main/about",
        "/realm-provider-ea/main",
        "/realm-provider-ea/about",
    ] {
        let (status, _, served) = cluster.get(&pod, &named(path), VALID, 6, 41).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(served, body, "{path}");
    }
    assert_eq!(mock.total(), 1, "one fetch for every spelling");

    for world in [
        "/world/name.dcl.eth/about",
        "/worlds-content-server/world/name.dcl.eth/about",
    ] {
        let (status, source, served) = cluster.get(&pod, &named(world), VALID, 6, 41).await;
        assert_eq!(status, StatusCode::OK, "{world}");
        assert!(
            matches!(source.as_deref(), Some("cdn" | "store")),
            "{world}: {source:?}"
        );
        assert_eq!(served, body, "{world}");
    }
    assert_eq!(
        mock.total(),
        2,
        "a world's realm reads the upstream once, then its memory copy"
    );
    assert_eq!(cluster.files(), [cluster.file(VALID, 6, 41)]);
    cluster.teardown().await;
}

/// Archives in the directory named after the configured spelling or after
/// its about URL, which no pod writes, are served by every pod
/// for every spelling and for the name, with no upstream asked. The
/// directory of a spelling the table lacks is not read: that request is the
/// upstream's, or a 404 without one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_legacy_directory_of_a_configured_spelling_is_still_read() {
    let Some(cluster) = Cluster::new("imposters-legacy-dirs").await else {
        return;
    };
    let store = catalyst::explore::publication::PublishedStore::open(
        cluster.shared.clone(),
        IMPOSTERS,
        Arc::new(PgLedger::new(cluster.db.pool.clone())),
    )
    .unwrap();
    let about = format!("{REALM}/about");
    let unlisted = "https://other.example.test/main";
    let legacy = [(REALM, 20, 3u8), (about.as_str(), 22, 4), (unlisted, 24, 5)];
    for (spelling, y, fill) in legacy {
        let rel = format!(
            "realms/{}/0/{VALID},{y}.31.zip",
            urlencoding::encode(spelling)
        );
        store
            .publish(&rel, tile_zip(VALID, y, 31, fill).into())
            .await
            .unwrap();
    }
    let (up, mock) = mock_upstream(1).await;
    let pods = [
        cluster.pod(Some(up), None).await,
        cluster.pod(None, None).await,
    ];
    for pod in &pods {
        for request in [REALM, about.as_str(), NAME] {
            for (_, y, fill) in &legacy[..2] {
                let (status, source, body) = cluster.get(pod, request, VALID, *y, 31).await;
                assert_eq!(
                    (status, source.as_deref()),
                    (StatusCode::OK, Some("published")),
                    "{request} y={y}"
                );
                assert_eq!(body, tile_zip(VALID, *y, 31, *fill));
            }
        }
        let (status, _, body) = cluster.get(pod, unlisted, VALID, 24, 31).await;
        assert_ne!(
            body,
            tile_zip(VALID, 24, 31, 5),
            "an unlisted spelling's directory"
        );
        let expected = if pod.base == pods[0].base {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        };
        assert_eq!(status, expected);
    }
    assert_eq!(mock.total(), 1, "only the unlisted spelling asked");
    assert_eq!(cluster.files().len(), 3, "a read moves nothing");
    cluster.teardown().await;
}

/// Each upstream answer: a forged or spec-less zip and a 5xx answer 502 and
/// are refetched; 404 and 403 answer 404 and are remembered; a hanging
/// upstream answers 502 at its deadline and is retried. None keeps anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_upstream_answer_has_one_outcome() {
    let Some(cluster) = Cluster::new("imposters-upstream-answers").await else {
        return;
    };
    let (up, mock) = mock_upstream(1).await;
    let pod = cluster.pod(Some(up), None).await;
    for (x, status, fetches) in [
        (FORGED, StatusCode::BAD_GATEWAY, 2),
        (SPECLESS, StatusCode::BAD_GATEWAY, 2),
        (BROKEN, StatusCode::BAD_GATEWAY, 2),
        (ABSENT, StatusCode::NOT_FOUND, 1),
        (FORBIDDEN, StatusCode::NOT_FOUND, 1),
        (HANGING, StatusCode::BAD_GATEWAY, 2),
    ] {
        for _ in 0..2 {
            let started = std::time::Instant::now();
            let (got, _, _) = cluster.get(&pod, REALM, x, 2, 5).await;
            assert_eq!(got, status, "x={x}");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "x={x} waited past its deadline"
            );
        }
        assert_eq!(mock.hits(&format!("{x},2.5.zip")), fetches, "x={x}");
        assert!(!cluster.file(x, 2, 5).exists(), "x={x}");
        assert!(cluster.rows(x, 2, 5).await.is_empty(), "x={x}");
    }
    cluster.teardown().await;
}

/// Pod B misses a tile and is still waiting on its upstream when pod A
/// publishes other bytes for it: B serves A's published copy, and the
/// publication keeps A's bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_digest_conflict_across_pods_serves_the_published_copy() {
    let Some(cluster) = Cluster::new("imposters-conflict").await else {
        return;
    };
    let (up_a, mock_a) = mock_upstream(1).await;
    let (up_b, mock_b) = mock_upstream(2).await;
    mock_a.open_gate();
    let pod_a = cluster.pod(Some(up_a), None).await;
    let pod_b = cluster.pod(Some(up_b), None).await;
    let file = format!("{GATED},2.9.zip");

    let waiting = {
        let client = cluster.client.clone();
        let url = format!(
            "{}/bvimposters/imposters/realms/{}/0/{file}",
            pod_b.base,
            urlencoding::encode(REALM).replace('%', "%25")
        );
        tokio::spawn(async move { client.get(url).send().await.unwrap() })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while mock_b.hits(&file) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("pod B asked its upstream");

    let (status, _, ours) = cluster.get(&pod_a, REALM, GATED, 2, 9).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ours, tile_zip(GATED, 2, 9, 1));
    assert_eq!(cluster.published(GATED, 2, 9).await, ours);

    mock_b.open_gate();
    let resp = waiting.await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["x-bvi-source"], "published");
    assert_eq!(resp.bytes().await.unwrap().to_vec(), ours);

    // B's landing finds A's healthy archive and keeps it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(std::fs::read(cluster.file(GATED, 2, 9)).unwrap(), ours);
    let rows = cluster.rows(GATED, 2, 9).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].0.as_deref(),
        Some(sha2::Sha256::digest(&ours).as_slice())
    );
    cluster.teardown().await;
}

/// 64 concurrent requests for one tile split across two pods publish it
/// once: one file, one row, each pod asking its upstream at most once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_misses_across_pods_publish_once() {
    let Some(cluster) = Cluster::new("imposters-concurrent").await else {
        return;
    };
    let (up_a, mock_a) = mock_upstream(1).await;
    let (up_b, mock_b) = mock_upstream(1).await;
    let pods = [
        cluster.pod(Some(up_a), None).await,
        cluster.pod(Some(up_b), None).await,
    ];
    let expected = tile_zip(SLOW, 4, 11, 1);
    let mut requests = Vec::new();
    for i in 0..64 {
        let client = cluster.client.clone();
        let url = format!(
            "{}/bvimposters/imposters/realms/{}/0/{SLOW},4.11.zip",
            pods[i % 2].base,
            urlencoding::encode(REALM).replace('%', "%25")
        );
        requests.push(tokio::spawn(async move {
            let resp = client.get(url).send().await.unwrap();
            (resp.status(), resp.bytes().await.unwrap().to_vec())
        }));
    }
    for request in requests {
        let (status, body) = request.await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, expected);
    }
    assert_eq!(cluster.published(SLOW, 4, 11).await, expected);
    assert!(
        mock_a.total() <= 1 && mock_b.total() <= 1,
        "one fetch per pod"
    );
    let rows = cluster.rows(SLOW, 4, 11).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, 1, "placed once");
    let dir = cluster.file(SLOW, 4, 11).parent().unwrap().to_path_buf();
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    // Each pod's landing is detached: the one that lost removes its staged
    // file after its response.
    tokio::time::timeout(Duration::from_secs(10), async {
        while staged(&cluster.shared) != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a landing left its staged file");
    cluster.teardown().await;
}

/// With the database down a pod serves the fetched tile and keeps nothing,
/// and asks again on the next miss; a corrupt archive on the mount is never
/// served, and a pod that misses it refetches and repairs it in place.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_outage_keeps_nothing_and_a_corrupt_archive_is_repaired() {
    let Some(cluster) = Cluster::new("imposters-outage").await else {
        return;
    };
    let (up, mock) = mock_upstream(1).await;
    let ledger_down = cluster.pod(Some(up.clone()), Some(down_pool())).await;
    for fetches in 1..=2 {
        let (status, source, body) = cluster.get(&ledger_down, REALM, VALID, 6, 3).await;
        assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
        assert_eq!(body, tile_zip(VALID, 6, 3, 1));
        assert_eq!(
            mock.hits(&format!("{VALID},6.3.zip")),
            fetches,
            "not remembered"
        );
        // The detached landing gives up on the database before the next miss.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    assert!(!cluster.file(VALID, 6, 3).exists(), "nothing kept");
    assert!(cluster.rows(VALID, 6, 3).await.is_empty());
    assert_eq!(staged(&cluster.shared), 0);

    let pod_a = cluster.pod(Some(up.clone()), None).await;
    let (status, _, good) = cluster.get(&pod_a, REALM, VALID, 8, 3).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cluster.published(VALID, 8, 3).await, good);
    let path = cluster.file(VALID, 8, 3);
    std::fs::write(&path, &good[..good.len() / 2]).unwrap();

    let no_upstream = cluster.pod(None, None).await;
    let (status, _, _) = cluster.get(&no_upstream, REALM, VALID, 8, 3).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a corrupt archive is never served"
    );

    let fresh = cluster.pod(Some(up), None).await;
    let (status, source, body) = cluster.get(&fresh, REALM, VALID, 8, 3).await;
    assert_eq!((status, source.as_deref()), (StatusCode::OK, Some("cdn")));
    assert_eq!(body, good);
    tokio::time::timeout(Duration::from_secs(10), async {
        while std::fs::read(&path).unwrap() != good {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the archive was repaired");
    let (status, source, body) = cluster.get(&no_upstream, REALM, VALID, 8, 3).await;
    assert_eq!(
        (status, source.as_deref()),
        (StatusCode::OK, Some("published"))
    );
    assert_eq!(body, good);
    assert_eq!(cluster.rows(VALID, 8, 3).await.len(), 1);
    cluster.teardown().await;
}

/// A miss on a replica with no baker is queued in the database, baked once
/// by the other replica, published under the realm's name and then served
/// by both. The baked tile rests: a later miss of it on either replica runs
/// no second bake. A realm the table lacks leaves no row.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_miss_on_a_replica_without_a_baker_is_baked_by_the_other_and_served_by_both() {
    use std::os::unix::fs::PermissionsExt;
    let Some(cluster) = Cluster::new("imposters-two-pods-bake").await else {
        return;
    };
    // The realm the renderer loads: only its `/about` is asked, for readiness.
    let server = serve(Router::new().route("/about", axum::routing::get(|| async { "{}" }))).await;
    let (x, y, crc) = (20, 22, 4242);
    let zip = tile_zip(x, y, crc, 5);
    let fixture = cluster.root.join(format!("{x},{y}.{crc}.zip"));
    std::fs::write(&fixture, &zip).unwrap();
    let renderer_dir = key::realm_dir_of(&key::renderer_realm(&server)).unwrap();
    let ran = cluster.root.join("ran");
    let bin = cluster.root.join("impost.sh");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\necho run >> '{ran}'\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--zip-output\" ]; then out=\"$2\"; fi\n  shift\ndone\nmkdir -p \"$out/imposters/realms/{renderer_dir}/0\"\ncp '{fixture}' \"$out/imposters/realms/{renderer_dir}/0/\"\n",
            ran = ran.display(),
            fixture = fixture.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runs = || std::fs::read_to_string(&ran).map_or(0, |text| text.lines().count());

    let reader = cluster.bake_pod(None).await;
    let baker = cluster.bake_pod(Some((&bin, &server))).await;

    let (status, _, _) = cluster
        .get(&reader, "https://unknown.example.test", x, y, crc)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = cluster.get(&reader, REALM, x, y, crc).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the miss asks for the bake");

    let served = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (status, source, body) = cluster.get(&reader, NAME, x, y, crc).await;
            if status == StatusCode::OK {
                assert_eq!(source.as_deref(), Some("published"));
                return body;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the replica without a baker never served the baked tile");
    assert_eq!(served, zip);
    assert_eq!(cluster.published(x, y, crc).await, zip);
    for pod in [&reader, &baker] {
        for spelling in [
            REALM.to_string(),
            format!("{REALM}/about"),
            NAME.to_string(),
        ] {
            let (status, source, body) = cluster.get(pod, &spelling, x, y, crc).await;
            assert_eq!(
                (status, source.as_deref()),
                (StatusCode::OK, Some("published")),
                "{spelling}"
            );
            assert_eq!(body, zip);
        }
    }
    assert_eq!(cluster.files(), [cluster.file(x, y, crc)]);

    // The outcome is recorded: the tile rests, uncounted, claimed once.
    let recorded = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let [(at, status, 0, claims)] = cluster.bakes().await.as_slice()
                && (*at, status.as_str()) == (x, "resting")
            {
                return *claims;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the bake was never recorded"));
    assert!(recorded > 0, "claimed");
    assert_eq!(runs(), 1, "baked once");

    // Another crc of the resting tile, missed on each replica: no second bake.
    for pod in [&baker, &reader] {
        let (status, _, _) = cluster.get(pod, REALM, x, y, crc + 1).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        cluster.bakes().await,
        [(x, "resting".to_string(), 0, recorded)],
        "not claimed again"
    );
    assert_eq!(runs(), 1);
    assert_eq!(staged(&cluster.shared), 0);
    assert!(
        !cluster.root.join("bakes/wanted").exists(),
        "the queue is rows, not marker files"
    );
    cluster.teardown().await;
}

/// A tile refused under one holder of the `imposters-bake` lease stays
/// refused under the next: the second baker, which never saw the failure,
/// takes the lease, bakes another tile, and neither it nor a replica started
/// later queues or renders the refused one.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_tile_stays_refused_after_a_lease_takeover() {
    use std::os::unix::fs::PermissionsExt;
    let Some(cluster) = Cluster::new("imposters-two-pods-takeover").await else {
        return;
    };
    let server = serve(Router::new().route("/about", axum::routing::get(|| async { "{}" }))).await;
    let (bad_x, bad_y) = (30, 32);
    let (x, y, crc) = (40, 42, 77);
    let zip = tile_zip(x, y, crc, 6);
    let fixture = cluster.root.join(format!("{x},{y}.{crc}.zip"));
    std::fs::write(&fixture, &zip).unwrap();
    let renderer_dir = key::realm_dir_of(&key::renderer_realm(&server)).unwrap();
    let ran = cluster.root.join("ran");
    let bin = cluster.root.join("impost.sh");
    // Fails the bad tile, bakes any other.
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nout=\"\"\nloc=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--zip-output\" ]; then out=\"$2\"; fi\n  if [ \"$1\" = \"--location\" ]; then loc=\"$2\"; fi\n  shift\ndone\necho \"$loc\" >> '{ran}'\nif [ \"$loc\" = \"{bad_x},{bad_y}\" ]; then exit 1; fi\nmkdir -p \"$out/imposters/realms/{renderer_dir}/0\"\ncp '{fixture}' \"$out/imposters/realms/{renderer_dir}/0/\"\n",
            ran = ran.display(),
            fixture = fixture.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runs_of = |loc: String| {
        std::fs::read_to_string(&ran).map_or(0, |text| text.lines().filter(|l| *l == loc).count())
    };
    let namespace = format!("imposters-takeover-{}", uuid::Uuid::new_v4().simple());
    let leased = || {
        catalyst::jobs::Jobs::with_leases(
            cluster.db.pool.clone(),
            catalyst::jobs::LeaseSettings::from_millis(namespace.clone(), 3000, 3000).unwrap(),
        )
    };
    let refused = || async {
        let rows = cluster.bakes().await;
        rows.into_iter().find(|(at, ..)| *at == bad_x)
    };

    let first = cluster
        .bake_pod_with(Some((&bin, &server)), leased(), 1)
        .await;
    let reader = cluster.bake_pod(None).await;
    let (status, _, _) = cluster.get(&reader, REALM, bad_x, bad_y, 1).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let row = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match refused().await {
                Some(row) if row.1 == "resting" => return row,
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
    .await
    .expect("the first baker never refused the tile");
    assert_eq!(row.2, 1, "one failure is the limit");
    assert_eq!(runs_of(format!("{bad_x},{bad_y}")), 1);

    // The second baker waits for the lease; the first one gives it up.
    let second = cluster
        .bake_pod_with(Some((&bin, &server)), leased(), 1)
        .await;
    let stopped = first
        .jobs
        .as_ref()
        .unwrap()
        .shutdown(Duration::from_secs(10))
        .await;
    assert!(stopped.is_empty(), "{stopped:?}");
    let (status, _, _) = cluster.get(&reader, REALM, x, y, crc).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the miss asks for the bake");
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let (status, _, body) = cluster.get(&reader, NAME, x, y, crc).await;
            if status == StatusCode::OK {
                assert_eq!(body, zip);
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the second baker never took the lease and baked");

    // Misses of the refused tile on replicas that never asked for it.
    let late = cluster.bake_pod(None).await;
    for pod in [&second, &late] {
        let (status, _, _) = cluster.get(pod, REALM, bad_x, bad_y, 2).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(refused().await, Some(row), "not queued, not claimed again");
    assert_eq!(
        runs_of(format!("{bad_x},{bad_y}")),
        1,
        "the next holder does not render a refused tile"
    );
    let status: serde_json::Value = cluster
        .client
        .get(format!("{}/bvimposters/status", second.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let quarantine = status["quarantine"].as_array().unwrap();
    assert_eq!(quarantine.len(), 1, "{status}");
    assert_eq!(quarantine[0]["failures"], 1);
    assert!(status["bake_queue"].as_array().unwrap().is_empty());
    // The lease session ends before its database goes.
    let jobs = second.jobs.as_ref().unwrap();
    jobs.shutdown(Duration::from_secs(10)).await;
    cluster.teardown().await;
}

/// A miss's bake row is a rebake exactly when the ledger records an archive
/// of its tile under any crc, whatever crc the request names: a tile one pod
/// published is a rebake on another pod's miss of another crc, a tile never
/// published is not, and the depth of rebakes never refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_miss_is_queued_as_a_rebake_only_when_its_tile_is_published() {
    let Some(cluster) = Cluster::new("imposters-bake-class").await else {
        return;
    };
    let (up, _) = mock_upstream(1).await;
    let publisher = cluster.pod(Some(up), None).await;
    let (status, _, _) = cluster.get(&publisher, REALM, VALID, 2, 77).await;
    assert_eq!(status, StatusCode::OK);
    cluster.published(VALID, 2, 77).await;

    let asker = cluster.bake_pod(None).await;
    let rows = async |n: usize| {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let rows: Vec<(i32, bool, String)> =
                    sqlx::query_as("SELECT x, rebake, status FROM ops.imposter_bakes ORDER BY x")
                        .fetch_all(&cluster.db.pool)
                        .await
                        .unwrap();
                if rows.len() == n {
                    return rows;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the misses were queued")
    };
    // The rebake first: an open row of any class fills the rebakes' depth.
    for crc in [78, 4_000_000] {
        let (status, _, _) = cluster.get(&asker, REALM, VALID, 2, crc).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    rows(1).await;
    let (status, _, _) = cluster.get(&asker, REALM, ABSENT, 2, 77).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let classes = rows(2).await;
    assert_eq!(
        classes,
        [
            (VALID, true, "queued".to_string()),
            (ABSENT, false, "queued".to_string())
        ]
    );
    cluster.teardown().await;
}
