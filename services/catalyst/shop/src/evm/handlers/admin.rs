//! The operator bearer (`CATALYRST_ECONOMY_ADMIN_TOKEN`, read from `_FILE`)
//! in front of every money route, compared in constant time and failing
//! closed when unset; the relayer status, toggle and signer preference.
//! The old crate also accepted these routes without a bearer on a loopback
//! bind; v2 serves one public listener, so the bearer is the only door.

use axum::Json;
use axum::extract::{FromRequestParts, State};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::admin_bearer::{bearer_token, timing_safe_eq};
use crate::evm::SharedState;
use crate::evm::admin::{SignerPreference, Snapshot};
use crate::evm::errors::ApiError;

const ADMIN_TOKEN_ENV: &str = "CATALYRST_ECONOMY_ADMIN_TOKEN";

pub(crate) fn require_admin(state: &SharedState, headers: &HeaderMap) -> Result<(), ApiError> {
    check_bearer(state.settings.admin_token.as_deref(), bearer_token(headers))
}

fn check_bearer(expected: Option<&str>, presented: Option<&str>) -> Result<(), ApiError> {
    let Some(expected) = expected.filter(|s| !s.is_empty()) else {
        return Err(ApiError::Forbidden(format!(
            "Admin controls are disabled ({ADMIN_TOKEN_ENV} is unset)."
        )));
    };
    match presented {
        Some(got) if timing_safe_eq(got.as_bytes(), expected.as_bytes()) => Ok(()),
        _ => Err(ApiError::Forbidden(
            "Invalid or missing admin bearer token.".into(),
        )),
    }
}

pub struct RequireAdmin(());

impl RequireAdmin {
    fn principal(&self) -> &'static str {
        "token:economy-admin"
    }
}

impl FromRequestParts<SharedState> for RequireAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &SharedState,
    ) -> Result<Self, Self::Rejection> {
        require_admin(state, &parts.headers)?;
        Ok(RequireAdmin(()))
    }
}

fn status_json(state: &SharedState, control: Snapshot) -> Value {
    json!({
        "ok": true,
        "relayerEnabled": control.enabled,
        "signerPreference": control.signer,
        "revision": control.revision,
        "provisioned": {
            "oz": state.transaction.has_oz_relayer(),
            "direct": state.transaction.has_direct_signer(),
            "upstream": state.transaction.has_upstream_forwarder(),
        },
    })
}

pub async fn relayer_status(
    State(state): State<SharedState>,
    _admin: RequireAdmin,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(status_json(
        &state,
        state.relayer_control.read().await?,
    )))
}

#[derive(Debug, Deserialize)]
pub struct ToggleBody {
    pub enabled: bool,
}

pub async fn relayer_toggle(
    State(state): State<SharedState>,
    admin: RequireAdmin,
    body: Result<Json<ToggleBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let actor = admin.principal();
    let Json(body) = body.map_err(|e| ApiError::MalformedBody(e.body_text()))?;
    let control = state
        .relayer_control
        .set_enabled(body.enabled, actor)
        .await?;
    tracing::info!(
        audit = true,
        actor = %actor,
        action = "relayer.toggle",
        revision = control.revision,
        enabled = body.enabled,
        "admin: relayer broadcast toggle changed"
    );
    Ok(Json(status_json(&state, control)))
}

#[derive(Debug, Deserialize)]
pub struct SignerBody {
    pub preference: SignerPreference,
}

pub async fn relayer_signer(
    State(state): State<SharedState>,
    admin: RequireAdmin,
    body: Result<Json<SignerBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let actor = admin.principal();
    let Json(body) = body.map_err(|e| ApiError::MalformedBody(e.body_text()))?;
    let control = state
        .relayer_control
        .set_signer(body.preference, actor)
        .await?;
    tracing::info!(
        audit = true,
        actor = %actor,
        action = "relayer.signer",
        revision = control.revision,
        preference = ?body.preference,
        "admin: relayer signer preference changed"
    );
    Ok(Json(status_json(&state, control)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forbidden(r: Result<(), ApiError>) -> bool {
        matches!(r, Err(ApiError::Forbidden(_)))
    }

    #[test]
    fn unset_token_fails_closed() {
        assert!(forbidden(check_bearer(None, None)));
        assert!(forbidden(check_bearer(None, Some("anything"))));
        assert!(forbidden(check_bearer(Some(""), Some(""))));
    }

    #[test]
    fn unset_token_names_the_env_var() {
        let err = check_bearer(None, Some("anything")).unwrap_err();
        assert!(
            matches!(err, ApiError::Forbidden(m) if m == "Admin controls are disabled (CATALYRST_ECONOMY_ADMIN_TOKEN is unset).")
        );
    }

    #[test]
    fn missing_or_wrong_bearer_is_forbidden() {
        assert!(forbidden(check_bearer(Some("secret"), None)));
        assert!(forbidden(check_bearer(Some("secret"), Some("wrong"))));
        assert!(forbidden(check_bearer(
            Some("secret"),
            Some("secretsecret")
        )));
        let err = check_bearer(Some("secret"), Some("wrong")).unwrap_err();
        assert!(
            matches!(err, ApiError::Forbidden(m) if m == "Invalid or missing admin bearer token.")
        );
    }

    #[test]
    fn matching_bearer_is_allowed() {
        assert!(check_bearer(Some("secret"), Some("secret")).is_ok());
    }

    #[test]
    fn bearer_token_parses_scheme() {
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer tok123".parse().unwrap());
        assert_eq!(bearer_token(&h), Some("tok123"));
        let mut h2 = HeaderMap::new();
        h2.insert("authorization", "Basic tok123".parse().unwrap());
        assert_eq!(bearer_token(&h2), None);
    }
}
