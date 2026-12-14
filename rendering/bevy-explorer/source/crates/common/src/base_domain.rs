//! The base domain every backend host is composed from; set once from the shared launch options
//! (`--base-domain` / `?baseDomain=`, by src/launch.rs `latch` on every binary). On top of it the
//! per-[`Service`] resolver: an explicit override (`--<service> <url>` / `?<service>=`, latched
//! once with [`set_services`]) wins, else the service composes from the domain by convention.
//! Service urls go through [`service`] / [`url`] (an authority service — pulse — through
//! [`with_default_port`]).

use std::{collections::HashMap, sync::OnceLock};

pub use system_api_types::services::{Service, ServiceValue};

pub const DEFAULT: &str = "decentraland.org";

/// Decentraland's own deployments, each a separate environment.
pub const DECENTRALAND_DOMAINS: [&str; 2] = [DEFAULT, "decentraland.zone"];

static BASE_DOMAIN: OnceLock<String> = OnceLock::new();
static SERVICES: OnceLock<HashMap<Service, String>> = OnceLock::new();
static GATEWAY: OnceLock<crate::gateway::Gateway> = OnceLock::new();

/// Latch the gateway (`--gateway` / `?gateway=` / a link's `gateway=`). Re-latching the same
/// gateway is fine, like [`set`]; a different one is an error.
pub fn set_gateway(raw: &str) -> Result<(), String> {
    let gateway = crate::gateway::Gateway::parse(raw)?;
    match GATEWAY.get() {
        Some(latched) if *latched == gateway => Ok(()),
        Some(_) => Err("a different gateway is already configured".to_owned()),
        None => GATEWAY
            .set(gateway)
            .map_err(|_| "a different gateway is already configured".to_owned()),
    }
}

/// The latched gateway's base url, without a trailing slash.
pub fn gateway() -> Option<&'static str> {
    GATEWAY.get().map(crate::gateway::Gateway::prefix)
}

fn endpoint_override(service: Service) -> Option<String> {
    service_override(service)
        .map(str::to_owned)
        .or_else(|| GATEWAY.get()?.service(service))
}

/// The engine's credential-free service URL reply to the system scene.
pub fn hud_services() -> Vec<(String, String)> {
    Service::all()
        .filter(|s| s.has_web_param())
        .map(|s| {
            (
                s.param(),
                public_endpoint_override(s).unwrap_or_else(|| composed_service(s)),
            )
        })
        .collect()
}

/// The resolved override, with credentials removed before publishing or matching a public URL.
pub fn public_endpoint_override(service: Service) -> Option<String> {
    let base = endpoint_override(service)?;
    if !base.contains('@') {
        return Some(base);
    }
    let mut url = url::Url::parse(&base).ok()?;
    url.set_password(None).ok()?;
    url.set_username("").ok()?;
    Some(url.as_str().trim_end_matches('/').to_owned())
}

pub fn profile_image_base() -> Option<String> {
    GATEWAY
        .get()
        .map(crate::gateway::Gateway::profile_image_base)
}

pub fn profile_image(raw: &str) -> std::borrow::Cow<'_, str> {
    GATEWAY
        .get()
        .and_then(|g| g.profile_image(raw, get()))
        .map_or(raw.into(), std::borrow::Cow::Owned)
}

pub fn gateway_signed_path(raw: &str) -> anyhow::Result<Option<String>> {
    match GATEWAY.get() {
        Some(gateway) => {
            gateway.original_path(raw, Service::all().filter_map(public_endpoint_override))
        }
        None => Ok(None),
    }
}

/// A base domain as [`set`] latches it: trimmed and lowercased.
pub fn normalize(domain: &str) -> String {
    domain.trim().to_ascii_lowercase()
}

pub fn set(domain: &str) -> Result<(), String> {
    let d = normalize(domain);
    // ascii labels only: the value is spliced into http::Uri authorities, which reject
    // anything else (unwrapped at the composition sites, so a bad value must stop here)
    let label_ok =
        |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !d.contains('.') || !d.split('.').all(label_ok) {
        return Err(format!(
            "--base-domain must be a bare ascii domain (no scheme, path or port): `{d}`"
        ));
    }
    if BASE_DOMAIN.set(d.clone()).is_err() && get() != d {
        return Err(format!(
            "base domain already resolved to `{}`; `--base-domain {d}` came too late",
            get()
        ));
    }
    Ok(())
}

pub fn get() -> &'static str {
    BASE_DOMAIN.get().map(String::as_str).unwrap_or(DEFAULT)
}

/// The Decentraland deployment a resolved service url runs on: [`DECENTRALAND_DOMAINS`] entry
/// its host is, or is under. None for anything else, such as a dcl-one node, a gateway or a
/// local service, whatever the base domain says: a page or launch keeps the default base
/// domain while overriding its services.
pub fn decentraland_domain(url: &str) -> Option<&'static str> {
    let url = url::Url::parse(url).ok()?;
    let host = url.host_str()?;
    DECENTRALAND_DOMAINS
        .into_iter()
        .find(|domain| within_domain(host, domain))
}

/// Whether `host` is `domain` itself or a host below it. Every rule that places a host under a
/// domain asks here, so `evil-decentraland.org` and `decentraland.org.evil.example` are outside
/// for all of them.
pub fn within_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|below| below.ends_with('.'))
}

/// The Decentraland deployment a url runs on, when that url may be given this installation's
/// persistent identifier (comms' `deviceIdentifier`, the feature-flags rollout id): a parsed url
/// with an `https` scheme and a host, no username, password or fragment, on a
/// [`decentraland_domain`]. None for anything else, so a third-party realm, a node or a local
/// service never receives it.
pub fn device_identifier_domain(url: &str) -> Option<&'static str> {
    let parsed = url::Url::parse(url).ok()?;
    let plain = parsed.scheme() == "https"
        && parsed.host_str().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.fragment().is_none();
    plain.then(|| decentraland_domain(url)).flatten()
}

fn host(sub: &str) -> String {
    format!("{sub}.{}", get())
}

/// Latch the per-service overrides, once, before anything composes a service url. Each value
/// takes the service's shape ([`Service::value`]): a full base url whose scheme fits the service
/// (http(s) or ws(s)), trailing slash dropped so paths can always be appended — or, for an
/// authority service, `host` or `host:port`.
pub fn set_services<'a>(
    overrides: impl IntoIterator<Item = (Service, &'a str)>,
) -> Result<(), String> {
    let mut map = HashMap::new();
    for (service, value) in overrides {
        let flag = service.flag();
        let normalised = match service.value() {
            ServiceValue::Authority => {
                let (host, port) =
                    split_authority(value).map_err(|e| format!("{flag} {value}: {e}"))?;
                match port {
                    Some(port) => format!("{host}:{port}"),
                    None => host,
                }
            }
            kind => {
                let parsed = url::Url::parse(value.trim())
                    .map_err(|e| format!("{flag} {value}: not a url ({e})"))?;
                let (scheme_ok, expected) = match kind {
                    ServiceValue::Websocket => (matches!(parsed.scheme(), "ws" | "wss"), "ws(s)"),
                    _ => (matches!(parsed.scheme(), "http" | "https"), "http(s)"),
                };
                if !scheme_ok || parsed.host_str().is_none() {
                    return Err(format!(
                        "{flag} {value}: must be a full {expected} base url"
                    ));
                }
                if parsed.query().is_some() || parsed.fragment().is_some() {
                    return Err(format!(
                        "{flag} {value}: a base url takes no query or fragment"
                    ));
                }
                parsed.as_str().trim_end_matches('/').to_owned()
            }
        };
        map.insert(service, normalised);
    }
    // nothing given latches nothing: `latch` runs unconditionally, and no overrides means the
    // lock stays empty (every `service_override` None) rather than holding an empty map
    if map.is_empty() {
        return Ok(());
    }
    // re-latching the same set is fine, like `set` (the lock is process-wide: a crate's tests
    // share it)
    if SERVICES.set(map.clone()).is_err() && SERVICES.get() != Some(&map) {
        return Err("service overrides already latched with different values".to_owned());
    }
    Ok(())
}

/// The explicit override for a service, if one was given.
pub fn service_override(service: Service) -> Option<&'static str> {
    SERVICES.get()?.get(&service).map(String::as_str)
}

/// The service's base url (an authority service: its host) — its override, else its
/// composition from the base domain.
pub fn service(service: Service) -> String {
    endpoint_override(service).unwrap_or_else(|| composed_service(service))
}

fn composed_service(service: Service) -> String {
    let (scheme, sub, path) = service.composition();
    let host = if sub.is_empty() {
        get().to_owned()
    } else {
        self::host(sub)
    };
    if scheme.is_empty() {
        host
    } else {
        format!("{scheme}://{host}{path}")
    }
}

/// `host` or `host:port` → (lowercased host, the port if given). Nothing else: no scheme,
/// path, query, fragment or userinfo.
fn split_authority(authority: &str) -> Result<(String, Option<u16>), String> {
    let a = authority.trim();
    if a.is_empty() || a.contains(['/', '?', '#', '@']) {
        return Err("must be `host` or `host:port`".to_owned());
    }
    // behind a non-special scheme, so a default-looking port is kept as given
    let parsed = url::Url::parse(&format!("dummy://{a}"))
        .map_err(|e| format!("not a `host` or `host:port` ({e})"))?;
    match parsed.host_str() {
        Some(host) if !host.is_empty() => Ok((host.to_lowercase(), parsed.port())),
        _ => Err("must be `host` or `host:port`".to_owned()),
    }
}

/// An authority endpoint as (host, port): `authority` is `host` or `host:port` — an override, an
/// env var, or the composed [`service`] host — and `default_port` fills in a missing port.
pub fn with_default_port(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    let (host, port) = split_authority(authority)?;
    Ok((host, port.unwrap_or(default_port)))
}

/// A url under a service: its base url with `path` (leading `/`) appended.
pub fn url(service: Service, path: &str) -> String {
    format!("{}{path}", self::service(service))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_identifier_goes_only_to_plain_https_decentraland_urls() {
        for (url, domain) in [
            (
                "https://comms-gatekeeper.decentraland.org/get-scene-adapter",
                Some("decentraland.org"),
            ),
            (
                "https://feature-flags.decentraland.zone/explorer.json",
                Some("decentraland.zone"),
            ),
            ("https://decentraland.org/", Some("decentraland.org")),
            // not https
            ("http://feature-flags.decentraland.org/explorer.json", None),
            ("wss://comms-gatekeeper.decentraland.org/ws", None),
            // userinfo or a fragment
            ("https://user@comms-gatekeeper.decentraland.org/", None),
            (
                "https://user:secret@comms-gatekeeper.decentraland.org/",
                None,
            ),
            ("https://comms-gatekeeper.decentraland.org/#x", None),
            // not a Decentraland host
            (
                "https://feature-flags.decentraland.org.example.test/explorer.json",
                None,
            ),
            (
                "https://gateway.example.test/mount/feature-flags/explorer.json",
                None,
            ),
            ("https://notdecentraland.org/", None),
            ("http://127.0.0.1:5222/feature-flags/explorer.json", None),
            ("http://localhost:3000/explorer.json", None),
            // not a url
            ("decentraland.org", None),
            ("", None),
        ] {
            assert_eq!(device_identifier_domain(url), domain, "{url}");
        }
    }

    // NOTE: asserts literal URLs, so no test in this crate may set() a custom domain —
    // tests share the process-wide OnceLock.
    #[test]
    fn default_composition_targets_decentraland() {
        assert_eq!(
            url(Service::RealmProvider, "/main"),
            "https://realm-provider-ea.decentraland.org/main"
        );
        assert_eq!(
            url(Service::AuthPage, "/requests"),
            "https://decentraland.org/auth/requests"
        );
        assert_eq!(service(Service::Reels), "https://decentraland.org/reels");
        assert_eq!(
            url(Service::SocialRpc, ""),
            "wss://rpc-social-service-ea.decentraland.org"
        );
        assert_eq!(
            service(Service::PulseServer),
            "pulse-server.decentraland.org"
        );
    }

    #[test]
    fn only_decentraland_hosts_are_a_decentraland_deployment() {
        for (url, expected) in [
            (
                "https://peer.decentraland.org/lambdas",
                Some("decentraland.org"),
            ),
            (
                "https://PEER-EC1.Decentraland.ORG:443",
                Some("decentraland.org"),
            ),
            ("https://decentraland.zone/auth", Some("decentraland.zone")),
            ("https://peer.decentraland.zone", Some("decentraland.zone")),
            ("https://gateway.example.test/mount/peer/lambdas", None),
            ("http://127.0.0.1:5222/lambdas", None),
            ("https://peer.decentraland.org.example.test", None),
            ("https://evildecentraland.org", None),
            ("https://peer.decentraland.today", None),
            ("peer.decentraland.org", None),
        ] {
            assert_eq!(decentraland_domain(url), expected, "{url}");
        }
        // the default composition is Decentraland's own
        assert_eq!(
            decentraland_domain(&url(Service::Catalyst, "/lambdas")),
            Some(DEFAULT)
        );
    }

    #[test]
    fn authority_defaults_the_port_only() {
        let ok = |a: &str| with_default_port(a, 7777).unwrap();
        assert_eq!(
            ok("pulse-server.decentraland.org"),
            ("pulse-server.decentraland.org".to_owned(), 7777)
        );
        assert_eq!(ok(" Local:1234 "), ("local".to_owned(), 1234));
        assert_eq!(ok("127.0.0.1:80"), ("127.0.0.1".to_owned(), 80));
        assert_eq!(ok("[::1]"), ("[::1]".to_owned(), 7777));
        for bad in [
            "",
            "https://h",
            "h:1/x",
            "h:99999",
            "user@h",
            "h?x",
            ":7777",
        ] {
            assert!(with_default_port(bad, 7777).is_err(), "`{bad}`");
        }
    }

    // NOTE: never latches (the OnceLock is process-wide); only the rejections are testable here.
    #[test]
    fn rejects_bad_service_overrides() {
        for (service, bad) in [
            (Service::Catalyst, "localhost:3000"),
            (Service::Catalyst, "wss://peer.example"),
            (Service::SocialRpc, "https://social.example"),
            (Service::Places, "https://places.example/?x=1"),
            (Service::Places, ""),
            (Service::PulseServer, "https://pulse.example"),
            (Service::PulseServer, "pulse.example:7777/x"),
        ] {
            assert!(
                set_services([(service, bad)]).is_err(),
                "`{bad}` should be refused for {service:?}"
            );
        }
    }

    #[test]
    fn rejects_non_bare_domains() {
        for bad in [
            "",
            "https://interconnected.online",
            "interconnected.online/",
            "interconnected.online/path",
            "interconnected.online:443",
            "dcl one",
            "localhost",
            ".interconnected.online",
            "interconnected.online.",
            "interconnected..online",
            "münchen.de",
        ] {
            assert!(set(bad).is_err(), "`{bad}` should be refused");
        }
    }
}
