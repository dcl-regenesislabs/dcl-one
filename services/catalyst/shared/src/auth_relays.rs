//! The one relayed call of an auth approval request
//! (`explore_api.auth_request_relays`).
//!
//! An approval page signs the request's reviewed call and posts it to the
//! node's transactions relay, naming the request ([`HEADER`]). The relay
//! claims the request for that call ([`claim`]) before any quota or send, so
//! of the posts for one request, from any number of devices, at most one is
//! ever submitted. Every other post is answered with the claim: the first
//! call's hash, or that it is in flight, or that its outcome is unknown. The
//! relay settles its claim the way it settles the call's quota slot
//! ([`settle`]): sent with a hash, released when nothing was sent, or kept as
//! unknown. The auth API reads the claim ([`read`]) to show it with the
//! request and to hold the app's outcome to what was relayed.
//!
//! A claim and an outcome for one request are ordered by the request row's
//! lock: [`claim`] takes it (`FOR UPDATE`), and so does the auth API's
//! outcome write ([`lock_request`]). An outcome stored first leaves nothing to
//! claim; a claim taken first is seen by the outcome.

use alloy_primitives::keccak256;
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

/// The header a relay post names its approval request in. The body stays the
/// relayer's own (`transactionData` takes no other property, and an upstream
/// relayer gets it as it is).
pub const HEADER: &str = "x-auth-request-id";

/// What became of a request's relayed call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayState {
    /// Taken and being sent.
    InFlight,
    /// Sent: its hash is known.
    Sent,
    /// It may have been sent, or not: it is never sent again.
    Unknown,
}

impl RelayState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InFlight => "in_flight",
            Self::Sent => "sent",
            Self::Unknown => "unknown",
        }
    }
}

/// A request's claim as read at an instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayClaim {
    /// A claim still in flight past its `in_flight_until` reads as unknown.
    pub state: RelayState,
    /// The call's hash, when it was sent.
    pub tx_hash: Option<String>,
    /// [`call_hash`] of the call that took the claim.
    pub call_hash: String,
}

/// keccak256 of a signed call: its sender and contract (lowercased) and its
/// calldata, `0x`-prefixed. Two posts of the same signed call share it; a call
/// signed again does not.
pub fn call_hash(sender: &str, contract: &str, calldata: &str) -> String {
    let mut bytes = Vec::with_capacity(sender.len() + contract.len() + calldata.len() + 2);
    for part in [sender, contract, calldata] {
        bytes.extend_from_slice(part.to_ascii_lowercase().as_bytes());
        bytes.push(b'\n');
    }
    format!("{:#x}", keccak256(&bytes))
}

/// The call a relay asks to claim a request for.
pub struct CallClaim<'a> {
    pub request_id: &'a str,
    /// The meta-transaction's signer, as the relay recovered it.
    pub sender: &'a str,
    /// The contract the meta-transaction executes on.
    pub contract: &'a str,
    /// The call it executes: the meta-transaction's inner function data.
    pub inner: &'a [u8],
    /// [`call_hash`] of the whole signed call.
    pub call_hash: &'a str,
    /// The relay session taking it: only that session settles the claim.
    pub token: &'a str,
    pub now: DateTime<Utc>,
    /// Past it, a claim still in flight reads as unknown.
    pub in_flight_until: DateTime<Utc>,
}

/// Why a call cannot claim a request: nothing is claimed, and nothing is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No unexpired request has this id.
    NoRequest,
    /// The call is signed by someone other than the request's sender.
    NotTheSender,
    /// The call is not the one the request reviewed.
    NotTheReviewedCall,
    /// The request was answered without a relayed call.
    Answered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The request is this call's to relay.
    Taken,
    /// Another post holds it: this call is not sent.
    Held(RelayClaim),
    Refused(Refusal),
}

fn naive(at: DateTime<Utc>) -> NaiveDateTime {
    at.naive_utc()
}

/// Claims `call.request_id` for the call, under the request row's lock.
///
/// Only the request's sender can claim it, with the call it reviewed: its
/// `params[0].to` (case-insensitively) and `params[0].data` (byte for byte).
/// A request already claimed answers the claim to its sender, whatever its
/// state; one answered without a claim, or expired, is refused.
pub async fn claim(pool: &PgPool, call: &CallClaim<'_>) -> sqlx::Result<Claim> {
    let mut tx = pool.begin().await?;
    let request: Option<(Option<String>, String, String)> = sqlx::query_as(
        "SELECT sender, params::text, status FROM explore_api.auth_requests \
         WHERE request_id = $1 AND expiration >= $2 FOR UPDATE",
    )
    .bind(call.request_id)
    .bind(naive(call.now))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((sender, params, status)) = request else {
        return Ok(Claim::Refused(Refusal::NoRequest));
    };
    if !sender.is_some_and(|s| s.eq_ignore_ascii_case(call.sender)) {
        return Ok(Claim::Refused(Refusal::NotTheSender));
    }
    if let Some(held) = read(&mut tx, call.request_id, call.now).await? {
        return Ok(Claim::Held(held));
    }
    if status != "pending" {
        return Ok(Claim::Refused(Refusal::Answered));
    }
    if !reviews(&params, call.contract, call.inner) {
        return Ok(Claim::Refused(Refusal::NotTheReviewedCall));
    }
    sqlx::query(
        "INSERT INTO explore_api.auth_request_relays \
         (request_id, call_hash, token, state, claimed_at, in_flight_until) \
         VALUES ($1, $2, $3, 'in_flight', $4, $5)",
    )
    .bind(call.request_id)
    .bind(call.call_hash)
    .bind(call.token)
    .bind(naive(call.now))
    .bind(naive(call.in_flight_until))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Claim::Taken)
}

/// Whether `params` (a request's, as stored) reviewed the call to `contract`
/// with `inner` as its data.
fn reviews(params: &str, contract: &str, inner: &[u8]) -> bool {
    let Ok(Value::Array(params)) = serde_json::from_str::<Value>(params) else {
        return false;
    };
    let Some(reviewed) = params.first() else {
        return false;
    };
    let to = reviewed.get("to").and_then(Value::as_str);
    let data = reviewed
        .get("data")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("0x").or_else(|| d.strip_prefix("0X")))
        .and_then(|d| hex::decode(d).ok());
    to.is_some_and(|to| to.eq_ignore_ascii_case(contract)) && data.as_deref() == Some(inner)
}

/// The claim on `request_id`, read at `now`.
pub async fn read(
    conn: &mut PgConnection,
    request_id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<RelayClaim>> {
    let row: Option<(String, Option<String>, String, NaiveDateTime)> = sqlx::query_as(
        "SELECT state, tx_hash, call_hash, in_flight_until \
         FROM explore_api.auth_request_relays WHERE request_id = $1",
    )
    .bind(request_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|(state, tx_hash, call_hash, in_flight_until)| {
        let state = match state.as_str() {
            "sent" => RelayState::Sent,
            "in_flight" if naive(now) <= in_flight_until => RelayState::InFlight,
            _ => RelayState::Unknown,
        };
        RelayClaim {
            state,
            tx_hash,
            call_hash,
        }
    }))
}

/// Locks `request_id`'s row for an outcome written in `conn`'s transaction,
/// so that it is ordered with any [`claim`]; its status, or `None` when there
/// is no unexpired request.
pub async fn lock_request(
    conn: &mut PgConnection,
    request_id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT status FROM explore_api.auth_requests \
         WHERE request_id = $1 AND expiration >= $2 FOR UPDATE",
    )
    .bind(request_id)
    .bind(naive(now))
    .fetch_optional(conn)
    .await
}

/// How a relay session's claim ends, as its quota slot does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled<'a> {
    /// The call is out, with this hash.
    Sent(&'a str),
    /// The call may be out: the claim stays, and the call is never sent again.
    Unknown,
    /// Nothing went out: the claim goes, and the request can be relayed again.
    Released,
}

/// Settles the claim `token` took on `request_id`. A claim another session
/// holds, or one already settled, is left as it is.
pub async fn settle(
    pool: &PgPool,
    request_id: &str,
    token: &str,
    settled: Settled<'_>,
) -> sqlx::Result<()> {
    let query = match settled {
        Settled::Sent(hash) => sqlx::query(
            "UPDATE explore_api.auth_request_relays SET state = 'sent', tx_hash = $3 \
             WHERE request_id = $1 AND token = $2 AND state = 'in_flight'",
        )
        .bind(request_id)
        .bind(token)
        .bind(hash),
        Settled::Unknown => sqlx::query(
            "UPDATE explore_api.auth_request_relays SET state = 'unknown' \
             WHERE request_id = $1 AND token = $2 AND state = 'in_flight'",
        )
        .bind(request_id)
        .bind(token),
        Settled::Released => sqlx::query(
            "DELETE FROM explore_api.auth_request_relays \
             WHERE request_id = $1 AND token = $2 AND state = 'in_flight'",
        )
        .bind(request_id)
        .bind(token),
    };
    query.execute(pool).await.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reviewed_call_matches_its_contract_in_any_case_and_its_data_byte_for_byte() {
        let params = r#"[{"from":"0xab","to":"0xAbCd000000000000000000000000000000000001","data":"0x0102ff"}]"#;
        let contract = "0xabcd000000000000000000000000000000000001";
        assert!(reviews(params, contract, &[1, 2, 255]));
        assert!(reviews(
            params,
            &contract.to_ascii_uppercase().replace("0X", "0x"),
            &[1, 2, 255]
        ));
        assert!(!reviews(params, contract, &[1, 2, 254]), "other data");
        assert!(!reviews(params, contract, &[1, 2, 255, 0]), "longer data");
        assert!(!reviews(
            params,
            "0xabcd000000000000000000000000000000000002",
            &[1, 2, 255]
        ));
        assert!(!reviews("[]", contract, &[1, 2, 255]), "no reviewed call");
        assert!(!reviews(
            r#"[{"to":"0xabcd000000000000000000000000000000000001","data":"0x012"}]"#,
            contract,
            &[1, 2]
        ));
        assert!(!reviews(
            r#"[{"to":"0xabcd000000000000000000000000000000000001"}]"#,
            contract,
            &[]
        ));
    }

    #[test]
    fn a_call_hash_tells_two_signed_calls_apart_and_ignores_case() {
        let a = call_hash("0xAB", "0xCD", "0x0011");
        assert_eq!(a, call_hash("0xab", "0xcd", "0x0011"));
        assert_ne!(a, call_hash("0xab", "0xcd", "0x0012"));
        assert_ne!(
            a,
            call_hash("0xab", "0xcd0", "0x011"),
            "parts are kept apart"
        );
    }
}
