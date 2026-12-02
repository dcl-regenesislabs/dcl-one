use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::evm::SharedState;
use crate::evm::errors::ApiError;
use crate::evm::transaction::{
    MetaTxSender, ReservationDisposition, TransactionData, TransactionRow, VerifiedSignature,
    is_paid_call, meta_tx_inner_call, parse_send_transaction_request, reservation_disposition,
};
use crate::evm::upstream::UpstreamForwarder;
use crate::shared::auth_relays::{
    self, Claim, Refusal, RelayClaim, RelayState, RelayedCall, Settled,
};

/// `POST /transactions`. An error answered before anything was sent, or after a send attempt
/// that proves nothing went out, carries `"not_sent": true`: the only evidence a client takes
/// that it may release the buyer's credit and sign again. Every other failure, and every answer
/// forwarded from an upstream relay, is answered without it.
pub async fn send_transaction(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    match relay(&state, &headers, body).await {
        Ok(response) => response,
        Err(Failure::NotSent(err)) => err.into_not_sent_response(),
        Err(Failure::MaybeSent(err)) => err.into_response(),
    }
}

enum Failure {
    /// Nothing was sent: no send was attempted, or the attempt proves nothing went out.
    NotSent(ApiError),
    /// The transaction may be out.
    MaybeSent(ApiError),
}

async fn relay(
    state: &SharedState,
    headers: &HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Failure> {
    use Failure::NotSent;
    let body = body.map_err(|e| NotSent(ApiError::MalformedBody(e.body_text())))?;
    let tx = parse_send_transaction_request(&body).map_err(NotSent)?;
    let named = named_request(headers).map_err(NotSent)?;
    // A later post of a request already relayed is answered from its claim before anything reads
    // the chain's current state: once the first call is mined its nonce is spent, so the same
    // signed call, or another signature over that nonce, would read as a refused signature.
    if let Some(request_id) = named.as_deref()
        && let Some(answer) = recovered(state, request_id, &tx).await.map_err(NotSent)?
    {
        return answer;
    }

    let (sender, verified) = state
        .transaction
        .check_data(&state.settings, &state.contracts, &tx)
        .await
        .map_err(NotSent)?;

    crate::guards::relay::guard_meta_transaction(
        &state.pool,
        state.settings.collections_chain_id,
        sender.as_str(),
        &tx.params[0],
        &tx.params[1],
    )
    .await
    .map_err(NotSent)?;

    let session_id = uuid::Uuid::new_v4().to_string();

    // The approval request the call answers, when the post names one: claimed before any quota
    // or send, so that of its posts, from any device, at most one is ever sent.
    let claim = match named {
        None => None,
        Some(request_id) => {
            match claim_request(state, request_id, &tx, &sender, verified, &session_id).await? {
                Claimed::Taken(claim) => Some(claim),
                Claimed::Answer(response) => return Ok(response),
            }
        }
    };
    let claim = claim.as_ref();

    // Sales and credits spends are never held back by the free-call budget.
    let reserved = if is_paid_call(&state.settings, &tx) {
        state
            .transaction
            .reserve_quota(
                state.settings.max_transactions_per_day,
                &sender,
                &session_id,
                state.settings.collections_chain_id,
                &tx.params[0],
                crate::evm::now(),
            )
            .await
    } else {
        state
            .transaction
            .reserve_free_call(
                state.settings.max_transactions_per_day,
                state.settings.max_relayed_transactions_per_day,
                &sender,
                &session_id,
                state.settings.collections_chain_id,
                &tx.params[0],
                crate::evm::now(),
            )
            .await
    };
    if let Err(err) = reserved {
        settle_claim(state, claim, Settled::Released).await;
        return Err(NotSent(err));
    }

    let authorized = match state.transaction.authorize_relay().await {
        Ok(authorized) => authorized,
        Err(err) => return Err(failed_send(state, &session_id, &sender, claim, err).await),
    };
    if let Some(upstream) = authorized.upstream() {
        return forward_upstream(state, upstream, headers, &body, &sender, &session_id, claim)
            .await;
    }

    let tx_hash = match authorized.send(&tx).await {
        Ok(hash) => hash,
        Err(err) => return Err(failed_send(state, &session_id, &sender, claim, err).await),
    };

    record_relay_hash(state, &session_id, claim, &tx_hash).await;
    Ok(Json(json!({ "ok": true, "txHash": tx_hash })).into_response())
}

/// The claim this relay holds on an approval request for its call.
struct RequestClaim {
    request_id: String,
    /// The relay session's id: only it settles the claim.
    token: String,
}

enum Claimed {
    /// The request is this call's to relay.
    Taken(RequestClaim),
    /// Another post's call for the request was sent: its hash, and nothing is sent again.
    Answer(Response),
}

/// The approval request a post names ([`auth_relays::HEADER`]), as its canonical id; `None`
/// when it names none.
fn named_request(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(named) = headers.get(auth_relays::HEADER) else {
        return Ok(None);
    };
    named
        .to_str()
        .ok()
        .and_then(|v| uuid::Uuid::parse_str(v.trim()).ok())
        .map(|id| Some(id.hyphenated().to_string()))
        .ok_or_else(|| {
            ApiError::InvalidTransaction(format!(
                "Invalid {}: an approval request's id is a UUID.",
                auth_relays::HEADER
            ))
        })
}

/// What a post is answered for a request another post holds: the first call's hash once it is
/// sent (`200`, `deduplicated`, `same_call` saying whether it was this very signed call), or
/// `relay_in_flight` / `relay_unknown` (`409`, without `not_sent`: the request's call may land).
/// Nothing is sent for it.
fn held_answer(request_id: &str, held: RelayClaim, call_hash: &str) -> Result<Response, Failure> {
    match (held.state, held.tx_hash) {
        (RelayState::Sent, Some(hash)) => Ok(Json(json!({
            "ok": true,
            "txHash": hash,
            "deduplicated": true,
            "same_call": held.call_hash == call_hash,
        }))
        .into_response()),
        (RelayState::InFlight, _) => Err(Failure::MaybeSent(ApiError::RelayInFlight(format!(
            "The approval request {request_id} is being sent by another post. This call was not \
             sent."
        )))),
        _ => Err(Failure::MaybeSent(ApiError::RelayUnknown(format!(
            "The approval request {request_id} was relayed by another post whose outcome is \
             unknown. This call was not sent."
        )))),
    }
}

/// A post of a request that is already claimed, answered from the claim without reading the
/// chain: when it is signed by the request's sender for the call the request reviewed, its
/// signature authenticated against what the claim's own call was verified against (the same
/// nonce and domain). `None` when the request is not claimed, or the post is not authenticated
/// so: it then goes through every check, as a new call would.
async fn recovered(
    state: &SharedState,
    request_id: &str,
    tx: &TransactionData,
) -> Result<Option<Result<Response, Failure>>, ApiError> {
    let Some(recovery) = auth_relays::recover(&state.pool, request_id).await? else {
        return Ok(None);
    };
    let (contract, calldata) = (&tx.params[0], &tx.params[1]);
    let Some(inner) = meta_tx_inner_call(calldata) else {
        return Ok(None);
    };
    let Some(sender) = recovery.sender.as_deref() else {
        return Ok(None);
    };
    let authentic = auth_relays::reviewed_call(contract, &inner) == recovery.claim.reviewed_call
        && VerifiedSignature::decode(&recovery.verified_as)
            .is_some_and(|verified| verified.authenticates(calldata, sender));
    if !authentic {
        return Ok(None);
    }
    let call_hash = auth_relays::call_hash(sender, contract, calldata);
    Ok(Some(held_answer(request_id, recovery.claim, &call_hash)))
}

/// Claims the approval request `request_id` for the post's call.
///
/// Only a call this node verified the signature of itself can claim a request: a node that
/// leaves the check to an upstream relay refuses, before any write. Another post holding the
/// request answers for this one ([`held_answer`]). A request that cannot be claimed for this call
/// (none open, another sender, another call, answered without a relay) is refused with
/// `not_sent`, and nothing is reserved.
async fn claim_request(
    state: &SharedState,
    request_id: String,
    tx: &TransactionData,
    sender: &MetaTxSender,
    verified: Option<VerifiedSignature>,
    session_id: &str,
) -> Result<Claimed, Failure> {
    use Failure::NotSent;
    let Some(verified) = verified else {
        return Err(NotSent(ApiError::RelayerUnavailable(
            "This node does not verify meta-transaction signatures itself, so it relays no call \
             for an approval request."
                .into(),
        )));
    };
    let (contract, calldata) = (&tx.params[0], &tx.params[1]);
    let inner = meta_tx_inner_call(calldata).ok_or_else(|| {
        NotSent(ApiError::InvalidTransaction(
            "Invalid transaction data. The executeMetaTransaction calldata could not be decoded."
                .into(),
        ))
    })?;
    let call_hash = auth_relays::call_hash(sender.as_str(), contract, calldata);
    let claimed = auth_relays::claim(
        &state.pool,
        &auth_relays::CallClaim {
            request_id: &request_id,
            sender: sender.as_str(),
            call: RelayedCall {
                contract,
                inner: &inner,
                chain_id: state.settings.collections_chain_id,
            },
            call_hash: &call_hash,
            token: session_id,
            verified_as: &verified.encode(),
            ceiling: chrono::TimeDelta::from_std(state.settings.relay_send_ceiling())
                .unwrap_or(chrono::TimeDelta::MAX),
        },
    )
    .await
    .map_err(|e| NotSent(ApiError::Database(e)))?;
    match claimed {
        Claim::Taken => Ok(Claimed::Taken(RequestClaim {
            request_id,
            token: session_id.to_string(),
        })),
        Claim::Held(held) => held_answer(&request_id, held, &call_hash).map(Claimed::Answer),
        Claim::Refused(refusal) => Err(NotSent(match refusal {
            Refusal::NoRequest => {
                ApiError::InvalidTransaction(format!("No approval request {request_id} is open."))
            }
            Refusal::NotTheSender => ApiError::Forbidden(format!(
                "The approval request {request_id} is not {}'s to answer.",
                sender.as_str()
            )),
            Refusal::NotTheReviewedCall => ApiError::InvalidTransaction(format!(
                "The call is not the one the approval request {request_id} reviewed."
            )),
            Refusal::Answered => ApiError::RequestAnswered(format!(
                "The approval request {request_id} was already answered. Nothing was sent."
            )),
        })),
    }
}

/// Settles the approval request's claim, if the post took one, the way the call's quota slot
/// is settled. A failed write leaves it in flight: past its ceiling it reads as unknown, and the
/// request is never relayed again.
async fn settle_claim(state: &SharedState, claim: Option<&RequestClaim>, settled: Settled<'_>) {
    let Some(claim) = claim else {
        return;
    };
    if let Err(err) =
        auth_relays::settle(&state.pool, &claim.request_id, &claim.token, settled).await
    {
        tracing::error!(
            request_id = %claim.request_id,
            ?settled,
            error = %err,
            "auth relay: could not settle the approval request's claim"
        );
    }
}

/// The reservation still counts toward the buyer's quota if recording the hash fails.
/// Preserve the observed relayer outcome because the signed transaction can still land.
async fn record_relay_hash(
    state: &SharedState,
    session_id: &str,
    claim: Option<&RequestClaim>,
    tx_hash: &str,
) {
    if let Err(err) = state
        .transaction
        .confirm_reservation(session_id, tx_hash)
        .await
    {
        tracing::error!(
            %tx_hash,
            error = %err,
            "economy: could not record the relayed transaction hash on the quota reservation"
        );
    }
    settle_sent(state, claim, Some(tx_hash)).await;
}

/// Settles the claim as sent with `answer`, the hash a relayer answered, when it is one
/// (32 bytes, [`auth_relays::tx_hash`]); as unknown otherwise: a malformed or missing hash
/// names no transaction, though one may have gone out.
async fn settle_sent(state: &SharedState, claim: Option<&RequestClaim>, answer: Option<&str>) {
    match answer.and_then(auth_relays::tx_hash) {
        Some(hash) => settle_claim(state, claim, Settled::Sent(&hash)).await,
        None => settle_claim(state, claim, Settled::Unknown).await,
    }
}

/// A failed send or forward: the slot is released, and the answer says nothing was sent, only
/// for an error that proves it (`reservation_disposition`). An approval request's claim follows
/// the slot: released with it, kept as unknown with it, sent when the error carries a hash.
async fn failed_send(
    state: &SharedState,
    session_id: &str,
    sender: &MetaTxSender,
    claim: Option<&RequestClaim>,
    err: ApiError,
) -> Failure {
    if let ApiError::BroadcastFailed { tx_hash, .. } = &err {
        record_relay_hash(state, session_id, claim, tx_hash).await;
        return Failure::MaybeSent(err);
    }
    match reservation_disposition(&err) {
        ReservationDisposition::Release => {
            release_quota_slot(state, session_id, sender).await;
            settle_claim(state, claim, Settled::Released).await;
            Failure::NotSent(err)
        }
        ReservationDisposition::Keep => {
            settle_claim(state, claim, Settled::Unknown).await;
            Failure::MaybeSent(err)
        }
    }
}

/// Forwards to the upstream relay. Its answer passes through as it is: whatever its status, it is
/// never evidence from this relay that nothing was sent. Only a forward that never reached the
/// upstream (`RelayerUnavailable`) is answered as not sent.
async fn forward_upstream(
    state: &SharedState,
    upstream: &UpstreamForwarder,
    headers: &HeaderMap,
    body: &[u8],
    sender: &MetaTxSender,
    session_id: &str,
    claim: Option<&RequestClaim>,
) -> Result<Response, Failure> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());

    let forwarded = match upstream.forward(body, content_type).await {
        Ok(f) => f,
        Err(err) => return Err(failed_send(state, session_id, sender, claim, err).await),
    };

    if forwarded.is_success() {
        match forwarded.tx_hash() {
            Some(hash) => {
                if let Err(e) = state
                    .transaction
                    .confirm_reservation(session_id, &hash)
                    .await
                {
                    tracing::error!(
                        session_id = %session_id,
                        user_address = %sender.as_str(),
                        error = %e,
                        "failed to confirm reservation after an upstream broadcast"
                    );
                }
            }
            None => {
                tracing::warn!(
                    session_id = %session_id,
                    user_address = %sender.as_str(),
                    "upstream 2xx response carries no txHash; the quota slot stays consumed"
                );
            }
        }
        // Sent only on an answer that says so with a hash: a 2xx `ok: false`, or a malformed
        // or missing hash, leaves the claim unknown.
        settle_sent(state, claim, forwarded.relayed_hash().as_deref()).await;
    } else if refunds_quota_slot(forwarded.status()) {
        release_quota_slot(state, session_id, sender).await;
        settle_claim(state, claim, Settled::Released).await;
    } else {
        settle_claim(state, claim, Settled::Unknown).await;
    }

    Ok(forwarded.into_response())
}

/// Whether a non-2xx upstream status proves the transaction was never
/// broadcast, so the quota slot can be refunded. This is the relay's own
/// quota decision; the answer passes through unchanged and is never marked
/// `not_sent` for a client. The evidence for a 4xx is
/// the transactions-server's own code, as inspected at
/// `decentraland/transactions-server@8b9549bbe51a8bf14da5efbe0847da18e9b208bd`
/// (`sendTransaction` in `src/controllers/handlers.ts`, the OpenZeppelin port
/// in `src/ports/openzeppelin/components.ts`): it answers a 4xx only for
/// validation, quota and rate limits, and for a relayer that created no
/// transaction (a 400/422 to the submission, or a terminal status whose
/// `hash` is `null`). It reports a failure after a submission (a terminal
/// status with a hash, a timeout) as a 5xx. That covers the transactions-server
/// itself, not a 4xx from an intermediary in front of it. Every 5xx is
/// indeterminate: the upstream sits behind Cloudflare, so 502/504 and
/// Cloudflare's own 522/524 arrive after the request reached the intermediary,
/// and even a 500/503 can be emitted by the origin after it already submitted
/// the transaction. A kept slot merely ages out of the 24h quota window; a
/// false refund breaks the daily-quota invariant, so every 5xx keeps the slot.
/// So do a 408 and a 499 (`a_hop_gave_up`): a proxy can answer either after it
/// forwarded the request, and the status does not say who answered.
fn refunds_quota_slot(status: u16) -> bool {
    (400..500).contains(&status) && !crate::evm::relayer::a_hop_gave_up(status)
}

async fn release_quota_slot(state: &SharedState, session_id: &str, sender: &MetaTxSender) {
    if let Err(release_err) = state.transaction.release_reservation(session_id).await {
        tracing::error!(
            session_id = %session_id,
            user_address = %sender.as_str(),
            error = %release_err,
            "failed to release reservation after a pre-broadcast failure"
        );
    }
}

pub async fn get_user_transactions(
    State(state): State<SharedState>,
    Path(user_address): Path<String>,
) -> Result<Json<Vec<TransactionRow>>, ApiError> {
    let rows = state
        .transaction
        .get_by_user_address(&user_address.to_lowercase())
        .await?;
    Ok(Json(rows))
}

#[cfg(test)]
mod tests {
    use super::refunds_quota_slot;

    #[test]
    fn a_4xx_upstream_status_refunds_the_quota_slot_except_a_timeout_or_a_dropped_request() {
        for status in [400u16, 404, 422, 429] {
            assert!(
                refunds_quota_slot(status),
                "{status} is a pre-broadcast rejection and refunds the slot"
            );
        }
        for status in [408u16, 499, 500, 501, 502, 503, 504, 520, 522, 524] {
            assert!(
                !refunds_quota_slot(status),
                "{status} is broadcast-indeterminate and keeps the slot"
            );
        }
    }
}
