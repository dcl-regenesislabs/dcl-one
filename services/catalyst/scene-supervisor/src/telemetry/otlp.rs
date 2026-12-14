//! OTLP/HTTP with the protobuf JSON encoding (`/v1/logs`, `/v1/metrics`): 64-bit integers as
//! strings, enums as numbers, lowerCamelCase field names. The record shape is the legacy
//! exporter's, so the collector's ClickHouse tables and the insights queries read it as before.
//!
//! Bodies are serialized straight from borrowed structs: the scene attributes are shared by
//! every record and point, never copied per record into a JSON tree.

use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;
use serde::ser::SerializeSeq;

use super::stats::{MetricKind, Snapshot, lookup};
use crate::metrics;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Debug,
    Info,
    Warn,
    Error,
}

impl Severity {
    fn number(self) -> u8 {
        match self {
            Severity::Debug => 5,
            Severity::Info => 9,
            Severity::Warn => 13,
            Severity::Error => 17,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Severity::Debug => "DEBUG",
            Severity::Info => "INFO",
            Severity::Warn => "WARN",
            Severity::Error => "ERROR",
        }
    }
}

/// One exported log line.
#[derive(Clone, Debug, PartialEq)]
pub struct LogRecord {
    pub at_ms: i64,
    pub severity: Severity,
    /// `dcl.log.source`: `scene` or `engine`.
    pub source: &'static str,
    pub body: String,
    pub event_id: String,
    pub seq: u64,
    /// `dcl.engine.start`: the engine run's `engineStart`, so records stay unique across runs.
    pub engine_start: Option<u64>,
}

#[derive(Serialize)]
enum AnyValue<'a> {
    #[serde(rename = "stringValue")]
    String(&'a str),
    #[serde(rename = "intValue")]
    Int(String),
    #[serde(rename = "doubleValue")]
    Double(f64),
}

#[derive(Serialize)]
struct KeyValue<'a> {
    key: &'a str,
    value: AnyValue<'a>,
}

fn string_attr<'a>(key: &'a str, value: &'a str) -> KeyValue<'a> {
    KeyValue {
        key,
        value: AnyValue::String(value),
    }
}

fn number_attr(key: &str, value: f64) -> KeyValue<'_> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "only whole values within i64 take this path"
    )]
    let whole = (value.fract() == 0.0 && value.abs() < 9.0e15).then_some(value as i64);
    KeyValue {
        key,
        value: match whole {
            Some(int) => AnyValue::Int(int.to_string()),
            None => AnyValue::Double(value),
        },
    }
}

fn pairs(pairs: &[(String, String)]) -> Vec<KeyValue<'_>> {
    pairs.iter().map(|(k, v)| string_attr(k, v)).collect()
}

/// The shared attributes, then the record's own, as one array.
struct Attributes<'a> {
    shared: &'a [KeyValue<'a>],
    own: &'a [KeyValue<'a>],
}

impl Serialize for Attributes<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.shared.len() + self.own.len()))?;
        for attribute in self.shared.iter().chain(self.own) {
            seq.serialize_element(attribute)?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct Resource<'a> {
    attributes: &'a [KeyValue<'a>],
}

#[derive(Serialize)]
struct Scope {
    name: &'static str,
}

fn nanos(ms: i64) -> String {
    (i128::from(ms) * 1_000_000).to_string()
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a window of at most 7 days in milliseconds"
)]
fn window_ms(seconds: f64) -> i64 {
    (seconds * 1000.0).round() as i64
}

fn to_json(body: &impl Serialize) -> Bytes {
    // plain structs of strings and finite numbers always serialize
    serde_json::to_vec(body).unwrap_or_default().into()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LogsBody<'a> {
    resource_logs: [ResourceLogs<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceLogs<'a> {
    resource: Resource<'a>,
    scope_logs: [ScopeLogs<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScopeLogs<'a> {
    scope: Scope,
    log_records: Vec<OtlpLog<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpLog<'a> {
    time_unix_nano: String,
    observed_time_unix_nano: String,
    severity_number: u8,
    severity_text: &'static str,
    body: AnyValue<'a>,
    attributes: Attributes<'a>,
}

/// The `/v1/logs` body.
pub fn logs_body(
    resource: &[(String, String)],
    scene: &[(String, String)],
    records: &[LogRecord],
) -> Bytes {
    let resource = pairs(resource);
    let scene = pairs(scene);
    let seqs: Vec<String> = records.iter().map(|r| r.seq.to_string()).collect();
    let starts: Vec<Option<String>> = records
        .iter()
        .map(|r| r.engine_start.map(|s| s.to_string()))
        .collect();
    let own: Vec<Vec<KeyValue<'_>>> = records
        .iter()
        .zip(&seqs)
        .zip(&starts)
        .map(|((record, seq), start)| {
            let mut own = vec![
                string_attr("dcl.log.source", record.source),
                string_attr("dcl.event.id", &record.event_id),
                string_attr("dcl.event.seq", seq),
            ];
            if let Some(start) = start {
                own.push(string_attr("dcl.engine.start", start));
            }
            own
        })
        .collect();
    let log_records = records
        .iter()
        .zip(&own)
        .map(|(record, own)| OtlpLog {
            time_unix_nano: nanos(record.at_ms),
            observed_time_unix_nano: nanos(record.at_ms),
            severity_number: record.severity.number(),
            severity_text: record.severity.text(),
            body: AnyValue::String(&record.body),
            attributes: Attributes {
                shared: &scene,
                own,
            },
        })
        .collect();
    to_json(&LogsBody {
        resource_logs: [ResourceLogs {
            resource: Resource {
                attributes: &resource,
            },
            scope_logs: [ScopeLogs {
                scope: Scope { name: "scene-logs" },
                log_records,
            }],
        }],
    })
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MetricsBody<'a> {
    resource_metrics: [ResourceMetrics<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceMetrics<'a> {
    resource: Resource<'a>,
    scope_metrics: [ScopeMetrics<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScopeMetrics<'a> {
    scope: Scope,
    metrics: Vec<Metric<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Metric<'a> {
    name: String,
    description: &'static str,
    unit: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    gauge: Option<Gauge<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sum: Option<Sum<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Gauge<'a> {
    data_points: Vec<Point<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Sum<'a> {
    data_points: Vec<Point<'a>>,
    aggregation_temporality: u8,
    is_monotonic: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Point<'a> {
    start_time_unix_nano: &'a str,
    time_unix_nano: &'a str,
    as_double: f64,
    attributes: Attributes<'a>,
}

/// What every point of one snapshot shares.
struct Sample {
    start: String,
    end: String,
    window: f64,
    timing: &'static str,
    received_at: String,
    seq: Option<String>,
    engine_start: Option<String>,
}

impl Sample {
    fn attributes<'a>(&'a self, snapshot: &'a Snapshot) -> Vec<KeyValue<'a>> {
        let mut own = vec![
            string_attr("dcl.sample.timing", self.timing),
            number_attr("dcl.sample.window_seconds", self.window),
            string_attr("dcl.sample.received_at", &self.received_at),
        ];
        if let Some(seq) = &self.seq {
            own.push(string_attr("dcl.sample.seq", seq));
        }
        if let Some(source) = &snapshot.source_execution {
            own.push(string_attr("dcl.sample.execution", source));
        }
        if let Some(start) = &self.engine_start {
            own.push(string_attr("dcl.engine.start", start));
        }
        own
    }
}

/// The `/v1/metrics` body: every snapshot's points, merged per metric name; `None` when no
/// point survives. Fields outside the catalog, or negative, are dropped and counted; a
/// snapshot with an unusable window is dropped whole.
pub fn metrics_body(
    resource: &[(String, String)],
    scene: &[(String, String)],
    snapshots: &[Snapshot],
) -> Option<Bytes> {
    let resource = pairs(resource);
    let scene = pairs(scene);
    let samples: Vec<Option<Sample>> = snapshots
        .iter()
        .map(|snapshot| {
            let end_ms = snapshot.observed_at_ms.unwrap_or(snapshot.received_at_ms);
            let window = snapshot.window_seconds.unwrap_or(10.0);
            if !window.is_finite()
                || window <= 0.0
                || window > 7.0 * 86_400.0
                || end_ms < window_ms(window)
            {
                metrics::metric_snapshots_dropped("invalid_snapshot", 1);
                return None;
            }
            Some(Sample {
                start: nanos(end_ms - window_ms(window)),
                end: nanos(end_ms),
                window,
                timing: if snapshot.observed_at_ms.is_some() {
                    "source"
                } else {
                    "received"
                },
                received_at: iso(snapshot.received_at_ms),
                seq: snapshot.sequence.map(|s| s.to_string()),
                engine_start: snapshot.engine_start.map(|s| s.to_string()),
            })
        })
        .collect();
    let own: Vec<Vec<KeyValue<'_>>> = samples
        .iter()
        .zip(snapshots)
        .map(|(sample, snapshot)| {
            sample
                .as_ref()
                .map(|s| s.attributes(snapshot))
                .unwrap_or_default()
        })
        .collect();
    // name -> (kind, unit, description, points), in first-seen order
    let mut merged: Vec<(
        String,
        MetricKind,
        &'static str,
        &'static str,
        Vec<Point<'_>>,
    )> = Vec::new();
    for ((snapshot, sample), own) in snapshots.iter().zip(&samples).zip(&own) {
        let Some(sample) = sample else { continue };
        for (group, fields) in &snapshot.groups {
            for (field, value) in fields {
                let key = format!("{group}.{field}");
                let Some((kind, unit, description)) = lookup(&key) else {
                    metrics::metric_field_dropped("unknown_metric");
                    continue;
                };
                if !value.is_finite() || *value < 0.0 {
                    metrics::metric_field_dropped("invalid_value");
                    continue;
                }
                let point = Point {
                    start_time_unix_nano: &sample.start,
                    time_unix_nano: &sample.end,
                    as_double: *value,
                    attributes: Attributes {
                        shared: &scene,
                        own,
                    },
                };
                let name = format!("dcl.scene.{key}");
                match merged.iter_mut().find(|m| m.0 == name) {
                    Some(entry) => entry.4.push(point),
                    None => merged.push((name, kind, unit, description, vec![point])),
                }
            }
        }
    }
    if merged.is_empty() {
        return None;
    }
    let metrics = merged
        .into_iter()
        .map(|(name, kind, unit, description, data_points)| {
            let (gauge, sum) = match kind {
                MetricKind::Gauge => (Some(Gauge { data_points }), None),
                // AGGREGATION_TEMPORALITY_DELTA
                MetricKind::Sum => (
                    None,
                    Some(Sum {
                        data_points,
                        aggregation_temporality: 1,
                        is_monotonic: true,
                    }),
                ),
            };
            Metric {
                name,
                description,
                unit,
                gauge,
                sum,
            }
        })
        .collect();
    Some(to_json(&MetricsBody {
        resource_metrics: [ResourceMetrics {
            resource: Resource {
                attributes: &resource,
            },
            scope_metrics: [ScopeMetrics {
                scope: Scope {
                    name: "scene-stats",
                },
                metrics,
            }],
        }],
    }))
}

/// Posts batches to the collector with the telemetry token, re-read for every export.
#[derive(Clone)]
pub struct Exporter {
    http: reqwest::Client,
    endpoint: String,
    token_path: PathBuf,
    timeout: Duration,
}

impl Exporter {
    pub fn new(
        endpoint: &url::Url,
        token_path: PathBuf,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            timeout,
            http: crate::http_client()?,
            endpoint: endpoint.as_str().trim_end_matches('/').to_owned(),
            token_path,
        })
    }

    /// `signal` is `logs` or `metrics`; false (counted) on any failure. Logs are retried on
    /// 429, 502, 503, 504 and connection errors within the export deadline (each carries
    /// `dcl.event.id` for dedupe); metrics never are, since a repeated sum would double. The
    /// export ends by its timeout or `until`, whichever comes first. Every attempt shares
    /// `body`'s buffer.
    pub async fn export(
        &self,
        signal: &'static str,
        body: &Bytes,
        until: Option<tokio::time::Instant>,
    ) -> bool {
        let retry = signal == "logs";
        let deadline = tokio::time::Instant::now() + self.timeout;
        let deadline = until.map_or(deadline, |until| until.min(deadline));
        let mut backoff = Duration::from_millis(100);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let failure = match self.send(signal, body, remaining).await {
                Ok(()) => return true,
                Err(failure) => failure,
            };
            if retry && failure.retryable && remaining > backoff {
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(2));
                continue;
            }
            metrics::export_failed(signal);
            tracing::warn!(signal, reason = %failure.reason, "scene telemetry export failed");
            return false;
        }
    }

    async fn send(
        &self,
        signal: &'static str,
        body: &Bytes,
        timeout: Duration,
    ) -> Result<(), Failure> {
        let fail = |reason: String, retryable: bool| Failure { reason, retryable };
        if timeout.is_zero() {
            return Err(fail("export deadline passed".into(), false));
        }
        let token = std::fs::read_to_string(&self.token_path)
            .map_err(|e| fail(format!("reading the telemetry token: {e}"), false))?;
        let response = self
            .http
            .post(format!("{}/v1/{signal}", self.endpoint))
            .bearer_auth(token.trim())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.clone())
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    fail("timeout".into(), false)
                } else {
                    fail("transport error".into(), e.is_connect())
                }
            })?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(fail(
                format!("collector answered {status}"),
                matches!(status, 429 | 502 | 503 | 504),
            ))
        }
    }
}

struct Failure {
    reason: String,
    retryable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn scene() -> Vec<(String, String)> {
        vec![("dcl.scene.key".into(), "world:w:0,0".into())]
    }

    #[test]
    fn log_records_have_the_legacy_shape() {
        let record = LogRecord {
            at_ms: 1_700_000_000_123,
            severity: Severity::Warn,
            source: "scene",
            body: "hi".into(),
            event_id: "id".into(),
            seq: 7,
            engine_start: Some(1),
        };
        let body: serde_json::Value = serde_json::from_slice(&logs_body(
            &[("service.name".into(), "s".into())],
            &scene(),
            &[record],
        ))
        .unwrap();
        let log = &body["resourceLogs"][0]["scopeLogs"][0];
        assert_eq!(log["scope"]["name"], "scene-logs");
        let record = &log["logRecords"][0];
        assert_eq!(record["timeUnixNano"], "1700000000123000000");
        assert_eq!(record["severityNumber"], 13);
        assert_eq!(record["severityText"], "WARN");
        assert_eq!(record["body"]["stringValue"], "hi");
        let keys: Vec<&str> = record["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "dcl.scene.key",
                "dcl.log.source",
                "dcl.event.id",
                "dcl.event.seq",
                "dcl.engine.start"
            ]
        );
        assert_eq!(record["attributes"][3]["value"]["stringValue"], "7");
    }

    #[test]
    fn metric_points_carry_the_sample_attributes() {
        let mut groups = BTreeMap::new();
        groups.insert(
            "cpu".to_owned(),
            BTreeMap::from([
                ("run_ms".to_owned(), 25.0),
                ("percent".to_owned(), 0.25),
                ("bogus".to_owned(), 1.0),
            ]),
        );
        let snapshot = Snapshot {
            received_at_ms: 1_700_000_010_000,
            observed_at_ms: Some(1_700_000_009_000),
            sequence: Some(3),
            source_execution: Some("42".into()),
            window_seconds: Some(10.0),
            groups,
            engine_start: Some(1),
        };
        let body: serde_json::Value = serde_json::from_slice(
            &metrics_body(&[], &scene(), &[snapshot.clone(), snapshot]).unwrap(),
        )
        .unwrap();
        let scope = &body["resourceMetrics"][0]["scopeMetrics"][0];
        assert_eq!(scope["scope"]["name"], "scene-stats");
        let metrics = scope["metrics"].as_array().unwrap();
        assert_eq!(metrics.len(), 2);
        let percent = metrics
            .iter()
            .find(|m| m["name"] == "dcl.scene.cpu.percent")
            .unwrap();
        assert_eq!(percent["gauge"]["dataPoints"].as_array().unwrap().len(), 2);
        let run = metrics
            .iter()
            .find(|m| m["name"] == "dcl.scene.cpu.run_ms")
            .unwrap();
        assert_eq!(run["unit"], "ms");
        assert_eq!(run["sum"]["aggregationTemporality"], 1);
        assert_eq!(run["sum"]["isMonotonic"], true);
        let point = &run["sum"]["dataPoints"][0];
        assert_eq!(point["timeUnixNano"], "1700000009000000000");
        assert_eq!(point["startTimeUnixNano"], "1699999999000000000");
        assert_eq!(point["asDouble"], 25.0);
        let attribute = |key: &str| {
            point["attributes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["key"] == key)
                .map(|a| a["value"].clone())
        };
        assert_eq!(
            attribute("dcl.sample.timing").unwrap()["stringValue"],
            "source"
        );
        assert_eq!(
            attribute("dcl.sample.window_seconds").unwrap()["intValue"],
            "10"
        );
        assert_eq!(
            attribute("dcl.sample.received_at").unwrap()["stringValue"],
            "2023-11-14T22:13:30.000Z"
        );
        assert_eq!(attribute("dcl.sample.seq").unwrap()["stringValue"], "3");
        assert_eq!(
            attribute("dcl.sample.execution").unwrap()["stringValue"],
            "42"
        );
        assert_eq!(attribute("dcl.engine.start").unwrap()["stringValue"], "1");
        assert_eq!(
            attribute("dcl.scene.key").unwrap()["stringValue"],
            "world:w:0,0"
        );
    }

    async fn collector(
        statuses: Vec<u16>,
    ) -> (url::Url, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::sync::{Arc, Mutex};
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let script = Arc::new(Mutex::new(statuses));
        let app = axum::Router::new().route(
            "/v1/{signal}",
            axum::routing::post({
                let seen = seen.clone();
                move |axum::extract::Path(signal): axum::extract::Path<String>| {
                    let seen = seen.clone();
                    let script = script.clone();
                    async move {
                        seen.lock().unwrap().push(signal);
                        let mut script = script.lock().unwrap();
                        let status = if script.is_empty() {
                            200
                        } else {
                            script.remove(0)
                        };
                        axum::http::StatusCode::from_u16(status).unwrap()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}").parse().unwrap(), seen)
    }

    fn token() -> PathBuf {
        let path = std::env::temp_dir().join(format!("otlp-token-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, "t").unwrap();
        path
    }

    #[tokio::test]
    async fn logs_are_retried_on_overload_and_metrics_are_not() {
        let (endpoint, seen) = collector(vec![503, 429, 502, 200, 503]).await;
        let exporter = Exporter::new(&endpoint, token(), Duration::from_secs(5)).unwrap();
        let body = Bytes::from_static(b"{}");
        assert!(exporter.export("logs", &body, None).await);
        assert_eq!(
            seen.lock().unwrap().len(),
            4,
            "three retries, then delivered"
        );
        assert!(!exporter.export("metrics", &body, None).await);
        assert_eq!(seen.lock().unwrap().len(), 5, "a sum is never sent twice");
        // a refusal is final for logs too
        let (endpoint, seen) = collector(vec![400]).await;
        let exporter = Exporter::new(&endpoint, token(), Duration::from_secs(5)).unwrap();
        assert!(!exporter.export("logs", &body, None).await);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn log_retries_stop_at_the_export_deadline() {
        let (endpoint, seen) = collector(vec![503; 100]).await;
        let exporter = Exporter::new(&endpoint, token(), Duration::from_millis(400)).unwrap();
        let started = std::time::Instant::now();
        let body = Bytes::from_static(b"{}");
        assert!(!exporter.export("logs", &body, None).await);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(seen.lock().unwrap().len() >= 2);
    }
}
