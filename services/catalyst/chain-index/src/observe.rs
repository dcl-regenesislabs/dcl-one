//! Opt-in metadata for comparing log requests across processes. All sink
//! work runs on a dedicated thread. The reader never retains RPC payloads.

use std::fmt::Write as _;
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::portal::compare::AcceptedView;
use crate::rpc::Rpc;

pub(crate) const DROPS: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_index_rpc_observation_drops_total",
    "Opt-in RPC observations omitted at the producer.",
    Some(dcl_metrics::Unit::Count),
    &["reason"],
);

type Key = [u8; 32];
type Labels = [&'static str; 3];
static SINK: OnceLock<mpsc::Sender<Event>> = OnceLock::new();

/// Install once at index startup. Use opaque labels, a common scope for
/// comparable sources, and a distinct replica name per concurrent process.
pub fn observe_log_reads(scope: &str, replica: &str) -> anyhow::Result<()> {
    if scope.is_empty() && replica.is_empty() {
        return Ok(());
    }
    for label in [scope, replica] {
        anyhow::ensure!(
            (1..=64).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "RPC observation requires scope and replica labels of 1–64 ASCII letters, digits, underscores or hyphens"
        );
    }
    let (scope, replica) = (scope.to_owned(), replica.to_owned());
    let (tx, mut rx) = mpsc::channel::<Event>(1024);
    std::thread::Builder::new()
        .name("index-observations".into())
        .spawn(move || {
            let boot = now_ms();
            for (sequence, event) in std::iter::from_fn(|| rx.blocking_recv()).enumerate() {
                tracing::info!(
                    "index_rpc_observation {}",
                    event.record(&scope, &replica, boot, sequence)
                );
            }
        })?;
    SINK.set(tx)
        .map_err(|_| anyhow::anyhow!("RPC observations already installed"))
}

fn send(event: Event) {
    if let Some(tx) = SINK.get()
        && tx.try_send(event).is_err()
    {
        DROPS.handle(["queue"]).increment(1);
    }
}

fn hex(key: &Key) -> String {
    let mut s = String::with_capacity(64);
    for b in key {
        let _ = write!(s, "{b:02x}");
    }
    s
}

struct Event {
    labels: Labels,
    filter: Key,
    first: u64,
    last: u64,
    at_ms: u64,
    detail: Detail,
}

enum Detail {
    Attempt {
        ordinal: usize,
        elapsed_ms: u64,
        logs: Option<usize>,
    },
    Accepted {
        chain_id: u64,
        branch: Key,
        logs: usize,
    },
}

impl Event {
    fn record(self, scope: &str, replica: &str, boot: u64, sequence: usize) -> Value {
        let [indexer, network, phase] = self.labels;
        let mut record = json!({
            "scope":scope, "replica":replica, "boot":boot, "seq":sequence, "at_ms":self.at_ms,
            "indexer":indexer, "network":network,"phase":phase,
            "filter":hex(&self.filter), "first":self.first,"last":self.last
        });
        match self.detail {
            Detail::Attempt {
                ordinal,
                elapsed_ms,
                logs,
            } => {
                record["kind"] = json!("attempt");
                record["ordinal"] = json!(ordinal);
                record["elapsed_ms"] = json!(elapsed_ms);
                record["logs"] = json!(logs);
            }
            Detail::Accepted {
                chain_id,
                branch,
                logs,
            } => {
                record["kind"] = json!("accepted");
                record["chain_id"] = json!(chain_id);
                record["branch"] = json!(hex(&branch));
                record["logs"] = json!(logs);
            }
        }
        record
    }
}

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or_default()
}

// Bound hashing and sorting work independently of response size. Length
// prefixes keep adjacent topic positions distinct. Alternatives commute.
fn alternatives<'a>(
    hash: &mut Sha256,
    remaining: &mut usize,
    values: impl Iterator<Item = Option<&'a str>>,
) -> Option<()> {
    let mut keys = Vec::new();
    for value in values {
        let value = value?;
        *remaining = remaining.checked_sub(1)?;
        if value.len() > 66 {
            return None;
        }
        keys.push(value.to_ascii_lowercase());
    }
    keys.sort_unstable();
    keys.dedup();
    hash.update(u32::try_from(keys.len()).ok()?.to_be_bytes());
    for key in keys {
        hash.update([u8::try_from(key.len()).ok()?]);
        hash.update(key);
    }
    Some(())
}

fn fingerprint<'a>(
    remaining: &mut usize,
    addresses: impl Iterator<Item = Option<&'a str>>,
    topics: &Value,
) -> Option<Key> {
    let mut hash = Sha256::new();
    alternatives(&mut hash, remaining, addresses)?;
    let positions = topics.as_array()?;
    if positions.len() > 4 {
        return None;
    }
    for t in positions {
        match t {
            Value::Null => hash.update([0]),
            Value::Array(items) => {
                hash.update([1]);
                alternatives(&mut hash, remaining, items.iter().map(Value::as_str))?;
            }
            _ => {
                hash.update([1]);
                alternatives(&mut hash, remaining, std::iter::once(t.as_str()))?;
            }
        }
    }
    Some(hash.finalize().into())
}

fn request_key(address: &Value, topics: &Value) -> Option<Key> {
    let mut remaining = 1024;
    match address {
        Value::Array(items) => fingerprint(&mut remaining, items.iter().map(Value::as_str), topics),
        _ => fingerprint(&mut remaining, std::iter::once(address.as_str()), topics),
    }
}

pub(crate) struct Read {
    labels: Labels,
    filter: Key,
}

pub(crate) fn begin(rpc: &Rpc<'_>, address: &Value, topics: &Value) -> Option<Read> {
    SINK.get()?;
    let labels = rpc.observation_labels()?;
    let Some(filter) = request_key(address, topics) else {
        DROPS.handle(["oversized"]).increment(1);
        return None;
    };
    Some(Read { labels, filter })
}

pub(crate) struct Attempt<'a> {
    read: &'a Read,
    first: u64,
    last: u64,
    ordinal: usize,
    started: Instant,
    at_ms: u64,
    logs: Option<usize>,
}

impl Read {
    pub(crate) fn attempt(&self, first: u64, last: u64, ordinal: usize) -> Attempt<'_> {
        Attempt {
            read: self,
            first,
            last,
            ordinal,
            started: Instant::now(),
            at_ms: now_ms(),
            logs: None,
        }
    }
}

impl Attempt<'_> {
    pub(crate) fn success(&mut self, count: usize) {
        self.logs = Some(count);
    }

    fn event(&self) -> Event {
        Event {
            labels: self.read.labels,
            filter: self.read.filter,
            first: self.first,
            last: self.last,
            at_ms: self.at_ms,
            detail: Detail::Attempt {
                ordinal: self.ordinal,
                logs: self.logs,
                elapsed_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            },
        }
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        send(self.event());
    }
}

fn window_key(read: &AcceptedView<'_>) -> Option<Key> {
    if read.groups.is_empty() || read.groups.len() > 128 || read.reached_hash.len() != 66 {
        return None;
    }
    let mut remaining = 1024;
    let mut groups = Vec::with_capacity(read.groups.len());
    for g in read.groups {
        groups.push(fingerprint(
            &mut remaining,
            g.addresses.iter().map(|a| Some(a.as_str())),
            &g.topics,
        )?);
    }
    groups.sort_unstable();
    let mut hash = Sha256::new();
    for group in groups {
        hash.update(group);
    }
    Some(hash.finalize().into())
}

pub(crate) fn accepted(rpc: &Rpc<'_>, read: &AcceptedView<'_>) {
    if SINK.get().is_none() {
        return;
    }
    let Some(labels) = rpc.observation_labels() else {
        return;
    };
    let Some(filter) = window_key(read) else {
        DROPS.handle(["oversized"]).increment(1);
        return;
    };
    send(Event {
        labels,
        filter,
        first: read.from,
        last: read.reached,
        at_ms: now_ms(),
        detail: Detail::Accepted {
            chain_id: read.chain_id,
            branch: Sha256::digest(read.reached_hash.to_ascii_lowercase()).into(),
            logs: read.logs.len(),
        },
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logs::LogGroup;

    #[test]
    fn settings_default_to_off_and_reject_unpaired_or_sensitive_labels() {
        observe_log_reads("", "").unwrap();
        for (scope, replica) in [
            ("", "a"),
            ("scope", ""),
            ("https://rpc.example", "id"),
            ("a", "x y"),
        ] {
            assert!(observe_log_reads(scope, replica).is_err());
        }
        assert!(SINK.get().is_none());
    }

    #[test]
    fn keys_ignore_case_and_set_order_but_keep_topic_positions() {
        let key = request_key(&json!(["0xBB", "0xAA"]), &json!([["AB", "CD"], null]));
        assert!(key.is_some());
        assert_eq!(
            key,
            request_key(
                &json!(["0xaa", "0xbb", "0xBB"]),
                &json!([["cd", "ab"], null])
            )
        );
        assert_ne!(
            key,
            request_key(&json!(["0xaa", "0xbb"]), &json!([null, ["cd", "ab"]]))
        );
        assert_ne!(
            key,
            request_key(&json!("0xaa"), &json!([["cd", "ab"], null]))
        );
        assert!(request_key(&json!(vec!["a"; 1025]), &json!([])).is_none());
    }

    #[test]
    fn attempts_keep_retries_and_empty_success_distinct_from_failed_reads() {
        let read = Read {
            labels: ["shared", "matic", "group"],
            filter: request_key(&json!("0xdeadbeef"), &json!([])).unwrap(),
        };
        let failed = read.attempt(10, 50, 1).event().record("test", "a", 123, 0);
        assert_eq!(failed["logs"], Value::Null);
        assert!(!failed.to_string().contains("0xdeadbeef"));
        let mut retry = read.attempt(10, 20, 2);
        retry.success(0);
        let ok = retry.event().record("test", "a", 123, 1);
        assert_eq!(failed["boot"], 123);
        assert_eq!(ok["boot"], failed["boot"]);
        assert_eq!(ok["ordinal"], 2);
        assert_eq!(ok["last"], 20);
        assert_eq!(ok["logs"], 0);
        assert_eq!(ok["filter"], failed["filter"]);
    }

    #[test]
    fn accepted_windows_preserve_the_group_filters_across_reordering() {
        let mut groups = [
            LogGroup {
                addresses: vec!["a".into()],
                topics: json!(["x"]),
            },
            LogGroup {
                addresses: vec!["b".into()],
                topics: json!(["y"]),
            },
        ];
        let key = |groups: &[LogGroup]| {
            window_key(&AcceptedView {
                chain_id: 137,
                from: 10,
                reached: 20,
                reached_hash: &format!("0x{:064x}", 20),
                groups,
                logs: &[],
                times: &Default::default(),
            })
            .unwrap()
        };
        let first = key(&groups);
        groups.swap(0, 1);
        assert_eq!(first, key(&groups));
        groups[0].topics = json!(["x"]);
        assert_ne!(first, key(&groups));
    }
}
