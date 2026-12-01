//! The asset-bundle function's invocation: its ARN, the AWS credentials this
//! process finds, and the Signature Version 4 request that asks Lambda to run
//! it asynchronously (`X-Amz-Invocation-Type: Event`; Lambda answers 202 once
//! it queued the event). No AWS SDK: the request is one signed POST.
//!
//! Credentials, first match wins: the container credentials endpoint
//! (`AWS_CONTAINER_CREDENTIALS_FULL_URI`, which EKS Pod Identity sets, with the
//! bearer token read from the file `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`
//! names on every refresh), then `AWS_ACCESS_KEY_ID` and
//! `AWS_SECRET_ACCESS_KEY` with an optional `AWS_SESSION_TOKEN`. No value of
//! either is ever logged or put in an error.

use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::http::{self, HttpClientCfg, Outbound};

const SERVICE: &str = "lambda";
const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// Container credentials are fetched again this long before they expire.
const REFRESH_BEFORE: chrono::Duration = chrono::Duration::minutes(5);
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The credentials endpoint's answer is read up to this many bytes.
const CREDENTIALS_BODY_CAP: usize = 64 * 1024;
/// Lambda's answer is read up to this many bytes.
const ANSWER_BODY_CAP: usize = 16 * 1024;

/// A Lambda function's ARN, `arn:aws:lambda:<region>:<account>:function:<name>`
/// with an optional `:<qualifier>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionArn {
    arn: String,
    region: String,
}

impl FunctionArn {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let parts: Vec<&str> = raw.split(':').collect();
        let name_char = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        let valid = matches!(parts.len(), 7 | 8)
            && parts[0] == "arn"
            && parts[1] == "aws"
            && parts[2] == "lambda"
            && valid_region(parts[3])
            && parts[4].len() == 12
            && parts[4].bytes().all(|b| b.is_ascii_digit())
            && parts[5] == "function"
            && (1..=64).contains(&parts[6].len())
            && parts[6].chars().all(name_char)
            && parts.get(7).is_none_or(|q| {
                (1..=128).contains(&q.len()) && q.chars().all(|c| name_char(c) || c == '$')
            });
        if !valid {
            return Err(
                "ABGEN_LAMBDA_FUNCTION is not a Lambda function ARN \
                 (arn:aws:lambda:<region>:<account>:function:<name>)"
                    .to_string(),
            );
        }
        Ok(Self {
            arn: raw.to_string(),
            region: parts[3].to_string(),
        })
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    fn host(&self) -> String {
        format!("{SERVICE}.{}.amazonaws.com", self.region)
    }

    /// The path as sent: the ARN percent-encoded once.
    fn path(&self) -> String {
        format!(
            "/2015-03-31/functions/{}/invocations",
            urlencoding::encode(&self.arn)
        )
    }
}

fn valid_region(region: &str) -> bool {
    (3..=25).contains(&region.len())
        && region.starts_with(|c: char| c.is_ascii_lowercase())
        && region.contains('-')
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The request body, exactly these fields. `satellite` is false: this node's
/// content is not the canonical map source, so the function skips its map
/// record.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Payload<'a> {
    entity_id: &'a str,
    content_server_url: &'a str,
    satellite: bool,
}

pub fn payload(entity_id: &str, content_server_url: &str) -> String {
    serde_json::to_string(&Payload {
        entity_id,
        content_server_url,
        satellite: false,
    })
    .expect("a struct of two strings and a bool serializes")
}

#[derive(Clone)]
pub struct Credentials {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
}

impl Credentials {
    pub fn new(
        access_key_id: String,
        secret_access_key: String,
        session_token: Option<String>,
    ) -> Self {
        Self {
            access_key_id,
            secret_access_key,
            session_token,
        }
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(..)")
    }
}

/// The answer of the container credentials endpoint.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerAnswer {
    access_key_id: String,
    secret_access_key: String,
    token: Option<String>,
    expiration: DateTime<Utc>,
}

/// Where the credentials come from.
pub enum CredentialSource {
    Static(Credentials),
    Container {
        uri: String,
        token_file: Option<String>,
        cached: tokio::sync::Mutex<Option<(Credentials, DateTime<Utc>)>>,
    },
}

impl std::fmt::Debug for CredentialSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Static(_) => "CredentialSource::Static",
            Self::Container { .. } => "CredentialSource::Container",
        })
    }
}

impl CredentialSource {
    /// The first source `env` names; an error when it names none.
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let set = |key: &str| env(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        if let Some(uri) = set("AWS_CONTAINER_CREDENTIALS_FULL_URI") {
            let parsed = url::Url::parse(&uri)
                .context("AWS_CONTAINER_CREDENTIALS_FULL_URI is not a URL")?;
            anyhow::ensure!(
                matches!(parsed.scheme(), "http" | "https"),
                "AWS_CONTAINER_CREDENTIALS_FULL_URI is not an http(s) URL"
            );
            return Ok(Self::Container {
                uri,
                token_file: set("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE"),
                cached: tokio::sync::Mutex::new(None),
            });
        }
        match (set("AWS_ACCESS_KEY_ID"), set("AWS_SECRET_ACCESS_KEY")) {
            (Some(id), Some(secret)) => Ok(Self::Static(Credentials::new(
                id,
                secret,
                set("AWS_SESSION_TOKEN"),
            ))),
            _ => anyhow::bail!(
                "ABGEN_LAMBDA_FUNCTION is set but no AWS credentials are: set \
                 AWS_CONTAINER_CREDENTIALS_FULL_URI, or AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY"
            ),
        }
    }

    /// Credentials valid at `now`; a container's are cached until shortly
    /// before they expire. The error text names no credential value.
    async fn get(&self, client: &Outbound, now: DateTime<Utc>) -> Result<Credentials, String> {
        match self {
            Self::Static(credentials) => Ok(credentials.clone()),
            Self::Container {
                uri,
                token_file,
                cached,
            } => {
                let mut cached = cached.lock().await;
                if let Some((credentials, expires)) = cached.as_ref()
                    && *expires - REFRESH_BEFORE > now
                {
                    return Ok(credentials.clone());
                }
                let fetched = fetch_container(client, uri, token_file.as_deref()).await?;
                *cached = Some(fetched.clone());
                Ok(fetched.0)
            }
        }
    }
}

/// One read of the container credentials endpoint.
async fn fetch_container(
    client: &Outbound,
    uri: &str,
    token_file: Option<&str>,
) -> Result<(Credentials, DateTime<Utc>), String> {
    let mut request = client.get(uri).timeout(FETCH_TIMEOUT);
    if let Some(file) = token_file {
        let token = tokio::fs::read_to_string(file)
            .await
            .map_err(|e| format!("reading the container credentials token file: {e}"))?;
        request = request.header(reqwest::header::AUTHORIZATION, token.trim().to_string());
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("container credentials request: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "the container credentials endpoint answered {}",
            status.as_u16()
        ));
    }
    let body = http::read_body_capped(response, CREDENTIALS_BODY_CAP)
        .await
        .map_err(|e| format!("reading the container credentials: {e}"))?;
    let answer: ContainerAnswer = serde_json::from_slice(&body)
        .map_err(|_| "the container credentials answer is not the expected JSON".to_string())?;
    let credentials = Credentials::new(
        answer.access_key_id,
        answer.secret_access_key,
        answer.token.filter(|t| !t.is_empty()),
    );
    Ok((credentials, answer.expiration))
}

/// What one invocation came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Lambda answered 202: the event is queued.
    Sent,
    /// Try again later: Lambda throttled or failed, or nothing answered.
    Retry(String),
    /// Lambda refused the request; trying again changes nothing.
    Failed(String),
}

/// 202 is the only success; 429, 5xx are retried; any other status is final.
pub fn classify(status: u16, body: &str) -> Outcome {
    match status {
        202 => Outcome::Sent,
        429 | 500..=599 => Outcome::Retry(format!("status {status}: {body}")),
        _ => Outcome::Failed(format!("status {status}: {body}")),
    }
}

pub struct Invoker {
    client: Outbound,
    function: FunctionArn,
    credentials: CredentialSource,
}

impl Invoker {
    /// The client trusts its two operator-set endpoints, the container
    /// credentials URI (a link-local address under Pod Identity) and the
    /// function's Lambda host, which this module builds from a validated
    /// region; it never dials a URL that came from a request.
    pub fn new(function: FunctionArn, credentials: CredentialSource) -> anyhow::Result<Self> {
        let client = Outbound::new(HttpClientCfg::default().with_total_timeout(REQUEST_TIMEOUT))
            .context("building the Lambda HTTP client")?
            .allowing_configured_provider_hosts();
        Ok(Self {
            client,
            function,
            credentials,
        })
    }

    /// Invokes the function asynchronously with `body`.
    pub async fn invoke(&self, body: String) -> Outcome {
        let credentials = match self.credentials.get(&self.client, Utc::now()).await {
            Ok(credentials) => credentials,
            Err(e) => return Outcome::Retry(e),
        };
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let host = self.function.host();
        let path = self.function.path();
        let mut headers = vec![
            ("content-type", "application/json".to_string()),
            ("host", host.clone()),
            ("x-amz-date", amz_date.clone()),
            ("x-amz-invocation-type", "Event".to_string()),
        ];
        if let Some(token) = &credentials.session_token {
            headers.push(("x-amz-security-token", token.clone()));
        }
        let signed: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let authorization = authorization(
            &credentials,
            self.function.region(),
            SERVICE,
            &amz_date,
            "POST",
            &canonical_uri(&path),
            &signed,
            body.as_bytes(),
        );
        let mut request = self.client.post(format!("https://{host}{path}"));
        for (name, value) in headers.into_iter().filter(|(name, _)| *name != "host") {
            request = request.header(name, value);
        }
        let sent = request
            .header(reqwest::header::AUTHORIZATION, authorization)
            .body(body)
            .send()
            .await;
        match sent {
            Ok(response) => {
                let status = response.status().as_u16();
                let text = match http::read_body_capped(response, ANSWER_BODY_CAP).await {
                    Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Err(e) => format!("(the answer's body was not read: {e})"),
                };
                classify(status, &text)
            }
            Err(e) => Outcome::Retry(format!("POST to Lambda: {e}")),
        }
    }
}

/// The canonical URI of a service other than S3: the path as sent, encoded a
/// second time. The path holds only unreserved characters, `/` and `%XX`, so
/// the second encoding is each `%` becoming `%25`.
fn canonical_uri(path: &str) -> String {
    path.replace('%', "%25")
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

/// The `Authorization` header of a Signature Version 4 request. `headers` are
/// every header to sign, `host` and `x-amz-date` included, names lowercase;
/// `canonical_uri` is the path already encoded as the canonical request wants
/// it; the request has no query string.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of one signature: credentials, scope, request line, headers and body"
)]
fn authorization(
    credentials: &Credentials,
    region: &str,
    service: &str,
    amz_date: &str,
    method: &str,
    canonical_uri: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> String {
    let mut headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.trim())).collect();
    headers.sort_by(|a, b| a.0.cmp(b.0));
    let canonical_headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let signed_headers = headers
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(";");
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{}",
        hex::encode(Sha256::digest(body))
    );
    let date = &amz_date[..8];
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "{ALGORITHM}\n{amz_date}\n{scope}\n{}",
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );
    let key = ["AWS4", credentials.secret_access_key.as_str()].concat();
    let key = hmac_sha256(key.as_bytes(), date.as_bytes());
    let key = hmac_sha256(&key, region.as_bytes());
    let key = hmac_sha256(&key, service.as_bytes());
    let key = hmac_sha256(&key, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&key, string_to_sign.as_bytes()));
    format!(
        "{ALGORITHM} Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key_id
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// The AWS documentation's example key pair, public and not a credential.
    fn example_credentials() -> Credentials {
        Credentials::new(
            "AKIDEXAMPLE".into(),
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            None,
        )
    }

    /// AWS's published Signature Version 4 test suite, `get-vanilla`.
    #[test]
    fn the_signature_matches_awss_published_get_vanilla_vector() {
        let got = authorization(
            &example_credentials(),
            "us-east-1",
            "service",
            "20150830T123600Z",
            "GET",
            "/",
            &[
                ("host", "example.amazonaws.com"),
                ("x-amz-date", "20150830T123600Z"),
            ],
            b"",
        );
        assert_eq!(
            got,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
             SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    /// The same procedure over this module's request, signature computed by an
    /// independent implementation with the fixed key, date and body.
    #[test]
    fn the_invocation_request_signs_to_the_known_answer() {
        let function = FunctionArn::parse("arn:aws:lambda:us-east-1:000000000000:function:example")
            .unwrap();
        assert_eq!(
            function.path(),
            "/2015-03-31/functions/arn%3Aaws%3Alambda%3Aus-east-1%3A000000000000%3Afunction%3Aexample/invocations"
        );
        assert_eq!(function.host(), "lambda.us-east-1.amazonaws.com");
        let body = payload("bafyexample", "https://node.example.org/content");
        let mut headers = vec![
            ("content-type", "application/json"),
            ("host", "lambda.us-east-1.amazonaws.com"),
            ("x-amz-date", "20150830T123600Z"),
            ("x-amz-invocation-type", "Event"),
        ];
        let got = authorization(
            &example_credentials(),
            function.region(),
            SERVICE,
            "20150830T123600Z",
            "POST",
            &canonical_uri(&function.path()),
            &headers,
            body.as_bytes(),
        );
        assert_eq!(
            got,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/lambda/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date;x-amz-invocation-type, \
             Signature=2dc49a10b737eecaa07e019037c8bf898bdd2470bf32bb8433094d79c1cff1f0"
        );
        // A session token is signed too.
        headers.push(("x-amz-security-token", "session-token-example"));
        let got = authorization(
            &example_credentials(),
            function.region(),
            SERVICE,
            "20150830T123600Z",
            "POST",
            &canonical_uri(&function.path()),
            &headers,
            body.as_bytes(),
        );
        assert_eq!(
            got,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/lambda/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date;x-amz-invocation-type;x-amz-security-token, \
             Signature=197353eb49f8d127d5290b9edea5a9914dd290d6beaa764bfbeed2a45b62d978"
        );
    }

    #[test]
    fn the_body_is_exactly_the_three_fields() {
        assert_eq!(
            payload("bafyexample", "https://node.example.org/worlds-content-server"),
            r#"{"entityId":"bafyexample","contentServerUrl":"https://node.example.org/worlds-content-server","satellite":false}"#
        );
    }

    #[test]
    fn only_a_lambda_function_arn_parses() {
        let ok = FunctionArn::parse(" arn:aws:lambda:eu-west-2:000000000000:function:example-fn_1 ")
            .unwrap();
        assert_eq!(ok.region(), "eu-west-2");
        assert_eq!(
            ok.arn,
            "arn:aws:lambda:eu-west-2:000000000000:function:example-fn_1"
        );
        let qualified =
            FunctionArn::parse("arn:aws:lambda:us-east-1:000000000000:function:example:live")
                .unwrap();
        assert_eq!(qualified.region(), "us-east-1");
        for bad in [
            "",
            "example",
            "https://lambda.us-east-1.amazonaws.com/",
            "arn:aws:sns:us-east-1:000000000000:function:example",
            "arn:aws:lambda:us-east-1:000000000000:layer:example",
            "arn:aws:lambda:us-east-1:000000000000:function",
            "arn:aws:lambda:us-east-1:00000000000:function:example",
            "arn:aws:lambda:us-east-1:00000000000a:function:example",
            "arn:aws:lambda::000000000000:function:example",
            "arn:aws:lambda:US-EAST-1:000000000000:function:example",
            "arn:aws:lambda:evil.example:000000000000:function:example",
            "arn:aws-cn:lambda:cn-north-1:000000000000:function:example",
            "arn:aws:lambda:us-east-1:000000000000:function:exa mple",
            "arn:aws:lambda:us-east-1:000000000000:function:example:a:b",
        ] {
            assert!(FunctionArn::parse(bad).is_err(), "{bad:?} parsed");
        }
    }

    #[test]
    fn lambda_answers_are_sorted_into_sent_retry_and_failed() {
        assert_eq!(classify(202, ""), Outcome::Sent);
        for status in [429, 500, 502, 503] {
            assert!(matches!(classify(status, "x"), Outcome::Retry(_)), "{status}");
        }
        for status in [200, 400, 403, 404, 413] {
            assert_eq!(
                classify(status, "denied"),
                Outcome::Failed(format!("status {status}: denied"))
            );
        }
    }

    #[test]
    fn credentials_come_from_the_container_endpoint_first() {
        let env = |pairs: &[(&str, &str)]| {
            let map: HashMap<String, String> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            move |key: &str| map.get(key).cloned()
        };
        let keys = [
            ("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE"),
            ("AWS_SECRET_ACCESS_KEY", "secret-example"),
        ];
        assert!(matches!(
            CredentialSource::from_env(&env(&keys)).unwrap(),
            CredentialSource::Static(_)
        ));
        let both = [
            keys[0],
            keys[1],
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://127.0.0.1:1/credentials"),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", "/var/run/example/token"),
        ];
        match CredentialSource::from_env(&env(&both)).unwrap() {
            CredentialSource::Container { uri, token_file, .. } => {
                assert_eq!(uri, "http://127.0.0.1:1/credentials");
                assert_eq!(token_file.as_deref(), Some("/var/run/example/token"));
            }
            other => panic!("{other:?}"),
        }
        assert!(CredentialSource::from_env(&env(&[])).is_err());
        assert!(CredentialSource::from_env(&env(&keys[..1])).is_err());
        assert!(
            CredentialSource::from_env(&env(&[(
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                "not a url"
            )]))
            .is_err()
        );
    }

    #[test]
    fn credentials_never_print() {
        let credentials = Credentials::new("AKIDEXAMPLE".into(), "secret-example".into(), None);
        assert!(!format!("{credentials:?}").contains("secret-example"));
        assert!(!format!("{credentials:?}").contains("AKIDEXAMPLE"));
    }
}
