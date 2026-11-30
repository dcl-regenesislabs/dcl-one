//! Signed fetch for every route: `method:path:timestamp:metadata` (method and path lowercased)
//! through `dcl_auth::request`. Only the `insights` scoped login (ADR-162) is accepted, when it
//! grants the route's operation (`logs-read`, `executions-read`, `metrics-read`) and lasts at
//! most 12 hours (5 minutes more for a client clock running ahead); a full login is refused.
//! The scene is in the signed path, so the metadata may be `{}` or absent; metadata a scene
//! signed is refused. Contract wallets are checked over the configured Ethereum RPC, behind the
//! node's per-source budget; without an RPC their links are refused.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::http::{HeaderMap, Uri};
use dcl_auth::eip1654::Eip1654Validator;
use dcl_auth::request::{
    MetadataPredicate, RequestAuthError, RequestParts, Resolve, VerifiedRequest, VerifyOptions,
    reject_if_signer, verify_request,
};
use dcl_auth::signed_fetch::{SCENE_SIGNER, SignedPath};

use crate::error::ApiError;

pub const SERVICE: &str = "insights";
/// The longest scoped login accepted: the CLI's 12-hour session, measured from now, plus room for
/// a client clock running ahead (the CLI signs exactly 12 hours from its own clock).
pub const MAX_SESSION: Duration = Duration::from_secs(12 * 60 * 60 + 5 * 60);

static NOT_A_SCENE: LazyLock<MetadataPredicate> =
    LazyLock::new(|| reject_if_signer(&[SCENE_SIGNER]).expect("the scene signer is canonical"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    LogsRead,
    ExecutionsRead,
    MetricsRead,
}

impl Operation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LogsRead => "logs-read",
            Self::ExecutionsRead => "executions-read",
            Self::MetricsRead => "metrics-read",
        }
    }
}

/// One verifier per operation.
pub struct Verifiers {
    logs: VerifyOptions,
    executions: VerifyOptions,
    metrics: VerifyOptions,
}

impl Verifiers {
    pub fn new(eip1654: Option<Arc<dyn Eip1654Validator>>) -> anyhow::Result<Self> {
        let build = |operation: Operation| {
            let builder = VerifyOptions::builder()
                .service(SERVICE)
                .max_scoped_login_lifetime(MAX_SESSION)
                .operation(Resolve::Static(operation.as_str().into()))
                .metadata_validator(NOT_A_SCENE.clone());
            match &eip1654 {
                Some(validator) => builder.eip1654(validator.clone()),
                None => builder,
            }
            .build()
        };
        Ok(Self {
            logs: build(Operation::LogsRead)?,
            executions: build(Operation::ExecutionsRead)?,
            metrics: build(Operation::MetricsRead)?,
        })
    }

    fn options(&self, operation: Operation) -> &VerifyOptions {
        match operation {
            Operation::LogsRead => &self.logs,
            Operation::ExecutionsRead => &self.executions,
            Operation::MetricsRead => &self.metrics,
        }
    }
}

/// A verified request: who signed it and when its scoped login ends (epoch ms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub address: String,
    pub expires_ms: i64,
}

pub fn auth_error(error: RequestAuthError) -> ApiError {
    match error {
        RequestAuthError::Malformed(m) => ApiError::bad_request(m),
        RequestAuthError::Unauthorized(m) => ApiError::unauthorized(m),
        RequestAuthError::Forbidden { message, .. } => ApiError::forbidden(message),
        RequestAuthError::Unavailable => {
            ApiError::unavailable("Contract-wallet signature verification unavailable", 5)
        }
        RequestAuthError::RateLimited => {
            ApiError::too_many("Too many contract-wallet signature checks; retry later", 30)
        }
    }
}

/// Verifies the request signed for `operation` over its path with an `insights` scoped login.
pub async fn verify(
    verifiers: &Verifiers,
    operation: Operation,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<Caller, ApiError> {
    let parts = RequestParts::from_headers("GET", SignedPath::local(uri.path()), headers);
    let verified: VerifiedRequest = verify_request(&parts, verifiers.options(operation))
        .await
        .map_err(auth_error)?
        .ok_or_else(|| ApiError::unauthorized("Invalid Auth Chain"))?;
    let scope = verified.scope.ok_or_else(|| {
        ApiError::unauthorized("Sign in with the insights scoped login; a full login is refused")
    })?;
    Ok(Caller {
        address: verified.signer.to_lowercase(),
        expires_ms: scope.expiration,
    })
}
