//! Real database replay authority checks with independent connection pools.
use crate::{db, gate};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use catalyst::{
    comms::gatekeeper::message_router,
    shared::{
        livekit::LiveKit,
        message_router as contract,
        signed_replay::{self, Authority, Refusal},
    },
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::sync::Arc;
use tower::ServiceExt;

const KEY: [u8; 32] = [73; 32];
const ROUTER_SCOPE: &str = "message-router-token-v1";
const PULSE_SCOPE: &str = "pulse-room-authority-v1";

async fn independent(pool: &PgPool) -> PgPool {
    PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}

fn app(pool: &PgPool, configured: bool) -> Router {
    message_router::router(Some(Arc::new(
        message_router::MessageRouterAuthority::new(
            &URL_SAFE_NO_PAD.encode(KEY),
            "router-test",
            "private-messages",
            LiveKit {
                api_key: "test-api".into(),
                api_secret: "test-livekit-secret".into(),
                client_url: "wss://livekit.example.test".into(),
                api_url: "https://livekit.example.test".into(),
                configured,
            },
            pool.clone(),
        )
        .unwrap(),
    )))
}

fn request(timestamp: u64, nonce: [u8; 16], tampered: bool) -> Request<Body> {
    let timestamp = timestamp.to_string();
    let nonce = contract::nonce(nonce);
    let body = br#"{"replica":0}"#;
    Request::post(contract::TOKEN_PATH)
        .header(contract::HEADER_TIMESTAMP, &timestamp)
        .header(contract::HEADER_NONCE, &nonce)
        .header(
            contract::HEADER_SIGNATURE,
            contract::sign(&KEY, &timestamp, &nonce, body),
        )
        .body(Body::from(if tampered {
            br#"{"replica":1}"#.to_vec()
        } else {
            body.to_vec()
        }))
        .unwrap()
}

async fn now(pool: &PgPool) -> u64 {
    let now: i64 =
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
            .fetch_one(pool)
            .await
            .unwrap();
    u64::try_from(now).unwrap()
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM social.internal_request_nonce")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn exact_signed_requests_race_across_pools_and_survive_authority_restart() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let first = independent(&db.pool).await;
    let second = independent(&db.pool).await;
    let a = app(&first, true);
    let b = app(&second, true);
    let timestamp = now(&db.pool).await;
    assert_eq!(
        a.clone()
            .oneshot(request(timestamp, [1; 16], true))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(count(&db.pool).await, 0, "bad signatures cannot insert");
    let (a_result, b_result) = tokio::join!(
        a.clone().oneshot(request(timestamp, [1; 16], false)),
        b.clone().oneshot(request(timestamp, [1; 16], false))
    );
    let mut statuses = [
        a_result.unwrap().status().as_u16(),
        b_result.unwrap().status().as_u16(),
    ];
    statuses.sort();
    assert_eq!(statuses, [200, 401]);
    drop((a, b));
    first.close().await;
    second.close().await;
    let restarted = independent(&db.pool).await;
    assert_eq!(
        app(&restarted, true)
            .oneshot(request(timestamp, [1; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(count(&db.pool).await, 1);
    assert_eq!(
        app(&restarted, false)
            .oneshot(request(timestamp, [2; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        app(&restarted, true)
            .oneshot(request(timestamp, [2; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED,
        "downstream failure consumed nonce"
    );
    assert_eq!(
        app(&restarted, true)
            .oneshot(request(timestamp, [3; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::OK,
        "legitimate retry signs a new nonce"
    );
    restarted.close().await;
    assert_eq!(
        app(&restarted, true)
            .oneshot(request(timestamp, [4; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(count(&db.pool).await, 3);
    db.teardown().await;
}

async fn advance(pool: &PgPool, scope: &str, second: u64) {
    sqlx::query("INSERT INTO social.internal_request_authority(scope,clock_second) VALUES ($1,$2) ON CONFLICT(scope) DO UPDATE SET clock_second=EXCLUDED.clock_second")
        .bind(scope).bind(i64::try_from(second).unwrap()).execute(pool).await.unwrap();
}

#[tokio::test]
async fn scopes_future_skew_expiry_and_clock_rollback_share_one_durable_clock() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    // A persisted high-water mark ahead of the wall clock gives deterministic second
    // boundaries and also exercises the production clock-rollback policy.
    let base = now(&db.pool).await + 3000;
    for (domain, scope, skew) in [
        (Authority::Pulse, PULSE_SCOPE, 5),
        (Authority::MessageRouter, ROUTER_SCOPE, 30),
    ] {
        advance(&db.pool, scope, base).await;
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [1; 16], base + skew + 1).await,
            Err(Refusal::Stale)
        );
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [2; 16], base - skew - 1).await,
            Err(Refusal::Stale)
        );
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [1; 16], base + skew).await,
            Ok(())
        );
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [2; 16], base - skew).await,
            Ok(())
        );
        advance(&db.pool, scope, base + 2 * skew).await;
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [1; 16], base + skew).await,
            Err(Refusal::Seen)
        );
        advance(&db.pool, scope, base + 2 * skew + 1).await;
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [1; 16], base + skew).await,
            Err(Refusal::Stale)
        );
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [1; 16], base + 2 * skew + 1).await,
            Ok(())
        );
        let remaining: i64 = sqlx::query_scalar(
            "SELECT nonce_count FROM social.internal_request_authority WHERE scope=$1",
        )
        .bind(scope)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(remaining, 1);
    }
    assert_eq!(
        count(&db.pool).await,
        2,
        "route domains admit the same nonce independently"
    );
    db.teardown().await;
}

#[tokio::test]
async fn full_capacity_and_database_lock_failure_never_admit_or_evict_live_nonces() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let timestamp = now(&db.pool).await;
    assert_eq!(
        signed_replay::admit(&db.pool, Authority::MessageRouter, [1; 16], timestamp).await,
        Ok(())
    );
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query("SELECT scope FROM social.internal_request_authority WHERE scope=$1 FOR UPDATE")
        .bind(ROUTER_SCOPE)
        .execute(&mut *tx)
        .await
        .unwrap();
    let other = independent(&db.pool).await;
    assert_eq!(
        signed_replay::admit(&other, Authority::MessageRouter, [2; 16], timestamp).await,
        Err(Refusal::Unavailable)
    );
    tx.rollback().await.unwrap();
    assert_eq!(count(&db.pool).await, 1);
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT $1,decode(md5(n::text),'hex'),$2 FROM generate_series(1,1023) n")
        .bind(ROUTER_SCOPE).bind(i64::try_from(timestamp+61).unwrap()).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE social.internal_request_authority SET nonce_count=1024 WHERE scope=$1")
        .bind(ROUTER_SCOPE)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        signed_replay::admit(&other, Authority::MessageRouter, [2; 16], timestamp).await,
        Err(Refusal::Full)
    );
    assert_eq!(
        signed_replay::admit(&other, Authority::MessageRouter, [1; 16], timestamp).await,
        Err(Refusal::Seen)
    );
    assert_eq!(count(&db.pool).await, 1024);
    other.close().await;
    db.teardown().await;
}

#[tokio::test]
async fn additive_migration_and_reapplication_preserve_consumed_requests() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    // Only this disposable fixture is altered to model a populated database predating
    // the new tables. The real migrator creates them from the canonical bootstrap.
    sqlx::query("DROP FUNCTION social.admit_internal_request_0465f07f42ed(text,bytea,bigint)")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE social.internal_request_nonce")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE social.internal_request_authority")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO social.user_settings(address) VALUES ('replay-migration-sentinel')")
        .execute(&db.pool)
        .await
        .unwrap();
    catalyst::schema_migrate::migrate(
        &db.pool,
        catalyst::db::SCHEMA_SQL,
        catalyst::db::MIGRATIONS_SQL,
    )
    .await
    .unwrap();
    let timestamp = now(&db.pool).await;
    signed_replay::admit(&db.pool, Authority::MessageRouter, [1; 16], timestamp)
        .await
        .unwrap();
    catalyst::schema_migrate::migrate(
        &db.pool,
        catalyst::db::SCHEMA_SQL,
        catalyst::db::MIGRATIONS_SQL,
    )
    .await
    .unwrap();
    assert_eq!(
        signed_replay::admit(&db.pool, Authority::MessageRouter, [1; 16], timestamp).await,
        Err(Refusal::Seen)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM social.user_settings WHERE address='replay-migration-sentinel'"
        )
        .fetch_one(&db.pool)
        .await
        .unwrap(),
        1
    );
    db.teardown().await;
}

#[path = "support/lost_commit.rs"]
mod lost_commit;

#[tokio::test]
async fn lost_commit_acknowledgment_refuses_work_but_preserves_exclusion() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let timestamp = now(&db.pool).await;
    let proxy = lost_commit::LostCommitProxy::start(&db.pool).await;
    proxy.lose_next_replay_ack();
    assert_eq!(
        app(&proxy.pool, true)
            .oneshot(request(timestamp, [1; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        proxy.dropped_commits(),
        1,
        "actual final transaction acknowledgment was lost"
    );
    assert_eq!(
        proxy.forwarded_replay_rows(),
        1,
        "the admission row arrived before the withheld commit acknowledgment"
    );
    assert_eq!(
        count(&db.pool).await,
        1,
        "PostgreSQL committed consumption despite lost reply"
    );
    let other = independent(&db.pool).await;
    assert_eq!(
        app(&other, true)
            .oneshot(request(timestamp, [1; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app(&other, true)
            .oneshot(request(timestamp, [2; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    other.close().await;
    proxy.pool.close().await;
    drop(proxy);
    db.teardown().await;
}

#[tokio::test]
async fn expired_backlog_is_reclaimed_in_bounded_batches() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let timestamp = now(&db.pool).await;
    advance(&db.pool, PULSE_SCOPE, timestamp).await;
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT $1,decode(md5(n::text),'hex'),$2 FROM generate_series(1,2048) n")
        .bind(PULSE_SCOPE).bind(i64::try_from(timestamp).unwrap()).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE social.internal_request_authority SET nonce_count=2048 WHERE scope=$1")
        .bind(PULSE_SCOPE)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    signed_replay::admit(&db.pool, Authority::Pulse, [1; 16], timestamp)
        .await
        .unwrap();
    assert_eq!(count(&db.pool).await, 1025);
    signed_replay::admit(&db.pool, Authority::Pulse, [2; 16], timestamp)
        .await
        .unwrap();
    assert_eq!(count(&db.pool).await, 2);
    db.teardown().await;
}

#[tokio::test]
async fn router_key_and_identity_changes_do_not_reset_consumed_nonces() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let timestamp = now(&db.pool).await;
    assert_eq!(
        app(&db.pool, true)
            .oneshot(request(timestamp, [1; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let other_key = [74; 32];
    for (key, prefix) in [(other_key, "router-test"), (KEY, "different-router")] {
        let changed = message_router::router::<()>(Some(Arc::new(
            message_router::MessageRouterAuthority::new(
                &URL_SAFE_NO_PAD.encode(key),
                prefix,
                "private-messages",
                LiveKit {
                    api_key: "test-api".into(),
                    api_secret: "test-livekit-secret".into(),
                    client_url: "wss://livekit.example.test".into(),
                    api_url: "https://livekit.example.test".into(),
                    configured: true,
                },
                db.pool.clone(),
            )
            .unwrap(),
        )));
        let mut changed_request = request(timestamp, [1; 16], false);
        let nonce = contract::nonce([1; 16]);
        changed_request.headers_mut().insert(
            contract::HEADER_SIGNATURE,
            contract::sign(&key, &timestamp.to_string(), &nonce, br#"{"replica":0}"#)
                .parse()
                .unwrap(),
        );
        assert_eq!(
            changed.oneshot(changed_request).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(count(&db.pool).await, 1);
    db.teardown().await;
}

#[tokio::test]
async fn implicit_commit_failure_after_the_function_row_refuses_and_rolls_back() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    sqlx::raw_sql(
        "CREATE FUNCTION social.reject_replay_commit() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'injected deferred commit failure'; END $$;
        CREATE CONSTRAINT TRIGGER reject_replay_commit AFTER INSERT ON social.internal_request_nonce
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION social.reject_replay_commit()",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let timestamp = now(&db.pool).await;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*db.pool.connect_options()).clone())
        .await
        .unwrap();
    async fn connection_settings(pool: &PgPool) -> (i32, String, String, String, String, String) {
        sqlx::query_as("SELECT pg_backend_pid(),current_setting('enable_seqscan'),current_setting('enable_bitmapscan'),current_setting('search_path'),current_setting('lock_timeout'),current_setting('statement_timeout')")
            .fetch_one(pool).await.unwrap()
    }
    let original_settings = connection_settings(&pool).await;
    assert_eq!(
        app(&pool, true)
            .oneshot(request(timestamp, [1; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        count(&db.pool).await,
        0,
        "deferred error rolls back the entire implicit batch"
    );
    assert_eq!(
        connection_settings(&pool).await,
        original_settings,
        "the same backend restores function and batch settings after error"
    );
    sqlx::query("DROP TRIGGER reject_replay_commit ON social.internal_request_nonce")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        app(&pool, true)
            .oneshot(request(timestamp, [1; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::OK,
        "the same pooled connection recovers and an unconsumed nonce can retry"
    );
    assert_eq!(
        connection_settings(&pool).await,
        original_settings,
        "the same backend restores function and batch settings after success"
    );
    pool.close().await;
    db.teardown().await;
}

#[tokio::test]
async fn cleanup_reads_only_its_batch_with_fresh_and_current_statistics() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    sqlx::query("ALTER TABLE social.internal_request_nonce SET (autovacuum_enabled=false)")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO social.internal_request_authority(scope,nonce_count) VALUES ('pulse-room-authority-v1',262144);
        INSERT INTO social.internal_request_nonce(scope,nonce,expires_second)
        SELECT 'pulse-room-authority-v1',decode(md5(n::text),'hex'),1 FROM generate_series(1,262144) n")
        .execute(&db.pool).await.unwrap();
    let (source, settings): (String,Vec<String>) = sqlx::query_as("SELECT p.prosrc,p.proconfig FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname='social' AND p.proname='admit_internal_request_0465f07f42ed'")
        .fetch_one(&db.pool).await.unwrap();
    // Read the actual deployed function's cleanup and scoped planner settings:
    // testing a separately copied DELETE could miss a production access-path regression.
    let cleanup = source
        .split_once("DELETE FROM social.internal_request_nonce")
        .unwrap()
        .1
        .split_once(';')
        .unwrap()
        .0;
    let cleanup = format!(
        "EXPLAIN (ANALYZE,BUFFERS,FORMAT JSON) DELETE FROM social.internal_request_nonce{}",
        cleanup
            .replace("requested_scope", "$1")
            .replace("effective_second", "$2")
    );
    fn bounded_scans(plan: &serde_json::Value) -> usize {
        let kind = plan["Node Type"].as_str().unwrap();
        let mut count = 0;
        if kind.ends_with("Scan") {
            assert!(
                matches!(kind, "Index Scan" | "Tid Scan"),
                "unexpected scan: {plan}"
            );
            assert!(
                plan["Actual Rows"].as_f64().unwrap() <= 1024.0,
                "unbounded scan: {plan}"
            );
            assert_eq!(plan["Actual Loops"].as_f64().unwrap(), 1.0);
            count += 1;
        }
        if let Some(children) = plan["Plans"].as_array() {
            for child in children {
                count += bounded_scans(child);
            }
        }
        count
    }
    for analysed in [false, true] {
        if analysed {
            sqlx::query("ANALYZE social.internal_request_nonce")
                .execute(&db.pool)
                .await
                .unwrap();
        }
        let mut tx = db.pool.begin().await.unwrap();
        for setting in &settings {
            let (name, value) = setting.split_once('=').unwrap();
            sqlx::query("SELECT set_config($1,$2,true)")
                .bind(name)
                .bind(value)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        sqlx::query("SET LOCAL plan_cache_mode=force_generic_plan")
            .execute(&mut *tx)
            .await
            .unwrap();
        // SQL comes only from the installed canonical function, with its two
        // typed values rebound; no request text is interpolated.
        let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(cleanup.clone()))
            .bind(PULSE_SCOPE)
            .bind(2_000_000_000i64)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(bounded_scans(&plan[0]["Plan"]), 2);
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM social.internal_request_nonce")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(remaining, 262144 - 1024);
        tx.rollback().await.unwrap();
    }
    db.teardown().await;
}
