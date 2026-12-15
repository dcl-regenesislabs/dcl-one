//! Place catalogue rebuilds on demand. A request is durable intent any
//! process accepts while some process can run it; the process holding the
//! `places-derive` lease runs it (`explore::places::derive_control`). An answer acknowledges the request,
//! and the status read shows when a pass completed it.

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use super::SharedState;
use super::api::{AdminEnvelope, control_error, edit_audited, ops_refused};
use super::auth::AdminSession;
use crate::comms::world_identity::WorldName;
use crate::explore::places::derive;
use crate::explore::places::derive_control::{self, RebuildIntent, WorldRebuild};
use crate::jobs::JobState;

/// `GET` reads the requests; `POST` asks for a full pass.
pub const REBUILD_PATH: &str = "/admin/api/places/rebuild";
pub const REBUILD_WORLD_PATH: &str = "/admin/api/places/rebuild-world";

const DOMAIN: &str = "explore";
const UNAVAILABLE: &str = "place-rebuild-control-unavailable";
/// The longest world name a request takes, in bytes of its lowercase key.
const MAX_WORLD_NAME_BYTES: usize = 255;

/// Who can run a request, as this process sees it now.
struct Runner {
    /// Whether a session holds the `places-derive` lease; `None` when this
    /// process takes no leases or the read failed.
    lease_held: Option<bool>,
    /// The state of this process's own `places-derive` job, if it has one.
    local: Option<JobState>,
}

impl Runner {
    async fn observe(state: &SharedState) -> Self {
        let local = state
            .jobs
            .report()
            .into_iter()
            .find(|job| job.name == derive::JOB_NAME)
            .map(|job| job.state);
        let lease_held = match state.jobs.leases() {
            None => None,
            Some(leases) => derive_control::lease_held(&state.pool, &leases.settings().namespace)
                .await
                .inspect_err(|error| tracing::warn!(%error, "places-derive lease unreadable"))
                .ok(),
        };
        Self { lease_held, local }
    }

    /// No session holds the lease and this process does not compete for it:
    /// a request would wait for a process that does not exist now. A lease
    /// that cannot be read refuses nothing.
    fn absent(&self) -> bool {
        self.lease_held == Some(false)
            && !matches!(self.local, Some(JobState::Running | JobState::Standby))
    }

    fn refused(&self) -> Response {
        AdminEnvelope::error(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "place-derive-not-running", "leaseHeld": false, "worker": derive::JOB_NAME,
                "message": "No process holds the places-derive lease and this process does not run the job, so nothing would answer the request. Nothing is queued; ask again once a process that runs fleet jobs holds the lease. During a deploy the next process takes it within about one lease poll (JOB_LEASE_POLL_MS, 15 s by default): retry in a few seconds.",
            }),
        )
    }
}

fn report(intent: &RebuildIntent) -> Value {
    json!({
        "requestedGeneration": intent.requested_generation,
        "completedGeneration": intent.completed_generation,
        "requestedAt": intent.requested_at,
        "completedAt": intent.completed_at,
        "pending": intent.pending(),
        "worker": derive::JOB_NAME,
    })
}

/// `GET /admin/api/places/rebuild`: the requested and completed generations,
/// the worlds still queued and whether a process holds the job's lease now (a
/// read: open with writes off). The row does not say why a request is
/// pending: `/admin/api/jobs` shows the leaseholder's report of a request
/// that waits after a failed pass.
pub async fn status(_session: AdminSession, State(state): State<SharedState>) -> Response {
    let read = async {
        let intent = derive_control::read(&state.pool).await?;
        let queued_worlds = derive_control::queued_worlds(&state.pool).await?;
        Ok::<_, sqlx::Error>((intent, queued_worlds))
    };
    match read.await {
        Ok((intent, queued_worlds)) => {
            let mut body = report(&intent);
            body["queuedWorlds"] = json!(queued_worlds);
            body["leaseHeld"] = json!(Runner::observe(&state).await.lease_held);
            AdminEnvelope::success(body)
        }
        Err(error) => AdminEnvelope::error(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": UNAVAILABLE, "message": error.to_string() }),
        ),
    }
}

/// `POST /admin/api/places/rebuild`: asks for a full derive pass now, the
/// pass the job runs on its interval. After a failed pass the request waits
/// for the job's own retry instead. Refused while no process runs the job.
pub async fn rebuild(session: AdminSession, State(state): State<SharedState>) -> Response {
    if let Some(refused) = ops_refused(state.settings.writes_enabled) {
        return refused;
    }
    let runner = Runner::observe(&state).await;
    if runner.absent() {
        return runner.refused();
    }
    let outcome = edit_audited(&state, &session, DOMAIN, "places.rebuild", None, |conn| {
        Box::pin(async move {
            let intent = derive_control::request(conn).await?;
            let detail = json!({ "requestedGeneration": intent.requested_generation });
            Ok((intent, detail))
        })
    })
    .await;
    match outcome {
        Ok(intent) => {
            let mut body = report(&intent);
            body["rebuild"] = json!("queued");
            body["scope"] = json!("catalogue");
            body["statusPath"] = json!(REBUILD_PATH);
            body["leaseHeld"] = json!(runner.lease_held);
            AdminEnvelope::success(body)
        }
        Err(error) => control_error(UNAVAILABLE, error, REBUILD_PATH),
    }
}

#[derive(Deserialize)]
pub struct WorldReq {
    #[serde(default, alias = "worldName")]
    pub world_name: String,
}

/// `POST /admin/api/places/rebuild-world`: queues one world this node
/// publishes for the refresh a committed Worlds edit asks for. A world this
/// node only mirrors, or does not know, is refused and nothing is queued: the
/// queue rebuilds a listing from this node's own world and scene rows. The
/// body is read after the writes switch, so a bad one answers the envelope.
pub async fn rebuild_world(
    session: AdminSession,
    State(state): State<SharedState>,
    body: Result<Json<WorldReq>, JsonRejection>,
) -> Response {
    if let Some(refused) = ops_refused(state.settings.writes_enabled) {
        return refused;
    }
    let req = match body {
        Ok(Json(req)) => req,
        Err(rejection) => {
            return AdminEnvelope::error(
                rejection.status(),
                json!({ "error": "invalid-body", "message": rejection.body_text() }),
            );
        }
    };
    let world = match WorldName::parse(&req.world_name) {
        Ok(world) if world.key().len() <= MAX_WORLD_NAME_BYTES => world,
        _ => {
            return AdminEnvelope::error(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid-world-name", "maxBytes": MAX_WORLD_NAME_BYTES }),
            );
        }
    };
    let runner = Runner::observe(&state).await;
    if runner.absent() {
        return runner.refused();
    }
    let name = world.key().to_string();
    let outcome = edit_audited(
        &state,
        &session,
        DOMAIN,
        "places.rebuild.world",
        Some(world.key()),
        move |conn| {
            Box::pin(async move {
                let found = derive_control::request_world(conn, &name).await?;
                let (outcome, result) = match &found {
                    WorldRebuild::Queued => ("queued", "ok"),
                    WorldRebuild::Mirrored(_) => ("mirrored", "refused"),
                    WorldRebuild::Unknown => ("unknown", "not-found"),
                };
                let detail = json!({ "world": name, "outcome": outcome });
                Ok((found, (detail, result)))
            })
        },
    )
    .await;
    let world = world.key();
    match outcome {
        Ok(WorldRebuild::Queued) => AdminEnvelope::success(json!({
            "rebuild": "queued", "scope": "world", "world": world,
            "covers": "worlds-this-node-publishes",
            "worker": derive::JOB_NAME, "statusPath": REBUILD_PATH,
            "leaseHeld": runner.lease_held,
        })),
        Ok(WorldRebuild::Mirrored(source)) => AdminEnvelope::error(
            StatusCode::CONFLICT,
            json!({
                "error": "world-not-published-here", "world": world, "mirrorSource": source,
                "message": "This node mirrors the world, so its listing comes from the places mirror. A world rebuild covers the worlds this node publishes.",
            }),
        ),
        Ok(WorldRebuild::Unknown) => AdminEnvelope::error(
            StatusCode::NOT_FOUND,
            json!({
                "error": "world-not-found", "world": world,
                "message": "This node holds no world of that name. A world rebuild covers the worlds this node publishes.",
            }),
        ),
        Err(error) => control_error(UNAVAILABLE, error, REBUILD_PATH),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::places::derive::DeriveScope;
    use crate::jobs::Jobs;
    use crate::jobs::LeaseSettings;
    use crate::ops::admin::router;
    use crate::ops::admin::tests::{HOST, admin_state, audit_rows, lazy_pool, minted_cookie, send};
    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, header};
    use sqlx::PgPool;
    use std::sync::Arc;
    use std::time::Duration;
    use tower::ServiceExt;

    const ADMIN: &str = "0x00000000000000000000000000000000000000aa";
    const STRANGER: &str = "0x00000000000000000000000000000000000000bb";

    /// The console of one process: its router, an operator's cookie and the
    /// cookie of a wallet outside the allowlist.
    async fn console(pool: PgPool, writes_enabled: bool) -> (Router, String, String) {
        console_with(pool, writes_enabled, Jobs::new()).await
    }

    /// [`console`] over a process whose job runner is `jobs`.
    async fn console_with(
        pool: PgPool,
        writes_enabled: bool,
        jobs: Jobs,
    ) -> (Router, String, String) {
        let mut state = admin_state(pool, writes_enabled, ADMIN, None).await;
        state.jobs = Arc::new(jobs);
        let (cookie, stranger) = (
            minted_cookie(&state, ADMIN),
            minted_cookie(&state, STRANGER),
        );
        (router(SharedState::from(state)), cookie, stranger)
    }

    async fn call(
        app: &Router,
        method: &str,
        path: &str,
        cookie: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, _, body) = send(app, method, path, &[("cookie", cookie)], body).await;
        (status, body)
    }

    /// A request with `body` verbatim and the content type given, if any.
    async fn raw(
        app: &Router,
        path: &str,
        cookie: &str,
        content_type: Option<&str>,
        body: &'static str,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .header(header::HOST, HOST)
            .header(header::COOKIE, cookie);
        if let Some(content_type) = content_type {
            req = req.header(header::CONTENT_TYPE, content_type);
        }
        let resp = app
            .clone()
            .oneshot(req.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, body)
    }

    async fn queued(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT world_name FROM explore.world_place_updates ORDER BY world_name")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    const ROUTES: [(&str, &str); 3] = [
        ("GET", REBUILD_PATH),
        ("POST", REBUILD_PATH),
        ("POST", REBUILD_WORLD_PATH),
    ];

    #[tokio::test]
    async fn the_rebuild_routes_are_403_without_an_allowlisted_session() {
        let (app, _, stranger) = console(lazy_pool(), true).await;
        let body = json!({ "world_name": "held.dcl.eth" });
        for (method, path) in ROUTES {
            let (status, _, _) = send(&app, method, path, &[], Some(body.clone())).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{method} {path} without a cookie"
            );
            let (status, _) = call(&app, method, path, &stranger, Some(body.clone())).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{method} {path} outside the allowlist"
            );
        }
    }

    #[tokio::test]
    async fn requests_are_refused_while_operator_writes_are_off_and_the_status_stays_readable() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ('held.dcl.eth')")
            .execute(&pool)
            .await
            .unwrap();
        let (app, cookie, _) = console(pool.clone(), false).await;
        let body = json!({ "world_name": "held.dcl.eth" });
        for path in [REBUILD_PATH, REBUILD_WORLD_PATH] {
            let (status, answer) = call(&app, "POST", path, &cookie, Some(body.clone())).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {answer}");
            assert_eq!(answer["body"]["error"], "writes-disabled", "{path}");
        }
        let (status, answer) = call(&app, "GET", REBUILD_PATH, &cookie, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["body"]["requestedGeneration"], 0);
        assert_eq!(answer["body"]["pending"], false);
        assert_eq!(answer["body"]["queuedWorlds"], 0);
        assert!(queued(&pool).await.is_empty());
        assert!(audit_rows(&pool, ADMIN).await.is_empty());
    }

    /// Asked of one process and read from another; the status shows the
    /// request pending until the derive job's pass completes it.
    #[tokio::test]
    async fn a_rebuild_request_is_audited_and_reported_until_a_pass_completes_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(6).await else {
            return;
        };
        let other = PgPool::connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let (app, cookie, _) = console(pool.clone(), true).await;
        let (replica, replica_cookie, _) = console(other.clone(), true).await;

        let (status, answer) = call(&app, "POST", REBUILD_PATH, &cookie, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["ok"], true);
        let body = &answer["body"];
        assert_eq!(body["rebuild"], "queued");
        assert_eq!(body["scope"], "catalogue");
        assert_eq!(body["requestedGeneration"], 1);
        assert_eq!(body["completedGeneration"], 0);
        assert_eq!(body["pending"], true);
        assert_eq!(body["worker"], "places-derive");
        assert_eq!(body["statusPath"], REBUILD_PATH);
        assert!(body["leaseHeld"].is_null(), "this process takes no leases");

        let (status, answer) = call(&replica, "GET", REBUILD_PATH, &replica_cookie, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["body"]["requestedGeneration"], 1);
        assert_eq!(answer["body"]["pending"], true);
        assert!(answer["body"]["requestedAt"].is_string());
        assert!(answer["body"]["completedAt"].is_null());
        let rows = audit_rows(&pool, ADMIN).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (
                rows[0].domain.as_str(),
                rows[0].action.as_str(),
                rows[0].result.as_str()
            ),
            ("explore", "places.rebuild", "ok")
        );
        assert_eq!(rows[0].detail["requestedGeneration"], 1);
        // The jobs report carries the generations too.
        let (status, answer) =
            call(&replica, "GET", "/admin/api/jobs", &replica_cookie, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            answer["body"]["placeRebuildIntent"]["requestedGeneration"],
            1
        );
        assert_eq!(
            answer["body"]["placeRebuildIntent"]["completedGeneration"],
            0
        );

        let jobs = Jobs::new().with_first_pass_now(true);
        crate::explore::places::derive::spawn_job(
            &jobs,
            other.clone(),
            DeriveScope::Local,
            Duration::from_secs(3600),
            "/content".into(),
            None,
            None,
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (_, answer) = call(&app, "GET", REBUILD_PATH, &cookie, None).await;
                if answer["body"]["pending"] == false {
                    assert_eq!(answer["body"]["completedGeneration"], 1);
                    assert!(answer["body"]["completedAt"].is_string());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the derive job's pass completes the request");
        jobs.shutdown(Duration::from_secs(3)).await;
        other.close().await;
    }

    #[tokio::test]
    async fn a_world_rebuild_queues_exactly_that_world_and_refuses_one_it_cannot_rebuild() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO worlds.worlds (name, mirror_source) VALUES ('held.dcl.eth', NULL),
                 ('other.dcl.eth', NULL), ('copied.dcl.eth', 'https://worlds.example.com')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let (app, cookie, _) = console(pool.clone(), true).await;
        let ask = |name: &'static str| {
            let (app, cookie) = (app.clone(), cookie.clone());
            async move {
                let body = json!({ "world_name": name });
                call(&app, "POST", REBUILD_WORLD_PATH, &cookie, Some(body)).await
            }
        };

        let (status, answer) = ask(" Held.DCL.eth ").await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["body"]["rebuild"], "queued");
        assert_eq!(answer["body"]["scope"], "world");
        assert_eq!(answer["body"]["world"], "held.dcl.eth");
        assert_eq!(answer["body"]["covers"], "worlds-this-node-publishes");
        assert_eq!(queued(&pool).await, ["held.dcl.eth"]);

        let (status, answer) = ask("copied.dcl.eth").await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["ok"], false);
        assert_eq!(answer["body"]["error"], "world-not-published-here");
        assert_eq!(answer["body"]["mirrorSource"], "https://worlds.example.com");
        let (status, answer) = ask("absent.dcl.eth").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        assert_eq!(answer["body"]["error"], "world-not-found");
        let long: &'static str = Box::leak(format!("{}.dcl.eth", "a".repeat(248)).into_boxed_str());
        assert_eq!(long.len(), 256);
        for invalid in ["", "two words.dcl.eth", long] {
            let (status, answer) = ask(invalid).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid:?}: {answer}");
            assert_eq!(answer["body"]["error"], "invalid-world-name");
        }
        assert_eq!(
            queued(&pool).await,
            ["held.dcl.eth"],
            "a refusal queues nothing"
        );

        let (_, answer) = call(&app, "GET", REBUILD_PATH, &cookie, None).await;
        assert_eq!(answer["body"]["queuedWorlds"], 1);
        assert_eq!(answer["body"]["pending"], false, "no full pass was asked");
        let rows = audit_rows(&pool, ADMIN).await;
        assert_eq!(
            rows.iter()
                .map(|r| (r.target.as_deref(), r.action.as_str(), r.result.as_str()))
                .collect::<Vec<_>>(),
            [
                (Some("absent.dcl.eth"), "places.rebuild.world", "not-found"),
                (Some("copied.dcl.eth"), "places.rebuild.world", "refused"),
                (Some("held.dcl.eth"), "places.rebuild.world", "ok"),
            ]
        );
        // The longest name a request takes.
        let (status, answer) = ask(&long[1..]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    }

    #[tokio::test]
    async fn a_bad_world_request_body_answers_the_envelope_with_writes_on_and_off() {
        for writes_enabled in [true, false] {
            let (app, cookie, _) = console(lazy_pool(), writes_enabled).await;
            let cases = [
                (
                    Some("application/json"),
                    "{\"world_name\": ",
                    StatusCode::BAD_REQUEST,
                ),
                (
                    Some("application/json"),
                    "{\"world_name\": 5}",
                    StatusCode::UNPROCESSABLE_ENTITY,
                ),
                (
                    None,
                    "{\"world_name\": \"held.dcl.eth\"}",
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ),
            ];
            for (content_type, body, status) in cases {
                let (answered, answer) =
                    raw(&app, REBUILD_WORLD_PATH, &cookie, content_type, body).await;
                let (status, error) = if writes_enabled {
                    (status, "invalid-body")
                } else {
                    (StatusCode::SERVICE_UNAVAILABLE, "writes-disabled")
                };
                assert_eq!(answered, status, "{content_type:?} {body}: {answer}");
                assert_eq!(answer["ok"], false, "{answer}");
                assert_eq!(answer["status"], status.as_u16());
                assert_eq!(answer["body"]["error"], error);
            }
        }
    }

    /// An API replica (fleet jobs off) is refused while no process holds the
    /// lease, and queues once another process holds it.
    #[tokio::test]
    async fn requests_are_refused_while_no_process_holds_the_derive_lease() {
        let Some(pool) = crate::db::scratch::isolated_pool(6).await else {
            return;
        };
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ('held.dcl.eth')")
            .execute(&pool)
            .await
            .unwrap();
        let settings = LeaseSettings {
            namespace: format!("place-rebuild-{}", uuid::Uuid::new_v4()),
            ..Default::default()
        };
        let replica = Jobs::with_leases(pool.clone(), settings.clone()).with_fleet_jobs(false);
        let (app, cookie, _) = console_with(pool.clone(), true, replica).await;
        let world = json!({ "world_name": "held.dcl.eth" });

        for (path, body) in [
            (REBUILD_PATH, None),
            (REBUILD_WORLD_PATH, Some(world.clone())),
        ] {
            let (status, answer) = call(&app, "POST", path, &cookie, body).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {answer}");
            assert_eq!(
                answer["body"]["error"], "place-derive-not-running",
                "{path}"
            );
            assert_eq!(answer["body"]["leaseHeld"], false);
            let message = answer["body"]["message"].as_str().unwrap_or_default();
            assert!(message.contains("retry in a few seconds"), "{message}");
        }
        let (_, answer) = call(&app, "GET", REBUILD_PATH, &cookie, None).await;
        assert_eq!(answer["body"]["leaseHeld"], false, "{answer}");
        assert_eq!(answer["body"]["requestedGeneration"], 0);
        assert!(queued(&pool).await.is_empty());
        assert!(audit_rows(&pool, ADMIN).await.is_empty());

        // Another process takes the lease.
        let other = PgPool::connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let primary = Jobs::with_leases(other.clone(), settings);
        let lease = primary
            .leases()
            .unwrap()
            .try_acquire(derive::JOB_NAME)
            .await
            .unwrap()
            .unwrap();
        for (path, body) in [
            (REBUILD_PATH, None),
            (REBUILD_WORLD_PATH, Some(world.clone())),
        ] {
            let (status, answer) = call(&app, "POST", path, &cookie, body).await;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
            assert_eq!(answer["body"]["rebuild"], "queued", "{path}");
            assert_eq!(answer["body"]["leaseHeld"], true, "{path}");
        }
        let (_, answer) = call(&app, "GET", REBUILD_PATH, &cookie, None).await;
        assert_eq!(answer["body"]["leaseHeld"], true, "{answer}");
        assert_eq!(answer["body"]["requestedGeneration"], 1);
        assert_eq!(queued(&pool).await, ["held.dcl.eth"]);
        lease.release().await;
        primary.shutdown(Duration::from_secs(3)).await;
        other.close().await;
    }

    /// A process whose own job waits for the lease runs a request once it
    /// takes the lease, so it accepts one while no session holds the lease:
    /// the moment between one leaseholder leaving and the next taking over.
    #[tokio::test]
    async fn a_process_whose_derive_job_waits_for_the_lease_accepts_requests() {
        let Some(pool) = crate::db::scratch::isolated_pool(6).await else {
            return;
        };
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ('held.dcl.eth')")
            .execute(&pool)
            .await
            .unwrap();
        // A standby asks again only after a long poll, so the lease stays
        // free for the whole test once the other process releases it.
        let settings = LeaseSettings {
            namespace: format!("place-rebuild-{}", uuid::Uuid::new_v4()),
            poll: Duration::from_secs(600),
            ..Default::default()
        };
        let other = PgPool::connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let holder = Jobs::with_leases(other.clone(), settings.clone());
        let lease = holder
            .leases()
            .unwrap()
            .try_acquire(derive::JOB_NAME)
            .await
            .unwrap()
            .unwrap();
        let jobs = Jobs::with_leases(pool.clone(), settings);
        jobs.spawn_leased(derive::JOB_NAME, |ctx| async move {
            ctx.cancel.cancelled().await;
            Ok(())
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !jobs
                .report()
                .iter()
                .any(|job| job.name == derive::JOB_NAME && job.state == JobState::Standby)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the job waits for the lease the other process holds");
        lease.release().await;
        let (app, cookie, _) = console_with(pool.clone(), true, jobs).await;

        let world = json!({ "world_name": "held.dcl.eth" });
        for (path, body) in [
            (REBUILD_PATH, None),
            (REBUILD_WORLD_PATH, Some(world.clone())),
        ] {
            let (status, answer) = call(&app, "POST", path, &cookie, body).await;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
            assert_eq!(answer["body"]["rebuild"], "queued", "{path}");
            assert_eq!(answer["body"]["leaseHeld"], false, "{path}");
        }
        let (_, answer) = call(&app, "GET", REBUILD_PATH, &cookie, None).await;
        assert_eq!(answer["body"]["requestedGeneration"], 1, "{answer}");
        assert_eq!(queued(&pool).await, ["held.dcl.eth"]);
        holder.shutdown(Duration::from_secs(3)).await;
        other.close().await;
    }

    /// A lease read that fails is no evidence that nothing runs the job, so
    /// an API replica (fleet jobs off) still records the request.
    #[tokio::test]
    async fn a_lease_that_cannot_be_read_refuses_nothing() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ('held.dcl.eth')")
            .execute(&pool)
            .await
            .unwrap();
        // PostgreSQL rejects a NUL byte in text, so every read of this
        // namespace's lease fails while the rest of the database answers.
        let settings = LeaseSettings {
            namespace: "place-rebuild\0unreadable".to_string(),
            ..Default::default()
        };
        let replica = Jobs::with_leases(pool.clone(), settings).with_fleet_jobs(false);
        let (app, cookie, _) = console_with(pool.clone(), true, replica).await;

        let world = json!({ "world_name": "held.dcl.eth" });
        for (path, body) in [
            (REBUILD_PATH, None),
            (REBUILD_WORLD_PATH, Some(world.clone())),
        ] {
            let (status, answer) = call(&app, "POST", path, &cookie, body).await;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
            assert_eq!(answer["body"]["rebuild"], "queued", "{path}");
            assert!(answer["body"]["leaseHeld"].is_null(), "{path}: {answer}");
        }
        let (_, answer) = call(&app, "GET", REBUILD_PATH, &cookie, None).await;
        assert!(answer["body"]["leaseHeld"].is_null(), "{answer}");
        assert_eq!(answer["body"]["requestedGeneration"], 1);
        assert_eq!(queued(&pool).await, ["held.dcl.eth"]);
    }
}
