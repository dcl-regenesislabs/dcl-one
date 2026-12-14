//! The relay's per-client fixed windows (`RATE_LIMIT_MAX_REQUESTS` per
//! `RATE_LIMIT_WINDOW_MS`), shared by all route mounts.
use crate::shared::limits::RateLimiter;
use axum::http::HeaderMap;
use parking_lot::Mutex;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) struct RequestLimiter {
    buckets: RateLimiter,
    window: Duration,
    // Serialize reading the window clock with charging its bucket. A request
    // delayed across a boundary must never charge an earlier window afterward.
    origin: Mutex<Instant>,
}

impl RequestLimiter {
    pub(super) fn new(max_requests: NonZeroU32, window: Duration) -> Self {
        let window = window.max(Duration::from_millis(1));
        Self {
            buckets: RateLimiter::new(max_requests.get(), window),
            window,
            origin: Mutex::new(Instant::now()),
        }
    }

    pub(super) fn check(&self, key: &str) -> Result<(), Duration> {
        self.check_with_clock(key, Instant::now)
    }

    fn check_with_clock(&self, key: &str, clock: impl FnOnce() -> Instant) -> Result<(), Duration> {
        let origin = self.origin.lock();
        let now = clock();
        let window_ms = self.window.as_millis();
        let elapsed_ms = now.saturating_duration_since(*origin).as_millis();
        let start_ms = u64::try_from(elapsed_ms / window_ms * window_ms).unwrap_or(u64::MAX);
        let start = *origin + Duration::from_millis(start_ms);
        // Quantizing the bucket's clock prevents partial refill inside a window;
        // the shared limiter retains its bounded exact and overflow storage.
        self.buckets
            .take_at(key, 1, start)
            .map_err(|_| (start + self.window).saturating_duration_since(now))
    }
}

static UNTRUSTED_PROXY_WARNED: AtomicBool = AtomicBool::new(false);

/// The client a relay request is charged to, IPv6 by its /64, when its
/// address names one client: a trusted proxy's public `X-Real-IP` or a public
/// peer. An untrusted private peer (most likely a gateway missing from
/// `HTTP_TRUSTED_PROXY_CIDRS`) or a forwarded private address would put every
/// caller in one bucket, so such a request is not burst-limited; the wallet
/// quota still applies.
pub(super) fn client_source(
    headers: &HeaderMap,
    peer: Option<std::net::SocketAddr>,
    trusted_proxies: &[ipnet::IpNet],
) -> Option<String> {
    client_source_with(headers, peer, trusted_proxies, &UNTRUSTED_PROXY_WARNED)
}

fn client_source_with(
    headers: &HeaderMap,
    peer: Option<std::net::SocketAddr>,
    trusted_proxies: &[ipnet::IpNet],
    warned: &AtomicBool,
) -> Option<String> {
    use crate::shared::client_ip::{distinct_client_ip, is_internal, source_key};
    let source = distinct_client_ip(headers, peer, trusted_proxies)
        .filter(|ip| !ip.parse::<std::net::IpAddr>().is_ok_and(is_internal));
    if source.is_none() && !warned.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "transaction relay: no distinct public client address is available; the per-client \
             burst limit is skipped, while the per-wallet quota still applies; check \
             HTTP_TRUSTED_PROXY_CIDRS and the proxy's X-Real-IP forwarding"
        );
    }
    source.map(|ip| source_key(&ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    fn limiter(max: u32, window: Duration) -> RequestLimiter {
        RequestLimiter::new(NonZeroU32::new(max).unwrap(), window)
    }

    #[test]
    fn thirty_requests_use_the_whole_window_without_partial_refills() {
        let limiter = limiter(30, MINUTE);
        let origin = *limiter.origin.lock();
        assert!(limiter.check_with_clock("client", || origin).is_ok());
        for _ in 0..29 {
            assert!(
                limiter
                    .check_with_clock("client", || origin + Duration::from_secs(59))
                    .is_ok()
            );
        }
        assert_eq!(
            limiter.check_with_clock("client", || origin + Duration::from_secs(59)),
            Err(Duration::from_secs(1))
        );
        assert!(
            limiter
                .check_with_clock("other", || origin + Duration::from_secs(59))
                .is_ok()
        );
        for _ in 0..30 {
            assert!(
                limiter
                    .check_with_clock("client", || origin + MINUTE)
                    .is_ok()
            );
        }
        assert_eq!(
            limiter.check_with_clock("client", || origin + MINUTE),
            Err(MINUTE)
        );
    }

    #[test]
    fn configured_windows_are_quantized_in_milliseconds() {
        let window = Duration::from_millis(1_500);
        let limiter = limiter(2, window);
        let origin = *limiter.origin.lock();
        let at = |ms| origin + Duration::from_millis(ms);
        assert!(limiter.check_with_clock("client", || at(0)).is_ok());
        assert!(limiter.check_with_clock("client", || at(1_000)).is_ok());
        assert_eq!(
            limiter.check_with_clock("client", || at(1_499)),
            Err(Duration::from_millis(1)),
            "no partial refill inside the window"
        );
        assert!(limiter.check_with_clock("client", || at(1_500)).is_ok());
        assert!(limiter.check_with_clock("client", || at(2_999)).is_ok());
        assert_eq!(
            limiter.check_with_clock("client", || at(2_999)),
            Err(Duration::from_millis(1))
        );
        assert!(limiter.check_with_clock("client", || at(3_000)).is_ok());
    }

    #[test]
    fn only_a_distinct_public_client_is_burst_limited() {
        let mut headers = HeaderMap::new();
        headers.insert("x-real-ip", "198.51.100.7".parse().unwrap());
        let peer = |s: &str| Some(s.parse::<std::net::SocketAddr>().unwrap());
        let warned = AtomicBool::new(false);
        let source = |headers: &HeaderMap, p, proxies: &[ipnet::IpNet]| {
            client_source_with(headers, p, proxies, &warned)
        };
        let proxies = ["10.0.0.0/8".parse().unwrap()];
        assert_eq!(
            source(&headers, peer("203.0.113.5:1"), &[]).as_deref(),
            Some("203.0.113.5"),
            "an untrusted public peer counts, never its header"
        );
        assert_eq!(
            source(&headers, peer("10.0.0.5:1"), &proxies).as_deref(),
            Some("198.51.100.7")
        );
        assert_eq!(
            source(&HeaderMap::new(), peer("10.0.0.5:1"), &[]),
            None,
            "an unlisted private peer names no client"
        );
        assert!(
            warned.load(Ordering::Relaxed),
            "a missing distinct address warns even without X-Real-IP"
        );
        assert_eq!(source(&headers, peer("10.0.0.5:1"), &[]), None);
        assert!(
            warned.load(Ordering::Relaxed),
            "an unlisted gateway is named once"
        );
        assert_eq!(
            source(&HeaderMap::new(), peer("10.0.0.5:1"), &proxies),
            None,
            "a trusted proxy without X-Real-IP names no client"
        );
        let mut internal = HeaderMap::new();
        internal.insert("x-real-ip", "172.17.0.3".parse().unwrap());
        assert_eq!(
            source(&internal, peer("10.0.0.5:1"), &proxies),
            None,
            "a forwarded private address names no client"
        );
        assert_eq!(
            source(&headers, peer("[2001:db8:1:2::9]:1"), &[]).as_deref(),
            Some("2001:db8:1:2::/64")
        );
        assert_eq!(source(&headers, None, &[]), None);
    }
}
