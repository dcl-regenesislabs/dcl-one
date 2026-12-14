//! Every query against a real ClickHouse that has the scene telemetry schema loaded
//! (`scene_logs`, `otel_metrics_gauge`, `otel_metrics_sum`). It skips unless
//! `SCENE_INSIGHTS_TEST_CLICKHOUSE_URL` is set; `SCENE_INSIGHTS_TEST_CLICKHOUSE_USER`,
//! `_PASSWORD` and `_DATABASE` (default `scene_telemetry`) name a user that may also insert.
//! `_READER_USER` and `_READER_PASSWORD`, when set, run the queries as the deployment's reader
//! (its `readonly = 2` profile and setting constraints) instead. Each run writes under fresh
//! scene keys, so it can share a store with other runs.

#![allow(clippy::unwrap_used, reason = "test support")]

use std::time::Duration;

use catalyst_scene_insights::cursor::TailPosition;
use catalyst_scene_insights::queries::{
    self, LogFilters, LogRow, MetricKind, Order, Scope, Series,
};
use catalyst_scene_insights::range::Range;
use catalyst_scene_insights::store::{Store, StoreConfig};

struct Env {
    url: String,
    user: String,
    password: String,
    database: String,
    reader: Option<(String, String)>,
}

fn env() -> Option<Env> {
    let var = |name: &str| std::env::var(format!("SCENE_INSIGHTS_TEST_CLICKHOUSE_{name}")).ok();
    Some(Env {
        url: var("URL")?,
        user: var("USER").unwrap_or_else(|| "default".into()),
        password: var("PASSWORD").unwrap_or_default(),
        database: var("DATABASE").unwrap_or_else(|| "scene_telemetry".into()),
        reader: var("READER_USER").map(|user| (user, var("READER_PASSWORD").unwrap_or_default())),
    })
}

async fn exec(env: &Env, sql: String) {
    let mut url = reqwest::Url::parse(&format!("{}/", env.url.trim_end_matches('/'))).unwrap();
    url.query_pairs_mut().append_pair("database", &env.database);
    let response = reqwest::Client::new()
        .post(url)
        .header("X-ClickHouse-User", &env.user)
        .header("X-ClickHouse-Key", &env.password)
        .body(sql)
        .send()
        .await
        .unwrap();
    let status = response.status();
    assert!(status.is_success(), "{}", response.text().await.unwrap());
}

fn log_values(
    key: &str,
    ts_ns: i64,
    seq: u64,
    severity: u8,
    body: &str,
    execution: &str,
    id: u128,
) -> String {
    format!(
        "(fromUnixTimestamp64Nano(toInt64({ts_ns})), toDateTime(intDiv({ts_ns}, 1000000000)), {severity}, '', '{body}', \
'{key}', 'bafyentity', '{execution}', toUUID('{}'), {seq}, 'scene-pod-a', 'scene')",
        uuid::Uuid::from_u128(id)
    )
}

#[tokio::test]
async fn every_query_runs_on_the_store_and_stays_in_its_scene() {
    let Some(env) = env() else {
        return;
    };
    let run = uuid::Uuid::new_v4().simple().to_string();
    let key = format!("world:test-{run}.dcl.eth:0,0");
    let other = format!("world:test-{run}.dcl.eth:9,9");
    let now_ms = chrono::Utc::now().timestamp_millis();
    let t0 = (now_ms - 120_000) * 1_000_000;

    // Three lines of the scene (two in the same nanosecond, told apart by Seq) and one of another.
    exec(
        &env,
        format!(
            "INSERT INTO scene_logs (Timestamp, TimestampTime, SeverityNumber, SeverityText, Body, SceneKey, \
EntityId, ExecutionId, EventId, Seq, InstanceId, Source) VALUES {}, {}, {}, {}",
            log_values(&key, t0, 1, 9, "player joined", "exec-1", 1),
            log_values(&key, t0 + 1_000_000_000, 2, 17, "boom 50% off", "exec-1", 2),
            log_values(&key, t0 + 1_000_000_000, 3, 13, "careful", "exec-2", 3),
            log_values(&other, t0 + 2_000_000_000, 1, 17, "boom elsewhere", "exec-9", 4),
        ),
    )
    .await;
    let metric_attrs = |k: &str, exec: &str| {
        format!(
            "map('dcl.scene.key', '{k}', 'dcl.execution.id', '{exec}', 'dcl.scene.entity_id', 'bafyentity')"
        )
    };
    exec(
        &env,
        format!(
            "INSERT INTO otel_metrics_gauge (ServiceName, MetricName, MetricUnit, Attributes, TimeUnix, Value) VALUES \
('svc', 'dcl.scene.mem.heap_used', 'bytes', {}, fromUnixTimestamp64Nano(toInt64({t0})), 10), \
('svc', 'dcl.scene.mem.heap_used', 'bytes', {}, fromUnixTimestamp64Nano(toInt64({})), 30), \
('svc', 'dcl.scene.mem.heap_used', 'bytes', {}, fromUnixTimestamp64Nano(toInt64({t0})), 999)",
            metric_attrs(&key, "exec-1"),
            metric_attrs(&key, "exec-1"),
            t0 + 1_000_000_000,
            metric_attrs(&other, "exec-9"),
        ),
    )
    .await;
    exec(
        &env,
        format!(
            "INSERT INTO otel_metrics_sum (ServiceName, MetricName, MetricUnit, Attributes, TimeUnix, Value, AggregationTemporality, IsMonotonic) VALUES \
('svc', 'dcl.scene.logs.lines', '1', {}, fromUnixTimestamp64Nano(toInt64({t0})), 20, 1, true), \
('svc', 'not.a.scene.metric', '1', {}, fromUnixTimestamp64Nano(toInt64({t0})), 1, 1, true)",
            metric_attrs(&key, "exec-2"),
            metric_attrs(&key, "exec-2"),
        ),
    )
    .await;

    let (user, password) = env
        .reader
        .clone()
        .unwrap_or_else(|| (env.user.clone(), env.password.clone()));
    let store = Store::new(StoreConfig {
        url: env.url.clone(),
        user,
        password,
        database: env.database.clone(),
        max_concurrent: 4,
        tail_queries: 1,
        query_timeout: Duration::from_secs(10),
    })
    .unwrap();
    assert!(store.ping().await);
    let range = Range {
        from_ms: now_ms - 600_000,
        to_ms: now_ms,
    };

    // Newest first, two per page, then the rest after the cursor.
    let page: Vec<LogRow> = store
        .rows(&queries::search_logs(
            Scope::all(&key),
            range,
            &LogFilters::default(),
            Order::Desc,
            None,
            2,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(page.iter().map(|r| r.seq).collect::<Vec<_>>(), [3, 2]);
    let rest: Vec<LogRow> = store
        .rows(&queries::search_logs(
            Scope::all(&key),
            range,
            &LogFilters::default(),
            Order::Desc,
            Some(page[1].search_cursor()),
            10,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(
        rest.iter().map(|r| r.message.as_str()).collect::<Vec<_>>(),
        ["player joined"]
    );

    let filters = LogFilters {
        min_level: Some(2),
        sources: vec!["scene".into()],
        execution: Some("exec-1".into()),
        text: Some("50% OFF".into()),
    };
    let hits: Vec<LogRow> = store
        .rows(&queries::search_logs(
            Scope::all(&key),
            range,
            &filters,
            Order::Asc,
            None,
            10,
            4,
        ))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].level, hits[0].message.as_str(), hits[0].truncated),
        (3, "boom", 1)
    );

    let executions: Vec<queries::ExecutionRow> = store
        .rows(&queries::executions(Scope::all(&key), range, None, 100))
        .await
        .unwrap();
    let mut ids: Vec<_> = executions
        .iter()
        .map(|e| (e.execution_id.as_str(), e.lines))
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, [("exec-1", 2), ("exec-2", 1)]);

    // The tail: from a minute back, every line of the scene and none of the other.
    let start: Vec<queries::StartRow> = store
        .rows(&queries::tail_start(Scope::all(&key), 0))
        .await
        .unwrap();
    assert!((start[0].start_ms - chrono::Utc::now().timestamp_millis()).abs() < 60_000);
    let retention_s = (now_ms - 7 * 86_400_000) / 1000;
    let polled: Vec<LogRow> = store
        .rows(&queries::tail_poll(
            Scope::all(&key),
            &LogFilters::default(),
            TailPosition::after_inserted(now_ms - 60_000),
            retention_s,
            0,
            2,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(polled.len(), 2);
    let after: Vec<LogRow> = store
        .rows(&queries::tail_poll(
            Scope::all(&key),
            &LogFilters::default(),
            polled[1].tail_position(),
            retention_s,
            0,
            10,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(after.len(), 1);
    assert!(
        polled
            .iter()
            .chain(&after)
            .all(|r| !r.message.contains("elsewhere"))
    );
    let replay: Vec<LogRow> = store
        .rows(&queries::tail_replay(
            Scope::all(&key),
            &LogFilters::default(),
            start[0].start_ms + 60_000,
            retention_s,
            2,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(replay.iter().map(|r| r.seq).collect::<Vec<_>>(), [3, 2]);

    let names: Vec<queries::MetricNameRow> = store
        .rows(&queries::metric_names(
            Scope::all(&key),
            range,
            Some("svc"),
            100,
        ))
        .await
        .unwrap();
    assert_eq!(
        names
            .iter()
            .map(|n| (n.name.as_str(), n.kind.as_str(), n.unit.as_str()))
            .collect::<Vec<_>>(),
        [
            ("dcl.scene.logs.lines", "sum", "1"),
            ("dcl.scene.mem.heap_used", "gauge", "bytes")
        ]
    );
    let series = |kind, metric, execution| Series {
        kind,
        metric,
        range,
        step_s: 3600,
        execution,
        service: None,
        max_buckets: 1500,
    };
    let gauge: Vec<queries::BucketRow> = store
        .rows(&queries::metric_series(
            Scope::all(&key),
            &series(MetricKind::Gauge, "dcl.scene.mem.heap_used", Some("exec-1")),
        ))
        .await
        .unwrap();
    let total: f64 = gauge.iter().filter_map(|b| b.b).fold(0.0, f64::max);
    assert_eq!(total, 30.0, "the other scene's 999 is never read");
    let sum: Vec<queries::BucketRow> = store
        .rows(&queries::metric_series(
            Scope::all(&key),
            &series(MetricKind::Sum, "dcl.scene.logs.lines", None),
        ))
        .await
        .unwrap();
    assert_eq!(sum.iter().filter_map(|b| b.a).sum::<f64>(), 20.0);

    // A grant limited to the deployment never reads an earlier entity's rows.
    let redeployed = format!("world:test-{run}.dcl.eth:5,5");
    exec(
        &env,
        format!(
            "INSERT INTO scene_logs (Timestamp, TimestampTime, SeverityNumber, SeverityText, Body, SceneKey, \
EntityId, ExecutionId, EventId, Seq, InstanceId, Source) VALUES {}, {}",
            log_values(&redeployed, t0, 1, 9, "current", "exec-1", 7),
            log_values(&redeployed, t0, 2, 9, "earlier", "exec-0", 8).replace("'bafyentity'", "'bafyearlier'"),
        ),
    )
    .await;
    let scoped: Vec<LogRow> = store
        .rows(&queries::search_logs(
            Scope::entity(&redeployed, "bafyentity"),
            range,
            &LogFilters::default(),
            Order::Asc,
            None,
            10,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(
        scoped
            .iter()
            .map(|r| r.message.as_str())
            .collect::<Vec<_>>(),
        ["current"]
    );
    let polled: Vec<LogRow> = store
        .rows(&queries::tail_poll(
            Scope::entity(&redeployed, "bafyentity"),
            &LogFilters::default(),
            TailPosition::after_inserted(now_ms - 60_000),
            retention_s,
            0,
            10,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(polled.len(), 1);
    let executions: Vec<queries::ExecutionRow> = store
        .rows(&queries::executions(
            Scope::entity(&redeployed, "bafyentity"),
            range,
            None,
            100,
        ))
        .await
        .unwrap();
    assert_eq!(executions.len(), 1);
    assert_eq!(executions[0].execution_id, "exec-1");

    // Typed text arrives as written: a backslash, a tab, a quote and LIKE's own wildcards.
    let esc = format!("world:test-{run}.dcl.eth:3,3");
    exec(
        &env,
        format!(
            "INSERT INTO scene_logs (Timestamp, TimestampTime, SeverityNumber, SeverityText, Body, SceneKey, \
EntityId, ExecutionId, EventId, Seq, InstanceId, Source) VALUES {}, {}",
            log_values(&esc, t0, 1, 9, "C:\\\\temp it\\'s 100%_done\\tTAB", "exec-1", 5),
            log_values(&esc, t0 + 1, 2, 9, "C:temp its 1000 done TAB", "exec-1", 6),
        ),
    )
    .await;
    for text in ["c:\\temp it's 100%_done\ttab", "\\", "%_", "\t"] {
        let filters = LogFilters {
            text: Some(text.into()),
            ..LogFilters::default()
        };
        let hits: Vec<LogRow> = store
            .rows(&queries::search_logs(
                Scope::all(&esc),
                range,
                &filters,
                Order::Asc,
                None,
                10,
                8192,
            ))
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|r| r.seq).collect::<Vec<_>>(),
            [1],
            "{text:?}"
        );
    }

    // A page over the result cap: 600 lines of 8192 four-byte characters (about 19 MiB) fail
    // as too large at 1000 rows, and are read again as a shorter page.
    let big = format!("world:test-{run}.dcl.eth:4,4");
    exec(
        &env,
        format!(
            "INSERT INTO scene_logs (Timestamp, TimestampTime, SeverityNumber, Body, SceneKey, EventId, Seq, Source) \
SELECT fromUnixTimestamp64Nano(toInt64({t0}) + number), toDateTime(intDiv({t0}, 1000000000)), 9, \
repeat('\u{1F600}', 8192), '{big}', generateUUIDv4(), number, 'scene' FROM numbers(600)"
        ),
    )
    .await;
    let page = |n: u32| {
        queries::search_logs(
            Scope::all(&big),
            range,
            &LogFilters::default(),
            Order::Desc,
            None,
            n + 1,
            8192,
        )
    };
    assert_eq!(
        store.rows::<LogRow>(&page(1000)).await.unwrap_err(),
        catalyst_scene_insights::store::StoreError::TooLarge
    );
    let (limit, rows) = catalyst_scene_insights::api::log_page(&store, 1000, page)
        .await
        .unwrap();
    assert_eq!((limit, rows.len()), (100, 101));
}

/// A batch a retry stored twice is read once by pages and the replay, across page boundaries
/// too; lines without an event id stay apart, and the live tail delivers each stored row.
#[tokio::test]
async fn a_batch_stored_twice_is_read_once_by_pages_and_the_replay() {
    let Some(env) = env() else {
        return;
    };
    let run = uuid::Uuid::new_v4().simple().to_string();
    let key = format!("world:test-{run}.dcl.eth:0,0");
    let now_ms = chrono::Utc::now().timestamp_millis();
    let t0 = (now_ms - 120_000) * 1_000_000;
    let batch = format!(
        "INSERT INTO scene_logs (Timestamp, TimestampTime, SeverityNumber, SeverityText, Body, SceneKey, \
EntityId, ExecutionId, EventId, Seq, InstanceId, Source) VALUES {}, {}, {}, {}",
        log_values(&key, t0, 1, 9, "first", "exec-1", 1),
        log_values(&key, t0 + 1, 2, 9, "second", "exec-1", 2),
        // Two lines without an event id, told apart by Seq.
        log_values(&key, t0 + 2, 3, 9, "third", "exec-1", 0),
        log_values(&key, t0 + 2, 4, 9, "fourth", "exec-1", 0),
    );
    exec(&env, batch.clone()).await;
    exec(&env, batch).await;

    let (user, password) = env
        .reader
        .clone()
        .unwrap_or_else(|| (env.user.clone(), env.password.clone()));
    let store = Store::new(StoreConfig {
        url: env.url.clone(),
        user,
        password,
        database: env.database.clone(),
        max_concurrent: 4,
        tail_queries: 1,
        query_timeout: Duration::from_secs(10),
    })
    .unwrap();
    let range = Range {
        from_ms: now_ms - 600_000,
        to_ms: now_ms,
    };
    let page = |order, cursor, limit| {
        queries::search_logs(
            Scope::all(&key),
            range,
            &LogFilters::default(),
            order,
            cursor,
            limit,
            8192,
        )
    };
    let all: Vec<LogRow> = store.rows(&page(Order::Asc, None, 10)).await.unwrap();
    assert_eq!(all.iter().map(|r| r.seq).collect::<Vec<_>>(), [1, 2, 3, 4]);

    // One line a page, each way: every line once, none skipped.
    for (order, expected) in [(Order::Asc, [1, 2, 3, 4]), (Order::Desc, [4, 3, 2, 1])] {
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let rows: Vec<LogRow> = store.rows(&page(order, cursor, 1)).await.unwrap();
            let Some(row) = rows.first() else {
                break;
            };
            seen.push(row.seq);
            cursor = Some(row.search_cursor());
        }
        assert_eq!(seen, expected);
    }

    let retention_s = (now_ms - 7 * 24 * 3_600_000) / 1000;
    let replay: Vec<LogRow> = store
        .rows(&queries::tail_replay(
            Scope::all(&key),
            &LogFilters::default(),
            now_ms + 60_000,
            retention_s,
            10,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(
        replay.iter().map(|r| r.seq).collect::<Vec<_>>(),
        [4, 3, 2, 1]
    );

    // The tail follows insertions: both stored copies are delivered.
    let polled: Vec<LogRow> = store
        .rows(&queries::tail_poll(
            Scope::all(&key),
            &LogFilters::default(),
            TailPosition::after_inserted(now_ms - 60_000),
            retention_s,
            0,
            100,
            8192,
        ))
        .await
        .unwrap();
    assert_eq!(polled.len(), 8);
}
