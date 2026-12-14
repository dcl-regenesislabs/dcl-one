//! The asset-bundle function's invocation: its ARN, the AWS credentials this
//! process finds, and the Signature Version 4 request that asks Lambda to run
//! it asynchronously (`X-Amz-Invocation-Type: Event`; Lambda answers 202 once
//! it queued the event). No AWS SDK: the request is one signed POST.
//!
//! Credentials, first match wins: the container credentials endpoint
//! (`AWS_CONTAINER_CREDENTIALS_FULL_URI`, which EKS Pod Identity sets, with the
//! bearer token read from the file `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`
//! names on every refresh; the endpoint must be `https`, or `http` at a loopback
//! address or an ECS or EKS credentials address, and
//! `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` is not read), then `AWS_ACCESS_KEY_ID` and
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
/// One send is bounded by both: about 20 s, inside the jobs' shutdown budget.
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// An asynchronous invocation is answered as soon as Lambda queued the event.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The credentials endpoint's answer is read up to this many bytes.
const CREDENTIALS_BODY_CAP: usize = 64 * 1024;
/// Lambda's answer is read up to this many bytes.
const ANSWER_BODY_CAP: usize = 16 * 1024;
/// A refused credentials answer has up to this many bytes read and dropped, so the
/// connection returns to the pool.
const DRAIN_CAP: usize = 4 * 1024;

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
            return Err("ABGEN_LAMBDA_FUNCTION is not a Lambda function ARN \
                 (arn:aws:lambda:<region>:<account>:function:<name>)"
                .to_string());
        }
        Ok(Self {
            arn: raw.to_string(),
            region: parts[3].to_string(),
        })
    }

    /// The address of the function's Lambda endpoint.
    pub fn origin(&self) -> String {
        format!("https://{}", self.host())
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

/// The request body, exactly these fields.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Payload<'a> {
    entity_id: &'a str,
    content_server_url: &'a str,
}

pub fn payload(entity_id: &str, content_server_url: &str) -> String {
    serde_json::to_string(&Payload {
        entity_id,
        content_server_url,
    })
    .expect("a struct of two strings serializes")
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
        let set = |key: &str| {
            env(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        if let Some(uri) = set("AWS_CONTAINER_CREDENTIALS_FULL_URI") {
            check_credentials_uri(&uri).map_err(anyhow::Error::msg)?;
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

    /// Forgets cached container credentials, so the next use reads the
    /// endpoint again; static credentials have nothing to forget.
    async fn clear(&self) {
        if let Self::Container { cached, .. } = self {
            *cached.lock().await = None;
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

/// The container credentials endpoint's address rule, as the AWS SDKs apply
/// it: `https`, or `http` at a loopback address, `169.254.170.2`,
/// `169.254.170.23` or `fd00:ec2::23`. The message names no value.
fn check_credentials_uri(uri: &str) -> Result<(), String> {
    let refused = || {
        "AWS_CONTAINER_CREDENTIALS_FULL_URI must be an https URL, or an http URL at a loopback \
         address or a container credentials address (169.254.170.2, 169.254.170.23, fd00:ec2::23)"
            .to_string()
    };
    let parsed = url::Url::parse(uri).map_err(|_| refused())?;
    match (parsed.scheme(), parsed.host()) {
        ("https", Some(_)) => Ok(()),
        ("http", Some(url::Host::Ipv4(ip))) => {
            let allowed = [
                std::net::Ipv4Addr::new(169, 254, 170, 2),
                std::net::Ipv4Addr::new(169, 254, 170, 23),
            ];
            (ip.is_loopback() || allowed.contains(&ip))
                .then_some(())
                .ok_or_else(refused)
        }
        ("http", Some(url::Host::Ipv6(ip))) => {
            let allowed = std::net::Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x23);
            (ip.is_loopback() || ip == allowed)
                .then_some(())
                .ok_or_else(refused)
        }
        _ => Err(refused()),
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
        let _ = http::read_body_capped(response, DRAIN_CAP).await;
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
    /// Try again later: Lambda throttled (429), timed out (408) or failed (5xx), or the
    /// request certainly never reached it (the guard refused the address, or the connection
    /// could not be made). This describes the function or the network, not the entity, so
    /// the node pauses all sending and the attempt is not counted.
    Retry(String),
    /// The request may have reached the function: it timed out, or the connection broke
    /// after it was made, so Lambda may have queued the event and only the answer was lost.
    /// Sending pauses as for [`Outcome::Retry`], but the attempt is counted, so a row whose
    /// answers keep being lost ends `failed` at the attempt bound instead of invoking the
    /// function without limit.
    Uncertain(String),
    /// The configuration, not the entity, is refused (no credentials, or any
    /// 4xx other than 408 and 429): the request is the same two strings for every entity, so
    /// a refusal describes the function or the node's identity, and no send can succeed
    /// until it is fixed.
    Blocked(String),
    /// An answer no state of the function explains (a status that is neither a
    /// success, a refusal nor a failure of the service); trying again changes nothing.
    Failed(String),
}

/// 202 is the only success; 408, 429 and 5xx are retried; every other 4xx blocks
/// the node's sending; any other status is final for the entity. Only a 5xx
/// answer keeps its body: the others keep the status and the error type Lambda
/// names in `x-amzn-errortype`.
pub fn classify(status: u16, error_type: Option<&str>, body: &str) -> Outcome {
    let described = match error_type {
        Some(kind) => format!("status {status}: {kind}"),
        None => format!("status {status}"),
    };
    match status {
        202 => Outcome::Sent,
        408 | 429 => Outcome::Retry(described),
        500..=599 => Outcome::Retry(format!("status {status}: {body}")),
        400..=499 => Outcome::Blocked(described),
        _ => Outcome::Failed(described),
    }
}

/// The error type of a Lambda answer: the header's name before any `:`, short.
fn error_type(response: &reqwest::Response) -> Option<String> {
    let value = response.headers().get("x-amzn-errortype")?.to_str().ok()?;
    let kind: String = value
        .split(':')
        .next()?
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
        .take(100)
        .collect();
    (!kind.is_empty()).then_some(kind)
}

pub struct Invoker {
    client: Outbound,
    function: FunctionArn,
    credentials: CredentialSource,
    /// The address requests go to: [`FunctionArn::origin`], or a local server in tests.
    origin: String,
}

impl Invoker {
    /// The client trusts its two operator-set endpoints, the container
    /// credentials URI (a link-local address under Pod Identity) and the
    /// function's Lambda host, which this module builds from a validated
    /// region; it never dials a URL that came from a request.
    pub fn new(
        function: FunctionArn,
        credentials: CredentialSource,
        origin: String,
    ) -> anyhow::Result<Self> {
        let client = Outbound::new(HttpClientCfg::default().with_total_timeout(REQUEST_TIMEOUT))
            .context("building the Lambda HTTP client")?
            .allowing_configured_provider_hosts();
        Ok(Self {
            client,
            function,
            credentials,
            origin,
        })
    }

    /// Invokes the function asynchronously with `body`.
    pub async fn invoke(&self, body: String) -> Outcome {
        let credentials = match self.credentials.get(&self.client, Utc::now()).await {
            Ok(credentials) => credentials,
            Err(e) => return Outcome::Blocked(e),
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
        let mut request = self.client.post(format!("{}{path}", self.origin));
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
                let kind = error_type(&response);
                if matches!(status, 401 | 403) {
                    // The credentials may have been rotated or revoked.
                    self.credentials.clear().await;
                }
                let text = match http::read_body_capped(response, ANSWER_BODY_CAP).await {
                    Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Err(e) => format!("(the answer's body was not read: {e})"),
                };
                classify(status, kind.as_deref(), &text)
            }
            Err(e) if matches!(e, http::SendError::Refused(_)) || e.is_connect() => {
                Outcome::Retry(format!("POST to Lambda: {e}"))
            }
            Err(e) => Outcome::Uncertain(format!("POST to Lambda: {e}")),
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
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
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

/// A local stand-in for Lambda: answers every request with the status last
/// set, the error type `AccessDeniedException` and a body that must never
/// reach a stored error.
#[cfg(test)]
pub(super) mod fake {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use parking_lot::Mutex;

    pub const BODY: &str = "secret-body-example";

    pub struct Fake {
        pub origin: String,
        status: Arc<Mutex<u16>>,
        hits: Arc<AtomicUsize>,
    }

    impl Fake {
        pub async fn start(status: u16) -> Self {
            let current = Arc::new(Mutex::new(status));
            let hits = Arc::new(AtomicUsize::new(0));
            let app = axum::Router::new().fallback({
                let (current, hits) = (current.clone(), hits.clone());
                move || {
                    let (current, hits) = (current.clone(), hits.clone());
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let status = *current.lock();
                        (
                            StatusCode::from_u16(status).unwrap(),
                            [("x-amzn-errortype", "AccessDeniedException")],
                            BODY,
                        )
                    }
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self {
                origin,
                status: current,
                hits,
            }
        }

        pub fn answer(&self, status: u16) {
            *self.status.lock() = status;
        }

        /// The address of a server that accepts each connection and closes it without
        /// answering: a request that was made and whose answer is lost.
        pub async fn hang_up() -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    drop(stream);
                }
            });
            origin
        }

        pub fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }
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
        let function =
            FunctionArn::parse("arn:aws:lambda:us-east-1:000000000000:function:example").unwrap();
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
             Signature=e22535384ee720c6159860adc9c496757c3fd0d8935ad8c7ccc167126658ec27"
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
             Signature=a11a465caa1612bfa3696c0f6af460923015e2a218ed945f5a277ff44178b956"
        );
    }

    #[test]
    fn the_body_is_exactly_the_two_fields() {
        assert_eq!(
            payload(
                "bafyexample",
                "https://node.example.org/worlds-content-server"
            ),
            r#"{"entityId":"bafyexample","contentServerUrl":"https://node.example.org/worlds-content-server"}"#
        );
    }

    #[test]
    fn only_a_lambda_function_arn_parses() {
        let ok =
            FunctionArn::parse(" arn:aws:lambda:eu-west-2:000000000000:function:example-fn_1 ")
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
    fn lambda_answers_are_sorted_into_sent_retry_blocked_and_failed() {
        assert_eq!(classify(202, None, ""), Outcome::Sent);
        for status in [500, 502, 503] {
            assert_eq!(
                classify(status, None, "busy"),
                Outcome::Retry(format!("status {status}: busy"))
            );
        }
        // A 429 keeps the status and the error type, never the body; a 408 is retried too.
        assert_eq!(
            classify(429, Some("TooManyRequestsException"), "secret-body-example"),
            Outcome::Retry("status 429: TooManyRequestsException".into())
        );
        assert_eq!(
            classify(408, None, "secret-body-example"),
            Outcome::Retry("status 408".into())
        );
        // A 4xx describes the function or the identity, whatever the entity.
        for status in [400, 401, 403, 404, 409, 413] {
            assert_eq!(
                classify(status, Some("AccessDeniedException"), "body"),
                Outcome::Blocked(format!("status {status}: AccessDeniedException"))
            );
        }
        for status in [200, 302] {
            assert_eq!(
                classify(status, None, "body"),
                Outcome::Failed(format!("status {status}"))
            );
        }
    }

    fn invoker(origin: &str) -> Invoker {
        let function =
            FunctionArn::parse("arn:aws:lambda:us-east-1:000000000000:function:example").unwrap();
        Invoker::new(
            function,
            CredentialSource::Static(example_credentials()),
            origin.to_string(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn the_invocation_is_sorted_by_the_answer_of_a_local_server() {
        let fake = fake::Fake::start(202).await;
        let invoker = invoker(&fake.origin);
        assert_eq!(invoker.invoke("{}".into()).await, Outcome::Sent);
        fake.answer(429);
        assert!(matches!(
            invoker.invoke("{}".into()).await,
            Outcome::Retry(_)
        ));
        fake.answer(403);
        assert_eq!(
            invoker.invoke("{}".into()).await,
            Outcome::Blocked("status 403: AccessDeniedException".into())
        );
        fake.answer(400);
        assert_eq!(
            invoker.invoke("{}".into()).await,
            Outcome::Blocked("status 400: AccessDeniedException".into())
        );
        fake.answer(302);
        assert_eq!(
            invoker.invoke("{}".into()).await,
            Outcome::Failed("status 302: AccessDeniedException".into())
        );
        assert_eq!(fake.hits(), 5);
    }

    #[tokio::test]
    async fn a_refused_connection_is_retried_and_a_lost_answer_is_uncertain() {
        // Nothing listens on port 1: the request never reached anything.
        assert!(matches!(
            invoker("http://127.0.0.1:1").invoke("{}".into()).await,
            Outcome::Retry(_)
        ));
        // A server that closes the connection after it was made: the event may be queued.
        let origin = fake::Fake::hang_up().await;
        assert!(matches!(
            invoker(&origin).invoke("{}".into()).await,
            Outcome::Uncertain(_)
        ));
    }

    /// A stand-in credentials endpoint: answers `status` with `body` and records the
    /// `Authorization` header of each request.
    struct Endpoint {
        url: String,
        authorization: std::sync::Arc<parking_lot::Mutex<Vec<Option<String>>>>,
    }

    impl Endpoint {
        async fn start(status: u16, body: String) -> Self {
            let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
            let recorded = seen.clone();
            let app = axum::Router::new().fallback(move |headers: axum::http::HeaderMap| {
                let (recorded, body) = (recorded.clone(), body.clone());
                async move {
                    recorded.lock().push(
                        headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string),
                    );
                    (axum::http::StatusCode::from_u16(status).unwrap(), body)
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/credentials", listener.local_addr().unwrap());
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self {
                url,
                authorization: seen,
            }
        }

        fn hits(&self) -> usize {
            self.authorization.lock().len()
        }
    }

    fn credentials_body(expiration: &str) -> String {
        serde_json::json!({
            "AccessKeyId": "AKIDEXAMPLE",
            "SecretAccessKey": "secret-example",
            "Token": "session-example",
            "Expiration": expiration,
        })
        .to_string()
    }

    #[tokio::test]
    async fn the_container_endpoint_answer_is_parsed_and_its_token_file_is_sent() {
        let endpoint = Endpoint::start(200, credentials_body("2030-01-01T00:00:00Z")).await;
        let client = Outbound::for_tests();
        let file = std::env::temp_dir().join(format!("abgen-token-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "token-example\n").unwrap();
        let (credentials, expires) = fetch_container(&client, &endpoint.url, file.to_str())
            .await
            .unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(credentials.access_key_id, "AKIDEXAMPLE");
        assert_eq!(
            credentials.session_token.as_deref(),
            Some("session-example")
        );
        assert_eq!(expires.to_rfc3339(), "2030-01-01T00:00:00+00:00");
        assert_eq!(
            endpoint.authorization.lock().as_slice(),
            [Some("token-example".to_string())]
        );
        // No token file, no header; an unreadable file is an error that names no token.
        fetch_container(&client, &endpoint.url, None).await.unwrap();
        assert_eq!(endpoint.authorization.lock()[1], None);
        let error = fetch_container(&client, &endpoint.url, Some("/nonexistent/token"))
            .await
            .unwrap_err();
        assert!(!error.contains("token-example"), "{error}");
        assert!(!error.contains("session-example"), "{error}");
    }

    #[tokio::test]
    async fn a_non_success_container_answer_is_an_error_without_its_body() {
        let endpoint = Endpoint::start(500, "secret-body-example".into()).await;
        let error = fetch_container(&Outbound::for_tests(), &endpoint.url, None)
            .await
            .unwrap_err();
        assert_eq!(error, "the container credentials endpoint answered 500");
        let endpoint = Endpoint::start(200, "not json".into()).await;
        assert!(
            fetch_container(&Outbound::for_tests(), &endpoint.url, None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn container_credentials_are_cached_and_read_again_near_their_expiry() {
        let endpoint = Endpoint::start(200, credentials_body("2030-01-01T00:00:00Z")).await;
        let client = Outbound::for_tests();
        let source = CredentialSource::Container {
            uri: endpoint.url.clone(),
            token_file: None,
            cached: tokio::sync::Mutex::new(None),
        };
        let expiry: DateTime<Utc> = "2030-01-01T00:00:00Z".parse().unwrap();
        source
            .get(&client, expiry - chrono::Duration::hours(1))
            .await
            .unwrap();
        source
            .get(&client, expiry - chrono::Duration::minutes(30))
            .await
            .unwrap();
        assert_eq!(endpoint.hits(), 1, "cached while the expiry is far");
        source
            .get(&client, expiry - chrono::Duration::minutes(2))
            .await
            .unwrap();
        assert_eq!(endpoint.hits(), 2, "read again inside the refresh margin");
        source.clear().await;
        source
            .get(&client, expiry - chrono::Duration::hours(1))
            .await
            .unwrap();
        assert_eq!(
            endpoint.hits(),
            3,
            "read again after the credentials were refused"
        );
    }

    #[test]
    fn the_credentials_address_is_https_or_a_local_credentials_host() {
        for ok in [
            "https://credentials.example.org/path",
            "http://127.0.0.1:1/credentials",
            "http://[::1]:1/credentials",
            "http://169.254.170.2/v2/credentials/id",
            "http://169.254.170.23/v1/credentials",
            "http://[fd00:ec2::23]/v1/credentials",
        ] {
            assert!(check_credentials_uri(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://credentials.example.org/path",
            "http://localhost/path",
            "http://192.0.2.7/path",
            "http://169.254.169.254/latest",
            "http://[fd00:ec2::254]/path",
            "ftp://127.0.0.1/path",
            "not a url",
            "",
        ] {
            let error = check_credentials_uri(bad).unwrap_err();
            assert!(!error.contains(bad) || bad.is_empty(), "{bad}");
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
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                "http://127.0.0.1:1/credentials",
            ),
            (
                "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
                "/var/run/example/token",
            ),
        ];
        match CredentialSource::from_env(&env(&both)).unwrap() {
            CredentialSource::Container {
                uri, token_file, ..
            } => {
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

    #[tokio::test]
    async fn rejected_container_credentials_are_forgotten() {
        let source = CredentialSource::Container {
            uri: "http://127.0.0.1:1/credentials".into(),
            token_file: None,
            cached: tokio::sync::Mutex::new(Some((
                example_credentials(),
                Utc::now() + chrono::Duration::hours(1),
            ))),
        };
        source.clear().await;
        let CredentialSource::Container { cached, .. } = &source else {
            panic!("a container source");
        };
        assert!(cached.lock().await.is_none());
        // Static credentials have nothing to forget.
        let fixed = CredentialSource::Static(example_credentials());
        fixed.clear().await;
        assert!(matches!(fixed, CredentialSource::Static(_)));
    }

    #[test]
    fn credentials_never_print() {
        let credentials = Credentials::new("AKIDEXAMPLE".into(), "secret-example".into(), None);
        assert!(!format!("{credentials:?}").contains("secret-example"));
        assert!(!format!("{credentials:?}").contains("AKIDEXAMPLE"));
    }
}
