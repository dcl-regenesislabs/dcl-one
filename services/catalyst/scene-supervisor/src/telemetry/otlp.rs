//! OTLP/HTTP with the protobuf JSON encoding (`/v1/logs`, `/v1/metrics`): 64-bit integers as
//! strings, enums as numbers, lowerCamelCase field names. The record shape is the legacy
//! exporter's, so the collector's ClickHouse tables and the insights queries read it as before.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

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

fn string_attr(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn number_attr(key: &str, value: f64) -> Value {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "only whole values within i64 take this path"
    )]
    let whole = (value.fract() == 0.0 && value.abs() < 9.0e15).then_some(value as i64);
    match whole {
        Some(int) => json!({"key": key, "value": {"intValue": int.to_string()}}),
        None => json!({"key": key, "value": {"doubleValue": value}}),
    }
}

fn attrs(pairs: &[(String, String)]) -> Vec<Value> {
    pairs.iter().map(|(k, v)| string_attr(k, v)).collect()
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

pub fn logs_body(
    resource: &[(String, String)],
    scene: &[(String, String)],
    records: &[LogRecord],
) -> Value {
    let log_records: Vec<Value> = records
        .iter()
        .map(|record| {
            let mut attributes = attrs(scene);
            attributes.push(string_attr("dcl.log.source", record.source));
            attributes.push(string_attr("dcl.event.id", &record.event_id));
            attributes.push(string_attr("dcl.event.seq", &record.seq.to_string()));
            if let Some(start) = record.engine_start {
                attributes.push(string_attr("dcl.engine.start", &start.to_string()));
            }
            json!({
                "timeUnixNano": nanos(record.at_ms),
                "observedTimeUnixNano": nanos(record.at_ms),
                "severityNumber": record.severity.number(),
                "severityText": record.severity.text(),
                "body": {"stringValue": record.body},
                "attributes": attributes,
            })
        })
        .collect();
    json!({"resourceLogs": [{
        "resource": {"attributes": attrs(resource)},
        "scopeLogs": [{"scope": {"name": "scene-logs"}, "logRecords": log_records}],
    }]})
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// Every snapshot's points, merged per metric name. Fields outside the catalog, or negative,
/// are dropped and counted; a snapshot with an unusable window is dropped whole.
pub fn metrics_body(
    resource: &[(String, String)],
    scene: &[(String, String)],
    snapshots: &[Snapshot],
) -> Option<Value> {
    // name -> (kind, unit, description, points), in first-seen order
    let mut merged: Vec<(String, MetricKind, &str, &str, Vec<Value>)> = Vec::new();
    for snapshot in snapshots {
        let end_ms = snapshot.observed_at_ms.unwrap_or(snapshot.received_at_ms);
        let window = snapshot.window_seconds.unwrap_or(10.0);
        if !window.is_finite()
            || window <= 0.0
            || window > 7.0 * 86_400.0
            || end_ms < window_ms(window)
        {
            metrics::metric_snapshots_dropped("invalid_snapshot", 1);
            continue;
        }
        let mut point_attributes = attrs(scene);
        point_attributes.push(string_attr(
            "dcl.sample.timing",
            if snapshot.observed_at_ms.is_some() {
                "source"
            } else {
                "received"
            },
        ));
        point_attributes.push(number_attr("dcl.sample.window_seconds", window));
        point_attributes.push(string_attr(
            "dcl.sample.received_at",
            &iso(snapshot.received_at_ms),
        ));
        if let Some(seq) = snapshot.sequence {
            point_attributes.push(string_attr("dcl.sample.seq", &seq.to_string()));
        }
        if let Some(source) = &snapshot.source_execution {
            point_attributes.push(string_attr("dcl.sample.execution", source));
        }
        if let Some(start) = snapshot.engine_start {
            point_attributes.push(string_attr("dcl.engine.start", &start.to_string()));
        }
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
                let point = json!({
                    "startTimeUnixNano": nanos(end_ms - window_ms(window)),
                    "timeUnixNano": nanos(end_ms),
                    "asDouble": value,
                    "attributes": point_attributes,
                });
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
    let metrics: Vec<Value> = merged
        .into_iter()
        .map(|(name, kind, unit, description, points)| match kind {
            MetricKind::Gauge => json!({
                "name": name, "description": description, "unit": unit,
                "gauge": {"dataPoints": points},
            }),
            // AGGREGATION_TEMPORALITY_DELTA
            MetricKind::Sum => json!({
                "name": name, "description": description, "unit": unit,
                "sum": {"dataPoints": points, "aggregationTemporality": 1, "isMonotonic": true},
            }),
        })
        .collect();
    Some(json!({"resourceMetrics": [{
        "resource": {"attributes": attrs(resource)},
        "scopeMetrics": [{"scope": {"name": "scene-stats"}, "metrics": metrics}],
    }]}))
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
    /// export ends by its timeout or `until`, whichever comes first.
    pub async fn export(
        &self,
        signal: &'static str,
        body: &Value,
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
        body: &Value,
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
            .json(body)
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
        let body = logs_body(&[("service.name".into(), "s".into())], &scene(), &[record]);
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
        let body = metrics_body(&[], &scene(), &[snapshot.clone(), snapshot]).unwrap();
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
        assert!(exporter.export("logs", &json!({}), None).await);
        assert_eq!(
            seen.lock().unwrap().len(),
            4,
            "three retries, then delivered"
        );
        assert!(!exporter.export("metrics", &json!({}), None).await);
        assert_eq!(seen.lock().unwrap().len(), 5, "a sum is never sent twice");
        // a refusal is final for logs too
        let (endpoint, seen) = collector(vec![400]).await;
        let exporter = Exporter::new(&endpoint, token(), Duration::from_secs(5)).unwrap();
        assert!(!exporter.export("logs", &json!({}), None).await);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn log_retries_stop_at_the_export_deadline() {
        let (endpoint, seen) = collector(vec![503; 100]).await;
        let exporter = Exporter::new(&endpoint, token(), Duration::from_millis(400)).unwrap();
        let started = std::time::Instant::now();
        assert!(!exporter.export("logs", &json!({}), None).await);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(seen.lock().unwrap().len() >= 2);
    }
}
