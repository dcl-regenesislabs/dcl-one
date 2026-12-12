//! Imposter publications on real `catalyst serve` processes sharing one
//! `IMPOSTERS_DIR`, one database and one realm table, with no upstream: tiles
//! imported with `catalyst bvimposters seed`, then tiles one process bakes (a
//! fake renderer) and another serves.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use catalyst::db::scratch::{OwnedDatabase, Schema};
use catalyst::explore::imposters::zips;
use reqwest::StatusCode;
use tokio::process::{Child, Command};

/// The realm as the seed command's help spells it, and its entry in the
/// realm table.
const SEED_REALM: &str = "https://realm-provider.decentraland.org/main";
const SEED_TABLE: &str = "main=https://realm-provider.decentraland.org/main";

/// Every file under the publications' `realms/`, relative to it.
fn published_files(shared: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                walk(root, &entry.path(), out);
            } else {
                let rel = entry.path().strip_prefix(root).unwrap().to_path_buf();
                out.push(rel.to_string_lossy().into_owned());
            }
        }
    }
    let root = shared.join("realms");
    let mut out = Vec::new();
    walk(&root, &root, &mut out);
    out.sort();
    out
}

struct Node {
    child: Child,
    url: String,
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
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

/// A serve process over `shared`, its own state under `root/name`.
async fn start(
    db: &OwnedDatabase,
    root: &Path,
    name: &str,
    shared: &Path,
    extra: &[(&str, String)],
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
        .env("STORAGE_ROOT_FOLDER", home.join("content"))
        .env("BVIMPOSTERS_STORE_ROOT", home.join("imposters"))
        .env("PROFILE_IMAGES_CACHE_DIR", home.join("profiles"))
        .env("IMPOSTERS_DIR", shared)
        .env("TEMP", &home)
        .env("TMP", &home)
        .env("TMPDIR", &home)
        .kill_on_drop(true)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(home.join("serve.log")).unwrap());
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

/// A tile as the Explorer asks for it: the realm escaped twice.
async fn get(node: &Node, realm: &str, file: &str) -> (StatusCode, Option<String>, Vec<u8>) {
    let realm = urlencoding::encode(realm).replace('%', "%25");
    let resp = client()
        .get(format!(
            "{}/bvimposters/imposters/realms/{realm}/0/{file}",
            node.url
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

/// A renderer cache of one level-0 tile (`{x},{y}-spec.json` with its two
/// `.boimp` members).
fn renderer_cache(dir: &Path, x: i32, y: i32, crc: u32) {
    let level = dir.join("0");
    std::fs::create_dir_all(&level).unwrap();
    std::fs::write(
        level.join(format!("{x},{y}-spec.json")),
        serde_json::to_vec(&serde_json::json!({"imposters": {}, "crc": crc})).unwrap(),
    )
    .unwrap();
    std::fs::write(level.join(format!("{x},{y}.boimp")), vec![7u8; 96]).unwrap();
    std::fs::write(level.join(format!("{x},{y}-floor.boimp")), vec![8u8; 48]).unwrap();
}

fn fixture(name: &str) -> Option<PathBuf> {
    std::env::var("CATALYST_TEST_DATABASE_URL").ok()?;
    let root = std::env::temp_dir().join(format!("catalyst-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("shared")).unwrap();
    Some(root)
}

/// Tiles imported with the seed command, one by the realm's name and one
/// by a spelling of it, land in the realm's one directory and are served by
/// two processes in every spelling of that realm and by its name, and by a
/// process that replaces one of them; a realm the table lacks is refused by
/// the seed and gets 404.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seeded_tiles_are_served_by_every_process_in_every_spelling() {
    let Some(root) = fixture("imposters-serve-seed") else {
        return;
    };
    let Some(db) = OwnedDatabase::new("imposters_serve_seed", Schema::Full, 2).await else {
        return;
    };
    let shared = root.join("shared");
    let seed = async |cache: &Path, realm: &str| {
        Command::new(env!("CARGO_BIN_EXE_catalyst"))
            .args(["bvimposters", "seed"])
            .arg(cache)
            .arg("--imposters-dir")
            .arg(&shared)
            .args(["--realm", realm, "--database-url", &db.url])
            .env_clear()
            .env("BVIMPOSTERS_REALMS", SEED_TABLE)
            .current_dir(&root)
            .output()
            .await
            .unwrap()
    };
    let by_name = root.join("cache-by-name");
    renderer_cache(&by_name, 2, 4, 777);
    let by_spelling = root.join("cache-by-spelling");
    renderer_cache(&by_spelling, 6, 8, 555);

    let refused = seed(&by_name, "https://unknown.example.test/main").await;
    assert!(!refused.status.success(), "a realm the table lacks");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("BVIMPOSTERS_REALMS"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(published_files(&shared).is_empty());
    for (cache, realm) in [
        (&by_name, "main".to_string()),
        (&by_spelling, format!("{SEED_REALM}/about")),
    ] {
        let seeded = seed(cache, &realm).await;
        assert!(
            seeded.status.success(),
            "seed failed: {}",
            String::from_utf8_lossy(&seeded.stderr)
        );
        assert!(
            String::from_utf8_lossy(&seeded.stdout).contains("imported 1 skipped 0"),
            "{}",
            String::from_utf8_lossy(&seeded.stdout)
        );
    }
    assert_eq!(
        published_files(&shared),
        ["main/0/2,4.777.zip", "main/0/6,8.555.zip"]
    );
    // The quarantine command works on the local store a publishing node lacks.
    let quarantine = Command::new(env!("CARGO_BIN_EXE_catalyst"))
        .args(["bvimposters", "quarantine", "--store-root"])
        .arg(root.join("no-store"))
        .env_clear()
        .env("IMPOSTERS_DIR", &shared)
        .current_dir(&root)
        .output()
        .await
        .unwrap();
    assert!(!quarantine.status.success());
    assert!(
        String::from_utf8_lossy(&quarantine.stderr).contains("IMPOSTERS_DIR"),
        "{}",
        String::from_utf8_lossy(&quarantine.stderr)
    );
    assert!(
        !root.join("no-store").exists(),
        "refused before the store opens"
    );

    let table = [("BVIMPOSTERS_REALMS", SEED_TABLE.to_string())];
    let a = start(&db, &root, "a", &shared, &table).await;
    let mut b = start(&db, &root, "b", &shared, &table).await;
    let spellings = [
        format!("{SEED_REALM}/about"),
        SEED_REALM.to_string(),
        format!("{SEED_REALM}/"),
        "HTTPS://Realm-Provider.Decentraland.ORG/main/about".to_string(),
        "https://realm-provider.decentraland.org:443/main/about".to_string(),
        "main".to_string(),
    ];
    let tiles = [(2, 4, 777u32), (6, 8, 555)];
    let mut served = std::collections::HashMap::new();
    for spelling in &spellings {
        for node in [&a, &b] {
            for (x, y, crc) in tiles {
                let (status, source, body) =
                    get(node, spelling, &format!("{x},{y}.{crc}.zip")).await;
                assert_eq!(
                    (status, source.as_deref()),
                    (StatusCode::OK, Some("published")),
                    "{spelling}"
                );
                let key =
                    catalyst::explore::imposters::key::ImposterKey::new(0, x, y, crc).unwrap();
                zips::verify_zip(&body, &key).unwrap();
                assert_eq!(served.entry(crc).or_insert_with(|| body.clone()), &body);
                let (status, _, spec) =
                    get(node, spelling, &format!("{x},{y}.{crc}-spec.json")).await;
                assert_eq!(status, StatusCode::OK, "{spelling}");
                let spec: serde_json::Value = serde_json::from_slice(&spec).unwrap();
                assert_eq!(spec["crc"], crc);
            }
        }
    }

    b.child.kill().await.unwrap();
    let c = start(&db, &root, "c", &shared, &table).await;
    for spelling in &spellings {
        let (status, _, body) = get(&c, spelling, "2,4.777.zip").await;
        assert_eq!(status, StatusCode::OK, "{spelling}");
        assert_eq!(Some(&body), served.get(&777));
    }
    for node in [&a, &c] {
        let (status, _, _) = get(node, "https://unknown.example.test/about", "2,4.777.zip").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = get(node, SEED_REALM, "2,4.778.zip").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "another crc of the tile");
    }
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ops.file_publications WHERE namespace = 'imposters'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(rows, 2);
    drop((a, c));
    db.drop().await;
    let _ = std::fs::remove_dir_all(&root);
}

/// The node's public URL and the renderer's address share `realms/main`: the
/// process that holds the bake lease bakes a tile missed under the public
/// URL on the process with no baker, with the renderer (a fake one writing a fixed zip under the address it
/// loads) and publishes it under the bake realm's name; a process with no
/// baker, which knows the realm only from its table, serves it in every
/// spelling. The renderer's address is no name a request may use.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tile_one_process_bakes_another_serves() {
    use std::os::unix::fs::PermissionsExt;
    let Some(root) = fixture("imposters-serve-bake") else {
        return;
    };
    let Some(db) = OwnedDatabase::new("imposters_serve_bake", Schema::Full, 2).await else {
        return;
    };
    let shared = root.join("shared");
    let bakes = root.join("bakes");
    std::fs::create_dir_all(&bakes).unwrap();

    // The realm the renderer loads: only its `/about` is asked, for readiness.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let realm = axum::Router::new().route("/about", axum::routing::get(|| async { "{}" }));
    tokio::spawn(async move { axum::serve(listener, realm).await });

    // What requests name the node by; never dialed.
    let public = "https://play.example.test";
    let (x, y, crc) = (10, 20, 4242);
    let fixture = root.join(format!("{x},{y}.{crc}.zip"));
    let zip = zips::stored_zip_bytes(&[
        (
            format!("{x},{y}-spec.json"),
            serde_json::to_vec(&serde_json::json!({"imposters": {}, "crc": crc})).unwrap(),
        ),
        (format!("{x},{y}.boimp"), vec![1u8; 64]),
        (format!("{x},{y}-floor.boimp"), vec![2u8; 32]),
    ])
    .unwrap();
    std::fs::write(&fixture, &zip).unwrap();
    let renderer_dir = urlencoding::encode(&format!("{server}/about")).into_owned();
    let ran = root.join("ran");
    let bin = root.join("impost.sh");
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

    let baker = start(
        &db,
        &root,
        "baker",
        &shared,
        &[
            ("FLEET_JOBS_ENABLED", "true".into()),
            ("BVIMPOSTERS_BAKE_ENABLED", "true".into()),
            ("IMPOSTER_BAKES_DIR", bakes.display().to_string()),
            ("BVIMPOSTERS_BAKE_WRAPPER", "/bin/sh".into()),
            ("BVIMPOSTERS_IMPOST_BIN", bin.display().to_string()),
            ("BVIMPOSTERS_IMPOST_SERVER", server.clone()),
            ("BVIMPOSTERS_BAKE_REALM", "main".into()),
            ("PUBLIC_URL", public.into()),
        ],
    )
    .await;
    let reader = start(
        &db,
        &root,
        "reader",
        &shared,
        &[
            ("BVIMPOSTERS_REALMS", format!("main={public}")),
            ("BVIMPOSTERS_BAKE_REALM", "main".into()),
        ],
    )
    .await;
    let file = format!("{x},{y}.{crc}.zip");
    for node in [&baker, &reader] {
        let (status, _, _) = get(node, &format!("{server}/about"), &file).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "the renderer's address");
    }
    let status: serde_json::Value = client()
        .get(format!("{}/bvimposters/status", baker.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (&status["bake_queue"], &status["bake_inflight"]),
        (&serde_json::json!([]), &serde_json::Value::Null),
        "the renderer's address queues no bake: {status}"
    );
    // Missed on the process without a baker: the queue is the database's.
    let (status, _, _) = get(&reader, &format!("{public}/about"), &file).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a miss queues the bake");

    let served = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let (status, source, body) = get(&reader, public, &file).await;
            if status == StatusCode::OK {
                assert_eq!(source.as_deref(), Some("published"));
                return body;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the baked tile was never served; baker log:\n{}",
            tail(&root.join("baker/serve.log"))
        )
    });
    assert_eq!(served, zip);
    assert_eq!(published_files(&shared), [format!("main/0/{file}")]);
    for spelling in [
        format!("{public}/about"),
        format!("{public}/"),
        "HTTPS://Play.Example.TEST:443/about".to_string(),
        "main".to_string(),
    ] {
        for node in [&baker, &reader] {
            let (status, _, body) = get(node, &spelling, &file).await;
            assert_eq!(status, StatusCode::OK, "{spelling}");
            assert_eq!(body, zip);
        }
    }
    for node in [&baker, &reader] {
        let (status, _, _) = get(node, &format!("{server}/about"), &file).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "the renderer's address");
    }
    let (status, _, spec) = get(&reader, public, &format!("{x},{y}.{crc}-spec.json")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&spec).unwrap()["crc"],
        crc
    );
    assert_eq!(
        std::fs::read_to_string(&ran).unwrap().lines().count(),
        1,
        "baked once"
    );
    let (status, _, _) = get(&reader, "https://unknown.example.test", &file).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    drop((baker, reader));
    db.drop().await;
    let _ = std::fs::remove_dir_all(&root);
}
