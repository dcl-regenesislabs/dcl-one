//! Query time ranges: `from`/`to` as ISO-8601 with an offset or epoch milliseconds, `to`
//! capped at now, a range longer than the retention refused, and `from` clamped to the
//! retention start, so no query reads past what the store keeps.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};

use crate::error::ApiError;

/// How long the store keeps logs and metrics (its TTL).
pub const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A resolved range, in epoch milliseconds, `from <= to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub from_ms: i64,
    pub to_ms: i64,
}

impl Range {
    pub fn from_ns(&self) -> i64 {
        self.from_ms.saturating_mul(1_000_000)
    }

    pub fn to_ns(&self) -> i64 {
        self.to_ms.saturating_mul(1_000_000)
    }

    pub fn from_iso(&self) -> String {
        iso_ms(self.from_ms)
    }

    pub fn to_iso(&self) -> String {
        iso_ms(self.to_ms)
    }
}

fn duration_ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// The retention start at `now_ms`.
pub fn retention_start_ms(now_ms: i64) -> i64 {
    now_ms.saturating_sub(duration_ms(RETENTION))
}

/// `2026-10-12T14:13:02.166Z`.
pub fn iso_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `now`, 13-digit epoch milliseconds or RFC 3339 with an offset.
pub fn parse_time(raw: &str, name: &str, now_ms: i64) -> Result<i64, ApiError> {
    let value = raw.trim();
    if value == "now" {
        return Ok(now_ms);
    }
    if value.len() == 13 && value.bytes().all(|b| b.is_ascii_digit()) {
        return value
            .parse()
            .map_err(|_| ApiError::bad_request(format!("Invalid {name}")));
    }
    DateTime::parse_from_rfc3339(value)
        .map(|t| t.timestamp_millis())
        .map_err(|_| {
            ApiError::bad_request(format!(
                "Invalid {name} \"{}\"; use ISO-8601 with an offset or epoch milliseconds",
                value.chars().take(64).collect::<String>()
            ))
        })
}

/// The range of a query: `to` defaults to now and is capped at it, `from` defaults to
/// `default_span` before `to`. A `from` after `to`, or a range longer than the retention, is
/// refused; `from` is then clamped to the retention start (a range wholly before it is empty).
pub fn resolve(
    from: Option<&str>,
    to: Option<&str>,
    default_span: Duration,
    now_ms: i64,
) -> Result<Range, ApiError> {
    let to_ms = match to {
        Some(raw) => parse_time(raw, "to", now_ms)?.min(now_ms),
        None => now_ms,
    };
    let from_ms = match from {
        Some(raw) => parse_time(raw, "from", now_ms)?,
        None => to_ms.saturating_sub(duration_ms(default_span)),
    };
    if from_ms > to_ms {
        return Err(ApiError::bad_request("from is after to"));
    }
    if to_ms - from_ms > duration_ms(RETENTION) {
        return Err(ApiError::bad_request(
            "The range is longer than the 7-day retention; narrow from/to",
        ));
    }
    let start = retention_start_ms(now_ms);
    let from_ms = from_ms.max(start);
    Ok(Range {
        from_ms: from_ms.min(to_ms.max(start)),
        to_ms: to_ms.max(start),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_790_000_000_000;
    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn defaults_and_formats() {
        let r = resolve(None, None, HOUR, NOW).unwrap();
        assert_eq!((r.from_ms, r.to_ms), (NOW - 3_600_000, NOW));
        let r = resolve(Some(&iso_ms(NOW - 1000)), Some("now"), HOUR, NOW).unwrap();
        assert_eq!(r.from_ms, NOW - 1000);
        let r = resolve(Some("1789990000000"), None, HOUR, NOW);
        assert_eq!(r.unwrap().from_ms, 1_789_990_000_000);
        assert_eq!(
            parse_time("2026-10-01T09:00:00-03:00", "to", NOW).unwrap(),
            parse_time("2026-10-01T12:00:00Z", "to", NOW).unwrap()
        );
    }

    #[test]
    fn ranges_stay_inside_retention() {
        let week = duration_ms(RETENTION);
        assert!(resolve(Some(&(NOW - week - 1).to_string()), None, HOUR, NOW).is_err());
        let r = resolve(
            Some(&(NOW - week - 10_000).to_string()),
            Some(&(NOW - 3_600_000).to_string()),
            HOUR,
            NOW,
        )
        .unwrap();
        assert_eq!(r.from_ms, NOW - week);
        let future = resolve(None, Some(&(NOW + 60_000).to_string()), HOUR, NOW).unwrap();
        assert_eq!(future.to_ms, NOW);
        let old = resolve(
            Some(&(NOW - 2 * week).to_string()),
            Some(&(NOW - 2 * week + 1000).to_string()),
            HOUR,
            NOW,
        )
        .unwrap();
        assert_eq!((old.from_ms, old.to_ms), (NOW - week, NOW - week));
        assert!(resolve(Some("now"), Some("1789990000000"), HOUR, NOW).is_err());
        assert!(resolve(Some("2026-10-01T12:00:00"), None, HOUR, NOW).is_err());
        assert!(resolve(Some("yesterday"), None, HOUR, NOW).is_err());
    }
}
