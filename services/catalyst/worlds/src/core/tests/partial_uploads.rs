//! Partial (multi-request) publishes against the real schema: worlds-content-server's
//! `docs/partial-deployment-contract.md` (202 `{missing}`, completion, replay, expiry,
//! staging budgets) and the blob collector keeping a pending upload's files.

#![allow(
    clippy::cast_possible_wrap,
    reason = "test fixtures use small literal values"
)]

use axum::http::HeaderMap;
use futures::FutureExt;
use tokio::sync::Notify;

use super::super::partial::{self, PartialUploadLimits};
use super::*;

/// A scene with `files` content files, each `size` bytes.
struct Upload {
    entity_bytes: Vec<u8>,
    entity_id: String,
    files: Vec<(String, Vec<u8>)>,
}

fn upload_of(world: &WorldName, parcels: &[&str], files: usize, size: usize) -> Upload {
    let tag = Uuid::new_v4().simple().to_string();
    let files: Vec<(String, Vec<u8>)> = (0..files)
        .map(|i| {
            let mut bytes = format!("{tag}-{i}-").into_bytes();
            bytes.resize(size.max(bytes.len()), b'x');
            (hash_bytes_v1(&bytes), bytes)
        })
        .collect();
    let content: Vec<Value> = files
        .iter()
        .enumerate()
        .map(|(i, (hash, _))| json!({ "file": format!("f{i}.bin"), "hash": hash }))
        .collect();
    let entity = publish_entity(world, parcels, Value::Array(content));
    let entity_bytes = serde_json::to_vec(&entity).unwrap();
    Upload {
        entity_id: hash_bytes_v1(&entity_bytes),
        entity_bytes,
        files,
    }
}

fn upload(world: &WorldName, files: usize) -> Upload {
    upload_of(world, &["0,0"], files, 64)
}

/// One `POST /entities` batch of `u`.
struct Batch<'a> {
    signer: &'a Wallet,
    /// Signs this id instead of the entity's.
    chain_over: Option<String>,
    manifest: bool,
    files: Vec<usize>,
    partial_field: bool,
    query: &'static str,
    /// Sends the first listed file twice.
    repeat: bool,
    /// The client address the gateway reports.
    source: Option<&'static str>,
}

impl<'a> Batch<'a> {
    fn of(signer: &'a Wallet, manifest: bool, files: &[usize]) -> Self {
        Self {
            signer,
            chain_over: None,
            manifest,
            files: files.to_vec(),
            partial_field: true,
            query: "",
            repeat: false,
            source: None,
        }
    }
}

async fn send(app: &Router, u: &Upload, b: Batch<'_>) -> (StatusCode, HeaderMap, Value) {
    let over = b.chain_over.clone().unwrap_or_else(|| u.entity_id.clone());
    let chain = chain_fields(&b.signer.chain(&over).await);
    let mut parts: Vec<(&str, Option<&str>, &[u8])> =
        vec![("entityId", None, u.entity_id.as_bytes())];
    parts.extend(chain.iter().map(|(k, v)| (k.as_str(), None, v.as_bytes())));
    if b.partial_field {
        parts.push(("partial", None, b"true"));
    }
    if b.manifest {
        parts.push((&u.entity_id, Some("entity.json"), &u.entity_bytes));
    }
    for i in &b.files {
        let (hash, bytes) = &u.files[*i];
        parts.push((hash, Some(hash), bytes));
    }
    if b.repeat {
        let (hash, bytes) = &u.files[b.files[0]];
        parts.push((hash, Some(hash), bytes));
    }
    let (body, content_type) = multipart_body(&parts);
    let request = Request::builder()
        .method("POST")
        .uri(format!("/entities{}", b.query))
        .header(header::CONTENT_TYPE, content_type)
        .header("x-real-ip", b.source.unwrap_or(""))
        .body(Body::from(body))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, headers, serde_json::from_slice(&bytes).unwrap())
}

async fn expect_batch(app: &Router, u: &Upload, b: Batch<'_>, status: u16) -> Value {
    let (got, _, body) = send(app, u, b).await;
    assert_eq!(got.as_u16(), status, "{body}");
    body
}

fn hashes(u: &Upload, idx: &[usize]) -> Value {
    json!(
        idx.iter()
            .map(|i| u.files[*i].0.clone())
            .collect::<Vec<_>>()
    )
}

async fn pending_count(pool: &PgPool, entity_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM worlds.pending_scenes WHERE entity_id = $1")
        .bind(entity_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Cleanup runs until none of `ids` is pending, at most 50: a store lock hold stops unlinking
/// after `UNLINK_HOLD`, so a loaded runner leaves part of an upload to later runs. Answers the
/// uploads removed.
async fn reclaim_until_gone(f: &Fixture, ids: &[&str]) -> u64 {
    let mut removed = 0;
    for _ in 0..50 {
        let mut pending = 0;
        for id in ids {
            pending += pending_count(&f.pool, id).await;
        }
        if pending == 0 {
            return removed;
        }
        removed += partial::delete_expired_uploads(&f.state).await.removed;
    }
    panic!("cleanup left an upload of {ids:?} after 50 runs");
}

async fn world_rows(pool: &PgPool, world: &WorldName) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM worlds.worlds WHERE name = $1")
        .bind(world.key())
        .fetch_one(pool)
        .await
        .unwrap()
}

fn gc_pins(f: &Fixture) -> catalyst_storage::gc::Pins<'_> {
    catalyst_storage::gc::Pins::new(&f.storage, &f.state.settings.global_scenes_urn)
}

/// A fixture whose deploy route runs under `limits`.
async fn fixture_with_limits(limits: PartialUploadLimits) -> Option<Fixture> {
    fixture_with_settings(|s| s.partial_uploads = limits).await
}

/// A fixture whose deploy route runs under the edited test settings.
async fn fixture_with_settings(edit: impl FnOnce(&mut Settings)) -> Option<Fixture> {
    let mut f = fixture().await?;
    let mut settings = Settings::for_tests(Some(ADMIN_TOKEN));
    edit(&mut settings);
    let state = Arc::new(
        CoreState::new(
            f.pool.clone(),
            f.storage.clone(),
            f.state.policy.clone(),
            settings,
            None,
        )
        .with_allowance(f.allowance.clone()),
    );
    f.app = router(state.clone());
    f.state = state;
    Some(f)
}

async fn owned(f: &Fixture) -> (WorldName, Wallet) {
    let (world, owner) = (world_name(), Wallet::random());
    f.names.set(&owner.address, world.label());
    (world, owner)
}

#[tokio::test]
async fn batches_report_what_is_missing_and_the_last_one_publishes() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 3);

    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    assert_eq!(body, json!({ "missing": hashes(&u, &[0, 1, 2]) }));
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    assert_eq!(body, json!({ "missing": hashes(&u, &[1, 2]) }));
    // The original signer resumes without the manifest.
    let body = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 202).await;
    assert_eq!(body, json!({ "missing": hashes(&u, &[2]) }));
    assert_eq!(
        world_rows(&f.pool, &world).await,
        0,
        "a half-uploaded world has no world row"
    );

    let done = expect_batch(&f.app, &u, Batch::of(&owner, false, &[2]), 200).await;
    assert!(done["creationTimestamp"].is_i64(), "{done}");
    assert!(
        done["message"].as_str().unwrap().starts_with(&format!(
            "Your scene was deployed to World \"{}\"",
            world.display()
        )),
        "{done}"
    );
    assert_eq!(
        deployed_entity_ids(&f.pool, &world).await,
        vec![u.entity_id.clone()]
    );
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    for (hash, _) in &u.files {
        assert!(f.storage.exist(hash).await.unwrap());
    }

    // A lost completion answer is replayed; any signer's batch of a live entity gets it too.
    let retry = expect_batch(&f.app, &u, Batch::of(&owner, false, &[2]), 200).await;
    assert_eq!(retry, done);
    let stranger = Wallet::random();
    for manifest in [true, false] {
        let other = expect_batch(&f.app, &u, Batch::of(&stranger, manifest, &[0]), 200).await;
        assert_eq!(other["creationTimestamp"], done["creationTimestamp"]);
    }
}

#[tokio::test]
async fn a_first_batch_with_every_file_publishes_at_once() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[0, 1]), 200).await;
    assert!(body["creationTimestamp"].is_i64(), "{body}");
    assert_eq!(
        deployed_entity_ids(&f.pool, &world).await,
        vec![u.entity_id.clone()]
    );
    let receipt: i64 = sqlx::query_scalar(
        "SELECT creation_timestamp FROM worlds.completed_scene_uploads WHERE entity_id = $1",
    )
    .bind(&u.entity_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(json!(receipt), body["creationTimestamp"]);
}

#[tokio::test]
async fn every_batch_is_authenticated_and_only_the_starter_resumes_without_the_manifest() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let stranger = Wallet::random();
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;

    let body = expect_batch(&f.app, &u, Batch::of(&stranger, false, &[0]), 400).await;
    assert_eq!(
        body["message"],
        format!(
            "The first partial request for an entity must include the entity file \"{}\".",
            u.entity_id
        )
    );
    // With the manifest a stranger is checked for the permission like a publish.
    let body = expect_batch(&f.app, &u, Batch::of(&stranger, true, &[0]), 400).await;
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("has no permission to publish"),
        "{body}"
    );
    // A chain over another id does not authenticate a batch of this entity.
    let other_id = hash_bytes_v1(b"another entity");
    let forged = Batch {
        chain_over: Some(other_id.clone()),
        ..Batch::of(&owner, false, &[0])
    };
    let body = expect_batch(&f.app, &u, forged, 400).await;
    // Upstream `authenticateRequest` with `@dcl/crypto`'s final-authority text.
    assert_eq!(
        body["message"],
        format!(
            "Invalid auth chain: ERROR: Invalid final authority. Expected: {}. Current {other_id}.",
            u.entity_id
        )
    );
    let staged: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.pending_scene_files WHERE entity_id = $1")
            .bind(&u.entity_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(staged, 1, "only the manifest is staged");

    // An authorized grantee with the manifest still cannot add to another account's upload.
    let grantee = Wallet::random();
    grant_parcels(&f.pool, &world, &grantee.address, &["0,0"]).await;
    let body = expect_batch(&f.app, &u, Batch::of(&grantee, true, &[0]), 400).await;
    assert_eq!(
        body["message"],
        "This upload was started by another account."
    );

    let body = expect_batch(&f.app, &u, Batch::of(&owner, false, &[0, 1]), 200).await;
    assert!(body["creationTimestamp"].is_i64(), "{body}");
}

#[tokio::test]
async fn malformed_batches_are_refused() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    let query_only = Batch {
        partial_field: false,
        query: "?partial=true",
        ..Batch::of(&owner, true, &[])
    };
    let body = expect_batch(&f.app, &u, query_only, 400).await;
    assert_eq!(
        body["message"],
        "The 'partial=true' query parameter requires the 'partial=true' form field"
    );
    let both = Batch {
        query: "?partial=true",
        ..Batch::of(&owner, true, &[])
    };
    expect_batch(&f.app, &u, both, 202).await;
    let repeated = Batch {
        repeat: true,
        ..Batch::of(&owner, false, &[0])
    };
    let body = expect_batch(&f.app, &u, repeated, 400).await;
    assert_eq!(
        body["message"],
        format!("Duplicate form field '{}'", u.files[0].0)
    );
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    assert_eq!(
        body,
        json!({ "missing": hashes(&u, &[0, 1]) }),
        "the repeated file was not staged"
    );
}

/// Upstream `test/contracts/partial-deployment.ts` ("already published") and
/// `scene-deployments/component.ts`: a single-request publish answers the stored publication
/// time, and a later batch of that entity, from any signer, answers the same.
#[tokio::test]
async fn a_batch_of_an_entity_published_in_one_request_answers_its_publication_time() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    let regular = Batch {
        partial_field: false,
        ..Batch::of(&owner, true, &[0])
    };
    let published = expect_batch(&f.app, &u, regular, 200).await;
    let created: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM created_at) * 1000)::bigint FROM worlds.world_scenes WHERE entity_id = $1",
    )
    .bind(&u.entity_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(published["creationTimestamp"], json!(created));
    for signer in [&owner, &Wallet::random()] {
        let replay = expect_batch(&f.app, &u, Batch::of(signer, false, &[0]), 200).await;
        assert_eq!(replay, published);
    }
}

/// Upstream `deployScene` upserts `(world_name, entity_id)`: publishing the same entity again
/// in one request keeps its row, so both publishes answer the first publication time and the
/// entity is never retired by its own redeploy.
#[tokio::test]
async fn publishing_the_same_entity_twice_keeps_its_publication_time() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    let regular = || Batch {
        partial_field: false,
        ..Batch::of(&owner, true, &[0])
    };
    let first = expect_batch(&f.app, &u, regular(), 200).await;
    let second = expect_batch(&f.app, &u, regular(), 200).await;
    assert_eq!(second["creationTimestamp"], first["creationTimestamp"]);
    let created: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM created_at) * 1000)::bigint FROM worlds.world_scenes WHERE entity_id = $1",
    )
    .bind(&u.entity_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(first["creationTimestamp"], json!(created));
    let retired: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.retired_world_scenes WHERE entity_id = $1")
            .bind(&u.entity_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(
        retired, 0,
        "a redeploy does not retire the entity it republishes"
    );
    let replay = expect_batch(&f.app, &u, Batch::of(&owner, false, &[0]), 200).await;
    assert_eq!(replay["creationTimestamp"], first["creationTimestamp"]);
}

/// Upstream `validateUploadedFiles`: a part named by anything but a CIDv1 (here a CIDv0) is
/// refused with `Only CIDv1 are allowed for content files` (WD-06).
#[tokio::test]
async fn a_part_not_named_by_a_cidv1_is_refused() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let mut u = upload(&world, 1);
    let cidv0 = "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG".to_string();
    u.files[0].0 = cidv0.clone();
    let regular = Batch {
        partial_field: false,
        ..Batch::of(&owner, true, &[0])
    };
    let body = expect_batch(&f.app, &u, regular, 400).await;
    let message = body["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(&format!(
            "Only CIDv1 are allowed for content files: {cidv0}"
        )),
        "{body}"
    );
    assert!(!f.storage.exist(&u.entity_id).await.unwrap());
}

/// `BLOCKED_WORLD_NAMES` on the deploy route (`name-deny-list-checker.ts:8-13,45-49`,
/// `scene.ts:86-101`): the name owner's publish to a configured full name (entry trimmed and
/// lowercased) answers the deny-list 400 through the gateway nest and stores nothing; a
/// `partial=true` first batch carrying the manifest is refused the same way before staging.
#[tokio::test]
async fn a_publish_to_a_blocked_world_name_answers_the_deny_list_400() {
    let world = world_name();
    let configured = format!(" , {} ,", world.display().to_uppercase());
    let Some(f) = fixture_blocking(&configured).await else {
        return;
    };
    let owner = Wallet::random();
    f.names.set(&owner.address, world.label());
    let refusal = json!({
        "error": "Bad request",
        "message": format!(
            "Deployment failed: Deployment failed: World \"{}\" can not be deployed because the name is in the name deny list managed by Decentraland DAO.",
            world.display()
        )
    });

    let nested = Router::new().nest(NEST, f.app.clone());
    let d = deployment(
        &owner,
        &world,
        &format!("Blocked {}", world.label()),
        "0,0",
        &["0,0"],
    )
    .await;
    let body = expect(
        &nested,
        Case::new("post", format!("{NEST}/entities")).body(d.body.clone(), &d.content_type),
        400,
    )
    .await;
    assert_eq!(body, refusal);
    assert!(!f.storage.exist(&d.entity_id).await.unwrap());
    assert!(!f.storage.exist(&d.thumb_hash).await.unwrap());

    let u = upload(&world, 2);
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 400).await;
    assert_eq!(body, refusal);
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert_eq!(world_rows(&f.pool, &world).await, 0);
    assert!(!f.storage.exist(&u.entity_id).await.unwrap());
    assert!(!f.storage.exist(&u.files[0].0).await.unwrap());
}

/// Upstream dates a partial upload when its first batch arrives (WD-12): the pending row's
/// time is the request's arrival, not when its body finished.
#[tokio::test]
async fn a_first_batch_is_dated_when_it_arrives() {
    use futures::StreamExt;
    const STALL_MS: i64 = 500;
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    let chain = chain_fields(&owner.chain(&u.entity_id).await);
    let mut parts: Vec<(&str, Option<&str>, &[u8])> =
        vec![("entityId", None, u.entity_id.as_bytes())];
    parts.extend(chain.iter().map(|(k, v)| (k.as_str(), None, v.as_bytes())));
    parts.push(("partial", None, b"true"));
    parts.push((&u.entity_id, Some("entity.json"), &u.entity_bytes));
    let (body, content_type) = multipart_body(&parts);
    let (head, tail) = body.split_at(body.len() / 2);
    let (head, tail) = (
        bytes::Bytes::copy_from_slice(head),
        bytes::Bytes::copy_from_slice(tail),
    );
    // Half the body, a stall, then the rest.
    let stream = futures::stream::iter([Ok::<_, std::io::Error>(head)]).chain(
        futures::stream::once(async move {
            tokio::time::sleep(std::time::Duration::from_millis(STALL_MS as u64)).await;
            Ok(tail)
        }),
    );
    let sent_ms = chrono::Utc::now().timestamp_millis();
    let request = Request::builder()
        .method("POST")
        .uri("/entities")
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from_stream(stream))
        .unwrap();
    let response = f.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let dated_ms: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM created_at) * 1000)::bigint FROM worlds.pending_scenes WHERE entity_id = $1",
    )
    .bind(&u.entity_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        dated_ms >= sent_ms - 5 && dated_ms < sent_ms + STALL_MS,
        "dated {} ms after the request was sent",
        dated_ms - sent_ms
    );
}

/// Upstream `validateUploadedFiles` and `validateEntityId`: a part is named by the CIDv1 of its
/// bytes (test `partial-deploy.spec.ts` "a file that doesn't match its hash").
#[tokio::test]
async fn a_part_not_named_by_its_hash_is_refused() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let mut u = upload(&world, 2);
    let named = u.files[0].0.clone();
    u.files[0].1 = b"tampered".to_vec();
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 400).await;
    assert_eq!(
        body["message"],
        format!("Deployment failed: The hashed file doesn't match the provided content: {named}")
    );
    let regular = Batch {
        partial_field: false,
        ..Batch::of(&owner, true, &[0, 1])
    };
    let body = expect_batch(&f.app, &u, regular, 400).await;
    assert_eq!(
        body["message"],
        format!("Deployment failed: The hashed file doesn't match the provided content: {named}")
    );
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert!(!f.storage.exist(&hash_bytes_v1(b"tampered")).await.unwrap());

    let mut v = upload(&world, 1);
    v.entity_bytes.push(b' ');
    let actual = hash_bytes_v1(&v.entity_bytes);
    let body = expect_batch(&f.app, &v, Batch::of(&owner, true, &[]), 400).await;
    assert_eq!(
        body["message"],
        format!(
            "Deployment failed: Invalid entity hash: expected {actual} but got {}",
            v.entity_id
        )
    );
}

#[tokio::test]
async fn a_single_request_publish_supersedes_the_pending_upload() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    let regular = Batch {
        partial_field: false,
        ..Batch::of(&owner, true, &[0])
    };
    expect_batch(&f.app, &u, regular, 200).await;
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
}

/// Held from aging an upload to checking its cleanup: a run reclaims every expired upload.
static CLEANUP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Moves `entity_id`'s upload and its stored files `by` into the past.
async fn age_upload(f: &Fixture, u: &Upload, by: std::time::Duration) {
    sqlx::query(
        "UPDATE worlds.pending_scenes SET created_at = created_at - make_interval(secs => $2) \
         WHERE entity_id = $1",
    )
    .bind(&u.entity_id)
    .bind(by.as_secs_f64())
    .execute(&f.pool)
    .await
    .unwrap();
    let past = std::time::SystemTime::now() - by;
    let keys = std::iter::once(&u.entity_id).chain(u.files.iter().map(|(h, _)| h));
    for key in keys {
        if let Some(path) = f.storage.file_path(key).await.unwrap() {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(past)
                .unwrap();
        }
    }
}

#[tokio::test]
async fn an_expired_upload_is_refused_and_reclaimed_by_the_cleanup() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    assert!(f.storage.exist(&u.files[0].0).await.unwrap());
    let _cleanup = CLEANUP.lock().await;
    age_upload(&f, &u, std::time::Duration::from_secs(2 * 3600)).await;

    // Without a live upload a resume must restart, and the expired one cannot be resumed.
    let body = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 400).await;
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("The first partial request"),
        "{body}"
    );
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[1]), 400).await;
    assert_eq!(
        body["message"],
        "This upload expired. Create a new entity with a fresh timestamp."
    );

    let removed = reclaim_until_gone(&f, &[&u.entity_id]).await;
    assert!(removed >= 1, "{removed}");
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert!(!f.storage.exist(&u.files[0].0).await.unwrap());
    assert!(!f.storage.exist(&u.entity_id).await.unwrap());
    assert!(!f.storage.exist(&u.files[1].0).await.unwrap());
}

#[tokio::test]
async fn cleanup_records_failure_without_advancing_the_last_success() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let f = fixture_on_pool(
        pool,
        PersonalWorldsPolicy::disabled(),
        None,
        None,
        test_settings(),
        "",
    )
    .await;
    let first = partial::delete_expired_uploads(&f.state).await;
    assert_eq!(first.outcome, "success");
    let before: (i64, chrono::NaiveDateTime) = sqlx::query_as(
        "SELECT attempt, last_success_at FROM worlds.partial_upload_cleanup WHERE singleton",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    sqlx::raw_sql(
        "CREATE FUNCTION worlds.fail_cleanup_prune() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'cleanup prune fault'; END; $$; \
         CREATE TRIGGER fail_cleanup_prune BEFORE DELETE ON worlds.partial_upload_rates \
         FOR EACH STATEMENT EXECUTE FUNCTION worlds.fail_cleanup_prune()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    let failed = partial::delete_expired_uploads(&f.state).await;
    assert_eq!(failed.outcome, "error");
    let after: (i64, String, chrono::NaiveDateTime, chrono::NaiveDateTime) = sqlx::query_as(
        "SELECT attempt, outcome, finished_at, last_success_at \
         FROM worlds.partial_upload_cleanup WHERE singleton",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(after.0 > before.0);
    assert_eq!(after.1, "error");
    assert!(after.2 >= before.1);
    assert_eq!(after.3, before.1);
}

#[tokio::test]
async fn one_cleanup_run_reclaims_several_uploads() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let uploads = [upload(&world, 2), upload_of(&world, &["1,0"], 2, 64)];
    for u in &uploads {
        expect_batch(&f.app, u, Batch::of(&owner, true, &[0]), 202).await;
    }
    let _cleanup = CLEANUP.lock().await;
    for u in &uploads {
        age_upload(&f, u, std::time::Duration::from_secs(2 * 3600)).await;
    }
    let ids: Vec<&str> = uploads.iter().map(|u| u.entity_id.as_str()).collect();
    let removed = reclaim_until_gone(&f, &ids).await;
    assert!(removed >= 2, "{removed}");
    for u in &uploads {
        assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
        assert!(!f.storage.exist(&u.files[0].0).await.unwrap());
        assert!(!f.storage.exist(&u.entity_id).await.unwrap());
    }
}

#[tokio::test]
async fn the_cleanup_keeps_files_something_else_names() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    // Another scene, published from the stored file alone, names the same file.
    let (other_world, other_owner) = owned(&f).await;
    let entity = publish_entity(
        &other_world,
        &["0,0"],
        json!([{ "file": "f0.bin", "hash": u.files[0].0 }]),
    );
    let entity_bytes = serde_json::to_vec(&entity).unwrap();
    let shared = Upload {
        entity_id: hash_bytes_v1(&entity_bytes),
        entity_bytes,
        files: u.files.clone(),
    };
    expect_batch(&f.app, &shared, Batch::of(&other_owner, true, &[]), 200).await;
    let _cleanup = CLEANUP.lock().await;
    age_upload(&f, &u, std::time::Duration::from_secs(2 * 3600)).await;

    reclaim_until_gone(&f, &[&u.entity_id]).await;
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert!(
        f.storage.exist(&u.files[0].0).await.unwrap(),
        "a published scene names it"
    );
    assert!(!f.storage.exist(&u.entity_id).await.unwrap());
}

/// A private Builder item file names its own copy in the item-files tree, so it keeps no
/// content-tree copy of the same bytes: the cleanup resolves references in the tree it unlinks.
#[tokio::test]
async fn the_cleanup_ignores_a_private_item_file_naming_the_same_bytes() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    sqlx::query(
        "INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES ($1, 1, $2)",
    )
    .bind(&u.files[0].0)
    .bind("0x0000000000000000000000000000000000000001")
    .execute(&f.pool)
    .await
    .unwrap();
    let _cleanup = CLEANUP.lock().await;
    age_upload(&f, &u, std::time::Duration::from_secs(2 * 3600)).await;

    reclaim_until_gone(&f, &[&u.entity_id]).await;
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert!(
        !f.storage.exist(&u.files[0].0).await.unwrap(),
        "an item-files row kept the content copy"
    );
}

#[tokio::test]
async fn the_collector_keeps_a_pending_uploads_files() {
    let Some(f) = fixture().await else { return };
    let _gc_runs = GC_RUNS.lock().await;
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    let orphan = hash_bytes_v1(b"an unreferenced blob");
    f.storage
        .store(&orphan, bytes::Bytes::from_static(b"an unreferenced blob"))
        .await
        .unwrap();

    let keys = vec![
        u.entity_id.clone(),
        u.files[0].0.clone(),
        u.files[1].0.clone(),
    ];
    let referenced = catalyst_storage::gc::referenced_among(&f.pool, gc_pins(&f), &keys)
        .await
        .unwrap();
    assert_eq!(referenced.len(), 3, "{referenced:?}");
    let published = catalyst_storage::gc::published_among(&f.pool, gc_pins(&f), &keys)
        .await
        .unwrap();
    assert!(published.is_empty(), "{published:?}");

    let report = catalyst_storage::gc::collect(
        &f.pool,
        &f.storage,
        &[],
        catalyst_storage::gc::GcOptions {
            dry_run: false,
            min_age: std::time::Duration::ZERO,
            allow_empty_reference_set: false,
        },
    )
    .await
    .unwrap();
    assert!(report.removed >= 1, "{report:?}");
    assert!(!f.storage.exist(&orphan).await.unwrap());
    assert!(f.storage.exist(&u.entity_id).await.unwrap());
    assert!(f.storage.exist(&u.files[0].0).await.unwrap());

    expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 200).await;
}

#[tokio::test]
async fn gc_reports_the_expired_upload_cleanup() {
    let Some(f) = fixture().await else { return };
    let _gc_runs = GC_RUNS.lock().await;
    let _cleanup = CLEANUP.lock().await;
    let body = gc(&f.app, "/gc").await;
    assert!(
        ["success", "deferred", "error"]
            .contains(&body["expiredUploads"]["outcome"].as_str().unwrap()),
        "{body}"
    );
    assert!(body["expiredUploads"]["removed"].is_u64(), "{body}");
    let dry = gc(&f.app, "/gc?dry_run=true").await;
    assert_eq!(dry["expiredUploads"], Value::Null);
}

/// `/gc`'s answer; another test may hold the fleet-wide run lock for a moment.
async fn gc(app: &Router, path: &str) -> Value {
    for _ in 0..50 {
        let (status, body) = hit(app, Case::new("post", path).bearer(ADMIN_TOKEN)).await;
        if status != StatusCode::SERVICE_UNAVAILABLE {
            assert_eq!(status, StatusCode::OK, "{body}");
            return body;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("{path} stayed busy");
}

fn limits(edit: impl FnOnce(&mut PartialUploadLimits)) -> PartialUploadLimits {
    let mut limits = PartialUploadLimits::default();
    edit(&mut limits);
    limits
}

fn retry_after(headers: &HeaderMap) -> u64 {
    headers
        .get(header::RETRY_AFTER)
        .expect("a 429 carries Retry-After")
        .to_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn an_account_holds_at_most_its_uploads() {
    let Some(f) = fixture_with_limits(limits(|l| l.max_pending_per_deployer = 1)).await else {
        return;
    };
    let (world, owner) = owned(&f).await;
    let (a, b) = (
        upload_of(&world, &["0,0"], 1, 8),
        upload_of(&world, &["1,0"], 1, 8),
    );
    expect_batch(&f.app, &a, Batch::of(&owner, true, &[]), 202).await;
    let (status, headers, body) = send(&f.app, &b, Batch::of(&owner, true, &[])).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"], "Too Many Requests");
    assert!(
        body["message"].as_str().unwrap().starts_with(
            "Too many partial uploads in progress for this account: 1 of the 1 allowed."
        ),
        "{body}"
    );
    assert!(retry_after(&headers) >= 1);
    assert_eq!(pending_count(&f.pool, &b.entity_id).await, 0);
    // Completing the first upload frees the slot.
    expect_batch(&f.app, &a, Batch::of(&owner, false, &[0]), 200).await;
    expect_batch(&f.app, &b, Batch::of(&owner, true, &[]), 202).await;
}

#[tokio::test]
async fn one_account_leaves_a_world_slot_for_its_other_deployers() {
    let Some(f) = fixture_with_limits(limits(|l| l.max_pending_per_world = 2)).await else {
        return;
    };
    let (world, owner) = owned(&f).await;
    let (a, b) = (
        upload_of(&world, &["0,0"], 1, 8),
        upload_of(&world, &["1,0"], 1, 8),
    );
    expect_batch(&f.app, &a, Batch::of(&owner, true, &[]), 202).await;
    let (status, _, body) = send(&f.app, &b, Batch::of(&owner, true, &[])).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("for this account in this world: 1 of the 1 allowed"),
        "{body}"
    );
    let grantee = Wallet::random();
    grant_parcels(&f.pool, &world, &grantee.address, &["1,0"]).await;
    expect_batch(&f.app, &b, Batch::of(&grantee, true, &[]), 202).await;
}

#[tokio::test]
async fn batch_bytes_are_rate_limited_per_minute() {
    let Some(f) = fixture_with_limits(limits(|l| l.max_bytes_per_minute = 1_000)).await else {
        return;
    };
    let (world, owner) = owned(&f).await;
    let big = upload_of(&world, &["0,0"], 1, 2_000);
    let body = expect_batch(&f.app, &big, Batch::of(&owner, true, &[0]), 400).await;
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("This batch is "),
        "{body}"
    );
    let (world, owner) = owned(&f).await;
    let u = upload_of(&world, &["0,0"], 2, 400);
    let (status, _, body) = send(&f.app, &u, Batch::of(&owner, true, &[0])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let (status, headers, body) = send(&f.app, &u, Batch::of(&owner, false, &[1])).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        (1..=60).contains(&retry_after(&headers)),
        "a fixed one-minute window"
    );
}

#[tokio::test]
async fn staging_budgets_refuse_what_can_never_fit_and_throttle_what_others_fill() {
    // The node budget is shared with every other test; the account budget is this wallet's.
    let Some(f) = fixture_with_limits(limits(|l| l.max_pending_bytes_per_deployer = 3_000)).await
    else {
        return;
    };
    let (world, owner) = owned(&f).await;
    let huge = upload_of(&world, &["0,0"], 2, 2_000);
    expect_batch(&f.app, &huge, Batch::of(&owner, true, &[0]), 202).await;
    let body = expect_batch(&f.app, &huge, Batch::of(&owner, false, &[1]), 400).await;
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("above the per-account partial upload limit"),
        "{body}"
    );
    let other = upload_of(&world, &["1,0"], 1, 1_500);
    let (status, headers, body) = send(&f.app, &other, Batch::of(&owner, true, &[0])).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("for this account, above its limit"),
        "{body}"
    );
    assert!(retry_after(&headers) >= 1);
    assert_eq!(pending_count(&f.pool, &other.entity_id).await, 0);
}

#[tokio::test]
async fn a_scene_over_the_world_cap_is_refused_while_staging() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    set_limit_override(&f.pool, &world, None, Some(1_000)).await;
    let u = upload_of(&world, &["0,0"], 2, 600);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    let body = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 400).await;
    assert_eq!(
        body["message"],
        "Deployment failed: The deployment is too big."
    );
}

#[tokio::test]
async fn staging_is_held_to_the_owners_storage_allowance() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload_of(&world, &["0,0"], 2, 64);
    // An allowance that cannot be read refuses the batch, as a publish.
    f.allowance.set(&owner.address, None);
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 503).await;
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("storage allowance"),
        "{body}"
    );
    f.allowance.set(&owner.address, Some(100));
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    // The resume skips the permission, not the allowance.
    let body = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 400).await;
    assert_eq!(
        body["message"],
        "Deployment failed: The deployment is too big."
    );
    f.allowance.set(&owner.address, Some(128));
    expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 200).await;

    // An owner without allowance left is refused at the first batch carrying content.
    let (world, owner) = owned(&f).await;
    f.allowance.set(&owner.address, Some(0));
    let v = upload_of(&world, &["0,0"], 1, 64);
    let body = expect_batch(&f.app, &v, Batch::of(&owner, true, &[0]), 400).await;
    assert_eq!(
        body["message"],
        "Deployment failed: The deployment is too big."
    );
    assert_eq!(pending_count(&f.pool, &v.entity_id).await, 0);
}

/// A NAME source that names `holder` for every label until `not_current`
/// is set, then answers that the names index is not current.
struct Switchable {
    holder: String,
    not_current: std::sync::atomic::AtomicBool,
}

impl Switchable {
    fn answer<T>(
        &self,
        value: T,
    ) -> Result<crate::chain_index::names::Answer<T>, crate::chain_index::names::NamesError> {
        if self.not_current.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::chain_index::names::NamesError::NotEstablished(
                "the names index is catching up".to_string(),
            ));
        }
        Ok(crate::chain_index::names::Answer {
            value,
            observation: None,
        })
    }
}

#[async_trait::async_trait]
impl crate::chain_index::names::NameAuthority for Switchable {
    async fn owned_names(
        &self,
        _: &str,
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<Arc<Vec<crate::chain_index::names::OwnedName>>>,
        crate::chain_index::names::NamesError,
    > {
        self.answer(Arc::default())
    }

    async fn name_owner(
        &self,
        _: &str,
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<Option<String>>,
        crate::chain_index::names::NamesError,
    > {
        self.answer(Some(self.holder.clone()))
    }

    async fn name_owners(
        &self,
        labels: &[String],
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<std::collections::HashMap<String, Option<String>>>,
        crate::chain_index::names::NamesError,
    > {
        self.answer(
            labels
                .iter()
                .map(|l| (l.clone(), Some(self.holder.clone())))
                .collect(),
        )
    }

    async fn still_current(
        &self,
        _: &crate::chain_index::names::Observation,
        _: crate::chain_index::names::Purpose,
    ) -> Result<bool, crate::chain_index::names::NamesError> {
        Ok(!self.not_current.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn observes(&self) -> bool {
        true
    }
}

/// A resumed batch skips the permission check, so the storage allowance
/// resolves the world's owner itself: a names index that cannot establish
/// it is refused as the permission check refuses it, the retryable 503
/// naming `nft-index`, not an allowance fault. Nothing is published, and
/// the same batch goes through once the index answers.
#[tokio::test]
async fn a_resumed_batch_the_names_index_cannot_answer_is_its_503() {
    let Some(pool) = crate::db::scratch::pool(2).await else {
        return;
    };
    let owner = Wallet::random();
    let names = Arc::new(Switchable {
        holder: owner.address.as_str().to_string(),
        not_current: Default::default(),
    });
    let f = fixture_with_names(
        pool,
        PersonalWorldsPolicy::disabled(),
        None,
        None,
        test_settings(),
        "",
        Some(names.clone()),
    )
    .await;
    let world = world_name();
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    names
        .not_current
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let body = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 503).await;
    assert_eq!(body["source"], "nft-index", "{body}");
    assert_eq!(body["configure"], "MARKETPLACE_NFT_INDEX_ENABLED", "{body}");
    assert_eq!(world_rows(&f.pool, &world).await, 0);
    names
        .not_current
        .store(false, std::sync::atomic::Ordering::SeqCst);
    expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 200).await;
}

/// Moves each stored key's modification time `by` into the past.
async fn age_keys(f: &Fixture, keys: &[&String], by: std::time::Duration) {
    let past = std::time::SystemTime::now() - by;
    for key in keys {
        let path = f.storage.file_path(key).await.unwrap().unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
}

async fn put(f: &Fixture, bytes: &[u8]) -> String {
    let key = hash_bytes_v1(bytes);
    f.storage
        .store(&key, bytes::Bytes::copy_from_slice(bytes))
        .await
        .unwrap();
    key
}

#[tokio::test]
async fn the_cleanup_unlinks_only_what_the_upload_stored() {
    let tag = Uuid::new_v4().simple().to_string();
    let global_file_bytes = format!("global file {tag}").into_bytes();
    let global_file = hash_bytes_v1(&global_file_bytes);
    let global_bytes =
        serde_json::to_vec(&json!({ "content": [{ "file": "g.js", "hash": global_file }] }))
            .unwrap();
    let urn = format!(
        "urn:decentraland:entity:{}?baseUrl=https://x/contents/",
        hash_bytes_v1(&global_bytes)
    );
    let Some(f) = fixture_with_settings(|s| s.global_scenes_urn = vec![urn]).await else {
        return;
    };
    put(&f, &global_file_bytes).await;
    let global = put(&f, &global_bytes).await;
    let foreign = put(&f, format!("foreign file {tag}").as_bytes()).await;
    let (world, owner) = owned(&f).await;
    let mut u = upload(&world, 2);
    let mut content: Vec<Value> = u
        .files
        .iter()
        .enumerate()
        .map(|(i, (hash, _))| json!({ "file": format!("f{i}.bin"), "hash": hash }))
        .collect();
    let named = [&global_file, &global, &foreign];
    for (i, hash) in named.iter().enumerate() {
        content.push(json!({ "file": format!("named{i}.bin"), "hash": hash }));
    }
    u.entity_bytes =
        serde_json::to_vec(&publish_entity(&world, &["0,0"], Value::Array(content))).unwrap();
    u.entity_id = hash_bytes_v1(&u.entity_bytes);
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    assert_eq!(body, json!({ "missing": hashes(&u, &[1]) }));

    let two_hours = std::time::Duration::from_secs(2 * 3600);
    let _cleanup = CLEANUP.lock().await;
    age_upload(&f, &u, two_hours).await;
    age_keys(&f, &named, two_hours).await;
    reclaim_until_gone(&f, &[&u.entity_id]).await;
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert!(!f.storage.exist(&u.files[0].0).await.unwrap());
    assert!(!f.storage.exist(&u.entity_id).await.unwrap());
    for key in named {
        assert!(f.storage.exist(key).await.unwrap(), "{key} stays");
    }
    let referenced = catalyst_storage::gc::referenced_among(
        &f.pool,
        gc_pins(&f),
        &[global_file.clone(), global.clone()],
    )
    .await
    .unwrap();
    assert_eq!(referenced.len(), 2, "{referenced:?}");
}

#[tokio::test]
async fn the_cleanup_leaves_a_young_file_to_the_collector() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    let _cleanup = CLEANUP.lock().await;
    sqlx::query(
        "UPDATE worlds.pending_scenes SET created_at = created_at - interval '2 hours' \
         WHERE entity_id = $1",
    )
    .bind(&u.entity_id)
    .execute(&f.pool)
    .await
    .unwrap();
    reclaim_until_gone(&f, &[&u.entity_id]).await;
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert!(f.storage.exist(&u.files[0].0).await.unwrap());
}

#[tokio::test]
async fn a_stored_file_collected_before_completion_is_asked_for_again() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    put(&f, &u.files[0].1).await;
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    assert_eq!(body, json!({ "missing": hashes(&u, &[1]) }));
    f.storage.delete_strict(&u.files[0].0).await.unwrap();

    let body = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 202).await;
    assert_eq!(body, json!({ "missing": hashes(&u, &[0]) }));
    let done = expect_batch(&f.app, &u, Batch::of(&owner, false, &[0]), 200).await;
    assert!(done["creationTimestamp"].is_i64(), "{done}");
}

#[tokio::test]
async fn a_personal_world_stages_only_once_published() {
    let personal = PersonalWorldsPolicy::new(
        1_000_000,
        50 * 1024 * 1024,
        crate::policy::MAX_SCENE_SIZE_BYTES,
    )
    .unwrap();
    let Some(f) = fixture_with(personal, None).await else {
        return;
    };
    let owner = Wallet::random();
    let world = WorldName::parse(&format!("{}.dcl.eth", owner.address.as_str())).unwrap();
    let u = upload(&world, 2);
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 400).await;
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("Partial uploads to a personal world"),
        "{body}"
    );
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    // Its world row, as a first publish leaves it; no scene, so the realm count stays as other tests expect.
    sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
        .bind(world.key())
        .execute(&f.pool)
        .await
        .unwrap();
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
}

#[tokio::test]
async fn uploads_from_one_source_share_its_staging_budget() {
    let Some(f) = fixture_with_limits(limits(|l| {
        l.max_pending_bytes_per_deployer = 4_000;
        l.max_pending_bytes_per_source = 4_000;
    }))
    .await
    else {
        return;
    };
    let ip = format!("198.51.100.{}", Uuid::new_v4().as_u128() % 250 + 1);
    let ip: &'static str = Box::leak(ip.into_boxed_str());
    let (world_a, a) = owned(&f).await;
    let (world_b, b) = owned(&f).await;
    let ua = upload_of(&world_a, &["0,0"], 2, 1_200);
    let ub = upload_of(&world_b, &["0,0"], 2, 1_200);
    let from = |signer, manifest, files: &[usize]| Batch {
        source: Some(ip),
        ..Batch::of(signer, manifest, files)
    };
    expect_batch(&f.app, &ua, from(&a, true, &[0]), 202).await;
    expect_batch(&f.app, &ub, from(&b, true, &[0]), 202).await;
    // Each wallet stays under its own budget; together they fill the source's.
    let (status, headers, body) = send(&f.app, &ub, from(&b, false, &[1])).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("for uploads from this source"),
        "{body}"
    );
    assert!(retry_after(&headers) >= 1);
}

#[tokio::test]
async fn a_partial_upload_of_a_mirrored_scene_publishes_it_here() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    sqlx::query(
        "INSERT INTO worlds.worlds (name, mirror_source) VALUES ($1, 'https://upstream.example')",
    )
    .bind(world.key())
    .execute(&f.pool)
    .await
    .unwrap();
    let entity: Value = serde_json::from_slice(&u.entity_bytes).unwrap();
    sqlx::query(
        "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size, mirror_source) \
         VALUES ($1, $2, '[]'::json, $3, $4, ARRAY['0,0'], 1, 'https://upstream.example')",
    )
    .bind(world.key())
    .bind(&u.entity_id)
    .bind(&entity)
    .bind(crate::ZERO_ADDRESS)
    .execute(&f.pool)
    .await
    .unwrap();

    // Mirrored only, the entity is not answered as deployed: the upload stages and completes.
    let body = expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    assert_eq!(body, json!({ "missing": hashes(&u, &[0]) }));
    expect_batch(&f.app, &u, Batch::of(&owner, false, &[0]), 200).await;
    let mirror: Option<String> =
        sqlx::query_scalar("SELECT mirror_source FROM worlds.world_scenes WHERE entity_id = $1")
            .bind(&u.entity_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(mirror, None, "the scene is published here");
}

#[tokio::test]
async fn concurrent_batches_of_one_entity_publish_once() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    let (a, b) = tokio::join!(
        send(&f.app, &u, Batch::of(&owner, false, &[0])),
        send(&f.app, &u, Batch::of(&owner, false, &[1])),
    );
    let mut statuses = [a.0.as_u16(), b.0.as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 202], "{} {}", a.2, b.2);
    assert_eq!(
        deployed_entity_ids(&f.pool, &world).await,
        vec![u.entity_id.clone()]
    );
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
}

#[tokio::test]
async fn a_refused_batch_keeps_an_upload_another_replica_created() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    // The account's per-minute rate is spent, so this batch is refused after its upsert.
    sqlx::query(
        "INSERT INTO worlds.partial_upload_rates (deployer, window_started, bytes) \
         VALUES ($1, timezone('UTC', now()), $2) \
         ON CONFLICT (deployer) DO UPDATE SET window_started = EXCLUDED.window_started, bytes = EXCLUDED.bytes",
    )
    .bind(owner.address.as_str())
    .bind(PartialUploadLimits::default().max_bytes_per_minute as i64)
    .execute(&f.pool)
    .await
    .unwrap();
    // Held so this batch reaches its upsert having seen no upload.
    let mut held = f.pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "worlds-partial-deployer:{}",
            owner.address.as_str()
        ))
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = backend_pid(&mut held).await;
    let ((status, _, body), ()) = tokio::join!(
        send(&f.app, &u, Batch::of(&owner, true, &[])),
        async {
            blocked_by(&f.pool, holder, "pg_advisory_xact_lock(hashtextextended", 1).await;
            // Another replica creates the upload meanwhile.
            let entity: Value = serde_json::from_slice(&u.entity_bytes).unwrap();
            sqlx::query(
                "INSERT INTO worlds.pending_scenes (entity_id, world_name, parcels, entity, deployer, created_at) \
                 VALUES ($1, $2, ARRAY['0,0'], $3, $4, timezone('UTC', now()))",
            )
            .bind(&u.entity_id)
            .bind(world.key())
            .bind(&entity)
            .bind(owner.address.as_str())
            .execute(&f.pool)
            .await
            .unwrap();
            held.commit().await.unwrap();
        },
    );
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(
        pending_count(&f.pool, &u.entity_id).await,
        1,
        "the other replica's upload stays"
    );
}

#[tokio::test]
async fn an_upload_expiring_during_its_completing_publish_is_refused_as_expired() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    put(&f, &u.files[0].1).await;
    sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
        .bind(world.key())
        .execute(&f.pool)
        .await
        .unwrap();
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;

    // The completing batch waits on the world row inside its publish.
    let mut held = f.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM worlds.worlds WHERE name = $1 FOR UPDATE")
        .bind(world.key())
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = backend_pid(&mut held).await;
    let ((status, _, body), ()) =
        tokio::join!(send(&f.app, &u, Batch::of(&owner, false, &[1])), async {
            blocked_by(&f.pool, holder, "SELECT owner FROM worlds.worlds", 1).await;
            // Meanwhile the upload expires and a file it found stored is collected.
            sqlx::query(
                "UPDATE worlds.pending_scenes SET created_at = created_at - interval '2 hours' \
                 WHERE entity_id = $1",
            )
            .bind(&u.entity_id)
            .execute(&f.pool)
            .await
            .unwrap();
            f.storage.delete_strict(&u.files[0].0).await.unwrap();
            held.commit().await.unwrap();
        },);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "This upload expired. Create a new entity with a fresh timestamp."
    );
    assert!(deployed_entity_ids(&f.pool, &world).await.is_empty());
}

#[tokio::test]
async fn a_completion_after_the_permission_is_revoked_is_refused() {
    let Some(f) = fixture().await else { return };
    let (world, _owner) = owned(&f).await;
    let grantee = Wallet::random();
    grant_parcels(&f.pool, &world, &grantee.address, &["0,0"]).await;
    let u = upload(&world, 1);
    expect_batch(&f.app, &u, Batch::of(&grantee, true, &[]), 202).await;
    sqlx::query("DELETE FROM worlds.world_permissions WHERE world_name = $1 AND address = $2")
        .bind(world.key())
        .bind(&grantee.address)
        .execute(&f.pool)
        .await
        .unwrap();
    let body = expect_batch(&f.app, &u, Batch::of(&grantee, false, &[0]), 400).await;
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("has no permission to publish"),
        "{body}"
    );
    assert!(deployed_entity_ids(&f.pool, &world).await.is_empty());
}

/// The backend id of the connection `conn`.
async fn backend_pid(conn: &mut sqlx::PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// Waits until `n` backends running a statement that contains `fragment` wait on `blocker`; their ids.
/// Waits until a cleanup tries for the exclusive store lock, which it never queues for.
async fn trying_exclusive(pool: &PgPool) {
    for _ in 0..200 {
        if !catalyst_storage::gc::exclusive_store_lock_tries(pool)
            .await
            .is_empty()
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("no cleanup tried for the exclusive store lock");
}

async fn blocked_by(pool: &PgPool, blocker: i32, fragment: &str, n: usize) -> Vec<i32> {
    waiting_on(pool, blocker, &[fragment], false, n).await
}

/// Waits until `n` backends running a statement with one of `fragments` wait on `blocker`,
/// directly or (`transitive`) behind other waiters; their ids.
async fn waiting_on(
    pool: &PgPool,
    blocker: i32,
    fragments: &[&str],
    transitive: bool,
    n: usize,
) -> Vec<i32> {
    for _ in 0..200 {
        let waiting: Vec<i32> = sqlx::query_scalar(
            "WITH RECURSIVE chain(pid, depth) AS ( \
               SELECT $1::int, 0 \
               UNION \
               SELECT a.pid, c.depth + 1 FROM pg_stat_activity a \
               JOIN chain c ON c.pid = ANY(pg_blocking_pids(a.pid)) \
               WHERE c.depth < 8 AND ($3 OR c.depth = 0)) \
             SELECT DISTINCT a.pid FROM pg_stat_activity a JOIN chain c ON c.pid = a.pid \
             WHERE c.depth > 0 AND EXISTS (SELECT 1 FROM unnest($2::text[]) f WHERE strpos(a.query, f) > 0)",
        )
        .bind(blocker)
        .bind(fragments)
        .bind(transitive)
        .fetch_all(pool)
        .await
        .unwrap();
        if waiting.len() >= n {
            return waiting;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let fragment = fragments.join(" | ");
    let waits: Vec<(i32, Vec<i32>, String)> = sqlx::query_as(
        "SELECT pid, pg_blocking_pids(pid), query FROM pg_stat_activity WHERE wait_event_type = 'Lock'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    panic!("fewer than {n} statements with {fragment:?} waited on backend {blocker}: {waits:?}");
}

async fn insert_world(f: &Fixture, world: &WorldName) {
    sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
        .bind(world.key())
        .execute(&f.pool)
        .await
        .unwrap();
}

async fn reached_stage(stage: &Notify) {
    tokio::time::timeout(std::time::Duration::from_secs(15), stage.notified())
        .await
        .expect("the request did not reach its expected upload stage");
}

async fn pause_reservation<T>(
    after_owner: bool,
    reached: Arc<Notify>,
    resume: Arc<Notify>,
    request: impl std::future::Future<Output = T>,
) -> T {
    if after_owner {
        partial::AFTER_OWNER_LOOKUP
            .scope((reached, resume), request)
            .await
    } else {
        partial::AFTER_UPSERT
            .scope((reached, resume), request)
            .await
    }
}

fn assert_same_completion(a: &Value, b: &Value, world: &WorldName) {
    let created = a["creationTimestamp"]
        .as_i64()
        .expect("a completion has an integer creation timestamp");
    assert!(created > 0, "{a}");
    let message = a["message"]
        .as_str()
        .expect("a completion has a deployment message");
    assert!(
        message.starts_with(&format!(
            "Your scene was deployed to World \"{}\" at parcels: 0,0!",
            world.key()
        )),
        "{a}"
    );
    assert_eq!(b["creationTimestamp"], created);
    assert_eq!(b["message"], message);
}

async fn assert_one_completion(f: &Fixture, u: &Upload, world: &WorldName) {
    assert_eq!(
        deployed_entity_ids(&f.pool, world).await,
        vec![u.entity_id.clone()]
    );
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM worlds.completed_scene_uploads WHERE entity_id = $1",
    )
    .bind(&u.entity_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    let files: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.pending_scene_files WHERE entity_id = $1")
            .bind(&u.entity_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(files, 0);
}

#[tokio::test]
async fn two_replicas_completing_one_entity_publish_it_once() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    let reached = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let busy = Arc::new(Notify::new());
    let b_upsert = Arc::new(Notify::new());
    let b_resume = Arc::new(Notify::new());
    let a_request = partial::AFTER_UPSERT.scope(
        (reached.clone(), resume.clone()),
        partial::REPLICA.scope("a", send(&f.app, &u, Batch::of(&owner, false, &[0]))),
    );
    let b_request = async {
        reached_stage(&reached).await;
        partial::ENTITY_LOCK_BUSY
            .scope(
                busy.clone(),
                partial::AFTER_UPSERT.scope(
                    (b_upsert.clone(), b_resume.clone()),
                    partial::REPLICA.scope("b", send(&f.app, &u, Batch::of(&owner, false, &[0]))),
                ),
            )
            .await
    };
    let (a, b, ()) = tokio::join!(a_request, b_request, async {
        reached_stage(&busy).await;
        assert!(
            b_upsert.notified().now_or_never().is_none(),
            "the other replica cannot stage while A holds the entity"
        );
        // Upsert committed even though the batch's session lock remains held.
        assert_eq!(pending_count(&f.pool, &u.entity_id).await, 1);
        resume.notify_one();
        // Prevent a broken implementation from hanging the test after recording a failure.
        b_resume.notify_one();
    });
    assert_eq!((a.0.as_u16(), b.0.as_u16()), (200, 200), "{} {}", a.2, b.2);
    assert_same_completion(&a.2, &b.2, &world);
    assert_one_completion(&f, &u, &world).await;
    assert!(
        b_upsert.notified().now_or_never().is_none(),
        "B replays before staging"
    );
}

#[tokio::test]
async fn a_completion_consumed_after_upsert_replays_before_reservation() {
    for after_owner in [false, true] {
        let Some(f) = fixture().await else { return };
        let (world, owner) = owned(&f).await;
        let u = upload(&world, 1);
        expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
        let reached = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        let publish = Arc::new(Notify::new());
        let (batch, received_bytes) = tokio::join!(
            partial::PUBLISH_REACHED.scope(
                publish.clone(),
                pause_reservation(
                    after_owner,
                    reached.clone(),
                    resume.clone(),
                    send(&f.app, &u, Batch::of(&owner, false, &[0])),
                )
            ),
            async {
                reached_stage(&reached).await;
                // Cleanup and ordinary publishes can still consume a pending row independently.
                completed_elsewhere(&f.pool, &u, &owner, &world).await;
                // Completion injection does not alter rate state. Anchor this assertion to
                // the seeded manifest's charge and keep the resumed batch in the same window.
                let received_bytes: i64 = sqlx::query_scalar(
                    "UPDATE worlds.partial_upload_rates SET window_started = timezone('UTC', now()) \
                     WHERE deployer = $1 RETURNING bytes",
                )
                .bind(owner.address.as_str())
                .fetch_one(&f.pool)
                .await
                .unwrap();
                resume.notify_one();
                received_bytes
            },
        );
        assert_eq!(batch.0, StatusCode::OK, "{}", batch.2);
        assert_eq!(batch.2["creationTimestamp"], 7);
        assert!(
            publish.notified().now_or_never().is_none(),
            "a consumed upload replays before publish"
        );
        let charged: i64 =
            sqlx::query_scalar("SELECT bytes FROM worlds.partial_upload_rates WHERE deployer = $1")
                .bind(owner.address.as_str())
                .fetch_one(&f.pool)
                .await
                .unwrap();
        assert_eq!(
            charged,
            received_bytes
                + if after_owner {
                    u.files[0].1.len() as i64
                } else {
                    0
                },
            "a batch that read its upload owner retains its received-byte charge; a missing owner must replay without charging"
        );
    }
}

#[tokio::test]
async fn partial_batches_complete_and_replay_with_one_pool_connection() {
    let Some(pool) = crate::db::scratch::pool(1).await else {
        return;
    };
    let f = fixture_on_pool(
        pool,
        PersonalWorldsPolicy::disabled(),
        None,
        None,
        test_settings(),
        "",
    )
    .await;
    let (world, owner) = owned(&f).await;
    // The allowance path performs wallet usage and overlap-credit SQL as well as policy reads.
    f.allowance.set(&owner.address, Some(1024 * 1024));
    let u = upload(&world, 2);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
        let done = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 200).await;
        let replay = expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 200).await;
        assert_eq!(replay, done);
        assert_one_completion(&f, &u, &world).await;
        let grantee = Wallet::random();
        grant_parcels(&f.pool, &world, &grantee.address, &["0,0"]).await;
        let mut replacement = upload(&world, 1);
        let previous: Value = serde_json::from_slice(&u.entity_bytes).unwrap();
        let mut entity: Value = serde_json::from_slice(&replacement.entity_bytes).unwrap();
        entity["timestamp"] = json!(previous["timestamp"].as_i64().unwrap() + 1);
        replacement.entity_bytes = serde_json::to_vec(&entity).unwrap();
        replacement.entity_id = hash_bytes_v1(&replacement.entity_bytes);
        // Scoped authorization and the existing scene's overlap credit use the same session.
        expect_batch(&f.app, &replacement, Batch::of(&grantee, true, &[0]), 200).await;

        let recorded = Arc::new(RecordedRevocations::default());
        f.state.add_revocation_sink(recorded.clone());
        sqlx::query("UPDATE worlds.worlds SET access_type = 'allow-list' WHERE name = $1")
            .bind(world.key()).execute(&f.pool).await.unwrap();
        let new_owner = Wallet::random();
        f.names.forget(&owner.address);
        f.names.set(&new_owner.address, world.label());
        f.market.graph.names.clear();
        f.market.graph.name_owner.clear();
        let mut transfer = upload(&world, 1);
        let mut entity: Value = serde_json::from_slice(&transfer.entity_bytes).unwrap();
        entity["timestamp"] = json!(previous["timestamp"].as_i64().unwrap() + 2);
        transfer.entity_bytes = serde_json::to_vec(&entity).unwrap();
        transfer.entity_id = hash_bytes_v1(&transfer.entity_bytes);
        expect_batch(&f.app, &transfer, Batch::of(&new_owner, true, &[0]), 200).await;
        assert!(recorded.take().contains(&super::super::Revocation::Address {
            world: world.clone(), address: owner.address.clone(),
        }), "postcommit revocation must finish before the originating response even with pool size one");

    })
    .await
    .expect("a partial batch must not check out a second connection");
}

/// A NAME source that reads the database as the nft index does: every read
/// runs a statement, on the session the caller hands it or on a pooled
/// connection. Under a one-connection pool a read that took a pooled
/// connection while the upload holds the only one would wait forever.
struct SessionNames {
    pool: PgPool,
    /// label -> holder.
    holders: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl SessionNames {
    async fn statement(
        conn: &mut sqlx::PgConnection,
    ) -> Result<(), crate::chain_index::names::NamesError> {
        sqlx::query("SELECT 1")
            .execute(conn)
            .await
            .map(|_| ())
            .map_err(|e| crate::chain_index::names::NamesError::Failed(e.to_string()))
    }

    async fn pooled(
        &self,
    ) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, crate::chain_index::names::NamesError>
    {
        self.pool
            .acquire()
            .await
            .map_err(|e| crate::chain_index::names::NamesError::Failed(e.to_string()))
    }

    fn observation() -> Option<crate::chain_index::names::Observation> {
        Some(crate::chain_index::names::Observation {
            folded_block: 1,
            folded_at_us: 1,
        })
    }

    fn owned(
        &self,
        owner: &str,
    ) -> crate::chain_index::names::Answer<Arc<Vec<crate::chain_index::names::OwnedName>>> {
        let names = self
            .holders
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, h)| h.as_str() == owner)
            .map(|(label, _)| crate::chain_index::names::OwnedName {
                name: label.clone(),
                contract_address: "0x2a187453064356c898cae034eaed119e1663acb8".into(),
                token_id: "1".into(),
                price: None,
            })
            .collect();
        crate::chain_index::names::Answer {
            value: Arc::new(names),
            observation: Self::observation(),
        }
    }

    fn holder(&self, label: &str) -> crate::chain_index::names::Answer<Option<String>> {
        crate::chain_index::names::Answer {
            value: self.holders.lock().unwrap().get(label).cloned(),
            observation: Self::observation(),
        }
    }
}

#[async_trait::async_trait]
impl crate::chain_index::names::NameAuthority for SessionNames {
    async fn owned_names(
        &self,
        owner: &str,
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<Arc<Vec<crate::chain_index::names::OwnedName>>>,
        crate::chain_index::names::NamesError,
    > {
        Self::statement(&mut *self.pooled().await?).await?;
        Ok(self.owned(owner))
    }

    async fn owned_names_on(
        &self,
        conn: &mut sqlx::PgConnection,
        owner: &str,
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<Arc<Vec<crate::chain_index::names::OwnedName>>>,
        crate::chain_index::names::NamesError,
    > {
        Self::statement(conn).await?;
        Ok(self.owned(owner))
    }

    async fn name_owner(
        &self,
        label: &str,
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<Option<String>>,
        crate::chain_index::names::NamesError,
    > {
        Self::statement(&mut *self.pooled().await?).await?;
        Ok(self.holder(label))
    }

    async fn name_owner_on(
        &self,
        conn: &mut sqlx::PgConnection,
        label: &str,
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<Option<String>>,
        crate::chain_index::names::NamesError,
    > {
        Self::statement(conn).await?;
        Ok(self.holder(label))
    }

    async fn name_owners(
        &self,
        labels: &[String],
        _: crate::chain_index::names::Purpose,
    ) -> Result<
        crate::chain_index::names::Answer<std::collections::HashMap<String, Option<String>>>,
        crate::chain_index::names::NamesError,
    > {
        Self::statement(&mut *self.pooled().await?).await?;
        Ok(crate::chain_index::names::Answer {
            value: labels
                .iter()
                .map(|l| (l.clone(), self.holder(l).value))
                .collect(),
            observation: Self::observation(),
        })
    }

    async fn still_current(
        &self,
        _: &crate::chain_index::names::Observation,
        _: crate::chain_index::names::Purpose,
    ) -> Result<bool, crate::chain_index::names::NamesError> {
        Ok(true)
    }

    fn observes(&self) -> bool {
        true
    }
}

/// The index-backed NAME reads a partial publish makes (the owner's
/// authority, the held list its storage allowance counts, a scoped
/// deployer's owner) run on the upload's own session: with one pooled
/// connection, which the upload holds, every batch still completes.
#[tokio::test]
async fn partial_batches_read_indexed_names_on_the_upload_session() {
    let Some(pool) = crate::db::scratch::pool(1).await else {
        return;
    };
    let names = Arc::new(SessionNames {
        pool: pool.clone(),
        holders: Default::default(),
    });
    let f = fixture_with_names(
        pool,
        PersonalWorldsPolicy::disabled(),
        None,
        None,
        test_settings(),
        "",
        Some(names.clone()),
    )
    .await;
    let (world, owner) = (world_name(), Wallet::random());
    names.holders.lock().unwrap().insert(
        world.label().to_string(),
        owner.address.as_str().to_string(),
    );
    // A limited allowance makes the publish count the owner's held NAMEs.
    f.allowance.set(&owner.address, Some(1024 * 1024));
    let u = upload(&world, 2);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
        expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 200).await;
        assert_one_completion(&f, &u, &world).await;
        // A scoped grantee's publish reads the world's owner on the session.
        let grantee = Wallet::random();
        grant_parcels(&f.pool, &world, &grantee.address, &["0,0"]).await;
        let mut replacement = upload(&world, 1);
        let previous: Value = serde_json::from_slice(&u.entity_bytes).unwrap();
        let mut entity: Value = serde_json::from_slice(&replacement.entity_bytes).unwrap();
        entity["timestamp"] = json!(previous["timestamp"].as_i64().unwrap() + 1);
        replacement.entity_bytes = serde_json::to_vec(&entity).unwrap();
        replacement.entity_id = hash_bytes_v1(&replacement.entity_bytes);
        expect_batch(&f.app, &replacement, Batch::of(&grantee, true, &[0]), 200).await;
    })
    .await
    .expect("an indexed NAME read must not check out a second connection");
}

#[tokio::test]
async fn a_reservation_disappearance_without_a_receipt_is_refused() {
    reservation_disappearance(DisappearedUpload::NoReceipt).await;
}

#[tokio::test]
async fn a_reservation_disappearance_with_an_expired_receipt_is_refused() {
    reservation_disappearance(DisappearedUpload::Expired).await;
}

#[tokio::test]
async fn a_reservation_disappearance_with_another_signers_receipt_is_refused() {
    reservation_disappearance(DisappearedUpload::OtherSigners).await;
}

enum DisappearedUpload {
    NoReceipt,
    Expired,
    OtherSigners,
}

/// Remove the pending row at the reservation boundary, with no live publication to replay.
async fn reservation_disappearance(outcome: DisappearedUpload) {
    for after_owner in [false, true] {
        let Some(f) = fixture().await else { return };
        let (world, owner) = owned(&f).await;
        let u = upload(&world, 1);
        expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
        let reached = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        let ((status, _, body), ()) = tokio::join!(
            pause_reservation(
                after_owner,
                reached.clone(),
                resume.clone(),
                send(&f.app, &u, Batch::of(&owner, false, &[0]))
            ),
            async {
                reached_stage(&reached).await;
                if !matches!(outcome, DisappearedUpload::NoReceipt) {
                    let other = Wallet::random();
                    let signer = if matches!(outcome, DisappearedUpload::OtherSigners) {
                        &other
                    } else {
                        &owner
                    };
                    completed_elsewhere(&f.pool, &u, signer, &world).await;
                    if matches!(outcome, DisappearedUpload::Expired) {
                        sqlx::query("UPDATE worlds.completed_scene_uploads SET completed_at = completed_at - interval '2 days' WHERE entity_id = $1")
                        .bind(&u.entity_id).execute(&f.pool).await.unwrap();
                    }
                } else {
                    sqlx::query("DELETE FROM worlds.pending_scenes WHERE entity_id = $1")
                        .bind(&u.entity_id)
                        .execute(&f.pool)
                        .await
                        .unwrap();
                }
                resume.notify_one();
            },
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["message"],
            "Upload no longer exists; resend its manifest."
        );
        assert!(body.get("creationTimestamp").is_none(), "{body}");
        assert!(deployed_entity_ids(&f.pool, &world).await.is_empty());
        assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    }
}

#[tokio::test]
async fn a_resume_landing_after_another_replica_completed_replays_the_receipt() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;

    let mut held = f.pool.begin().await.unwrap();
    let key = format!("worlds-partial-deployer:{}", owner.address.as_str());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = backend_pid(&mut held).await;
    let racer = async {
        blocked_by(&f.pool, holder, "pg_advisory_xact_lock", 1).await;
        completed_elsewhere(&f.pool, &u, &owner, &world).await;
        held.commit().await.unwrap();
    };
    let ((status, _, body), ()) =
        tokio::join!(send(&f.app, &u, Batch::of(&owner, false, &[0])), racer);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["creationTimestamp"], 7);
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
}

#[tokio::test]
async fn a_grantee_resuming_after_the_owner_completed_never_gets_the_receipt() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[]), 202).await;
    let grantee = Wallet::random();
    grant_parcels(&f.pool, &world, &grantee.address, &["0,0"]).await;

    let mut held = f.pool.begin().await.unwrap();
    let key = format!("worlds-partial-deployer:{}", grantee.address.as_str());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = backend_pid(&mut held).await;
    let racer = async {
        blocked_by(&f.pool, holder, "pg_advisory_xact_lock", 1).await;
        completed_elsewhere(&f.pool, &u, &owner, &world).await;
        held.commit().await.unwrap();
    };
    let ((status, _, body), ()) =
        tokio::join!(send(&f.app, &u, Batch::of(&grantee, true, &[0])), racer);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "This upload expired. Create a new entity with a fresh timestamp."
    );
    assert!(body.get("creationTimestamp").is_none(), "{body}");
}

/// Another replica finished `u`: its pending row is gone and `owner` holds the receipt with creation timestamp 7.
async fn completed_elsewhere(pool: &PgPool, u: &Upload, owner: &Wallet, world: &WorldName) {
    sqlx::query("DELETE FROM worlds.pending_scenes WHERE entity_id = $1")
        .bind(&u.entity_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO worlds.completed_scene_uploads \
           (entity_id, deployer, world_name, parcels, creation_timestamp, completed_at) \
         VALUES ($1, $2, $3, '{}', 7, timezone('UTC', now()))",
    )
    .bind(&u.entity_id)
    .bind(owner.address.as_str())
    .bind(world.key())
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn an_upload_expiring_while_it_completes_is_reclaimed_by_a_concurrent_cleanup() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    insert_world(&f, &world).await;
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    let _cleanup = CLEANUP.lock().await;

    // The completing batch holds the shared store lock while it waits on the world row.
    let mut held = f.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM worlds.worlds WHERE name = $1 FOR UPDATE")
        .bind(world.key())
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = backend_pid(&mut held).await;
    let racer = async {
        blocked_by(&f.pool, holder, "SELECT owner FROM worlds.worlds", 1).await;
        age_upload(&f, &u, std::time::Duration::from_secs(2 * 3600)).await;
        let (report, ()) = tokio::join!(partial::delete_expired_uploads(&f.state), async {
            trying_exclusive(&f.pool).await;
            held.commit().await.unwrap();
        });
        report
    };
    let ((status, _, body), report) =
        tokio::join!(send(&f.app, &u, Batch::of(&owner, false, &[1])), racer);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "This upload expired. Create a new entity with a fresh timestamp."
    );
    let removed = report.removed + reclaim_until_gone(&f, &[&u.entity_id]).await;
    assert!(removed >= 1, "{report:?}");
    assert!(deployed_entity_ids(&f.pool, &world).await.is_empty());
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    for key in [&u.entity_id, &u.files[0].0, &u.files[1].0] {
        assert!(!f.storage.exist(key).await.unwrap(), "{key} is reclaimed");
    }
}

#[tokio::test]
async fn the_cleanup_keeps_a_file_a_row_names_once_its_run_began() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 202).await;
    let _cleanup = CLEANUP.lock().await;
    age_upload(&f, &u, std::time::Duration::from_secs(2 * 3600)).await;

    let mut held = f.pool.begin().await.unwrap();
    catalyst_storage::gc::lock_store_shared(&mut held)
        .await
        .unwrap();
    let (report, ()) = tokio::join!(partial::delete_expired_uploads(&f.state), async {
        trying_exclusive(&f.pool).await;
        // A content-tree reference: only those keep this tree's copy.
        sqlx::query(
            "INSERT INTO content.snapshots (hash, init_timestamp, end_timestamp, replaced_hashes, \
             number_of_entities, generation_time) \
             VALUES ($1, 'epoch', 'epoch'::timestamp + make_interval(secs => $2), '{}', 0, now())",
        )
        .bind(&u.files[0].0)
        .bind(rand_secs())
        .execute(&f.pool)
        .await
        .unwrap();
        held.commit().await.unwrap();
    });
    let removed = report.removed + reclaim_until_gone(&f, &[&u.entity_id]).await;
    assert!(removed >= 1, "{report:?}");
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 0);
    assert!(
        f.storage.exist(&u.files[0].0).await.unwrap(),
        "the upload row committed while the cleanup waited names it"
    );
    assert!(!f.storage.exist(&u.entity_id).await.unwrap());
    sqlx::query("DELETE FROM content.snapshots WHERE hash = $1")
        .bind(&u.files[0].0)
        .execute(&f.pool)
        .await
        .unwrap();
}

/// Seconds that give a test's snapshot row a period no other test's shares.
fn rand_secs() -> f64 {
    let b = uuid::Uuid::new_v4().into_bytes();
    f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[tokio::test]
async fn cancelling_a_batch_keeps_committed_staging_resumable() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    let reached = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let mut request = Box::pin(partial::AFTER_UPSERT.scope(
        (reached.clone(), resume),
        send(&f.app, &u, Batch::of(&owner, true, &[])),
    ));
    tokio::select! {
        _ = reached.notified() => {},
        response = &mut request => panic!("batch escaped pause: {}", response.2),
    }
    // A separate session sees the committed row while the request still owns its entity session.
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 1);
    drop(request);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 200).await;
    })
    .await
    .expect("cancellation must close its locked session");
    assert_one_completion(&f, &u, &world).await;
}

#[tokio::test]
async fn a_paused_entity_does_not_block_another_entity() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    let (other_world, other_owner) = owned(&f).await;
    let other = upload(&other_world, 1);
    let reached = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let (first, ()) = tokio::join!(
        partial::AFTER_UPSERT.scope(
            (reached.clone(), resume.clone()),
            send(&f.app, &u, Batch::of(&owner, true, &[]))
        ),
        async {
            reached_stage(&reached).await;
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                expect_batch(&f.app, &other, Batch::of(&other_owner, true, &[0]), 200),
            )
            .await
            .expect("entity locks must not serialize different entities");
            resume.notify_one();
        },
    );
    assert_eq!(first.0, StatusCode::ACCEPTED, "{}", first.2);
}

#[tokio::test]
async fn a_blob_failure_keeps_committed_reservations_resumable() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 1);
    let scratch = f.storage.scratch_dir();
    tokio::fs::create_dir_all(&scratch).await.unwrap();
    let manifest = scratch.join("failed-batch-manifest");
    tokio::fs::write(&manifest, &u.entity_bytes).await.unwrap();
    let files = [
        catalyst_storage::upload_spool::SpooledFile {
            name: u.entity_id.clone(),
            hash: u.entity_id.clone(),
            hash_v0: None,
            len: u.entity_bytes.len(),
            path: manifest.clone(),
        },
        catalyst_storage::upload_spool::SpooledFile {
            name: u.files[0].0.clone(),
            hash: u.files[0].0.clone(),
            hash_v0: None,
            len: u.files[0].1.len(),
            path: scratch.join("missing-batch-content"),
        },
    ];
    let chain = serde_json::to_value(owner.chain(&u.entity_id).await).unwrap();
    let response = partial::stage(
        &f.state,
        &HeaderMap::new(),
        &u.entity_id,
        &chain,
        &owner.address,
        &files,
        chrono::Utc::now().timestamp_millis(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(pending_count(&f.pool, &u.entity_id).await, 1);
    let charged: i64 =
        sqlx::query_scalar("SELECT reserved_bytes FROM worlds.pending_scenes WHERE entity_id = $1")
            .bind(&u.entity_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert!(
        charged >= u.files[0].1.len() as i64,
        "reservation committed before the blob failed"
    );
    expect_batch(&f.app, &u, Batch::of(&owner, true, &[0]), 200).await;
    assert_one_completion(&f, &u, &world).await;
    tokio::fs::remove_file(manifest).await.unwrap();
}

#[tokio::test]
async fn cancelling_after_stored_progress_keeps_its_manifest_and_files() {
    let Some(f) = fixture().await else { return };
    let (world, owner) = owned(&f).await;
    let u = upload(&world, 2);
    let reached = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let mut request = Box::pin(partial::AFTER_STORED.scope(
        (reached.clone(), resume),
        send(&f.app, &u, Batch::of(&owner, true, &[0])),
    ));
    tokio::select! {
        _ = reached.notified() => {},
        response = &mut request => panic!("batch escaped pause: {}", response.2),
    }
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM worlds.pending_scene_files WHERE entity_id = $1 AND stored",
    )
    .bind(&u.entity_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        stored, 2,
        "manifest and first content receipt committed before cancellation"
    );
    drop(request);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        expect_batch(&f.app, &u, Batch::of(&owner, false, &[1]), 200),
    )
    .await
    .expect("stored progress must survive request cancellation");
    assert_one_completion(&f, &u, &world).await;
}

#[tokio::test]
async fn ordinary_validation_does_not_pin_the_pool_during_allowance_lookup() {
    struct PausedAllowance {
        reached: Arc<Notify>,
        resume: Arc<Notify>,
        waited: std::sync::atomic::AtomicBool,
    }
    #[async_trait::async_trait]
    impl super::super::quota::SpaceAllowance for PausedAllowance {
        async fn allowance_bytes(&self, _: &Address) -> Result<i64, String> {
            if !self.waited.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.reached.notify_one();
                self.resume.notified().await;
            }
            Ok(i64::MAX)
        }
    }
    let Some(pool) = crate::db::scratch::pool(1).await else {
        return;
    };
    let mut f = fixture_on_pool(
        pool,
        PersonalWorldsPolicy::disabled(),
        None,
        None,
        test_settings(),
        "",
    )
    .await;
    let (world, owner) = owned(&f).await;
    let reached = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    f.state = Arc::new(
        CoreState::new(
            f.pool.clone(),
            f.storage.clone(),
            f.state.policy.clone(),
            test_settings(),
            None,
        )
        .with_allowance(Arc::new(PausedAllowance {
            reached: reached.clone(),
            resume: resume.clone(),
            waited: std::sync::atomic::AtomicBool::new(false),
        })),
    );
    f.app = router(f.state.clone());
    let entity = deployment(&owner, &world, "Ordinary", "0,0", &["0,0"]).await;
    tokio::join!(post_entity(&f.app, &entity, 200), async {
        reached_stage(&reached).await;
        let conn = tokio::time::timeout(std::time::Duration::from_secs(5), f.pool.acquire())
            .await
            .expect("ordinary external validation must leave pool capacity available")
            .unwrap();
        drop(conn);
        resume.notify_one();
    });
}

#[tokio::test]
async fn shared_state_bounds_partial_session_owners_by_pool_and_upload_capacity() {
    for (upload_limit, owners) in [(40, 2), (1, 1)] {
        let Some(pool) = crate::db::scratch::pool(8).await else {
            return;
        };
        let mut settings = test_settings();
        settings.upload_limits.max_concurrent_uploads = upload_limit;
        let f = fixture_on_pool(
            pool,
            PersonalWorldsPolicy::disabled(),
            None,
            None,
            settings,
            "",
        )
        .await;
        let mut held = Vec::new();
        for _ in 0..owners {
            held.push(
                f.state
                    .partial_sessions
                    .clone()
                    .acquire_owned()
                    .await
                    .unwrap(),
            );
        }
        let waiting = f.state.partial_sessions.clone().acquire_owned();
        tokio::pin!(waiting);
        assert!(
            futures::poll!(&mut waiting).is_pending(),
            "an extra session owner must queue"
        );
        drop(held.pop());
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("releasing a session owner must wake its successor")
            .unwrap();
        drop(next);
    }
}
