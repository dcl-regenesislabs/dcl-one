//! The worker against a scratch database, a throwaway blob store and a
//! stand-in renderer: what a run takes and in which order, what it closes
//! without a render, and what becomes of an avatar the renderer refused or
//! crashed on.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use bytes::Bytes;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::Semaphore;

use super::*;
use crate::profile_images::render::Run;

/// A renderer stand-in. It records the entities of every run and holds each
/// run until [`Stub::release`] lets it end. As the renderer does, it writes
/// nothing for a run that holds a refused avatar, and it "crashes" on a run
/// that holds a crashing one.
#[derive(Default)]
pub(crate) struct Stub {
    pub(crate) runs: Mutex<Vec<Vec<String>>>,
    gate: Option<Semaphore>,
    /// Avatars the renderer refuses (it exits 3 and writes nothing).
    pub(crate) refused: Mutex<HashSet<String>>,
    /// Avatars the renderer dies on.
    pub(crate) crashing: Mutex<HashSet<String>>,
    /// Avatars whose run panics in the worker.
    pub(crate) panicking: Mutex<HashSet<String>>,
    /// Avatars whose body picture comes out too large to store.
    pub(crate) oversized: Mutex<HashSet<String>>,
    /// Every run ends this way, whatever it holds.
    pub(crate) fault: Mutex<Option<Fault>>,
}

impl Stub {
    /// A stub whose runs end only when released.
    fn held() -> Self {
        Self {
            gate: Some(Semaphore::new(0)),
            ..Self::default()
        }
    }

    fn release(&self, runs: usize) {
        if let Some(gate) = &self.gate {
            gate.add_permits(runs);
        }
    }

    fn sizes(&self) -> Vec<usize> {
        self.runs.lock().iter().map(Vec::len).collect()
    }
}

impl Draw for Stub {
    fn draw(&self, entries: Vec<Entry>) -> BoxFuture<'_, Run> {
        Box::pin(async move {
            self.runs
                .lock()
                .push(entries.iter().map(|e| e.entity.clone()).collect());
            if let Some(gate) = &self.gate {
                gate.acquire().await.unwrap().forget();
            }
            if let Some(fault) = *self.fault.lock() {
                return Run {
                    error: Some("no graphics device".into()),
                    fault: Some(fault),
                    ..Run::default()
                };
            }
            let panicking = self.panicking.lock().clone();
            assert!(
                !entries.iter().any(|e| panicking.contains(&e.entity)),
                "the run panics"
            );
            let crashing = self.crashing.lock().clone();
            if entries.iter().any(|e| crashing.contains(&e.entity)) {
                return Run {
                    error: Some("avatar renderer exited with status 101".into()),
                    fault: Some(Fault::Crashed),
                    ..Run::default()
                };
            }
            let refused = self.refused.lock().clone();
            if entries.iter().any(|e| refused.contains(&e.entity)) {
                return Run {
                    error: Some("avatar_render: a texture failed to load".into()),
                    ..Run::default()
                };
            }
            let oversized = self.oversized.lock().clone();
            Run {
                pictures: entries
                    .iter()
                    .map(|e| {
                        let hash = avatar_hash(&e.avatar);
                        let body = if oversized.contains(&e.entity) {
                            Bytes::from(vec![0_u8; 9 << 20])
                        } else {
                            Bytes::from(format!("body {hash}"))
                        };
                        (
                            e.entity.clone(),
                            Pictures {
                                body,
                                face: Bytes::from(format!("face {hash}")),
                            },
                        )
                    })
                    .collect(),
                ..Run::default()
            }
        })
    }

    fn time_limit(&self, entries: usize) -> Duration {
        Duration::from_secs(60 + 15 * entries as u64)
    }
}

pub(crate) struct Fixture {
    pub(crate) pool: PgPool,
    pub(crate) worker: Arc<Worker>,
    pub(crate) stub: Arc<Stub>,
    pub(crate) cache: ImageCache,
    pub(crate) storage: Arc<Storage>,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A scratch database a worker serves (so deployments queue jobs), a blob
/// store of its own and a worker over `stub` that takes at most `batch`
/// avatars to a run.
pub(crate) async fn fixture(stub: Stub, batch: usize) -> Option<Fixture> {
    fixture_with(stub, batch, None).await
}

/// [`fixture`], the worker leaving what `peers` hold to an origin.
async fn fixture_with(stub: Stub, batch: usize, peers: Option<Peers>) -> Option<Fixture> {
    let pool = crate::db::scratch::isolated_pool(8).await?;
    jobs::worker_seen(&pool).await.unwrap();
    let dir = std::env::temp_dir().join(format!("cpi-worker-{}", uuid::Uuid::new_v4().simple()));
    let storage = Arc::new(Storage::from_config(&dir).await.unwrap());
    let cache = ImageCache::new(pool.clone(), storage.clone(), 0, None);
    let stub = Arc::new(stub);
    let mut worker = Worker::new(
        pool.clone(),
        storage.clone(),
        cache.clone(),
        stub.clone(),
        WorkerSettings {
            batch,
            poll: Duration::from_millis(100),
            max_attempts: 3,
            stop_grace: Duration::from_millis(200),
            fault_pause: Duration::from_millis(800),
        },
    );
    if let Some(peers) = peers {
        worker = worker.with_peers(peers);
    }
    let worker = Arc::new(worker);
    Some(Fixture {
        pool,
        worker,
        stub,
        cache,
        storage,
        dir,
    })
}

/// A distinct, canonical-looking CIDv1 (`bafkrei` and 64 base32 letters),
/// which the image routes accept. `_role` only names the entity where a test
/// makes it.
pub(crate) fn entity(_role: &str) -> String {
    let m: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .bytes()
        .map(|b| (b'a' + (b % 16)) as char)
        .collect();
    format!("bafkrei{m}{m}")
}

/// An avatar no other test profile wears.
pub(crate) fn avatar() -> Value {
    json!({
        "bodyShape": "urn:decentraland:off-chain:base-avatars:BaseMale",
        "wearables": [format!("urn:decentraland:off-chain:base-avatars:{}", uuid::Uuid::new_v4().simple())],
        "eyes": { "color": { "r": 0.1, "g": 0.2, "b": 0.3 } },
    })
}

/// A profile deployment `at` seconds into the test's time, with `avatar`
/// (`None`: metadata without one); returns its row id.
pub(crate) async fn deploy(pool: &PgPool, entity: &str, avatar: Option<&Value>, at: i64) -> i32 {
    let metadata = match avatar {
        Some(avatar) => json!({ "v": { "avatars": [ { "name": "someone", "avatar": avatar } ] } }),
        None => json!({ "v": { "avatars": [] } }),
    };
    sqlx::query_scalar(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, \
             entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ('0xowner', 'v3', 'profile', $1, $2, \
                 to_timestamp(1700000000 + $3::float8) AT TIME ZONE 'UTC', ARRAY['0xOwner'], \
                 timezone('UTC', now()), '[]'::json) RETURNING id",
    )
    .bind(entity)
    .bind(metadata)
    .bind(at as f64)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn ask(pool: &PgPool, entity: &str) {
    jobs::enqueue(pool, entity, "0xowner", jobs::now(), jobs::PRIORITY_READER)
        .await
        .unwrap();
}

async fn job(pool: &PgPool, entity: &str) -> (String, i32, bool, Option<String>) {
    sqlx::query_as(
        "SELECT status, attempts, alone, last_error FROM social.profile_image_jobs WHERE entity_id = $1",
    )
    .bind(entity)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn status(pool: &PgPool, entity: &str) -> String {
    job(pool, entity).await.0
}

async fn due_now(pool: &PgPool, entity: &str) {
    sqlx::query(
        "UPDATE social.profile_image_jobs SET next_attempt_at = timezone('UTC', now()) \
         WHERE entity_id = $1",
    )
    .bind(entity)
    .execute(pool)
    .await
    .unwrap();
}

/// Waits until the stub has been handed `runs` runs.
async fn started(stub: &Stub, runs: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while stub.runs.lock().len() < runs {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the runs started");
}

/// Fills, lets the run it started end, and repeats until nothing is due.
async fn drain(f: &Fixture) {
    let mut runs = JoinSet::new();
    loop {
        f.worker.fill(&mut runs).await.unwrap();
        if runs.is_empty() {
            return;
        }
        f.stub.release(1);
        while runs.join_next().await.is_some() {}
    }
}

#[tokio::test]
async fn one_run_at_a_time_takes_a_reader_alone_then_full_batches() {
    let Some(f) = fixture(Stub::held(), 8).await else {
        return;
    };
    let mut runs = JoinSet::new();

    // Nothing due: no renderer runs.
    f.worker.fill(&mut runs).await.unwrap();
    assert!(runs.is_empty());
    assert!(f.stub.runs.lock().is_empty());

    // Nine deployments and a reader's request: the reader's job runs first,
    // alone, behind no batch.
    for at in 0..9 {
        deploy(&f.pool, &entity("p"), Some(&avatar()), at).await;
    }
    let asked = entity("r");
    deploy(&f.pool, &asked, Some(&avatar()), -100).await;
    ask(&f.pool, &asked).await;
    f.worker.fill(&mut runs).await.unwrap();
    started(&f.stub, 1).await;
    assert_eq!(*f.stub.runs.lock(), vec![vec![asked.clone()]]);

    // While a run is in progress nothing more starts, whatever is due.
    f.worker.fill(&mut runs).await.unwrap();
    assert_eq!(runs.len(), 1);
    let claimed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.profile_image_jobs WHERE status = 'rendering'",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(claimed, 1, "and nothing more is claimed");

    // The run ends: its job is done and its pictures stored.
    f.stub.release(1);
    assert_eq!(runs.join_next().await.unwrap().unwrap(), None);
    assert_eq!(status(&f.pool, &asked).await, "done");
    assert!(f.cache.holds(&asked, ImageKind::Face).await);
    assert!(f.cache.holds(&asked, ImageKind::Body).await);

    // The deployments follow, a full batch to a run.
    drain(&f).await;
    assert_eq!(f.stub.sizes(), vec![1, 8, 1]);
    let done: i64 =
        sqlx::query_scalar("SELECT count(*) FROM social.profile_image_jobs WHERE status = 'done'")
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(done, 10);
}

#[tokio::test]
async fn waiting_readers_come_before_the_backlog_each_alone() {
    let Some(f) = fixture(Stub::held(), 8).await else {
        return;
    };
    for at in 0..5 {
        deploy(&f.pool, &entity("p"), Some(&avatar()), at).await;
    }
    let mut asked = HashSet::new();
    for at in 0..3 {
        let reader = entity("r");
        deploy(&f.pool, &reader, Some(&avatar()), -100 - at).await;
        ask(&f.pool, &reader).await;
        asked.insert(reader);
    }

    // Three readers wait and five deployments are due: each reader gets a
    // run of its own, none shares a batch, and the deployments come after.
    drain(&f).await;
    assert_eq!(f.stub.sizes(), vec![1, 1, 1, 5]);
    let first: HashSet<String> = f.stub.runs.lock()[..3].iter().flatten().cloned().collect();
    assert_eq!(first, asked);
}

#[tokio::test]
async fn an_avatar_a_shared_run_refused_runs_again_alone_then_waits_for_its_retry() {
    let Some(f) = fixture(Stub::held(), 4).await else {
        return;
    };
    let (good, bad, fine) = (entity("a"), entity("b"), entity("c"));
    for (at, e) in [&good, &bad, &fine].into_iter().enumerate() {
        deploy(&f.pool, e, Some(&avatar()), at as i64).await;
    }
    f.stub.refused.lock().insert(bad.clone());

    drain(&f).await;

    // One shared run of three wrote nothing; each then ran alone, uncounted.
    assert_eq!(f.stub.sizes(), vec![3, 1, 1, 1]);
    for e in [&good, &fine] {
        assert_eq!(status(&f.pool, e).await, "done");
        assert!(f.cache.holds(e, ImageKind::Face).await);
    }
    let (state, attempts, alone, error) = job(&f.pool, &bad).await;
    assert_eq!((state.as_str(), attempts, alone), ("queued", 1, true));
    assert!(error.unwrap().contains("texture"));
    assert!(!f.cache.holds(&bad, ImageKind::Face).await);

    // Its third failure alone ends the job.
    for _ in 0..2 {
        due_now(&f.pool, &bad).await;
        drain(&f).await;
    }
    assert_eq!(job(&f.pool, &bad).await.0, "failed");
    assert_eq!(f.stub.sizes().len(), 6);
}

#[tokio::test]
async fn an_avatar_that_crashes_the_renderer_is_isolated_and_ends_failed() {
    let Some(f) = fixture(Stub::held(), 4).await else {
        return;
    };
    let (good, bad, fine) = (entity("a"), entity("b"), entity("c"));
    for (at, e) in [&good, &bad, &fine].into_iter().enumerate() {
        deploy(&f.pool, e, Some(&avatar()), at as i64).await;
    }
    f.stub.crashing.lock().insert(bad.clone());

    // The shared run dies. Its jobs are not claimed together again: each
    // runs alone, the two good ones are drawn and the crash is counted
    // against the one avatar that causes it.
    let mut runs = JoinSet::new();
    f.worker.fill(&mut runs).await.unwrap();
    f.stub.release(1);
    assert_eq!(
        runs.join_next().await.unwrap().unwrap(),
        Some(Fault::Crashed),
        "the run reports the crash"
    );
    for e in [&good, &bad, &fine] {
        let (state, attempts, alone, _) = job(&f.pool, e).await;
        assert_eq!((state.as_str(), attempts, alone), ("queued", 0, true));
    }
    drain(&f).await;
    assert_eq!(f.stub.sizes(), vec![3, 1, 1, 1]);
    for e in [&good, &fine] {
        assert_eq!(status(&f.pool, e).await, "done");
    }
    let (state, attempts, alone, error) = job(&f.pool, &bad).await;
    assert_eq!((state.as_str(), attempts, alone), ("queued", 1, true));
    assert!(error.unwrap().contains("status 101"));

    // It does not come back forever: the third crash alone ends the job.
    for _ in 0..2 {
        due_now(&f.pool, &bad).await;
        drain(&f).await;
    }
    assert_eq!(job(&f.pool, &bad).await.0, "failed");
    assert_eq!(f.stub.sizes().len(), 6);
    due_now(&f.pool, &bad).await;
    drain(&f).await;
    assert_eq!(f.stub.sizes().len(), 6, "a failed job is not claimed");
}

#[tokio::test]
async fn what_fails_for_one_job_leaves_the_others_of_its_run_done() {
    let Some(f) = fixture(Stub::default(), 4).await else {
        return;
    };
    let (good, big, fine) = (entity("a"), entity("b"), entity("c"));
    for (at, e) in [&good, &big, &fine].into_iter().enumerate() {
        deploy(&f.pool, e, Some(&avatar()), at as i64).await;
    }
    // Its body picture is larger than a stored picture may be.
    f.stub.oversized.lock().insert(big.clone());

    drain(&f).await;

    assert_eq!(f.stub.sizes(), vec![3]);
    for e in [&good, &fine] {
        assert_eq!(status(&f.pool, e).await, "done");
        assert!(f.cache.holds(e, ImageKind::Body).await);
    }
    let (state, attempts, alone, error) = job(&f.pool, &big).await;
    assert_eq!((state.as_str(), attempts, alone), ("queued", 1, true));
    assert!(error.unwrap().contains("storing the pictures failed"));
    assert!(
        !f.cache.holds(&big, ImageKind::Face).await,
        "neither picture without the other"
    );
}

#[tokio::test]
async fn a_job_claimed_past_its_attempts_with_no_outcome_fails_undrawn() {
    let Some(f) = fixture(Stub::default(), 4).await else {
        return;
    };
    let lost = entity("l");
    deploy(&f.pool, &lost, Some(&avatar()), 1).await;
    // As after three leases that ran out: its workers died holding it.
    sqlx::query("UPDATE social.profile_image_jobs SET attempts = 3 WHERE entity_id = $1")
        .bind(&lost)
        .execute(&f.pool)
        .await
        .unwrap();

    drain(&f).await;

    let (state, attempts, _, error) = job(&f.pool, &lost).await;
    assert_eq!((state.as_str(), attempts), ("failed", 3));
    assert!(error.unwrap().contains("without an outcome"));
    assert!(f.stub.runs.lock().is_empty());

    // A reader who asks an hour later gets it one real attempt.
    sqlx::query(
        "UPDATE social.profile_image_jobs SET updated_at = updated_at - interval '2 hours' \
         WHERE entity_id = $1",
    )
    .bind(&lost)
    .execute(&f.pool)
    .await
    .unwrap();
    ask(&f.pool, &lost).await;
    drain(&f).await;
    assert_eq!(status(&f.pool, &lost).await, "done");
    assert_eq!(*f.stub.runs.lock(), vec![vec![lost.clone()]]);
    // Drawn after all: a later failure is a first failure again.
    let failures: i32 =
        sqlx::query_scalar("SELECT failures FROM social.profile_image_jobs WHERE entity_id = $1")
            .bind(&lost)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(failures, 0);
}

#[tokio::test]
async fn a_retry_is_claimed_before_new_work() {
    let Some(f) = fixture(Stub::held(), 8).await else {
        return;
    };
    let retry = entity("r");
    deploy(&f.pool, &retry, Some(&avatar()), 1).await;
    for at in 10..14 {
        deploy(&f.pool, &entity("p"), Some(&avatar()), at).await;
    }
    // As after a shared run that wrote nothing for it.
    sqlx::query("UPDATE social.profile_image_jobs SET alone = true WHERE entity_id = $1")
        .bind(&retry)
        .execute(&f.pool)
        .await
        .unwrap();

    let mut runs = JoinSet::new();
    f.worker.fill(&mut runs).await.unwrap();
    started(&f.stub, 1).await;
    assert_eq!(
        *f.stub.runs.lock(),
        vec![vec![retry]],
        "older than every new job, and first"
    );
    f.stub.release(1);
    while runs.join_next().await.is_some() {}
}

#[tokio::test]
async fn what_needs_no_render_is_closed_without_one() {
    let Some(f) = fixture(Stub::default(), 8).await else {
        return;
    };
    let (replaced, stored, bare, asked, drawn, unreadable) = (
        entity("x"),
        entity("s"),
        entity("n"),
        entity("w"),
        entity("d"),
        entity("u"),
    );
    let newer = deploy(&f.pool, &drawn, Some(&avatar()), 50).await;
    let old = deploy(&f.pool, &replaced, Some(&avatar()), 1).await;
    sqlx::query("UPDATE content.deployments SET deleter_deployment = $2 WHERE id = $1")
        .bind(old)
        .bind(newer)
        .execute(&f.pool)
        .await
        .unwrap();
    deploy(&f.pool, &stored, Some(&avatar()), 2).await;
    for kind in [ImageKind::Face, ImageKind::Body] {
        f.cache
            .put(
                &stored,
                kind,
                ImageSource::Origin,
                &Bytes::from_static(b"from the origin"),
            )
            .await
            .unwrap();
    }
    deploy(&f.pool, &bare, None, 3).await;
    // A replaced profile is not drawn for a reader either.
    let asked_row = deploy(&f.pool, &asked, Some(&avatar()), 4).await;
    sqlx::query("UPDATE content.deployments SET deleter_deployment = $2 WHERE id = $1")
        .bind(asked_row)
        .bind(newer)
        .execute(&f.pool)
        .await
        .unwrap();
    ask(&f.pool, &asked).await;
    // A job whose deployment row is gone.
    let pruned = entity("g");
    jobs::enqueue(
        &f.pool,
        &pruned,
        "0xowner",
        jobs::now(),
        jobs::PRIORITY_DEPLOYMENT,
    )
    .await
    .unwrap();
    // Rows that name pictures the store no longer has: not stored, so drawn.
    deploy(&f.pool, &unreadable, Some(&avatar()), 5).await;
    for kind in ["face", "body"] {
        sqlx::query(
            "INSERT INTO social.profile_images (entity_id, kind, blob_cid, byte_size, source, stored_at) \
             VALUES ($1, $2, $3, 10, 'render', timezone('UTC', now()))",
        )
        .bind(&unreadable)
        .bind(kind)
        .bind(entity("gone"))
        .execute(&f.pool)
        .await
        .unwrap();
    }

    drain(&f).await;

    assert_eq!(status(&f.pool, &replaced).await, "superseded");
    assert_eq!(status(&f.pool, &pruned).await, "superseded");
    assert_eq!(status(&f.pool, &stored).await, "skipped");
    assert_eq!(status(&f.pool, &bare).await, "skipped");
    assert_eq!(status(&f.pool, &asked).await, "superseded");
    assert_eq!(status(&f.pool, &drawn).await, "done");
    assert_eq!(status(&f.pool, &unreadable).await, "done");
    assert!(f.cache.get(&unreadable, ImageKind::Face).await.is_some());
    let rendered: HashSet<String> = f.stub.runs.lock().iter().flatten().cloned().collect();
    assert_eq!(rendered, HashSet::from([drawn, unreadable]));
    assert_eq!(
        f.cache.get(&stored, ImageKind::Face).await.unwrap(),
        "from the origin"
    );
}

/// A synced profile's entity id and entity file: the id is the file's CIDv1,
/// as a source's answer has to show.
fn synced() -> (String, String) {
    let file = format!(
        r#"{{"type":"profile","nonce":"{}"}}"#,
        uuid::Uuid::new_v4().simple()
    );
    (crate::auth::hash_bytes_v1(file.as_bytes()), file)
}

/// What a peer content server on loopback answers; 404 for any other entity.
#[derive(Default)]
struct Holds {
    /// Entity id to entity file, answered 200.
    files: HashMap<String, String>,
    /// Of `files`, the ones answered through a redirect to the file.
    moved: Vec<String>,
    /// Answered 200 with a page that is not their file.
    lies: Vec<String>,
    /// Answered 503.
    down: Vec<String>,
    /// Every entity asked for, in order.
    asked: Mutex<Vec<String>>,
}

async fn peer(holds: std::sync::Arc<Holds>) -> String {
    use axum::extract::Path;
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let files = holds.clone();
    let app = axum::Router::new()
        .route(
            "/content/contents/{entity}",
            axum::routing::get(move |Path(entity): Path<String>| {
                holds.asked.lock().push(entity.clone());
                let resp = if holds.moved.contains(&entity) {
                    let to = format!("/content/files/{entity}");
                    (StatusCode::FOUND, [(header::LOCATION, to)]).into_response()
                } else if let Some(file) = holds.files.get(&entity) {
                    (StatusCode::OK, file.clone()).into_response()
                } else if holds.lies.contains(&entity) {
                    (StatusCode::OK, "<html>a page for every path</html>").into_response()
                } else if holds.down.contains(&entity) {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                };
                async move { resp }
            }),
        )
        .route(
            "/content/files/{entity}",
            axum::routing::get(move |Path(entity): Path<String>| {
                let resp = match files.files.get(&entity) {
                    Some(file) => (StatusCode::OK, file.clone()).into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                };
                async move { resp }
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}/content")
}

#[tokio::test]
async fn a_profile_the_claim_had_no_time_to_ask_about_goes_back_uncounted() {
    // A source that takes connections and never answers: each question waits
    // out the request limit (1 s in tests), so the claim's 2.5 s wait fits two
    // waves of four, and the rest of a batch of sixteen is not asked.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            open.push(socket);
        }
    });
    let sources = vec![format!("http://{addr}/content")];
    let http = crate::content::sync::sources_http_client(&sources).unwrap();
    let Some(f) = fixture_with(Stub::default(), 16, Some(Peers::new(http, sources))).await else {
        return;
    };
    let ids: Vec<String> = (0..16).map(|_| entity("n")).collect();
    for (at, id) in (1..).zip(&ids) {
        deploy(&f.pool, id, Some(&avatar()), at).await;
    }
    let mut runs = JoinSet::new();
    f.worker.fill(&mut runs).await.unwrap();
    while runs.join_next().await.is_some() {}
    let (mut unsure, mut unasked) = (0, 0);
    for id in &ids {
        let (state, attempts, alone, error) = job(&f.pool, id).await;
        let error = error.unwrap();
        assert_eq!((state.as_str(), attempts), ("queued", 0), "{error}");
        if error.contains("not asked before the claim's wait ran out") {
            // Uncounted and not alone: nothing failed.
            assert!(!alone);
            unasked += 1;
        } else {
            assert!(alone && error.contains("no answer in 1000 ms"), "{error}");
            unsure += 1;
        }
    }
    assert!(
        unsure >= 4 && unasked >= 4,
        "{unsure} unsure, {unasked} not asked"
    );
    assert!(f.stub.runs.lock().is_empty());
}

#[tokio::test]
async fn with_an_origin_a_profile_the_sync_sources_hold_is_left_to_it() {
    let ((first, first_file), (moved, moved_file)) = (synced(), synced());
    let ((second, second_file), (reused, reused_file)) = (synced(), synced());
    let (here, partly, fooled, unsure) = (entity("h"), entity("p"), entity("f"), entity("u"));
    // The first source redirects `moved` to its file and does not answer for
    // `second`, which the second holds, nor for `partly`, which the second
    // does not hold. For `fooled` it answers 200 with a page that is not the
    // entity's file. Neither answers for `unsure`.
    let holds = [
        std::sync::Arc::new(Holds {
            files: HashMap::from([
                (first.clone(), first_file),
                (moved.clone(), moved_file),
                (reused.clone(), reused_file),
            ]),
            moved: vec![moved.clone()],
            lies: vec![fooled.clone()],
            down: vec![second.clone(), partly.clone(), unsure.clone()],
            ..Holds::default()
        }),
        std::sync::Arc::new(Holds {
            files: HashMap::from([(second.clone(), second_file)]),
            down: vec![unsure.clone()],
            ..Holds::default()
        }),
    ];
    let sources = vec![peer(holds[0].clone()).await, peer(holds[1].clone()).await];
    let asked = |entity: &str| -> usize {
        holds
            .iter()
            .map(|h| h.asked.lock().iter().filter(|e| *e == entity).count())
            .sum()
    };
    // The sync client, as the worker's: it trusts these loopback sources.
    let http = crate::content::sync::sources_http_client(&sources).unwrap();
    let peers = Peers::new(http, sources);
    let Some(f) = fixture_with(Stub::default(), 8, Some(peers)).await else {
        return;
    };
    let shared = avatar();
    deploy(&f.pool, &first, Some(&avatar()), 1).await;
    deploy(&f.pool, &moved, Some(&avatar()), 2).await;
    deploy(&f.pool, &second, Some(&avatar()), 3).await;
    deploy(&f.pool, &unsure, Some(&avatar()), 4).await;
    // Deployed here: the second source's 404 is enough while the first does
    // not answer, or answers without the entity's file.
    deploy(&f.pool, &partly, Some(&avatar()), 5).await;
    deploy(&f.pool, &fooled, Some(&avatar()), 6).await;
    // Deployed here, and drawn with the avatar a profile the origin draws
    // wears as well.
    deploy(&f.pool, &here, Some(&shared), 7).await;
    drain(&f).await;
    deploy(&f.pool, &reused, Some(&shared), 8).await;
    // A reader's job too.
    ask(&f.pool, &reused).await;
    drain(&f).await;

    let rendered: HashSet<String> = f.stub.runs.lock().iter().flatten().cloned().collect();
    assert_eq!(
        rendered,
        HashSet::from([here.clone(), partly.clone(), fooled.clone()])
    );
    for drawn in [&here, &partly, &fooled] {
        assert_eq!(status(&f.pool, drawn).await, "done");
    }
    for held in [&first, &moved, &second, &reused] {
        assert_eq!(status(&f.pool, held).await, "skipped");
        assert!(f.cache.get(held, ImageKind::Face).await.is_none());
    }
    // No source answered: back uncounted, as after a failed download, and
    // not due at once.
    let (state, attempts, alone, error) = job(&f.pool, &unsure).await;
    assert_eq!((state.as_str(), attempts, alone), ("queued", 0, true));
    assert!(error.unwrap().contains("503"));

    // A reader's request reopens a job left to the origin; the worker closes
    // it again without asking any source.
    let before = asked(&first);
    ask(&f.pool, &first).await;
    drain(&f).await;
    assert_eq!(status(&f.pool, &first).await, "skipped");
    assert_eq!(asked(&first), before);

    // One drawn here, asked for again, closes on its stored pictures with no
    // question to the sources.
    let before = asked(&here);
    ask(&f.pool, &here).await;
    assert_eq!(status(&f.pool, &here).await, "queued");
    drain(&f).await;
    assert_eq!(status(&f.pool, &here).await, "skipped");
    assert_eq!(asked(&here), before);
}

#[tokio::test]
async fn a_profile_with_a_drawn_avatar_takes_its_pictures() {
    let Some(f) = fixture(Stub::default(), 8).await else {
        return;
    };
    let worn = json!({
        "bodyShape": "urn:decentraland:off-chain:base-avatars:BaseFemale",
        "wearables": ["urn:a:Hat", "urn:b:shoes"],
        "skin": { "color": { "r": 0.5, "g": 0.25, "b": 0.125 } },
    });
    let first = entity("f");
    deploy(&f.pool, &first, Some(&worn), 1).await;
    drain(&f).await;
    assert_eq!(status(&f.pool, &first).await, "done");
    assert_eq!(f.stub.sizes(), vec![1]);

    // The same look, redeployed: other order, other case, a new name.
    let again = entity("s");
    let same = json!({
        "wearables": ["URN:B:SHOES", "urn:a:hat"],
        "bodyShape": "urn:decentraland:off-chain:base-avatars:basefemale",
        "skin": { "color": { "r": 0.500_01, "g": 0.25, "b": 0.125 } },
        "emotes": [{ "slot": 0, "urn": "wave" }],
    });
    deploy(&f.pool, &again, Some(&same), 2).await;
    drain(&f).await;

    assert_eq!(status(&f.pool, &again).await, "reused");
    assert_eq!(f.stub.sizes(), vec![1], "no second render");
    for kind in [ImageKind::Face, ImageKind::Body] {
        assert_eq!(
            f.cache.get(&again, kind).await.unwrap(),
            f.cache.get(&first, kind).await.unwrap()
        );
    }

    // Another skin colour is another picture.
    let other = entity("o");
    let mut changed = worn.clone();
    changed["skin"]["color"]["r"] = json!(0.6);
    deploy(&f.pool, &other, Some(&changed), 3).await;
    drain(&f).await;
    assert_eq!(status(&f.pool, &other).await, "done");
    assert_eq!(f.stub.sizes(), vec![1, 1]);
}

#[tokio::test]
async fn a_renderer_that_cannot_start_gives_its_jobs_back_uncounted() {
    let Some(f) = fixture(Stub::held(), 8).await else {
        return;
    };
    *f.stub.fault.lock() = Some(Fault::NotStarted);
    let (a, b) = (entity("a"), entity("b"));
    deploy(&f.pool, &a, Some(&avatar()), 1).await;
    deploy(&f.pool, &b, Some(&avatar()), 2).await;

    let mut runs = JoinSet::new();
    f.worker.fill(&mut runs).await.unwrap();
    started(&f.stub, 1).await;
    assert_eq!(f.stub.sizes(), vec![2]);
    f.stub.release(1);
    assert_eq!(
        runs.join_next().await.unwrap().unwrap(),
        Some(Fault::NotStarted),
        "the run reports the fault"
    );

    // No avatar is to blame: nothing is counted and nothing is isolated.
    for e in [&a, &b] {
        let (state, attempts, alone, error) = job(&f.pool, e).await;
        assert_eq!((state.as_str(), attempts, alone), ("queued", 0, false));
        assert_eq!(error.as_deref(), Some("no graphics device"));
    }
    // Not due at once: the next claim finds nothing.
    f.worker.fill(&mut runs).await.unwrap();
    assert!(runs.is_empty());
}

#[tokio::test]
async fn a_run_that_ended_on_a_failed_download_counts_against_no_avatar() {
    let Some(f) = fixture(Stub::held(), 8).await else {
        return;
    };
    *f.stub.fault.lock() = Some(Fault::DownloadFailed);
    let (a, b) = (entity("a"), entity("b"));
    deploy(&f.pool, &a, Some(&avatar()), 1).await;
    deploy(&f.pool, &b, Some(&avatar()), 2).await;

    let mut runs = JoinSet::new();
    f.worker.fill(&mut runs).await.unwrap();
    started(&f.stub, 1).await;
    f.stub.release(1);
    assert_eq!(
        runs.join_next().await.unwrap().unwrap(),
        Some(Fault::DownloadFailed)
    );

    // Nothing is counted; each runs alone next, since the exit does not say whose file it was.
    for e in [&a, &b] {
        let (state, attempts, alone, _) = job(&f.pool, e).await;
        assert_eq!((state.as_str(), attempts, alone), ("queued", 0, true));
    }
    // Not due at once, and the renderer itself is fine: the worker stays ready.
    f.worker.fill(&mut runs).await.unwrap();
    assert!(runs.is_empty());
}

#[tokio::test]
async fn after_a_renderer_that_could_not_start_the_worker_claims_nothing_for_a_while() {
    let Some(f) = fixture(Stub::default(), 1).await else {
        return;
    };
    *f.stub.fault.lock() = Some(Fault::NotStarted);
    let (a, b) = (entity("a"), entity("b"));
    deploy(&f.pool, &a, Some(&avatar()), 1).await;
    deploy(&f.pool, &b, Some(&avatar()), 2).await;

    let cancel = CancellationToken::new();
    let running = tokio::spawn(f.worker.clone().run(cancel.clone()));
    started(&f.stub, 1).await;
    // The host mends; the other job is still due, but the worker waits out
    // its pause (0.8 s here) before it claims again.
    *f.stub.fault.lock() = None;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.stub.sizes(), vec![1], "nothing claimed during the pause");
    let (state, attempts, ..) = job(&f.pool, &a).await;
    assert_eq!(
        (state.as_str(), attempts),
        ("queued", 0),
        "the other job waits"
    );

    tokio::time::timeout(Duration::from_secs(10), async {
        while status(&f.pool, &a).await != "done" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("drawn once the pause is over");
    assert_eq!(f.stub.sizes(), vec![1, 1]);
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the worker stops")
        .unwrap();
}

#[tokio::test]
async fn the_loop_draws_what_was_queued_before_and_after_it_started() {
    let Some(f) = fixture(Stub::default(), 8).await else {
        return;
    };
    // As long ago as a worker may be away before deployments stop queuing.
    sqlx::query("UPDATE social.profile_image_worker SET seen_at = seen_at - interval '6 days'")
        .execute(&f.pool)
        .await
        .unwrap();
    let before = entity("b");
    deploy(&f.pool, &before, Some(&avatar()), 1).await;

    let cancel = CancellationToken::new();
    let running = tokio::spawn(f.worker.clone().run(cancel.clone()));
    let drawn = |e: String| {
        let pool = f.pool.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                while status(&pool, &e).await != "done" {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the worker drew it");
        }
    };
    drawn(before.clone()).await;

    // Nobody asks for this one: its deployment alone gets it drawn.
    let after = entity("a");
    deploy(&f.pool, &after, Some(&avatar()), 2).await;
    drawn(after.clone()).await;
    assert!(f.cache.holds(&after, ImageKind::Face).await);
    assert!(f.cache.holds(&after, ImageKind::Body).await);

    // The running worker says it serves this database.
    let fresh: bool = sqlx::query_scalar(
        "SELECT seen_at > timezone('UTC', now()) - interval '1 minute' FROM social.profile_image_worker",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(fresh);

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the worker stops")
        .unwrap();
}

#[tokio::test]
async fn a_worker_stopped_mid_run_gives_its_jobs_back_uncounted_and_the_next_draws_them_at_once() {
    let Some(f) = fixture(Stub::held(), 8).await else {
        return;
    };
    let (first, second, taken) = (entity("a"), entity("b"), entity("t"));
    for (at, e) in [&first, &second, &taken].into_iter().enumerate() {
        deploy(&f.pool, e, Some(&avatar()), at as i64).await;
    }

    // One run of the three, held by the renderer.
    let cancel = CancellationToken::new();
    let running = tokio::spawn(f.worker.clone().run(cancel.clone()));
    started(&f.stub, 1).await;
    for e in [&first, &second, &taken] {
        let (state, attempts, alone, _) = job(&f.pool, e).await;
        assert_eq!(
            (state.as_str(), attempts, alone),
            ("rendering", 1, false),
            "{e}"
        );
    }
    // Another worker took one of them since (its lease had run out).
    sqlx::query(
        "UPDATE social.profile_image_jobs SET claim = gen_random_uuid() WHERE entity_id = $1",
    )
    .bind(&taken)
    .execute(&f.pool)
    .await
    .unwrap();

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the worker stops after its grace")
        .unwrap();

    // What the stopped run held is queued as before its claim and due now.
    for e in [&first, &second] {
        assert_eq!(
            job(&f.pool, e).await,
            ("queued".to_string(), 0, false, Some(STOPPED.to_string())),
            "{e}"
        );
        let due: bool = sqlx::query_scalar(
            "SELECT next_attempt_at <= timezone('UTC', now()) FROM social.profile_image_jobs \
             WHERE entity_id = $1",
        )
        .bind(e)
        .fetch_one(&f.pool)
        .await
        .unwrap();
        assert!(due, "{e} waits for no lease");
    }
    let (state, attempts, ..) = job(&f.pool, &taken).await;
    assert_eq!(
        (state.as_str(), attempts),
        ("rendering", 1),
        "the other worker's job is untouched"
    );

    // The next worker draws them at once, each on its first counted claim.
    f.stub.release(8);
    let cancel = CancellationToken::new();
    let running = tokio::spawn(f.worker.clone().run(cancel.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        for e in [&first, &second] {
            while status(&f.pool, e).await != "done" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    })
    .await
    .expect("the restarted worker drew them without waiting for a lease");
    for e in [&first, &second] {
        assert_eq!(job(&f.pool, e).await.1, 1, "{e}");
    }
    assert_eq!(status(&f.pool, &taken).await, "rendering");
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the worker stops")
        .unwrap();
}

#[tokio::test]
async fn a_run_that_panics_keeps_its_claim_counted_and_is_not_given_back_at_a_stop() {
    let Some(f) = fixture(Stub::default(), 8).await else {
        return;
    };
    let e = entity("p");
    deploy(&f.pool, &e, Some(&avatar()), 1).await;
    f.stub.panicking.lock().insert(e.clone());

    let mut runs = JoinSet::new();
    f.worker.fill(&mut runs).await.unwrap();
    assert!(runs.join_next().await.unwrap().is_err(), "the run panicked");

    // Nothing is left for a stopping worker to give back uncounted: the job
    // waits for its lease with the claim counted.
    assert!(f.worker.holding.lock().is_none());
    assert_eq!(f.worker.give_back_held().await, 0);
    let (state, attempts, ..) = job(&f.pool, &e).await;
    assert_eq!((state.as_str(), attempts), ("rendering", 1));
}

/// Waits until the worker reports `wanted`.
async fn reports(health: &Health, wanted: Readiness) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while health.readiness() != wanted {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the worker reports {wanted:?}, not {:?}",
            health.readiness()
        )
    });
}

#[tokio::test]
async fn readiness_follows_the_database_and_the_renderer() {
    let Some(f) = fixture(Stub::default(), 1).await else {
        return;
    };
    let health = f.worker.health();
    assert_eq!(health.readiness(), Readiness::Starting);
    assert!(!health.readiness().is_ready());

    // The loop reaches the database with nothing to draw: ready.
    let cancel = CancellationToken::new();
    let running = tokio::spawn(f.worker.clone().run(cancel.clone()));
    reports(&health, Readiness::Ready).await;

    // A renderer that cannot start: not ready, for as long as none starts.
    *f.stub.fault.lock() = Some(Fault::NotStarted);
    let broken = entity("a");
    deploy(&f.pool, &broken, Some(&avatar()), 1).await;
    reports(&health, Readiness::RendererCannotStart).await;
    assert_eq!(
        health.readiness().label(),
        "the avatar renderer cannot start"
    );

    // A job closed without a draw (a profile with no avatar) says nothing
    // about the renderer: still not ready.
    let bare = entity("n");
    deploy(&f.pool, &bare, None, 3).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while status(&f.pool, &bare).await != "skipped" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("closed after the pause");
    assert_eq!(health.readiness(), Readiness::RendererCannotStart);

    // The host mends. After its pause the worker draws the next job, and a
    // renderer that started makes it ready again.
    *f.stub.fault.lock() = None;
    let next = entity("b");
    deploy(&f.pool, &next, Some(&avatar()), 2).await;
    reports(&health, Readiness::Ready).await;
    // Ready as soon as the renderer has started; the pictures follow.
    tokio::time::timeout(Duration::from_secs(10), async {
        while status(&f.pool, &next).await != "done" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the next job is drawn");

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the worker stops")
        .unwrap();

    // A claim that cannot reach the database.
    f.pool.close().await;
    let mut runs = JoinSet::new();
    assert!(f.worker.fill(&mut runs).await.is_err());
    assert_eq!(health.readiness(), Readiness::DatabaseUnreachable);
}

#[test]
fn the_avatar_hash_covers_what_a_picture_shows() {
    let base = json!({
        "bodyShape": "urn:x:BaseMale",
        "wearables": ["urn:b", "urn:a"],
        "forceRender": ["hat"],
        "eyes": { "color": { "r": 0.1, "g": 0.2, "b": 0.3, "a": 1 } },
    });
    let same = json!({
        "bodyShape": "URN:X:BASEMALE",
        "wearables": ["urn:a", "urn:B"],
        "forceRender": ["HAT"],
        "eyes": { "color": { "r": 0.100_04, "g": 0.2, "b": 0.3 } },
        "emotes": [],
        "snapshots": { "face256": "x" },
    });
    assert_eq!(avatar_hash(&base), avatar_hash(&same));
    for (field, value) in [
        ("bodyShape", json!("urn:x:BaseFemale")),
        ("wearables", json!(["urn:a"])),
        ("forceRender", json!([])),
        ("eyes", json!({ "color": { "r": 0.9, "g": 0.2, "b": 0.3 } })),
        ("hair", json!({ "color": { "r": 1, "g": 1, "b": 1 } })),
        ("skin", json!({ "color": { "r": 1, "g": 1, "b": 1 } })),
    ] {
        let mut changed = base.clone();
        changed[field] = value;
        assert_ne!(avatar_hash(&base), avatar_hash(&changed), "{field}");
    }
    assert_eq!(
        avatar_hash(&json!({})),
        avatar_hash(&json!({ "name": "x" }))
    );
    // No hair colour is the renderer's default hair, not black hair.
    let mut black = base.clone();
    black["hair"] = json!({ "color": { "r": 0, "g": 0, "b": 0 } });
    assert_ne!(avatar_hash(&base), avatar_hash(&black));
}
