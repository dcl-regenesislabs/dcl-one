//! Opaque positions: the search `cursor` and the tail's event id (`Last-Event-ID`). They carry
//! only a position in the store's order, never a source or a scene: every query binds the
//! deployment's scene source and the scene key from the authenticated metadata, so a forged
//! cursor can move inside that scene and nowhere else.
//! Both are derived from stored columns, so any replica resumes from any other's.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use uuid::Uuid;

/// A row's place in the search order `(Timestamp, Seq, EventId)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchCursor {
    pub ts_ns: i64,
    pub seq: u64,
    pub event_id: Uuid,
}

/// A row's place in the tail order `(InsertedAt, Timestamp, Seq, EventId)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TailPosition {
    pub inserted_ms: i64,
    pub ts_ns: i64,
    pub seq: u64,
    pub event_id: Uuid,
}

impl TailPosition {
    /// Before every row inserted after `inserted_ms` and after every row inserted at or before.
    pub fn after_inserted(inserted_ms: i64) -> Self {
        Self {
            inserted_ms,
            ts_ns: i64::MAX,
            seq: u64::MAX,
            event_id: Uuid::max(),
        }
    }
}

const SEARCH: &str = "s1";
const TAIL: &str = "t1";
/// Longer than any token this module writes.
const MAX_TOKEN: usize = 160;

fn encode(fields: &[String]) -> String {
    URL_SAFE_NO_PAD.encode(fields.join(":"))
}

fn decode(token: &str, version: &str, count: usize) -> Option<Vec<String>> {
    if token.is_empty() || token.len() > MAX_TOKEN {
        return None;
    }
    let raw = String::from_utf8(URL_SAFE_NO_PAD.decode(token).ok()?).ok()?;
    let fields: Vec<String> = raw.split(':').map(str::to_owned).collect();
    (fields.len() == count + 1 && fields[0] == version).then(|| fields[1..].to_vec())
}

fn digits<T: std::str::FromStr>(raw: &str) -> Option<T> {
    let body = raw.strip_prefix('-').unwrap_or(raw);
    (!body.is_empty() && body.bytes().all(|b| b.is_ascii_digit()))
        .then(|| raw.parse().ok())
        .flatten()
}

impl SearchCursor {
    pub fn encode(&self) -> String {
        encode(&[
            SEARCH.into(),
            self.ts_ns.to_string(),
            self.seq.to_string(),
            self.event_id.to_string(),
        ])
    }

    pub fn decode(token: &str) -> Option<Self> {
        let f = decode(token, SEARCH, 3)?;
        Some(Self {
            ts_ns: digits(&f[0])?,
            seq: digits(&f[1])?,
            event_id: Uuid::try_parse(&f[2]).ok()?,
        })
    }
}

impl TailPosition {
    pub fn encode(&self) -> String {
        encode(&[
            TAIL.into(),
            self.inserted_ms.to_string(),
            self.ts_ns.to_string(),
            self.seq.to_string(),
            self.event_id.to_string(),
        ])
    }

    pub fn decode(token: &str) -> Option<Self> {
        let f = decode(token.trim(), TAIL, 4)?;
        Some(Self {
            inserted_ms: digits(&f[0])?,
            ts_ns: digits(&f[1])?,
            seq: digits(&f[2])?,
            event_id: Uuid::try_parse(&f[3]).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_round_trip_and_never_cross() {
        let search = SearchCursor {
            ts_ns: 1_790_000_000_123_456_789,
            seq: 42,
            event_id: Uuid::from_u128(7),
        };
        assert_eq!(SearchCursor::decode(&search.encode()), Some(search));
        assert_eq!(TailPosition::decode(&search.encode()), None);
        let tail = TailPosition {
            inserted_ms: 1_790_000_000_123,
            ts_ns: 1,
            seq: 0,
            event_id: Uuid::nil(),
        };
        assert_eq!(TailPosition::decode(&tail.encode()), Some(tail));
        assert_eq!(SearchCursor::decode(&tail.encode()), None);
        let start = TailPosition::after_inserted(5);
        assert_eq!(TailPosition::decode(&start.encode()), Some(start));
    }

    #[test]
    fn anything_else_is_refused() {
        for bad in [
            "",
            "not base64!",
            &URL_SAFE_NO_PAD.encode("s1:1:2"),
            &URL_SAFE_NO_PAD.encode("s1:1:2:3:4"),
            &URL_SAFE_NO_PAD.encode("s1:+1:2:00000000-0000-0000-0000-000000000000"),
            &URL_SAFE_NO_PAD.encode("s1:1:-2:00000000-0000-0000-0000-000000000000"),
            &URL_SAFE_NO_PAD.encode("s1:1:2:x' OR 1=1"),
            &"A".repeat(400),
        ] {
            assert_eq!(SearchCursor::decode(bad), None, "{bad}");
        }
    }
}
