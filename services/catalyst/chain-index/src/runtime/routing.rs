//! Combine compatible log filters and restore each member's input in source
//! order. Pass the same ordered filters to [`union`] and [`route`].

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};

use crate::logs::LogGroup;
use crate::rpc::RpcLog;

/// The first topics a filter takes: `None` when it takes any.
type TopicSet = Option<BTreeSet<String>>;

/// The first topics of `group`, when its `topics` constrain the first
/// position only, with a string or a non-empty list of strings; `None` when
/// it has no positions at all (any log, one without topics too). `Err` for
/// anything else, an open first position (`null`, an empty list) included:
/// it requires a first topic of any value, which a shared read does not tell
/// apart, so such a member walks alone.
fn first_topics(group: &LogGroup) -> Result<TopicSet, ()> {
    let topics = match &group.topics {
        Value::Null => return Ok(None),
        Value::Array(topics) => topics,
        _ => return Err(()),
    };
    match topics.as_slice() {
        [] => Ok(None),
        [Value::String(t)] => Ok(Some(BTreeSet::from([t.to_ascii_lowercase()]))),
        [Value::Array(list)] if list.is_empty() => Err(()),
        [Value::Array(list)] => list
            .iter()
            .map(|t| t.as_str().map(str::to_ascii_lowercase).ok_or(()))
            .collect::<Result<BTreeSet<_>, _>>()
            .map(Some),
        _ => Err(()),
    }
}

/// One member's filters, by lowercased address: the first topics each takes.
pub struct Filter(HashMap<String, TopicSet>);

/// The source must evaluate this filter separately to preserve its semantics.
#[derive(Debug, thiserror::Error)]
#[error("log filter requires a solo walk")]
pub struct RequiresSolo;

/// `groups` as a filter, or `Err` when one takes more than first topics.
pub fn filter_of(groups: &[LogGroup]) -> Result<Filter, RequiresSolo> {
    let mut filter: HashMap<String, TopicSet> = HashMap::new();
    for group in groups {
        let topics = first_topics(group).map_err(|_| RequiresSolo)?;
        for address in &group.addresses {
            let entry = filter
                .entry(address.to_ascii_lowercase())
                .or_insert_with(|| Some(BTreeSet::new()));
            *entry = match (entry.take(), &topics) {
                (None, _) | (_, None) => None,
                (Some(mut have), Some(more)) => {
                    have.extend(more.iter().cloned());
                    Some(have)
                }
            };
        }
    }
    Ok(Filter(filter))
}

/// Most endpoint strings are already lowercase. Normalize each key at most
/// once while preserving the original log for the projection decoders.
fn normalized(value: &str) -> std::borrow::Cow<'_, str> {
    if value.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(value.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(value)
    }
}

fn takes(filter: &Filter, address: &str, topic: Option<&str>) -> bool {
    match filter.0.get(address) {
        None => false,
        Some(None) => true,
        Some(Some(topics)) => topic.is_some_and(|t| topics.contains(t)),
    }
}

/// Route in input order. Keep a single payload until a member needs its
/// contiguous slice. The last recipient takes ownership, earlier ones copy
/// only the logs they share. Member commits stay sequential.
pub fn route(logs: Vec<RpcLog>, filters: &[&Filter]) -> impl Iterator<Item = Vec<RpcLog>> + use<> {
    let mut routes = vec![Vec::new(); filters.len()];
    let mut remaining = Vec::with_capacity(logs.len());
    for log in logs {
        let address = normalized(&log.address);
        let topic = log.topics.first().map(|t| normalized(t));
        let mut count = 0usize;
        for (filter, indices) in filters.iter().zip(&mut routes) {
            if takes(filter, &address, topic.as_deref()) {
                indices.push(remaining.len());
                count += 1;
            }
        }
        if count != 0 {
            remaining.push((Some(log), count));
        }
    }
    routes.into_iter().map(move |indices| {
        indices
            .into_iter()
            .map(|i| {
                let (payload, count) = &mut remaining[i];
                *count -= 1;
                if *count == 0 {
                    payload.take().expect("last recipient")
                } else {
                    payload.as_ref().expect("shared payload").clone()
                }
            })
            .collect()
    })
}

/// One read for all of `filters`: every address once, with the union of the
/// first topics the members take on it, addresses grouped by that union.
pub fn union(filters: &[&Filter]) -> Vec<LogGroup> {
    let mut by_address: BTreeMap<String, TopicSet> = BTreeMap::new();
    for filter in filters {
        for (address, topics) in filter.0.iter() {
            let entry = by_address
                .entry(address.clone())
                .or_insert_with(|| Some(BTreeSet::new()));
            *entry = match (entry.take(), topics) {
                (None, _) | (_, None) => None,
                (Some(mut have), Some(more)) => {
                    have.extend(more.iter().cloned());
                    Some(have)
                }
            };
        }
    }
    let mut by_topics: BTreeMap<Option<Vec<String>>, Vec<String>> = BTreeMap::new();
    for (address, topics) in by_address {
        by_topics
            .entry(topics.map(|t| t.into_iter().collect()))
            .or_default()
            .push(address);
    }
    by_topics
        .into_iter()
        .map(|(topics, addresses)| LogGroup {
            addresses,
            topics: match topics {
                None => json!([]),
                Some(topics) => json!([topics]),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(address: &str, topic0: &str, n: u64) -> RpcLog {
        RpcLog {
            address: address.to_string(),
            topics: vec![topic0.to_string()],
            data: "0x".into(),
            block_number: format!("0x{n:x}"),
            log_index: "0x0".into(),
            block_timestamp: None,
            block_hash: None,
            transaction_hash: None,
        }
    }

    fn group(addresses: &[&str], topics: Value) -> LogGroup {
        LogGroup {
            addresses: addresses.iter().map(|a| a.to_string()).collect(),
            topics,
        }
    }

    /// The reference: what `eth_getLogs` with `groups` returns, read off the
    /// filter's definition (an address of a group, compared without case;
    /// its first topic one the group lists, any when it lists none).
    fn reference(groups: &[LogGroup], log: &RpcLog) -> bool {
        groups.iter().any(|g| {
            let address = g
                .addresses
                .iter()
                .any(|a| a.eq_ignore_ascii_case(&log.address));
            // As Geth reads it: no positions take any log, one without
            // topics too; a first position requires a first topic.
            let positions = g.topics.as_array().unwrap();
            let topic = positions.is_empty()
                || log.topics.first().is_some_and(|t0| match &positions[0] {
                    Value::String(t) => t0.eq_ignore_ascii_case(t),
                    Value::Array(list) => list
                        .iter()
                        .any(|t| t0.eq_ignore_ascii_case(t.as_str().unwrap())),
                    _ => unreachable!("filters a shared read takes"),
                });
            address && topic
        })
    }

    #[test]
    fn the_shared_read_and_its_split_give_each_projection_what_its_own_filter_takes() {
        let (a, b, c) = (
            "0x00000000000000000000000000000000000000aa",
            "0x00000000000000000000000000000000000000bb",
            "0x00000000000000000000000000000000000000cc",
        );
        let (t1, t2, t3) = ("0xt1", "0xt2", "0xt3");
        // One projection reads a and b for t1 or t2 (a list) and c for t3
        // (a string); the other reads b (in other case) for t2 and c for
        // any topic.
        let first = vec![group(&[a, b], json!([[t1, t2]])), group(&[c], json!([t3]))];
        let second = vec![
            group(
                &[&b.to_ascii_uppercase().replace("0X", "0x")],
                json!([[t2]]),
            ),
            group(&[c], json!([])),
        ];
        let logs = [
            log(a, t1, 1),
            log(a, t3, 2), // the right address with a topic no one asks there
            log(b, t2, 3), // a log both projections take
            log(&b.to_ascii_uppercase().replace("0X", "0x"), t1, 4),
            log(c, t3, 5),
            log(c, "0xt9", 6), // the second takes any topic on c
            RpcLog {
                topics: vec![],
                ..log(c, "-", 8) // no topics: only the one with no positions takes it
            },
            log("0x00000000000000000000000000000000000000dd", t1, 7),
        ];
        let (f1, f2) = (filter_of(&first).unwrap(), filter_of(&second).unwrap());
        let shared = union(&[&f1, &f2]);
        // Every address once across the shared read's groups.
        let mut seen: Vec<&String> = shared.iter().flat_map(|g| &g.addresses).collect();
        let total = seen.len();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), total, "{shared:?}");
        // What the shared read returns, as the endpoint answers it.
        let read: Vec<_> = logs
            .iter()
            .filter(|l| reference(&shared, l))
            .cloned()
            .collect();
        let mut shares = route(read, &[&f1, &f2]);
        for groups in [&first, &second] {
            let split = shares.next().unwrap();
            let key = |l: &RpcLog| (l.block_number.clone(), l.address.clone(), l.topics.clone());
            assert_eq!(
                split.iter().map(key).collect::<Vec<_>>(),
                logs.iter()
                    .filter(|l| reference(groups, l))
                    .map(key)
                    .collect::<Vec<_>>(),
                "{groups:?}"
            );
        }
        assert!(shares.next().is_none());
    }

    #[test]
    fn each_routed_log_moves_to_its_last_recipient() {
        let only_a = filter_of(&[group(&["0xaa"], json!([["0xt1"]]))]).unwrap();
        let both = filter_of(&[group(&["0xaa", "0xbb"], json!([]))]).unwrap();
        let input = vec![
            log("0xAA", "0xT1", 1),
            log("0xcc", "0xt1", 2), // No recipient, between two routed payloads.
            log("0xbb", "0xt2", 3),
        ];
        let pointers = [input[0].address.as_ptr(), input[2].address.as_ptr()];
        let mut shares = route(input, &[&only_a, &only_a, &both]);
        for _ in 0..2 {
            let copy = shares.next().unwrap();
            assert_eq!(copy.len(), 1);
            assert_eq!(copy[0].address, "0xAA");
            assert_ne!(copy[0].address.as_ptr(), pointers[0]);
        }
        let last = shares.next().unwrap();
        assert_eq!(
            last.iter().map(|l| l.address.as_ptr()).collect::<Vec<_>>(),
            pointers
        );
        assert!(shares.next().is_none());
    }

    #[test]
    fn filters_beyond_the_first_topic_walk_alone() {
        assert!(filter_of(&[group(&["0xaa"], json!(["0xt1", "0xt2"]))]).is_err());
        assert!(filter_of(&[group(&["0xaa"], json!([["0xt1"], null, ["0xt2"]]))]).is_err());
        assert!(filter_of(&[group(&["0xaa"], json!([[1]]))]).is_err());
        // An open first position requires a first topic of any value, which
        // a shared read does not tell apart from no positions: alone.
        assert!(filter_of(&[group(&["0xaa"], json!([null]))]).is_err());
        assert!(filter_of(&[group(&["0xaa"], json!([[]]))]).is_err());
        // No positions take any log, one without topics too.
        let any = filter_of(&[group(&["0xaa"], json!([]))]).unwrap();
        let bare = RpcLog {
            topics: vec![],
            ..log("0xaa", "-", 1)
        };
        assert!(takes(&any, &bare.address, None));
        let first = filter_of(&[group(&["0xaa"], json!([["0xt1"]]))]).unwrap();
        assert!(
            !takes(&first, &bare.address, None),
            "a first topic is required"
        );
    }
}
