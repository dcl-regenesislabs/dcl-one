//! The API contract: requests signed with the `insights` scoped login over
//! `/v1/realms/{realm}/scenes/{parcel}/...`, a fake node (content, worlds, LAND routes) and a
//! fake store that records every query. Field names, statuses and SSE framing are the ones the
//! `sdk-commands scene-insights` client reads.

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
use catalyst_scene_insights::api::{AppState, Shared, health_router, router};
use catalyst_scene_insights::auth::Verifiers;
use catalyst_scene_insights::cursor::TailPosition;
use catalyst_scene_insights::store::{Store, StoreConfig};
use catalyst_scene_insights::tail::TailSettings;
use catalyst_scene_insights::upstream::{Upstream, UpstreamUrls};

const EVENT: &str = "6f1c2a7e-0000-4000-8000-000000000001";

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
    /// `/content/status` answers 503.
    down: bool,
    /// The LAND route answers a bare 404, as a missing route does.
    bare_404: bool,
}

struct Harness {
    app: Router,
    health: Router,
    store: Arc<Mutex<FakeStore>>,
    node: Arc<Mutex<FakeNode>>,
    state: Shared,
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
            "/content/status",
            get(|State(n): State<Arc<Mutex<FakeNode>>>| async move {
                if n.lock().down {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                }
            }),
        )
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
            post(|State(n): State<Arc<Mutex<FakeNode>>>, body: String| async move {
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
                        None if n.bare_404 => StatusCode::NOT_FOUND.into_response(),
                        None => (
                            StatusCode::NOT_FOUND,
                            axum::Json(json!({ "error": "Bad Request", "message": "Parcel or estate rights not found" })),
                        )
                            .into_response(),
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
            tail_queries: 1,
            query_timeout: Duration::from_secs(5),
        })
        .unwrap(),
        None,
        settings,
        10,
        1000,
    ));
    Harness {
        app: router(state.clone()),
        health: health_router(state.clone()),
        store,
        node,
        state,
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

/// A request signed as the CLI signs it: a scoped login for the three insights operations,
/// over the request's path, with `{}` metadata.
fn signed(wallet: &Wallet, url: &str, operations: &[&str]) -> Request<Body> {
    let grants: Vec<_> = operations.iter().map(|o| grant(o)).collect();
    signed_with(wallet, url, &grants)
}

fn signed_with(wallet: &Wallet, url: &str, grants: &[ScopedLoginGrant]) -> Request<Body> {
    let path = url.split('?').next().unwrap();
    signed_over(wallet, url, path, grants)
}

/// A scoped-login request to `url` whose signature is over `signed_path`.
fn signed_over(
    wallet: &Wallet,
    url: &str,
    signed_path: &str,
    grants: &[ScopedLoginGrant],
) -> Request<Body> {
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let ephemeral = Wallet::random().unwrap();
    let payload = create_payload("GET", signed_path, &timestamp, "{}");
    let chain =
        dcl_auth::create_scoped_auth_chain(wallet, &ephemeral, expiration(), grants, &payload)
            .unwrap();
    with_chain(url, &timestamp, &chain)
}

fn expiration() -> i64 {
    chrono::Utc::now().timestamp_millis() + 12 * 3_600_000 - 60_000
}

fn with_chain(url: &str, timestamp: &str, chain: &Value) -> Request<Body> {
    let mut builder = Request::get(url)
        .header("x-identity-timestamp", timestamp)
        .header("x-identity-metadata", "{}");
    for (i, link) in chain.as_array().unwrap().iter().enumerate() {
        builder = builder.header(format!("x-identity-auth-chain-{i}"), link.to_string());
    }
    builder.body(Body::empty()).unwrap()
}

/// A full login's link: `wallet` delegates everything to `ephemeral`.
fn full_login_link(wallet: &Wallet, ephemeral: &Wallet) -> Value {
    let expiration = chrono::DateTime::from_timestamp_millis(expiration())
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let message = format!(
        "Decentraland Login\nEphemeral address: {}\nExpiration: {expiration}",
        ephemeral.address()
    );
    json!({ "type": "ECDSA_EPHEMERAL", "payload": message, "signature": wallet.sign_message(message.as_bytes()).unwrap() })
}

fn entity_link(signer: &Wallet, payload: &str) -> Value {
    json!({ "type": "ECDSA_SIGNED_ENTITY", "payload": payload, "signature": signer.sign_message(payload.as_bytes()).unwrap() })
}

/// The same request with `Accept: text/event-stream`: the live tail.
fn tail_request(mut request: Request<Body>) -> Request<Body> {
    request
        .headers_mut()
        .insert("accept", "text/event-stream".parse().unwrap());
    request
}

const ALL: &[&str] = &["logs-read", "metrics-read", "executions-read"];
/// The Genesis scene, by its second parcel.
const GENESIS: &str = "/v1/realms/main/scenes/-12,81";
const WORLD: &str = "/v1/realms/boedo.dcl.eth/scenes/1,1";
const PREFIX: &str = "/multiplayer-scenes-insights-service";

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

fn error_of(body: &str) -> String {
    serde_json::from_str::<Value>(body).unwrap()["error"]
        .as_str()
        .unwrap()
        .to_owned()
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

fn last_query(h: &Harness) -> Recorded {
    h.store.lock().queries.last().cloned().unwrap()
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
    // A query string naming another scene is ignored: the scene is the signed path's.
    let url = format!(
        "{GENESIS}/logs?limit=1&level=warn&q=bo%25om&source=scene,stderr&sceneKey=genesis:0,0"
    );
    let (status, headers, body) = call(&h.app, signed(&h.member, &url, ALL)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers["cache-control"], "private, no-store");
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

    let q = last_query(&h);
    assert_eq!(q.params["param_scene_key"], "genesis:-12,80");
    // A logsPermissions member reads the deployed entity's rows only.
    assert_eq!(q.params["param_entity_id"], "bafygenesis");
    assert!(q.sql.contains("EntityId = {entity_id:String}"));
    assert_eq!(q.params["param_limit"], "2");
    assert_eq!(q.params["param_min_level"], "2");
    // Sent in the store's escaped form: `\%` arrives as the LIKE escape it is.
    assert_eq!(q.params["param_pattern"], "%bo\\\\%om%");
    assert_eq!(q.params["param_sources"], "['scene','stderr']");
    assert_eq!(q.params["database"], "scene_telemetry");
    assert!(!q.params.values().any(|v| v.contains("example-password")));

    // The next page positions after the cursor, still under the authorized scope.
    let url = format!("{GENESIS}/logs?order=asc&cursor={cursor}");
    let (status, _, _) = call(&h.app, signed(&h.member, &url, ALL)).await;
    assert_eq!(status, StatusCode::OK);
    let q = last_query(&h);
    assert_eq!(q.params["param_scene_key"], "genesis:-12,80");
    assert_eq!(q.params["param_c_id"], EVENT);
    assert!(q.sql.contains(") > ({c_ts:Int64}"));

    let url = format!("{GENESIS}/logs?cursor=junk");
    let (status, _, body) = call(&h.app, signed(&h.member, &url, ALL)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_of(&body), "Invalid cursor");
    // Under three characters the store's text index cannot narrow the scan.
    let url = format!("{GENESIS}/logs?q=ab");
    let (status, _, body) = call(&h.app, signed(&h.member, &url, ALL)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_of(&body), "q must be 3 to 256 characters");
}

#[tokio::test]
async fn refusals_carry_the_status_and_reason_the_cli_maps() {
    let h = harness().await;
    let logs = format!("{GENESIS}/logs");
    let stranger = Wallet::random().unwrap();
    let (status, _, body) = call(&h.app, signed(&stranger, &logs, ALL)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(error_of(&body).contains("no access"));

    // No scene at the parcel.
    let (status, _, _) = call(
        &h.app,
        signed(&h.member, "/v1/realms/main/scenes/5,5/logs", ALL),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A path naming no parcel or realm.
    for bad in [
        "/v1/realms/main/scenes/5;5/logs",
        "/v1/realms/a:b/scenes/0,0/logs",
    ] {
        let (status, _, body) = call(&h.app, signed(&h.member, bad, ALL)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }

    // The login must grant the route's operation.
    let metrics = format!("{GENESIS}/metrics");
    let (status, _, _) = call(&h.app, signed(&h.member, &metrics, &["logs-read"])).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A grant bound to a resource never opens these routes, which name none.
    let bound = ScopedLoginGrant {
        resource: Some("scene:bafyother".into()),
        ..grant("logs-read")
    };
    let (status, _, _) = call(&h.app, signed_with(&h.member, &logs, &[bound])).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A signature over another path: another route, or another scene.
    for other in [
        format!("{GENESIS}/executions"),
        "/v1/realms/main/scenes/-12,80/logs".to_owned(),
    ] {
        let request = signed_over(&h.member, &logs, &other, &[grant("logs-read")]);
        let (status, _, _) = call(&h.app, request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{other}");
    }

    // Metadata changed after signing.
    let mut request = signed(&h.member, &logs, ALL);
    request.headers_mut().insert(
        "x-identity-metadata",
        r#"{"parcel":"0,0","realmName":"main"}"#.parse().unwrap(),
    );
    let (status, _, _) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // No signature at all.
    let (status, _, body) = call(&h.app, Request::get(&logs).body(Body::empty()).unwrap()).await;
    assert!(status.is_client_error(), "{status}");
    assert!(serde_json::from_str::<Value>(&body).unwrap()["error"].is_string());
}

#[tokio::test]
async fn only_the_insights_scoped_login_is_accepted() {
    let h = harness().await;
    let url = format!("{GENESIS}/logs");
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let payload = create_payload("GET", &url, &timestamp, "{}");

    // A full login (wallet to session key) is refused, though it verifies.
    let session = Wallet::random().unwrap();
    let chain = json!([
        { "type": "SIGNER", "payload": h.member.address(), "signature": "" },
        full_login_link(&h.member, &session),
        entity_link(&session, &payload),
    ]);
    let (status, _, body) = call(&h.app, with_chain(&url, &timestamp, &chain)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(error_of(&body).contains("scoped login"), "{body}");

    // The linker dApp's chain: wallet to the dApp's session key (full), which delegates the
    // scoped login to the CLI's key, which signs the request.
    let dapp = Wallet::random().unwrap();
    let cli = Wallet::random().unwrap();
    let grants: Vec<_> = ALL.iter().map(|o| grant(o)).collect();
    let message =
        dcl_auth::scoped_login::scoped_ephemeral_message(&cli.address(), expiration(), &grants)
            .unwrap();
    let chain = json!([
        { "type": "SIGNER", "payload": h.member.address(), "signature": "" },
        full_login_link(&h.member, &dapp),
        { "type": "ECDSA_SCOPED_EPHEMERAL", "payload": message, "signature": dapp.sign_message(message.as_bytes()).unwrap() },
        entity_link(&cli, &payload),
    ]);
    let (status, _, body) = call(&h.app, with_chain(&url, &timestamp, &chain)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn owners_read_the_retention_and_everyone_else_the_deployment() {
    let h = harness().await;
    let executions = format!("{GENESIS}/executions");
    let owner = Wallet::random().unwrap();
    let manager = Wallet::random().unwrap();
    let flags = |owner: bool| json!({ "owner": owner, "operator": false, "updateOperator": false, "updateManager": !owner, "approvedForAll": false });
    h.node.lock().land = json!({
        format!("{}@-12,80", owner.address()): flags(true),
        format!("{}@-12,80", manager.address()): flags(false),
    });
    for (who, entity) in [
        (&owner, None),
        (&manager, Some("bafygenesis")),
        (&h.member, Some("bafygenesis")),
    ] {
        let (status, _, body) = call(&h.app, signed(who, &executions, ALL)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let q = last_query(&h);
        assert_eq!(q.params.get("param_entity_id").map(String::as_str), entity);
        assert_eq!(
            q.sql.matches("EntityId = {entity_id:String}").count(),
            if entity.is_some() { 3 } else { 0 },
            "every table read is scoped"
        );
    }
}

#[tokio::test]
async fn world_access_follows_owner_and_collaborator_coverage() {
    let h = harness().await;
    let executions = format!("{WORLD}/executions");
    let owner = Wallet::random().unwrap();
    let wide = Wallet::random().unwrap();
    let partial = Wallet::random().unwrap();
    {
        let mut n = h.node.lock();
        n.world_scenes = vec![
            world_entry("bafyworld", "1,1", &["1,1", "1,2"]),
            world_entry("bafyother", "5,5", &["5,5"]),
        ];
        n.world_permissions = json!({
            "owner": owner.address(),
            "summary": {
                wide.address(): [{"permission": "deployment", "world_wide": true}],
                partial.address(): [{"permission": "deployment", "world_wide": false, "parcel_count": 1}],
            }
        });
        n.granted = vec!["1,1".into()];
    }
    for (who, expected, entity) in [
        (&owner, 200, None),
        (&wide, 200, Some("bafyworld")),
        (&partial, 403, None),
    ] {
        let (status, _, body) = call(&h.app, signed(who, &executions, ALL)).await;
        assert_eq!(status.as_u16(), expected, "{body}");
        if expected == 200 {
            let q = last_query(&h);
            assert_eq!(q.params["param_scene_key"], "world:boedo.dcl.eth:1,1");
            assert_eq!(q.params.get("param_entity_id").map(String::as_str), entity);
        }
    }
    // Any parcel names the scene; the key is its base. The bare name is a DCL name.
    let (status, _, _) = call(
        &h.app,
        signed(&owner, "/v1/realms/boedo/scenes/1,2/executions", ALL),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        last_query(&h).params["param_scene_key"],
        "world:boedo.dcl.eth:1,1"
    );
    let (status, _, _) = call(
        &h.app,
        signed(
            &owner,
            "/v1/realms/boedo.dcl.eth/scenes/5,5/executions",
            ALL,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        last_query(&h).params["param_scene_key"],
        "world:boedo.dcl.eth:5,5"
    );

    // Covering every parcel of the scene is enough (after the decision cache).
    let h = harness_with(TailSettings::default(), Duration::from_millis(1)).await;
    {
        let mut n = h.node.lock();
        n.world_scenes = vec![world_entry("bafyworld", "1,1", &["1,1", "1,2"])];
        n.world_permissions = json!({ "summary": { partial.address(): [{"permission": "deployment", "world_wide": false}] } });
        n.granted = vec!["1,2".into(), "1,1".into(), "9,9".into()];
    }
    let (status, _, _) = call(&h.app, signed(&partial, &executions, ALL)).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_route_missing_on_the_node_is_unavailable_not_a_refusal() {
    let h = harness().await;
    h.node.lock().bare_404 = true;
    let stranger = Wallet::random().unwrap();
    let (status, headers, body) =
        call(&h.app, signed(&stranger, &format!("{GENESIS}/logs"), ALL)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(headers["retry-after"], "5");
}

#[tokio::test]
async fn store_failures_map_to_timeout_busy_unavailable_and_too_large() {
    let h = harness().await;
    let logs = format!("{GENESIS}/logs");
    for (answer, status, retry) in [
        ("Code: 159. DB::Exception: Timeout exceeded", 504, None),
        (
            "Code: 202. DB::Exception: Too many simultaneous queries",
            503,
            Some("1"),
        ),
        (
            "Code: 516. DB::Exception: Authentication failed",
            503,
            Some("5"),
        ),
    ] {
        rule(&h, "FROM scene_logs", 500, answer, true);
        let (got, headers, body) = call(&h.app, signed(&h.member, &logs, ALL)).await;
        assert_eq!(got.as_u16(), status, "{body}");
        assert_eq!(headers.get("retry-after").map(String::as_str), retry);
        assert!(serde_json::from_str::<Value>(&body).unwrap()["error"].is_string());
    }
    // A result over the size cap that cannot be read in smaller pages.
    rule(
        &h,
        "SELECT execution_id",
        500,
        "Code: 396. DB::Exception: Limit for result exceeded",
        true,
    );
    let (status, _, body) = call(
        &h.app,
        signed(&h.member, &format!("{GENESIS}/executions"), ALL),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn unknown_routes_and_methods_answer_json() {
    let h = harness().await;
    for (request, status) in [
        (
            Request::get("/v1/logs").body(Body::empty()).unwrap(),
            StatusCode::NOT_FOUND,
        ),
        (
            Request::post(format!("{GENESIS}/logs"))
                .body(Body::empty())
                .unwrap(),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Request::get(format!("{GENESIS}/logs?limit=%zz"))
                .body(Body::empty())
                .unwrap(),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (got, headers, body) = call(&h.app, request).await;
        assert_eq!(got, status, "{body}");
        assert!(
            serde_json::from_str::<Value>(&body).unwrap()["error"].is_string(),
            "{body}"
        );
        assert_eq!(headers["cache-control"], "private, no-store");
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
        "{GENESIS}/metrics/dcl.scene.logs.lines/series?from={from}&to={}&step=10",
        from + 60_000
    );
    let (status, _, body) = call(&h.app, signed(&h.member, &url, ALL)).await;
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
    let q = last_query(&h);
    assert_eq!(q.params["param_metric"], "dcl.scene.logs.lines");
    assert_eq!(q.params["param_scene_key"], "genesis:-12,80");
    assert_eq!(q.params["param_entity_id"], "bafygenesis");

    let url = format!("{GENESIS}/metrics/cpu..x/series");
    let (status, _, _) = call(&h.app, signed(&h.member, &url, ALL)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let week_ago = chrono::Utc::now().timestamp_millis() - 6 * 86_400_000;
    let url = format!("{GENESIS}/metrics/dcl.scene.cpu.run_ms/series?from={week_ago}&step=10");
    let (status, _, _) = call(&h.app, signed(&h.member, &url, ALL)).await;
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
    let execution = |i: usize| {
        json!({"execution_id": format!("exec-{i}"), "entity_id": "bafy", "first_ns": 1_790_000_000_000_000_000_i64, "last_ns": 1_790_000_100_000_000_000_i64, "instance_id": "scene-abc", "lines": 12}).to_string()
    };
    rule(&h, "SELECT execution_id", 200, &execution(1), true);
    let (status, _, body) = call(
        &h.app,
        signed(&h.member, &format!("{GENESIS}/metrics"), ALL),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        body["metrics"][0],
        json!({"name": "dcl.scene.cpu.run_ms", "type": "gauge", "unit": "ms"})
    );
    assert_eq!(body["truncated"], false);
    assert!(body["from"].is_string() && body["to"].is_string());
    assert_eq!(last_query(&h).params["param_limit"], "1001");
    let executions = format!("{GENESIS}/executions");
    let (status, _, body) = call(&h.app, signed(&h.member, &executions, ALL)).await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_str(&body).unwrap();
    let first = &body["executions"][0];
    assert_eq!(first["executionId"], "exec-1");
    assert_eq!(first["logLines"], 12);
    assert_eq!(first["instanceId"], "scene-abc");
    assert!(first["firstSeen"].as_str().unwrap().starts_with("2026-"));
    assert_eq!(body["truncated"], false);

    // One row over the cap: the first 1000 and the flag.
    let rows: Vec<String> = (0..1001).map(execution).collect();
    rule(&h, "SELECT execution_id", 200, &rows.join("\n"), true);
    let (_, _, body) = call(&h.app, signed(&h.member, &executions, ALL)).await;
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["executions"].as_array().unwrap().len(), 1000);
    assert_eq!(body["truncated"], true);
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

fn is_event(e: &HashMap<String, String>, name: &str) -> bool {
    e.get("event").map(String::as_str) == Some(name)
}

#[tokio::test]
async fn the_tail_replays_follows_resumes_and_ends_on_revocation() {
    let settings = TailSettings {
        poll: Duration::from_millis(20),
        recheck: Duration::from_millis(100),
        ..TailSettings::default()
    };
    let h = harness_with(settings, Duration::from_millis(1)).await;
    let logs = format!("{GENESIS}/logs");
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

    let url = format!("{logs}?limit=5&level=warn");
    let response = h
        .app
        .clone()
        .oneshot(tail_request(signed(&h.member, &url, ALL)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    let events = frames(response, |e| {
        e.iter().filter(|e| is_event(e, "log")).count() >= 2
    })
    .await;
    assert!(events.iter().any(|e| e.contains_key("retry")));
    let logs_seen: Vec<_> = events.iter().filter(|e| is_event(e, "log")).collect();
    let replayed: Value = serde_json::from_str(&logs_seen[0]["data"]).unwrap();
    assert_eq!(replayed["message"], "replayed");
    assert_eq!(
        TailPosition::decode(&logs_seen[0]["id"]),
        Some(TailPosition::after_inserted(start_ms))
    );
    let live: Value = serde_json::from_str(&logs_seen[1]["data"]).unwrap();
    assert_eq!(live["message"], "live");
    let resume = logs_seen[1]["id"].clone();
    assert_eq!(TailPosition::decode(&resume).unwrap().inserted_ms, live_ms);
    // The page's filters and the grant's scope apply to the replay and the polls.
    let queries = h.store.lock().queries.clone();
    let replay = queries
        .iter()
        .find(|q| q.sql.contains("FROM scene_logs") && !q.sql.contains("AS inserted_ms"))
        .unwrap();
    assert_eq!(replay.params["param_lines"], "5");
    assert_eq!(replay.params["param_min_level"], "2");
    assert_eq!(replay.params["param_entity_id"], "bafygenesis");

    // Another replica resumes from the id; the scene still comes from the signed path.
    let mut request = tail_request(signed(&h.member, &logs, ALL));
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
    let events = frames(response, |e| e.iter().any(|e| is_event(e, "error"))).await;
    let error = events.iter().find(|e| is_event(e, "error")).unwrap();
    assert!(error_of(&error["data"]).contains("no access"));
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
                && q.params["param_entity_id"] == "bafygenesis")
    );
    assert!(
        polls
            .iter()
            .any(|q| q.params["param_c_ins"] == live_ms.to_string()
                && q.params["param_c_id"] == EVENT)
    );

    let mut request = tail_request(signed(&h.member, &logs, ALL));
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
async fn the_tail_refuses_page_parameters() {
    let h = harness().await;
    for query in ["cursor=x", "order=asc", "from=now", "limit=1001", "q=ab"] {
        let url = format!("{GENESIS}/logs?{query}");
        let (status, _, body) = call(&h.app, tail_request(signed(&h.member, &url, ALL))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
    }
}

#[tokio::test]
async fn stopping_the_process_ends_open_tails_without_an_error() {
    let settings = TailSettings {
        poll: Duration::from_millis(20),
        ..TailSettings::default()
    };
    let h = harness_with(settings, Duration::from_secs(60)).await;
    rule(
        &h,
        "AS start_ms",
        200,
        &json!({ "start_ms": chrono::Utc::now().timestamp_millis() }).to_string(),
        false,
    );
    let response = h
        .app
        .clone()
        .oneshot(tail_request(signed(
            &h.member,
            &format!("{GENESIS}/logs"),
            ALL,
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    h.state.stop_tails();
    // The stream ends on its own: `frames` returns at the end of the body.
    let events = frames(response, |_| false).await;
    assert!(!events.iter().any(|e| is_event(e, "error")));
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
    let (status, _, body) = call(&h.app, signed(&h.member, &format!("{GENESIS}/logs"), ALL)).await;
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
    let url = format!("{GENESIS}/logs?limit=10");
    let (status, _, body) = call(&h.app, signed(&h.member, &url, ALL)).await;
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
async fn health_is_served_apart_from_the_api_and_needs_the_store_and_the_node() {
    let get = |path: &str| Request::get(path).body(Body::empty()).unwrap();
    let h = harness().await;
    let (status, _, _) = call(&h.app, get("/health/live")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&h.health, get("/health/live")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&h.health, get(&format!("{GENESIS}/logs"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The fake store answers the probe with no row: not ready, and no query slot was needed.
    let (status, _, _) = call(&h.health, get("/health/ready")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let ping = last_query(&h);
    assert_eq!(
        ping.params.get("log_queries_min_type").map(String::as_str),
        Some("EXCEPTION_BEFORE_START")
    );

    for (node_down, expected) in [
        (false, StatusCode::OK),
        (true, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let h = harness().await;
        rule(&h, "SELECT 1 AS ok", 200, r#"{"ok":1}"#, false);
        h.node.lock().down = node_down;
        let (status, _, body) = call(&h.health, get("/health/ready")).await;
        assert_eq!(status, expected, "node down: {node_down}: {body}");
    }
}

#[tokio::test]
async fn a_stale_last_event_id_resumes_at_most_an_hour_back() {
    let settings = TailSettings {
        poll: Duration::from_millis(20),
        ..TailSettings::default()
    };
    let h = harness_with(settings, Duration::from_secs(60)).await;
    let stale = TailPosition::after_inserted(1_000);
    let mut request = tail_request(signed(&h.member, &format!("{GENESIS}/logs"), ALL));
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
async fn a_request_behind_the_gateway_verifies_over_the_path_the_client_signed() {
    let h = harness().await;
    let logs = format!("{GENESIS}/logs");
    let prefixed = format!("{PREFIX}{logs}");
    // The gateway strips its prefix and forwards the client's path as `x-original-path`. Both
    // the route-local path (the CLI's) and the prefixed path (a signed fetch over the full URL)
    // verify.
    for signed_path in [logs.as_str(), prefixed.as_str()] {
        let mut request = signed_over(
            &h.member,
            &format!("{logs}?limit=5"),
            signed_path,
            &[grant("logs-read")],
        );
        request.headers_mut().insert(
            "x-original-path",
            format!("{prefixed}?limit=5").parse().unwrap(),
        );
        let (status, _, body) = call(&h.app, request).await;
        assert_eq!(status, StatusCode::OK, "{signed_path}: {body}");
    }
    // The header never opens another route.
    let executions = format!("{GENESIS}/executions");
    let mut request = signed(&h.member, &executions, ALL);
    *request.uri_mut() = logs.parse().unwrap();
    request
        .headers_mut()
        .insert("x-original-path", executions.parse().unwrap());
    let (status, _, _) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_parcel_is_signed_raw_as_x_comma_y() {
    let h = harness().await;
    let logs = format!("{GENESIS}/logs");
    assert!(logs.contains("-12,81"));
    // Raw, directly and behind the gateway.
    let (status, _, body) = call(&h.app, signed(&h.member, &logs, ALL)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut request = signed(&h.member, &logs, ALL);
    request.headers_mut().insert(
        "x-original-path",
        format!("{PREFIX}{logs}").parse().unwrap(),
    );
    let (status, _, body) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Signed percent-encoded: the gateway forwards its normalized path (`,`) and the client's
    // raw one (`%2C`), and neither is what was signed.
    let encoded = logs.replace(',', "%2C");
    let mut request = signed_over(&h.member, &logs, &encoded, &[grant("logs-read")]);
    request.headers_mut().insert(
        "x-original-path",
        format!("{PREFIX}{encoded}").parse().unwrap(),
    );
    let (status, _, _) = call(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
