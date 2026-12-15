//! `@scene-stats` snapshots: the legacy sanitizer (`adapters/scene-stats.ts`) and metric
//! catalog (`scene-telemetry/metric-catalog.ts`). Snapshots are advisory and untrusted: only
//! the allowed groups, bounded field names and finite numbers survive.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::metrics;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricKind {
    Gauge,
    Sum,
}

/// `(group.field, kind, unit, description)`; exported as `dcl.scene.<group>.<field>`.
pub const CATALOG: &[(&str, MetricKind, &str, &str)] = &[
    (
        "cpu.run_ms",
        MetricKind::Sum,
        "ms",
        "Thread CPU time in onStart and onUpdate; excludes other threads and module loading",
    ),
    (
        "cpu.ticks",
        MetricKind::Sum,
        "count",
        "CRDT-send boundaries; legacy name, not completed updates",
    ),
    (
        "cpu.updates_completed",
        MetricKind::Sum,
        "count",
        "Completed onUpdate calls, including calls returning an error",
    ),
    (
        "cpu.update_errors",
        MetricKind::Sum,
        "count",
        "Completed onUpdate calls returning an error",
    ),
    (
        "cpu.percent",
        MetricKind::Gauge,
        "%",
        "Execution-thread CPU as a percentage of one core over the source window",
    ),
    (
        "mem.heap_used",
        MetricKind::Gauge,
        "bytes",
        "Used V8 JavaScript heap; not process RAM",
    ),
    (
        "mem.heap_limit",
        MetricKind::Gauge,
        "bytes",
        "V8 heap ceiling; not container memory limit",
    ),
    (
        "mem.external_bytes",
        MetricKind::Gauge,
        "bytes",
        "V8-reported external memory, including external buffers",
    ),
    (
        "fetch.started",
        MetricKind::Sum,
        "count",
        "Fetch operations started, including failures before send",
    ),
    (
        "fetch.completed",
        MetricKind::Sum,
        "count",
        "Fetch sends returning response headers, including HTTP errors",
    ),
    (
        "fetch.failed",
        MetricKind::Sum,
        "count",
        "Fetch-send operations returning an error",
    ),
    (
        "fetch.bytes_down",
        MetricKind::Sum,
        "bytes",
        "Response-body bytes read by the scene",
    ),
    (
        "fetch.in_flight",
        MetricKind::Gauge,
        "count",
        "Requests admitted to the authoritative fetch concurrency guard",
    ),
    (
        "fetch.duration_ms",
        MetricKind::Sum,
        "ms",
        "Elapsed fetch-send duration through headers or error, including permission and DNS waits",
    ),
    (
        "storage.requests",
        MetricKind::Sum,
        "count",
        "Fetch starts targeting storage.decentraland.*; subset of fetch.started",
    ),
    (
        "storage.completed",
        MetricKind::Sum,
        "count",
        "Storage fetch sends returning response headers; subset of fetch.completed",
    ),
    (
        "storage.failed",
        MetricKind::Sum,
        "count",
        "Storage fetch-send errors; subset of fetch.failed",
    ),
    (
        "storage.unauthorized",
        MetricKind::Sum,
        "count",
        "Storage HTTP 401/403 responses; also counted as completed",
    ),
    (
        "ws.opened",
        MetricKind::Sum,
        "count",
        "Successful WebSocket handshakes",
    ),
    (
        "ws.open",
        MetricKind::Gauge,
        "count",
        "Tracked socket slots; released on close request or terminal error",
    ),
    (
        "ws.refused",
        MetricKind::Sum,
        "count",
        "Sockets refused by policy: URL or scheme, address, socket cap or the user",
    ),
    (
        "ws.failed",
        MetricKind::Sum,
        "count",
        "Sockets that passed policy and failed to connect: resolution, TCP, TLS, handshake, timeout",
    ),
    (
        "ws.msgs_in",
        MetricKind::Sum,
        "count",
        "WebSocket messages received",
    ),
    (
        "ws.bytes_in",
        MetricKind::Sum,
        "bytes",
        "WebSocket payload bytes received",
    ),
    (
        "ws.msgs_out",
        MetricKind::Sum,
        "count",
        "WebSocket messages sent",
    ),
    (
        "ws.bytes_out",
        MetricKind::Sum,
        "bytes",
        "WebSocket payload bytes sent",
    ),
    (
        "comms.msgs_out",
        MetricKind::Sum,
        "count",
        "Outgoing message-bus send attempts after budget checks; not delivery confirmations",
    ),
    (
        "comms.bytes_out",
        MetricKind::Sum,
        "bytes",
        "Outgoing message-bus payload bytes, excluding protocol overhead",
    ),
    (
        "comms.msgs_dropped",
        MetricKind::Sum,
        "count",
        "Outgoing messages dropped: binary messages over the size limit, and binary messages or topic publishes past the per-tick send budget or with the RPC queue full",
    ),
    (
        "comms.msgs_in",
        MetricKind::Sum,
        "count",
        "Incoming binary message-bus messages read by the scene",
    ),
    (
        "comms.bytes_in",
        MetricKind::Sum,
        "bytes",
        "Incoming binary message payload bytes, excluding sender framing",
    ),
    (
        "logs.lines",
        MetricKind::Sum,
        "count",
        "Log lines submitted before engine dropping",
    ),
    (
        "logs.bytes",
        MetricKind::Sum,
        "bytes",
        "Original UTF-8 log-message bytes before truncation and dropping",
    ),
    (
        "logs.dropped",
        MetricKind::Sum,
        "count",
        "Log lines discarded by the engine per-tick budget",
    ),
    (
        "crdt.bytes",
        MetricKind::Sum,
        "bytes",
        "CRDT bytes submitted from scene to renderer",
    ),
    (
        "crdt.store_bytes",
        MetricKind::Gauge,
        "bytes",
        "Retained scene-side CRDT payload bytes, including filtered components; excludes allocator overhead and renderer mirror",
    ),
    (
        "crdt.entities",
        MetricKind::Gauge,
        "count",
        "Distinct entity keys retained in scene-side CRDT stores, including tombstones",
    ),
    (
        "crdt.components",
        MetricKind::Gauge,
        "count",
        "Retained entity-component slots, including tombstones; grow-only queues count as one slot",
    ),
    (
        "ipc.responses",
        MetricKind::Sum,
        "count",
        "Scene-to-renderer Ok responses",
    ),
    (
        "cpu.update_le_1ms",
        MetricKind::Sum,
        "count",
        "Completed updates consuming at most 1 ms of thread CPU; disjoint bucket",
    ),
    (
        "cpu.update_1_5ms",
        MetricKind::Sum,
        "count",
        "Completed updates consuming over 1 through 5 ms of thread CPU; disjoint bucket",
    ),
    (
        "cpu.update_5_16ms",
        MetricKind::Sum,
        "count",
        "Completed updates consuming over 5 through 16 ms of thread CPU; disjoint bucket",
    ),
    (
        "cpu.update_16_50ms",
        MetricKind::Sum,
        "count",
        "Completed updates consuming over 16 through 50 ms of thread CPU; disjoint bucket",
    ),
    (
        "cpu.update_gt_50ms",
        MetricKind::Sum,
        "count",
        "Completed updates consuming over 50 ms of thread CPU; disjoint bucket",
    ),
    (
        "fetch.status_2xx",
        MetricKind::Sum,
        "count",
        "Fetch responses with HTTP 2xx status",
    ),
    (
        "fetch.status_3xx",
        MetricKind::Sum,
        "count",
        "Fetch responses with HTTP 3xx status",
    ),
    (
        "fetch.status_4xx",
        MetricKind::Sum,
        "count",
        "Fetch responses with HTTP 4xx status",
    ),
    (
        "fetch.status_5xx",
        MetricKind::Sum,
        "count",
        "Fetch responses with HTTP 5xx status",
    ),
];

pub fn lookup(key: &str) -> Option<(MetricKind, &'static str, &'static str)> {
    CATALOG
        .iter()
        .find(|(name, ..)| *name == key)
        .map(|(_, kind, unit, description)| (*kind, *unit, *description))
}

const ALLOWED_GROUPS: [&str; 9] = [
    "fetch", "ws", "crdt", "ipc", "logs", "cpu", "mem", "comms", "storage",
];
const MAX_FIELDS_PER_GROUP: usize = 24;
const WEEK_MS: i64 = 7 * 86_400_000;
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// A sanitized snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub received_at_ms: i64,
    pub observed_at_ms: Option<i64>,
    pub sequence: Option<i64>,
    pub source_execution: Option<String>,
    pub window_seconds: Option<f64>,
    pub groups: BTreeMap<String, BTreeMap<String, f64>>,
    /// Stamped by the exporter: the engine run's `engineStart`.
    pub engine_start: Option<u64>,
}

fn field_name_ok(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn sanitize_groups(
    raw: &serde_json::Map<String, Value>,
) -> BTreeMap<String, BTreeMap<String, f64>> {
    let mut groups = BTreeMap::new();
    for group in ALLOWED_GROUPS {
        let Some(Value::Object(fields)) = raw.get(group) else {
            continue;
        };
        let mut kept = BTreeMap::new();
        for (key, value) in fields {
            let Some(number) = value.as_f64().filter(|n| n.is_finite()) else {
                continue;
            };
            if !field_name_ok(key) {
                continue;
            }
            if kept.len() == MAX_FIELDS_PER_GROUP {
                break;
            }
            kept.insert(key.clone(), number);
        }
        if !kept.is_empty() {
            groups.insert(group.to_owned(), kept);
        }
    }
    groups
}

fn safe_integer(value: &Value) -> Option<i64> {
    if let Some(int) = value.as_i64() {
        return (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER)
            .contains(&int)
            .then_some(int);
    }
    let n = value.as_f64()?;
    // bounded before the cast, so a huge float never saturates
    if n.fract() != 0.0 || n.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a whole number within 2^53"
    )]
    Some(n as i64)
}

/// The order check across one engine incarnation's snapshots.
#[derive(Debug, Default)]
pub struct Ordering {
    previous: Option<(Option<String>, Option<i64>)>,
    pinned_source: Option<String>,
}

/// Sanitizes one `@scene-stats` payload; `None` (counted) when it is dropped.
pub fn sanitize(raw: &Value, now_ms: i64, order: &mut Ordering) -> Option<Snapshot> {
    let object = raw.as_object()?;
    let mut groups = sanitize_groups(object);
    if groups.is_empty() {
        metrics::stats_rejected("invalid_fields");
        return None;
    }
    let window = object.get("window_s");
    let observed = object.get("observed_at_ms");
    let sequence = object.get("sample_seq");
    let source = object.get("execution");
    let has_source = observed.is_some() || sequence.is_some() || source.is_some();
    let window_ok = |w: f64| w.is_finite() && (0.000_001..=7.0 * 86_400.0).contains(&w);
    let mut meta = (None, None, None, None);
    if has_source {
        let observed = observed.and_then(safe_integer);
        let sequence = sequence.and_then(safe_integer);
        let source = source
            .and_then(Value::as_str)
            .filter(|s| (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()));
        let window = window.and_then(Value::as_f64).filter(|w| window_ok(*w));
        match (observed, sequence, source, window) {
            (Some(o), Some(s), Some(src), Some(w))
                if o >= now_ms - WEEK_MS && o <= now_ms + 60_000 && s >= 1 =>
            {
                meta = (Some(o), Some(s), Some(src.to_owned()), Some(w));
            }
            _ => {
                metrics::stats_rejected("invalid_metadata");
                return None;
            }
        }
    } else if let Some(w) = window.and_then(Value::as_f64).filter(|w| window_ok(*w)) {
        meta.3 = Some(w);
    }
    let (observed, sequence, source, window) = meta;

    // one engine incarnation reports from one scene execution; a snapshot from another is stale
    if let (Some(src), Some(pinned)) = (&source, &order.pinned_source)
        && src != pinned
    {
        metrics::stats_rejected("out_of_order");
        return None;
    }
    if let (Some((prev_source, Some(prev_seq))), Some(seq)) = (&order.previous, sequence)
        && *prev_source == source
        && seq <= *prev_seq
    {
        metrics::stats_rejected("out_of_order");
        return None;
    }
    if order.pinned_source.is_none() {
        order.pinned_source.clone_from(&source);
    }
    order.previous = Some((source.clone(), sequence));

    // a supplied percentage is never trusted
    if let Some(cpu) = groups.get_mut("cpu") {
        cpu.remove("percent");
        if has_source && let (Some(w), Some(run_ms)) = (window, cpu.get("run_ms").copied()) {
            let percent = run_ms / (w * 10.0);
            if percent.is_finite() && percent >= 0.0 {
                cpu.insert("percent".into(), percent);
            } else {
                metrics::stats_rejected("invalid_cpu");
            }
        }
    }
    Some(Snapshot {
        received_at_ms: now_ms,
        observed_at_ms: observed,
        sequence,
        source_execution: source,
        window_seconds: window,
        groups,
        engine_start: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_800_000_000_000;

    fn sample(seq: i64, execution: &str) -> Value {
        json!({
            "scene": "h", "window_s": 10.0, "observed_at_ms": NOW - 5, "sample_seq": seq,
            "execution": execution,
            "cpu": {"run_ms": 250.0, "ticks": 300, "percent": 99},
            "fetch": {"started": 2, "Bad-Name": 1, "nan": "x"},
            "evil": {"x": 1}
        })
    }

    #[test]
    fn keeps_allowed_numeric_fields_and_recomputes_cpu() {
        let mut order = Ordering::default();
        let snapshot = sanitize(&sample(1, "42"), NOW, &mut order).unwrap();
        assert_eq!(snapshot.groups.len(), 2);
        assert_eq!(snapshot.groups["cpu"]["percent"], 2.5);
        assert_eq!(snapshot.groups["fetch"].len(), 1);
        assert_eq!(snapshot.sequence, Some(1));
        assert_eq!(snapshot.source_execution.as_deref(), Some("42"));
    }

    #[test]
    fn rejects_bad_metadata_and_out_of_order() {
        let mut order = Ordering::default();
        let mut bad = sample(1, "42");
        bad["observed_at_ms"] = json!(NOW + 120_000);
        assert!(sanitize(&bad, NOW, &mut order).is_none());
        let mut bad = sample(1, "x42");
        bad["execution"] = json!("x42");
        assert!(sanitize(&bad, NOW, &mut order).is_none());
        for huge in [
            json!(-1e300),
            json!(1e300),
            json!(i64::MIN),
            json!(u64::MAX),
            json!(1.5),
        ] {
            let mut bad = sample(1, "42");
            bad["sample_seq"] = huge.clone();
            assert!(sanitize(&bad, NOW, &mut order).is_none(), "{huge}");
            let mut bad = sample(1, "42");
            bad["observed_at_ms"] = huge;
            assert!(sanitize(&bad, NOW, &mut order).is_none());
        }
        assert!(sanitize(&json!({"evil": {"x": 1}}), NOW, &mut order).is_none());

        assert!(sanitize(&sample(2, "42"), NOW, &mut order).is_some());
        assert!(sanitize(&sample(2, "42"), NOW, &mut order).is_none());
        assert!(sanitize(&sample(3, "43"), NOW, &mut order).is_none());
        assert!(sanitize(&sample(3, "42"), NOW, &mut order).is_some());
        // a new incarnation starts a fresh order
        let mut order = Ordering::default();
        assert!(sanitize(&sample(1, "43"), NOW, &mut order).is_some());
    }

    #[test]
    fn legacy_snapshots_without_source_metadata() {
        let mut order = Ordering::default();
        let snapshot = sanitize(
            &json!({"cpu": {"run_ms": 5, "percent": 3}}),
            NOW,
            &mut order,
        )
        .unwrap();
        assert!(!snapshot.groups["cpu"].contains_key("percent"));
        assert_eq!(snapshot.window_seconds, None);
    }

    #[test]
    fn catalog_names_resolve() {
        assert_eq!(lookup("cpu.percent").map(|m| m.0), Some(MetricKind::Gauge));
        assert_eq!(lookup("fetch.started").map(|m| m.0), Some(MetricKind::Sum));
        assert_eq!(lookup("ws.refused").map(|m| m.0), Some(MetricKind::Sum));
        assert!(lookup("ws.closed").is_none());
        assert_eq!(CATALOG.len(), 48);
    }
}
