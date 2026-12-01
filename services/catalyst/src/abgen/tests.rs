//! The conversion queue's reconcile and state changes. The database tests run
//! on a database of their own (`db::scratch::isolated_pool`, skipped without
//! `CATALYST_TEST_DATABASE_URL`): the reconcile reads whole tables.

use sqlx::PgPool;

use super::*;

fn id(prefix: &str) -> String {
    format!("{prefix}{}", uuid::Uuid::new_v4().simple())
}

/// A deployment row of `entity_type`; `deleter` is the row that overwrote it.
async fn deployment(pool: &PgPool, entity_type: &str, entity_id: &str, deleter: Option<i32>) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, \
         entity_timestamp, entity_pointers, local_timestamp, auth_chain, deleter_deployment) \
         VALUES ('0xabc', 'v3', $1, $2, timezone('UTC', now()), ARRAY[$2], \
                 timezone('UTC', now()), '[]'::json, $3) RETURNING id",
    )
    .bind(entity_type)
    .bind(entity_id)
    .bind(deleter)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// This node's provenance row for a deployment; `tombstoned` marks an unpublish.
async fn local(pool: &PgPool, entity_id: &str, tombstoned: bool) {
    sqlx::query(
        "INSERT INTO content.local_entities (entity_id, signer, tombstoned_at) \
         VALUES ($1, '0xabc', CASE WHEN $2 THEN timezone('UTC', now()) END)",
    )
    .bind(entity_id)
    .bind(tombstoned)
    .execute(pool)
    .await
    .unwrap();
}

async fn world_scene(pool: &PgPool, world: &str, entity_id: &str, mirror_source: Option<&str>) {
    sqlx::query(
        "INSERT INTO worlds.worlds (name, mirror_source) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(world)
    .bind(mirror_source)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, \
         deployer, parcels, size, mirror_source) \
         VALUES ($1, $2, '[]', '{}', 'owner', ARRAY['0,0'], 1, $3)",
    )
    .bind(world)
    .bind(entity_id)
    .bind(mirror_source)
    .execute(pool)
    .await
    .unwrap();
}

async fn queued(pool: &PgPool) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT entity_id, kind, status FROM ops.abgen_conversion ORDER BY entity_id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_reconcile_queues_only_active_local_entities_once() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let scene = id("bafyscene");
    deployment(&pool, "scene", &scene, None).await;
    local(&pool, &scene, false).await;
    let wearable = id("bafywearable");
    deployment(&pool, "wearable", &wearable, None).await;
    local(&pool, &wearable, false).await;
    let emote = id("bafyemote");
    deployment(&pool, "emote", &emote, None).await;
    local(&pool, &emote, false).await;

    // Never queued: synced from a peer (no provenance row), a profile this
    // node accepted, a local scene a newer deployment overwrote, and one
    // that was unpublished.
    deployment(&pool, "scene", &id("bafysynced"), None).await;
    let profile = id("bafyprofile");
    deployment(&pool, "profile", &profile, None).await;
    local(&pool, &profile, false).await;
    let newer = deployment(&pool, "scene", &id("bafynewer"), None).await;
    let overwritten = id("bafyoverwritten");
    deployment(&pool, "scene", &overwritten, Some(newer)).await;
    local(&pool, &overwritten, false).await;
    let unpublished = id("bafyunpublished");
    deployment(&pool, "scene", &unpublished, None).await;
    local(&pool, &unpublished, true).await;

    let world = id("local-") + ".dcl.eth";
    let world_entity = id("bafyworld");
    world_scene(&pool, &world, &world_entity, None).await;
    let mirrored_world = id("mirror-") + ".dcl.eth";
    world_scene(&pool, &mirrored_world, &id("bafymirrored"), Some("https://up.example")).await;

    let first = reconcile(&pool, 100).await.unwrap();
    assert_eq!(
        first,
        Reconciled {
            content: 3,
            worlds: 1
        }
    );
    let mut expected = vec![
        (scene, "content".to_string(), "queued".to_string()),
        (wearable, "content".to_string(), "queued".to_string()),
        (emote, "content".to_string(), "queued".to_string()),
        (world_entity, "world".to_string(), "queued".to_string()),
    ];
    expected.sort();
    assert_eq!(queued(&pool).await, expected);

    // A second pass inserts nothing, and an entity already sent or failed is
    // not queued again.
    assert_eq!(reconcile(&pool, 100).await.unwrap(), Reconciled::default());
    sqlx::query("UPDATE ops.abgen_conversion SET status = 'sent' WHERE kind = 'content'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(reconcile(&pool, 100).await.unwrap(), Reconciled::default());
}

#[tokio::test]
async fn a_pass_queues_at_most_its_bound() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    for _ in 0..3 {
        let scene = id("bafybound");
        deployment(&pool, "scene", &scene, None).await;
        local(&pool, &scene, false).await;
    }
    assert_eq!(
        reconcile(&pool, 2).await.unwrap(),
        Reconciled {
            content: 2,
            worlds: 0
        }
    );
    assert_eq!(
        reconcile(&pool, 2).await.unwrap(),
        Reconciled {
            content: 1,
            worlds: 0
        }
    );
    assert_eq!(reconcile(&pool, 2).await.unwrap(), Reconciled::default());
}

fn worker(pool: &PgPool) -> Worker {
    let function =
        lambda::FunctionArn::parse("arn:aws:lambda:us-east-1:000000000000:function:example")
            .unwrap();
    let credentials = lambda::CredentialSource::Static(lambda::Credentials::new(
        "AKIDEXAMPLE".into(),
        "secret-example".into(),
        None,
    ));
    Worker {
        pool: pool.clone(),
        invoker: lambda::Invoker::new(function, credentials).unwrap(),
        content_url: "https://node.example.org/content".into(),
        worlds_url: "https://node.example.org/worlds-content-server".into(),
        wake: Notify::new(),
    }
}

async fn row(pool: &PgPool, entity_id: &str) -> (String, i32, Option<String>) {
    sqlx::query_as("SELECT status, attempts, last_error FROM ops.abgen_conversion WHERE entity_id = $1")
        .bind(entity_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_row_is_claimed_once_retried_with_a_delay_then_sent_or_failed() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let worker = worker(&pool);
    let entity = id("bafyqueue");
    sqlx::query("INSERT INTO ops.abgen_conversion (entity_id, kind) VALUES ($1, 'content')")
        .bind(&entity)
        .execute(&pool)
        .await
        .unwrap();

    let claimed = worker.claim().await.unwrap().unwrap();
    assert_eq!((claimed.entity_id.as_str(), claimed.attempts), (entity.as_str(), 1));
    assert_eq!(row(&pool, &entity).await.0, "sending");
    assert!(
        worker.claim().await.unwrap().is_none(),
        "a claimed row is not claimed again within its lease"
    );

    // A retryable answer queues it again after a delay.
    let state = worker
        .finish(&claimed, &Outcome::Retry("status 503: busy".into()))
        .await
        .unwrap();
    assert_eq!(state, "queued");
    assert_eq!(
        row(&pool, &entity).await,
        ("queued".into(), 1, Some("status 503: busy".into()))
    );
    assert!(worker.claim().await.unwrap().is_none(), "the retry is not due yet");

    // A shutdown gives the claim back due, its attempt uncounted.
    sqlx::query("UPDATE ops.abgen_conversion SET next_attempt_at = timezone('UTC', now())")
        .execute(&pool)
        .await
        .unwrap();
    let claimed = worker.claim().await.unwrap().unwrap();
    assert_eq!(claimed.attempts, 2);
    worker.release(&claimed).await.unwrap();
    assert_eq!(row(&pool, &entity).await.0, "queued");
    assert_eq!(row(&pool, &entity).await.1, 1);

    // The attempts spent, a retryable answer ends the row.
    let last = Claimed {
        entity_id: entity.clone(),
        kind: "content".into(),
        attempts: MAX_ATTEMPTS,
    };
    sqlx::query(
        "UPDATE ops.abgen_conversion SET status = 'sending', attempts = $2 WHERE entity_id = $1",
    )
    .bind(&entity)
    .bind(MAX_ATTEMPTS)
    .execute(&pool)
    .await
    .unwrap();
    let state = worker
        .finish(&last, &Outcome::Retry("status 429: slow".into()))
        .await
        .unwrap();
    assert_eq!(state, "failed");
    assert_eq!(row(&pool, &entity).await.0, "failed");

    // 202 is sent; any other final answer keeps its body.
    let sent = id("bafysent");
    sqlx::query("INSERT INTO ops.abgen_conversion (entity_id, kind) VALUES ($1, 'world')")
        .bind(&sent)
        .execute(&pool)
        .await
        .unwrap();
    let claimed = worker.claim().await.unwrap().unwrap();
    assert_eq!(claimed.kind, "world");
    assert_eq!(worker.finish(&claimed, &Outcome::Sent).await.unwrap(), "sent");
    assert_eq!(row(&pool, &sent).await, ("sent".into(), 1, None));
}

#[test]
fn only_a_notice_of_a_local_kind_wakes_the_job() {
    for wakes_it in ["scene:bafy", "wearable:bafy", "emote:bafy", "world:name.dcl.eth"] {
        assert!(wakes(wakes_it), "{wakes_it}");
    }
    for ignored in ["profile:bafy", "store:bafy", "outfits:bafy", "bafy", ""] {
        assert!(!wakes(ignored), "{ignored}");
    }
}

#[test]
fn the_retry_delay_doubles_to_its_cap() {
    let secs: Vec<u64> = (1..=9).map(|n| retry_delay(n).as_secs()).collect();
    assert_eq!(secs, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
}

#[test]
fn a_kept_answer_is_cut_on_a_character_boundary() {
    let long = "é".repeat(ERROR_TEXT_CAP);
    let cut = capped(&long);
    assert!(cut.len() <= ERROR_TEXT_CAP && long.starts_with(&cut));
}
