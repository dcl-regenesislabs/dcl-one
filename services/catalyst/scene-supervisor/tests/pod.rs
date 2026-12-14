//! The supervisor against a fake engine on real FIFOs, a fake mint endpoint and a fake OTLP
//! collector.

#![allow(clippy::unwrap_used, reason = "test support")]

use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use catalyst_scene_supervisor::annotations::SceneMeta;
use catalyst_scene_supervisor::engine::Paths;
use catalyst_scene_supervisor::metrics::Readiness;
use catalyst_scene_supervisor::mint::{MintClient, Policy};
use catalyst_scene_supervisor::supervisor::Throttles;
use catalyst_scene_supervisor::telemetry::limiter::Limits;
use catalyst_scene_supervisor::telemetry::otlp::Exporter;
use catalyst_scene_supervisor::{Setup, exit, run, telemetry};

const HASH: &str = "bafkreiscenehash";
const EXECUTION: &str = "6f1c3e9a-0000-4000-8000-000000000001";
const ADDRESS: &str = "0x00000000000000000000000000000000000000aa";
const WAIT: Duration = Duration::from_secs(10);

fn annotations() -> String {
    format!(
        "multiplayer.decentraland.org/realm=\"myworld.dcl.eth\"\n\
         multiplayer.decentraland.org/scene-key=\"world:myworld.dcl.eth:0,0\"\n\
         multiplayer.decentraland.org/entity-hash=\"{HASH}\"\n\
         multiplayer.decentraland.org/urn=\"urn:decentraland:entity:{HASH}?=&baseUrl=https://content.example/contents/\"\n\
         multiplayer.decentraland.org/base-parcel=\"0,0\"\n\
         multiplayer.decentraland.org/execution-id=\"{EXECUTION}\"\n"
    )
}

type Responder = Arc<dyn Fn(&Value, usize) -> Response + Send + Sync>;

#[derive(Clone)]
struct Mint {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    respond: Responder,
}

/// Answers every kind asked for, numbered by call.
fn grant_all(request: &Value, n: usize) -> Response {
    let want: Vec<&str> = request["want"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    let mut body = json!({"v": 1, "sceneId": HASH});
    for kind in want {
        match kind {
            "room-adapter" => {
                body["roomAdapter"] = json!(format!("livekit:wss://lk.example?access_token=T{n}"))
            }
            "storage-delegation" => body["storageDelegation"] = json!(format!("S{n}")),
            "credits-delegation" => {
                body["creditsDelegation"] = json!({
                    "assignment": format!("{EXECUTION}:{}", request["engineStart"]),
                    "delegation": format!("C{n}"),
                })
            }
            "pulse-grant" => {
                body["pulseGrant"] = json!({"payload": format!("P{n}"), "signature": "0x01"})
            }
            _ => {}
        }
    }
    (StatusCode::OK, axum::Json(body)).into_response()
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, axum::Json(json!({"error": code}))).into_response()
}

async fn mint_handler(
    State(mint): State<Mint>,
    headers: HeaderMap,
    body: axum::Json<Value>,
) -> Response {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let n = {
        let mut calls = mint.calls.lock().unwrap();
        calls.push((auth, body.0.clone()));
        calls.len() - 1
    };
    // slow enough that a rejection and the request after it overlap one mint
    if body.0["want"] == json!(["pulse-grant"]) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    (mint.respond)(&body.0, n)
}

#[derive(Clone, Default)]
struct Collector {
    batches: Arc<Mutex<Vec<(String, String, Value)>>>,
}

async fn otlp_handler(
    State(collector): State<Collector>,
    axum::extract::Path(signal): axum::extract::Path<String>,
    headers: HeaderMap,
    body: axum::Json<Value>,
) -> StatusCode {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    collector
        .batches
        .lock()
        .unwrap()
        .push((signal, auth, body.0));
    StatusCode::OK
}

async fn serve(app: axum::Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// The engine side of the FIFOs, as the engine container's shell redirects them.
struct FakeEngine {
    /// Closed when stdin ends, as the engine exits on `stdin-closed`.
    stdout: Arc<Mutex<Option<std::fs::File>>>,
    commands: Receiver<Value>,
}

/// A dropped engine has exited: its stdout closes.
impl Drop for FakeEngine {
    fn drop(&mut self) {
        if let Ok(mut stdout) = self.stdout.lock() {
            stdout.take();
        }
    }
}

impl FakeEngine {
    fn connect(dir: &Path) -> Self {
        let paths = Paths::in_dir(dir);
        let deadline = Instant::now() + WAIT;
        while !(paths.ctl_in.exists() && paths.ctl_out.exists()) {
            assert!(Instant::now() < deadline, "FIFOs never appeared");
            std::thread::sleep(Duration::from_millis(10));
        }
        // the shell opens stdin, then stdout
        let stdin = std::fs::File::open(&paths.ctl_in).unwrap();
        let stdout = std::fs::OpenOptions::new()
            .write(true)
            .open(&paths.ctl_out)
            .unwrap();
        let stdout = Arc::new(Mutex::new(Some(stdout)));
        let (tx, commands) = std::sync::mpsc::channel();
        std::thread::spawn({
            let stdout = stdout.clone();
            move || {
                for line in BufReader::new(stdin).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(serde_json::from_str(&line).unwrap()).is_err() {
                        break;
                    }
                }
                stdout.lock().unwrap().take();
            }
        });
        Self { stdout, commands }
    }

    fn emit(&mut self, line: &str) {
        let mut stdout = self.stdout.lock().unwrap();
        let stdout = stdout.as_mut().expect("the engine has exited");
        stdout.write_all(format!("{line}\n").as_bytes()).unwrap();
        stdout.flush().unwrap();
    }

    fn ctl(&mut self, event: Value) {
        self.emit(&format!("@bevy-ctl {event}"));
    }

    fn command(&self) -> Value {
        self.commands
            .recv_timeout(WAIT)
            .expect("no command from the supervisor")
    }

    fn no_command(&self, within: Duration) {
        match self.commands.recv_timeout(within) {
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
            Ok(command) => panic!("unexpected command {command}"),
        }
    }

    /// Waits for the supervisor to close our stdin.
    fn stdin_closed(&self) {
        let deadline = Instant::now() + WAIT;
        loop {
            match self.commands.recv_timeout(Duration::from_millis(50)) {
                Err(RecvTimeoutError::Disconnected) => return,
                _ => assert!(Instant::now() < deadline, "stdin never closed"),
            }
        }
    }
}

struct Pod {
    dir: PathBuf,
    mint: Mint,
    collector: Collector,
    readiness: Readiness,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<i32>,
}

struct Options {
    respond: Responder,
    limits: Limits,
    dir: Option<PathBuf>,
    starts: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            respond: Arc::new(grant_all),
            limits: Limits::default(),
            dir: None,
            starts: None,
        }
    }
}

async fn start(options: Options) -> Pod {
    let dir = options.dir.unwrap_or_else(|| {
        // short: macOS limits FIFO paths like sockets
        let dir =
            std::env::temp_dir().join(format!("ssv-{}", &uuid::Uuid::new_v4().to_string()[..8]));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    });
    std::fs::write(dir.join("mint-token"), "mint-token-1\n").unwrap();
    std::fs::write(dir.join("telemetry-token"), "telemetry-token-1").unwrap();
    let mint = Mint {
        calls: Arc::default(),
        respond: options.respond,
    };
    let mint_addr = serve(
        axum::Router::new()
            .route(
                "/internal/multiplayer/v1/credentials",
                axum::routing::post(mint_handler),
            )
            .with_state(mint.clone()),
    )
    .await;
    let collector = Collector::default();
    let otlp_addr = serve(
        axum::Router::new()
            .route("/v1/{signal}", axum::routing::post(otlp_handler))
            .with_state(collector.clone()),
    )
    .await;
    let readiness = Readiness::default();
    let policy = Policy {
        deadline: Duration::from_secs(2),
        backoff_min: Duration::from_millis(10),
        backoff_max: Duration::from_millis(50),
        retry_after_max: Duration::from_secs(300),
        stale_engine_retries: 5,
        stale_engine_delay: Duration::from_millis(10),
    };
    let setup = Setup {
        meta: SceneMeta::parse(&annotations()).unwrap(),
        paths: Paths {
            starts: options.starts.unwrap_or_else(|| dir.join("engine-starts")),
            ..Paths::in_dir(&dir)
        },
        mint: MintClient::new(
            format!("http://{mint_addr}/internal/multiplayer/v1/credentials")
                .parse()
                .unwrap(),
            dir.join("mint-token"),
            policy,
        )
        .unwrap(),
        telemetry: telemetry::Config {
            exporter: Some(
                Exporter::new(
                    &format!("http://{otlp_addr}/").parse().unwrap(),
                    dir.join("telemetry-token"),
                    Duration::from_secs(2),
                )
                .unwrap(),
            ),
            limits: options.limits,
            timings: telemetry::Timings {
                log_flush: Duration::from_millis(50),
                metric_flush: Duration::from_millis(100),
                sweep: Duration::from_millis(100),
                shutdown: Duration::from_secs(2),
            },
            service_name: "sdk-multiplayer-server".into(),
            instance_id: "scene-test".into(),
            environment: "dev".into(),
        },
        throttles: Throttles {
            // long, so a renewal is answered from the cache; credits test the fresh mint
            storage: Duration::from_secs(60),
            credits: Duration::from_millis(300),
            redial: Duration::from_millis(300),
            grant: Duration::from_secs(60),
            add_retry: Duration::from_millis(50),
            drain: Duration::from_millis(500),
        },
        readiness: readiness.clone(),
    };
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(run(setup, async move {
        let _ = rx.await;
        exit::TERMINATED
    }));
    Pod {
        dir,
        mint,
        collector,
        readiness,
        shutdown: Some(tx),
        task,
    }
}

impl Pod {
    async fn engine(&self) -> FakeEngine {
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || FakeEngine::connect(&dir))
            .await
            .unwrap()
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.mint.calls.lock().unwrap().clone()
    }

    async fn exit_code(self) -> i32 {
        tokio::time::timeout(WAIT, self.task)
            .await
            .expect("supervisor never exited")
            .unwrap()
    }

    async fn stop(mut self) -> (i32, Collector) {
        let _ = self.shutdown.take().unwrap().send(());
        let collector = self.collector.clone();
        (self.exit_code().await, collector)
    }
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// `starting`, then the `add-scene` it leads to.
async fn add_scene(pod: &Pod, engine: &mut FakeEngine, address: Option<&str>) -> Value {
    let mut starting = json!({"type": "starting", "realm": "https://realm.example/main"});
    if let Some(address) = address {
        starting["address"] = json!(address);
    }
    engine.ctl(starting);
    let _ = pod;
    tokio::task::block_in_place(|| engine.command())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hosts_the_scene_answers_renewals_and_exports_telemetry() {
    let pod = start(Options::default()).await;
    let mut engine = pod.engine().await;
    // live before the scene was added is ignored (checked once add-scene arrives)
    engine.ctl(json!({"type": "scene-live", "scene": HASH}));
    let add = add_scene(&pod, &mut engine, Some(ADDRESS)).await;

    let calls = pod.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "Bearer mint-token-1");
    assert_eq!(
        calls[0].1,
        json!({"v": 1, "want": ["room-adapter", "storage-delegation", "credits-delegation", "pulse-grant"],
               "engineAddress": ADDRESS, "engineStart": 0})
    );
    let assignment = format!("{EXECUTION}:0");
    assert_eq!(
        add,
        json!({
            "type": "add-scene", "sceneId": HASH,
            "urn": format!("urn:decentraland:entity:{HASH}?=&baseUrl=https://content.example/contents/"),
            "realm": "myworld.dcl.eth", "adapter": "livekit:wss://lk.example?access_token=T0",
            "storageDelegation": "S0", "creditsAssignment": assignment, "creditsDelegation": "C0",
            "pulseGrant": {"payload": "P0", "signature": "0x01"}
        })
    );

    assert!(!pod.readiness.get());
    engine.ctl(json!({"type": "scene-added", "scene": HASH}));
    engine.ctl(json!({"type": "scene-live", "scene": "someone-else"}));
    engine.ctl(json!({"type": "scene-live", "scene": HASH}));
    eventually("readiness", || pod.readiness.get()).await;

    // within the throttle window the minted delegation is resent
    engine.ctl(json!({"type": "storage-delegation-request", "scene": HASH}));
    let cached = tokio::task::block_in_place(|| engine.command());
    assert_eq!(
        cached,
        json!({"type": "storage-delegation-response", "sceneId": HASH, "delegation": "S0"})
    );
    assert_eq!(pod.calls().len(), 1);

    // credits answer only the current assignment, with a fresh mint past the window
    std::fs::write(pod.dir.join("mint-token"), "mint-token-2").unwrap();
    engine
        .ctl(json!({"type": "credits-delegation-request", "scene": HASH, "assignment": "other:0"}));
    tokio::task::block_in_place(|| engine.no_command(Duration::from_millis(350)));
    engine.ctl(
        json!({"type": "credits-delegation-request", "scene": HASH, "assignment": assignment}),
    );
    let credits = tokio::task::block_in_place(|| engine.command());
    assert_eq!(
        credits,
        json!({"type": "credits-delegation-response", "sceneId": HASH, "assignment": assignment, "delegation": "C1"})
    );
    let calls = pod.calls();
    assert_eq!(
        calls[1].0, "Bearer mint-token-2",
        "the token is re-read for every request"
    );
    assert_eq!(calls[1].1["want"], json!(["credits-delegation"]));

    // a rejection and the request after it get one fresh grant
    engine.ctl(json!({"type": "pulse-grant-rejected", "scene": HASH}));
    engine.ctl(json!({"type": "pulse-grant-request", "scene": HASH}));
    let grant = tokio::task::block_in_place(|| engine.command());
    assert_eq!(
        grant,
        json!({"type": "pulse-grant-response", "sceneId": HASH, "grant": {"payload": "P2", "signature": "0x01"}})
    );
    tokio::task::block_in_place(|| engine.no_command(Duration::from_millis(200)));
    assert_eq!(pod.calls().len(), 3);
    assert_eq!(pod.calls()[2].1["want"], json!(["pulse-grant"]));
    assert_eq!(pod.calls()[2].1["engineAddress"], ADDRESS);
    // within the grant window: requests are throttled, and the one rejection bypass is spent
    engine.ctl(json!({"type": "pulse-grant-request", "scene": HASH}));
    engine.ctl(json!({"type": "pulse-grant-rejected", "scene": HASH}));
    tokio::task::block_in_place(|| engine.no_command(Duration::from_millis(400)));
    assert_eq!(pod.calls().len(), 3);

    // a lost room is re-dialled with a fresh adapter only
    engine.ctl(json!({"type": "scene-room-disconnected", "scene": HASH}));
    let redial = tokio::task::block_in_place(|| engine.command());
    assert_eq!(
        redial,
        json!({"type": "add-scene", "sceneId": HASH,
               "urn": format!("urn:decentraland:entity:{HASH}?=&baseUrl=https://content.example/contents/"),
               "realm": "myworld.dcl.eth", "adapter": "livekit:wss://lk.example?access_token=T3"})
    );

    // telemetry
    engine.emit("[headless] an engine line");
    engine.emit(&format!(
        "@scene-log {}",
        json!({"scene": HASH, "level": "log", "ts": 1, "msg": "LOG \"hello\" 1"})
    ));
    engine.emit(&format!(
        "@scene-log {}",
        json!({"scene": HASH, "level": "error", "ts": 1, "msg": "ERROR boom"})
    ));
    engine.emit(&format!(
        "@scene-log {}",
        json!({"scene": HASH, "level": "system", "ts": 1, "msg": "internal"})
    ));
    engine.emit(&format!(
        "@scene-log {}",
        json!({"scene": "other", "level": "log", "ts": 1, "msg": "spoof"})
    ));
    let now = chrono::Utc::now().timestamp_millis();
    engine.emit(&format!(
        "@scene-stats {}",
        json!({"scene": HASH, "window_s": 10.0, "observed_at_ms": now, "sample_seq": 1, "execution": "4294967297",
               "cpu": {"run_ms": 50.0, "ticks": 600}, "ws": {"refused": 1, "closed": 1}})
    ));
    engine.emit("@scene-stats not json");

    let collector = pod.collector.clone();
    eventually("a metrics export", || {
        collector
            .batches
            .lock()
            .unwrap()
            .iter()
            .any(|(signal, ..)| signal == "metrics")
    })
    .await;
    let (code, collector) = pod.stop().await;
    assert_eq!(code, exit::TERMINATED);
    tokio::task::block_in_place(|| engine.stdin_closed());

    let batches = collector.batches.lock().unwrap().clone();
    assert!(
        batches
            .iter()
            .all(|(_, auth, _)| auth == "Bearer telemetry-token-1")
    );
    let records: Vec<Value> = batches
        .iter()
        .filter(|(signal, ..)| signal == "logs")
        .flat_map(|(_, _, body)| {
            let resource = &body["resourceLogs"][0]["resource"]["attributes"];
            assert!(resource.as_array().unwrap().contains(
                &json!({"key": "service.name", "value": {"stringValue": "sdk-multiplayer-server"}})
            ));
            body["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
                .as_array()
                .unwrap()
                .clone()
        })
        .collect();
    let attr = |record: &Value, key: &str| -> Option<String> {
        record["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["key"] == key)
            .and_then(|a| a["value"]["stringValue"].as_str().map(str::to_owned))
    };
    let bodies: Vec<(&str, String, String)> = records
        .iter()
        .map(|r| {
            (
                r["severityText"].as_str().unwrap(),
                r["body"]["stringValue"].as_str().unwrap().to_owned(),
                attr(r, "dcl.log.source").unwrap(),
            )
        })
        .collect();
    assert_eq!(
        bodies,
        [
            (
                "WARN",
                "scene room disconnected; reconnecting with a fresh adapter".to_owned(),
                "engine".to_owned()
            ),
            ("INFO", "\"hello\" 1".to_owned(), "scene".to_owned()),
            ("ERROR", "boom".to_owned(), "scene".to_owned()),
        ]
    );
    for (i, record) in records.iter().enumerate() {
        assert_eq!(
            attr(record, "dcl.scene.key").as_deref(),
            Some("world:myworld.dcl.eth:0,0")
        );
        assert_eq!(attr(record, "dcl.scene.entity_id").as_deref(), Some(HASH));
        assert_eq!(attr(record, "dcl.execution.id").as_deref(), Some(EXECUTION));
        assert_eq!(
            attr(record, "dcl.realm").as_deref(),
            Some("myworld.dcl.eth")
        );
        assert_eq!(
            attr(record, "dcl.scene.base_parcel").as_deref(),
            Some("0,0")
        );
        assert_eq!(attr(record, "dcl.event.seq"), Some((i + 1).to_string()));
        assert_eq!(attr(record, "dcl.engine.start").as_deref(), Some("0"));
        assert!(uuid::Uuid::parse_str(&attr(record, "dcl.event.id").unwrap()).is_ok());
    }
    let metrics: Vec<Value> = batches
        .iter()
        .filter(|(signal, ..)| signal == "metrics")
        .flat_map(|(_, _, body)| {
            body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
                .as_array()
                .unwrap()
                .clone()
        })
        .collect();
    let mut names: Vec<&str> = metrics
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "dcl.scene.cpu.percent",
            "dcl.scene.cpu.run_ms",
            "dcl.scene.cpu.ticks",
            "dcl.scene.ws.refused"
        ]
    );
    let percent = metrics
        .iter()
        .find(|m| m["name"] == "dcl.scene.cpu.percent")
        .unwrap();
    assert_eq!(percent["gauge"]["dataPoints"][0]["asDouble"], 0.5);
    let engine_start = percent["gauge"]["dataPoints"][0]["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["key"] == "dcl.engine.start")
        .map(|a| a["value"]["stringValue"].clone());
    assert_eq!(engine_start, Some(json!("0")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_engine_is_a_new_incarnation() {
    let pod = start(Options::default()).await;
    let mut engine = pod.engine().await;
    let first = add_scene(&pod, &mut engine, Some(ADDRESS)).await;
    assert_eq!(first["creditsAssignment"], format!("{EXECUTION}:0"));
    engine.ctl(json!({"type": "scene-live", "scene": HASH}));
    eventually("readiness", || pod.readiness.get()).await;

    drop(engine);
    eventually("not ready after the engine exits", || !pod.readiness.get()).await;

    let mut engine = pod.engine().await;
    // nothing written for the old engine reaches the new one
    tokio::task::block_in_place(|| engine.no_command(Duration::from_millis(100)));
    let second = add_scene(&pod, &mut engine, None).await;
    assert_eq!(second["creditsAssignment"], format!("{EXECUTION}:1"));
    assert!(second.get("pulseGrant").is_none(), "no address, no grant");
    let calls = pod.calls();
    assert_eq!(calls[1].1["engineStart"], 1);
    assert_eq!(
        calls[1].1["want"],
        json!(["room-adapter", "storage-delegation", "credits-delegation"])
    );
    assert!(calls[1].1.get("engineAddress").is_none());

    // a restarted supervisor keeps counting on the shared volume
    let dir = pod.dir.clone();
    let (code, _) = pod.stop().await;
    assert_eq!(code, exit::TERMINATED);
    tokio::task::block_in_place(|| engine.stdin_closed());
    drop(engine);
    let pod = start(Options {
        dir: Some(dir),
        ..Default::default()
    })
    .await;
    let mut engine = pod.engine().await;
    let third = add_scene(&pod, &mut engine, Some(ADDRESS)).await;
    assert_eq!(third["creditsAssignment"], format!("{EXECUTION}:2"));
    assert_eq!(pod.stop().await.0, exit::TERMINATED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn superseded_removes_the_scene_and_exits_cleanly() {
    let pod = start(Options {
        respond: Arc::new(|_, _| error(StatusCode::CONFLICT, "superseded")),
        ..Default::default()
    })
    .await;
    let mut engine = pod.engine().await;
    let command = add_scene(&pod, &mut engine, Some(ADDRESS)).await;
    assert_eq!(command, json!({"type": "remove-scene", "sceneId": HASH}));
    assert_eq!(pod.exit_code().await, exit::SUPERSEDED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fatal_refusals_exit_78() {
    for (respond, calls) in [
        (
            Arc::new(|_: &Value, _| error(StatusCode::BAD_REQUEST, "bad-request")) as Responder,
            1,
        ),
        (
            Arc::new(|_: &Value, _| error(StatusCode::FORBIDDEN, "not-assigned")),
            1,
        ),
        // stamped `failed-at`: each kubelet restart in the cooldown is refused once
        (
            Arc::new(|_: &Value, _| error(StatusCode::CONFLICT, "terminating")),
            1,
        ),
        (
            Arc::new(|_: &Value, _| error(StatusCode::FORBIDDEN, "image-not-pinned")),
            1,
        ),
        (
            Arc::new(|_: &Value, _| error(StatusCode::CONFLICT, "stale-engine")),
            6,
        ),
        (
            Arc::new(|_: &Value, _| error(StatusCode::UNAUTHORIZED, "unauthenticated")),
            2,
        ),
        (Arc::new(|_: &Value, _| error(StatusCode::NOT_FOUND, "")), 1),
        // another scene's credentials, or a 200 without what was asked for
        (
            Arc::new(|_: &Value, _| {
                (StatusCode::OK, axum::Json(json!({"v": 1, "sceneId": "other", "roomAdapter": "a", "storageDelegation": "s", "creditsDelegation": {"assignment": "x", "delegation": "c"}}))).into_response()
            }),
            1,
        ),
        (
            Arc::new(|_: &Value, _| {
                (StatusCode::OK, axum::Json(json!({"v": 1, "sceneId": HASH}))).into_response()
            }),
            1,
        ),
    ] {
        let pod = start(Options {
            respond,
            ..Default::default()
        })
        .await;
        let mut engine = pod.engine().await;
        engine.ctl(json!({"type": "starting"}));
        let mint = pod.mint.clone();
        let code = pod.exit_code().await;
        assert_eq!(code, exit::FATAL);
        assert_eq!(mint.calls.lock().unwrap().len(), calls);
        tokio::task::block_in_place(|| engine.stdin_closed());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_answers_are_retried() {
    let respond: Responder = Arc::new(|request, n| match n {
        0 => error(StatusCode::SERVICE_UNAVAILABLE, "upstream-unavailable"),
        1 => StatusCode::BAD_GATEWAY.into_response(),
        2 => (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "1")],
            axum::Json(json!({"error": "rate-limited"})),
        )
            .into_response(),
        3 => error(StatusCode::CONFLICT, "stale-engine"),
        _ => grant_all(request, n),
    });
    let pod = start(Options {
        respond,
        ..Default::default()
    })
    .await;
    let mut engine = pod.engine().await;
    let started = Instant::now();
    let add = add_scene(&pod, &mut engine, None).await;
    assert_eq!(add["type"], "add-scene");
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "Retry-After was honoured"
    );
    assert_eq!(pod.calls().len(), 5);
    assert_eq!(pod.stop().await.0, exit::TERMINATED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn engine_outcomes_map_to_exit_codes() {
    for (event, code, body) in [
        (
            json!({"type": "scene-broken", "scene": HASH}),
            exit::SCENE_BROKEN,
            "scene reported broken by runtime",
        ),
        (
            json!({"type": "scene-failed", "scene": HASH, "error": "adapter refused"}),
            exit::FATAL,
            "scene failed: adapter refused",
        ),
    ] {
        let pod = start(Options::default()).await;
        let mut engine = pod.engine().await;
        add_scene(&pod, &mut engine, None).await;
        // another scene's outcome is not ours
        engine.ctl(json!({"type": "scene-broken", "scene": "other"}));
        engine.ctl(event);
        let collector = pod.collector.clone();
        assert_eq!(pod.exit_code().await, code);
        tokio::task::block_in_place(|| engine.stdin_closed());
        let batches = collector.batches.lock().unwrap();
        let logged = batches
            .iter()
            .any(|(_, _, body_json)| body_json.to_string().contains(body));
        assert!(logged, "the outcome is in the scene's log");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chatty_scene_is_rate_limited_with_a_notice() {
    let pod = start(Options {
        limits: Limits {
            lines_per_second: 1,
            burst_lines: 3,
            bytes_per_second: 1024,
            burst_bytes: 1024,
        },
        ..Default::default()
    })
    .await;
    let mut engine = pod.engine().await;
    add_scene(&pod, &mut engine, None).await;
    for i in 0..10 {
        engine.emit(&format!(
            "@scene-log {}",
            json!({"scene": HASH, "level": "log", "msg": format!("line {i}")})
        ));
    }
    // the bridge routes lines in order: once this event lands, every line has been seen
    engine.ctl(json!({"type": "scene-live", "scene": HASH}));
    eventually("readiness", || pod.readiness.get()).await;
    let (code, collector) = pod.stop().await;
    assert_eq!(code, exit::TERMINATED);
    let batches = collector.batches.lock().unwrap();
    let bodies: Vec<String> = batches
        .iter()
        .filter(|(signal, ..)| signal == "logs")
        .flat_map(|(_, _, body)| {
            body["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
                .as_array()
                .unwrap()
                .clone()
        })
        .map(|r| r["body"]["stringValue"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(&bodies[..3], ["line 0", "line 1", "line 2"]);
    let notice = bodies.last().unwrap();
    assert!(
        notice.starts_with("Rate limit: dropped 7 log lines ("),
        "{bodies:?}"
    );
}

/// The engine container's entrypoint form: a shell that redirects its streams to the FIFOs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shell_redirected_engine_process() {
    let pod = start(Options::default()).await;
    let script = format!(
        r#"exec <"$SCENE_CONTROL_DIR/ctl.in" >"$SCENE_CONTROL_DIR/ctl.out"
echo '@bevy-ctl {{"type":"starting"}}'
read -r add
printf '%s\n' "$add" >"$SCENE_CONTROL_DIR/received"
echo '@bevy-ctl {{"type":"scene-live","scene":"{HASH}"}}'
read -r rest || exit 0
exit 3"#
    );
    // The engine container waits for the startup probe before opening either FIFO.
    eventually("supervisor startup", || pod.readiness.started()).await;
    let mut child = tokio::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .env("SCENE_CONTROL_DIR", &pod.dir)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    eventually("readiness", || pod.readiness.get()).await;
    let received: Value =
        serde_json::from_str(&std::fs::read_to_string(pod.dir.join("received")).unwrap()).unwrap();
    assert_eq!(received["type"], "add-scene");
    assert_eq!(received["sceneId"], HASH);
    assert_eq!(pod.stop().await.0, exit::TERMINATED);
    // the supervisor's exit is EOF on the engine's stdin
    let status = tokio::time::timeout(WAIT, child.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}

/// A supervisor restarted while the previous engine is still exiting finds that engine's ends
/// of the FIFOs open. It is not a new run: the next engine mints with the kubelet's count.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engine_still_exiting_is_not_counted_by_a_restarted_supervisor() {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let pod = start(Options::default()).await;
    let mut engine = pod.engine().await;
    let first = add_scene(&pod, &mut engine, None).await;
    assert_eq!(first["creditsAssignment"], format!("{EXECUTION}:0"));
    // the engine process's own ends, open until it has exited
    let paths = Paths::in_dir(&pod.dir);
    let nonblock = nix::fcntl::OFlag::O_NONBLOCK.bits();
    let held_in = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nonblock)
        .open(&paths.ctl_in)
        .unwrap();
    let held_out = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(nonblock)
        .open(&paths.ctl_out)
        .unwrap();
    // a writer on our stdin: a read finds nothing yet instead of EOF
    let supervised = || {
        let mut buf = [0u8; 64];
        matches!((&held_in).read(&mut buf), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    };
    let stdin_ended = || matches!((&held_in).read(&mut [0u8; 64]), Ok(0));
    assert!(supervised());

    let dir = pod.dir.clone();
    assert_eq!(pod.stop().await.0, exit::TERMINATED);
    tokio::task::block_in_place(|| engine.stdin_closed());
    drop(engine);
    // the first supervisor's bridge outlives it in this process, unlike in a pod; a control
    // line it cannot deliver ends it, and with it the last reader of our stdout
    eventually("the first supervisor's bridge to end", || {
        (&held_out)
            .write_all(b"@bevy-ctl {\"type\":\"stdin-closed\"}\n")
            .is_err()
    })
    .await;
    assert!(stdin_ended());

    let pod = start(Options {
        dir: Some(dir),
        ..Default::default()
    })
    .await;
    eventually("the restarted supervisor to open both FIFOs", || {
        (&held_out).write_all(b"[headless] closing\n").is_ok() && supervised()
    })
    .await;
    // the engine exits; the supervisor then closes that incarnation's stdin
    drop(held_out);
    eventually("the exiting engine's incarnation to end", stdin_ended).await;
    drop(held_in);

    let mut engine = pod.engine().await;
    let second = add_scene(&pod, &mut engine, None).await;
    assert_eq!(second["creditsAssignment"], format!("{EXECUTION}:1"));
    assert_eq!(pod.calls()[0].1["engineStart"], 1);
    assert_eq!(
        std::fs::read_to_string(pod.dir.join("engine-starts"))
            .unwrap()
            .trim(),
        "2"
    );
    assert_eq!(pod.stop().await.0, exit::TERMINATED);
}

/// The pod status can lag the kubelet: `stale-engine` is retried with the count read again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_engine_is_retried_with_the_count_read_again() {
    let dir = std::env::temp_dir().join(format!("ssv-{}", &uuid::Uuid::new_v4().to_string()[..8]));
    std::fs::create_dir_all(&dir).unwrap();
    let counter = dir.join("engine-starts");
    let respond: Responder = Arc::new(move |request, n| {
        if request["engineStart"] == 2 {
            grant_all(request, n)
        } else {
            // the counter moves on after this run was counted as 0
            std::fs::write(&counter, "3\n").unwrap();
            error(StatusCode::CONFLICT, "stale-engine")
        }
    });
    let pod = start(Options {
        respond,
        dir: Some(dir),
        ..Default::default()
    })
    .await;
    let mut engine = pod.engine().await;
    let add = add_scene(&pod, &mut engine, None).await;
    assert_eq!(add["type"], "add-scene");
    let starts: Vec<Value> = pod
        .calls()
        .iter()
        .map(|(_, body)| body["engineStart"].clone())
        .collect();
    assert_eq!(starts, [json!(0), json!(2)]);
    assert_eq!(pod.stop().await.0, exit::TERMINATED);
}

/// An engine run that never opened the FIFOs leaves the local count behind the pod status; the
/// controller's `expectedEngineStart` brings it forward.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missed_engine_run_is_recovered_from_the_expected_count() {
    let expected = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let respond: Responder = {
        let expected = expected.clone();
        Arc::new(move |request, n| {
            let want = expected.load(std::sync::atomic::Ordering::SeqCst);
            if request["engineStart"] == want {
                grant_all(request, n)
            } else {
                (
                    StatusCode::CONFLICT,
                    axum::Json(json!({"error": "stale-engine", "expectedEngineStart": want})),
                )
                    .into_response()
            }
        })
    };
    let pod = start(Options {
        respond,
        ..Default::default()
    })
    .await;
    let mut engine = pod.engine().await;
    assert_eq!(
        add_scene(&pod, &mut engine, None).await["creditsAssignment"],
        format!("{EXECUTION}:0")
    );
    engine.ctl(json!({"type": "scene-live", "scene": HASH}));
    eventually("readiness", || pod.readiness.get()).await;
    drop(engine);
    eventually("the engine run to end", || !pod.readiness.get()).await;

    // the kubelet restarted the engine twice; the first run died before opening the FIFOs
    expected.store(2, std::sync::atomic::Ordering::SeqCst);
    let mut engine = pod.engine().await;
    let add = add_scene(&pod, &mut engine, None).await;
    assert_eq!(add["creditsAssignment"], format!("{EXECUTION}:2"));
    let starts: Vec<Value> = pod
        .calls()
        .iter()
        .map(|(_, b)| b["engineStart"].clone())
        .collect();
    assert_eq!(
        starts,
        [json!(0), json!(1), json!(2)],
        "adopted and retried at once"
    );
    assert_eq!(
        std::fs::read_to_string(pod.dir.join("engine-starts"))
            .unwrap()
            .trim(),
        "3"
    );

    // a lower expectation is never adopted
    let counter = pod.dir.join("engine-starts");
    expected.store(1, std::sync::atomic::Ordering::SeqCst);
    engine.ctl(json!({"type": "scene-room-disconnected", "scene": HASH}));
    let mint = pod.mint.clone();
    let code = pod.exit_code().await;
    assert_eq!(code, exit::FATAL);
    let calls = mint.calls.lock().unwrap().clone();
    assert_eq!(
        calls.len(),
        3 + 6,
        "five delayed retries after the first refusal"
    );
    assert!(calls[3..].iter().all(|(_, b)| b["engineStart"] == 2));
    assert_eq!(std::fs::read_to_string(&counter).unwrap().trim(), "3");
    tokio::task::block_in_place(|| engine.stdin_closed());
}

/// While the room has players the kubelet restarts a crashing engine without limit: each run
/// mints with its own count, including after runs that died before opening the FIFOs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engine_restarted_without_limit_keeps_its_count() {
    let expected = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let respond: Responder = {
        let expected = expected.clone();
        Arc::new(move |request, n| {
            let want = expected.load(std::sync::atomic::Ordering::SeqCst);
            if request["engineStart"] == want {
                grant_all(request, n)
            } else {
                (
                    StatusCode::CONFLICT,
                    axum::Json(json!({"error": "stale-engine", "expectedEngineStart": want})),
                )
                    .into_response()
            }
        })
    };
    let pod = start(Options {
        respond,
        ..Default::default()
    })
    .await;
    let mut restarts = 0u64;
    for run in 0..40u64 {
        // every seventh restart died before opening the FIFOs
        if run > 0 && run % 7 == 0 {
            restarts += 1;
        }
        expected.store(restarts, std::sync::atomic::Ordering::SeqCst);
        let mut engine = pod.engine().await;
        let add = add_scene(&pod, &mut engine, None).await;
        assert_eq!(add["creditsAssignment"], format!("{EXECUTION}:{restarts}"));
        engine.ctl(json!({"type": "scene-live", "scene": HASH}));
        eventually("readiness", || pod.readiness.get()).await;
        drop(engine);
        eventually("not ready after the engine exits", || !pod.readiness.get()).await;
        restarts += 1;
    }
    let starts: Vec<u64> = pod
        .calls()
        .iter()
        .map(|(_, b)| b["engineStart"].as_u64().unwrap())
        .collect();
    assert!(starts.windows(2).all(|w| w[0] <= w[1]), "{starts:?}");
    assert_eq!(starts.last(), Some(&(restarts - 1)));
    assert_eq!(
        std::fs::read_to_string(pod.dir.join("engine-starts"))
            .unwrap()
            .trim(),
        restarts.to_string()
    );
    assert_eq!(pod.stop().await.0, exit::TERMINATED);
}

/// An engine start count that cannot be written fails setup before the engine may start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unwritable_start_count_fails_setup() {
    let dir = std::env::temp_dir().join(format!("ssv-{}", &uuid::Uuid::new_v4().to_string()[..8]));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("not-a-dir"), "").unwrap();
    let pod = start(Options {
        starts: Some(dir.join("not-a-dir").join("engine-starts")),
        dir: Some(dir),
        ..Default::default()
    })
    .await;
    let readiness = pod.readiness.clone();
    assert_eq!(pod.exit_code().await, exit::SETUP);
    assert!(!readiness.started());
}

/// The lines an engine prints after a terminal event (a stack trace) are still exported.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn last_lines_after_a_failure_are_exported() {
    let pod = start(Options::default()).await;
    let mut engine = pod.engine().await;
    add_scene(&pod, &mut engine, None).await;
    engine.ctl(json!({"type": "scene-failed", "scene": HASH, "error": "boom"}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    engine.emit(&format!(
        "@scene-log {}",
        json!({"scene": HASH, "level": "error", "msg": "ERROR at main.js:1"})
    ));
    tokio::task::block_in_place(|| engine.stdin_closed());
    drop(engine);
    let collector = pod.collector.clone();
    assert_eq!(pod.exit_code().await, exit::FATAL);
    let batches = collector.batches.lock().unwrap();
    assert!(
        batches
            .iter()
            .any(|(_, _, body)| body.to_string().contains("at main.js:1")),
        "the line printed after scene-failed was exported"
    );
}

/// A FIFO replaced by another file ends the supervisor with the setup code.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replaced_fifo_ends_the_supervisor() {
    let pod = start(Options::default()).await;
    let engine = pod.engine().await;
    let ctl_in = pod.dir.join("ctl.in");
    drop(engine);
    std::fs::remove_file(&ctl_in).unwrap();
    std::fs::write(&ctl_in, "not a fifo").unwrap();
    assert_eq!(pod.exit_code().await, exit::SETUP);
}

/// A FIFO re-created at its path ends the supervisor too: nothing can reach the old one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recreated_fifo_ends_the_supervisor() {
    let pod = start(Options::default()).await;
    let engine = pod.engine().await;
    let ctl_in = pod.dir.join("ctl.in");
    drop(engine);
    // holds the old inode so the new FIFO cannot reuse its number
    let old = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&ctl_in)
        .unwrap();
    std::fs::remove_file(&ctl_in).unwrap();
    nix::unistd::mkfifo(&ctl_in, nix::sys::stat::Mode::from_bits_truncate(0o660)).unwrap();
    drop(old);
    assert_eq!(pod.exit_code().await, exit::SETUP);
}
