//! Ethereum JSON-RPC logs, headers and bounded range retrieval.

use serde::Deserialize;
use serde_json::{Value, json};

const RPC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const RPC_BODY_CAP: usize = 64 * 1024 * 1024;
pub const HEADER_BATCH: usize = 100;

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("{source}")]
    Counted {
        requests: usize,
        source: Box<RpcError>,
    },
    #[error("RPC request budget exhausted at range ending {upper}")]
    Budget { upper: u64, requests: usize },
    /// The provider explicitly returned a null result for this numbered block.
    #[error("eth_getBlockByNumber {0} returned null")]
    BlockUnavailable(u64),
    #[error("rpc transport: {0}")]
    Transport(String),
    #[error("rpc returned an error that carries no usable block range: {0}")]
    Rpc(String),
    /// An answer whose result is not the shape the method returns.
    #[error("rpc returned a malformed answer: {0}")]
    Malformed(String),
    #[error(transparent)]
    Provider(#[from] crate::http::jsonrpc::RpcError),
}

#[derive(Clone, Debug, Deserialize)]
pub struct RpcLog {
    pub address: String,
    pub topics: Vec<String>,
    pub data: String,
    #[serde(rename = "blockNumber")]
    pub block_number: String,
    #[serde(rename = "logIndex")]
    pub log_index: String,
    #[serde(rename = "blockTimestamp")]
    pub block_timestamp: Option<String>,
    #[serde(rename = "blockHash", default)]
    pub block_hash: Option<String>,
    #[serde(rename = "transactionHash", default)]
    pub transaction_hash: Option<String>,
}

pub fn hex_to_i64(s: &str) -> Option<i64> {
    i64::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

/// The public RPC caps a filtered `eth_getLogs` at ten thousand rows but names
/// a range that would fit; following that hint is what keeps a full history
/// scan to tens of requests instead of thousands of fixed-width windows.
pub fn suggested_upper_bound(message: &str) -> Option<u64> {
    let open = message.rfind('[')?;
    let close = message[open..].find(']')? + open;
    let inner = &message[open + 1..close];
    let (_, hi) = inner.split_once(',')?;
    u64::from_str_radix(hi.trim().trim_start_matches("0x"), 16).ok()
}

/// The other refusal shape the public endpoints answer (observed on
/// rpc.decentraland.org's second backend, 2026-09-25): "range 50000 exceeds
/// limit of 10000" names the widest window it takes, not a block.
pub fn suggested_range_limit(message: &str) -> Option<u64> {
    let (_, tail) = message.split_once("exceeds limit of ")?;
    let digits: String = tail
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u64>().ok().filter(|n| *n > 0)
}

/// A refusal no block range fixes: the filter names more addresses than
/// the endpoint takes ("exceed max addresses or topics per search
/// position"). The caller splits its address list instead of the range.
pub fn is_address_limit(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("max addresses") || m.contains("too many addresses")
}

/// One block header's identity: the reorg check and the time bound of the
/// marketplace indexers read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockHeader {
    pub number: u64,
    pub hash: String,
    pub timestamp: i64,
}

/// Ethereum logs and headers over the shared outbound client.
#[derive(Clone, Copy)]
pub struct Rpc<'a> {
    http: &'a crate::http::Outbound,
    url: &'a str,
    /// Counts every HTTP request as it is sent, whatever its outcome.
    sent: Option<&'a std::sync::atomic::AtomicUsize>,
    /// One read's own count, kept the same way beside `sent`.
    also: Option<&'a std::sync::atomic::AtomicUsize>,
    strict_status: bool,
}

impl<'a> Rpc<'a> {
    /// The client over another endpoint, for callers that pass their own
    /// filter to [`Rpc::get_logs_matching`].
    pub fn at(http: &'a crate::http::Outbound, url: &'a str) -> Self {
        Self {
            http,
            url,
            sent: None,
            also: None,
            strict_status: false,
        }
    }

    /// The endpoint's address.
    pub fn url(&self) -> &'a str {
        self.url
    }

    /// Preserve HTTP errors for callers that do not need range hints from their bodies.
    pub fn with_strict_status(mut self) -> Self {
        self.strict_status = true;
        self
    }

    /// The same client, adding one to `sent` for every HTTP request it sends
    /// (a call or a batch), before the request goes out: a read that fails
    /// after several requests has still spent them.
    pub fn counting(self, sent: &'a std::sync::atomic::AtomicUsize) -> Self {
        Self {
            sent: Some(sent),
            ..self
        }
    }

    /// The same client, also adding one to `sent` for every HTTP request it
    /// sends, beside the counter [`Rpc::counting`] gave it: one read's own
    /// count, retries and failures included.
    pub fn also_counting(self, sent: &'a std::sync::atomic::AtomicUsize) -> Self {
        Self {
            also: Some(sent),
            ..self
        }
    }

    /// One HTTP request about to be sent.
    fn jsonrpc(&self) -> crate::http::jsonrpc::Rpc<'a> {
        for sent in [self.sent, self.also].into_iter().flatten() {
            sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        crate::http::jsonrpc::Rpc::new(self.http, self.url)
            .with_timeout(RPC_TIMEOUT)
            .with_body_cap(RPC_BODY_CAP)
    }

    /// A JSON-RPC batch over the same timeout and response body limit.
    pub async fn batch(
        &self,
        requests: &[Value],
    ) -> Result<Vec<Value>, crate::http::jsonrpc::RpcError> {
        self.jsonrpc().batch(requests).await
    }

    /// The whole envelope: the log readers act on the `error` message (a
    /// range hint), so the shared client hands it over unread.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let rpc = self.jsonrpc();
        if self.strict_status {
            return Ok(rpc.envelope_strict_status(method, params).await?);
        }
        rpc.envelope(method, params)
            .await
            .map_err(|e| RpcError::Transport(format!("{method}: {e}")))
    }

    pub async fn head_block(&self) -> Result<u64, RpcError> {
        let v = self.call("eth_blockNumber", json!([])).await?;
        v.get("result")
            .and_then(Value::as_str)
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| RpcError::Rpc(format!("eth_blockNumber returned {v}")))
    }

    pub async fn finalized_header(&self) -> Result<BlockHeader, RpcError> {
        let v = self
            .call("eth_getBlockByNumber", json!(["finalized", false]))
            .await?;
        let block = &v["result"];
        let number = block["number"]
            .as_str()
            .and_then(hex_to_i64)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| RpcError::Rpc("invalid finalized number".into()))?;
        let hash = block["hash"]
            .as_str()
            .filter(|h| {
                h.len() == 66
                    && h.starts_with("0x")
                    && h[2..].bytes().all(|c| c.is_ascii_hexdigit())
            })
            .ok_or_else(|| RpcError::Rpc("invalid finalized hash".into()))?
            .to_ascii_lowercase();
        let timestamp = block["timestamp"]
            .as_str()
            .and_then(hex_to_i64)
            .filter(|t| *t >= 0)
            .ok_or_else(|| RpcError::Rpc("invalid finalized timestamp".into()))?;
        Ok(BlockHeader {
            number,
            hash,
            timestamp,
        })
    }

    /// `eth_getBlockByNumber` without transactions: the hash and time of one block.
    pub async fn block_header(&self, number: u64) -> Result<BlockHeader, RpcError> {
        // A numbered header has no log-range hints to recover from an HTTP
        // error. In particular a 503 with a null body must remain retryable.
        let v = self
            .with_strict_status()
            .call(
                "eth_getBlockByNumber",
                json!([format!("0x{number:x}"), false]),
            )
            .await?;
        if v.get("id").and_then(Value::as_u64) != Some(1)
            || v.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        {
            return Err(RpcError::Malformed(
                "unmatched block header response".into(),
            ));
        }
        if v.get("error").is_some_and(|error| !error.is_null()) {
            return Err(RpcError::Rpc(format!(
                "eth_getBlockByNumber {number} returned {v}"
            )));
        }
        if v.get("result") == Some(&Value::Null) {
            return Err(RpcError::BlockUnavailable(number));
        }
        let block = v
            .get("result")
            .filter(|r| !r.is_null())
            .ok_or_else(|| RpcError::Rpc(format!("eth_getBlockByNumber {number} returned {v}")))?;
        if block
            .get("number")
            .and_then(Value::as_str)
            .and_then(hex_to_i64)
            != i64::try_from(number).ok()
        {
            return Err(RpcError::Rpc("block header number mismatch".into()));
        }
        let hash = block
            .get("hash")
            .and_then(Value::as_str)
            .filter(|h| {
                h.len() == 66
                    && h.starts_with("0x")
                    && h[2..].bytes().all(|c| c.is_ascii_hexdigit())
            })
            .map(str::to_ascii_lowercase);
        let timestamp = block
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(hex_to_i64);
        match (hash, timestamp) {
            (Some(hash), Some(timestamp)) => Ok(BlockHeader {
                number,
                hash,
                timestamp,
            }),
            _ => Err(RpcError::Rpc(format!(
                "eth_getBlockByNumber {number}: no hash or timestamp"
            ))),
        }
    }

    /// `eth_getBlockByNumber` for many blocks, in JSON-RPC batches of at
    /// most [`HEADER_BATCH`] (one HTTP request each), keyed by number, and
    /// the requests it took. A batch the endpoint answers without an element
    /// leaves that block to one single call. The marketplace indexes need it:
    /// 4 in 10 of rpc.decentraland.org/polygon's backends omit a log's
    /// `blockTimestamp` (sampled 2026-09-25), and a window can hold a
    /// thousand distinct blocks.
    pub async fn block_headers(
        &self,
        numbers: &[u64],
    ) -> Result<(std::collections::HashMap<u64, BlockHeader>, usize), RpcError> {
        let mut out = std::collections::HashMap::new();
        let mut requests = 0usize;
        for chunk in numbers.chunks(HEADER_BATCH) {
            let body: Vec<Value> = chunk
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    crate::http::jsonrpc::request(
                        i as u64,
                        "eth_getBlockByNumber",
                        json!([format!("0x{n:x}"), false]),
                    )
                })
                .collect();
            let items = self
                .jsonrpc()
                .batch(&body)
                .await
                .map_err(|e| RpcError::Transport(format!("eth_getBlockByNumber batch: {e}")))?;
            requests += 1;
            {
                for item in items {
                    let Some(block) = item.get("result").filter(|r| !r.is_null()) else {
                        continue;
                    };
                    if let Some(header) = batch_header(block) {
                        out.insert(header.number, header);
                    }
                }
            }
            for n in chunk {
                if !out.contains_key(n) {
                    let header = self.block_header(*n).await?;
                    requests += 1;
                    out.insert(*n, header);
                }
            }
        }
        Ok((out, requests))
    }

    /// Logs over any filter: `address` and `topics` are the
    /// `eth_getLogs` fields as given. A refusal naming a block
    /// (`[from, hi]`) or a window width ("exceeds limit of N") narrows to
    /// it, one naming neither halves the window, and an address-count
    /// refusal is returned at once for the caller to split its list.
    pub async fn get_logs_matching(
        &self,
        from: u64,
        to: u64,
        address: &Value,
        topics: &Value,
    ) -> Result<(Vec<RpcLog>, u64, usize), RpcError> {
        self.get_logs_bounded(from, to, address, topics, usize::MAX)
            .await
    }

    pub async fn get_logs_bounded(
        &self,
        from: u64,
        to: u64,
        address: &Value,
        topics: &Value,
        budget: usize,
    ) -> Result<(Vec<RpcLog>, u64, usize), RpcError> {
        let mut upper = to;
        let mut requests = 0usize;
        loop {
            if requests >= budget {
                return Err(RpcError::Budget { upper, requests });
            }
            requests += 1;
            let params = json!([{
                "fromBlock": format!("0x{from:x}"),
                "toBlock": format!("0x{upper:x}"),
                "address": address,
                "topics": topics,
            }]);
            let mut v = self.call("eth_getLogs", params).await?;
            // The body is owned: move the result out instead of copying it (a body may
            // reach `RPC_BODY_CAP`). A null result is dropped and read as no result.
            if let Some(result) = v
                .as_object_mut()
                .and_then(|m| m.remove("result"))
                .filter(|r| !r.is_null())
            {
                let logs: Vec<RpcLog> = serde_json::from_value(result)
                    .map_err(|e| RpcError::Rpc(format!("cannot read logs: {e}")))?;
                return Ok((logs, upper, requests));
            }
            let message = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("no result and no error")
                .to_string();
            if is_address_limit(&message) {
                return Err(RpcError::Rpc(message));
            }
            let by_width = suggested_range_limit(&message).map(|n| from + n.saturating_sub(1));
            match suggested_upper_bound(&message).or(by_width) {
                Some(hi) if hi >= from && hi < upper => upper = hi,
                _ => {
                    let halved = from + (upper - from) / 2;
                    if halved <= from && upper == from {
                        return Err(RpcError::Rpc(message));
                    }
                    upper = halved.max(from);
                }
            }
        }
    }
}

/// One batched `eth_getBlockByNumber` result; `None` drops it (a negative
/// number included), and the single-block fallback refetches it.
fn batch_header(block: &Value) -> Option<BlockHeader> {
    let field = |k: &str| block.get(k).and_then(Value::as_str);
    Some(BlockHeader {
        number: field("number")
            .and_then(hex_to_i64)
            .and_then(|n| u64::try_from(n).ok())?,
        hash: field("hash")?.to_ascii_lowercase(),
        timestamp: field("timestamp").and_then(hex_to_i64)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batched_header_with_a_negative_number_is_dropped() {
        let header = |number: &str| {
            batch_header(&json!({ "number": number, "hash": "0xAB", "timestamp": "0x10" }))
        };
        assert_eq!(header("0x-5"), None);
        assert_eq!(
            header("0x5"),
            Some(BlockHeader {
                number: 5,
                hash: "0xab".into(),
                timestamp: 16,
            })
        );
    }

    #[test]
    fn reads_the_upper_bound_the_rpc_suggests() {
        let msg =
            "Log response size exceeded. ... this block range should work: [0x4b7fc2, 0xe95489]";
        assert_eq!(suggested_upper_bound(msg), Some(0xe95489));
        let infura = "query returned more than 10000 results. Try with this block range [0x4B7FC2, 0x4B8000].";
        assert_eq!(suggested_upper_bound(infura), Some(0x4b8000));
    }

    #[test]
    fn a_message_without_a_range_yields_nothing() {
        assert_eq!(suggested_upper_bound("query timeout"), None);
    }

    #[test]
    fn a_window_limit_and_an_address_limit_are_read_from_the_message() {
        assert_eq!(
            suggested_range_limit("range 50000 exceeds limit of 10000"),
            Some(10_000)
        );
        assert_eq!(suggested_range_limit("query timeout"), None);
        assert!(is_address_limit(
            "exceed max addresses or topics per search position"
        ));
        assert!(!is_address_limit("range 50000 exceeds limit of 10000"));
    }

    #[test]
    fn hex_block_numbers_parse() {
        assert_eq!(hex_to_i64("0x589fce"), Some(5_808_078));
        assert_eq!(hex_to_i64("0x0"), Some(0));
    }
}
