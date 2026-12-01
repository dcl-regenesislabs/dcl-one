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
    // A wearable with provenance is not a scene: not queued.
    let wearable = id("bafywearable");
    deployment(&pool, "wearable", &wearable, None).await;
    local(&pool, &wearable, false).await;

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
            content: 1,
            worlds: 1
        }
    );
    let mut expected = vec![
        (scene, "content".to_string(), "queued".to_string()),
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

fn worker(pool: &PgPool, origin: &str) -> Worker {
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
        invoker: lambda::Invoker::new(function, credentials)
            .unwrap()
            .with_origin(origin.to_string()),
        content_url: "https://node.example.org/content".into(),
        worlds_url: "https://node.example.org/worlds-content-server".into(),
        wake: Notify::new(),
        send_gap: Duration::ZERO,
        pause: Mutex::new(Pause::default()),
    }
}

async fn row(pool: &PgPool, entity_id: &str) -> (String, i32, Option<String>) {
    sqlx::query_as("SELECT status, attempts, last_error FROM ops.abgen_conversion WHERE entity_id = $1")
        .bind(entity_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn queue(pool: &PgPool, entity_id: &str, kind: &str) {
    sqlx::query("INSERT INTO ops.abgen_conversion (entity_id, kind) VALUES ($1, $2)")
        .bind(entity_id)
        .bind(kind)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_row_is_claimed_once_retried_with_a_delay_then_ends() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let worker = worker(&pool, "http://127.0.0.1:1");
    let entity = id("bafyqueue");
    queue(&pool, &entity, "content").await;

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
    assert_eq!(state, Some("queued"));
    assert_eq!(
        row(&pool, &entity).await,
        ("queued".into(), 1, Some("status 503: busy".into()))
    );
    assert!(worker.claim().await.unwrap().is_none(), "the retry is not due yet");

    // A refused configuration gives the claim back due, its attempt uncounted.
    sqlx::query("UPDATE ops.abgen_conversion SET next_attempt_at = timezone('UTC', now())")
        .execute(&pool)
        .await
        .unwrap();
    let claimed = worker.claim().await.unwrap().unwrap();
    assert_eq!(claimed.attempts, 2);
    worker.release(&claimed, "status 403").await.unwrap();
    assert_eq!(
        row(&pool, &entity).await,
        ("queued".into(), 1, Some("status 403".into()))
    );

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
    assert_eq!(state, Some("failed"));
    assert_eq!(row(&pool, &entity).await.0, "failed");

    // 202 is sent.
    let sent = id("bafysent");
    queue(&pool, &sent, "world").await;
    let claimed = worker.claim().await.unwrap().unwrap();
    assert_eq!(claimed.kind, "world");
    assert_eq!(
        worker.finish(&claimed, &Outcome::Sent).await.unwrap(),
        Some("sent")
    );
    assert_eq!(row(&pool, &sent).await, ("sent".into(), 1, None));
}

#[tokio::test]
async fn an_expired_claim_is_claimed_again_and_a_stale_finish_writes_nothing() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let worker = worker(&pool, "http://127.0.0.1:1");
    let entity = id("bafyexpired");
    queue(&pool, &entity, "content").await;
    let first = worker.claim().await.unwrap().unwrap();
    assert_eq!(first.attempts, 1);

    // The lease ran out: the next claim takes the row and counts again.
    sqlx::query("UPDATE ops.abgen_conversion SET next_attempt_at = timezone('UTC', now()) - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let second = worker.claim().await.unwrap().unwrap();
    assert_eq!(second.attempts, 2);

    // The first worker's late outcome is fenced out.
    assert_eq!(worker.finish(&first, &Outcome::Sent).await.unwrap(), None);
    assert_eq!(row(&pool, &entity).await, ("sending".into(), 2, None));
    assert_eq!(
        worker.finish(&second, &Outcome::Sent).await.unwrap(),
        Some("sent")
    );
}

#[tokio::test]
async fn a_202_ends_sent_and_resets_the_pause() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let fake = lambda::fake::Fake::start(202).await;
    let worker = worker(&pool, &fake.origin);
    worker.pause.lock().delay = PAUSE_BASE;
    let entity = id("bafyok");
    queue(&pool, &entity, "content").await;
    worker.send_due(&CancellationToken::new()).await.unwrap();
    assert_eq!(row(&pool, &entity).await, ("sent".into(), 1, None));
    assert_eq!(fake.hits(), 1);
    assert!(worker.pause.lock().delay.is_zero());
}

#[tokio::test]
async fn a_403_leaves_the_row_queued_and_pauses_sending() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let fake = lambda::fake::Fake::start(403).await;
    let worker = worker(&pool, &fake.origin);
    let (first, second) = (id("bafyblocked"), id("bafyblocked"));
    queue(&pool, &first, "content").await;
    queue(&pool, &second, "content").await;
    worker.send_due(&CancellationToken::new()).await.unwrap();
    assert_eq!(fake.hits(), 1, "the pass ends at the first blocked send");
    for entity in [&first, &second] {
        let (status, attempts, error) = row(&pool, entity).await;
        assert_eq!((status.as_str(), attempts), ("queued", 0), "{entity}");
        if let Some(error) = error {
            assert_eq!(error, "status 403: AccessDeniedException");
            assert!(!error.contains(lambda::fake::BODY));
        }
    }
    assert_eq!(worker.pause.lock().delay, PAUSE_BASE);
    assert!(worker.pause.lock().until.is_some());

    // Paused: nothing is sent, and the next pause is twice as long.
    worker.send_due(&CancellationToken::new()).await.unwrap();
    assert_eq!(fake.hits(), 1);
    worker.pause.lock().until = None;
    worker.send_due(&CancellationToken::new()).await.unwrap();
    assert_eq!(fake.hits(), 2);
    assert_eq!(worker.pause.lock().delay, PAUSE_BASE * 2);
}

#[tokio::test]
async fn a_500_ends_the_pass_with_the_row_queued_for_later() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let fake = lambda::fake::Fake::start(500).await;
    let worker = worker(&pool, &fake.origin);
    let (first, second) = (id("bafyretry"), id("bafyretry"));
    queue(&pool, &first, "content").await;
    queue(&pool, &second, "content").await;
    worker.send_due(&CancellationToken::new()).await.unwrap();
    assert_eq!(fake.hits(), 1, "an unreachable function costs one send a pass");
    let later: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ops.abgen_conversion \
         WHERE status = 'queued' AND attempts = 1 AND next_attempt_at > timezone('UTC', now())",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(later, 1);
}

#[tokio::test]
async fn a_400_fails_the_entity_without_its_body_and_the_attempts_spent_fail_unsent() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let fake = lambda::fake::Fake::start(400).await;
    let worker = worker(&pool, &fake.origin);
    let refused = id("bafyrefused");
    queue(&pool, &refused, "content").await;
    worker.send_due(&CancellationToken::new()).await.unwrap();
    assert_eq!(
        row(&pool, &refused).await,
        (
            "failed".into(),
            1,
            Some("status 400: AccessDeniedException".into())
        )
    );
    assert_eq!(fake.hits(), 1);

    // A claim past the attempt bound ends the row without a send.
    let spent = id("bafyspent");
    queue(&pool, &spent, "content").await;
    sqlx::query("UPDATE ops.abgen_conversion SET attempts = $2 WHERE entity_id = $1")
        .bind(&spent)
        .bind(MAX_ATTEMPTS)
        .execute(&pool)
        .await
        .unwrap();
    worker.send_due(&CancellationToken::new()).await.unwrap();
    assert_eq!(row(&pool, &spent).await.0, "failed");
    assert_eq!(fake.hits(), 1, "no send for the spent row");
}

async fn set_status(pool: &PgPool, entity_id: &str, status: &str) {
    sqlx::query("UPDATE ops.abgen_conversion SET status = $2 WHERE entity_id = $1")
        .bind(entity_id)
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_sweep_deletes_only_terminal_rows_of_inactive_entities() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    // An overwritten Genesis scene and a tombstoned one: inactive.
    let newer = deployment(&pool, "scene", &id("bafynewer"), None).await;
    let overwritten = id("bafyoverwritten");
    deployment(&pool, "scene", &overwritten, Some(newer)).await;
    local(&pool, &overwritten, false).await;
    let unpublished = id("bafyunpublished");
    deployment(&pool, "scene", &unpublished, None).await;
    local(&pool, &unpublished, true).await;
    // An active Genesis scene.
    let active = id("bafyactive");
    deployment(&pool, "scene", &active, None).await;
    local(&pool, &active, false).await;
    // A removed world scene and one mirrored over.
    let removed = id("bafyremoved");
    let mirrored = id("bafymirrored");
    world_scene(&pool, &(id("mirror-") + ".dcl.eth"), &mirrored, Some("https://up.example")).await;
    // An inactive entity whose row is still open.
    let open = id("bafyopen");
    deployment(&pool, "scene", &open, Some(newer)).await;
    local(&pool, &open, false).await;

    for (entity, kind, status) in [
        (&overwritten, "content", "sent"),
        (&unpublished, "content", "failed"),
        (&active, "content", "sent"),
        (&removed, "world", "sent"),
        (&mirrored, "world", "sent"),
        (&open, "content", "queued"),
    ] {
        queue(&pool, entity, kind).await;
        set_status(&pool, entity, status).await;
    }

    assert_eq!(sweep(&pool, 100).await.unwrap(), 4);
    let mut expected = vec![
        (active.clone(), "content".to_string(), "sent".to_string()),
        (open, "content".to_string(), "queued".to_string()),
    ];
    expected.sort();
    assert_eq!(queued(&pool).await, expected);

    // The active scene keeps its row and is not queued again.
    assert_eq!(reconcile(&pool, 100).await.unwrap(), Reconciled::default());
    assert_eq!(sweep(&pool, 100).await.unwrap(), 0);
}

#[test]
fn only_a_notice_of_a_local_kind_wakes_the_job() {
    for wakes_it in ["scene:bafy", "world:name.dcl.eth"] {
        assert!(wakes(wakes_it), "{wakes_it}");
    }
    for ignored in ["profile:bafy", "wearable:bafy", "emote:bafy", "store:bafy", "bafy", ""] {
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
