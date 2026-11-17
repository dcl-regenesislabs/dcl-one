//! A scene's HTTP requests on native, whichever engine runs it: the request as the scene client
//! sends it, the client that only dials addresses the scene may reach, and the caps on a
//! response. The Fetch permission, the scene's allowance of requests and what is counted of
//! each are `dcl_js::request_policy`'s, named here for what sends the requests.

use std::time::Duration;

use anyhow::anyhow;
use bevy::prelude::debug;
use http::{
    header::{ACCEPT_ENCODING, CONTENT_LENGTH, HOST, RANGE},
    HeaderName, HeaderValue, Method,
};

// The scene's allowance, which is the same on either platform.
pub(crate) use dcl_js::request_policy::{allow_private_network, outstanding_calls};
#[allow(unused_imports)]
pub(super) use dcl_js::request_policy::{
    count_finished, count_started, is_storage_url, permitted, server_body_cap,
};

/// A scene's request as the scene client sends it: the method and headers checked, the ones a
/// scene may not set dropped, and the explorer's user agent. `upload_size` is the exact size of
/// a streamed body. Also answers whether it asks for a range.
pub(super) fn scene_request(
    client: &reqwest::Client,
    method: &str,
    url: &str,
    headers: Vec<(String, String)>,
    has_body: bool,
    upload_size: Option<u64>,
) -> Result<(reqwest::RequestBuilder, bool), anyhow::Error> {
    if method.len() > 50 {
        debug!("bad method {}", method.len());
        anyhow::bail!("nope");
    }

    let method = Method::from_bytes(method.as_bytes())?;
    let mut request = client.request(method.clone(), url);

    if let Some(size) = upload_size {
        request = request.header(CONTENT_LENGTH, HeaderValue::from(size));
    } else if !has_body && matches!(method, Method::POST | Method::PUT) {
        request = request.header(CONTENT_LENGTH, HeaderValue::from(0));
    }

    let mut range_request = false;
    for (key, value) in headers {
        let name =
            HeaderName::from_bytes(key.as_bytes()).map_err(|err| anyhow!(err.to_string()))?;
        let v =
            HeaderValue::from_bytes(value.as_bytes()).map_err(|err| anyhow!(err.to_string()))?;

        if matches!(name, RANGE) {
            range_request = true;
            request = request.header(name, v);
            // https://fetch.spec.whatwg.org/#http-network-or-cache-fetch step 18
            // If httpRequest’s header list contains `Range`, then append (`Accept-Encoding`, `identity`)
            request = request.header(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        } else if !matches!(name, HOST | CONTENT_LENGTH) {
            request = request.header(name, v);
        }
    }

    request = request.header("User-Agent", common::util::USER_AGENT);
    Ok((request, range_request))
}

/// A response's whole body, within the server's caps.
pub(super) async fn read_body(
    mut res: reqwest::Response,
    is_server: bool,
    range_request: bool,
    url: &str,
) -> Result<bytes::Bytes, anyhow::Error> {
    let content_length = res.content_length();
    let body_cap = server_body_cap(is_server, range_request);

    if let (Some(cap), Some(declared)) = (body_cap, content_length) {
        if declared > cap {
            anyhow::bail!("response body exceeds {cap} bytes (declared {declared}) ({url})");
        }
    }

    let chunk = if let Some(cap) = body_cap {
        let mut collected = bytes::BytesMut::new();
        let mut total: u64 = 0;
        loop {
            match res.chunk().await {
                Ok(Some(c)) => {
                    total += c.len() as u64;
                    if total > cap {
                        anyhow::bail!("response body exceeds {cap} bytes ({url})");
                    }
                    collected.extend_from_slice(&c);
                }
                Ok(None) => break,
                Err(err) => return Err(anyhow!(err.to_string())),
            }
        }
        collected.freeze()
    } else {
        res.bytes().await?
    };
    Ok(chunk)
}

/// DNS resolver that only ever hands back public addresses.
///
/// `assert_public_url` runs before the request is sent, but the client resolves the host
/// AGAIN when it connects — nothing ties the two lookups together. A hostile authoritative
/// nameserver can therefore answer the pre-flight check with a public address and the
/// connect with 169.254.169.254 (DNS rebinding), and no scene-side trickery is needed to
/// reach it: plain `fetch()` from the SDK is enough. Enforcing inside the resolver makes
/// the checked answer and the dialled answer the same answer by construction.
struct PublicOnlyResolver {
    allow_private: bool,
}

impl reqwest::dns::Resolve for PublicOnlyResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let allow_private = self.allow_private;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            // port 0: reqwest fills in the real port after resolution
            let addrs = common::util::resolve_public_addrs(&host, 0, allow_private)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                    e.to_string().into()
                })?;
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Shared base for every scene http client: connect timeout, native TLS, UA, and the
/// resolver that refuses any non-public address at connect time, so the address that was
/// checked is the address that is dialled. `allow_private` (preview or a native system
/// scene) widens this to the local network but never to link-local / metadata.
pub(super) fn scene_client_builder(allow_private: bool) -> reqwest::ClientBuilder {
    platform::http_client_builder()
        .connect_timeout(Duration::from_secs(5))
        .use_native_tls()
        .user_agent(common::util::USER_AGENT)
        .dns_resolver(std::sync::Arc::new(PublicOnlyResolver { allow_private }))
}

/// The default client for a scene's own requests. On the authoritative server redirects are
/// disabled entirely (a 3xx must not silently re-target or forward signed headers). The
/// desktop client keeps following them — matching the browser — but through
/// [`public_only_redirect`]: a hostname hop is re-resolved by [`PublicOnlyResolver`] at
/// connect, and an IP-literal hop (dialled with no DNS lookup, so the resolver never sees it)
/// is vetted by the policy.
pub(super) fn build_scene_client(allow_private: bool, is_server: bool) -> reqwest::Client {
    scene_client_builder(allow_private)
        .redirect(if is_server {
            reqwest::redirect::Policy::none()
        } else {
            public_only_redirect(allow_private)
        })
        .build()
        .unwrap()
}

/// Parse a URL host component as an IP literal, tolerating the brackets the `url` crate keeps
/// around an IPv6 literal (`[::1]`). Returns `None` for a hostname.
pub(super) fn host_ip_literal(host: &str) -> Option<std::net::IpAddr> {
    common::util::strip_ipv6_brackets(host).parse().ok()
}

/// Redirect policy for the desktop client. Redirects are followed (as the browser would), but
/// a hop onto a non-public IP *literal* is refused: reqwest dials an IP literal with no DNS
/// lookup, so [`PublicOnlyResolver`] — which vets every hostname hop at connect — never sees
/// it. This is the redirect-time twin of [`reject_non_public_proxy`]. `allow_private`
/// (preview or a native system scene) permits the local network but never link-local / metadata.
pub(super) fn public_only_redirect(allow_private: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        // Policy::custom replaces reqwest's built-in hop cap, so re-impose the default of 10.
        if attempt.previous().len() >= 10 {
            return attempt.error("too many redirects".to_string());
        }
        if let Some(ip) = attempt.url().host_str().and_then(host_ip_literal) {
            let permitted = allow_private && common::util::is_private_lan(&ip);
            if !permitted && common::util::is_forbidden_ip(&ip) {
                return attempt.error(format!(
                    "redirect to non-public address {ip} is not allowed"
                ));
            }
        }
        attempt.follow()
    })
}
