//! The one relayed call of an auth approval request
//! (`explore_api.auth_request_relays`), as one state machine on the request
//! row.
//!
//! An approval page signs the request's reviewed call and posts it to the
//! node's transactions relay, naming the request ([`HEADER`]). The relay
//! answers a post of a request already claimed from its claim ([`recover`]),
//! before any check of the chain's current state, or claims the request for
//! the call ([`claim`]) before any quota or send, so of the posts for one
//! request, from any number of devices, at most one is ever submitted. It
//! settles its claim the way it settles the call's quota slot ([`settle`]):
//! sent with a hash, released when nothing was sent, or kept as unknown, and a
//! claimed request's outcome for the app is the node's, stored as it settles.
//! The auth API stores a page's outcome ([`store_outcome`]), which waits while
//! the call is relayed, and ends claims whose session stopped
//! ([`expire_stale`]).
//!
//! Every transition runs in a READ COMMITTED transaction ([`begin`]), whatever
//! the database's default isolation, takes the request row's lock
//! (`FOR UPDATE`), then reads the request and its claim and the clock: a
//! claim, its settlement and an outcome for one request are ordered by that
//! lock, and see each other's writes.

use alloy_primitives::keccak256;
use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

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
    /// [`reviewed_call`] of the call the request reviewed.
    pub reviewed_call: String,
}

impl RelayClaim {
    /// The claim as stored (`state`, `tx_hash`, `call_hash`, `reviewed_call`,
    /// `in_flight_until`), read at `now`.
    pub fn read_at(
        state: &str,
        tx_hash: Option<String>,
        call_hash: String,
        reviewed_call: String,
        in_flight_until: NaiveDateTime,
        now: DateTime<Utc>,
    ) -> Self {
        let state = match state {
            "sent" => RelayState::Sent,
            "in_flight" if naive(now) <= in_flight_until => RelayState::InFlight,
            _ => RelayState::Unknown,
        };
        Self {
            state,
            tx_hash,
            call_hash,
            reviewed_call,
        }
    }
}

fn naive(at: DateTime<Utc>) -> NaiveDateTime {
    at.naive_utc()
}

fn keccak_of(parts: &[&[u8]]) -> String {
    let mut bytes = Vec::new();
    for part in parts {
        bytes.extend_from_slice(part);
        bytes.push(b'\n');
    }
    format!("{:#x}", keccak256(&bytes))
}

/// keccak256 of a signed call: its sender and contract (lowercased) and its
/// calldata, `0x`-prefixed. Two posts of the same signed call share it; a call
/// signed again does not.
pub fn call_hash(sender: &str, contract: &str, calldata: &str) -> String {
    keccak_of(&[
        sender.to_ascii_lowercase().as_bytes(),
        contract.to_ascii_lowercase().as_bytes(),
        calldata.to_ascii_lowercase().as_bytes(),
    ])
}

/// keccak256 of a call as a request reviews it: its contract (lowercased) and
/// its inner call's bytes. Every signature of the reviewed call shares it.
pub fn reviewed_call(contract: &str, inner: &[u8]) -> String {
    keccak_of(&[contract.to_ascii_lowercase().as_bytes(), inner])
}

/// A transaction hash as a relayer's answer gives it, lowercased: 32 bytes,
/// `0x`-prefixed. Anything else names no transaction.
pub fn tx_hash(answer: &str) -> Option<String> {
    let hex = answer.strip_prefix("0x")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| answer.to_ascii_lowercase())
}

/// The call a relay sends for a request: the meta-transaction's contract, the
/// call it executes, and the chain the relay executes it on, with no value.
pub struct RelayedCall<'a> {
    pub contract: &'a str,
    /// The meta-transaction's inner function data.
    pub inner: &'a [u8],
    pub chain_id: u64,
}

/// Whether a request (its `method` and `params`, as stored) reviewed `call`, by the rules the
/// page that answers it reads the request with
/// (`apps/sites/src/routes/lib/auth-request-params.ts` and
/// `apps/sites/src/routes/lib/auth-request-route.ts`): an `eth_sendTransaction` of exactly one
/// transaction object, with no `input` or `extraCallData`, to `call.contract` (an address, in any
/// case), with `call.inner` as its `data` (whole hex bytes, at most 96 KiB, byte for byte),
/// carrying no value (absent, or a zero quantity string) and naming no chain but `call.chain_id`.
pub fn reviews(method: &str, params: &Value, call: &RelayedCall<'_>) -> bool {
    if method != "eth_sendTransaction" {
        return false;
    }
    let Some([Value::Object(reviewed)]) = params.as_array().map(Vec::as_slice) else {
        return false;
    };
    if reviewed.contains_key("input") || reviewed.contains_key("extraCallData") {
        return false;
    }
    let to = reviewed
        .get("to")
        .and_then(Value::as_str)
        .filter(|to| is_address(to));
    let data = reviewed
        .get("data")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("0x"))
        .filter(|d| d.len() % 2 == 0 && d.len() / 2 <= MAX_CALLDATA_BYTES)
        .and_then(|d| hex::decode(d).ok());
    let no_value = match reviewed.get("value") {
        None => true,
        Some(value) => value_quantity(value) == Some(0),
    };
    let on_chain = match reviewed.get("chainId") {
        None => true,
        Some(chain) => chain_id(chain) == Some(call.chain_id),
    };
    to.is_some_and(|to| to.eq_ignore_ascii_case(call.contract))
        && data.as_deref() == Some(call.inner)
        && no_value
        && on_chain
}

/// The most calldata the page reviews (`MAX_CALLDATA_BYTES`).
const MAX_CALLDATA_BYTES: usize = 96 * 1024;

/// `0x` (any case) and 40 hex digits, as the page's `ADDRESS_RE`.
fn is_address(s: &str) -> bool {
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .is_some_and(|hex| hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A transaction's `value`, as the page reads it: a string, `0x` and 1 to 64 hex digits or 1 to
/// 78 decimal digits; anything else (a number, a bare `0x`) is no value it relays.
fn value_quantity(value: &Value) -> Option<u128> {
    let s = value.as_str()?;
    match s.strip_prefix("0x") {
        Some(hex) => {
            (!hex.is_empty() && hex.len() <= 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| {
                    let significant = hex.trim_start_matches('0');
                    if significant.is_empty() {
                        Some(0)
                    } else {
                        u128::from_str_radix(significant, 16).ok()
                    }
                })
                .flatten()
        }
        None => (!s.is_empty() && s.len() <= 78 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| {
                let significant = s.trim_start_matches('0');
                if significant.is_empty() {
                    Some(0)
                } else {
                    significant.parse().ok()
                }
            })
            .flatten(),
    }
}

/// A transaction's `chainId`, as the page reads it (`requestedChain`): a positive safe integer (a
/// JSON number, `137.0` and `1.37e2` included), `0x` and 1 to 16 hex digits (any case), or a
/// decimal string without a leading zero.
fn chain_id(chain: &Value) -> Option<u64> {
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    let parsed = match chain {
        Value::Number(n) => n.as_u64().or_else(|| {
            let whole = n
                .as_f64()
                .filter(|f| f.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(f))?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a whole number between 1 and 2^53 - 1"
            )]
            let id = whole as u64;
            Some(id)
        }),
        Value::String(s) => match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(hex) if (1..=16).contains(&hex.len()) => u64::from_str_radix(hex, 16).ok(),
            Some(_) => None,
            None if (1..=16).contains(&s.len())
                && !s.starts_with('0')
                && s.bytes().all(|b| b.is_ascii_digit()) =>
            {
                s.parse().ok()
            }
            None => None,
        },
        _ => None,
    };
    parsed.filter(|id| (1..=MAX_SAFE_INTEGER).contains(id))
}

/// A transaction that orders its writes with a claim's: READ COMMITTED,
/// whatever the database's default isolation, so a statement that follows a
/// row lock sees what the lock's previous holder committed.
pub async fn begin(pool: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// The call a relay asks to claim a request for.
pub struct CallClaim<'a> {
    pub request_id: &'a str,
    /// The meta-transaction's signer, as the relay verified it.
    pub sender: &'a str,
    pub call: RelayedCall<'a>,
    /// [`call_hash`] of the whole signed call.
    pub call_hash: &'a str,
    /// The relay session taking it: only that session settles the claim.
    pub token: &'a str,
    /// What the relay verified the call's signature against, in its own
    /// encoding: it recovers a later post of the request with it.
    pub verified_as: &'a str,
    /// How long the claim stays in flight, from the moment it is taken.
    pub ceiling: TimeDelta,
}

/// How long a request whose call was relayed (it has a claim) is kept past the later of its
/// expiry and its claim's ceiling ([`kept_until`]): until then a later post of the call is
/// answered from the claim, and the relay may still settle it. The auth API's sweep deletes such
/// a request only once it is past this.
pub const CLAIM_RETENTION: TimeDelta = TimeDelta::hours(1);

/// Until when a claimed request is kept: [`CLAIM_RETENTION`] past the later of the request's
/// `expiration` and its claim's `in_flight_until` (UTC), the rule the auth API's sweep applies.
pub fn kept_until(expiration: NaiveDateTime, in_flight_until: NaiveDateTime) -> NaiveDateTime {
    expiration
        .max(in_flight_until)
        .checked_add_signed(CLAIM_RETENTION)
        .unwrap_or(NaiveDateTime::MAX)
}

/// Why a call cannot claim a request: nothing is claimed, and nothing is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The request expired without a claim.
    Expired,
    /// The call is signed by someone other than the request's sender.
    NotTheSender,
    /// The call is not the one the request reviewed.
    NotTheReviewedCall,
    /// The request was answered without a relayed call.
    Answered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The request is this call's to relay, until the request expires (`expires_at`, UTC). Its
    /// record, with the claim, is kept until `kept_until` ([`kept_until`]).
    Taken {
        expires_at: NaiveDateTime,
        kept_until: NaiveDateTime,
    },
    /// Another post holds it, for this same reviewed call: this call is not
    /// sent.
    Held(RelayClaim),
    Refused(Refusal),
    /// No record of the request: it never existed, or it was deleted (past its retention, or
    /// revoked) with any claim it had. Nothing is claimed, but whether a call was relayed for it
    /// is unknown: this is no evidence that nothing was sent.
    Missing,
}

/// The text of the outcome the node stores for a relayed call whose fate is unknown: the
/// approval page's own (`SUBMISSION_UNCONFIRMED` in
/// `apps/sites/src/routes/lib/use-relayed-submission.ts`), with its code for an error that
/// carries none (999).
pub const UNCONFIRMED_MESSAGE: &str = "The transaction was signed and handed to Decentraland's relayer, but no answer says it wasn't sent, so it may still go through. Check the account's activity before trying again.";
const UNCONFIRMED_CODE: i64 = 999;

/// A claim as stored.
struct Stored {
    state: String,
    tx_hash: Option<String>,
    call_hash: String,
    reviewed_call: String,
    token: String,
    in_flight_until: NaiveDateTime,
}

impl Stored {
    fn read_at(&self, now: DateTime<Utc>) -> RelayClaim {
        RelayClaim::read_at(
            &self.state,
            self.tx_hash.clone(),
            self.call_hash.clone(),
            self.reviewed_call.clone(),
            self.in_flight_until,
            now,
        )
    }
}

/// A request and its claim, as a transition sees them once it holds the request row's lock.
struct Locked {
    method: String,
    sender: Option<String>,
    params: String,
    status: String,
    expiration: NaiveDateTime,
    /// Past its expiration on the clock read once the lock was held.
    expired: bool,
    claim: Option<Stored>,
    now: DateTime<Utc>,
}

/// Locks `request_id`'s row in `tx` (opened by [`begin`]), then reads the request and its claim:
/// every writer of either takes this lock first, so the read that follows it sees them as the
/// lock's previous holder left them (a re-check of a locked join under READ COMMITTED would not
/// refresh the claim). `None` when there is no such request.
async fn lock(tx: &mut PgConnection, request_id: &str) -> sqlx::Result<Option<Locked>> {
    let locked =
        sqlx::query("SELECT 1 FROM explore_api.auth_requests WHERE request_id = $1 FOR UPDATE")
            .bind(request_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if locked == 0 {
        return Ok(None);
    }
    type Row = (
        String,
        Option<String>,
        String,
        String,
        NaiveDateTime,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<NaiveDateTime>,
    );
    let (
        method,
        sender,
        params,
        status,
        expiration,
        state,
        tx_hash,
        call_hash,
        reviewed,
        token,
        until,
    ): Row = sqlx::query_as(
        "SELECT r.method, r.sender, r.params::text, r.status, r.expiration, c.state, c.tx_hash, \
                    c.call_hash, c.reviewed_call, c.token, c.in_flight_until \
             FROM explore_api.auth_requests r \
             LEFT JOIN explore_api.auth_request_relays c ON c.request_id = r.request_id \
             WHERE r.request_id = $1",
    )
    .bind(request_id)
    .fetch_one(&mut *tx)
    .await?;
    let now = Utc::now();
    let claim = match (state, call_hash, reviewed, token, until) {
        (Some(state), Some(call_hash), Some(reviewed_call), Some(token), Some(in_flight_until)) => {
            Some(Stored {
                state,
                tx_hash,
                call_hash,
                reviewed_call,
                token,
                in_flight_until,
            })
        }
        _ => None,
    };
    Ok(Some(Locked {
        method,
        sender,
        params,
        status,
        expiration,
        expired: expiration < naive(now),
        claim,
        now,
    }))
}

/// The outcome the node stores for a claimed request: the sent call's hash, or that its fate is
/// unknown, in the shape the approval page posts it.
fn node_outcome(request_id: &str, sender: Option<&str>, hash: Option<&str>) -> String {
    let sender = sender.unwrap_or_default();
    match hash {
        Some(hash) => json!({ "requestId": request_id, "sender": sender, "result": hash }),
        None => json!({
            "requestId": request_id,
            "sender": sender,
            "error": { "code": UNCONFIRMED_CODE, "message": UNCONFIRMED_MESSAGE },
        }),
    }
    .to_string()
}

/// Stores the node's outcome for `locked`'s request: the first one while it is pending, or in
/// place of the node's own indeterminate one not yet delivered (`signed`). A delivered outcome,
/// or an expired request, is left as it is.
async fn store_node_outcome(
    tx: &mut PgConnection,
    request_id: &str,
    locked: &Locked,
    hash: Option<&str>,
) -> sqlx::Result<()> {
    if locked.expired {
        return Ok(());
    }
    let replaces = if hash.is_some() {
        "status IN ('pending', 'signed')"
    } else {
        "status = 'pending'"
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE explore_api.auth_requests SET status = 'signed', outcome = $2::json \
         WHERE request_id = $1 AND {replaces}"
    )))
    .bind(request_id)
    .bind(node_outcome(request_id, locked.sender.as_deref(), hash))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// A claim still in flight past its ceiling ends as unknown: the session that took it is no
/// longer known to be sending. The node stores the indeterminate outcome for a pending request,
/// so that no other outcome (a decline, an arbitrary hash) can be stored for it. `locked` is
/// updated to match.
async fn expire_if_stale(
    tx: &mut PgConnection,
    request_id: &str,
    locked: &mut Locked,
) -> sqlx::Result<()> {
    let Some(claim) = locked.claim.as_mut() else {
        return Ok(());
    };
    if claim.state != "in_flight" || naive(locked.now) <= claim.in_flight_until {
        return Ok(());
    }
    sqlx::query(
        "UPDATE explore_api.auth_request_relays SET state = 'unknown' \
         WHERE request_id = $1 AND state = 'in_flight'",
    )
    .bind(request_id)
    .execute(&mut *tx)
    .await?;
    claim.state = "unknown".into();
    if locked.status == "pending" && !locked.expired {
        store_node_outcome(tx, request_id, locked, None).await?;
        locked.status = "signed".into();
    }
    Ok(())
}

/// Claims `call.request_id` for the call, under the request row's lock.
///
/// Only the request's sender can claim it, with the call it reviewed ([`reviews`]). A request
/// already claimed answers its claim to its sender for the same reviewed call, whatever its
/// state (a stale claim first ends as unknown) and whether or not the request has expired (it
/// is kept until [`kept_until`]); one answered without a claim, or expired without one, is
/// refused. A request with no record is [`Claim::Missing`]: nothing is known of its call.
pub async fn claim(pool: &PgPool, call: &CallClaim<'_>) -> sqlx::Result<Claim> {
    let mut tx = begin(pool).await?;
    let Some(mut locked) = lock(&mut tx, call.request_id).await? else {
        return Ok(Claim::Missing);
    };
    if !locked
        .sender
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(call.sender))
    {
        return Ok(Claim::Refused(Refusal::NotTheSender));
    }
    let reviewed = reviewed_call(call.call.contract, call.call.inner);
    if locked.claim.is_some() {
        expire_if_stale(&mut tx, call.request_id, &mut locked).await?;
        tx.commit().await?;
        let held = locked.claim.as_ref().map(|c| c.read_at(locked.now));
        return Ok(match held {
            Some(held) if held.reviewed_call == reviewed => Claim::Held(held),
            _ => Claim::Refused(Refusal::NotTheReviewedCall),
        });
    }
    if locked.expired {
        return Ok(Claim::Refused(Refusal::Expired));
    }
    if locked.status != "pending" {
        return Ok(Claim::Refused(Refusal::Answered));
    }
    let params: Value = serde_json::from_str(&locked.params).unwrap_or(Value::Null);
    if !reviews(&locked.method, &params, &call.call) {
        return Ok(Claim::Refused(Refusal::NotTheReviewedCall));
    }
    // A ceiling past the calendar (a misconfiguration) never makes the claim stale at once.
    let in_flight_until = naive(
        locked
            .now
            .checked_add_signed(call.ceiling)
            .unwrap_or(DateTime::<Utc>::MAX_UTC),
    );
    sqlx::query(
        "INSERT INTO explore_api.auth_request_relays \
         (request_id, call_hash, reviewed_call, verified_as, token, state, claimed_at, \
          in_flight_until) \
         VALUES ($1, $2, $3, $4, $5, 'in_flight', $6, $7)",
    )
    .bind(call.request_id)
    .bind(call.call_hash)
    .bind(&reviewed)
    .bind(call.verified_as)
    .bind(call.token)
    .bind(naive(locked.now))
    .bind(in_flight_until)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Claim::Taken {
        expires_at: locked.expiration,
        kept_until: kept_until(locked.expiration, in_flight_until),
    })
}

/// A claimed request as a later post of it is answered from: the request's sender, its claim and
/// what the claim's call was verified against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    pub sender: Option<String>,
    pub claim: RelayClaim,
    pub verified_as: String,
}

/// The claim on `request_id`, with its request's sender, read in one statement, whether or not
/// the request has expired (a claimed request is kept until [`kept_until`]); `None` when it is
/// not claimed or has no record. It writes nothing.
pub async fn recover(pool: &PgPool, request_id: &str) -> sqlx::Result<Option<Recovery>> {
    read_recovery(pool, request_id).await
}

/// What [`recover_settled`] found for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// Claimed, by this recovery's call.
    Claimed(Recovery),
    /// The request is there and no call holds it.
    Unclaimed,
    /// No record of the request (as [`Claim::Missing`]): whether a call was relayed for it is
    /// unknown.
    Missing,
}

/// [`recover`], read once the request row's lock is held (then let go): a claim another post is
/// taking meanwhile has committed or rolled back by then, so [`Lookup::Unclaimed`] means no post
/// holds the request. A post its own checks refused reads this before it is told nothing was
/// sent; a request with no record is [`Lookup::Missing`], never evidence of that.
pub async fn recover_settled(pool: &PgPool, request_id: &str) -> sqlx::Result<Lookup> {
    let mut tx = begin(pool).await?;
    let locked =
        sqlx::query("SELECT 1 FROM explore_api.auth_requests WHERE request_id = $1 FOR UPDATE")
            .bind(request_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if locked == 0 {
        return Ok(Lookup::Missing);
    }
    let recovery = read_recovery(&mut *tx, request_id).await?;
    tx.commit().await?;
    Ok(recovery.map_or(Lookup::Unclaimed, Lookup::Claimed))
}

async fn read_recovery<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    request_id: &str,
) -> sqlx::Result<Option<Recovery>> {
    type Row = (
        Option<String>,
        String,
        Option<String>,
        String,
        String,
        String,
        NaiveDateTime,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT r.sender, c.state, c.tx_hash, c.call_hash, c.reviewed_call, c.verified_as, \
                c.in_flight_until \
         FROM explore_api.auth_requests r \
         JOIN explore_api.auth_request_relays c ON c.request_id = r.request_id \
         WHERE r.request_id = $1",
    )
    .bind(request_id)
    .fetch_optional(executor)
    .await?;
    let now = Utc::now();
    Ok(row.map(
        |(sender, state, tx_hash, call_hash, reviewed_call, verified_as, until)| Recovery {
            sender,
            claim: RelayClaim::read_at(&state, tx_hash, call_hash, reviewed_call, until, now),
            verified_as,
        },
    ))
}

/// How a relay session's claim ends, as its quota slot does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled<'a> {
    /// The call is out, with this hash ([`tx_hash`]).
    Sent(&'a str),
    /// The call may be out: the claim stays, and the call is never sent again.
    Unknown,
    /// Nothing went out: the claim goes, and the request can be relayed again.
    Released,
}

/// A settlement in progress: a transaction (READ COMMITTED) holding `request_id`'s row lock, in
/// which the relay also writes what must commit with the settlement (its quota reservation's
/// confirmation), then [`Settlement::finish`]es it. Only `token`'s claim is settled.
pub struct Settlement {
    tx: Transaction<'static, Postgres>,
    request_id: String,
    token: String,
    locked: Option<Locked>,
}

/// Opens [`Settlement`] for the claim `token` took on `request_id`: it holds the request row's
/// lock, and has applied the ceiling (a claim in flight past it is unknown from here on, with
/// the node's indeterminate outcome for a pending request), so a settlement after the ceiling is
/// the same whether or not the sweeper ran first.
pub async fn begin_settlement(
    pool: &PgPool,
    request_id: &str,
    token: &str,
) -> sqlx::Result<Settlement> {
    let mut tx = begin(pool).await?;
    let mut locked = lock(&mut tx, request_id).await?;
    if let Some(locked) = locked.as_mut() {
        expire_if_stale(&mut tx, request_id, locked).await?;
    }
    Ok(Settlement {
        tx,
        request_id: request_id.to_string(),
        token: token.to_string(),
        locked,
    })
}

impl Settlement {
    /// The settlement's transaction, for what must commit with it.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    /// Settles the claim and commits, storing the request's outcome for the app: the hash once
    /// sent (in place of the node's own indeterminate outcome while the app has not read it,
    /// `signed`), the indeterminate outcome once unknown. A claim still in flight takes any
    /// settlement; one unknown (past its ceiling) takes only its hash, never a release; a claim
    /// another session holds is left as it is.
    pub async fn finish(mut self, settled: Settled<'_>) -> sqlx::Result<()> {
        let request_id = self.request_id.as_str();
        let Some(locked) = self.locked.as_ref() else {
            return self.tx.commit().await;
        };
        let Some(claim) = locked.claim.as_ref().filter(|c| c.token == self.token) else {
            return self.tx.commit().await;
        };
        let state = claim.state.as_str();
        match settled {
            Settled::Sent(hash) if matches!(state, "in_flight" | "unknown") => {
                sqlx::query(
                    "UPDATE explore_api.auth_request_relays SET state = 'sent', tx_hash = $2 \
                     WHERE request_id = $1",
                )
                .bind(request_id)
                .bind(hash)
                .execute(&mut *self.tx)
                .await?;
                store_node_outcome(&mut self.tx, request_id, locked, Some(hash)).await?;
            }
            Settled::Unknown if state == "in_flight" => {
                sqlx::query(
                    "UPDATE explore_api.auth_request_relays SET state = 'unknown' \
                     WHERE request_id = $1",
                )
                .bind(request_id)
                .execute(&mut *self.tx)
                .await?;
                if locked.status == "pending" {
                    store_node_outcome(&mut self.tx, request_id, locked, None).await?;
                }
            }
            Settled::Released if state == "in_flight" => {
                sqlx::query("DELETE FROM explore_api.auth_request_relays WHERE request_id = $1")
                    .bind(request_id)
                    .execute(&mut *self.tx)
                    .await?;
            }
            _ => {}
        }
        self.tx.commit().await
    }
}

/// Settles the claim `token` took on `request_id` ([`begin_settlement`], then
/// [`Settlement::finish`]), with nothing else to commit with it.
pub async fn settle(
    pool: &PgPool,
    request_id: &str,
    token: &str,
    settled: Settled<'_>,
) -> sqlx::Result<()> {
    begin_settlement(pool, request_id, token)
        .await?
        .finish(settled)
        .await
}

/// What became of an outcome an approval page posted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeStore {
    /// Stored: the request was pending, and no relayed call holds it.
    Stored,
    /// The request already has an outcome (its status), the node's for a relayed call.
    Answered(String),
    /// No outcome is stored yet, and the request's relayed call owns it: the node stores it once
    /// the call settles, so none is taken from a page.
    OwnedByRelay,
    /// No unexpired request has this id.
    Gone,
}

/// Stores an outcome posted for `request_id` (`outcome`, the stored JSON), under the request row's
/// lock: only a pending request takes one, and only while no relayed call holds it. A claim past
/// its ceiling first ends as unknown, with the node's indeterminate outcome.
pub async fn store_outcome(
    pool: &PgPool,
    request_id: &str,
    outcome: &str,
) -> sqlx::Result<OutcomeStore> {
    let mut tx = begin(pool).await?;
    let Some(mut locked) = lock(&mut tx, request_id).await? else {
        return Ok(OutcomeStore::Gone);
    };
    if locked.expired {
        return Ok(OutcomeStore::Gone);
    }
    expire_if_stale(&mut tx, request_id, &mut locked).await?;
    let answer = if locked.status != "pending" {
        OutcomeStore::Answered(locked.status.clone())
    } else if locked.claim.is_some() {
        OutcomeStore::OwnedByRelay
    } else {
        sqlx::query(
            "UPDATE explore_api.auth_requests SET status = 'signed', outcome = $2::json \
             WHERE request_id = $1 AND status = 'pending'",
        )
        .bind(request_id)
        .bind(outcome)
        .execute(&mut *tx)
        .await?;
        OutcomeStore::Stored
    };
    tx.commit().await?;
    Ok(answer)
}

/// Ends every claim still in flight past its ceiling as unknown, storing the node's
/// indeterminate outcome for its pending request (the auth API's sweeper runs it): the app gets
/// an outcome although the session that took the claim stopped. How many it ended. A claim that
/// cannot be ended is logged and left to the next sweep; the others are still ended.
pub async fn expire_stale(pool: &PgPool) -> sqlx::Result<usize> {
    let stale: Vec<String> = sqlx::query_scalar(
        "SELECT request_id FROM explore_api.auth_request_relays \
         WHERE state = 'in_flight' AND in_flight_until < $1",
    )
    .bind(naive(Utc::now()))
    .fetch_all(pool)
    .await?;
    let mut ended = 0;
    for request_id in stale {
        match expire_one(pool, &request_id).await {
            Ok(true) => ended += 1,
            Ok(false) => {}
            Err(err) => tracing::warn!(
                request_id = %request_id,
                error = %err,
                "auth relay: could not end a stale claim; the next sweep retries"
            ),
        }
    }
    Ok(ended)
}

/// [`expire_if_stale`] for one request, in its own transaction: whether it ended the claim.
async fn expire_one(pool: &PgPool, request_id: &str) -> sqlx::Result<bool> {
    let mut tx = begin(pool).await?;
    let mut ended = false;
    if let Some(mut locked) = lock(&mut tx, request_id).await? {
        let was = locked.claim.as_ref().map(|c| c.state.clone());
        expire_if_stale(&mut tx, request_id, &mut locked).await?;
        ended = was.as_deref() == Some("in_flight")
            && locked.claim.as_ref().is_some_and(|c| c.state == "unknown");
    }
    tx.commit().await?;
    Ok(ended)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CONTRACT: &str = "0xabcd000000000000000000000000000000000001";

    fn call(inner: &[u8]) -> RelayedCall<'_> {
        RelayedCall {
            contract: CONTRACT,
            inner,
            chain_id: 137,
        }
    }

    #[test]
    fn a_reviewed_call_matches_its_contract_in_any_case_and_its_data_byte_for_byte() {
        let request = |to: &str, data: &str| json!([{ "from": "0xab", "to": to, "data": data }]);
        let reviewed = request("0xAbCd000000000000000000000000000000000001", "0x0102ff");
        let send = "eth_sendTransaction";
        assert!(reviews(send, &reviewed, &call(&[1, 2, 255])));
        assert!(!reviews(send, &reviewed, &call(&[1, 2, 254])), "other data");
        assert!(
            !reviews(send, &reviewed, &call(&[1, 2, 255, 0])),
            "longer data"
        );
        let other = RelayedCall {
            contract: "0xabcd000000000000000000000000000000000002",
            inner: &[1, 2, 255],
            chain_id: 137,
        };
        assert!(!reviews(send, &reviewed, &other), "another contract");
        assert!(
            !reviews(send, &json!([]), &call(&[1, 2, 255])),
            "no reviewed call"
        );
        assert!(
            !reviews(send, &request(CONTRACT, "0x012"), &call(&[1, 2])),
            "odd hex"
        );
        assert!(
            !reviews(send, &json!([{ "to": CONTRACT }]), &call(&[])),
            "no data"
        );
    }

    #[test]
    fn a_reviewed_call_is_one_transaction_with_no_value_on_the_relay_chain() {
        let send = "eth_sendTransaction";
        let with = |extra: Value| {
            let mut tx = json!({ "to": CONTRACT, "data": "0x01" });
            for (k, v) in extra.as_object().unwrap() {
                tx[k] = v.clone();
            }
            json!([tx])
        };
        let accepted = [
            json!({}),
            json!({ "value": "0x0", "chainId": "0x89" }),
            json!({ "value": "0x00", "chainId": 137 }),
            json!({ "value": "0", "chainId": "137" }),
            json!({ "value": "000", "chainId": "0X89" }),
            json!({ "chainId": 137.0 }),
            json!({ "chainId": 1.37e2 }),
        ];
        for extra in accepted {
            assert!(reviews(send, &with(extra.clone()), &call(&[1])), "{extra}");
        }
        let refused = [
            ("a value", json!({ "value": "0x1" })),
            ("a numeric value", json!({ "value": 0 })),
            ("a bare 0x value", json!({ "value": "0x" })),
            ("no quantity", json!({ "value": "x" })),
            ("another chain", json!({ "chainId": "0x1" })),
            ("a chain with a leading zero", json!({ "chainId": "0137" })),
            ("a bare 0x chain", json!({ "chainId": "0x" })),
            ("a zero chain", json!({ "chainId": 0 })),
            ("a fractional chain", json!({ "chainId": 137.5 })),
            ("a negative chain", json!({ "chainId": -137 })),
            ("input beside data", json!({ "input": "0x01" })),
            (
                "extraCallData beside data",
                json!({ "extraCallData": "0x" }),
            ),
            ("a null input", json!({ "input": null })),
        ];
        for (case, extra) in refused {
            assert!(!reviews(send, &with(extra), &call(&[1])), "{case}");
        }
        assert!(
            !reviews("personal_sign", &with(json!({})), &call(&[1])),
            "another method"
        );
        let two = json!([{ "to": CONTRACT, "data": "0x01" }, { "to": CONTRACT, "data": "0x01" }]);
        assert!(!reviews(send, &two, &call(&[1])), "two transactions");
        let short_to = json!([{ "to": "0xabcd", "data": "0x01" }]);
        let short = RelayedCall {
            contract: "0xabcd",
            inner: &[1],
            chain_id: 137,
        };
        assert!(
            !reviews(send, &short_to, &short),
            "a `to` that is no address"
        );
        let big = vec![1u8; MAX_CALLDATA_BYTES + 1];
        let oversized = json!([{ "to": CONTRACT, "data": format!("0x{}", hex::encode(&big)) }]);
        assert!(
            !reviews(send, &oversized, &call(&big)),
            "more calldata than the page reviews"
        );
        let most = &big[..MAX_CALLDATA_BYTES];
        let largest = json!([{ "to": CONTRACT, "data": format!("0x{}", hex::encode(most)) }]);
        assert!(reviews(send, &largest, &call(most)), "the most it reviews");
        let upper_prefix = json!([{ "to": CONTRACT, "data": "0X01" }]);
        assert!(
            !reviews(send, &upper_prefix, &call(&[1])),
            "data must be 0x-prefixed hex"
        );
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
        assert_eq!(reviewed_call("0xAB", &[1]), reviewed_call("0xab", &[1]));
        assert_ne!(reviewed_call("0xab", &[1]), reviewed_call("0xab", &[1, 0]));
    }

    /// A claimed request is kept an hour past the later of its expiry and its claim's ceiling,
    /// and a ceiling past the calendar keeps it for good.
    #[test]
    fn a_claimed_request_is_kept_past_the_later_of_its_expiry_and_its_ceiling() {
        let t = |s: i64| {
            DateTime::<Utc>::from_timestamp(1_800_000_000 + s, 0)
                .unwrap()
                .naive_utc()
        };
        assert_eq!(kept_until(t(300), t(100)), t(300) + CLAIM_RETENTION);
        assert_eq!(kept_until(t(300), t(9_000)), t(9_000) + CLAIM_RETENTION);
        assert_eq!(kept_until(t(300), NaiveDateTime::MAX), NaiveDateTime::MAX);
    }

    #[test]
    fn only_a_32_byte_hash_names_a_transaction() {
        let hash = format!("0x{}", "Ab".repeat(32));
        assert_eq!(tx_hash(&hash), Some(hash.to_ascii_lowercase()));
        assert_eq!(tx_hash("0xfeed"), None);
        assert_eq!(tx_hash(&format!("0x{}", "zz".repeat(32))), None);
        assert_eq!(tx_hash(&"ab".repeat(33)), None, "no prefix");
        assert_eq!(tx_hash(&format!("0x{}", "ab".repeat(33))), None, "too long");
    }
}
