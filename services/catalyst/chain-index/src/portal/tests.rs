use super::*;
use serde_json::json;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) const A: &str = "0x00000000000000000000000000000000000000a1";
pub(crate) const B: &str = "0x00000000000000000000000000000000000000b2";
pub(crate) const T0: &str = "0x1111111111111111111111111111111111111111111111111111111111111111";
pub(crate) const T1: &str = "0x2222222222222222222222222222222222222222222222222222222222222222";

pub(crate) fn group(addresses: &[&str], topics: Value) -> LogGroup {
    LogGroup {
        addresses: addresses.iter().map(|a| a.to_string()).collect(),
        topics,
    }
}

pub(crate) fn h(n: u64) -> String {
    format!("0x{n:064x}")
}

pub(crate) fn header_line(n: u64) -> Value {
    json!({"number": n, "hash": h(n), "parentHash": h(n.saturating_sub(1)), "timestamp": 1_700_000_000 + n})
}

pub(crate) fn log_line(index: u64, address: &str, topics: &[&str]) -> Value {
    json!({"logIndex": index, "transactionIndex": 0, "address": address, "topics": topics,
           "data": "0x", "transactionHash": h(9_000 + index)})
}

fn lines(blocks: &[Value]) -> Vec<Vec<u8>> {
    blocks.iter().map(|b| b.to_string().into_bytes()).collect()
}

#[test]
fn filters_keep_eth_get_logs_semantics() {
    // [] asks nothing of the topics.
    let f = Filter::from_group(&group(&[A], json!([]))).unwrap();
    assert!(f.matches(A, &[]));
    assert_eq!(f.requests(10)[0].topic0, None);
    // [null] requires a first topic, any value: the portal is asked without
    // topic0, and the log without topics is dropped locally.
    let f = Filter::from_group(&group(&[A], json!([null]))).unwrap();
    assert_eq!(f.requests(10)[0].topic0, None);
    assert!(!f.matches(A, &[]));
    assert!(f.matches(A, &[T0.to_string()]));
    // A trailing null requires the position to exist.
    let f = Filter::from_group(&group(&[A], json!([T0, null]))).unwrap();
    assert!(!f.matches(A, &[T0.to_string()]));
    assert!(f.matches(A, &[T0.to_string(), T1.to_string()]));
    assert!(!f.matches(A, &[T1.to_string(), T0.to_string()]));
    // Alternatives at a position; case does not matter.
    let f = Filter::from_group(&group(&[A], json!([[T0, T1]]))).unwrap();
    assert!(f.matches(
        &A.to_uppercase().replace("0X", "0x"),
        &[T1.to_uppercase().replace("0X", "0x")]
    ));
    assert_eq!(f.requests(10)[0].topic0.as_ref().map(Vec::len), Some(2));
    // Another address never matches.
    assert!(!f.matches(B, &[T0.to_string()]));
    // Refused shapes.
    for topics in [
        json!([[]]),
        json!([T0, []]),
        json!([null, null, null, null, null]),
        json!("x"),
        json!([7]),
    ] {
        assert!(
            matches!(
                Filter::from_group(&group(&[A], topics.clone())),
                Err(PortalError::Unsupported(_))
            ),
            "{topics}"
        );
    }
    assert!(matches!(
        Filter::from_group(&group(&["0xnope"], json!([]))),
        Err(PortalError::Unsupported(_))
    ));
    // An empty address group asks nothing: never a request without addresses.
    let f = Filter::from_group(&group(&[], json!([T0]))).unwrap();
    assert!(f.requests(10).is_empty());
}

#[test]
fn packing_respects_every_limit_and_splitting_halves_the_batch() {
    let addresses: Vec<String> = (0..25_000u64).map(|i| format!("0x{i:040x}")).collect();
    let f = Filter::from_group(&LogGroup {
        addresses: addresses.clone(),
        topics: json!([T0]),
    })
    .unwrap();
    let requests = f.requests(MAX_LIST);
    assert_eq!(requests.len(), 3);
    let batches = pack(1, 2, requests);
    for b in &batches {
        let values: usize = b.iter().map(LogRequest::values).sum();
        assert!(values <= MAX_VALUES, "{values}");
        assert!(b.len() <= MAX_LOG_REQUESTS);
        assert!(query_body(1, 2, b).to_string().len() <= MAX_REQUEST_BYTES);
    }
    assert_eq!(batches.iter().map(Vec::len).sum::<usize>(), 3);
    // 1,500 one-address requests: no batch over 1,000 requests.
    let many: Vec<LogRequest> = (0..1_500u64)
        .map(|i| LogRequest {
            address: vec![format!("0x{i:040x}")],
            topic0: None,
            topic1: None,
            topic2: None,
            topic3: None,
        })
        .collect();
    assert!(
        pack(1, 2, many.clone())
            .iter()
            .all(|b| b.len() <= MAX_LOG_REQUESTS)
    );
    // Halving: split by requests first, then by the largest address or topic list.
    let (l, r) = split(&many[..4]).unwrap();
    assert_eq!((l.len(), r.len()), (2, 2));
    let one = &f.requests(4)[..1];
    let (l, r) = split(one).unwrap();
    assert_eq!((l[0].address.len(), r[0].address.len()), (2, 2));
    assert!(split(&many[..1]).is_none());
}

#[test]
fn bisection_preserves_wildcards_and_stops_at_singletons() {
    let request = LogRequest {
        address: vec!["a".into(), "b".into(), "c".into()],
        topic0: Some(vec![T0.into()]),
        topic1: None,
        topic2: Some(vec![T0.into(), T1.into()]),
        topic3: None,
    };
    let (left, right) = request.bisect().unwrap();
    assert_eq!(left.address, ["a"]);
    assert_eq!(right.address, ["b", "c"]);
    let (first, second) = left.bisect().unwrap();
    for (half, topic) in [(first, T0), (second, T1)] {
        assert_eq!(
            half,
            LogRequest {
                address: vec!["a".into()],
                topic2: Some(vec![topic.into()]),
                ..request.clone()
            }
        );
        assert!(half.bisect().is_none());
    }
    // Address and topic2 now both have two values.
    assert_eq!(right.bisect().unwrap().0.address, right.address);
}

#[test]
fn a_page_counts_only_when_complete_and_never_hides_a_conflict() {
    assert!(matches!(decode_page(&[], 1, 10), Err(PortalError::NoUpper)));
    let page = decode_page(
        &lines(&[
            json!({"header": header_line(3), "logs": [log_line(0, A, &[T0]), log_line(0, A, &[T0]), log_line(1, A, &[T0])]}),
            json!({"header": header_line(5), "logs": [log_line(0, A, &[T0]), log_line(0, B, &[T0])]}),
            json!({"header": header_line(8)}),
        ]),
        1,
        10,
    )
    .unwrap();
    assert_eq!(page.upper.number, 8, "the last line is the block covered");
    assert_eq!(page.headers.len(), 3);
    // An identical repeat is one log; two different logs at (5, 0) are a conflict.
    assert_eq!(
        page.logs
            .iter()
            .map(|l| (l.block, l.log_index))
            .collect::<Vec<_>>(),
        [(3, 0), (3, 1)]
    );
    assert_eq!(page.conflicts, [(5, 0)]);
    for bad in [
        vec![
            json!({"header": header_line(5)}),
            json!({"header": header_line(5)}),
        ],
        vec![json!({"header": header_line(11)})],
        vec![json!({"header": header_line(0)})],
        vec![json!({"header": {"number": 4, "hash": h(4)}})],
        vec![json!({"header": header_line(4), "logs": [{"logIndex": 0}]})],
        vec![json!({"header": header_line(4), "logs": [log_line(0, A, &[T0, T0, T0, T0, T0])]})],
        vec![json!({"header": header_line(4), "logs": {}})],
    ] {
        assert!(
            matches!(
                decode_page(&lines(&bad), 1, 10),
                Err(PortalError::Malformed(_))
            ),
            "{bad:?}"
        );
    }
    assert!(matches!(
        decode_page(&[b"{\"header\":".to_vec()], 1, 10),
        Err(PortalError::Malformed(_))
    ));
}

#[test]
fn origins_are_bare_and_secrets_never_print() {
    assert_eq!(
        parse_origin("https://portal.example/").unwrap(),
        "https://portal.example"
    );
    assert!(
        parse_origin("http://portal.example").is_err(),
        "https off loopback"
    );
    assert!(parse_origin("http://127.0.0.1:9").is_ok());
    for bad in [
        "https://portal.example/x",
        "https://u:p@portal.example",
        "https://portal.example?k=1",
        "ftp://x",
    ] {
        assert!(parse_origin(bad).is_err(), "{bad}");
    }
    let key = Secret::new("sk-example123").unwrap();
    assert_eq!(format!("{key:?}"), "<redacted>");
    let reader =
        PortalReader::new("https://portal.example", "polygon-mainnet", Some(key), 1.0).unwrap();
    assert!(!format!("{reader:?}").contains("sk-example123"));
    assert!(PortalReader::new("https://portal.example", "base-mainnet", None, 1.0).is_err());
    assert!(Secret::new("  ").is_none());
}

#[test]
fn readers_of_one_origin_and_credential_share_their_limiter() {
    let key = Secret::new("sk-example-shared").unwrap();
    let a = OriginLimiter::shared("https://shared.example", Some(&key), 1.0);
    let b = OriginLimiter::shared("https://shared.example", Some(&key), 5.0);
    let other = OriginLimiter::shared("https://shared.example", None, 1.0);
    assert!(Arc::ptr_eq(&a, &b));
    assert!(!Arc::ptr_eq(&a, &other));
    a.cool(Some(Duration::from_secs(1)));
    let until = b.state.lock().unwrap().cooldown_until.unwrap();
    assert!(
        until >= Instant::now() + Duration::from_secs(9),
        "at least the minimum cooldown"
    );
    // A shorter hold never shortens a longer one.
    a.cool(Some(Duration::from_secs(60)));
    let long = b.state.lock().unwrap().cooldown_until.unwrap();
    assert!(long >= until + Duration::from_secs(40));
    b.cool(None);
    assert_eq!(
        b.state.lock().unwrap().cooldown_until.unwrap(),
        long,
        "unchanged"
    );
}

/// A portal's `Retry-After` bounds no hold of ours: the largest one panics
/// nothing and holds at most five minutes.
#[test]
fn a_huge_retry_after_holds_at_most_the_cap() {
    let l = OriginLimiter::new(1.0);
    l.cool(Some(Duration::from_secs(u64::MAX)));
    let until = l.state.lock().unwrap().cooldown_until.unwrap();
    assert!(until <= Instant::now() + MAX_COOLDOWN);
    assert!(until >= Instant::now() + MAX_COOLDOWN - Duration::from_secs(5));
    l.cool(Some(Duration::from_secs(1_000_000_000)));
    let again = l.state.lock().unwrap().cooldown_until.unwrap();
    assert!(again >= until && again <= Instant::now() + MAX_COOLDOWN);
}

/// The rate has a floor and the bucket one token: a burst of one. Refill
/// and sleep share Tokio's clock: at 5 a second the second send is still
/// waiting just before 200 ms and goes at 200 ms.
#[tokio::test(start_paused = true)]
async fn the_rate_has_a_floor_and_a_burst_of_one() {
    let l = OriginLimiter::new(1e-20);
    assert_eq!(l.rate, MIN_RATE);
    let l = Arc::new(OriginLimiter::new(5.0));
    l.acquire().await;
    let second = tokio::spawn({
        let l = l.clone();
        async move { l.acquire().await }
    });
    tokio::time::advance(Duration::from_millis(199)).await;
    tokio::task::yield_now().await;
    assert!(
        !second.is_finished(),
        "one token, not five: still waiting at 199 ms"
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    tokio::time::timeout(Duration::from_millis(1), second)
        .await
        .expect("goes at 200 ms")
        .unwrap();
}

/// The line cap is the block span, never past the absolute cap, and the
/// widest range computes without overflow.
#[test]
fn the_line_cap_is_the_span_within_an_absolute_bound() {
    assert_eq!(line_cap(5, 5, 10), 1);
    assert_eq!(line_cap(1, 100, 10), 10);
    assert_eq!(line_cap(1, 4, 10), 4);
    assert_eq!(line_cap(0, u64::MAX, MAX_PAGE_LINES), MAX_PAGE_LINES);
    assert_eq!(line_cap(0, u64::MAX, usize::MAX), usize::MAX);
    assert_eq!(line_cap(10, 5, 10), 1);
}

/// One request a fake portal received.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub(crate) head: String,
    pub(crate) body: String,
}

/// A loopback server answering each request with the next canned raw
/// response, recording what it received.
pub(crate) async fn fake(responses: Vec<String>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        for response in responses {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let head_end = loop {
                let n = sock.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i + 4);
                }
            };
            let Some(head_end) = head_end else { continue };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            while buf.len() < head_end + len {
                let n = sock.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
            log.lock().unwrap().push(Seen { head, body });
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), seen)
}

pub(crate) fn ok_ndjson(blocks: &[Value]) -> String {
    let body: String = blocks.iter().map(|b| format!("{b}\n")).collect();
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

pub(crate) fn status(code: u16, extra: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn the_reader_speaks_the_protocol_and_counts_every_send() {
    let (origin, seen) = fake(vec![
        status(200, "", &json!({"number": 50, "hash": h(50)}).to_string()),
        status(200, "", &json!({"number": 40, "hash": h(40)}).to_string()),
        status(404, "", "{\"error\":\"not found\"}"),
        ok_ndjson(&[
            json!({"header": header_line(12), "logs": [log_line(3, A, &[T0])]}),
            json!({"header": header_line(20)}),
        ]),
        status(204, "x-sqd-finalized-head-number: 40\r\n", ""),
        ok_ndjson(&[]),
        ok_ndjson(&[json!({"header": header_line(7)})]),
        status(429, "retry-after: 1\r\n", "{\"error\":\"slow down\"}"),
    ])
    .await;
    let key = Secret::new("sk-example-proto").unwrap();
    let r = PortalReader::new(&origin, "polygon-mainnet", Some(key), 100.0).unwrap();
    assert_eq!(
        r.latest().await.unwrap(),
        Head {
            number: 50,
            hash: h(50)
        }
    );
    assert_eq!(r.finalized().await.unwrap().number, 40);
    assert_eq!(
        r.advertised_start().await.unwrap(),
        None,
        "chain-lake publishes no metadata"
    );
    let f = Filter::from_group(&group(&[A], json!([T0]))).unwrap();
    let page = r.page(10, 30, &f.requests(MAX_LIST), false).await.unwrap();
    assert_eq!(
        (page.upper.number, page.logs.len()),
        (20, 1),
        "an early end at 20"
    );
    assert!(matches!(
        r.page(41, 60, &f.requests(MAX_LIST), false).await,
        Err(PortalError::AboveHead {
            finalized: Some(40)
        })
    ));
    assert!(matches!(
        r.page(10, 30, &f.requests(MAX_LIST), true).await,
        Err(PortalError::NoUpper)
    ));
    assert_eq!(r.header(7).await.unwrap().number, 7);
    assert!(matches!(
        r.header(8).await,
        Err(PortalError::Unavailable { status: 429, .. })
    ));
    assert_eq!(
        r.sends(),
        SendCounts {
            admission: 3,
            pages: 2,
            retries: 1,
            headers: 2
        },
        "refused sends count too"
    );
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen[0]
            .head
            .starts_with("GET /datasets/polygon-mainnet/head ")
    );
    assert!(
        seen[3]
            .head
            .starts_with("POST /datasets/polygon-mainnet/finalized-stream ")
    );
    assert!(seen.iter().all(|s| {
        s.head
            .to_ascii_lowercase()
            .contains("x-api-key: sk-example-proto")
    }));
    let q: Value = serde_json::from_str(&seen[3].body).unwrap();
    assert_eq!(
        (q["fromBlock"].as_u64(), q["toBlock"].as_u64()),
        (Some(10), Some(30))
    );
    assert_eq!(q["logs"][0]["address"], json!([A]));
    assert_eq!(q["logs"][0]["topic0"], json!([T0]));
    assert!(q["logs"][0].get("topic1").is_none());
}

#[tokio::test]
async fn a_cut_body_never_counts_and_a_redirect_is_never_followed() {
    let (elsewhere, elsewhere_seen) =
        fake(vec![ok_ndjson(&[json!({"header": header_line(5)})])]).await;
    let line = format!("{}\n", json!({"header": header_line(5)}));
    let cut = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{line}{{\"header\":",
        line.len() + 500
    );
    let (origin, _) = fake(vec![
        cut,
        status(
            302,
            &format!("location: {elsewhere}/datasets/polygon-mainnet/finalized-stream\r\n"),
            "",
        ),
        status(
            413,
            "",
            "{\"error\":\"the request body is larger than 1048576 bytes\"}",
        ),
    ])
    .await;
    let r = PortalReader::new(
        &origin,
        "polygon-mainnet",
        Secret::new("sk-example-redirect"),
        100.0,
    )
    .unwrap();
    assert!(matches!(
        r.page(1, 9, &[], false).await,
        Err(PortalError::Truncated)
    ));
    assert!(matches!(
        r.page(1, 9, &[], false).await,
        Err(PortalError::Unavailable { status: 302, .. })
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        elsewhere_seen.lock().unwrap().is_empty(),
        "the credential never left its origin"
    );
    let err = r.page(1, 9, &[], false).await.unwrap_err();
    assert!(err.is_size_rejection(), "{err}");
}

#[tokio::test]
async fn metadata_bounds_the_dataset_only() {
    let (origin, _) = fake(vec![
        status(
            200,
            "",
            &json!({"dataset": "ethereum-mainnet", "start_block": 0, "real_time": true})
                .to_string(),
        ),
        status(200, "", &json!({"dataset": "ethereum-mainnet"}).to_string()),
    ])
    .await;
    let r = PortalReader::new(&origin, "ethereum-mainnet", None, 100.0).unwrap();
    assert_eq!(r.advertised_start().await.unwrap(), Some(0));
    assert_eq!(r.advertised_start().await.unwrap(), None);
}

/// What a portal says back never reaches an error: an upstream echoing the
/// credential in a rejection or in a malformed answer prints nothing of it.
#[tokio::test]
async fn portal_text_never_reaches_an_error() {
    let (origin, _) = fake(vec![
        status(
            400,
            "",
            "{\"error\":\"bad query from sk-example-echo: lists at most 10000 values\"}",
        ),
        status(200, "", "{\"number\":\"sk-example-echo\",\"hash\":\"x\"}"),
        ok_ndjson(&[json!({"header": header_line(5), "logs": "sk-example-echo"})]),
    ])
    .await;
    let r = PortalReader::new(
        &origin,
        "polygon-mainnet",
        Secret::new("sk-example-echo"),
        100.0,
    )
    .unwrap();
    let rejected = r.page(1, 9, &[], false).await.unwrap_err();
    assert!(
        rejected.is_size_rejection(),
        "still classified as a size limit"
    );
    let malformed = r.latest().await.unwrap_err();
    let lines = r.page(1, 9, &[], false).await.unwrap_err();
    for e in [rejected, malformed, lines] {
        let text = format!("{e} {e:?}");
        assert!(!text.contains("sk-example-echo"), "{text}");
    }
}

/// A page holds at most one line a block: a body of more lines is refused
/// before it is decoded.
#[tokio::test]
async fn a_page_of_more_lines_than_blocks_is_refused() {
    let (origin, _) = fake(vec![ok_ndjson(&[
        json!({"header": header_line(1)}),
        json!({"header": header_line(2)}),
        json!({"header": header_line(2)}),
    ])])
    .await;
    let r = PortalReader::new(&origin, "polygon-mainnet", None, 100.0).unwrap();
    assert!(matches!(
        r.page(1, 2, &[], false).await,
        Err(PortalError::TooLarge("lines"))
    ));
}

/// However wide the range, a page holds at most the absolute line cap.
#[tokio::test]
async fn a_wide_page_is_held_to_the_absolute_line_cap() {
    let (origin, _) = fake(vec![ok_ndjson(&[
        json!({"header": header_line(1)}),
        json!({"header": header_line(2)}),
        json!({"header": header_line(3)}),
    ])])
    .await;
    let r = PortalReader::new(&origin, "polygon-mainnet", None, 100.0)
        .unwrap()
        .with_line_cap(2);
    assert!(matches!(
        r.page(1, 1_000_000, &[], false).await,
        Err(PortalError::TooLarge("lines"))
    ));
}

#[test]
fn a_coverage_answer_is_decoded_or_refused_whole() {
    let ok = json!({"schemaVersion": 1, "dataset": "polygon-mainnet", "chainId": 137,
        "coverageRevision": "AB".repeat(32), "finalized": {"number": 150, "hash": h(150)},
        "contracts": [{"address": "0x00000000000000000000000000000000000000A1", "from": 7}]});
    let c = decode_coverage(&ok).unwrap();
    assert_eq!(
        (c.dataset.as_str(), c.chain_id, c.revision.as_str()),
        ("polygon-mainnet", 137, "ab".repeat(32).as_str())
    );
    assert_eq!(
        c.finalized,
        Some(Head {
            number: 150,
            hash: h(150)
        })
    );
    assert_eq!(c.from.get(A), Some(&7), "addresses are kept lowercase");
    let mut none = ok.clone();
    none["finalized"] = Value::Null;
    assert_eq!(decode_coverage(&none).unwrap().finalized, None);
    for (key, bad) in [
        ("schemaVersion", json!(2)),
        ("coverageRevision", json!("not-a-digest")),
        ("chainId", json!("137")),
        ("finalized", json!({"number": 150})),
        (
            "contracts",
            json!([{"address": A, "from": 1}, {"address": A, "from": 2}]),
        ),
        ("contracts", json!([{"address": "0xnope", "from": 1}])),
    ] {
        let mut v = ok.clone();
        v[key] = bad;
        assert!(
            matches!(decode_coverage(&v), Err(PortalError::Malformed(_))),
            "{key}"
        );
    }
}

#[tokio::test]
async fn a_page_names_its_revision_only_when_it_is_a_digest() {
    let page = |revision: &str| {
        let body = format!("{}\n", json!({"header": header_line(10)}));
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\n{REVISION_HEADER}: {revision}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let (origin, _) = fake(vec![page(&"CD".repeat(32)), page("abc")]).await;
    let r = PortalReader::new(&origin, "polygon-mainnet", None, 100.0).unwrap();
    let named = r.page(10, 10, &[], false).await.unwrap();
    assert_eq!(named.revision, Some("cd".repeat(32)));
    let unnamed = r.page(10, 10, &[], false).await.unwrap();
    assert_eq!(unnamed.revision, None);
}
