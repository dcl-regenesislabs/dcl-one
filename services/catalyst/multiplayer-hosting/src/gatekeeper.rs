//! The gatekeeper's two routes for the host: the room adapter, a signed fetch by the
//! authoritative key (the gatekeeper alone holds the LiveKit secret), and the room roster, which
//! reads only wallets, so the `authoritative-server` participant never counts.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::assignment::{GENESIS_REALM, Parcel};

pub const TIMEOUT: Duration = Duration::from_secs(5);
pub const ADAPTER_PATH: &str = "/get-server-scene-adapter";
pub const PARTICIPANTS_PATH: &str = "/scene-participants";

#[derive(Debug, thiserror::Error)]
pub enum GatekeeperError {
    #[error("gatekeeper unavailable: {0}")]
    Unavailable(String),
    #[error("gatekeeper refused the adapter: status {0}")]
    Refused(u16),
}

#[derive(Clone)]
pub struct Gatekeeper {
    http: reqwest::Client,
    base: url::Url,
    key: Arc<dcl_auth::Wallet>,
}

impl Gatekeeper {
    pub fn new(base: &str, key: Arc<dcl_auth::Wallet>) -> anyhow::Result<Self> {
        let base = url::Url::parse(base.trim_end_matches('/'))?;
        anyhow::ensure!(
            matches!(base.scheme(), "http" | "https"),
            "the gatekeeper url is not http"
        );
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base,
            key,
        })
    }

    fn url(&self, path: &str) -> url::Url {
        let mut url = self.base.clone();
        let joined = format!("{}{path}", self.base.path().trim_end_matches('/'));
        url.set_path(&joined);
        url
    }

    /// `livekit:wss://…?access_token=…` for `scene_id`'s room in `realm`. The answer is a
    /// credential: never logged.
    pub async fn server_adapter(
        &self,
        realm: &str,
        scene_id: &str,
    ) -> Result<String, GatekeeperError> {
        let url = self.url(ADAPTER_PATH);
        let headers = signed_headers(
            &self.key,
            "post",
            url.path(),
            &adapter_metadata(realm, scene_id),
            now_ms(),
        )
        .map_err(|_| GatekeeperError::Unavailable("signing failed".into()))?;
        let mut request = self.http.post(url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|e| GatekeeperError::Unavailable(e.without_url().to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(if status.is_server_error() {
                GatekeeperError::Unavailable(format!("status {status}"))
            } else {
                GatekeeperError::Refused(status.as_u16())
            });
        }
        let body: Value = response
            .json()
            .await
            .map_err(|_| GatekeeperError::Unavailable("unreadable adapter answer".into()))?;
        body.get("adapter")
            .and_then(Value::as_str)
            .filter(|a| a.starts_with("livekit:"))
            .map(str::to_owned)
            .ok_or_else(|| GatekeeperError::Unavailable("the answer has no adapter".into()))
    }

    /// The wallets in the room of the scene active at `base` in `realm`; `None` when no scene
    /// stands there (404). A LiveKit failure on the gatekeeper's side reads as an empty room.
    pub async fn participants(
        &self,
        realm: &str,
        base: Parcel,
    ) -> Result<Option<Vec<String>>, GatekeeperError> {
        let mut url = self.url(PARTICIPANTS_PATH);
        url.query_pairs_mut()
            .append_pair("pointer", &base.to_string())
            .append_pair("realm_name", realm);
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| GatekeeperError::Unavailable(e.without_url().to_string()))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(GatekeeperError::Unavailable(format!("status {status}")));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|_| GatekeeperError::Unavailable("unreadable roster".into()))?;
        let addresses = body
            .pointer("/data/addresses")
            .and_then(Value::as_array)
            .ok_or_else(|| GatekeeperError::Unavailable("the roster has no addresses".into()))?;
        Ok(Some(
            addresses
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        ))
    }
}

/// The metadata the gatekeeper reads the room from: `realmName` and `sceneId`, as the legacy
/// service signs them.
pub fn adapter_metadata(realm: &str, scene_id: &str) -> String {
    let realm = if realm.is_empty() {
        GENESIS_REALM
    } else {
        realm
    };
    serde_json::json!({
        "intent": "dcl:explorer:comms-handshake",
        "signer": "dcl:explorer",
        "isGuest": false,
        "realm": { "serverName": realm },
        "realmName": realm,
        "sceneId": scene_id,
    })
    .to_string()
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The `x-identity-*` headers of a signed fetch by `key`: the crypto-middleware 6.x payload
/// (method and path lowercased, metadata verbatim), signed by a two-link chain.
pub fn signed_headers(
    key: &dcl_auth::Wallet,
    method: &str,
    path: &str,
    metadata: &str,
    timestamp_ms: i64,
) -> Result<Vec<(String, String)>, dcl_auth::SignError> {
    let timestamp = timestamp_ms.to_string();
    let payload = dcl_auth::signed_fetch::build_payload_v6(method, path, &timestamp, metadata);
    let chain = dcl_auth::create_simple_auth_chain(key, &payload)?;
    let mut headers = vec![
        ("x-identity-timestamp".to_owned(), timestamp),
        ("x-identity-metadata".to_owned(), metadata.to_owned()),
    ];
    for (i, link) in chain.as_array().into_iter().flatten().enumerate() {
        headers.push((format!("x-identity-auth-chain-{i}"), link.to_string()));
    }
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";

    /// The gatekeeper's own verifier accepts the fetch under its mount prefix and reads the
    /// signer, realm and scene the adapter route resolves the room from.
    #[tokio::test]
    async fn the_gatekeeper_verifier_accepts_the_adapter_fetch() {
        use axum::http::{HeaderMap, HeaderName, HeaderValue};
        use dcl_auth::signed_fetch::SignedPath;
        let key = dcl_auth::Wallet::from_hex(KEY).unwrap();
        let path = "/comms-gatekeeper/get-server-scene-adapter";
        let mut headers = HeaderMap::new();
        for (name, value) in signed_headers(
            &key,
            "post",
            path,
            &adapter_metadata("boedo.dcl.eth", "bafkreiscene"),
            now_ms(),
        )
        .unwrap()
        {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(&value).unwrap(),
            );
        }
        let verified = crate::comms::gatekeeper::auth::verify_server_signed_fetch(
            &headers,
            "post",
            &SignedPath::new(path, ADAPTER_PATH),
            None,
        )
        .await
        .expect("the gatekeeper accepts the authoritative fetch");
        assert_eq!(verified.signer.as_str(), key.address());
        assert_eq!(verified.metadata["realmName"], "boedo.dcl.eth");
        assert_eq!(verified.metadata["sceneId"], "bafkreiscene");
    }

    #[test]
    fn signed_headers_bind_the_metadata_and_path() {
        let key = dcl_auth::Wallet::from_hex(KEY).unwrap();
        let metadata = adapter_metadata("boedo.dcl.eth", "bafkreiscene");
        let headers = signed_headers(
            &key,
            "post",
            "/comms-gatekeeper/get-server-scene-adapter",
            &metadata,
            1_700_000_000_000,
        )
        .unwrap();
        let get = |n: &str| {
            headers
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        assert_eq!(get("x-identity-metadata"), metadata);
        let entity: Value = serde_json::from_str(&get("x-identity-auth-chain-1")).unwrap();
        let payload = entity["payload"].as_str().unwrap();
        assert_eq!(
            payload,
            format!("post:/comms-gatekeeper/get-server-scene-adapter:1700000000000:{metadata}")
        );
        let signer: Value = serde_json::from_str(&get("x-identity-auth-chain-0")).unwrap();
        assert_eq!(signer["payload"], key.address());
        assert_eq!(
            dcl_auth::recover_address(payload.as_bytes(), entity["signature"].as_str().unwrap())
                .unwrap(),
            key.address()
        );
        let parsed: Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(parsed["realmName"], "boedo.dcl.eth");
        assert_eq!(parsed["sceneId"], "bafkreiscene");
    }
}
