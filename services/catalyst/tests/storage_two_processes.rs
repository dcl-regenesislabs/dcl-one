//! Two `catalyst serve` processes over one database and one content directory: the blob
//! collector on one process against writers, staging files, handoff pins and downloads of the
//! other.
//!
//! The writer is the camera-reel upload. The collector's age floor is at least an hour, so a
//! freshly written blob never is a candidate; each race reuses blobs that are already aged and
//! unreferenced, so the upload and the collector meet on the same keys under the store lock.
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};

use alloy::signers::local::PrivateKeySigner;
use bytes::Bytes;
use catalyst::{
    db::scratch::{OwnedDatabase, Schema},
    shared::signed_fetch::test_support::signed_headers_by,
};
use catalyst_storage::Storage;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::process::{Child, Command};

const ADMIN_TOKEN: &str = "storage-two-processes-admin-token";
const UPLOAD_PATH: &str = "/camera-reel-service/api/images";
const HOLDER_ROOT: &str = "STORAGE_TWO_PROCESSES_HOLDER_ROOT";
const HOLDER_HASH: &str = "STORAGE_TWO_PROCESSES_HOLDER_HASH";
const HOLDER_OUT: &str = "STORAGE_TWO_PROCESSES_HOLDER_OUT";

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Node {
    /// Killed on drop.
    child: Child,
    url: String,
}

/// A serve process whose content directory is `content`, shared with the other process.
async fn start(
    db: &OwnedDatabase,
    root: &Path,
    name: &str,
    content: &Path,
    extra: &[(&str, &str)],
) -> Node {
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
        .env("AB_CDN_CACHE_DIR", home.join("cdn"))
        .env("STORAGE_ROOT_FOLDER", content)
        .env("BVIMPOSTERS_STORE_ROOT", home.join("imposters"))
        .env("PROFILE_IMAGES_CACHE_DIR", home.join("profiles"))
        .env("CATALYRST_WORLDS_ADMIN_TOKEN", ADMIN_TOKEN)
        .env("IGNORE_BLOCKCHAIN_ACCESS_CHECKS", "true")
        .env("TEMP", &home)
        .env("TMP", &home)
        .env("TMPDIR", &home)
        .kill_on_drop(true);
    // One file for both streams: the log goes to stdout, a panic to stderr.
    let log = std::fs::File::create(home.join("serve.log")).unwrap();
    cmd.stdout(log.try_clone().unwrap()).stderr(log);
    for plane in ["CONTENT", "CREATE", "DATA", "SOCIAL", "WORLDS", "OPS"] {
        cmd.env(format!("{plane}_WRITES_ENABLED"), "true");
    }
    for (key, value) in extra {
        cmd.env(key, value);
    }
    let mut child = cmd.spawn().unwrap();
    let url = format!("http://127.0.0.1:{port}");
    let client = client();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "serve {name} exited during startup: {}",
                tail(&home.join("serve.log"))
            );
            if let Ok(resp) = client.get(format!("{url}/health")).send().await
                && resp.status() == StatusCode::OK
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("serve did not become healthy");
    Node { child, url }
}

fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(15)..].join("\n")
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap()
}

/// A scratch database and a shared content directory, or `None` without a database.
async fn fixture(tag: &str) -> Option<(OwnedDatabase, PathBuf, PathBuf, Storage)> {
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
    let content = root.join("shared");
    std::fs::create_dir_all(&content).unwrap();
    let storage = Storage::from_config(&content).await.unwrap();
    Some((db, root, content, storage))
}

fn png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([
            u8::try_from(x % 256).unwrap().wrapping_mul(seed),
            u8::try_from(y % 256).unwrap(),
            seed,
            255,
        ])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn multipart(image: &[u8], owner: &str) -> (Vec<u8>, String) {
    let boundary = format!("----two-processes-{}", uuid::Uuid::new_v4().simple());
    let metadata = json!({
        "userName": "tester",
        "userAddress": owner,
        "dateTime": "1700000000",
        "realm": "main",
        "scene": { "name": "Genesis Plaza", "location": { "x": "0", "y": "0" } },
        "visiblePeople": [],
        "placeId": ""
    })
    .to_string();
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(image);
    body.extend_from_slice(
        format!(
            "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json\r\n\r\n{metadata}\r\n--{boundary}--\r\n"
        )
        .as_bytes(),
    );
    (body, format!("multipart/form-data; boundary={boundary}"))
}

/// One camera-reel upload, retried while it answers 503 (the store lock busy past its wait).
async fn upload(base: &str, wallet: &PrivateKeySigner, image: &[u8]) -> Value {
    let owner = format!("{:#x}", wallet.address());
    for _ in 0..10 {
        let timestamp = chrono::Utc::now().timestamp_millis().to_string();
        let headers = signed_headers_by(wallet, "post", UPLOAD_PATH, "{}", true, &timestamp).await;
        let (body, content_type) = multipart(image, &owner);
        let resp = client()
            .post(format!("{base}{UPLOAD_PATH}"))
            .headers(headers)
            .header("content-type", content_type)
            .body(body)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        if status == StatusCode::SERVICE_UNAVAILABLE {
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{text}");
        return serde_json::from_str(&text).unwrap();
    }
    panic!("the upload kept answering 503");
}

/// `POST /worlds-content-server/gc` with `query`, retried while another run holds the run lock.
async fn gc(base: &str, query: &str) -> Value {
    for _ in 0..60 {
        let resp = client()
            .post(format!("{base}/worlds-content-server/gc{query}"))
            .bearer_auth(ADMIN_TOKEN)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        if status == StatusCode::SERVICE_UNAVAILABLE {
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{text}");
        return serde_json::from_str(&text).unwrap();
    }
    panic!("/gc kept answering 503");
}

/// `catalyst storage gc` over the shared directory; its report is the last JSON line.
async fn gc_cli(db: &OwnedDatabase, content: &Path, delete: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_catalyst"));
    cmd.args(["storage", "gc"])
        .env_clear()
        .env("DATABASE_URL", &db.url)
        .env("STORAGE_ROOT_FOLDER", content)
        .env("TMPDIR", content.parent().unwrap());
    if delete {
        cmd.arg("--delete");
    }
    let out = cmd.output().await.unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("no report in {stdout}"));
    serde_json::from_str(line).unwrap()
}

/// Moves `path`'s modification time three days back, past any age floor.
fn age(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400))
        .unwrap();
}

async fn aged_orphan(storage: &Storage, bytes: &[u8]) -> String {
    let hash = catalyst::auth::hash_bytes_v1(bytes);
    storage
        .store(&hash, Bytes::from(bytes.to_vec()))
        .await
        .unwrap();
    age(&storage.file_path(&hash).await.unwrap().unwrap());
    hash
}

async fn row_hashes(db: &OwnedDatabase, id: &str) -> (String, String) {
    sqlx::query_as("SELECT image_hash, thumbnail_hash FROM camera_reel.images WHERE id = $1::uuid")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

/// Every key a committed camera-reel row names is stored.
async fn every_row_is_stored(db: &OwnedDatabase, storage: &Storage) {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT image_hash, thumbnail_hash FROM camera_reel.images")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    for (image, thumbnail) in rows {
        for hash in [image, thumbnail] {
            assert!(storage.exist(&hash).await.unwrap(), "{hash} is missing");
        }
    }
}

/// Uploads on A race destructive collections on B over keys that are aged and unreferenced
/// when each round starts: every committed row keeps its blobs, an aged referenced blob stays
/// and an aged orphan goes.
#[tokio::test]
async fn gc_on_one_process_keeps_what_the_other_uploads() {
    let Some((db, root, content, storage)) = fixture("storage-two-gc-race").await else {
        return;
    };
    let a = start(&db, &root, "a", &content, &[]).await;
    let b = start(&db, &root, "b", &content, &[]).await;
    let wallet = PrivateKeySigner::random();

    let kept = upload(&a.url, &wallet, &png(21, 11, 3)).await;
    let (kept_image, kept_thumbnail) = row_hashes(&db, kept["image"]["id"].as_str().unwrap()).await;
    for hash in [&kept_image, &kept_thumbnail] {
        age(&storage.file_path(hash).await.unwrap().unwrap());
    }

    for round in 0..6u8 {
        let bytes = png(22 + u32::from(round), 11, 40 + round);
        let first = upload(&a.url, &wallet, &bytes).await;
        let id = first["image"]["id"].as_str().unwrap().to_owned();
        let (image, thumbnail) = row_hashes(&db, &id).await;
        // By SQL: the API's delete would withhold the bytes.
        sqlx::query("DELETE FROM camera_reel.images WHERE id = $1::uuid")
            .bind(&id)
            .execute(&db.pool)
            .await
            .unwrap();
        for hash in [&image, &thumbnail] {
            age(&storage.file_path(hash).await.unwrap().unwrap());
        }
        let orphan = aged_orphan(&storage, format!("orphan of round {round}").as_bytes()).await;

        let (again, report) = tokio::join!(upload(&a.url, &wallet, &bytes), gc(&b.url, ""));
        assert_eq!(report["dryRun"], false);
        assert_eq!(report["failed"], 0, "{report}");
        let (image_again, thumbnail_again) =
            row_hashes(&db, again["image"]["id"].as_str().unwrap()).await;
        assert_eq!((&image_again, &thumbnail_again), (&image, &thumbnail));
        for hash in [&image, &thumbnail] {
            assert!(
                storage.exist(hash).await.unwrap(),
                "round {round}: the re-uploaded {hash} survives ({report})"
            );
        }
        assert!(
            !storage.exist(&orphan).await.unwrap(),
            "round {round}: the orphan goes"
        );
        for hash in [&kept_image, &kept_thumbnail] {
            assert!(
                storage.exist(hash).await.unwrap(),
                "the referenced blob stays"
            );
        }
        every_row_is_stored(&db, &storage).await;
    }
    drop((a, b));
    let _ = std::fs::remove_dir_all(&root);
}

/// Camera-reel uploads on both processes while each runs destructive collections: every row
/// that commits names stored blobs.
#[tokio::test]
async fn uploads_on_both_processes_survive_collections_on_both() {
    let Some((db, root, content, storage)) = fixture("storage-two-gc-burst").await else {
        return;
    };
    let a = start(&db, &root, "a", &content, &[]).await;
    let b = start(&db, &root, "b", &content, &[]).await;
    let wallets = [PrivateKeySigner::random(), PrivateKeySigner::random()];
    upload(&a.url, &wallets[0], &png(30, 12, 9)).await;

    let images: Vec<Vec<u8>> = (0..8u8)
        .map(|i| png(31 + u32::from(i), 12, 90 + i))
        .collect();
    // Aged and unreferenced before the burst, so the collections see them as candidates.
    for bytes in &images {
        let first = upload(&a.url, &wallets[1], bytes).await;
        sqlx::query("DELETE FROM camera_reel.images WHERE id = $1::uuid")
            .bind(first["image"]["id"].as_str().unwrap())
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let mut ids = storage.all_file_ids(None);
    while let Some(id) = ids.next().await.unwrap() {
        age(&storage.file_path(&id).await.unwrap().unwrap());
    }

    let nodes = [a.url.as_str(), b.url.as_str()];
    let uploads = futures::future::join_all(
        images
            .iter()
            .enumerate()
            .map(|(i, bytes)| upload(nodes[i % 2], &wallets[i % 2], bytes)),
    );
    let collections = futures::future::join_all((0..4).map(|i| gc(nodes[(i + 1) % 2], "")));
    let (uploaded, reports) = tokio::join!(uploads, collections);
    assert_eq!(uploaded.len(), images.len());
    for report in &reports {
        assert_eq!(report["failed"], 0, "{report}");
    }
    every_row_is_stored(&db, &storage).await;
    drop((a, b));
    let _ = std::fs::remove_dir_all(&root);
}

/// `catalyst storage gc` is a dry run unless `--delete`; `POST /gc` deletes unless
/// `dry_run=true`.
#[tokio::test]
async fn gc_dry_run_defaults_of_the_cli_and_the_endpoint() {
    let Some((db, root, content, storage)) = fixture("storage-two-gc-dry").await else {
        return;
    };
    let a = start(&db, &root, "a", &content, &[]).await;
    // A reference, so the collector does not refuse an empty reference set.
    upload(&a.url, &PrivateKeySigner::random(), &png(40, 13, 7)).await;
    let orphan = aged_orphan(&storage, b"the dry-run orphan").await;

    let cli = gc_cli(&db, &content, false).await;
    assert_eq!(cli["dryRun"], true, "{cli}");
    assert_eq!(
        (cli["candidates"].as_u64(), cli["removed"].as_u64()),
        (Some(1), Some(0))
    );
    assert!(storage.exist(&orphan).await.unwrap());

    let dry = gc(&a.url, "?dry_run=true").await;
    assert_eq!(dry["dryRun"], true, "{dry}");
    assert_eq!(
        (dry["candidates"].as_u64(), dry["removed"].as_u64()),
        (Some(1), Some(0))
    );
    assert!(storage.exist(&orphan).await.unwrap());

    let default = gc(&a.url, "").await;
    assert_eq!(
        default["dryRun"], false,
        "destructive by default: {default}"
    );
    assert_eq!(default["removed"].as_u64(), Some(1));
    assert!(!storage.exist(&orphan).await.unwrap());

    let second = aged_orphan(&storage, b"the second orphan").await;
    let deleting = gc_cli(&db, &content, true).await;
    assert_eq!(deleting["dryRun"], false, "{deleting}");
    assert_eq!(deleting["removed"].as_u64(), Some(1));
    assert!(!storage.exist(&second).await.unwrap());
    drop(a);
    let _ = std::fs::remove_dir_all(&root);
}

/// Spawns this test binary as a process that claims a staging name for `hash` and holds it
/// until killed. Answers the process and its staging and owner paths.
async fn hold_staging(content: &Path, hash: &str, scratch: &Path) -> (Child, PathBuf, PathBuf) {
    let out = scratch.join(format!("holder-{}", uuid::Uuid::new_v4().simple()));
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "storage_two_processes::staging_claim_holder",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HOLDER_ROOT, content)
        .env(HOLDER_HASH, hash)
        .env(HOLDER_OUT, &out)
        .kill_on_drop(true)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let staging = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(path) = std::fs::read_to_string(&out)
                && !path.is_empty()
            {
                return PathBuf::from(path);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the holder never claimed its staging name");
    let owner = staging.with_extension("own");
    assert!(staging.exists() && owner.exists());
    age(&staging);
    age(&owner);
    (child, staging, owner)
}

/// Run by [`hold_staging`] in its own process, never directly.
#[tokio::test]
#[ignore = "a helper process of the staging sweep test"]
async fn staging_claim_holder() {
    let (Ok(root), Ok(hash), Ok(out)) = (
        std::env::var(HOLDER_ROOT),
        std::env::var(HOLDER_HASH),
        std::env::var(HOLDER_OUT),
    ) else {
        return;
    };
    let storage = Storage::from_config(Path::new(&root)).await.unwrap();
    let target = catalyst_storage::resolve_file_path(storage.root(), &hash).unwrap();
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let staging = storage.staging_path(&target, "content");
    let (mut file, guard) = catalyst_storage::create_staging_file(staging)
        .await
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut file, b"half written")
        .await
        .unwrap();
    std::fs::write(&out, guard.path().to_string_lossy().as_bytes()).unwrap();
    loop {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

/// The leased staging sweep of a serve process removes a staging file whose writer died, and
/// keeps one another live process holds, however old. Once that writer dies too, a sweep from
/// a third process takes it.
#[tokio::test]
async fn the_staging_sweep_of_one_process_keeps_the_live_staging_of_another() {
    let Some((db, root, content, storage)) = fixture("storage-two-staging").await else {
        return;
    };
    let live_hash = catalyst::auth::hash_bytes_v1(b"live staging");
    let dead_hash = catalyst::auth::hash_bytes_v1(b"dead staging");
    let (mut live, live_staging, live_owner) = hold_staging(&content, &live_hash, &root).await;
    let (mut dead, dead_staging, dead_owner) = hold_staging(&content, &dead_hash, &root).await;
    dead.kill().await.unwrap();
    dead.wait().await.unwrap();

    // The sweep job is leased; a process that runs fleet jobs takes its first pass at startup.
    let mut b = start(&db, &root, "b", &content, &[("FLEET_JOBS_ENABLED", "true")]).await;
    // The whole pass, not only the dead writer's shard: the job logs its first pass.
    let log = root.join("b/serve.log");
    let passed = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if text.lines().any(|line| {
                line.contains("first pass done")
                    && line.contains(catalyst_storage::STAGING_SWEEP_JOB)
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        passed.is_ok(),
        "the serve sweep never finished a pass: {}",
        tail(&log)
    );
    assert!(
        !dead_owner.exists() && !dead_staging.exists(),
        "the serve sweep left the dead writer's staging"
    );
    assert!(live_staging.exists(), "the live writer's staging stays");
    assert!(live_owner.exists());
    // Gone before the live writer dies, so only the sweep below can take its staging.
    b.child.kill().await.unwrap();
    b.child.wait().await.unwrap();

    live.kill().await.unwrap();
    live.wait().await.unwrap();
    assert_eq!(storage.sweep_stale_staging().await, 1);
    assert!(!live_staging.exists() && !live_owner.exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// A handoff pin taken by A for an `X-Accel-Redirect` answer keeps an aged orphan from B's
/// collection until the pin expires.
#[tokio::test]
async fn a_handoff_pin_on_one_process_holds_off_collection_on_the_other() {
    let Some((db, root, content, storage)) = fixture("storage-two-pins").await else {
        return;
    };
    let a = start(
        &db,
        &root,
        "a",
        &content,
        &[("STORAGE_X_ACCEL_BASE", "/x-accel/")],
    )
    .await;
    let b = start(&db, &root, "b", &content, &[]).await;
    upload(&a.url, &PrivateKeySigner::random(), &png(50, 14, 5)).await;
    let pinned = aged_orphan(&storage, b"a pinned orphan").await;

    let resp = client()
        .get(format!("{}/content/contents/{pinned}", a.url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers().get("x-accel-redirect").is_some(),
        "{:?}",
        resp.headers()
    );
    let pins: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ops.blob_handoff_pins WHERE cid = $1 AND expires_at > timezone('UTC', now())",
    )
    .bind(&pinned)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(pins, 1);

    let held = gc(&b.url, "").await;
    assert_eq!(held["removed"].as_u64(), Some(0), "{held}");
    assert!(storage.exist(&pinned).await.unwrap(), "the pin keeps it");

    sqlx::query(
        "UPDATE ops.blob_handoff_pins SET expires_at = timezone('UTC', now()) - interval '1 hour'
         WHERE cid = $1",
    )
    .bind(&pinned)
    .execute(&db.pool)
    .await
    .unwrap();
    let taken = gc(&b.url, "").await;
    assert_eq!(taken["removed"].as_u64(), Some(1), "{taken}");
    assert!(!storage.exist(&pinned).await.unwrap());
    drop((a, b));
    let _ = std::fs::remove_dir_all(&root);
}

/// A slow download from A, which streams the file itself, while B collects: the stream pin A
/// holds for the body keeps an aged orphan through B's collection, the client reads every
/// byte, and once the body has ended and its row expired B takes the file.
#[tokio::test]
async fn a_download_on_one_process_outlives_a_collection_on_the_other() {
    let Some((db, root, content, storage)) = fixture("storage-two-stream").await else {
        return;
    };
    let a = start(&db, &root, "a", &content, &[]).await;
    let b = start(&db, &root, "b", &content, &[]).await;
    upload(&a.url, &PrivateKeySigner::random(), &png(51, 14, 6)).await;
    // Far past what the sockets between A and the client buffer, so A still holds the body.
    let mut blob = format!("a streamed orphan {}", uuid::Uuid::new_v4()).into_bytes();
    blob.resize(48 * 1024 * 1024, 11);
    let streamed = aged_orphan(&storage, &blob).await;
    let live_pins = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM ops.blob_handoff_pins \
             WHERE namespace = 'content' AND cid = $1 AND expires_at > timezone('UTC', now())",
        )
        .bind(&streamed)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };

    let mut resp = client()
        .get(format!("{}/content/contents/{streamed}", a.url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get("x-accel-redirect").is_none());
    let mut read = resp.chunk().await.unwrap().unwrap().to_vec();
    assert_eq!(live_pins().await, 1, "the body is streamed under a pin");

    let held = gc(&b.url, "").await;
    assert_eq!(
        (held["candidates"].as_u64(), held["removed"].as_u64()),
        (Some(1), Some(0)),
        "{held}"
    );
    assert!(storage.exist(&streamed).await.unwrap(), "the pin keeps it");

    while let Some(chunk) = resp.chunk().await.unwrap() {
        read.extend_from_slice(&chunk);
    }
    assert!(read == blob, "the whole body, {} bytes", read.len());

    sqlx::query(
        "UPDATE ops.blob_handoff_pins SET expires_at = timezone('UTC', now()) - interval '1 hour'
         WHERE cid = $1",
    )
    .bind(&streamed)
    .execute(&db.pool)
    .await
    .unwrap();
    let taken = gc(&b.url, "").await;
    assert_eq!(taken["removed"].as_u64(), Some(1), "{taken}");
    assert!(!storage.exist(&streamed).await.unwrap());
    drop((a, b));
    let _ = std::fs::remove_dir_all(&root);
}
