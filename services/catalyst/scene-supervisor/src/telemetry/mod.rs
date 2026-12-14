//! Scene telemetry export (`multiplayer-channels.md`, "Telemetry export"; legacy
//! `scene-telemetry/component.ts`): the pod's `@scene-log` and `@scene-stats` lines, sent over
//! OTLP/HTTP to the collector with the pod's `scene-telemetry` token.
//!
//! Logs are batched every second, in a queue bounded at 20,000 records whose last 1,000 slots
//! are kept for drop notices; scene lines go through the per-scene budget ([`limiter`]) and a
//! limited scene gets a WARN notice at most every 10 s. Stats are exported every 10 s: one
//! snapshot per [`MIN_SNAPSHOT_INTERVAL_MS`] of the engine's own clock is kept (it sends one per
//! 10 s), so windows delivered together after a stall all count. That spaces snapshots by
//! `observed_at_ms`, anywhere in the week [`stats::sanitize`] accepts; it does not limit how
//! fast they arrive. What bounds them is `METRIC_MAX_PENDING` (360 queued or in an export, the
//! rest dropped) and the flush, which sends the whole queue, `METRIC_MAX_BATCH` (20) per
//! request. A failed batch is dropped and counted, never retried: retrying an ambiguous insert
//! could double a sum. The daily quota is the collector's.
//!
//! Records carry the scene labels from the pod's annotations; the collector overwrites them
//! from the pod's identity. Each also carries `dcl.engine.start`, the engine run's
//! `engineStart` (an addition to the legacy shape), so execution id, engine start, sample
//! execution and sample sequence identify a sample across engine restarts.

pub mod limiter;
pub mod otlp;
pub mod stats;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::annotations::SceneMeta;
use crate::engine::TelemetrySink;
use crate::metrics;
use limiter::{Limiter, Limits};
use otlp::{Exporter, LogRecord, Severity};
use stats::Snapshot;

const LOG_MAX_QUEUE: usize = 20_000;
const NOTICE_RESERVE: usize = 1_000;
const LOG_MAX_BATCH: usize = 2_000;
const METRIC_MAX_PENDING: usize = 360;
const METRIC_MAX_BATCH: usize = 20;
/// Snapshots observed closer together are dropped (each carries up to 47 points). Measured on
/// `observed_at_ms`, or on arrival for a snapshot without one: spacing, not a rate limit.
pub const MIN_SNAPSHOT_INTERVAL_MS: i64 = 5_000;
const MAX_BODY_UTF16: usize = 32 * 1024;
const NOTICE_INTERVAL_MS: u64 = 10_000;
const SHUTDOWN_MARGIN: Duration = Duration::from_millis(500);

/// Cadences; the defaults are the legacy exporter's.
#[derive(Clone, Debug)]
pub struct Timings {
    pub log_flush: Duration,
    pub metric_flush: Duration,
    pub sweep: Duration,
    pub shutdown: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            log_flush: Duration::from_secs(1),
            metric_flush: Duration::from_secs(10),
            sweep: Duration::from_secs(10),
            shutdown: Duration::from_secs(5),
        }
    }
}

pub struct Config {
    pub exporter: Option<Exporter>,
    pub limits: Limits,
    pub timings: Timings,
    pub service_name: String,
    pub instance_id: String,
    pub environment: String,
}

struct State {
    limiter: Limiter,
    logs: VecDeque<LogRecord>,
    /// Queued plus in an export.
    pending_logs: usize,
    seq: u64,
    snapshots: VecDeque<Snapshot>,
    pending_snapshots: usize,
    order: stats::Ordering,
    /// `observed_at_ms` of the last kept snapshot, or its arrival when it had none.
    last_snapshot_ms: Option<i64>,
    engine_start: Option<u64>,
    stopped: bool,
}

struct Shared {
    exporter: Option<Exporter>,
    entity_hash: String,
    resource: Vec<(String, String)>,
    scene: Vec<(String, String)>,
    timings: Timings,
    epoch: Instant,
    state: Mutex<State>,
    flush: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub struct Telemetry(Arc<Shared>);

fn wall_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Truncates to the legacy bound in UTF-16 units, never splitting a character.
fn truncate_body(body: &str) -> String {
    let mut units = 0;
    for (index, c) in body.char_indices() {
        units += c.len_utf16();
        if units > MAX_BODY_UTF16 {
            return format!("{}…[truncated]", &body[..index]);
        }
    }
    body.to_owned()
}

fn severity_of(level: &str) -> Severity {
    match level.to_ascii_lowercase().as_str() {
        "error" => Severity::Error,
        "warn" | "warning" => Severity::Warn,
        "debug" | "trace" => Severity::Debug,
        _ => Severity::Info,
    }
}

/// Drops the engine's leading level word when it repeats the record's level.
fn normalize_body(level: &str, msg: &str) -> String {
    let token = format!("{} ", level.to_ascii_uppercase());
    msg.strip_prefix(token.as_str())
        .filter(|_| token.len() > 1)
        .unwrap_or(msg)
        .to_owned()
}

impl Telemetry {
    pub fn new(meta: &SceneMeta, config: Config) -> Self {
        let mut scene = vec![
            ("dcl.scene.key".to_owned(), meta.scene_key.clone()),
            ("dcl.scene.entity_id".to_owned(), meta.entity_hash.clone()),
            ("dcl.execution.id".to_owned(), meta.execution_id.clone()),
            ("dcl.realm".to_owned(), meta.realm.clone()),
        ];
        if let Some(parcel) = &meta.base_parcel {
            scene.push(("dcl.scene.base_parcel".to_owned(), parcel.clone()));
        }
        let resource = vec![
            ("service.name".to_owned(), config.service_name),
            ("service.instance.id".to_owned(), config.instance_id),
            ("deployment.environment".to_owned(), config.environment),
        ];
        let state = State {
            limiter: Limiter::new(config.limits, NOTICE_INTERVAL_MS, 0),
            logs: VecDeque::new(),
            pending_logs: 0,
            seq: 0,
            snapshots: VecDeque::new(),
            pending_snapshots: 0,
            order: stats::Ordering::default(),
            last_snapshot_ms: None,
            engine_start: None,
            stopped: config.exporter.is_none(),
        };
        Self(Arc::new(Shared {
            exporter: config.exporter,
            entity_hash: meta.entity_hash.clone(),
            resource,
            scene,
            timings: config.timings,
            epoch: Instant::now(),
            state: Mutex::new(state),
            flush: tokio::sync::Mutex::new(()),
        }))
    }

    pub fn enabled(&self) -> bool {
        self.0.exporter.is_some()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn monotonic_ms(&self) -> u64 {
        u64::try_from(self.0.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Starts the flush and sweep loops.
    pub fn start(&self) {
        if !self.enabled() {
            return;
        }
        let timings = self.0.timings.clone();
        let this = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(timings.log_flush);
            loop {
                tick.tick().await;
                this.flush_logs(None).await;
            }
        });
        let this = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(timings.metric_flush);
            tick.tick().await;
            loop {
                tick.tick().await;
                this.flush_metrics(None).await;
            }
        });
        let this = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(timings.sweep);
            loop {
                tick.tick().await;
                let now = this.monotonic_ms();
                let mut state = this.state();
                if let Some(summary) = state.limiter.sweep(now) {
                    push_notice(&mut state, &summary.notice());
                }
            }
        });
    }

    /// The engine run's count changed after the controller corrected it.
    pub fn set_engine_start(&self, engine_start: u64) {
        self.state().engine_start = Some(engine_start);
    }

    /// A record about the scene from the supervisor or engine (`dcl.log.source` `engine`).
    pub fn engine_log(&self, severity: Severity, body: &str) {
        self.emit(severity, "engine", body);
    }

    fn emit(&self, severity: Severity, source: &'static str, body: &str) {
        let now = self.monotonic_ms();
        let mut state = self.state();
        if state.stopped {
            return;
        }
        let body = truncate_body(body);
        // a full queue is checked first, so a collector outage does not drain the budget
        if state.pending_logs >= LOG_MAX_QUEUE - NOTICE_RESERVE {
            metrics::logs_dropped("queue_full", 1);
            return;
        }
        let bytes = u64::try_from(body.len()).unwrap_or(u64::MAX);
        let (allowed, notice) = state.limiter.take(bytes, now);
        if allowed {
            push(&mut state, severity, source, body);
        } else {
            metrics::logs_dropped("rate_limit", 1);
        }
        if let Some(summary) = notice {
            push_notice(&mut state, &summary.notice());
        }
    }

    /// Exports the queued logs. The periodic flush exports one batch set at a time; the final
    /// flush (`until` set) does not wait for one in flight, since each takes its own records.
    async fn flush_logs(&self, until: Option<tokio::time::Instant>) {
        let Some(exporter) = &self.0.exporter else {
            return;
        };
        let _one = match until {
            None => Some(self.0.flush.lock().await),
            Some(_) => None,
        };
        loop {
            let batch: Vec<LogRecord> = {
                let mut state = self.state();
                let n = state.logs.len().min(LOG_MAX_BATCH);
                state.logs.drain(..n).collect()
            };
            if batch.is_empty() {
                return;
            }
            let body = otlp::logs_body(&self.0.resource, &self.0.scene, &batch);
            if !exporter.export("logs", &body, until).await {
                metrics::logs_dropped("export_failed", u64::try_from(batch.len()).unwrap_or(0));
            }
            let mut state = self.state();
            state.pending_logs = state.pending_logs.saturating_sub(batch.len());
        }
    }

    async fn flush_metrics(&self, until: Option<tokio::time::Instant>) {
        let Some(exporter) = &self.0.exporter else {
            return;
        };
        loop {
            let batch: Vec<Snapshot> = {
                let mut state = self.state();
                let n = state.snapshots.len().min(METRIC_MAX_BATCH);
                state.snapshots.drain(..n).collect()
            };
            if batch.is_empty() {
                return;
            }
            if let Some(body) = otlp::metrics_body(&self.0.resource, &self.0.scene, &batch)
                && !exporter.export("metrics", &body, until).await
            {
                metrics::metric_snapshots_dropped(
                    "export_failed",
                    u64::try_from(batch.len()).unwrap_or(0),
                );
            }
            let mut state = self.state();
            state.pending_snapshots = state.pending_snapshots.saturating_sub(batch.len());
        }
    }

    /// Drains pending notices and flushes what is queued, within the shutdown budget: the final
    /// exports end by it even when a periodic one is in flight or the collector hangs.
    pub async fn stop(&self) {
        {
            let now = self.monotonic_ms();
            let mut state = self.state();
            if let Some(summary) = state.limiter.drain(now) {
                push_notice(&mut state, &summary.notice());
            }
            state.stopped = true;
        }
        if !self.enabled() {
            return;
        }
        let until = tokio::time::Instant::now() + self.0.timings.shutdown;
        let flushed = async {
            self.flush_logs(Some(until)).await;
            self.flush_metrics(Some(until)).await;
            // a periodic export still in flight holds the batch before the terminal event
            let _ = tokio::time::timeout_at(until, self.0.flush.lock()).await;
        };
        // the exports end by `until`; the margin covers reading the token
        if tokio::time::timeout(self.0.timings.shutdown + SHUTDOWN_MARGIN, flushed)
            .await
            .is_err()
        {
            let state = self.state();
            metrics::logs_dropped(
                "shutdown_timeout",
                u64::try_from(state.logs.len()).unwrap_or(0),
            );
            metrics::metric_snapshots_dropped(
                "shutdown_timeout",
                u64::try_from(state.snapshots.len()).unwrap_or(0),
            );
        }
    }
}

fn push(state: &mut State, severity: Severity, source: &'static str, body: String) {
    state.seq += 1;
    state.pending_logs += 1;
    state.logs.push_back(LogRecord {
        at_ms: wall_ms(),
        severity,
        source,
        body,
        event_id: uuid::Uuid::new_v4().to_string(),
        seq: state.seq,
        engine_start: state.engine_start,
    });
}

/// Notices bypass the budget, not the queue bound.
fn push_notice(state: &mut State, body: &str) {
    if state.pending_logs < LOG_MAX_QUEUE {
        push(state, Severity::Warn, "engine", body.to_owned());
    }
}

impl TelemetrySink for Telemetry {
    fn new_incarnation(&self) {
        let mut state = self.state();
        state.order = stats::Ordering::default();
        state.last_snapshot_ms = None;
        state.engine_start = None;
    }

    fn engine_started(&self, engine_start: u64) {
        let mut state = self.state();
        // an engine that was still exiting may have reported on these pipes first
        state.order = stats::Ordering::default();
        state.last_snapshot_ms = None;
        state.engine_start = Some(engine_start);
    }

    fn scene_log(&self, raw: &str) {
        let Ok(Value::Object(line)) = serde_json::from_str::<Value>(raw) else {
            metrics::engine_line_dropped("unparsable");
            return;
        };
        if line.get("scene").and_then(Value::as_str) != Some(self.0.entity_hash.as_str()) {
            metrics::engine_line_dropped("foreign_scene");
            return;
        }
        let level = match line.get("level") {
            Some(Value::String(level)) => level.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        };
        // engine internals attributed to the scene are not the creator's logs
        if level == "system" {
            return;
        }
        let msg = match line.get("msg") {
            Some(Value::String(msg)) => msg.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        };
        self.emit(severity_of(&level), "scene", &normalize_body(&level, &msg));
    }

    fn scene_stats(&self, raw: &str) {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            metrics::engine_line_dropped("unparsable");
            return;
        };
        if value.get("scene").and_then(Value::as_str) != Some(self.0.entity_hash.as_str()) {
            metrics::engine_line_dropped("foreign_scene");
            return;
        }
        let mut state = self.state();
        if state.stopped {
            return;
        }
        let Some(mut snapshot) = stats::sanitize(&value, wall_ms(), &mut state.order) else {
            return;
        };
        snapshot.engine_start = state.engine_start;
        // sums are deltas: a window that arrived late is kept, a repeated or earlier one is not;
        // this spaces the engine's clock, and METRIC_MAX_PENDING below bounds what is held
        let at_ms = snapshot.observed_at_ms.unwrap_or(snapshot.received_at_ms);
        if state
            .last_snapshot_ms
            .is_some_and(|last| at_ms.saturating_sub(last) < MIN_SNAPSHOT_INTERVAL_MS)
        {
            metrics::metric_snapshots_dropped("rate_limit", 1);
            return;
        }
        if state.pending_snapshots >= METRIC_MAX_PENDING {
            metrics::metric_snapshots_dropped("queue_full", 1);
            return;
        }
        state.last_snapshot_ms = Some(at_ms);
        state.pending_snapshots += 1;
        state.snapshots.push_back(snapshot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::sample_file;

    /// A periodic export in flight against a collector that answers it after `periodic` and
    /// the final batch after `last`, then the final flush with a 300 ms budget; returns the
    /// bodies the collector received, how long `stop()` took and the rendered series.
    fn final_flush(periodic: Duration, last: Duration) -> (Vec<String>, Duration, String) {
        let recorder = crate::metrics::test_recorder();
        let handle = recorder.handle();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let received: Arc<Mutex<Vec<String>>> = Arc::default();
        let took = dcl_metrics::with_local_recorder(&recorder, || {
            runtime.block_on(async {
                let app = axum::Router::new().route(
                    "/v1/{signal}",
                    axum::routing::post({
                        let received = received.clone();
                        move |body: String| async move {
                            let delay = if body.contains("in the periodic export") {
                                periodic
                            } else {
                                last
                            };
                            tokio::time::sleep(delay).await;
                            received.lock().unwrap().push(body);
                            axum::http::StatusCode::OK
                        }
                    }),
                );
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
                let token = std::env::temp_dir().join(format!("ssv-tt-{}", uuid::Uuid::new_v4()));
                std::fs::write(&token, "t").unwrap();
                let endpoint = format!("http://{addr}").parse().unwrap();
                let telemetry = Telemetry::new(
                    &SceneMeta::parse(&sample_file("bafkreiscene")).unwrap(),
                    Config {
                        exporter: Some(
                            Exporter::new(&endpoint, token.clone(), Duration::from_secs(8))
                                .unwrap(),
                        ),
                        limits: Limits::default(),
                        timings: Timings {
                            shutdown: Duration::from_millis(300),
                            ..Timings::default()
                        },
                        service_name: "s".into(),
                        instance_id: "i".into(),
                        environment: "dev".into(),
                    },
                );
                telemetry.engine_log(Severity::Info, "in the periodic export");
                let periodic = tokio::spawn({
                    let telemetry = telemetry.clone();
                    async move { telemetry.flush_logs(None).await }
                });
                tokio::time::sleep(Duration::from_millis(50)).await;
                telemetry.engine_log(Severity::Error, "the last line");
                let started = Instant::now();
                telemetry.stop().await;
                let took = started.elapsed();
                periodic.abort();
                std::fs::remove_file(token).unwrap();
                took
            })
        });
        let received = received.lock().unwrap().clone();
        (received, took, handle.render())
    }

    #[test]
    fn the_final_flush_waits_for_a_periodic_export_in_flight() {
        let (received, _, _) = final_flush(Duration::from_millis(150), Duration::ZERO);
        assert!(
            received
                .iter()
                .any(|b| b.contains("in the periodic export")),
            "{received:?}"
        );
        assert!(
            received.iter().any(|b| b.contains("the last line")),
            "{received:?}"
        );
    }

    #[test]
    fn the_final_flush_ends_within_the_shutdown_budget() {
        let (received, took, text) = final_flush(Duration::from_secs(60), Duration::from_secs(60));
        assert!(received.is_empty());
        assert!(took < Duration::from_secs(2), "{took:?}");
        assert!(
            text.contains(r#"telemetry_logs_dropped_total{reason="export_failed"} 1"#),
            "{text}"
        );
    }

    #[test]
    fn snapshots_faster_than_the_engine_cadence_are_dropped() {
        let endpoint = "http://127.0.0.1:9".parse().unwrap();
        let telemetry = Telemetry::new(
            &SceneMeta::parse(&sample_file("bafkreiscene")).unwrap(),
            Config {
                exporter: Some(
                    Exporter::new(&endpoint, "t".into(), Duration::from_secs(1)).unwrap(),
                ),
                limits: Limits::default(),
                timings: Timings::default(),
                service_name: "s".into(),
                instance_id: "i".into(),
                environment: "dev".into(),
            },
        );
        let now = wall_ms();
        let observed = |seq: i64, at_ms: i64| {
            serde_json::json!({"scene": "bafkreiscene", "window_s": 10.0, "sample_seq": seq,
                "observed_at_ms": at_ms, "execution": "1", "cpu": {"run_ms": 1.0}})
            .to_string()
        };
        for seq in 1..=50 {
            telemetry.scene_stats(&observed(seq, now - 60_000));
        }
        assert_eq!(telemetry.state().pending_snapshots, 1);
        // a new engine run starts its own cadence
        telemetry.engine_started(1);
        telemetry.scene_stats(&observed(1, now - 60_000));
        assert_eq!(telemetry.state().pending_snapshots, 2);
        // an earlier window is not kept after a later one
        telemetry.scene_stats(&observed(2, now - 70_000));
        assert_eq!(telemetry.state().pending_snapshots, 2);
    }

    #[test]
    fn windows_delivered_together_are_all_kept() {
        let endpoint = "http://127.0.0.1:9".parse().unwrap();
        let telemetry = Telemetry::new(
            &SceneMeta::parse(&sample_file("bafkreiscene")).unwrap(),
            Config {
                exporter: Some(
                    Exporter::new(&endpoint, "t".into(), Duration::from_secs(1)).unwrap(),
                ),
                limits: Limits::default(),
                timings: Timings::default(),
                service_name: "s".into(),
                instance_id: "i".into(),
                environment: "dev".into(),
            },
        );
        // three 10 s windows the pipe held back, read in one burst
        let now = wall_ms();
        for (seq, age_ms) in [(1, 20_000), (2, 10_000), (3, 0)] {
            let line = serde_json::json!({"scene": "bafkreiscene", "window_s": 10.0,
                "sample_seq": seq, "observed_at_ms": now - age_ms, "execution": "1",
                "cpu": {"run_ms": 1.0}});
            telemetry.scene_stats(&line.to_string());
        }
        assert_eq!(telemetry.state().pending_snapshots, 3);
        // without the engine's clock the interval is measured on arrival
        telemetry.new_incarnation();
        for _ in 0..3 {
            let line = serde_json::json!({"scene": "bafkreiscene", "window_s": 10.0,
                "cpu": {"run_ms": 1.0}});
            telemetry.scene_stats(&line.to_string());
        }
        assert_eq!(telemetry.state().pending_snapshots, 4);
    }

    #[test]
    fn bodies_are_normalized_and_bounded() {
        assert_eq!(normalize_body("log", "LOG \"hi\" 1"), "\"hi\" 1");
        assert_eq!(normalize_body("error", "ERROR boom"), "boom");
        assert_eq!(normalize_body("log", "ERROR boom"), "ERROR boom");
        assert_eq!(severity_of("log"), Severity::Info);
        assert_eq!(severity_of("Warning"), Severity::Warn);
        assert_eq!(severity_of("trace"), Severity::Debug);
        let long = "é".repeat(MAX_BODY_UTF16 + 5);
        let cut = truncate_body(&long);
        assert!(cut.ends_with("…[truncated]"));
        assert_eq!(
            cut.chars().count(),
            MAX_BODY_UTF16 + "…[truncated]".chars().count()
        );
        // a surrogate pair at the boundary is not split
        let emoji = format!("{}😀", "a".repeat(MAX_BODY_UTF16 - 1));
        assert_eq!(
            truncate_body(&emoji),
            format!("{}…[truncated]", "a".repeat(MAX_BODY_UTF16 - 1))
        );
    }
}
