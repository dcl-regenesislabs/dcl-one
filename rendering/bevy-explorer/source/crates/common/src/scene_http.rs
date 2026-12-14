//! The base of every HTTP client that sends a scene's requests: the scene runtime's own, and the
//! engine's for the services it calls for a scene.

use std::time::Duration;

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
            let addrs = crate::util::resolve_public_addrs(&host, 0, allow_private)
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
/// scene) widens this to the local network but never to link-local / metadata. Automatic proxy
/// settings are ignored because a proxy would resolve and dial outside that resolver.
pub fn scene_client_builder(allow_private: bool) -> reqwest::ClientBuilder {
    platform::http_client_builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .use_native_tls()
        .user_agent(crate::util::USER_AGENT)
        .dns_resolver(std::sync::Arc::new(PublicOnlyResolver { allow_private }))
}
