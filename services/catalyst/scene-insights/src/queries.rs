//! The store's queries. Each is fixed SQL with ClickHouse query parameters (`{name:Type}`,
//! sent as `param_<name>`): no value is ever spliced into the text. Every query takes the
//! authorized [`Scope`] first and binds it as `SceneKey = {scene_key:String}` (and
//! `EntityId = {entity_id:String}` for a grant limited to the current deployment), and every
//! one is bounded in time: an explicit range clamped to retention, or the retention start.
//!
//! Tables (the telemetry store schema): `scene_logs`, sorted by
//! `(SceneKey, TimestampTime, Timestamp, Seq, EventId)`, and `otel_metrics_gauge` /
//! `otel_metrics_sum`, sorted by `(ServiceName, SceneKey, MetricName, TimeUnix)`.

use serde::Deserialize;
use uuid::Uuid;

use crate::cursor::{SearchCursor, TailPosition};
use crate::range::Range;

/// The metric names served: `dcl.scene.<group>.<field>`.
pub const METRIC_NAME_PATTERN: &str = r"^dcl\.scene\.[a-z0-9_]+\.[a-z0-9_]+$";

/// One statement and its parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub sql: String,
    pub params: Vec<(&'static str, String)>,
    /// Run often (tail polls, the readiness probe): the store logs only its failures.
    pub quiet: bool,
}

/// What a query may read: the scene key and, for a grant limited to the current deployment,
/// that deployment's entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope<'a> {
    pub key: &'a str,
    pub entity: Option<&'a str>,
}

impl<'a> Scope<'a> {
    /// Every row of the scene key, within retention.
    pub fn all(key: &'a str) -> Self {
        Self { key, entity: None }
    }

    /// Only the rows of `entity` under the scene key.
    pub fn entity(key: &'a str, entity: &'a str) -> Self {
        Self {
            key,
            entity: Some(entity),
        }
    }
}

impl Query {
    fn new(scope: Scope<'_>) -> Self {
        let mut params = vec![("scene_key", scope.key.to_owned())];
        if let Some(entity) = scope.entity {
            params.push(("entity_id", entity.to_owned()));
        }
        Self {
            sql: String::new(),
            params,
            quiet: false,
        }
    }

    /// The condition after `SceneKey = {scene_key:String}`: the entity, when the scope has one.
    fn entity_condition(&self) -> &'static str {
        if self.param("entity_id").is_some() {
            " AND EntityId = {entity_id:String}"
        } else {
            ""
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

/// One row per position, after `ORDER BY`: a batch a retry stored twice repeats
/// `(Timestamp, Seq, EventId)`. That tuple is also the cursor, so a page drops nothing a cursor
/// would reach; the event id alone would merge the lines that have none.
const ONE_PER_POSITION: &str = " LIMIT 1 BY ts_ns, seq, event_id";

/// After the row limit of a query with [`ONE_PER_POSITION`]: `LIMIT BY` keeps that limit from
/// the read, whose buffers then run far past it. Without them it stops about a granule into
/// each part.
const STOP_AT_THE_LIMIT: &str = " SETTINGS read_in_order_use_buffering = 0";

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

/// The logs filters, already validated.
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

/// A logs page: `limit` rows (the caller asks one more to tell whether more match)
/// in the sort key's order, after `cursor`, a line stored twice read once.
pub fn search_logs(
    scope: Scope<'_>,
    range: Range,
    filters: &LogFilters,
    order: Order,
    cursor: Option<SearchCursor>,
    limit: u32,
    max_chars: u32,
) -> Query {
    let mut q = Query::new(scope);
    let mut sql = format!(
        "SELECT {} FROM scene_logs WHERE SceneKey = {{scene_key:String}}{} \
AND TimestampTime >= toDateTime({{from_s:Int64}}) AND TimestampTime <= toDateTime({{to_s:Int64}}) \
AND Timestamp >= fromUnixTimestamp64Nano({{from_ns:Int64}}) AND Timestamp <= fromUnixTimestamp64Nano({{to_ns:Int64}})",
        entry_columns(),
        q.entity_condition()
    );
    q.bind("max_chars", max_chars);
    q.bind("from_s", range.from_ms.div_euclid(1000));
    q.bind("to_s", range.to_ms.div_euclid(1000));
    q.bind("from_ns", range.from_ns());
    q.bind("to_ns", range.to_ns());
    push_filters(&mut q, &mut sql, filters);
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
        " ORDER BY TimestampTime {dir}, Timestamp {dir}, Seq {dir}, EventId {dir}{ONE_PER_POSITION} LIMIT {{limit:UInt32}}{STOP_AT_THE_LIMIT}"
    ));
    q.bind("limit", limit);
    q.sql = sql;
    q
}

/// The `/v1/.../logs` filters as conditions, shared by pages and the tail.
fn push_filters(q: &mut Query, sql: &mut String, filters: &LogFilters) {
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
pub fn tail_start(scope: Scope<'_>, commit_lag_ms: u32) -> Query {
    let mut q = Query::new(Scope::all(scope.key));
    // Bound to the scene like every other statement, though it reads no table.
    q.sql = "SELECT toUnixTimestamp64Milli(now64(3)) - {lag_ms:UInt32} AS start_ms \
WHERE {scene_key:String} != ''"
        .into();
    q.bind("lag_ms", commit_lag_ms);
    q
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct StartRow {
    pub start_ms: i64,
}

/// The newest `lines` matching rows inserted at or before `start_ms` (the tail's replay),
/// newest first, a line stored twice read once.
pub fn tail_replay(
    scope: Scope<'_>,
    filters: &LogFilters,
    start_ms: i64,
    retention_start_s: i64,
    lines: u32,
    max_chars: u32,
) -> Query {
    let mut q = Query::new(scope);
    let mut sql = format!(
        "SELECT {} FROM scene_logs WHERE SceneKey = {{scene_key:String}}{} \
AND TimestampTime >= toDateTime({{retention_s:Int64}}) \
AND InsertedAt <= fromUnixTimestamp64Milli({{start_ms:Int64}})",
        entry_columns(),
        q.entity_condition()
    );
    q.bind("max_chars", max_chars);
    q.bind("retention_s", retention_start_s);
    q.bind("start_ms", start_ms);
    push_filters(&mut q, &mut sql, filters);
    sql.push_str(&format!(
        " ORDER BY TimestampTime DESC, Timestamp DESC, Seq DESC, EventId DESC{ONE_PER_POSITION} LIMIT {{lines:UInt32}}{STOP_AT_THE_LIMIT}"
    ));
    q.bind("lines", lines);
    q.sql = sql;
    q
}

/// The matching rows inserted after `after`, in insertion order, up to the store's clock
/// minus the commit lag (an insert still being committed is read on a later poll, never
/// skipped). A batch a retry stored twice has a later `InsertedAt` and is delivered again.
pub fn tail_poll(
    scope: Scope<'_>,
    filters: &LogFilters,
    after: TailPosition,
    retention_start_s: i64,
    commit_lag_ms: u32,
    batch: u32,
    max_chars: u32,
) -> Query {
    let mut q = Query::new(scope);
    let mut sql = format!(
        "SELECT {}, toUnixTimestamp64Milli(InsertedAt) AS inserted_ms FROM scene_logs \
WHERE SceneKey = {{scene_key:String}}{} AND TimestampTime >= toDateTime({{retention_s:Int64}}) \
AND InsertedAt >= fromUnixTimestamp64Milli({{c_ins:Int64}}) \
AND InsertedAt <= now64(3) - toIntervalMillisecond({{lag_ms:UInt32}}) \
AND (toUnixTimestamp64Milli(InsertedAt), toUnixTimestamp64Nano(Timestamp), Seq, EventId) > \
({{c_ins:Int64}}, {{c_ts:Int64}}, {{c_seq:UInt64}}, {{c_id:UUID}})",
        entry_columns(),
        q.entity_condition()
    );
    push_filters(&mut q, &mut sql, filters);
    sql.push_str(
        " ORDER BY InsertedAt ASC, Timestamp ASC, Seq ASC, EventId ASC LIMIT {batch:UInt32}",
    );
    q.sql = sql;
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
pub fn executions(scope: Scope<'_>, range: Range, service: Option<&str>, limit: u32) -> Query {
    let mut q = Query::new(scope);
    let svc = service_condition(&mut q, service);
    let entity = q.entity_condition();
    let metric = |table: &str| {
        format!(
            "SELECT ExecutionId AS execution_id, any(EntityId) AS entity_id, \
toUnixTimestamp64Nano(min(TimeUnix)) AS first_ns, toUnixTimestamp64Nano(max(TimeUnix)) AS last_ns, \
any(toString(InstanceId)) AS instance_id, toUInt64(0) AS lines FROM {table} \
WHERE {svc}SceneKey = {{scene_key:String}}{entity} AND {METRIC_RANGE} AND ExecutionId != '' GROUP BY ExecutionId"
        )
    };
    q.sql = format!(
        "SELECT execution_id, any(entity_id) AS entity_id, min(first_ns) AS first_ns, \
max(last_ns) AS last_ns, any(instance_id) AS instance_id, sum(lines) AS lines FROM (\
SELECT ExecutionId AS execution_id, any(EntityId) AS entity_id, \
toUnixTimestamp64Nano(min(Timestamp)) AS first_ns, toUnixTimestamp64Nano(max(Timestamp)) AS last_ns, \
any(toString(InstanceId)) AS instance_id, count() AS lines FROM scene_logs \
WHERE SceneKey = {{scene_key:String}}{entity} \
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
pub fn metric_names(scope: Scope<'_>, range: Range, service: Option<&str>, limit: u32) -> Query {
    let mut q = Query::new(scope);
    let svc = service_condition(&mut q, service);
    let entity = q.entity_condition();
    let branch = |table: &str, kind: &str| {
        format!(
            "SELECT MetricName AS name, '{kind}' AS type, any(MetricUnit) AS unit FROM {table} \
WHERE {svc}SceneKey = {{scene_key:String}}{entity} AND {METRIC_RANGE} \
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
pub fn metric_series(scope: Scope<'_>, series: &Series<'_>) -> Query {
    let Series {
        kind,
        metric,
        range,
        step_s,
        execution,
        service,
        max_buckets,
    } = *series;
    let mut q = Query::new(scope);
    let svc = service_condition(&mut q, service);
    let entity = q.entity_condition();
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
WHERE {svc}SceneKey = {{scene_key:String}}{entity} AND MetricName = {{metric:String}} AND {METRIC_RANGE}{exec} \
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

    fn range() -> Range {
        Range {
            from_ms: 1_000,
            to_ms: 2_000,
        }
    }

    fn every_query(scope: Scope<'_>) -> Vec<Query> {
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
                scope,
                range(),
                &filters,
                Order::Asc,
                Some(cursor),
                101,
                8192,
            ),
            search_logs(
                scope,
                range(),
                &LogFilters::default(),
                Order::Desc,
                None,
                1,
                8192,
            ),
            tail_replay(scope, &filters, 9, 1, 20, 8192),
            tail_poll(
                scope,
                &LogFilters::default(),
                TailPosition::after_inserted(9),
                1,
                2000,
                500,
                8192,
            ),
            tail_poll(
                scope,
                &filters,
                TailPosition::after_inserted(9),
                1,
                2000,
                500,
                8192,
            ),
            executions(scope, range(), None, 1000),
            executions(scope, range(), Some("svc"), 1000),
            metric_names(scope, range(), None, 1000),
            metric_series(
                scope,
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
                scope,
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
    fn every_query_binds_the_scope_and_splices_no_value() {
        for (scope, entity) in [
            (Scope::all(KEY), None),
            (Scope::entity(KEY, "bafyentity"), Some("bafyentity")),
        ] {
            let mut queries = every_query(scope);
            queries.push(tail_start(scope, 2000));
            for q in queries {
                assert_eq!(q.param("scene_key"), Some(KEY), "{}", q.sql);
                let tables = q.sql.matches(" FROM scene_logs").count()
                    + q.sql.matches(" FROM otel_metrics_").count();
                assert_eq!(
                    q.sql.matches("SceneKey = {scene_key:String}").count(),
                    tables,
                    "every table read is bound to the scene: {}",
                    q.sql
                );
                let bound = q.sql.matches("EntityId = {entity_id:String}").count();
                match entity {
                    Some(id) if tables > 0 => {
                        assert_eq!(
                            bound, tables,
                            "every table read is bound to the entity: {}",
                            q.sql
                        );
                        assert_eq!(q.param("entity_id"), Some(id));
                    }
                    _ => assert_eq!(bound, 0, "{}", q.sql),
                }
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
    }

    #[test]
    fn search_pages_follow_the_sort_key() {
        let cursor = SearchCursor {
            ts_ns: 5,
            seq: 6,
            event_id: Uuid::from_u128(1),
        };
        let asc = search_logs(
            Scope::all(KEY),
            range(),
            &LogFilters::default(),
            Order::Asc,
            Some(cursor),
            10,
            1,
        );
        assert!(asc.sql.contains(") > ({c_ts:Int64}"));
        assert!(asc.sql.ends_with(
            "ORDER BY TimestampTime ASC, Timestamp ASC, Seq ASC, EventId ASC \
LIMIT 1 BY ts_ns, seq, event_id LIMIT {limit:UInt32} \
SETTINGS read_in_order_use_buffering = 0"
        ));
        let desc = search_logs(
            Scope::all(KEY),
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

    /// Pages and the replay read a line stored twice once, by the cursor's own tuple and before
    /// the row limit; the live tail follows insertions and does not.
    #[test]
    fn pages_and_the_replay_read_one_row_per_position() {
        let page = search_logs(
            Scope::all(KEY),
            range(),
            &LogFilters::default(),
            Order::Desc,
            None,
            10,
            1,
        );
        assert!(
            page.sql
                .contains("EventId DESC LIMIT 1 BY ts_ns, seq, event_id LIMIT {limit:UInt32}")
        );
        let replay = tail_replay(Scope::all(KEY), &LogFilters::default(), 9, 1, 20, 1);
        assert!(
            replay
                .sql
                .contains("EventId DESC LIMIT 1 BY ts_ns, seq, event_id LIMIT {lines:UInt32}")
        );
        for column in ["AS ts_ns", "AS seq", "AS event_id"] {
            assert!(entry_columns().contains(column), "{column}");
        }
        let poll = tail_poll(
            Scope::all(KEY),
            &LogFilters::default(),
            TailPosition::after_inserted(9),
            1,
            2000,
            500,
            1,
        );
        assert!(!poll.sql.contains(" BY ts_ns"));
    }

    /// `LIMIT BY` hides the row limit from the read: every query with it turns the read's
    /// buffers off, as its last clause, and no other query does.
    #[test]
    fn a_query_with_limit_by_reads_without_buffers() {
        let setting = " SETTINGS read_in_order_use_buffering = 0";
        let mut queries = every_query(Scope::all(KEY));
        queries.push(tail_start(Scope::all(KEY), 2000));
        queries.push(ping());
        let mut deduplicated = 0;
        for q in queries {
            let limit_by = q.sql.contains(" LIMIT 1 BY ");
            assert_eq!(q.sql.ends_with(setting), limit_by, "{}", q.sql);
            assert_eq!(q.sql.contains(" SETTINGS "), limit_by, "{}", q.sql);
            deduplicated += usize::from(limit_by);
        }
        // Two pages and the replay.
        assert_eq!(deduplicated, 3);
    }

    #[test]
    fn literals_are_escaped() {
        assert_eq!(like_pattern("50%_Off\\"), "%50\\%\\_off\\\\%");
        assert_eq!(array_literal(&["a".into(), "b'c".into()]), "['a','b\\'c']");
    }
}
