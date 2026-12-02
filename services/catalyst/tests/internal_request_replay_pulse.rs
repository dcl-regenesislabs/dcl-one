//! Production Pulse HTTP authentication and lease paths backed by real PostgreSQL.
use crate::{db, gate};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use catalyst::{
    comms::{
        gatekeeper::admission::relay_authority::{self, RelayPolicy, proof::VerifiedRoom},
        protocol::room_authority::{self as wire, AUTHORITY_PATH, PROOF_DOMAIN},
    },
    shared::signed_request,
};
use hmac::{Hmac, KeyInit, Mac};
use prost::Message;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

const KEY: [u8; 32] = [9; 32];

#[derive(Default)]
struct Policy(AtomicUsize);
#[async_trait::async_trait]
impl RelayPolicy for Policy {
    async fn authorize(&self, _: &VerifiedRoom) -> Result<(), wire::denied::Reason> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn independent(pool: &PgPool, size: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(size)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}
async fn generation(pool: &PgPool, audience: &str, source: &str) {
    sqlx::query("INSERT INTO social.pulse_authority_generation(deployment_audience,epoch,source_incarnation) VALUES ($1,1,$2::text::uuid) ON CONFLICT(deployment_audience) DO UPDATE SET epoch=social.pulse_authority_generation.epoch+1,source_incarnation=EXCLUDED.source_incarnation")
        .bind(audience).bind(source).execute(pool).await.unwrap();
}
fn app(pool: &PgPool, audience: &str, key: [u8; 32], policy: Arc<Policy>) -> Router {
    relay_authority::router(Arc::new(
        relay_authority::RelayAuthority::new_with_generation(
            policy,
            "key".into(),
            vec![7; 32],
            key,
            pool.clone(),
            audience.into(),
        )
        .unwrap(),
    ))
}
fn wall() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap()
}
fn join_body(member: u64) -> Vec<u8> {
    let mut wallet = [0x11; 20];
    wallet[12..].copy_from_slice(&member.to_be_bytes());
    let claims = serde_json::json!({"iss":"key","sub":format!("0x{}",hex::encode(wallet)),"exp":wall()+300,"video":{"room":"scene-room","roomJoin":true,"canPublishData":true}});
    let hp = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap())
    );
    let mut jwt = Hmac::<Sha256>::new_from_slice(&[7; 32]).unwrap();
    jwt.update(hp.as_bytes());
    let mut proof = Hmac::<Sha256>::new_from_slice(&jwt.finalize().into_bytes()).unwrap();
    proof.update(PROOF_DOMAIN);
    proof.update(&[3; 32]);
    proof.update(&wallet);
    proof.update(&[0x22; 20]);
    proof.update(&Sha256::digest(hp.as_bytes()));
    wire::AuthorityRequest {
        operation: Some(wire::authority_request::Operation::Join(wire::Join {
            pulse_instance: vec![1; 16],
            connection_generation: vec![2; 16],
            wallet: wallet.to_vec(),
            session: vec![0x22; 20],
            header_payload: hp,
            nonce: vec![3; 32],
            proof: proof.finalize().into_bytes().to_vec(),
        })),
    }
    .encode_to_vec()
}
fn request(
    body: &[u8],
    timestamp: u64,
    nonce: [u8; 16],
    source: &str,
    key: &[u8; 32],
) -> Request<Body> {
    let timestamp = timestamp.to_string();
    let nonce = signed_request::nonce(nonce);
    let signature = signed_request::sign(
        key,
        &signed_request::preimage(AUTHORITY_PATH, &timestamp, &nonce, Some(source), body),
    );
    Request::post(AUTHORITY_PATH)
        .header("content-type", "application/x-protobuf")
        .header("accept", "application/x-protobuf")
        .header("x-pulse-authority-timestamp", timestamp)
        .header("x-pulse-authority-nonce", nonce)
        .header("x-pulse-authority-source", source)
        .header("x-pulse-authority-signature", signature)
        .body(Body::from(body.to_vec()))
        .unwrap()
}
async fn call(
    app: &Router,
    body: &[u8],
    nonce: [u8; 16],
    source: &str,
    key: &[u8; 32],
) -> (StatusCode, wire::AuthorityResponse) {
    let response = app
        .clone()
        .oneshot(request(body, wall(), nonce, source, key))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), wire::MAX_BODY)
        .await
        .unwrap();
    (status, wire::AuthorityResponse::decode(bytes).unwrap())
}
fn lease(response: wire::AuthorityResponse) -> wire::Lease {
    match response.result {
        Some(wire::authority_response::Result::Lease(lease)) => lease,
        other => panic!("expected lease, got {other:?}"),
    }
}
fn context(lease: &wire::Lease) -> wire::Context {
    wire::Context {
        pulse_instance: vec![1; 16],
        connection_generation: vec![2; 16],
        lease_id: lease.lease_id.clone(),
        authority_incarnation: lease.authority_incarnation.clone(),
    }
}

#[tokio::test]
async fn pulse_signed_bytes_race_restart_and_configuration_changes_keep_one_nonce_domain() {
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let source = uuid::Uuid::new_v4().to_string();
    generation(&db.pool, "replay-pulse", &source).await;
    let p1 = independent(&db.pool, 4).await;
    let p2 = independent(&db.pool, 4).await;
    let policy = Arc::new(Policy::default());
    let a = app(&p1, "replay-pulse", KEY, policy.clone());
    let b = app(&p2, "replay-pulse", KEY, policy.clone());
    let body = join_body(1);
    let timestamp = wall();
    assert_eq!(
        call(&a, &body, [1; 16], &source, &[8; 32]).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (ra, rb) = tokio::join!(
        a.clone()
            .oneshot(request(&body, timestamp, [1; 16], &source, &KEY)),
        b.clone()
            .oneshot(request(&body, timestamp, [1; 16], &source, &KEY))
    );
    let mut statuses = [ra.unwrap().status().as_u16(), rb.unwrap().status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 401]);
    assert_eq!(
        policy.0.load(Ordering::SeqCst),
        1,
        "only one authenticated request reached policy"
    );
    drop((a, b));
    p1.close().await;
    p2.close().await;
    let p3 = independent(&db.pool, 4).await;
    let restarted = app(&p3, "replay-pulse", KEY, policy.clone());
    assert_eq!(
        restarted
            .clone()
            .oneshot(request(&body, timestamp, [1; 16], &source, &KEY))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // Each configuration dimension changes alone, so no accidental domain reset is hidden.
    let changed_key = app(&p3, "replay-pulse", [10; 32], policy.clone());
    assert_eq!(
        call(&changed_key, &body, [1; 16], &source, &[10; 32])
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let next_source = uuid::Uuid::new_v4().to_string();
    generation(&db.pool, "replay-pulse", &next_source).await;
    assert_eq!(
        call(&restarted, &body, [1; 16], &next_source, &KEY).await.0,
        StatusCode::UNAUTHORIZED
    );
    generation(&db.pool, "another-audience", &next_source).await;
    let changed_audience = app(&p3, "another-audience", KEY, policy.clone());
    assert_eq!(
        call(&changed_audience, &body, [1; 16], &next_source, &KEY)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let fresh = call(&changed_audience, &body, [2; 16], &next_source, &KEY).await;
    assert_eq!(fresh.0, StatusCode::OK);
    lease(fresh.1);
    assert_eq!(policy.0.load(Ordering::SeqCst), 2);
    p3.close().await;
    assert_eq!(
        call(&changed_audience, &body, [3; 16], &next_source, &KEY)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        policy.0.load(Ordering::SeqCst),
        2,
        "SQL failure never reached room policy"
    );
    db.teardown().await;
}

/// Buffers each PostgreSQL response through ReadyForQuery and delays it by the
/// requested simulated RTT. Records travel unchanged; TLS is disabled only on this
/// loopback fixture. SELECT 1 samples report the observed protocol latency.
struct LatencyProxy {
    pool: PgPool,
    task: tokio::task::JoinHandle<()>,
}
impl LatencyProxy {
    async fn start(pool: &PgPool, rtt: std::time::Duration, size: u32) -> Self {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let options = pool.connect_options();
        let host = options.get_host().to_owned();
        let port = options.get_port();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted=listener.accept()=>{let(client,_)=accepted.unwrap();let host=host.clone();connections.spawn(async move {
                        client.set_nodelay(true).unwrap();let server=tokio::net::TcpStream::connect((host.as_str(),port)).await.unwrap();server.set_nodelay(true).unwrap();
                        let(mut cr,mut cw)=client.into_split();let(mut sr,mut sw)=server.into_split();
                        let upstream=tokio::io::copy(&mut cr,&mut sw);
                        let downstream=async {
                            let mut batch=Vec::new();
                            loop {let mut header=[0u8;5];if sr.read_exact(&mut header).await.is_err(){return;}
                                let size=usize::try_from(u32::from_be_bytes(header[1..].try_into().unwrap())).unwrap();assert!((4..=256*1024).contains(&size));
                                let mut body=vec![0;size-4];if sr.read_exact(&mut body).await.is_err(){return;}
                                batch.extend_from_slice(&header);batch.extend_from_slice(&body);
                                // Authentication challenges need a client reply before ReadyForQuery.
                                if header[0]==b'R' || header[0]==b'Z' {
                                    if header[0]==b'Z'&&!rtt.is_zero(){tokio::time::sleep(rtt).await;}
                                    if cw.write_all(&batch).await.is_err(){return;}batch.clear();
                                }
                            }
                        };
                        tokio::select!{_=upstream=>{},_=downstream=>{}}
                    });},
                    _=connections.join_next(),if !connections.is_empty()=>{}
                }
            }
        });
        let pool = PgPoolOptions::new()
            .max_connections(size)
            .min_connections(size)
            .acquire_timeout(std::time::Duration::from_millis(650))
            .connect_with(
                options
                    .as_ref()
                    .clone()
                    .host("127.0.0.1")
                    .port(proxy_port)
                    .ssl_mode(sqlx::postgres::PgSslMode::Disable)
                    .application_name("replay-load"),
            )
            .await
            .unwrap();
        Self { pool, task }
    }
}
impl Drop for LatencyProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct LoadResults {
    joins: usize,
    join_failures: usize,
    renewals: usize,
    renew_failures: usize,
    releases: usize,
    status_unavailable: usize,
    denial_capacity: usize,
    denial_expired: usize,
    latencies: Vec<u64>,
    end_to_end: Vec<u64>,
    survivors: usize,
}
fn latency_us(start: tokio::time::Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap()
}
fn percentile(values: &mut [u64], percent: usize) -> u64 {
    values.sort_unstable();
    if values.is_empty() {
        return 0;
    }
    values[(values.len() - 1) * percent / 100]
}

/// Opt-in production-path scenario; does not assert an unmeasured population is supported.
/// The JSON report records failures/survivors so a completed run cannot look like a pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load measurement; run explicitly with REPLAY_LOAD_REPORT and scenario variables"]
async fn pulse_replay_load_envelope() {
    use std::time::Duration;
    use tokio::time::Instant;
    let report = std::env::var("REPLAY_LOAD_REPORT").expect("REPLAY_LOAD_REPORT is required");
    let population: usize = std::env::var("REPLAY_LOAD_POPULATION")
        .unwrap_or_else(|_| "128".into())
        .parse()
        .unwrap();
    let rtt_ms: u64 = std::env::var("REPLAY_LOAD_RTT_MS")
        .unwrap_or_else(|_| "0".into())
        .parse()
        .unwrap();
    let seconds: u64 = std::env::var("REPLAY_LOAD_SECONDS")
        .unwrap_or_else(|_| "24".into())
        .parse()
        .unwrap();
    let staggered = std::env::var("REPLAY_LOAD_STAGGERED").is_ok_and(|v| v == "1");
    let pool_size: u32 = std::env::var("REPLAY_LOAD_POOL_SIZE")
        .unwrap_or_else(|_| "60".into())
        .parse()
        .unwrap();
    let backlog = std::env::var("REPLAY_LOAD_BACKLOG").is_ok_and(|v| v == "1");
    gate::required_database_in_ci();
    let Some(db) = db::scratch_database().await else {
        panic!("database required");
    };
    let source = uuid::Uuid::new_v4().to_string();
    generation(&db.pool, "replay-load", &source).await;
    if backlog {
        sqlx::query("INSERT INTO social.internal_request_authority(scope,nonce_count) VALUES ('pulse-room-authority-v1',262144)").execute(&db.pool).await.unwrap();
        sqlx::query("INSERT INTO social.internal_request_nonce(scope,nonce,expires_second) SELECT 'pulse-room-authority-v1',decode(md5(n::text),'hex'),1 FROM generate_series(1,262144) n").execute(&db.pool).await.unwrap();
    }
    let proxy = LatencyProxy::start(&db.pool, Duration::from_millis(rtt_ms), pool_size).await;
    let mut sql_latencies = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        sqlx::query("SELECT 1").execute(&proxy.pool).await.unwrap();
        sql_latencies.push(latency_us(start));
    }
    let policy = Arc::new(Policy::default());
    let application = app(&proxy.pool, "replay-load", KEY, policy);
    let results = Arc::new(tokio::sync::Mutex::new(LoadResults::default()));
    let permits = Arc::new(tokio::sync::Semaphore::new(128));
    let start = Instant::now() + Duration::from_millis(100);
    let stop = start + Duration::from_secs(seconds);
    // Unrelated shared-pool traffic: 100 read-only statements/s. Sampling uses the
    // independent observer pool and cannot contend for the measured pool's slots.
    let background_pool = proxy.pool.clone();
    let background = tokio::spawn(async move {
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut latencies = Vec::new();
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while Instant::now() < stop {
            tick.tick().await;
            let t = Instant::now();
            match tokio::time::timeout(
                Duration::from_millis(650),
                sqlx::query("SELECT 1").execute(&background_pool),
            )
            .await
            {
                Ok(Ok(_)) => completed += 1,
                _ => failed += 1,
            };
            latencies.push(latency_us(t));
        }
        (completed, failed, latencies)
    });
    let churn_app = application.clone();
    let churn_source = source.clone();
    let churn_permits = permits.clone();
    let churn = tokio::spawn(async move {
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut member = 1_000_000u64;
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while Instant::now() < stop {
            tick.tick().await;
            let permit = churn_permits.acquire().await.unwrap();
            let response = call(
                &churn_app,
                &join_body(member),
                *uuid::Uuid::new_v4().as_bytes(),
                &churn_source,
                &KEY,
            )
            .await;
            member += 1;
            if let Some(wire::authority_response::Result::Lease(lease)) = response.1.result {
                let body = wire::AuthorityRequest {
                    operation: Some(wire::authority_request::Operation::Release(context(&lease))),
                }
                .encode_to_vec();
                let response = call(
                    &churn_app,
                    &body,
                    *uuid::Uuid::new_v4().as_bytes(),
                    &churn_source,
                    &KEY,
                )
                .await;
                if matches!(
                    response.1.result,
                    Some(wire::authority_response::Result::Released(_))
                ) {
                    completed += 1;
                } else {
                    failed += 1;
                }
            } else {
                failed += 1;
            }
            drop(permit);
        }
        (completed, failed)
    });
    let observer = db.pool.clone();
    let observed_pool = proxy.pool.clone();
    let sample = tokio::spawn(async move {
        let mut samples = 0usize;
        let mut lock_wait = 0i64;
        let mut peak_busy = 0usize;
        while Instant::now() < stop {
            let waiting:i64=sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND application_name='replay-load' AND wait_event_type='Lock'").fetch_one(&observer).await.unwrap();
            lock_wait += waiting;
            samples += 1;
            peak_busy = peak_busy.max(
                usize::try_from(observed_pool.size())
                    .unwrap()
                    .saturating_sub(observed_pool.num_idle()),
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        (samples, lock_wait, peak_busy)
    });
    let mut members = tokio::task::JoinSet::new();
    for member in 0..population {
        let application = application.clone();
        let source = source.clone();
        let results = results.clone();
        let permits = permits.clone();
        members.spawn(async move {
            let offset = if staggered {
                Duration::from_nanos(
                    u64::try_from(member).unwrap() * 1_000_000_000
                        / u64::try_from(population).unwrap(),
                )
            } else {
                Duration::ZERO
            };
            tokio::time::sleep_until(start + offset).await;
            let offered = Instant::now();
            let permit = permits.acquire().await.unwrap();
            let sent = Instant::now();
            let response = call(
                &application,
                &join_body(u64::try_from(member).unwrap()),
                *uuid::Uuid::new_v4().as_bytes(),
                &source,
                &KEY,
            )
            .await;
            drop(permit);
            let current = match response.1.result {
                Some(wire::authority_response::Result::Lease(lease)) => lease,
                _ => {
                    let mut r = results.lock().await;
                    r.join_failures += 1;
                    r.latencies.push(latency_us(sent));
                    r.end_to_end.push(latency_us(offered));
                    return;
                }
            };
            {
                let mut r = results.lock().await;
                r.joins += 1;
                r.latencies.push(latency_us(sent));
                r.end_to_end.push(latency_us(offered));
            }
            let mut next = sent + Duration::from_secs(1);
            let mut deadline = sent + Duration::from_secs(2);
            loop {
                if next >= stop {
                    break;
                }
                tokio::time::sleep_until(next).await;
                let offered = next;
                let permit = permits.acquire().await.unwrap();
                let sent = Instant::now();
                let body = wire::AuthorityRequest {
                    operation: Some(wire::authority_request::Operation::Renew(context(&current))),
                }
                .encode_to_vec();
                let response = call(
                    &application,
                    &body,
                    *uuid::Uuid::new_v4().as_bytes(),
                    &source,
                    &KEY,
                )
                .await;
                drop(permit);
                let mut r = results.lock().await;
                r.latencies.push(latency_us(sent));
                r.end_to_end.push(latency_us(offered));
                let valid = response.0 == StatusCode::OK
                    && matches!(
                        response.1.result,
                        Some(wire::authority_response::Result::Lease(_))
                    )
                    && Instant::now() < deadline;
                if !valid {
                    r.renew_failures += 1;
                    if response.0 == StatusCode::SERVICE_UNAVAILABLE {
                        r.status_unavailable += 1;
                    }
                    if let Some(wire::authority_response::Result::Denied(d)) = response.1.result {
                        if d.reason == wire::denied::Reason::Capacity as i32 {
                            r.denial_capacity += 1;
                        }
                        if d.reason == wire::denied::Reason::Expired as i32 {
                            r.denial_expired += 1;
                        }
                    }
                    return;
                }
                r.renewals += 1;
                drop(r);
                deadline = sent + Duration::from_secs(2);
                next = sent + Duration::from_secs(1);
            }
            let body = wire::AuthorityRequest {
                operation: Some(wire::authority_request::Operation::Release(context(
                    &current,
                ))),
            }
            .encode_to_vec();
            let permit = permits.acquire().await.unwrap();
            let response = call(
                &application,
                &body,
                *uuid::Uuid::new_v4().as_bytes(),
                &source,
                &KEY,
            )
            .await;
            drop(permit);
            let mut r = results.lock().await;
            r.survivors += 1;
            if matches!(
                response.1.result,
                Some(wire::authority_response::Result::Released(_))
            ) {
                r.releases += 1;
            }
        });
    }
    while let Some(result) = members.join_next().await {
        result.unwrap();
    }
    let (churn_completed, churn_failed) = churn.await.unwrap();
    let (background_ok, background_failed, mut background_latencies) = background.await.unwrap();
    let (samples, lock_wait, peak_busy) = sample.await.unwrap();
    let mut r = results.lock().await;
    let output = serde_json::json!({"population":population,"duration_seconds":seconds,"staggered":staggered,"injected_sql_rtt_ms":rtt_ms,"pool_size":pool_size,"expired_backlog":backlog,
        "sql_rtt_us_p50":percentile(&mut sql_latencies,50),"sql_rtt_us_p95":percentile(&mut sql_latencies,95),"joins":r.joins,"join_failures":r.join_failures,"renewals":r.renewals,"renew_failures":r.renew_failures,"survivors":r.survivors,"releases":r.releases,
        "renewal_completed_per_second":f64::from(u32::try_from(r.renewals).unwrap()) / f64::from(u32::try_from(seconds).unwrap()),"unavailable":r.status_unavailable,"capacity":r.denial_capacity,"expired":r.denial_expired,
        "request_latency_us_p50":percentile(&mut r.latencies,50),"request_latency_us_p95":percentile(&mut r.latencies,95),"request_latency_us_p99":percentile(&mut r.latencies,99),"scheduled_latency_us_p99":percentile(&mut r.end_to_end,99),
        "churn_completed":churn_completed,"churn_failed":churn_failed,"background_ok":background_ok,"background_failed":background_failed,"background_latency_us_p99":percentile(&mut background_latencies,99),"lock_wait_connection_samples":lock_wait,"observation_samples":samples,"peak_pool_busy":peak_busy});
    std::fs::write(report, serde_json::to_vec_pretty(&output).unwrap()).unwrap();
    proxy.pool.close().await;
    drop(proxy);
    db.teardown().await;
}
