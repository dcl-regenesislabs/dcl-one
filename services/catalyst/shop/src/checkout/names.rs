use alloy_primitives::{Address, U256};
use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};

use super::broker::{rebroadcast_recorded_buy, send_recorded_buy};
use crate::checkout::calls::{
    PurchaseMode, build_mana_approve, build_name_mint, build_name_secondary, build_name_transfer,
    minted_token_id_from_logs, parse_address, parse_token_id, parse_wei, parse_wei_allow_zero,
};
use crate::checkout::claims::{
    BrokerPurchaseClaim, Claim, NameTransferClaim, claim_broker_purchase, claim_name_transfer,
};
use crate::checkout::recorded::{
    self, DEAD_CONFIRM_SECS, DEAD_RELEASE_MAX_AGE_DAYS, Ledger, Recheck,
};
use crate::evm::SharedState;
use crate::evm::contracts_addrs::NameContracts;
use crate::evm::errors::ApiError;
use crate::evm::handlers::admin::require_admin;
use crate::evm::handlers::{idempotency_key, require_broadcast_enabled};
use crate::evm::signer::{DirectSigner, ReceiptOutcome};
use crate::types::chain_id_column;

fn name_mint_price() -> U256 {
    U256::from(100_000_000_000_000_000_000u128)
}

async fn eth_signer(state: &SharedState) -> Result<&DirectSigner, ApiError> {
    require_broadcast_enabled(state, "name operations").await?;
    state
        .eth_signer
        .as_ref()
        .map(|s| s.as_ref())
        .ok_or_else(|| {
            ApiError::RelayerUnavailable(format!(
                "Name operations require the Ethereum signer, which is {}; nothing was broadcast.",
                state.settings.names_signer_absence()
            ))
        })
}

fn name_contracts(state: &SharedState) -> Result<NameContracts, ApiError> {
    let chain_id = state.settings.names_chain_id;
    NameContracts::for_chain(chain_id).ok_or_else(|| {
        ApiError::InvalidTransaction(format!(
            "no Decentraland NAME contracts known for chain {chain_id}"
        ))
    })
}

fn enforce_names_price_cap(state: &SharedState, price_wei: U256) -> Result<(), ApiError> {
    let Some(cap) = state.settings.names_max_price_wei else {
        return Ok(());
    };
    if price_wei > cap {
        return Err(ApiError::Forbidden(format!(
            "name price {price_wei} wei exceeds the configured NAMES_MAX_PRICE_WEI cap {cap}; raise the cap if intentional"
        )));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameBuyBody {
    pub mode: String,

    #[serde(default)]
    pub name: Option<String>,

    #[serde(default)]
    pub token_id: Option<String>,

    #[serde(default)]
    pub price_wei: Option<String>,

    pub buyer_address: String,

    #[serde(default)]
    pub beneficiary_address: Option<String>,

    #[serde(default)]
    pub idempotency_key: Option<String>,

    /// The credits debit this buy settles, in US cents.
    #[serde(default)]
    pub charge_cents: Option<i64>,
}

pub async fn buy(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Result<Json<NameBuyBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&state, &headers)?;
    let Json(body) = body.map_err(|e| ApiError::MalformedBody(e.body_text()))?;

    let mode = PurchaseMode::parse_name(body.mode.trim())?;
    let contracts = name_contracts(&state)?;
    let registrar = contracts.registrar;
    let buyer = parse_address("buyerAddress", &body.buyer_address)?;
    let chain_id = state.settings.names_chain_id;

    let signer = eth_signer(&state).await?;
    let relayer = signer.relayer_address();

    let beneficiary = match (mode, body.beneficiary_address.as_deref()) {
        (PurchaseMode::NameMint, Some(b)) => parse_address("beneficiaryAddress", b)?,
        (PurchaseMode::NameSecondary, Some(_)) => {
            return Err(ApiError::InvalidTransaction(
                "secondary name buys always custody in the relayer (the marketplace delivers to the caller); deliver afterwards via POST /broker/names/transfer".into(),
            ))
        }
        _ => relayer,
    };

    let (call, name_for_row, token_id_for_row, price_wei) = match mode {
        PurchaseMode::NameMint => {
            let name = body
                .name
                .as_deref()
                .ok_or_else(|| ApiError::InvalidTransaction("mint requires `name`".into()))?;
            let price = name_mint_price();
            if let Some(p) = body.price_wei.as_deref()
                && parse_wei_allow_zero("priceWei", p)? != price
            {
                return Err(ApiError::InvalidTransaction(format!(
                    "mint price is fixed by DCLControllerV2 at {price} wei (100 MANA); got {p:?}"
                )));
            }
            enforce_names_price_cap(&state, price)?;
            (
                build_name_mint(&contracts, name, beneficiary)?,
                Some(name.to_string()),
                None,
                price,
            )
        }
        _ => {
            let token_id_raw = body.token_id.as_deref().ok_or_else(|| {
                ApiError::InvalidTransaction("secondary name buy requires `tokenId`".into())
            })?;
            let token_id = parse_token_id(token_id_raw)?;
            let price_raw = body.price_wei.as_deref().ok_or_else(|| {
                ApiError::InvalidTransaction("secondary name buy requires `priceWei`".into())
            })?;
            let price = parse_wei("priceWei", price_raw)?;
            enforce_names_price_cap(&state, price)?;
            (
                build_name_secondary(&contracts, token_id, price),
                None,
                Some(token_id.to_string()),
                price,
            )
        }
    };

    let name_token_id = match mode {
        PurchaseMode::NameMint => {
            crate::types::NameLabel::parse(body.name.as_deref().unwrap_or_default())
                .map(|label| label.token_id())
                .map_err(|e| ApiError::InvalidTransaction(format!("invalid NAME: {e}")))?
        }
        _ => parse_token_id(body.token_id.as_deref().unwrap_or_default())?,
    };
    let registered =
        crate::guards::broker::name_registration(signer, registrar, chain_id, name_token_id).await;
    crate::guards::broker::guard_name_buy(crate::guards::broker::NameBuyFacts {
        chain_id,
        buyer,
        mode,
        registrar,
        controller: contracts.controller_v2,
        legacy_marketplace: contracts.marketplace,
        label: body.name.as_deref(),
        token_id: token_id_for_row
            .as_deref()
            .map(parse_token_id)
            .transpose()?,
        price_wei,
        registered,
        charge_cents: body.charge_cents,
    })?;

    let Some(key) = idempotency_key(&headers, body.idempotency_key.as_deref()) else {
        return Err(ApiError::InvalidTransaction(
            "Idempotency-Key is required for name buys (funds safety: it prevents a retry from re-buying)".into(),
        ));
    };

    let registrar_hex = format!("{registrar:#x}");
    let custody_hex = format!("{beneficiary:#x}");
    let buyer_hex = format!("{buyer:#x}");

    let claimed_at = crate::evm::now();
    let claim = claim_broker_purchase(
        &state.pool,
        &BrokerPurchaseClaim {
            key: &key,
            collection: &registrar_hex,
            item_id: name_for_row.as_deref(),
            token_id: token_id_for_row.as_deref(),
            buyer_address: &buyer_hex,
            escrow_address: &custody_hex,
            price_wei: &price_wei.to_string(),
            chain_id: chain_id_column(chain_id)?,
            mode: mode.as_str(),
            trade_hashed_signature: None,
            usd_amount_wei: None,
            mana_usd_rate_wei: None,
        },
        claimed_at,
    )
    .await?;

    let tx_hash = if claim.claimed || claim.rearmed {
        let tx = send_recorded_buy(&state, signer, &key, claimed_at, call).await?;
        confirm_name_buy(&state, signer, &key, mode, registrar, beneficiary, &tx).await?;
        tx
    } else {
        resume_name_buy(&state, signer, &key, mode, registrar, beneficiary, claim).await?
    };

    tracing::info!(
        idempotency_key = %key,
        tx_hash = %tx_hash,
        mode = mode.as_str(),
        registrar = %registrar_hex,
        custody = %custody_hex,
        buyer = %buyer_hex,
        "name buy confirmed"
    );

    Ok(Json(json!({
        "ok": true,
        "txHash": tx_hash,
        "mode": mode.as_str(),
    })))
}

async fn confirm_name_buy(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
    mode: PurchaseMode,
    registrar: Address,
    beneficiary: Address,
    tx: &str,
) -> Result<(), ApiError> {
    let (outcome, logs) = signer.await_receipt_detailed(tx).await?;
    match outcome {
        ReceiptOutcome::Confirmed => {
            let minted = match mode {
                PurchaseMode::NameMint => minted_token_id_from_logs(&logs, registrar, beneficiary),
                _ => None,
            };
            sqlx::query(
                "UPDATE shop.broker_purchases SET status = 'confirmed', minted_token_id = COALESCE($2, minted_token_id), updated_at = timezone('UTC', now()) \
                 WHERE idempotency_key = $1",
            )
            .bind(key)
            .bind(minted.map(|t| t.to_string()))
            .execute(&state.pool)
            .await?;
            Ok(())
        }
        ReceiptOutcome::Reverted => {
            set_buy_status_if(state, key, "sent", "reverted").await;
            Err(ApiError::RelayReverted(format!(
                "name buy tx {tx} reverted on-chain; no MANA spent, no NAME acquired"
            )))
        }
        ReceiptOutcome::Pending => Err(ApiError::RelayerTimeout(format!(
            "name buy tx {tx} not yet mined; not confirming \u{2014} retry/reconcile to settle"
        ))),
    }
}

async fn resume_name_buy(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
    mode: PurchaseMode,
    registrar: Address,
    beneficiary: Address,
    claim: Claim,
) -> Result<String, ApiError> {
    let tx_hash = claim.tx_hash.clone();

    match claim.status() {
        "confirmed" => {
            let tx = tx_hash.ok_or_else(|| {
                ApiError::Internal(format!("name buy {key:?} is 'confirmed' without a tx_hash"))
            })?;
            tracing::info!(idempotency_key = %key, tx_hash = %tx, "name buy idempotent replay -> recorded txHash");
            Ok(tx)
        }
        "reverted" => Err(ApiError::RelayReverted(format!(
            "name buy {key:?} reverted on a prior attempt; not re-broadcasting"
        ))),
        // A claim that records its transaction before sending is re-armed by
        // the claim itself; an `error` reaching here lost a concurrent re-arm,
        // or is a claim kept from before that rule, whose failure cannot
        // prove nothing was sent.
        "error" => {
            let write_ahead: bool = sqlx::query_scalar(
                "SELECT write_ahead FROM shop.broker_purchases WHERE idempotency_key = $1",
            )
            .bind(key)
            .fetch_optional(&state.pool)
            .await?
            .unwrap_or(false);
            if write_ahead {
                return Err(ApiError::Conflict(format!(
                    "name buy {key:?} is being re-armed by a concurrent request; retry"
                )));
            }
            Err(ApiError::Conflict(format!(
                "name buy {key:?} failed under a claim that did not record its transaction \
                 before sending; it may have been broadcast, so it is not bought again \u{2014} \
                 reconcile manually"
            )))
        }
        "sent" => {
            let tx = tx_hash.ok_or_else(|| {
                ApiError::Internal(format!("name buy {key:?} is 'sent' without a tx_hash"))
            })?;
            rebroadcast_recorded_buy(state, signer, key, &tx).await?;
            confirm_name_buy(state, signer, key, mode, registrar, beneficiary, &tx).await?;
            Ok(tx)
        }
        "pending" => Err(ApiError::Conflict(format!(
            "name buy {key:?} is in flight (status 'pending'); not re-broadcasting \u{2014} retry once it settles"
        ))),
        other => Err(ApiError::Conflict(format!(
            "name buy {key:?} has unexpected status {other:?}; reconcile manually"
        ))),
    }
}

async fn set_buy_status_if(state: &SharedState, key: &str, from: &str, to: &str) {
    if let Err(e) = sqlx::query(
        "UPDATE shop.broker_purchases SET status = $3, updated_at = timezone('UTC', now()) \
         WHERE idempotency_key = $1 AND status = $2",
    )
    .bind(key)
    .bind(from)
    .bind(to)
    .execute(&state.pool)
    .await
    {
        tracing::error!(idempotency_key = %key, error = %e, "failed to mark name buy '{to}'");
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameTransferBody {
    pub token_id: String,
    pub to_address: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

pub async fn transfer(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Result<Json<NameTransferBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&state, &headers)?;
    let Json(body) = body.map_err(|e| ApiError::MalformedBody(e.body_text()))?;

    let contracts = name_contracts(&state)?;
    let registrar = contracts.registrar;
    let token_id = parse_token_id(&body.token_id)?;
    let to = parse_address("toAddress", &body.to_address)?;
    let chain_id = state.settings.names_chain_id;

    let signer = eth_signer(&state).await?;
    let relayer = signer.relayer_address();
    if to == relayer {
        return Err(ApiError::InvalidTransaction(
            "toAddress is the relayer itself; nothing to transfer".into(),
        ));
    }

    let Some(key) = idempotency_key(&headers, body.idempotency_key.as_deref()) else {
        return Err(ApiError::InvalidTransaction(
            "Idempotency-Key is required for name transfers (a retry must not double-send)".into(),
        ));
    };

    let target = TransferTarget {
        registrar: format!("{registrar:#x}"),
        token_id: token_id.to_string(),
        to_address: format!("{to:#x}"),
    };
    // The claim's database-clock stamp fences this caller's record and
    // failure mark.
    let stamped = claim_name_transfer(
        &state.pool,
        &NameTransferClaim {
            key: &key,
            registrar: &target.registrar,
            token_id: &target.token_id,
            from_address: &format!("{relayer:#x}"),
            to_address: &target.to_address,
            chain_id: chain_id_column(chain_id)?,
        },
    )
    .await?;
    let claim = stamped.claim;

    // A re-armed claim reports the status it had before (`error`, or
    // `pending` for a stale claim taken over) and is this caller's to send.
    if claim.rearmed {
        tracing::info!(idempotency_key = %key, prior = claim.status(), "re-arming name transfer (its prior attempt failed or stopped before its record, or was released as dead)");
    } else if !claim.claimed {
        let tx = resume_transfer(&state, signer, &key, claim, &target).await?;
        return Ok(Json(json!({ "ok": true, "txHash": tx })));
    }

    let claimed_at = stamped.claimed_at.ok_or_else(|| {
        ApiError::Internal(format!(
            "name transfer {key:?} was claimed without a claim stamp"
        ))
    })?;
    let call = build_name_transfer(registrar, relayer, to, token_id);
    let id = recorded::id_of(&state.pool, Ledger::NameTransfers, &key).await?;
    let tx = recorded::send_recorded(
        &state.pool,
        signer,
        Ledger::NameTransfers,
        id,
        claimed_at,
        call,
    )
    .await?;

    settle_transfer(&state, signer, &key, &tx).await?;
    tracing::info!(idempotency_key = %key, tx_hash = %tx, to = %to, "name transfer confirmed");
    Ok(Json(json!({ "ok": true, "txHash": tx })))
}

/// The registrar, token and recipient a transfer request names, as the
/// claim stores them.
struct TransferTarget {
    registrar: String,
    token_id: String,
    to_address: String,
}

/// Answers a request whose claim found its key already held and did not
/// re-arm it: a replay of the recorded transfer, or a 409.
async fn resume_transfer(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
    claim: Claim,
    target: &TransferTarget,
) -> Result<String, ApiError> {
    let tx_hash = claim.tx_hash.clone();

    match claim.status() {
        "confirmed" => {
            let tx = tx_hash.ok_or_else(|| {
                ApiError::Internal(format!(
                    "name transfer {key:?} is 'confirmed' without a tx_hash"
                ))
            })?;
            tracing::info!(idempotency_key = %key, tx_hash = %tx, "name transfer idempotent replay -> recorded txHash");
            Ok(tx)
        }
        "reverted" => Err(ApiError::RelayReverted(format!(
            "name transfer {key:?} reverted on a prior attempt; not re-broadcasting"
        ))),
        "sent" => {
            let tx = tx_hash.ok_or_else(|| {
                ApiError::Internal(format!("name transfer {key:?} is 'sent' without a tx_hash"))
            })?;
            recheck_transfer(state, signer, key, &tx).await?;
            settle_transfer(state, signer, key, &tx).await?;
            Ok(tx)
        }
        // Not re-armed: either the row names another transfer, or another
        // caller holds the claim (a fresh `pending`, a concurrent re-arm, or
        // a `pending` kept from before write-ahead claims, never taken over).
        "error" | "pending" => {
            let row: Option<(bool, bool, String)> = sqlx::query_as(
                "SELECT registrar = $2 AND token_id = $3 AND to_address = $4, write_ahead, status \
                 FROM shop.name_transfers WHERE idempotency_key = $1",
            )
            .bind(key)
            .bind(&target.registrar)
            .bind(&target.token_id)
            .bind(&target.to_address)
            .fetch_optional(&state.pool)
            .await?;
            Err(ApiError::Conflict(match row {
                Some((false, _, _)) => format!(
                    "name transfer {key:?} was claimed for another registrar, token or \
                     recipient; use a new key for this transfer"
                ),
                Some((true, false, status)) if status == "pending" => format!(
                    "name transfer {key:?} is pending from before claims recorded their \
                     transaction first; it may have been sent and needs manual reconciliation \
                     (see DATABASE.md, \"Recorded NAME transfers\")"
                ),
                Some((true, _, status)) if status == "error" => format!(
                    "name transfer {key:?} was re-armed by another request; retry once it settles"
                ),
                Some((_, _, status)) => format!(
                    "name transfer {key:?} is in flight (status {status:?}); retry once it settles"
                ),
                None => format!("name transfer {key:?} is in flight; retry once it settles"),
            }))
        }
        other => Err(ApiError::Conflict(format!(
            "name transfer {key:?} has unexpected status {other:?}; reconcile manually"
        ))),
    }
}

/// Re-sends a recorded transfer's bytes (a transfer recorded without them
/// is left to its receipt). One that can never mine is released after two
/// dead looks, and this call answers 409: the next request with the key
/// transfers again.
async fn recheck_transfer(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
    tx: &str,
) -> Result<(), ApiError> {
    let row: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT id, signed_tx FROM shop.name_transfers WHERE idempotency_key = $1 AND tx_hash = $2",
    )
    .bind(key)
    .bind(tx)
    .fetch_optional(&state.pool)
    .await?;
    let Some((id, Some(raw))) = row else {
        return Ok(());
    };
    match recorded::recheck(&state.pool, signer, Ledger::NameTransfers, id, tx, &raw).await? {
        Recheck::Alive => Ok(()),
        Recheck::FirstDeadLook => Err(ApiError::RelayerTimeout(format!(
            "name transfer {key:?}'s recorded transaction {tx} looks dead; a retry at least \
             {DEAD_CONFIRM_SECS} s later confirms it before anything is released"
        ))),
        Recheck::Released => Err(ApiError::Conflict(format!(
            "name transfer {key:?}'s recorded transaction {tx} can never mine (a finalized \
             transaction holds its nonce); nothing moved, and the next request with this key \
             transfers again"
        ))),
        Recheck::TooOld => Err(ApiError::Conflict(format!(
            "name transfer {key:?}'s recorded transaction {tx} looks dead, but the claim is \
             older than {DEAD_RELEASE_MAX_AGE_DAYS} days \u{2014} reconcile manually"
        ))),
        Recheck::Moved => Err(ApiError::Conflict(format!(
            "name transfer {key:?} changed state concurrently; retry"
        ))),
    }
}

async fn settle_transfer(
    state: &SharedState,
    signer: &DirectSigner,
    key: &str,
    tx: &str,
) -> Result<(), ApiError> {
    match signer.await_receipt(tx).await? {
        ReceiptOutcome::Confirmed => {
            set_transfer_status_if(state, key, tx, "confirmed").await;
            Ok(())
        }
        ReceiptOutcome::Reverted => {
            set_transfer_status_if(state, key, tx, "reverted").await;
            Err(ApiError::RelayReverted(format!(
                "name transfer tx {tx} reverted on-chain (NAME still in relayer custody)"
            )))
        }
        ReceiptOutcome::Pending => Err(ApiError::RelayerTimeout(format!(
            "name transfer tx {tx} not yet mined; retry to settle"
        ))),
    }
}

/// Settles the `sent` transfer recorded under `key` with transaction `tx`;
/// a row since released and sent again with another transaction is left
/// alone.
async fn set_transfer_status_if(state: &SharedState, key: &str, tx: &str, to: &str) {
    if let Err(e) = sqlx::query(
        "UPDATE shop.name_transfers SET status = $3, dead_seen_at = NULL, \
         updated_at = timezone('UTC', now()) \
         WHERE idempotency_key = $1 AND status = 'sent' AND tx_hash = $2",
    )
    .bind(key)
    .bind(tx)
    .bind(to)
    .execute(&state.pool)
    .await
    {
        tracing::error!(idempotency_key = %key, error = %e, "failed to mark name transfer '{to}'");
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveManaBody {
    pub spender: String,
    #[serde(default)]
    pub amount_wei: Option<String>,
}

pub async fn approve_mana(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Result<Json<ApproveManaBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&state, &headers)?;
    let Json(body) = body.map_err(|e| ApiError::MalformedBody(e.body_text()))?;

    let contracts = name_contracts(&state)?;
    let spender = match body.spender.trim() {
        "controller" => contracts.controller_v2,
        "marketplace" => contracts.marketplace,
        other => {
            return Err(ApiError::InvalidTransaction(format!(
                "invalid spender {other:?}: expected \"controller\" or \"marketplace\""
            )));
        }
    };
    let amount = match body.amount_wei.as_deref() {
        Some(raw) => parse_wei("amountWei", raw)?,
        None => U256::MAX,
    };

    let signer = eth_signer(&state).await?;
    let call = build_mana_approve(contracts.mana_token, spender, amount);
    let tx = signer.send_direct_call(call.to, call.data).await?;

    match signer.await_receipt(&tx).await? {
        ReceiptOutcome::Confirmed => {
            tracing::info!(tx_hash = %tx, spender = %spender, "MANA approve confirmed on names chain");
            Ok(Json(json!({ "ok": true, "txHash": tx })))
        }
        ReceiptOutcome::Reverted => Err(ApiError::RelayReverted(format!(
            "MANA approve tx {tx} reverted on-chain"
        ))),
        ReceiptOutcome::Pending => Err(ApiError::RelayerTimeout(format!(
            "MANA approve tx {tx} not yet mined; check before retrying"
        ))),
    }
}
