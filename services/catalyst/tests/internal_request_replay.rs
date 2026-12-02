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
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::sync::Arc;
use tower::ServiceExt;

const KEY: [u8; 32] = [73; 32];
const ROUTER_SCOPE: &str = "message-router-token-v1";
const PULSE_SCOPE: &str = "pulse-room-authority-v1";

fn shard(scope: &str, nonce: [u8; 16]) -> u8 {
    if scope == PULSE_SCOPE {
        Sha256::digest(nonce)[0]
    } else {
        Sha256::digest(nonce)[0] % 16
    }
}

fn nonce_in_shard(scope: &str, target: u8, seed: u64) -> [u8; 16] {
    for candidate in seed * 100_000.. {
        let mut nonce = [0; 16];
        nonce[8..].copy_from_slice(&candidate.to_be_bytes());
        let actual = Sha256::digest(nonce)[0];
        if (if scope == PULSE_SCOPE {
            actual
        } else {
            actual % 16
        }) == target
        {
            return nonce;
        }
    }
    unreachable!()
}

async fn recount(pool: &PgPool) {
    sqlx::query("UPDATE social.internal_request_shard s SET nonce_count=(SELECT count(*) FROM social.internal_request_nonce n WHERE n.scope=s.scope AND get_byte(sha256(n.nonce),0) % CASE n.scope WHEN 'pulse-room-authority-v1' THEN 256 ELSE 16 END=s.shard)").execute(pool).await.unwrap();
}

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
    sqlx::query("UPDATE social.internal_request_shard SET clock_second=$2 WHERE scope=$1")
        .bind(scope)
        .bind(i64::try_from(second).unwrap())
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn partition_clocks_preserve_future_skew_expiry_and_rollback_exclusion() {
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
            signed_replay::admit(
                &db.pool,
                domain,
                nonce_in_shard(scope, shard(scope, [1; 16]), 999),
                base + 2 * skew + 1
            )
            .await,
            Ok(())
        );
        signed_replay::admit(
            &db.pool,
            domain,
            nonce_in_shard(scope, shard(scope, [2; 16]), 998),
            base + 2 * skew + 1,
        )
        .await
        .unwrap();
        let remaining: i64 = sqlx::query_scalar(
            "SELECT sum(nonce_count)::bigint FROM social.internal_request_shard WHERE scope=$1",
        )
        .bind(scope)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(remaining, 2);
        assert_eq!(
            signed_replay::admit(&db.pool, domain, [1; 16], base + skew).await,
            Err(Refusal::Stale),
            "deletion did not reopen the consumed signed request during clock rollback"
        );
    }
    assert_eq!(
        count(&db.pool).await,
        4,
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
    sqlx::query("SELECT scope FROM social.internal_request_shard WHERE scope=$1 FOR UPDATE")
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
    let target = shard(ROUTER_SCOPE, [2; 16]);
    for seed in 0..64 {
        sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) VALUES ($1,$2,$3)")
            .bind(ROUTER_SCOPE).bind(nonce_in_shard(ROUTER_SCOPE,target,seed).as_slice())
            .bind(i64::try_from(timestamp+61).unwrap()).execute(&db.pool).await.unwrap();
    }
    recount(&db.pool).await;
    assert_eq!(
        signed_replay::admit(&other, Authority::MessageRouter, [2; 16], timestamp).await,
        Err(Refusal::Full)
    );
    assert_eq!(
        signed_replay::admit(&other, Authority::MessageRouter, [1; 16], timestamp).await,
        Err(Refusal::Seen)
    );
    assert_eq!(count(&db.pool).await, 65);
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
    sqlx::query("DROP FUNCTION social.admit_internal_request_ff7f44ab39da(text,bytea,bigint)")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE social.internal_request_shard")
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
    sqlx::query("INSERT INTO social.internal_request_authority(scope) VALUES ($1)")
        .bind(PULSE_SCOPE)
        .execute(&db.pool)
        .await
        .unwrap();
    for target in [shard(PULSE_SCOPE, [1; 16]), shard(PULSE_SCOPE, [2; 16])] {
        let nonces: Vec<Vec<u8>> = (0..1024)
            .map(|seed| nonce_in_shard(PULSE_SCOPE, target, seed).to_vec())
            .collect();
        sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT $1,n,$2 FROM unnest($3::bytea[]) n")
            .bind(PULSE_SCOPE).bind(i64::try_from(timestamp).unwrap()).bind(nonces).execute(&db.pool).await.unwrap();
    }
    recount(&db.pool).await;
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
    let accounting: (i64, i64) = sqlx::query_as(
        "SELECT sum(nonce_count)::bigint,max(clock_second) FROM social.internal_request_shard",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        accounting,
        (0, 0),
        "deferred failure rolls back count and clock with the nonce"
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
    let (source, settings): (String,Vec<String>) = sqlx::query_as("SELECT p.prosrc,p.proconfig FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname='social' AND p.proname='admit_internal_request_ff7f44ab39da'")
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
            .replace("requested_shard", "$3")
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
            assert_eq!(
                plan["Rows Removed by Filter"].as_u64().unwrap_or(0),
                0,
                "candidate scan must constrain the partition in its index: {plan}"
            );
            if kind == "Index Scan" {
                assert_eq!(
                    plan["Index Name"].as_str(),
                    Some("internal_request_nonce_shard_expiry_idx")
                );
            }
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
            .bind(0i32)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(bounded_scans(&plan[0]["Plan"]), 2);
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM social.internal_request_nonce")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert!((262144 - 1024..262144).contains(&remaining));
        tx.rollback().await.unwrap();
    }
    db.teardown().await;
}

#[tokio::test]
async fn rust_timeout_before_final_ack_refuses_then_reuses_the_pool() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let proxy = lost_commit::LostCommitProxy::start(&db.pool).await;
    let before: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&proxy.pool)
        .await
        .unwrap();
    proxy.stall_next_replay_ack();
    let started = tokio::time::Instant::now();
    let response = app(&proxy.pool, true)
        .oneshot(request(now(&db.pool).await, [7; 16], false))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(started.elapsed() >= std::time::Duration::from_millis(490));
    assert_eq!(proxy.dropped_commits(), 0, "the socket stayed open");
    assert_eq!(
        proxy.forwarded_replay_rows(),
        1,
        "only the final acknowledgment stalled"
    );
    assert_eq!(
        count(&db.pool).await,
        1,
        "server committed before Rust cancelled its waiter"
    );
    proxy.release_replay_ack();
    let (after,lock,statement):(i32,String,String) = tokio::time::timeout(std::time::Duration::from_secs(2),
        sqlx::query_as("SELECT pg_backend_pid(),current_setting('lock_timeout'),current_setting('statement_timeout')").fetch_one(&proxy.pool)).await.unwrap().unwrap();
    assert_eq!(
        after, before,
        "the pooled backend drained its pending reply"
    );
    assert_eq!((lock.as_str(), statement.as_str()), ("0", "0"));
    assert_eq!(
        signed_replay::admit(
            &proxy.pool,
            Authority::MessageRouter,
            [7; 16],
            now(&db.pool).await
        )
        .await,
        Err(Refusal::Seen)
    );
    signed_replay::admit(
        &proxy.pool,
        Authority::MessageRouter,
        [8; 16],
        now(&db.pool).await,
    )
    .await
    .unwrap();
    proxy.pool.close().await;
    drop(proxy);
    db.teardown().await;
}

#[tokio::test]
async fn independent_shards_progress_while_seen_and_stale_requests_do_not_write() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let timestamp = now(&db.pool).await;
    let original = nonce_in_shard(PULSE_SCOPE, 0, 0);
    signed_replay::admit(&db.pool, Authority::Pulse, original, timestamp)
        .await
        .unwrap();
    let version: String = sqlx::query_scalar(
        "SELECT xmin::text FROM social.internal_request_shard WHERE scope=$1 AND shard=0",
    )
    .bind(PULSE_SCOPE)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let mut locked = db.pool.begin().await.unwrap();
    sqlx::query(
        "SELECT shard FROM social.internal_request_shard WHERE scope=$1 AND shard=0 FOR UPDATE",
    )
    .bind(PULSE_SCOPE)
    .execute(&mut *locked)
    .await
    .unwrap();
    let other = independent(&db.pool).await;
    assert_eq!(
        signed_replay::admit(&other, Authority::Pulse, original, timestamp).await,
        Err(Refusal::Seen)
    );
    assert_eq!(
        signed_replay::admit(
            &other,
            Authority::Pulse,
            nonce_in_shard(PULSE_SCOPE, 0, 1),
            timestamp - 60
        )
        .await,
        Err(Refusal::Stale)
    );
    signed_replay::admit(
        &other,
        Authority::Pulse,
        nonce_in_shard(PULSE_SCOPE, 1, 2),
        timestamp,
    )
    .await
    .unwrap();
    assert_eq!(
        signed_replay::admit(
            &other,
            Authority::Pulse,
            nonce_in_shard(PULSE_SCOPE, 0, 3),
            timestamp
        )
        .await,
        Err(Refusal::Unavailable)
    );
    locked.rollback().await.unwrap();
    let after: String = sqlx::query_scalar(
        "SELECT xmin::text FROM social.internal_request_shard WHERE scope=$1 AND shard=0",
    )
    .bind(PULSE_SCOPE)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(after, version);
    other.close().await;
    db.teardown().await;
}

#[tokio::test]
async fn shard_migration_inherits_every_clock_and_rejects_overfull_existing_partitions() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    sqlx::query("DROP TABLE social.internal_request_shard")
        .execute(&db.pool)
        .await
        .unwrap();
    let floor = now(&db.pool).await + 3000;
    sqlx::query("INSERT INTO social.internal_request_authority(scope,clock_second,nonce_count) VALUES ($1,$2,65)").bind(ROUTER_SCOPE).bind(i64::try_from(floor).unwrap()).execute(&db.pool).await.unwrap();
    let nonces: Vec<Vec<u8>> = (0..65)
        .map(|seed| nonce_in_shard(ROUTER_SCOPE, 0, seed).to_vec())
        .collect();
    sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT $1,n,$2 FROM unnest($3::bytea[]) n").bind(ROUTER_SCOPE).bind(i64::try_from(floor+61).unwrap()).bind(nonces).execute(&db.pool).await.unwrap();
    sqlx::query("UPDATE social.internal_request_authority SET nonce_count=64 WHERE scope=$1")
        .bind(ROUTER_SCOPE)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        catalyst::schema_migrate::migrate(
            &db.pool,
            catalyst::db::SCHEMA_SQL,
            catalyst::db::MIGRATIONS_SQL
        )
        .await
        .is_err(),
        "inconsistent legacy accounting refuses migration"
    );
    sqlx::query("UPDATE social.internal_request_authority SET nonce_count=65 WHERE scope=$1")
        .bind(ROUTER_SCOPE)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        catalyst::schema_migrate::migrate(
            &db.pool,
            catalyst::db::SCHEMA_SQL,
            catalyst::db::MIGRATIONS_SQL
        )
        .await
        .is_err()
    );
    let absent: bool =
        sqlx::query_scalar("SELECT to_regclass('social.internal_request_shard') IS NULL")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(absent, "overfull upgrade rolled back all new objects");
    assert_eq!(count(&db.pool).await, 65);
    // This disposable fixture models an ordinary old-authority expiry before retry.
    sqlx::query("DELETE FROM social.internal_request_nonce WHERE nonce=$1")
        .bind(nonce_in_shard(ROUTER_SCOPE, 0, 64).as_slice())
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE social.internal_request_authority SET nonce_count=64 WHERE scope=$1")
        .bind(ROUTER_SCOPE)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO social.internal_request_authority(scope,clock_second) VALUES ($1,$2)")
        .bind(PULSE_SCOPE)
        .bind(i64::try_from(floor + 100).unwrap())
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
    let clocks:(i64,i64,i64)=sqlx::query_as("SELECT count(*),min(clock_second),max(clock_second) FROM social.internal_request_shard WHERE scope=$1").bind(ROUTER_SCOPE).fetch_one(&db.pool).await.unwrap();
    assert_eq!(
        clocks,
        (
            16,
            i64::try_from(floor).unwrap(),
            i64::try_from(floor).unwrap()
        )
    );
    let pulse_clocks:(i64,i64,i64)=sqlx::query_as("SELECT count(*),min(clock_second),max(clock_second) FROM social.internal_request_shard WHERE scope=$1").bind(PULSE_SCOPE).fetch_one(&db.pool).await.unwrap();
    assert_eq!(
        pulse_clocks,
        (
            256,
            i64::try_from(floor + 100).unwrap(),
            i64::try_from(floor + 100).unwrap()
        )
    );
    for target in 0..16 {
        assert_eq!(
            signed_replay::admit(
                &db.pool,
                Authority::MessageRouter,
                nonce_in_shard(ROUTER_SCOPE, target, 999),
                floor - 31
            )
            .await,
            Err(Refusal::Stale)
        );
    }
    assert_eq!(
        signed_replay::admit(
            &db.pool,
            Authority::MessageRouter,
            nonce_in_shard(ROUTER_SCOPE, 0, 1),
            floor
        )
        .await,
        Err(Refusal::Seen)
    );
    catalyst::schema_migrate::migrate(
        &db.pool,
        catalyst::db::SCHEMA_SQL,
        catalyst::db::MIGRATIONS_SQL,
    )
    .await
    .unwrap();
    assert_eq!(count(&db.pool).await, 64);
    db.teardown().await;
}

#[tokio::test]
async fn router_bounds_body_waiters_and_filters_ancient_signed_requests_without_sql() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let application = app(&db.pool, true);
    let waiting = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..16 {
        let application = application.clone();
        let waiting = waiting.clone();
        tasks.spawn(async move {
            let mut observed = false;
            let stream = futures::stream::poll_fn(move |_| {
                if !observed {
                    waiting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    observed = true;
                }
                std::task::Poll::Pending::<Option<Result<Vec<u8>, std::io::Error>>>
            });
            application
                .oneshot(
                    Request::post(contract::TOKEN_PATH)
                        .body(Body::from_stream(stream))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
        });
    }
    tokio::time::timeout(std::time::Duration::from_millis(300), async {
        while waiting.load(std::sync::atomic::Ordering::SeqCst) != 16 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        application
            .clone()
            .oneshot(request(now(&db.pool).await, [1; 16], false))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    while let Some(result) = tasks.join_next().await {
        assert_eq!(result.unwrap(), StatusCode::REQUEST_TIMEOUT);
    }
    assert_eq!(count(&db.pool).await, 0);
    let mut locked = db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE social.internal_request_shard IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *locked)
        .await
        .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        application.oneshot(request(0, [1; 16], false)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    locked.rollback().await.unwrap();
    db.teardown().await;
}

#[tokio::test]
async fn migration_waits_for_old_writers_before_taking_its_seed_snapshot() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    sqlx::query("DROP TABLE social.internal_request_shard")
        .execute(&db.pool)
        .await
        .unwrap();
    let floor = now(&db.pool).await;
    let mut old = db.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO social.internal_request_authority(scope,clock_second,nonce_count) VALUES ($1,$2,1)").bind(ROUTER_SCOPE).bind(i64::try_from(floor).unwrap()).execute(&mut *old).await.unwrap();
    sqlx::query(
        "INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) VALUES ($1,$2,$3)",
    )
    .bind(ROUTER_SCOPE)
    .bind([1u8; 16].as_slice())
    .bind(i64::try_from(floor + 61).unwrap())
    .execute(&mut *old)
    .await
    .unwrap();
    let pool = db.pool.clone();
    let migration = tokio::spawn(async move {
        catalyst::schema_migrate::migrate(
            &pool,
            catalyst::db::SCHEMA_SQL,
            catalyst::db::MIGRATIONS_SQL,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2),async {
        loop {
            let waiting:bool=sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_locks WHERE relation='social.internal_request_authority'::regclass AND mode='ShareRowExclusiveLock' AND NOT granted)").fetch_one(&db.pool).await.unwrap();
            if waiting { break; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert!(!migration.is_finished());
    old.commit().await.unwrap();
    migration.await.unwrap().unwrap();
    let state:(i64,i64)=sqlx::query_as("SELECT clock_second,nonce_count FROM social.internal_request_shard WHERE scope=$1 AND shard=$2").bind(ROUTER_SCOPE).bind(i32::from(shard(ROUTER_SCOPE,[1;16]))).fetch_one(&db.pool).await.unwrap();
    assert_eq!(state, (i64::try_from(floor).unwrap(), 1));
    assert_eq!(
        signed_replay::admit(&db.pool, Authority::MessageRouter, [1; 16], floor).await,
        Err(Refusal::Seen)
    );
    db.teardown().await;
}

#[tokio::test]
async fn simultaneous_same_partition_claims_cannot_overrun_its_last_capacity_slot() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let timestamp = now(&db.pool).await;
    let target = 5;
    sqlx::query("INSERT INTO social.internal_request_authority(scope) VALUES ($1)")
        .bind(ROUTER_SCOPE)
        .execute(&db.pool)
        .await
        .unwrap();
    let nonces: Vec<Vec<u8>> = (0..63)
        .map(|seed| nonce_in_shard(ROUTER_SCOPE, target, seed).to_vec())
        .collect();
    sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT $1,n,$2 FROM unnest($3::bytea[]) n").bind(ROUTER_SCOPE).bind(i64::try_from(timestamp+61).unwrap()).bind(nonces).execute(&db.pool).await.unwrap();
    recount(&db.pool).await;
    let other = independent(&db.pool).await;
    let (a, b) = tokio::join!(
        signed_replay::admit(
            &db.pool,
            Authority::MessageRouter,
            nonce_in_shard(ROUTER_SCOPE, target, 100),
            timestamp
        ),
        signed_replay::admit(
            &other,
            Authority::MessageRouter,
            nonce_in_shard(ROUTER_SCOPE, target, 101),
            timestamp
        )
    );
    assert!((a == Ok(()) && b == Err(Refusal::Full)) || (b == Ok(()) && a == Err(Refusal::Full)));
    assert_eq!(count(&db.pool).await, 64);
    let count: i64 = sqlx::query_scalar(
        "SELECT nonce_count FROM social.internal_request_shard WHERE scope=$1 AND shard=$2",
    )
    .bind(ROUTER_SCOPE)
    .bind(i32::from(target))
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(count, 64);
    other.close().await;
    db.teardown().await;
}

#[tokio::test]
async fn closed_admission_legacy_expiry_recovers_overfull_migration_without_resetting_clocks() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    sqlx::query("DROP TABLE social.internal_request_shard")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("support/replay_legacy.sql"))
        .execute(&db.pool)
        .await
        .unwrap();
    let wall = now(&db.pool).await;
    let nonces: Vec<Vec<u8>> = (0..65)
        .map(|seed| nonce_in_shard(ROUTER_SCOPE, 0, seed).to_vec())
        .collect();
    sqlx::query("INSERT INTO social.internal_request_authority(scope,clock_second,nonce_count) VALUES ($1,$2,65)").bind(ROUTER_SCOPE).bind(i64::try_from(wall).unwrap()).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT $1,n,1 FROM unnest($2::bytea[]) n").bind(ROUTER_SCOPE).bind(&nonces).execute(&db.pool).await.unwrap();
    assert!(
        catalyst::schema_migrate::migrate(
            &db.pool,
            catalyst::db::SCHEMA_SQL,
            catalyst::db::MIGRATIONS_SQL
        )
        .await
        .is_err()
    );
    assert_eq!(count(&db.pool).await, 65);
    async fn cleanup(pool: &PgPool) {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout='400ms'")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("SET LOCAL statement_timeout='400ms'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let decision: i16 =
            sqlx::query_scalar("SELECT social.admit_internal_request_0465f07f42ed($1,$2,0)")
                .bind(ROUTER_SCOPE)
                .bind([0u8; 16].as_slice())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(
            decision, 1,
            "only the stale branch may commit this maintenance call"
        );
        tx.commit().await.unwrap();
    }
    cleanup(&db.pool).await;
    assert_eq!(count(&db.pool).await, 0);
    let cleaned: (i64, i64) = sqlx::query_as(
        "SELECT clock_second,nonce_count FROM social.internal_request_authority WHERE scope=$1",
    )
    .bind(ROUTER_SCOPE)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(cleaned.0 >= i64::try_from(wall).unwrap());
    assert_eq!(cleaned.1, 0);
    catalyst::schema_migrate::migrate(
        &db.pool,
        catalyst::db::SCHEMA_SQL,
        catalyst::db::MIGRATIONS_SQL,
    )
    .await
    .unwrap();
    // A separate pre-upgrade fixture has a clock floor and retained expiries
    // ahead of real time. The stale cleanup must leave those facts intact.
    sqlx::query("DROP TABLE social.internal_request_shard")
        .execute(&db.pool)
        .await
        .unwrap();
    let future = wall + 3000;
    sqlx::query("UPDATE social.internal_request_authority SET clock_second=$2,nonce_count=65 WHERE scope=$1").bind(ROUTER_SCOPE).bind(i64::try_from(future).unwrap()).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT $1,n,$2 FROM unnest($3::bytea[]) n").bind(ROUTER_SCOPE).bind(i64::try_from(future+61).unwrap()).bind(nonces).execute(&db.pool).await.unwrap();
    cleanup(&db.pool).await;
    assert_eq!(count(&db.pool).await, 65);
    let retained: (i64, i64) = sqlx::query_as(
        "SELECT clock_second,nonce_count FROM social.internal_request_authority WHERE scope=$1",
    )
    .bind(ROUTER_SCOPE)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(retained, (i64::try_from(future).unwrap(), 65));
    assert!(
        catalyst::schema_migrate::migrate(
            &db.pool,
            catalyst::db::SCHEMA_SQL,
            catalyst::db::MIGRATIONS_SQL
        )
        .await
        .is_err()
    );
    db.teardown().await;
}
