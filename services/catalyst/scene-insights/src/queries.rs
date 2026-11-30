//! The store's queries. Each is fixed SQL with ClickHouse query parameters (`{name:Type}`,
//! sent as `param_<name>`): no value is ever spliced into the text. Every query takes the
//! [`SceneScope`] first: this deployment's scene source and the authorized scene key, bound as
//! `SceneSource = {scene_source:String} AND SceneKey = {scene_key:String}` on every table read
//! (a scene key is unique only within its source). Every one is bounded in time: an explicit
//! range clamped to retention, or the retention start.
//!
//! Tables (the telemetry store schema): `scene_logs`, sorted by
//! `(SceneSource, SceneKey, TimestampTime, Timestamp, Seq, EventId)`, and `otel_metrics_gauge` /
//! `otel_metrics_sum`, sorted by `(ServiceName, SceneSource, SceneKey, MetricName, TimeUnix)`.

use serde::Deserialize;
use uuid::Uuid;

use crate::cursor::{SearchCursor, TailPosition};
use crate::range::Range;

/// The metric names served: `dcl.scene.<group>.<field>`.
pub const METRIC_NAME_PATTERN: &str = r"^dcl\.scene\.[a-z0-9_]+\.[a-z0-9_]+$";

/// The scene a query reads: the source this deployment serves (`SCENE_INSIGHTS_SOURCE`) and
/// the scene key access was checked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneScope<'a> {
    pub source: &'a str,
    pub key: &'a str,
}

/// The scene condition of every table read.
const SCENE: &str = "SceneSource = {scene_source:String} AND SceneKey = {scene_key:String}";

/// One statement and its parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub sql: String,
    pub params: Vec<(&'static str, String)>,
    /// Run often (tail polls, the readiness probe): the store logs only its failures.
    pub quiet: bool,
}

impl Query {
    fn new(scene: SceneScope<'_>) -> Self {
        Self {
            sql: String::new(),
            params: vec![
                ("scene_source", scene.source.to_owned()),
                ("scene_key", scene.key.to_owned()),
            ],
            quiet: false,
        }
    }

    fn bind(&mut self, name: &'static str, value: impl ToString) {
        self.params.push((name, value.to_string()));
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// The level rank of a row: OpenTelemetry severity numbers first (1-8 debug, 9-12 info, 13-16
/// warn, 17+ error), the severity text when the number is unset, info otherwise.
const LEVEL: &str = "multiIf(SeverityNumber >= 17, 3, SeverityNumber >= 13, 2, SeverityNumber >= 9, 1, \
SeverityNumber >= 1, 0, lower(SeverityText) IN ('error', 'fatal', 'critical'), 3, \
lower(SeverityText) IN ('warn', 'warning'), 2, lower(SeverityText) IN ('debug', 'trace'), 0, 1)";

/// The columns of a log entry, the message cut to `{max_chars}` characters.
fn entry_columns() -> String {
    format!(
        "toString(EventId) AS event_id, toUnixTimestamp64Nano(Timestamp) AS ts_ns, Seq AS seq, \
{LEVEL} AS level, toString(Source) AS source, ExecutionId AS execution_id, EntityId AS entity_id, \
substringUTF8(Body, 1, {{max_chars:UInt32}}) AS message, lengthUTF8(Body) > {{max_chars:UInt32}} AS truncated"
    )
}

/// A log row as [`entry_columns`] selects it, with the tail's insertion time when asked.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LogRow {
    pub event_id: Uuid,
    pub ts_ns: i64,
    pub seq: u64,
    pub level: u8,
    pub source: String,
    pub execution_id: String,
    pub entity_id: String,
    pub message: String,
    pub truncated: u8,
    #[serde(default)]
    pub inserted_ms: i64,
}

impl LogRow {
    pub fn search_cursor(&self) -> SearchCursor {
        SearchCursor {
            ts_ns: self.ts_ns,
            seq: self.seq,
            event_id: self.event_id,
        }
    }

    pub fn tail_position(&self) -> TailPosition {
        TailPosition {
            inserted_ms: self.inserted_ms,
            ts_ns: self.ts_ns,
            seq: self.seq,
            event_id: self.event_id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Asc,
    Desc,
}

/// The filters of `/v1/logs`, already validated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogFilters {
    /// Minimum level rank (0 debug .. 3 error).
    pub min_level: Option<u8>,
    pub sources: Vec<String>,
    pub execution: Option<String>,
    /// Literal text, matched ASCII case-insensitively.
    pub text: Option<String>,
}

/// `text` as a `LIKE` pattern over `lower(Body)`: lowercased, its wildcards escaped.
pub fn like_pattern(text: &str) -> String {
    let mut out = String::from("%");
    for c in text.to_ascii_lowercase().chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// A page of `/v1/logs`: `limit` rows (the caller asks one more to tell whether more match)
/// in the sort key's order, after `cursor`.
pub fn search_logs(
    scene: SceneScope<'_>,
    range: Range,
    filters: &LogFilters,
    order: Order,
    cursor: Option<SearchCursor>,
    limit: u32,
    max_chars: u32,
) -> Query {
    let mut q = Query::new(scene);
    let mut sql = format!(
        "SELECT {} FROM scene_logs WHERE {SCENE} \
AND TimestampTime >= toDateTime({{from_s:Int64}}) AND TimestampTime <= toDateTime({{to_s:Int64}}) \
AND Timestamp >= fromUnixTimestamp64Nano({{from_ns:Int64}}) AND Timestamp <= fromUnixTimestamp64Nano({{to_ns:Int64}})",
        entry_columns()
    );
    q.bind("max_chars", max_chars);
    q.bind("from_s", range.from_ms.div_euclid(1000));
    q.bind("to_s", range.to_ms.div_euclid(1000));
    q.bind("from_ns", range.from_ns());
    q.bind("to_ns", range.to_ns());
    if let Some(level) = filters.min_level {
        sql.push_str(" AND level >= {min_level:UInt8}");
        q.bind("min_level", level);
    }
    if !filters.sources.is_empty() {
        sql.push_str(" AND Source IN {sources:Array(String)}");
        q.bind("sources", array_literal(&filters.sources));
    }
    if let Some(execution) = &filters.execution {
        sql.push_str(" AND ExecutionId = {execution:String}");
        q.bind("execution", execution);
    }
    if let Some(text) = &filters.text {
        sql.push_str(" AND lower(Body) LIKE {pattern:String}");
        q.bind("pattern", like_pattern(text));
    }
    let (op, dir) = match order {
        Order::Asc => (">", "ASC"),
        Order::Desc => ("<", "DESC"),
    };
    if let Some(c) = cursor {
        sql.push_str(&format!(
            " AND (toUnixTimestamp64Nano(Timestamp), Seq, EventId) {op} ({{c_ts:Int64}}, {{c_seq:UInt64}}, {{c_id:UUID}})"
        ));
        q.bind("c_ts", c.ts_ns);
        q.bind("c_seq", c.seq);
        q.bind("c_id", c.event_id);
    }
    sql.push_str(&format!(
        " ORDER BY TimestampTime {dir}, Timestamp {dir}, Seq {dir}, EventId {dir} LIMIT {{limit:UInt32}}"
    ));
    q.bind("limit", limit);
    q.sql = sql;
    q
}

/// A ClickHouse `Array(String)` parameter value: `['a','b']`, each element escaped.
pub fn array_literal(values: &[String]) -> String {
    let items: Vec<String> = values
        .iter()
        .map(|v| format!("'{}'", v.replace('\\', "\\\\").replace('\'', "\\'")))
        .collect();
    format!("[{}]", items.join(","))
}

/// The store's clock, minus the commit lag: where a new tail starts.
pub fn tail_start(scene: SceneScope<'_>, commit_lag_ms: u32) -> Query {
    let mut q = Query::new(scene);
    // Bound to the scene like every other statement, though it reads no table.
    q.sql = "SELECT toUnixTimestamp64Milli(now64(3)) - {lag_ms:UInt32} AS start_ms \
WHERE {scene_source:String} != '' AND {scene_key:String} != ''"
        .into();
    q.bind("lag_ms", commit_lag_ms);
    q
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct StartRow {
    pub start_ms: i64,
}

/// The newest `lines` rows inserted at or before `start_ms` (the tail's replay), newest first.
pub fn tail_replay(
    scene: SceneScope<'_>,
    start_ms: i64,
    retention_start_s: i64,
    lines: u32,
    max_chars: u32,
) -> Query {
    let mut q = Query::new(scene);
    q.sql = format!(
        "SELECT {} FROM scene_logs WHERE {SCENE} \
AND TimestampTime >= toDateTime({{retention_s:Int64}}) \
AND InsertedAt <= fromUnixTimestamp64Milli({{start_ms:Int64}}) \
ORDER BY TimestampTime DESC, Timestamp DESC, Seq DESC, EventId DESC LIMIT {{lines:UInt32}}",
        entry_columns()
    );
    q.bind("max_chars", max_chars);
    q.bind("retention_s", retention_start_s);
    q.bind("start_ms", start_ms);
    q.bind("lines", lines);
    q
}

/// The rows inserted after `after`, in insertion order, up to the store's clock minus the
/// commit lag (an insert still being committed is read on a later poll, never skipped).
pub fn tail_poll(
    scene: SceneScope<'_>,
    after: TailPosition,
    retention_start_s: i64,
    commit_lag_ms: u32,
    batch: u32,
    max_chars: u32,
) -> Query {
    let mut q = Query::new(scene);
    q.sql = format!(
        "SELECT {}, toUnixTimestamp64Milli(InsertedAt) AS inserted_ms FROM scene_logs \
WHERE {SCENE} AND TimestampTime >= toDateTime({{retention_s:Int64}}) \
AND InsertedAt >= fromUnixTimestamp64Milli({{c_ins:Int64}}) \
AND InsertedAt <= now64(3) - toIntervalMillisecond({{lag_ms:UInt32}}) \
AND (toUnixTimestamp64Milli(InsertedAt), toUnixTimestamp64Nano(Timestamp), Seq, EventId) > \
({{c_ins:Int64}}, {{c_ts:Int64}}, {{c_seq:UInt64}}, {{c_id:UUID}}) \
ORDER BY InsertedAt ASC, Timestamp ASC, Seq ASC, EventId ASC LIMIT {{batch:UInt32}}",
        entry_columns()
    );
    q.bind("max_chars", max_chars);
    q.bind("retention_s", retention_start_s);
    q.bind("c_ins", after.inserted_ms);
    q.bind("c_ts", after.ts_ns);
    q.bind("c_seq", after.seq);
    q.bind("c_id", after.event_id);
    q.bind("lag_ms", commit_lag_ms);
    q.bind("batch", batch);
    q.quiet = true;
    q
}

/// The metric tables' extra key condition: their sort key starts with `ServiceName`.
fn service_condition(q: &mut Query, service: Option<&str>) -> &'static str {
    match service {
        Some(service) => {
            q.bind("service", service);
            "ServiceName = {service:String} AND "
        }
        None => "",
    }
}

fn bind_range(q: &mut Query, range: Range) {
    q.bind("from_s", range.from_ms.div_euclid(1000));
    q.bind("to_s", range.to_ms.div_euclid(1000));
    q.bind("from_ns", range.from_ns());
    q.bind("to_ns", range.to_ns());
}

const METRIC_RANGE: &str = "TimeUnix >= fromUnixTimestamp64Nano({from_ns:Int64}) \
AND TimeUnix <= fromUnixTimestamp64Nano({to_ns:Int64})";

/// The executions with logs or metrics in the range, newest first.
pub fn executions(scene: SceneScope<'_>, range: Range, service: Option<&str>, limit: u32) -> Query {
    let mut q = Query::new(scene);
    let svc = service_condition(&mut q, service);
    let metric = |table: &str| {
        format!(
            "SELECT ExecutionId AS execution_id, any(EntityId) AS entity_id, \
toUnixTimestamp64Nano(min(TimeUnix)) AS first_ns, toUnixTimestamp64Nano(max(TimeUnix)) AS last_ns, \
any(toString(InstanceId)) AS instance_id, toUInt64(0) AS lines FROM {table} \
WHERE {svc}{SCENE} AND {METRIC_RANGE} AND ExecutionId != '' GROUP BY ExecutionId"
        )
    };
    q.sql = format!(
        "SELECT execution_id, any(entity_id) AS entity_id, min(first_ns) AS first_ns, \
max(last_ns) AS last_ns, any(instance_id) AS instance_id, sum(lines) AS lines FROM (\
SELECT ExecutionId AS execution_id, any(EntityId) AS entity_id, \
toUnixTimestamp64Nano(min(Timestamp)) AS first_ns, toUnixTimestamp64Nano(max(Timestamp)) AS last_ns, \
any(toString(InstanceId)) AS instance_id, count() AS lines FROM scene_logs \
WHERE {SCENE} \
AND TimestampTime >= toDateTime({{from_s:Int64}}) AND TimestampTime <= toDateTime({{to_s:Int64}}) \
AND Timestamp >= fromUnixTimestamp64Nano({{from_ns:Int64}}) AND Timestamp <= fromUnixTimestamp64Nano({{to_ns:Int64}}) \
AND ExecutionId != '' GROUP BY ExecutionId \
UNION ALL {} UNION ALL {}) GROUP BY execution_id ORDER BY first_ns DESC LIMIT {{limit:UInt32}}",
        metric("otel_metrics_gauge"),
        metric("otel_metrics_sum")
    );
    bind_range(&mut q, range);
    q.bind("limit", limit);
    q
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ExecutionRow {
    pub execution_id: String,
    pub entity_id: String,
    pub first_ns: i64,
    pub last_ns: i64,
    pub instance_id: String,
    pub lines: u64,
}

/// The `dcl.scene.*` metrics with data in the range, by name.
pub fn metric_names(
    scene: SceneScope<'_>,
    range: Range,
    service: Option<&str>,
    limit: u32,
) -> Query {
    let mut q = Query::new(scene);
    let svc = service_condition(&mut q, service);
    let branch = |table: &str, kind: &str| {
        format!(
            "SELECT MetricName AS name, '{kind}' AS type, any(MetricUnit) AS unit FROM {table} \
WHERE {svc}{SCENE} AND {METRIC_RANGE} \
AND match(MetricName, {{name_pattern:String}}) GROUP BY MetricName"
        )
    };
    q.sql = format!(
        "SELECT name, any(type) AS type, any(unit) AS unit FROM ({} UNION ALL {}) \
GROUP BY name ORDER BY name LIMIT {{limit:UInt32}}",
        branch("otel_metrics_gauge", "gauge"),
        branch("otel_metrics_sum", "sum")
    );
    bind_range(&mut q, range);
    q.bind("name_pattern", METRIC_NAME_PATTERN);
    q.bind("limit", limit);
    q
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MetricNameRow {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub unit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Gauge,
    Sum,
}

/// What [`metric_series`] reads.
#[derive(Debug, Clone, Copy)]
pub struct Series<'a> {
    pub kind: MetricKind,
    pub metric: &'a str,
    pub range: Range,
    pub step_s: u32,
    pub execution: Option<&'a str>,
    pub service: Option<&'a str>,
    pub max_buckets: u32,
}

/// One metric's buckets of `step_s` seconds (aligned to the epoch): avg and max of a gauge,
/// the total of a sum.
pub fn metric_series(scene: SceneScope<'_>, series: &Series<'_>) -> Query {
    let Series {
        kind,
        metric,
        range,
        step_s,
        execution,
        service,
        max_buckets,
    } = *series;
    let mut q = Query::new(scene);
    let svc = service_condition(&mut q, service);
    let (table, values) = match kind {
        MetricKind::Gauge => ("otel_metrics_gauge", "avg(Value) AS a, max(Value) AS b"),
        MetricKind::Sum => ("otel_metrics_sum", "sum(Value) AS a, toFloat64(0) AS b"),
    };
    let exec = if let Some(execution) = execution {
        q.bind("execution", execution);
        " AND ExecutionId = {execution:String}"
    } else {
        ""
    };
    q.sql = format!(
        "SELECT intDiv(toUnixTimestamp64Nano(TimeUnix), {{step_ns:Int64}}) AS bucket, {values}, \
any(MetricUnit) AS unit FROM {table} \
WHERE {svc}{SCENE} AND MetricName = {{metric:String}} AND {METRIC_RANGE}{exec} \
GROUP BY bucket ORDER BY bucket LIMIT {{max_buckets:UInt32}}"
    );
    q.bind("metric", metric);
    q.bind("step_ns", i64::from(step_s) * 1_000_000_000);
    bind_range(&mut q, range);
    q.bind("max_buckets", max_buckets);
    q
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BucketRow {
    pub bucket: i64,
    pub a: Option<f64>,
    pub b: Option<f64>,
    pub unit: String,
}

/// The readiness probe: the store answers the reader.
pub fn ping() -> Query {
    Query {
        sql: "SELECT 1 AS ok".into(),
        params: Vec::new(),
        quiet: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "world:boedo.dcl.eth:0,0";
    const SOURCE: &str = "org";
    const SCOPE: SceneScope<'static> = SceneScope {
        source: SOURCE,
        key: KEY,
    };

    fn range() -> Range {
        Range {
            from_ms: 1_000,
            to_ms: 2_000,
        }
    }

    fn every_query() -> Vec<Query> {
        let filters = LogFilters {
            min_level: Some(2),
            sources: vec!["scene".into(), "eng'ine".into()],
            execution: Some("x".into()),
            text: Some("50%_off".into()),
        };
        let cursor = SearchCursor {
            ts_ns: 5,
            seq: 6,
            event_id: Uuid::from_u128(1),
        };
        vec![
            search_logs(
                SCOPE,
                range(),
                &filters,
                Order::Asc,
                Some(cursor),
                101,
                8192,
            ),
            search_logs(
                SCOPE,
                range(),
                &LogFilters::default(),
                Order::Desc,
                None,
                1,
                8192,
            ),
            tail_start(SCOPE, 2000),
            tail_replay(SCOPE, 9, 1, 20, 8192),
            tail_poll(SCOPE, TailPosition::after_inserted(9), 1, 2000, 500, 8192),
            executions(SCOPE, range(), None, 1000),
            executions(SCOPE, range(), Some("svc"), 1000),
            metric_names(SCOPE, range(), None, 1000),
            metric_series(
                SCOPE,
                &Series {
                    kind: MetricKind::Gauge,
                    metric: "dcl.scene.cpu.run_ms",
                    range: range(),
                    step_s: 60,
                    execution: Some("e"),
                    service: None,
                    max_buckets: 1500,
                },
            ),
            metric_series(
                SCOPE,
                &Series {
                    kind: MetricKind::Sum,
                    metric: "dcl.scene.logs.lines",
                    range: range(),
                    step_s: 60,
                    execution: None,
                    service: Some("svc"),
                    max_buckets: 1500,
                },
            ),
        ]
    }

    #[test]
    fn every_query_binds_the_scene_source_and_key_and_splices_no_value() {
        for q in every_query() {
            assert_eq!(q.param("scene_source"), Some(SOURCE), "{}", q.sql);
            assert_eq!(q.param("scene_key"), Some(KEY), "{}", q.sql);
            let tables = q.sql.matches(" FROM scene_logs").count()
                + q.sql.matches(" FROM otel_metrics_").count();
            assert_eq!(
                q.sql
                    .matches(
                        "SceneSource = {scene_source:String} AND SceneKey = {scene_key:String}"
                    )
                    .count(),
                tables,
                "every table read is bound to the scene source and key: {}",
                q.sql
            );
            assert_eq!(
                q.sql.matches("SceneKey = ").count(),
                tables,
                "no scene key condition without its source: {}",
                q.sql
            );
            for (_, value) in &q.params {
                if value.len() > 2 {
                    assert!(
                        !q.sql.contains(value.as_str()),
                        "{value} spliced into {}",
                        q.sql
                    );
                }
            }
            // Every {name:Type} placeholder has its parameter.
            for part in q.sql.split('{').skip(1) {
                let name = part.split(':').next().unwrap();
                assert!(q.param(name).is_some(), "{name} unbound in {}", q.sql);
            }
        }
    }

    #[test]
    fn search_pages_follow_the_sort_key() {
        let cursor = SearchCursor {
            ts_ns: 5,
            seq: 6,
            event_id: Uuid::from_u128(1),
        };
        let asc = search_logs(
            SCOPE,
            range(),
            &LogFilters::default(),
            Order::Asc,
            Some(cursor),
            10,
            1,
        );
        assert!(asc.sql.contains(") > ({c_ts:Int64}"));
        assert!(asc.sql.ends_with(
            "ORDER BY TimestampTime ASC, Timestamp ASC, Seq ASC, EventId ASC LIMIT {limit:UInt32}"
        ));
        let desc = search_logs(
            SCOPE,
            range(),
            &LogFilters::default(),
            Order::Desc,
            Some(cursor),
            10,
            1,
        );
        assert!(desc.sql.contains(") < ({c_ts:Int64}"));
        assert_eq!(
            desc.param("c_id"),
            Some("00000000-0000-0000-0000-000000000001")
        );
    }

    #[test]
    fn literals_are_escaped() {
        assert_eq!(like_pattern("50%_Off\\"), "%50\\%\\_off\\\\%");
        assert_eq!(array_literal(&["a".into(), "b'c".into()]), "['a','b\\'c']");
    }
}
