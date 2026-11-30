//! The API against the CLI's contract (js-sdk-toolchain `scene-insights` client): signed
//! requests from a scoped login, a fake node (content, worlds, LAND routes) and a fake store
//! that records every query. Field names, statuses and SSE framing are the ones the client reads.

#![allow(clippy::unwrap_used, reason = "test support")]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use dcl_auth::Wallet;
use dcl_auth::request::create_payload;
use dcl_auth::scoped_login::ScopedLoginGrant;
use http_body_util::BodyExt;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tower::ServiceExt;

use catalyst_scene_insights::access::Access;
use catalyst_scene_insights::api::{AppState, Telemetry, health_router, router};
use catalyst_scene_insights::auth::Verifiers;
use catalyst_scene_insights::cursor::TailPosition;
use catalyst_scene_insights::store::{Store, StoreConfig};
use catalyst_scene_insights::tail::TailSettings;
use catalyst_scene_insights::upstream::{Upstream, UpstreamUrls};

const EVENT: &str = "6f1c2a7e-0000-4000-8000-000000000001";
/// The scene source the harness serves: every query must bind it.
const SOURCE: &str = "example-source";

/// A recorded store query: its SQL and parameters.
#[derive(Debug, Clone)]
struct Recorded {
    sql: String,
    params: HashMap<String, String>,
}

/// The fake store: answers by the first rule whose pattern the SQL contains.
#[derive(Default)]
struct FakeStore {
    queries: Vec<Recorded>,
    /// (pattern, status, body); a rule with `once` is removed after use.
    rules: Vec<(String, u16, String, bool)>,
}

/// The fake node.
#[derive(Default)]
struct FakeNode {
    genesis: Option<Value>,
    world_scenes: Vec<Value>,
    world_permissions: Value,
    granted: Vec<String>,
    land: Value,
    calls: usize,
}

struct Harness {
    app: Router,
    health: Router,
    store: Arc<Mutex<FakeStore>>,
    node: Arc<Mutex<FakeNode>>,
    member: Wallet,
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

async fn store_handler(
    State(store): State<Arc<Mutex<FakeStore>>>,
    RawQuery(query): RawQuery,
    body: String,
) -> Response {
    let params: HashMap<String, String> = url_pairs(query.as_deref().unwrap_or(""));
    let mut store = store.lock();
    store.queries.push(Recorded {
        sql: body.clone(),
        params,
    });
    let found = store
        .rules
        .iter()
        .position(|(pattern, ..)| body.contains(pattern.as_str()));
    match found {
        Some(i) => {
            let (_, status, answer, once) = store.rules[i].clone();
            if once {
                store.rules.remove(i);
            }
            let mut response =
                (StatusCode::from_u16(status).unwrap(), answer.clone()).into_response();
            if status != 200
                && let Some(code) = answer
                    .strip_prefix("Code: ")
                    .and_then(|r| r.split('.').next())
            {
                response
                    .headers_mut()
                    .insert("x-clickhouse-exception-code", code.parse().unwrap());
            }
            response
        }
        None => (StatusCode::OK, String::new()).into_response(),
    }
}

fn url_pairs(query: &str) -> HashMap<String, String> {
    reqwest::Url::parse(&format!("http://x/?{query}"))
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn node_router(node: Arc<Mutex<FakeNode>>) -> Router {
    Router::new()
        .route(
            "/content/entities/active",
            post(|State(n): State<Arc<Mutex<FakeNode>>>, body: String| async move {
                let mut n = n.lock();
                n.calls += 1;
                let pointer: Value = serde_json::from_str(&body).unwrap();
                let pointer = pointer["pointers"][0].as_str().unwrap().to_owned();
                let hit = n.genesis.clone().filter(|e| {
                    e["metadata"]["scene"]["parcels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p == &json!(pointer))
                });
                axum::Json(json!(hit.into_iter().collect::<Vec<_>>()))
            }),
        )
        .route(
            "/worlds-content-server/world/{name}/scenes",
            get(|State(n): State<Arc<Mutex<FakeNode>>>| async move {
                let n = n.lock();
                axum::Json(json!({ "scenes": n.world_scenes.iter().take(2).collect::<Vec<_>>(), "total": n.world_scenes.len() }))
            })
            .post(|State(n): State<Arc<Mutex<FakeNode>>>, body: String| async move {
                let n = n.lock();
                let asked: Value = serde_json::from_str(&body).unwrap();
                let parcel = asked["coordinates"][0].clone();
                let hits: Vec<_> = n
                    .world_scenes
                    .iter()
                    .filter(|s| s["parcels"].as_array().unwrap().contains(&parcel))
                    .cloned()
                    .collect();
                axum::Json(json!({ "scenes": hits, "total": hits.len() }))
            }),
        )
        .route(
            "/worlds-content-server/world/{name}/permissions",
            get(|State(n): State<Arc<Mutex<FakeNode>>>| async move {
                axum::Json(n.lock().world_permissions.clone())
            }),
        )
        .route(
            "/worlds-content-server/world/{name}/permissions/deployment/address/{address}/parcels",
            get(|State(n): State<Arc<Mutex<FakeNode>>>| async move {
                let n = n.lock();
                axum::Json(json!({ "total": n.granted.len(), "parcels": n.granted }))
            }),
        )
        .route(
            "/lambdas/users/{address}/parcels/{x}/{y}/permissions",
            get(
                |State(n): State<Arc<Mutex<FakeNode>>>, Path((address, x, y)): Path<(String, String, String)>| async move {
                    let n = n.lock();
                    let flags = n.land.get(format!("{address}@{x},{y}")).cloned();
                    match flags {
                        Some(flags) => axum::Json(flags).into_response(),
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        )
        .with_state(node)
}

fn genesis_entity(member: &Wallet) -> Value {
    json!({
        "id": "bafygenesis",
        "type": "scene",
        "pointers": ["-12,80", "-12,81"],
        "metadata": {
            "scene": { "base": "-12,80", "parcels": ["-12,80", "-12,81"] },
            "logsPermissions": [member.address()]
        }
    })
}

fn world_entry(entity_id: &str, base: &str, parcels: &[&str]) -> Value {
    json!({
        "worldName": "boedo.dcl.eth",
        "entityId": entity_id,
        "parcels": parcels,
        "entity": { "id": entity_id, "metadata": { "scene": { "base": base, "parcels": parcels } } }
    })
}

async fn harness_with(settings: TailSettings, cache: Duration) -> Harness {
    let store = Arc::new(Mutex::new(FakeStore::default()));
    let store_url = serve(
        Router::new()
            .route("/", post(store_handler))
            .with_state(store.clone()),
    )
    .await;
    let member = Wallet::random().unwrap();
    let node = Arc::new(Mutex::new(FakeNode {
        genesis: Some(genesis_entity(&member)),
        world_permissions: json!({ "permissions": {}, "summary": {} }),
        land: json!({}),
        ..FakeNode::default()
    }));
    let node_url = serve(node_router(node.clone())).await;
    let upstream = Upstream::new(UpstreamUrls {
        content: format!("{node_url}/content"),
        worlds: format!("{node_url}/worlds-content-server"),
        lambdas: format!("{node_url}/lambdas"),
    })
    .unwrap();
    let state = Arc::new(AppState::new(
        Verifiers::new(None).unwrap(),
        Access::new(upstream, cache),
        Store::new(StoreConfig {
            url: store_url,
            user: "reader".into(),
            password: "example-password".into(),
            database: "scene_telemetry".into(),
            max_concurrent: 4,
            query_timeout: Duration::from_secs(5),
        })
        .unwrap(),
        Telemetry {
            source: SOURCE.into(),
            metrics_service: None,
        },
        settings,
        10,
        1000,
    ));
    Harness {
        app: router(state.clone()),
        health: health_router(state),
        store,
        node,
        member,
    }
}

async fn harness() -> Harness {
    harness_with(TailSettings::default(), Duration::from_secs(60)).await
}

fn grant(operation: &str) -> ScopedLoginGrant {
    ScopedLoginGrant {
        service: "insights".into(),
        operation: operation.into(),
        resource: None,
    }
}

/// A request signed as the CLI signs it: a scoped login for the three insights operations.
fn signed(wallet: &Wallet, url: &str, metadata: &str, operations: &[&str]) -> Request<Body> {
    let grants: Vec<_> = operations.iter().map(|o| grant(o)).collect();
    signed_with(wallet, url, metadata, &grants)
}

fn signed_with(
    wallet: &Wallet,
    url: &str,
    metadata: &str,
    grants: &[ScopedLoginGrant],
) -> Request<Body> {
    let path = url.split('?').next().unwrap();
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let ephemeral = Wallet::random().unwrap();
    let expiration = chrono::Utc::now().timestamp_millis() + 12 * 3_600_000 - 60_000;
    let payload = create_payload("GET", path, &timestamp, metadata);
    let chain =
        dcl_auth::create_scoped_auth_chain(wallet, &ephemeral, expiration, grants, &payload)
            .unwrap();
    let mut builder = Request::get(url)
        .header("x-identity-timestamp", &timestamp)
        .header("x-identity-metadata", metadata);
    for (i, link) in chain.as_array().unwrap().iter().enumerate() {
        builder = builder.header(format!("x-identity-auth-chain-{i}"), link.to_string());
    }
    builder.body(Body::empty()).unwrap()
}

const ALL: &[&str] = &["logs-read", "metrics-read", "executions-read"];
const GENESIS: &str = r#"{"parcel":"-12,81","realmName":"main"}"#;
const WORLD: &str = r#"{"sceneId":"boedo.dcl.eth","realmName":"boedo.dcl.eth"}"#;

async fn call(
    app: &Router,
    request: Request<Body>,
) -> (StatusCode, HashMap<String, String>, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
        .collect();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

fn log_row(id: &str, ts_ns: i64, message: &str) -> String {
    json!({
        "event_id": id, "ts_ns": ts_ns, "seq": 1, "level": 3, "source": "scene",
        "execution_id": "exec-1", "entity_id": "bafygenesis", "message": message, "truncated": 0,
        "inserted_ms": ts_ns / 1_000_000
    })
    .to_string()
}

fn rule(h: &Harness, pattern: &str, status: u16, body: &str, once: bool) {
    h.store
        .lock()
        .rules
        .push((pattern.into(), status, body.into(), once));
}

#[tokio::test]
async fn logs_are_read_under_the_scene_key_of_the_deployed_base_parcel() {
    let h = harness().await;
    let rows = [
        log_row(EVENT, 1_790_000_000_000_000_000, "boom"),
        log_row(
            "00000000-0000-0000-0000-000000000000",
            1_789_999_999_000_000_000,
            "older",
        ),
    ]
    .join("\n");
    rule(&h, "FROM scene_logs", 200, &rows, false);
    // A query string naming another scene is ignored: the scene is the signed metadata's.
    let url = "/v1/logs?limit=1&level=warn&q=bo%25om&source=scene,stderr&sceneKey=genesis:0,0";
    let (status, _, body) = call(&h.app, signed(&h.member, url, GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["sceneKey"], "genesis:-12,80");
    assert_eq!(body["logs"].as_array().unwrap().len(), 1);
    let entry = &body["logs"][0];
    assert_eq!(entry["id"], EVENT);
    assert_eq!(entry["level"], "error");
    assert_eq!(entry["source"], "scene");
    assert_eq!(entry["executionId"], "exec-1");
    assert_eq!(entry["entityId"], "bafygenesis");
    assert_eq!(entry["truncated"], false);
    assert!(entry["timestamp"].as_str().unwrap().ends_with('Z'));
    assert!(body["retentionStart"].is_string());
    let cursor = body["nextCursor"].as_str().unwrap().to_owned();

    let q = h.store.lock().queries.last().cloned().unwrap();
    assert_eq!(q.params["param_scene_key"], "genesis:-12,80");
    assert_eq!(q.params["param_scene_source"], SOURCE);
    assert_eq!(q.params["param_limit"], "2");
    assert_eq!(q.params["param_min_level"], "2");
    // Sent in the store's escaped form: `\%` arrives as the LIKE escape it is.
    assert_eq!(q.params["param_pattern"], "%bo\\\\%om%");
    assert_eq!(q.params["param_sources"], "['scene','stderr']");
    assert_eq!(q.params["database"], "scene_telemetry");
    assert!(!q.params.values().any(|v| v.contains("example-password")));

    // The next page positions after the cursor, still under the authorized key.
    let url = format!("/v1/logs?order=asc&cursor={cursor}");
    let (status, _, _) = call(&h.app, signed(&h.member, &url, GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::OK);
    let q = h.store.lock().queries.last().cloned().unwrap();
    assert_eq!(q.params["param_scene_key"], "genesis:-12,80");
    assert_eq!(q.params["param_scene_source"], SOURCE);
    assert_eq!(q.params["param_c_id"], EVENT);
    assert!(q.sql.contains(") > ({c_ts:Int64}"));

    let (status, _, body) = call(
        &h.app,
        signed(&h.member, "/v1/logs?cursor=junk", GENESIS, ALL),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "Invalid cursor"
    );
}

#[tokio::test]
async fn refusals_carry_the_status_and_reason_the_cli_maps() {
    let h = harness().await;
    let stranger = Wallet::random().unwrap();
    let (status, _, body) = call(&h.app, signed(&stranger, "/v1/logs", GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        serde_json::from_str::<Value>(&body).unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("no access")
    );

    // A base-parcel manager reads without a logsPermissions entry.
    let manager = Wallet::random().unwrap();
    h.node.lock().land = json!({ format!("{}@-12,80", manager.address()): { "owner": false, "operator": false, "updateOperator": false, "updateManager": true, "approvedForAll": false } });
    let (status, _, _) = call(&h.app, signed(&manager, "/v1/executions", GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::OK);

    // No scene at the parcel.
    let (status, _, _) = call(
        &h.app,
        signed(
            &h.member,
            "/v1/logs",
            r#"{"parcel":"5,5","realmName":"main"}"#,
            ALL,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The login must grant the route's operation.
    let (status, _, _) = call(
        &h.app,
        signed(&h.member, "/v1/metrics", GENESIS, &["logs-read"]),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A grant bound to a resource never opens these routes, which name none.
    let bound = ScopedLoginGrant {
        resource: Some("scene:bafyother".into()),
        ..grant("logs-read")
    };
    let (status, _, _) = call(
        &h.app,
        signed_with(&h.member, "/v1/logs", GENESIS, &[bound]),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A signature over another path.
    let mut request = signed(&h.member, "/v1/executions", GENESIS, ALL);
    *request.uri_mut() = "/v1/logs".parse().unwrap();
    let (status, _, _) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Metadata changed after signing.
    let mut request = signed(&h.member, "/v1/logs", GENESIS, ALL);
    request.headers_mut().insert(
        "x-identity-metadata",
        r#"{"parcel":"0,0","realmName":"main"}"#.parse().unwrap(),
    );
    let (status, _, _) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // No metadata at all.
    let (status, _, _) = call(
        &h.app,
        Request::get("/v1/logs").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn world_access_follows_owner_and_collaborator_coverage() {
    let h = harness().await;
    let owner = Wallet::random().unwrap();
    let wide = Wallet::random().unwrap();
    let partial = Wallet::random().unwrap();
    {
        let mut n = h.node.lock();
        n.world_scenes = vec![world_entry("bafyworld", "1,1", &["1,1", "1,2"])];
        n.world_permissions = json!({
            "owner": owner.address(),
            "summary": {
                wide.address(): [{"permission": "deployment", "world_wide": true}],
                partial.address(): [{"permission": "deployment", "world_wide": false, "parcel_count": 1}],
            }
        });
        n.granted = vec!["1,1".into()];
    }
    for (who, expected) in [(&owner, 200), (&wide, 200), (&partial, 403)] {
        let (status, _, body) = call(&h.app, signed(who, "/v1/executions", WORLD, ALL)).await;
        assert_eq!(status.as_u16(), expected, "{body}");
    }
    let q = h.store.lock().queries.last().cloned().unwrap();
    assert_eq!(q.params["param_scene_key"], "world:boedo.dcl.eth:1,1");
    assert_eq!(q.params["param_scene_source"], SOURCE);

    // Covering every parcel of the scene is enough (after the decision cache).
    let h = harness_with(TailSettings::default(), Duration::from_millis(1)).await;
    {
        let mut n = h.node.lock();
        n.world_scenes = vec![world_entry("bafyworld", "1,1", &["1,1", "1,2"])];
        n.world_permissions = json!({ "summary": { partial.address(): [{"permission": "deployment", "world_wide": false}] } });
        n.granted = vec!["1,2".into(), "1,1".into(), "9,9".into()];
    }
    let (status, _, _) = call(&h.app, signed(&partial, "/v1/executions", WORLD, ALL)).await;
    assert_eq!(status, StatusCode::OK);

    // Several scenes and no parcel: name one.
    h.node
        .lock()
        .world_scenes
        .push(world_entry("bafyother", "5,5", &["5,5"]));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (status, _, _) = call(&h.app, signed(&owner, "/v1/executions", WORLD, ALL)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    h.node.lock().world_permissions = json!({ "owner": owner.address(), "summary": {} });
    let with_parcel = r#"{"sceneId":"boedo.dcl.eth","realmName":"boedo.dcl.eth","parcel":"5,5"}"#;
    let (status, _, _) = call(&h.app, signed(&owner, "/v1/executions", with_parcel, ALL)).await;
    assert_eq!(status, StatusCode::OK);
    let q = h.store.lock().queries.last().cloned().unwrap();
    assert_eq!(q.params["param_scene_key"], "world:boedo.dcl.eth:5,5");
    assert_eq!(q.params["param_scene_source"], SOURCE);
}

#[tokio::test]
async fn store_failures_map_to_timeout_busy_and_unavailable() {
    let h = harness().await;
    for (answer, status, retry) in [
        ("Code: 159. DB::Exception: Timeout exceeded", 504, None),
        (
            "Code: 202. DB::Exception: Too many simultaneous queries",
            429,
            Some("1"),
        ),
        (
            "Code: 516. DB::Exception: Authentication failed",
            503,
            Some("5"),
        ),
    ] {
        rule(&h, "FROM scene_logs", 500, answer, true);
        let (got, headers, body) = call(&h.app, signed(&h.member, "/v1/logs", GENESIS, ALL)).await;
        assert_eq!(got.as_u16(), status, "{body}");
        assert_eq!(headers.get("retry-after").map(String::as_str), retry);
        assert!(serde_json::from_str::<Value>(&body).unwrap()["error"].is_string());
    }
}

#[tokio::test]
async fn metric_series_fill_every_bucket() {
    let h = harness().await;
    let from = (chrono::Utc::now().timestamp_millis() - 600_000) / 10_000 * 10_000;
    rule(&h, "FROM otel_metrics_gauge", 200, "", false);
    rule(
        &h,
        "FROM otel_metrics_sum",
        200,
        &json!({"bucket": from / 10_000, "a": 50.0, "b": 0.0, "unit": "1"}).to_string(),
        false,
    );
    let url = format!(
        "/v1/metrics/dcl.scene.logs.lines/series?from={from}&to={}&step=10",
        from + 60_000
    );
    let (status, _, body) = call(&h.app, signed(&h.member, &url, GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["type"], "sum");
    assert_eq!(body["stepSeconds"], 10);
    assert_eq!(body["rateUnit"], "1/s");
    let points = body["points"].as_array().unwrap();
    assert_eq!(points.len(), 7);
    assert_eq!(points[0]["sum"], 50.0);
    assert_eq!(points[0]["rate"], 5.0);
    assert!(points[1]["sum"].is_null());
    let q = h.store.lock().queries.last().cloned().unwrap();
    assert_eq!(q.params["param_metric"], "dcl.scene.logs.lines");
    assert_eq!(q.params["param_scene_key"], "genesis:-12,80");
    assert_eq!(q.params["param_scene_source"], SOURCE);

    let (status, _, _) = call(
        &h.app,
        signed(&h.member, "/v1/metrics/cpu..x/series", GENESIS, ALL),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let week_ago = chrono::Utc::now().timestamp_millis() - 6 * 86_400_000;
    let url = format!("/v1/metrics/dcl.scene.cpu.run_ms/series?from={week_ago}&step=10");
    let (status, _, _) = call(&h.app, signed(&h.member, &url, GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn metric_names_and_executions_answer_the_cli_shapes() {
    let h = harness().await;
    rule(
        &h,
        "SELECT name",
        200,
        &json!({"name": "dcl.scene.cpu.run_ms", "type": "gauge", "unit": "ms"}).to_string(),
        false,
    );
    rule(
        &h,
        "SELECT execution_id",
        200,
        &json!({"execution_id": "exec-1", "entity_id": "bafy", "first_ns": 1_790_000_000_000_000_000_i64, "last_ns": 1_790_000_100_000_000_000_i64, "instance_id": "scene-abc", "lines": 12}).to_string(),
        false,
    );
    let (status, _, body) = call(&h.app, signed(&h.member, "/v1/metrics", GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        body["metrics"][0],
        json!({"name": "dcl.scene.cpu.run_ms", "type": "gauge", "unit": "ms"})
    );
    assert!(body["from"].is_string() && body["to"].is_string());
    let (status, _, body) = call(&h.app, signed(&h.member, "/v1/executions", GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_str(&body).unwrap();
    let execution = &body["executions"][0];
    assert_eq!(execution["executionId"], "exec-1");
    assert_eq!(execution["logLines"], 12);
    assert_eq!(execution["instanceId"], "scene-abc");
    assert!(
        execution["firstSeen"]
            .as_str()
            .unwrap()
            .starts_with("2026-")
    );
}

/// Reads SSE frames until `done` says so or the stream ends.
async fn frames(
    response: Response,
    mut done: impl FnMut(&[HashMap<String, String>]) -> bool,
) -> Vec<HashMap<String, String>> {
    let mut body = response.into_body();
    let mut buffer = String::new();
    let mut out = Vec::new();
    while !done(&out) {
        let Some(Ok(frame)) = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .unwrap()
        else {
            break;
        };
        if let Ok(data) = frame.into_data() {
            buffer.push_str(&String::from_utf8_lossy(&data));
        }
        while let Some(end) = buffer.find("\n\n") {
            let block: String = buffer.drain(..end + 2).collect();
            let mut event = HashMap::new();
            for line in block.lines() {
                if let Some((field, value)) = line.split_once(':') {
                    event.insert(field.to_owned(), value.trim_start().to_owned());
                }
            }
            out.push(event);
        }
    }
    out
}

#[tokio::test]
async fn the_tail_replays_follows_resumes_and_ends_on_revocation() {
    let settings = TailSettings {
        poll: Duration::from_millis(20),
        recheck: Duration::from_millis(100),
        ..TailSettings::default()
    };
    let h = harness_with(settings, Duration::from_millis(1)).await;
    // Positions inside the resume window: a minute ago, and a second later.
    let start_ms = chrono::Utc::now().timestamp_millis() - 60_000;
    let live_ms = start_ms + 1000;
    rule(
        &h,
        "AS start_ms",
        200,
        &json!({ "start_ms": start_ms }).to_string(),
        false,
    );
    rule(
        &h,
        "AS inserted_ms",
        200,
        &log_row(EVENT, live_ms * 1_000_000, "live"),
        true,
    );
    rule(
        &h,
        "FROM scene_logs",
        200,
        &log_row(
            "00000000-0000-0000-0000-000000000002",
            1_789_000_000_000_000_000,
            "replayed",
        ),
        true,
    );

    let response = h
        .app
        .clone()
        .oneshot(signed(&h.member, "/v1/logs/tail?lines=5", GENESIS, ALL))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let events = frames(response, |e| {
        e.iter()
            .filter(|e| e.get("event").map(String::as_str) == Some("log"))
            .count()
            >= 2
    })
    .await;
    assert!(events.iter().any(|e| e.contains_key("retry")));
    let logs: Vec<_> = events
        .iter()
        .filter(|e| e.get("event").map(String::as_str) == Some("log"))
        .collect();
    let replayed: Value = serde_json::from_str(&logs[0]["data"]).unwrap();
    assert_eq!(replayed["message"], "replayed");
    assert_eq!(
        TailPosition::decode(&logs[0]["id"]),
        Some(TailPosition::after_inserted(start_ms))
    );
    let live: Value = serde_json::from_str(&logs[1]["data"]).unwrap();
    assert_eq!(live["message"], "live");
    let resume = logs[1]["id"].clone();
    assert_eq!(TailPosition::decode(&resume).unwrap().inserted_ms, live_ms);

    // Another replica resumes from the id; the scene still comes from the signature.
    let mut request = signed(&h.member, "/v1/logs/tail", GENESIS, ALL);
    request
        .headers_mut()
        .insert("last-event-id", resume.parse().unwrap());
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // Access is revoked: the next recheck ends the stream with an error event.
    h.node.lock().genesis = Some(json!({
        "id": "bafygenesis", "type": "scene", "pointers": ["-12,80", "-12,81"],
        "metadata": { "scene": { "base": "-12,80", "parcels": ["-12,80", "-12,81"] }, "logsPermissions": [] }
    }));
    let events = frames(response, |e| {
        e.iter()
            .any(|e| e.get("event").map(String::as_str) == Some("error"))
    })
    .await;
    let error = events
        .iter()
        .find(|e| e.get("event").map(String::as_str) == Some("error"))
        .unwrap();
    assert!(
        serde_json::from_str::<Value>(&error["data"]).unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("no access")
    );
    let polls: Vec<_> = h
        .store
        .lock()
        .queries
        .iter()
        .filter(|q| q.sql.contains("AS inserted_ms"))
        .cloned()
        .collect();
    assert!(
        polls
            .iter()
            .all(|q| q.params["param_scene_key"] == "genesis:-12,80"
                && q.params["param_scene_source"] == SOURCE)
    );
    assert!(
        polls
            .iter()
            .any(|q| q.params["param_c_ins"] == live_ms.to_string()
                && q.params["param_c_id"] == EVENT)
    );

    let mut request = signed(&h.member, "/v1/logs/tail", GENESIS, ALL);
    request
        .headers_mut()
        .insert("last-event-id", "forged".parse().unwrap());
    let (status, _, _) = call(&h.app, request).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "revoked before the id is read"
    );
}

#[tokio::test]
async fn a_scene_naming_a_base_outside_its_pointers_reads_nothing() {
    let h = harness().await;
    // Deployed at -12,81 alone, its metadata names -12,80 (another scene's key) as its base.
    h.node.lock().genesis = Some(json!({
        "id": "bafyelsewhere",
        "type": "scene",
        "pointers": ["-12,81"],
        "metadata": {
            "scene": { "base": "-12,80", "parcels": ["-12,80", "-12,81"] },
            "logsPermissions": [h.member.address()]
        }
    }));
    let (status, _, body) = call(&h.app, signed(&h.member, "/v1/logs", GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(h.store.lock().queries.is_empty());
}

#[tokio::test]
async fn a_page_over_the_result_cap_is_read_again_with_fewer_rows() {
    let h = harness().await;
    rule(
        &h,
        "FROM scene_logs",
        500,
        "Code: 396. DB::Exception: Limit for result exceeded",
        true,
    );
    rule(
        &h,
        "FROM scene_logs",
        200,
        &[
            log_row(EVENT, 1_790_000_000_000_000_000, "big"),
            log_row(EVENT, 1_789_999_999_000_000_000, "bigger"),
        ]
        .join("\n"),
        false,
    );
    let (status, _, body) =
        call(&h.app, signed(&h.member, "/v1/logs?limit=10", GENESIS, ALL)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["logs"].as_array().unwrap().len(), 1);
    assert!(body["nextCursor"].is_string());
    let limits: Vec<String> = h
        .store
        .lock()
        .queries
        .iter()
        .map(|q| q.params["param_limit"].clone())
        .collect();
    assert_eq!(limits, ["11", "2"]);
    assert!(
        h.store.lock().queries[0].params["max_result_bytes"]
            .parse::<u64>()
            .is_ok()
    );
}

#[tokio::test]
async fn health_is_served_apart_from_the_api() {
    let h = harness().await;
    let get = |path: &str| Request::get(path).body(Body::empty()).unwrap();
    let (status, _, _) = call(&h.app, get("/health/live")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&h.health, get("/health/live")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&h.health, get("/v1/logs")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The fake store answers the probe with no row: not ready, and no query slot was needed.
    let (status, _, _) = call(&h.health, get("/health/ready")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let ping = h.store.lock().queries.last().cloned().unwrap();
    assert_eq!(
        ping.params.get("log_queries_min_type").map(String::as_str),
        Some("EXCEPTION_BEFORE_START")
    );
}

#[tokio::test]
async fn a_stale_last_event_id_resumes_at_most_an_hour_back() {
    let settings = TailSettings {
        poll: Duration::from_millis(20),
        ..TailSettings::default()
    };
    let h = harness_with(settings, Duration::from_secs(60)).await;
    let stale = TailPosition::after_inserted(1_000);
    let mut request = signed(&h.member, "/v1/logs/tail", GENESIS, ALL);
    request
        .headers_mut()
        .insert("last-event-id", stale.encode().parse().unwrap());
    let before = chrono::Utc::now().timestamp_millis();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut polled = None;
    for _ in 0..100 {
        polled = h
            .store
            .lock()
            .queries
            .iter()
            .find(|q| q.sql.contains("AS inserted_ms"))
            .cloned();
        if polled.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(response);
    let c_ins: i64 = polled.unwrap().params["param_c_ins"].parse().unwrap();
    assert!(c_ins >= before - 3_600_000 - 1000, "{c_ins}");
}

#[tokio::test]
async fn a_request_behind_the_gateway_verifies_over_the_path_the_cli_signed() {
    let h = harness().await;
    // The gateway strips its prefix and forwards the client's path as `x-original-path`.
    let mut request = signed(&h.member, "/v1/logs?limit=5", GENESIS, ALL);
    request.headers_mut().insert(
        "x-original-path",
        "/multiplayer-scenes-insights-service/v1/logs?limit=5"
            .parse()
            .unwrap(),
    );
    let (status, _, body) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The header never opens another route.
    let mut request = signed(&h.member, "/v1/executions", GENESIS, ALL);
    *request.uri_mut() = "/v1/logs".parse().unwrap();
    request
        .headers_mut()
        .insert("x-original-path", "/v1/executions".parse().unwrap());
    let (status, _, _) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
