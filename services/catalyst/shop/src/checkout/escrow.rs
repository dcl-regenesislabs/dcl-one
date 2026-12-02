use alloy_primitives::Address;
use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::checkout::calls::{
    BrokerCall, build_reclaim, build_release, parse_address, parse_token_id,
};
use crate::checkout::claims::{EscrowActionClaim, claim_escrow_action};
use crate::checkout::recorded::{self, Ledger};
use crate::evm::SharedState;
use crate::evm::errors::ApiError;
use crate::evm::handlers::admin::require_admin;
use crate::evm::handlers::{idempotency_key, require_broadcast_enabled};
use crate::types::chain_id_column;

#[derive(Debug, Clone, Copy)]
enum EscrowAction {
    Reclaim,
    Release,
}

impl EscrowAction {
    fn as_str(self) -> &'static str {
        match self {
            EscrowAction::Reclaim => "reclaim",
            EscrowAction::Release => "release",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReclaimBody {
    pub collection: String,

    pub token_id: String,

    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseBody {
    pub collection: String,

    pub token_id: String,

    pub buyer: String,

    #[serde(default)]
    pub idempotency_key: Option<String>,
}

pub async fn reclaim(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Result<Json<ReclaimBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&state, &headers)?;
    let Json(body) = body.map_err(|e| ApiError::MalformedBody(e.body_text()))?;

    let collection = parse_address("collection", &body.collection)?;
    let token_id = parse_token_id(&body.token_id)?;
    let escrow = resolve_escrow(&state)?;
    let signer = resolve_signer(&state).await?;
    let idem = idempotency_key(&headers, body.idempotency_key.as_deref());

    let call = build_reclaim(escrow, collection, token_id);
    let tx_hash = broadcast_action(
        &state,
        signer,
        EscrowAction::Reclaim,
        call,
        ActionTarget {
            escrow,
            collection_hex: &collection_hex(collection),
            token_id_text: &token_id.to_string(),
            buyer_hex: None,
        },
        idem.as_deref(),
    )
    .await?;

    Ok(Json(
        json!({ "ok": true, "status": "sent", "txHash": tx_hash }),
    ))
}

pub async fn release(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Result<Json<ReleaseBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&state, &headers)?;
    let Json(body) = body.map_err(|e| ApiError::MalformedBody(e.body_text()))?;

    let collection = parse_address("collection", &body.collection)?;
    let token_id = parse_token_id(&body.token_id)?;
    let buyer = parse_address("buyer", &body.buyer)?;
    let escrow = resolve_escrow(&state)?;
    let signer = resolve_signer(&state).await?;
    let idem = idempotency_key(&headers, body.idempotency_key.as_deref());

    let call = build_release(escrow, collection, token_id, buyer);
    let tx_hash = broadcast_action(
        &state,
        signer,
        EscrowAction::Release,
        call,
        ActionTarget {
            escrow,
            collection_hex: &collection_hex(collection),
            token_id_text: &token_id.to_string(),
            buyer_hex: Some(&format!("{buyer:#x}")),
        },
        idem.as_deref(),
    )
    .await?;

    Ok(Json(
        json!({ "ok": true, "status": "sent", "txHash": tx_hash }),
    ))
}

fn collection_hex(collection: Address) -> String {
    format!("{collection:#x}")
}

fn resolve_escrow(state: &SharedState) -> Result<Address, ApiError> {
    let raw = state
        .settings
        .landiler_escrow_address
        .as_deref()
        .ok_or_else(|| {
            ApiError::RelayerUnavailable(
                "LANDILER_ESCROW_ADDRESS is not configured; escrow reclaim/release is unavailable."
                    .into(),
            )
        })?;
    parse_address("LANDILER_ESCROW_ADDRESS", raw).map_err(|_| {
        ApiError::Internal("LANDILER_ESCROW_ADDRESS is set but is not a valid address".into())
    })
}

async fn resolve_signer(
    state: &SharedState,
) -> Result<&crate::evm::signer::DirectSigner, ApiError> {
    require_broadcast_enabled(state, "escrow actions").await?;
    state.transaction.direct_signer().map(|s| s.as_ref()).ok_or_else(|| {
        ApiError::RelayerUnavailable(
            "Escrow actions require the direct JSON-RPC signer (set META_TX_BROADCAST_ENABLED=true with RELAYER_PRIVATE_KEY_FILE + RPC_ENDPOINT_POLYGON).".into(),
        )
    })
}

struct ActionTarget<'a> {
    escrow: Address,
    collection_hex: &'a str,
    token_id_text: &'a str,
    buyer_hex: Option<&'a str>,
}

async fn broadcast_action(
    state: &SharedState,
    signer: &crate::evm::signer::DirectSigner,
    action: EscrowAction,
    call: BrokerCall,
    target: ActionTarget<'_>,
    idem: Option<&str>,
) -> Result<String, ApiError> {
    let ActionTarget {
        escrow,
        collection_hex,
        token_id_text,
        buyer_hex,
    } = target;
    let escrow_hex = format!("{escrow:#x}");
    let chain_id = chain_id_column(state.settings.collections_chain_id)?;

    // The claim time fences this caller's record and failure mark: a row
    // re-armed by another caller since then is not this caller's to send.
    let claimed_at = crate::evm::now();
    let id = match idem {
        Some(key) => {
            let request = EscrowActionClaim {
                key,
                action: action.as_str(),
                collection: collection_hex,
                token_id: token_id_text,
                buyer: buyer_hex,
                escrow_address: &escrow_hex,
                chain_id,
            };
            let claim = claim_escrow_action(&state.pool, &request, claimed_at).await?;

            // A re-armed claim reports the status it had before (`error`, or
            // `pending` for a stale claim taken over) and is this caller's
            // to send.
            if claim.rearmed {
                tracing::info!(idempotency_key = %key, action = action.as_str(), prior = claim.status(), "re-arming escrow action (its prior attempt failed or stopped before its record, or was released as dead)");
            } else if !claim.claimed {
                match claim.status() {
                    "sent" => {
                        let tx_hash = claim.tx_hash.ok_or_else(|| {
                            ApiError::Internal(format!(
                                "escrow action for idempotencyKey {key:?} is 'sent' but has no recorded txHash"
                            ))
                        })?;
                        tracing::info!(idempotency_key = %key, tx_hash = %tx_hash, action = action.as_str(), "escrow action idempotent replay \u{2192} returning recorded txHash");
                        return Ok(tx_hash);
                    }

                    "error" | "pending" => {
                        return Err(refuse_unrearmed(&state.pool, &request).await?);
                    }

                    status => {
                        return Err(ApiError::Conflict(format!(
                            "an escrow {} for idempotencyKey {key:?} is in flight (status {status:?}); not re-broadcasting \u{2014} poll the recorded action or reconcile rather than retrying",
                            action.as_str()
                        )));
                    }
                }
            }
            recorded::id_of(&state.pool, Ledger::EscrowActions, key).await?
        }
        // Without a key the row is inserted `pending` first, so the
        // transaction is still recorded before it is sent. Such a row can
        // never be claimed again; the reconciler marks it `error` once it is
        // left `pending` with nothing recorded past the takeover delay.
        None => {
            sqlx::query_scalar(
                "INSERT INTO shop.escrow_actions \
                 (action, collection, token_id, buyer, escrow_address, chain_id, status, write_ahead, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, 'pending', true, $7, $7) RETURNING id",
            )
            .bind(action.as_str())
            .bind(collection_hex)
            .bind(token_id_text)
            .bind(buyer_hex)
            .bind(&escrow_hex)
            .bind(chain_id)
            .bind(claimed_at)
            .fetch_one(&state.pool)
            .await?
        }
    };
    let tx_hash = recorded::send_recorded(
        &state.pool,
        signer,
        Ledger::EscrowActions,
        id,
        claimed_at,
        call,
    )
    .await?;

    tracing::info!(
        action = action.as_str(),
        tx_hash = %tx_hash,
        collection = %collection_hex,
        escrow = %escrow_hex,
        "escrow action recorded + broadcast"
    );
    Ok(tx_hash)
}

/// The 409 for a keyed claim whose `error` or `pending` row was not re-armed,
/// read from the row as it stands: claimed for another action or item,
/// claimed under another escrow address (the configured one changed), a
/// `pending` row kept from before write-ahead claims (it may have been sent,
/// so only an operator settles it), re-armed by another request, or a claim
/// still in flight.
async fn refuse_unrearmed(
    pool: &sqlx::PgPool,
    claim: &EscrowActionClaim<'_>,
) -> Result<ApiError, ApiError> {
    let key = claim.key;
    let action = claim.action;
    let row: Option<(bool, Option<String>, bool, String)> = sqlx::query_as(
        "SELECT action = $2 AND collection IS NOT DISTINCT FROM $3 AND token_id IS NOT DISTINCT FROM $4 \
                AND buyer IS NOT DISTINCT FROM $5, \
                escrow_address, write_ahead, status \
         FROM shop.escrow_actions WHERE idempotency_key = $1",
    )
    .bind(key)
    .bind(action)
    .bind(claim.collection)
    .bind(claim.token_id)
    .bind(claim.buyer)
    .fetch_optional(pool)
    .await?;
    let Some((same_item, escrow_address, write_ahead, status)) = row else {
        return Ok(ApiError::Conflict(format!(
            "an escrow {action} for idempotencyKey {key:?} is in flight; not re-broadcasting \u{2014} retry after it settles"
        )));
    };
    Ok(ApiError::Conflict(if !same_item {
        format!(
            "idempotencyKey {key:?} was claimed for another escrow action or item; use a new key for this {action}"
        )
    } else if escrow_address.as_deref() != Some(claim.escrow_address) {
        format!(
            "idempotencyKey {key:?} was claimed under escrow address {}, not the configured {} (the escrow address changed); nothing was sent \u{2014} reconcile the old row manually and use a new key",
            escrow_address.as_deref().unwrap_or("(none)"),
            claim.escrow_address
        )
    } else if status == "pending" && !write_ahead {
        format!(
            "an escrow {action} for idempotencyKey {key:?} is pending from before claims recorded their transaction first; it may have been sent and needs manual reconciliation (see DATABASE.md, \"Recorded escrow actions and NAME transfers\")"
        )
    } else if status == "error" {
        format!(
            "an escrow {action} for idempotencyKey {key:?} was re-armed by another request; not re-broadcasting \u{2014} retry after it settles"
        )
    } else {
        format!(
            "an escrow {action} for idempotencyKey {key:?} is in flight (status {status:?}); not re-broadcasting \u{2014} retry after it settles"
        )
    }))
}
