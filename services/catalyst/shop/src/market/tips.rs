//! The events-notifier tip forward, `POST /events-notifier/forward-blockchain`
//! (`{type: "tip-received", transactionHash}`, ADR-44 signed by the tipper),
//! as the auth dApp sends it after a MANA meta-transaction. Where the old
//! service read the receipt over RPC, the claim is checked against this node's
//! own Polygon MANA transfer index (`shop.mana_transfer`, the `mana_transfers`
//! chain walk): the transaction must hold exactly one published Transfer whose
//! `from` is the signer, and its `to` is told `tip_received`. The forward
//! arrives before the index reaches the transaction, so it is kept as a
//! claim (`shop.tip_claim`) and resolved then, by the request itself or the
//! `tip-notifications` job. A claim is kept until the published index can
//! decide it, through any outage or lag: it expires only once the published
//! head's block time is [`CLAIM_WINDOW_SECS`] past the claim with no transfer
//! of the signer in that transaction, so the transaction was not mined within
//! the window. Wall-clock time alone never expires a claim; while the index is
//! not published, nothing expires and no forward is stored (below), so the
//! table holds at most what the caps let in before the outage.
//! The table is bounded without refusing fresh claims: past a
//! sender's [`MAX_PENDING_PER_SENDER`] its own oldest unmatched claim makes
//! room, and past `MARKETPLACE_TIP_MAX_PENDING` the oldest unmatched claim
//! older than [`EVICTABLE_AFTER_SECS`] does; only when none is that old is
//! the forward answered with a retryable 429 and `Retry-After` (a forward
//! the index already holds is settled unstored instead). Each signer may
//! forward [`FORWARDS_PER_MINUTE`] a minute on the node, whatever process
//! answers (a shared bucket); before the signature is checked, in each
//! process's memory,
//! a client source (a trusted proxy's `X-Real-IP`, or a public TCP peer; IPv6
//! by /64) may send [`PREAUTH_PER_MINUTE`], an IPv6 /48
//! [`PREAUTH_PER_MINUTE_PER_48`]; a private or loopback peer (an unlisted
//! gateway) is not limited before it.
//! A signed forward the MANA transfer index cannot serve is refused and
//! nothing is stored. With no `mana_transfers` cursor (past
//! [`FIRST_PASS_GRACE`] with the local setting on), one without its whole
//! history, or one not advanced for [`INDEX_ABANDONED_SECS`], it is a 503 with
//! the body code [`TIP_INDEX_UNAVAILABLE`]: no claim could settle while it
//! stays so, so clients stop. With a whole-history walk lagging (its head
//! more than [`ACCEPT_HORIZON_SECS`] old) or paused, a cursor the
//! resolver cannot use yet (unbound, bound to another chain or in quarantine:
//! [`chain_walk::is_walked`] false), or the local walk's first pass still to
//! come, it is a 503 with `Retry-After`; when the cursor cannot be read, a
//! 500. The age check reads `updated_at`, which a walk sets just outside the
//! live window once its first head read answers after it took the projection,
//! unless it is held at its stop block ([`chain_walk::touch_started`], a
//! fenced write): an index back after hours down reads as behind, neither
//! abandoned nor live, until its first window really lands.
//! The auth dApp posts cross-origin with signed-fetch headers, so the route
//! answers the browser's preflight with the events-notifier's CORS ([`CORS`]).
//! A transfer below the minimum amount, or mined longer than the maximum age
//! before its claim, is rejected (`TipSettings`); the age is measured to the
//! claim's time, so a claim resolved late after an outage is judged as it
//! would have been on time. The notification id is a uuid v5 of the
//! transaction hash, so a repeat notifies once, and its time the claim's,
//! so a late resolve keeps the time the tip was forwarded.

use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::Duration;

use crate::shared::routing::post;
use alloy_primitives::U256;
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Extension, OriginalUri, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDateTime;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::SharedState;
use super::chain_walk::{self, ChainNet, INDEXER_MANA};
use crate::jobs::{Jobs, PeriodicCfg};
use crate::shared::fleet_limit::FleetLimiter;
use crate::shared::identity::Address;
use crate::shared::limits::{KeyedLimiter, preauth_keys};
use crate::shared::notifications::{NewNotification, insert_notifications};
use crate::shared::signed_fetch::{self, PayloadPolicy, SignedPath};

pub const KIND: &str = "tip_received";
const SUBTYPE: &str = "tip-received";
const NET: ChainNet = ChainNet::Matic;
/// How long a claim waits for its transfer to be mined, in chain time:
/// the published MANA index's head block time past
/// the claim, not the wall clock.
pub const CLAIM_WINDOW_SECS: i64 = 3600;
/// How old the index head may be when a forward is stored: further behind,
/// forwards are refused retryably instead of piling claims up behind it.
const ACCEPT_HORIZON_SECS: i64 = 3600;
/// The age before another sender's flood may evict an unmatched claim: a
/// mined tip is indexed well within it.
pub const EVICTABLE_AFTER_SECS: i64 = 300;
/// Forwards one signer may send a minute.
pub const FORWARDS_PER_MINUTE: u32 = 30;
/// The pre-auth budgets of one client source and of an IPv6 /48 (`shared::limits`).
pub use crate::shared::limits::{PREAUTH_PER_MINUTE, PREAUTH_PER_MINUTE_PER_48};
/// Limiter keys kept; past it the least recently used goes.
const LIMITER_KEYS: usize = 10_000;
pub const MAX_PENDING_PER_SENDER: i64 = 20;
/// Claims one resolve pass settles at most.
const RESOLVE_LIMIT: i64 = 500;
const POLL_SECS: u64 = 15;

pub const DEFAULT_MIN_AMOUNT_WEI: &str = "1000000000000000000";
pub const DEFAULT_MAX_AGE_SECS: u64 = 86_400;
pub const DEFAULT_MAX_PENDING: u64 = 2_000;

/// What a tip must be to notify, and how many claims may wait at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TipSettings {
    /// `MARKETPLACE_TIP_MIN_AMOUNT_WEI`: the smallest transfer that notifies.
    pub min_amount_wei: U256,
    /// `MARKETPLACE_TIP_MAX_AGE_SECS`: the oldest transfer (block time before the claim) that notifies.
    pub max_age_secs: i64,
    /// `MARKETPLACE_TIP_MAX_PENDING`: pending claims across every sender.
    pub max_pending: i64,
}

impl Default for TipSettings {
    fn default() -> Self {
        Self::parse(
            DEFAULT_MIN_AMOUNT_WEI,
            DEFAULT_MAX_AGE_SECS,
            DEFAULT_MAX_PENDING,
        )
        .expect("the defaults parse")
    }
}

impl TipSettings {
    pub fn parse(
        min_amount_wei: &str,
        max_age_secs: u64,
        max_pending: u64,
    ) -> anyhow::Result<Self> {
        let min_amount_wei = U256::from_str_radix(min_amount_wei.trim(), 10).map_err(|e| {
            anyhow::anyhow!("MARKETPLACE_TIP_MIN_AMOUNT_WEI is not a wei amount: {e}")
        })?;
        Ok(Self {
            min_amount_wei,
            max_age_secs: i64::try_from(max_age_secs).unwrap_or(i64::MAX),
            max_pending: i64::try_from(max_pending).unwrap_or(i64::MAX),
        })
    }
}

pub fn notification_id(transaction_hash: &str) -> Uuid {
    Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        format!("tip:{transaction_hash}").as_bytes(),
    )
}

/// The events-notifier's `@dcl/http-server` CORS (`src/components.ts`: these
/// methods, `maxAge: 86400`, no origin list): a preflight answers 204 with
/// origin `*` and the requested signed-fetch headers reflected.
const CORS: crate::shared::cors::HttpServerCors = crate::shared::cors::HttpServerCors {
    methods: Some("GET,HEAD,OPTIONS,DELETE,POST,PUT"),
    max_age: "86400",
    nosniff: false,
    preflight_echoes_request: false,
};

pub fn router(state: SharedState) -> Router {
    std::sync::LazyLock::force(&STARTED);
    Router::new()
        .route("/forward-blockchain", post(forward))
        .layer(axum::middleware::from_fn(|req, next| CORS.run(req, next)))
        .with_state(state)
}

/// Loose, before the signature is checked: per client source and IPv6 /48.
static SOURCE_LIMITER: LazyLock<KeyedLimiter> = LazyLock::new(|| KeyedLimiter::new(LIMITER_KEYS));
/// The scope of the signer budget in the shared store.
const FORWARDS_SCOPE: &str = "shop.tip_forwards";
/// The real budget, per signer: one for the node, spent only for a verified
/// signer.
static SIGNER_LIMITER: LazyLock<FleetLimiter> = LazyLock::new(|| {
    FleetLimiter::new(
        FORWARDS_SCOPE,
        FORWARDS_PER_MINUTE,
        std::time::Duration::from_secs(60),
    )
    .with_max_buckets(LIMITER_KEYS)
});

fn retry_later(status: StatusCode, message: &str, secs: i64) -> Response {
    let secs = secs.max(1);
    (
        status,
        [(header::RETRY_AFTER, secs.to_string())],
        Json(json!({ "error": message, "retryAfter": secs })),
    )
        .into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

/// The old route's schema: exactly `{type, transactionHash}`, the type `tip-received`.
fn parse_body(body: &[u8]) -> Result<String, String> {
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(body) else {
        return Err("Invalid JSON body".into());
    };
    if obj.keys().any(|k| k != "type" && k != "transactionHash") {
        return Err("must NOT have additional properties".into());
    }
    match obj.get("type").and_then(Value::as_str) {
        Some(SUBTYPE) => {}
        Some(other) => return Err(format!("Unsupported event type: {other}")),
        None => return Err("must have required property 'type'".into()),
    }
    match obj.get("transactionHash").and_then(Value::as_str) {
        Some(h)
            if h.len() == 66
                && h.starts_with("0x")
                && h[2..].bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Ok(h.to_ascii_lowercase())
        }
        Some(_) => Err("transactionHash must match pattern \"^0x[a-fA-F0-9]{64}$\"".into()),
        None => Err("must have required property 'transactionHash'".into()),
    }
}

async fn forward(
    State(state): State<SharedState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    OriginalUri(original): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let peer = peer.map(|Extension(ConnectInfo(p))| p);
    // Only an address naming one client: a gateway peer (HTTP_TRUSTED_PROXY_CIDRS unset) would be one shared bucket.
    let ip = crate::shared::client_ip::distinct_client_ip(
        &headers,
        peer,
        &state.settings.market.trusted_proxy_cidrs,
    );
    if let Some(ip) = ip
        && !SOURCE_LIMITER.allow(&preauth_keys(&ip))
    {
        return retry_later(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded", 1);
    }
    let signer = match signed_fetch::require_signer_at(
        &headers,
        "post",
        &SignedPath::at(&original, "/forward-blockchain"),
        PayloadPolicy::V6ThenLegacy,
        state.eip1654.as_deref(),
    )
    .await
    {
        Ok(s) => s.into_string().to_ascii_lowercase(),
        Err(e) => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error": e.to_string(),
                    "message": "This endpoint requires a signed fetch request. See ADR-44.",
                })),
            )
                .into_response();
        }
    };
    if !SIGNER_LIMITER.allow(&state.pool, &signer).await {
        return retry_later(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded", 2);
    }
    let tx = match parse_body(&body) {
        Ok(tx) => tx,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    match index_state(&state, STARTED.elapsed()).await {
        IndexState::Serves => {}
        IndexState::Off => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": "Tip confirmation is unavailable on this node",
                    "code": TIP_INDEX_UNAVAILABLE,
                })),
            )
                .into_response();
        }
        IndexState::Behind => {
            return retry_later(
                StatusCode::SERVICE_UNAVAILABLE,
                "Tip confirmation is behind on this node, retry later",
                INDEX_BEHIND_RETRY_SECS,
            );
        }
        IndexState::Unknown => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Tip could not be processed",
            );
        }
    }
    match claim(&state.pool, &state.settings.market.tips, &tx, &signer).await {
        Ok(Outcome::Notified) => StatusCode::NO_CONTENT.into_response(),
        Ok(Outcome::Pending) => (StatusCode::ACCEPTED, Json(json!({}))).into_response(),
        Ok(Outcome::Busy { retry_after_secs }) => retry_later(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many tips waiting for confirmation",
            retry_after_secs,
        ),
        Ok(Outcome::Rejected(why)) => error(StatusCode::BAD_REQUEST, why.message(&tx)),
        Err(e) => {
            tracing::error!(error = %e, tx, "tip forward failed");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Tip could not be processed",
            )
        }
    }
}

/// The 503 body code for a node with no MANA transfer index: a client stops
/// asking. Any other 503 is worth retrying.
const TIP_INDEX_UNAVAILABLE: &str = "tip-index-unavailable";
/// The `Retry-After` of a forward refused while the walk is behind.
const INDEX_BEHIND_RETRY_SECS: i64 = 60;
/// A whole-history cursor not advanced for this long is one nothing walks (or
/// one held at `MARKETPLACE_INDEX_STOP_BLOCK_MATIC`): no index, not a lag.
const INDEX_ABANDONED_SECS: i64 = 3 * 3600;

/// What the MANA transfer index, walked here or by another process, can do
/// for a forward now.
#[derive(Debug, PartialEq, Eq)]
enum IndexState {
    /// A live walk near the head ([`chain_walk::is_walked`] within [`ACCEPT_HORIZON_SECS`]).
    Serves,
    /// No cursor (setting off, or on past [`FIRST_PASS_GRACE`]), one without its
    /// whole history, or one not advanced for [`INDEX_ABANDONED_SECS`]: no claim
    /// can settle.
    Off,
    /// A whole-history walk lagging or paused, or, just after start, the local
    /// walk not started yet: it may serve again soon.
    Behind,
    /// The cursor could not be read.
    Unknown,
}

/// When this process started serving forwards.
static STARTED: std::sync::LazyLock<std::time::Instant> =
    std::sync::LazyLock::new(std::time::Instant::now);
/// How long after start a missing cursor, with the local setting on, reads as
/// the walk's first pass still to come. The walk runs in the index role and
/// may never start there (no Polygon RPC), so past this it reads as no index.
const FIRST_PASS_GRACE: std::time::Duration = std::time::Duration::from_secs(300);

/// What a missing cursor means `uptime` after start.
fn missing_cursor(enabled: bool, uptime: std::time::Duration) -> IndexState {
    if enabled && uptime < FIRST_PASS_GRACE {
        IndexState::Behind
    } else {
        IndexState::Off
    }
}

/// `uptime`: how long this process has served forwards.
async fn index_state(state: &SharedState, uptime: std::time::Duration) -> IndexState {
    let now = chrono::Utc::now();
    match chain_walk::cursor(&state.pool, INDEXER_MANA, NET).await {
        Ok(Some(c)) if !c.full_history => IndexState::Off,
        Ok(Some(c))
            if chain_walk::is_walked(&c, now, chrono::Duration::seconds(ACCEPT_HORIZON_SECS)) =>
        {
            IndexState::Serves
        }
        Ok(Some(c))
            if now.naive_utc().signed_duration_since(c.updated_at)
                > chrono::Duration::seconds(INDEX_ABANDONED_SECS) =>
        {
            IndexState::Off
        }
        Ok(Some(_)) => IndexState::Behind,
        Ok(None) => missing_cursor(state.settings.market.indexes.mana_transfers_enabled, uptime),
        Err(e) => {
            tracing::error!(error = %e, "cannot read the MANA transfer cursor; refusing the tip forward");
            IndexState::Unknown
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Notified,
    Pending,
    Rejected(Rejection),
    /// Every pending claim is too young to evict: retry after this long.
    Busy {
        retry_after_secs: i64,
    },
}

/// Why a claim was refused; each is the old route's 400.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    NotSingleTransfer,
    TooSmall,
    TooOld,
    Malformed,
}

impl Rejection {
    fn message(self, tx: &str) -> String {
        match self {
            Rejection::NotSingleTransfer => {
                format!("Transaction is not a single MANA transfer from the signer: {tx}")
            }
            Rejection::TooSmall => format!("Transaction {tx} transfers less than the minimum tip"),
            Rejection::TooOld => format!("Transaction {tx} is too old"),
            Rejection::Malformed => format!("Transaction {tx} could not be read"),
        }
    }
}

/// Records the claim under the sender's lock and resolves it at once if
/// the index already has it. Past a cap, unmatched claims are evicted
/// oldest first (the sender's own at any age, others' only past
/// [`EVICTABLE_AFTER_SECS`]); when nothing may go, an indexed forward is
/// settled unstored and any other is `Busy`.
pub async fn claim(
    pool: &PgPool,
    settings: &TipSettings,
    tx: &str,
    sender: &str,
) -> anyhow::Result<Outcome> {
    let mut txn = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('tip_claim:' || $1))")
        .bind(sender)
        .execute(&mut *txn)
        .await?;
    let (exists, mine, all): (bool, i64, i64) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM shop.tip_claim WHERE transaction_hash = $1 AND sender = $2), \
                (SELECT count(*) FROM shop.tip_claim WHERE sender = $2), \
                (SELECT count(*) FROM shop.tip_claim)",
    )
    .bind(tx)
    .bind(sender)
    .fetch_one(&mut *txn)
    .await?;
    if !exists {
        let mut room = true;
        let mut all = all;
        if mine >= MAX_PENDING_PER_SENDER {
            let need = mine - MAX_PENDING_PER_SENDER + 1;
            let freed = evict(&mut txn, Some(sender), need, 0).await?;
            all -= freed;
            room = freed >= need;
        }
        // The global count is advisory: concurrent senders may pass it together.
        if room && all >= settings.max_pending {
            let need = all - settings.max_pending + 1;
            room = evict(&mut txn, None, need, EVICTABLE_AFTER_SECS).await? >= need;
        }
        if !room {
            let retry_after_secs =
                retry_after(&mut txn, sender, mine >= MAX_PENDING_PER_SENDER).await?;
            txn.rollback().await?;
            return Ok(resolve_unstored(pool, settings, tx, sender)
                .await?
                .unwrap_or(Outcome::Busy { retry_after_secs }));
        }
        sqlx::query(
            "INSERT INTO shop.tip_claim (transaction_hash, sender) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(tx)
        .bind(sender)
        .execute(&mut *txn)
        .await?;
    }
    txn.commit().await?;
    let resolved = resolve(pool, settings, Some((tx, sender))).await?;
    Ok(resolved
        .into_iter()
        .next()
        .map(|(_, o)| o)
        .unwrap_or(Outcome::Pending))
}

/// SQL: claim `c` has no indexed transfer yet (published or not).
fn unmatched() -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM shop.mana_transfer m WHERE m.network = '{}' \
         AND m.sender = c.sender AND m.transaction_hash = c.transaction_hash)",
        NET.db_name()
    )
}

/// Deletes up to `limit` unmatched claims (of `sender`, or anyone's) at
/// least `min_age_secs` old, oldest first; returns how many. Anyone's claim
/// must also be `min_age_secs` older than the MANA index's newest block, so
/// a stalled or catching-up index evicts no accepted tip it has not reached;
/// that block counts only while the index is bound to its mainnet chain, out
/// of quarantine and not diverged, so a history set apart, or one whose
/// recovery from a reorg is still searching (the branch it recovers may hold
/// the claim's transfer), evicts nobody's claim.
async fn evict(
    conn: &mut PgConnection,
    sender: Option<&str>,
    limit: i64,
    min_age_secs: i64,
) -> sqlx::Result<i64> {
    let n = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM shop.tip_claim d USING ( \
             SELECT c.transaction_hash, c.sender FROM shop.tip_claim c \
             WHERE ($1::text IS NULL OR c.sender = $1) \
               AND c.created_at <= timezone('UTC', now()) - make_interval(secs => $2) AND {} \
               AND ($1::text IS NOT NULL OR c.created_at <= ( \
                   SELECT to_timestamp(k.last_block_time) AT TIME ZONE 'UTC' - make_interval(secs => $2) \
                   FROM shop.chain_cursor k WHERE k.indexer = '{}' AND k.network = '{}' \
                     AND k.chain_id = {} AND k.quarantined_at IS NULL AND k.diverged_at IS NULL)) \
             ORDER BY c.created_at LIMIT $3 FOR UPDATE SKIP LOCKED) e \
         WHERE d.transaction_hash = e.transaction_hash AND d.sender = e.sender",
        unmatched(),
        INDEXER_MANA,
        NET.db_name(),
        NET.chain_id()
    )))
    .bind(sender)
    .bind(super::casts::secs_f64(min_age_secs))
    .bind(limit)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(i64::try_from(n).unwrap_or(i64::MAX))
}

/// Seconds until the oldest unmatched claim may be evicted (the sender's
/// own when `own`), or a resolve pass when every claim is matched.
async fn retry_after(conn: &mut PgConnection, sender: &str, own: bool) -> sqlx::Result<i64> {
    let wait: Option<f64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXTRACT(EPOCH FROM min(c.created_at) + make_interval(secs => $2) - timezone('UTC', now()))::float8 \
         FROM shop.tip_claim c WHERE ($1::text IS NULL OR c.sender = $1) AND {}",
        unmatched()
    )))
    .bind(own.then_some(sender))
    .bind(if own { 0.0 } else { super::casts::secs_f64(EVICTABLE_AFTER_SECS) })
    .fetch_one(conn)
    .await?;
    Ok(wait
        .map_or(i64::try_from(POLL_SECS).unwrap_or(i64::MAX), |w| {
            super::casts::f64_to_i64(w.ceil())
        })
        .clamp(1, EVICTABLE_AFTER_SECS))
}

#[derive(sqlx::FromRow)]
struct ClaimRow {
    transaction_hash: String,
    sender: String,
    created_at: NaiveDateTime,
    recipient: Option<String>,
    amount: Option<String>,
    timestamp: Option<i64>,
}

/// `ethers.formatUnits(wei, 18)`: at least one fraction digit, no trailing zeros.
pub fn format_mana(wei: &str) -> Option<String> {
    let v = U256::from_str_radix(wei, 10).ok()?;
    let unit = U256::from(10u64).pow(U256::from(18u64));
    let frac = format!("{:0>18}", (v % unit).to_string());
    let frac = frac.trim_end_matches('0');
    Some(format!(
        "{}.{}",
        v / unit,
        if frac.is_empty() { "0" } else { frac }
    ))
}

/// JavaScript `String(n)` for a non-negative finite number.
fn js_number(n: f64) -> String {
    if n < 1e21 {
        format!("{n}")
    } else {
        format!("{n:e}").replace('e', "e+")
    }
}

/// The old processor's metadata: `amount` in MANA, `manaAmount` its wei as a JS number.
pub fn metadata(sender: &str, recipient: &str, amount: &str) -> Value {
    let mana_amount = js_number(amount.parse::<f64>().unwrap_or(0.0) * 1e18);
    json!({
        "amount": amount,
        "manaAmount": mana_amount,
        "senderAddress": sender,
        "receiverAddress": recipient,
    })
}

/// Settles a claim that was not stored from the published index; `None` when it cannot yet.
async fn resolve_unstored(
    pool: &PgPool,
    settings: &TipSettings,
    tx: &str,
    sender: &str,
) -> anyhow::Result<Option<Outcome>> {
    let Some(cursor) = chain_walk::ready_cursor(pool, INDEXER_MANA, NET, chrono::Utc::now()).await
    else {
        return Ok(None);
    };
    let rows: Vec<ClaimRow> = sqlx::query_as(
        "SELECT transaction_hash, sender, timezone('UTC', now())::timestamp(3) AS created_at, \
                recipient, amount::text AS amount, timestamp \
         FROM shop.mana_transfer WHERE network = $1 AND sender = $2 AND transaction_hash = $3 AND block_number <= $4 \
         ORDER BY log_index",
    )
    .bind(NET.db_name())
    .bind(sender)
    .bind(tx)
    .bind(cursor.last_block)
    .fetch_all(pool)
    .await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let transfers: Vec<(&str, &str, i64)> = rows
        .iter()
        .filter_map(|r| Some((r.recipient.as_deref()?, r.amount.as_deref()?, r.timestamp?)))
        .collect();
    Ok(Some(match judge(settings, first, &transfers) {
        Ok(n) => {
            insert_notifications(pool, &[n]).await?;
            Outcome::Notified
        }
        Err(why) => Outcome::Rejected(why),
    }))
}

/// The verdict on a claim's published transfers.
fn judge(
    settings: &TipSettings,
    claim: &ClaimRow,
    transfers: &[(&str, &str, i64)],
) -> Result<NewNotification, Rejection> {
    let [(recipient, amount, timestamp)] = transfers else {
        return Err(Rejection::NotSingleTransfer);
    };
    if *recipient == claim.sender {
        return Err(Rejection::NotSingleTransfer);
    }
    let (Ok(address), Ok(wei), Some(mana)) = (
        Address::parse(recipient),
        U256::from_str_radix(amount, 10),
        format_mana(amount),
    ) else {
        return Err(Rejection::Malformed);
    };
    if wei < settings.min_amount_wei {
        return Err(Rejection::TooSmall);
    }
    if claim.created_at.and_utc().timestamp() - timestamp > settings.max_age_secs {
        return Err(Rejection::TooOld);
    }
    Ok(NewNotification {
        id: notification_id(&claim.transaction_hash),
        address,
        kind: KIND.into(),
        metadata: metadata(&claim.sender, recipient, &mana),
        occurred_at: claim.created_at,
    })
}

/// Settles the claims (one, or up to [`RESOLVE_LIMIT`] with `None`) the
/// published index holds a transfer for: a single transfer from the signer
/// notifies its recipient, any other shape is rejected; a claim without one
/// stays pending and is not read.
pub async fn resolve(
    pool: &PgPool,
    settings: &TipSettings,
    only: Option<(&str, &str)>,
) -> anyhow::Result<Vec<(String, Outcome)>> {
    let now = chrono::Utc::now();
    let Some(cursor) = chain_walk::ready_cursor(pool, INDEXER_MANA, NET, now).await else {
        return Ok(Vec::new());
    };
    let mut txn = pool.begin().await?;
    let rows: Vec<ClaimRow> = sqlx::query_as(
        "SELECT c.transaction_hash, c.sender, c.created_at, t.recipient, t.amount::text AS amount, t.timestamp \
         FROM (SELECT * FROM shop.tip_claim tc \
               WHERE ($3::text IS NULL OR (tc.transaction_hash = $3 AND tc.sender = $4)) \
                 AND EXISTS (SELECT 1 FROM shop.mana_transfer m WHERE m.network = $1 AND m.sender = tc.sender \
                             AND m.transaction_hash = tc.transaction_hash AND m.block_number <= $2) \
               ORDER BY tc.created_at, tc.transaction_hash, tc.sender LIMIT $5 FOR UPDATE SKIP LOCKED) c \
         JOIN shop.mana_transfer t ON t.network = $1 AND t.sender = c.sender \
              AND t.transaction_hash = c.transaction_hash AND t.block_number <= $2 \
         ORDER BY c.transaction_hash, c.sender, t.log_index",
    )
    .bind(NET.db_name())
    .bind(cursor.last_block)
    .bind(only.map(|(tx, _)| tx))
    .bind(only.map(|(_, s)| s))
    .bind(RESOLVE_LIMIT)
    .fetch_all(&mut *txn)
    .await?;
    let mut outcomes = Vec::new();
    let mut notifications = Vec::new();
    let mut settled: Vec<(String, String)> = Vec::new();
    for group in
        rows.chunk_by(|a, b| (&a.transaction_hash, &a.sender) == (&b.transaction_hash, &b.sender))
    {
        let first = &group[0];
        let transfers: Vec<(&str, &str, i64)> = group
            .iter()
            .filter_map(|r| Some((r.recipient.as_deref()?, r.amount.as_deref()?, r.timestamp?)))
            .collect();
        let outcome = match judge(settings, first, &transfers) {
            Ok(n) => {
                notifications.push(n);
                Outcome::Notified
            }
            Err(why) => {
                if why == Rejection::Malformed {
                    tracing::warn!(
                        tx = first.transaction_hash,
                        "tip claim: malformed indexed transfer; rejected"
                    );
                }
                Outcome::Rejected(why)
            }
        };
        settled.push((first.transaction_hash.clone(), first.sender.clone()));
        outcomes.push((first.transaction_hash.clone(), outcome));
    }
    insert_notifications(&mut *txn, &notifications).await?;
    let (txs, senders): (Vec<String>, Vec<String>) = settled.into_iter().unzip();
    sqlx::query(
        "DELETE FROM shop.tip_claim c USING UNNEST($1::text[], $2::text[]) AS s(tx, sender) \
         WHERE c.transaction_hash = s.tx AND c.sender = s.sender",
    )
    .bind(&txs)
    .bind(&senders)
    .execute(&mut *txn)
    .await?;
    txn.commit().await?;
    Ok(outcomes)
}

/// Drops the claims the published index has decided against: its head block
/// is [`CLAIM_WINDOW_SECS`] past the claim and it holds no transfer of the
/// signer in that transaction. The readiness is checked in the same
/// statement, so an index that is unpublished, stale, rebound, in quarantine
/// or recovering from a reorg (its publication withdrawn) expires nothing.
/// Returns how many.
async fn expire(pool: &PgPool) -> anyhow::Result<u64> {
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM shop.tip_claim c USING shop.chain_cursor k \
         WHERE k.indexer = '{}' AND k.network = '{}' AND {} AND k.diverged_at IS NULL \
           AND c.created_at + make_interval(secs => $1) <= to_timestamp(k.last_block_time) AT TIME ZONE 'UTC' \
           AND {}",
        INDEXER_MANA,
        NET.db_name(),
        chain_walk::ready_sql("k", "timezone('UTC', now())"),
        unmatched()
    )))
    .bind(super::casts::secs_f64(CLAIM_WINDOW_SECS))
    .execute(pool)
    .await?
    .rows_affected())
}

/// What one `tip-notifications` pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pass {
    /// Whether the published index could answer.
    pub ready: bool,
    pub notified: usize,
    pub rejected: usize,
    pub expired: u64,
    pub waiting: i64,
    /// The oldest waiting claim's age, in seconds.
    pub oldest_secs: Option<i64>,
}

/// One pass of the job: with the index published, settles what it holds and
/// expires what it decided against; without it, keeps every claim.
pub async fn pass(pool: &PgPool, settings: &TipSettings) -> anyhow::Result<Pass> {
    let ready = chain_walk::ready_cursor(pool, INDEXER_MANA, NET, chrono::Utc::now())
        .await
        .is_some();
    let mut pass = Pass {
        ready,
        ..Pass::default()
    };
    if ready {
        let outcomes = resolve(pool, settings, None).await?;
        pass.notified = outcomes
            .iter()
            .filter(|(_, o)| *o == Outcome::Notified)
            .count();
        pass.rejected = outcomes.len() - pass.notified;
        pass.expired = expire(pool).await?;
    }
    let (waiting, oldest): (i64, Option<f64>) = sqlx::query_as(
        "SELECT count(*), EXTRACT(EPOCH FROM timezone('UTC', now()) - min(created_at))::float8 FROM shop.tip_claim",
    )
    .fetch_one(pool)
    .await?;
    pass.waiting = waiting;
    pass.oldest_secs = oldest.map(|s| super::casts::f64_to_i64(s.floor()));
    Ok(pass)
}

pub fn spawn_job(state: &SharedState, jobs: &Jobs) {
    let settings = state.settings.market.tips.clone();
    if !state.settings.market.indexes.mana_transfers_enabled {
        tracing::warn!(
            "MARKETPLACE_MANA_TRANSFERS_INDEX_ENABLED is off here: tip forwards answer 503 unless another process walks the MANA transfer index on this database"
        );
    }
    let pool = state.pool.clone();
    jobs.spawn_periodic_leased(
        "tip-notifications",
        PeriodicCfg::every(Duration::from_secs(POLL_SECS))
            .with_jitter(Duration::from_secs(5))
            .with_error_backoff(Duration::from_secs(300)),
        move |ctx| {
            let (pool, settings) = (pool.clone(), settings.clone());
            async move {
                let Pass {
                    ready,
                    notified,
                    rejected,
                    expired,
                    waiting,
                    oldest_secs,
                } = pass(&pool, &settings).await?;
                let oldest = oldest_secs.map_or(String::new(), |s| format!(", oldest {s}s"));
                if !ready {
                    ctx.progress(format!(
                        "MANA transfer index ({}) not ready: {waiting} tip(s) kept waiting{oldest}",
                        NET.db_name()
                    ));
                    return Ok(());
                }
                if notified > 0 || rejected > 0 || expired > 0 {
                    tracing::info!(notified, rejected, expired, "tip notifications");
                }
                ctx.progress(format!(
                    "{notified} notified, {rejected} rejected, {waiting} waiting{oldest}, {expired} expired"
                ));
                Ok(())
            }
        },
    );
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        reason = "test fixtures use small literal values"
    )]

    use super::*;

    #[test]
    fn amounts_format_as_the_old_processor() {
        assert_eq!(format_mana("10000000000000000000").as_deref(), Some("10.0"));
        assert_eq!(format_mana("1500000000000000000").as_deref(), Some("1.5"));
        assert_eq!(format_mana("1").as_deref(), Some("0.000000000000000001"));
        assert_eq!(format_mana("0").as_deref(), Some("0.0"));
        let m = metadata("0xa", "0xb", "10.0");
        assert_eq!(m["manaAmount"], "10000000000000000000");
        assert_eq!(metadata("0xa", "0xb", "1500.0")["manaAmount"], "1.5e+21");
        assert_eq!(
            metadata("0xa", "0xb", "0.1")["manaAmount"],
            "100000000000000000"
        );
    }

    const TIPPER: &str = "0x00000000000000000000000000000000000000a1";
    const RECEIVER: &str = "0x00000000000000000000000000000000000000b2";

    fn hash(n: u8) -> String {
        format!("0x{:064x}", n)
    }

    fn now_secs() -> i64 {
        chrono::Utc::now().timestamp()
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one argument per seeded transfer column"
    )]
    async fn transfer(
        pool: &PgPool,
        block: i64,
        log: i32,
        tx: &str,
        from: &str,
        to: &str,
        amount: &str,
        timestamp: i64,
    ) {
        sqlx::query(
            "INSERT INTO shop.mana_transfer (network, block_number, log_index, transaction_hash, sender, recipient, amount, timestamp) \
             VALUES ('matic', $1, $2, $3, $4, $5, $6::numeric, $7)",
        )
        .bind(block)
        .bind(log)
        .bind(tx)
        .bind(from)
        .bind(to)
        .bind(amount)
        .bind(timestamp)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn publish(pool: &PgPool, block: i64) {
        publish_at(pool, block, now_secs()).await;
    }

    async fn publish_at(pool: &PgPool, block: i64, time: i64) {
        put_cursor(pool, block, time, true, "0 seconds", true).await;
    }

    /// The `mana_transfers` cursor at `block` (mined at `time`), with its whole
    /// history or not, last advanced `advanced` ago by the database clock, and
    /// published there or not.
    async fn put_cursor(
        pool: &PgPool,
        block: i64,
        time: i64,
        full: bool,
        advanced: &str,
        published: bool,
    ) {
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_time, folded_block, folded_at, full_history, updated_at, chain_id) \
             VALUES ('mana_transfers', 'matic', 0, $1, $2, CASE WHEN $3 THEN $1 END, CASE WHEN $3 THEN timezone('UTC', now()) END, $4, timezone('UTC', now()) - $5::interval, 137) \
             ON CONFLICT (indexer, network) DO UPDATE SET last_block = $1, last_block_time = $2, \
               folded_block = EXCLUDED.folded_block, folded_at = EXCLUDED.folded_at, full_history = $4, updated_at = EXCLUDED.updated_at",
        )
        .bind(block)
        .bind(time)
        .bind(published)
        .bind(full)
        .bind(advanced)
        .execute(pool)
        .await
        .unwrap();
    }

    /// An unmatched claim waits until the published index's head is an hour
    /// of chain time past it (a tip slow to mine), then expires; the wall
    /// clock alone expires nothing.
    #[tokio::test]
    async fn unmatched_claims_wait_an_hour_of_indexed_chain() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_expiry").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::default();
        for n in 1..=3u8 {
            claim(pool, &settings, &hash(n), TIPPER).await.unwrap();
        }
        age_claim(pool, 1, 50).await;
        age_claim(pool, 2, 61).await;
        assert_eq!(expire(pool).await.unwrap(), 0, "no index, no expiry");
        publish_at(pool, 100, now_secs() - 30 * 60).await;
        assert_eq!(
            expire(pool).await.unwrap(),
            0,
            "a head 29 minutes past the oldest claim decides nothing"
        );
        publish_at(pool, 200, now_secs()).await;
        assert_eq!(expire(pool).await.unwrap(), 1);
        assert_eq!(
            stored(pool).await,
            vec![hash(1), hash(3)],
            "50 minutes old still waits"
        );
        db.drop().await;
    }

    /// Accepted tips outlive an index outage of hours: no pass expires them
    /// while the index is unpublished, and on recovery the real tip notifies
    /// exactly once with its claim's time, its age judged at the claim;
    /// mismatched, multi-transfer and small claims never notify, and the
    /// mismatched one expires only once the recovered head passes its hour.
    #[tokio::test]
    async fn an_accepted_tip_survives_an_index_outage_past_the_hour() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_outage").await else {
            return;
        };
        let pool = &db.pool;
        // A short maximum age: a late resolve must not make the tip too old.
        let settings =
            TipSettings::parse(DEFAULT_MIN_AMOUNT_WEI, 600, DEFAULT_MAX_PENDING).unwrap();
        publish(pool, 100).await;
        for n in 1..=4u8 {
            assert_eq!(
                claim(pool, &settings, &hash(n), TIPPER).await.unwrap(),
                Outcome::Pending
            );
            age_claim(pool, n, 180).await;
        }
        // The walk stopped three hours ago, just after the claims.
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block_time = $1, folded_at = folded_at - interval '3 hours', \
                 updated_at = updated_at - interval '3 hours' WHERE indexer = 'mana_transfers'",
        )
        .bind(now_secs() - 3 * 3600)
        .execute(pool)
        .await
        .unwrap();
        for _ in 0..3 {
            let p = pass(pool, &settings).await.unwrap();
            assert!(!p.ready);
            assert_eq!((p.expired, p.waiting), (0, 4), "kept through the outage");
            assert!(p.oldest_secs.unwrap() >= 3 * 3600 - 5, "{p:?}");
        }
        assert_eq!(tip_count(pool).await, 0);

        let claimed = now_secs() - 3 * 3600;
        let one = "1000000000000000000";
        // Mined five minutes before its claim: within the maximum age of the claim.
        transfer(pool, 150, 0, &hash(1), TIPPER, RECEIVER, one, claimed - 300).await;
        transfer(
            pool,
            160,
            0,
            &hash(2),
            &other(2),
            RECEIVER,
            one,
            claimed + 60,
        )
        .await;
        transfer(pool, 170, 0, &hash(3), TIPPER, RECEIVER, one, claimed + 60).await;
        transfer(pool, 170, 1, &hash(3), TIPPER, RECEIVER, one, claimed + 60).await;
        transfer(pool, 180, 0, &hash(4), TIPPER, RECEIVER, "1", claimed + 60).await;
        // It comes back and publishes half an hour of chain past the claims.
        publish_at(pool, 200, claimed + 30 * 60).await;
        let p = pass(pool, &settings).await.unwrap();
        assert!(p.ready);
        assert_eq!(
            (p.notified, p.rejected, p.expired, p.waiting),
            (1, 2, 0, 1),
            "the stranger's transaction is not decided yet: {p:?}"
        );
        assert_eq!(stored(pool).await, vec![hash(2)]);
        publish_at(pool, 300, now_secs()).await;
        let p = pass(pool, &settings).await.unwrap();
        assert_eq!((p.notified, p.expired, p.waiting), (0, 1, 0), "{p:?}");

        assert_eq!(tip_count(pool).await, 1);
        let (address, id, late): (String, Uuid, f64) = sqlx::query_as(
            "SELECT address, id, EXTRACT(EPOCH FROM timezone('UTC', now()) - occurred_at)::float8 \
             FROM social.notifications WHERE type = 'tip_received'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            (address.as_str(), id),
            (RECEIVER, notification_id(&hash(1)))
        );
        assert!(late >= f64::from(3 * 3600 - 5), "the claim's time: {late}");

        // A forward repeated after settlement is a new claim, judged at its
        // own time; neither it nor further passes notify again.
        assert_eq!(
            claim(pool, &TipSettings::default(), &hash(1), TIPPER)
                .await
                .unwrap(),
            Outcome::Notified
        );
        assert_eq!(
            claim(pool, &settings, &hash(1), TIPPER).await.unwrap(),
            Outcome::Rejected(Rejection::TooOld)
        );
        pass(pool, &settings).await.unwrap();
        assert_eq!(tip_count(pool).await, 1);
        db.drop().await;
    }

    /// A cursor that cannot decide (none, in quarantine, recovering from a
    /// reorg, on another chain, stale or without its whole history) expires
    /// no claim, however far its head is past it.
    #[tokio::test]
    async fn an_index_that_cannot_decide_expires_nothing() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_undecided").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::default();
        claim(pool, &settings, &hash(1), TIPPER).await.unwrap();
        age_claim(pool, 1, 600).await;
        let set = |sql: &'static str| async move {
            publish(pool, 100).await;
            sqlx::query(sql).execute(pool).await.unwrap();
        };
        assert_eq!(pass(pool, &settings).await.unwrap().waiting, 1, "no cursor");
        for (case, sql) in [
            (
                "quarantined",
                "UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), quarantine_reason = 'test'",
            ),
            (
                "diverged",
                "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL, diverged_at = timezone('UTC', now())",
            ),
            (
                "diverged, still published",
                "UPDATE shop.chain_cursor SET diverged_at = timezone('UTC', now())",
            ),
            ("another chain", "UPDATE shop.chain_cursor SET chain_id = 1"),
            (
                "stale",
                "UPDATE shop.chain_cursor SET folded_at = folded_at - interval '45 minutes'",
            ),
            (
                "partial history",
                "UPDATE shop.chain_cursor SET full_history = false",
            ),
            (
                "unpublished head",
                "UPDATE shop.chain_cursor SET folded_block = last_block - 1",
            ),
        ] {
            set(sql).await;
            assert_eq!(expire(pool).await.unwrap(), 0, "{case}");
            assert_eq!(pass(pool, &settings).await.unwrap().waiting, 1, "{case}");
            sqlx::query(
                "UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL, diverged_at = NULL, chain_id = 137",
            )
            .execute(pool)
            .await
            .unwrap();
        }
        publish(pool, 100).await;
        assert_eq!(pass(pool, &settings).await.unwrap().expired, 1);
        assert_eq!(tip_count(pool).await, 0);
        db.drop().await;
    }

    fn forward_app(trusted: &[&str]) -> Router {
        let mut settings = crate::market::Settings::for_tests();
        settings.market.trusted_proxy_cidrs = trusted.iter().map(|c| c.parse().unwrap()).collect();
        forward_router(crate::market::tests::support::state_without_db_settings(
            settings,
        ))
    }

    fn forward_router(state: SharedState) -> Router {
        Router::new().nest("/events-notifier", router(state))
    }

    const PATH: &str = "/events-notifier/forward-blockchain";

    async fn send_signed(
        app: &Router,
        peer: &str,
        real_ip: Option<&str>,
        signed: Option<&crate::outfits::testkit::Wallet>,
    ) -> StatusCode {
        send_signed_body(app, peer, real_ip, signed, "{}".into())
            .await
            .status()
    }

    async fn send_signed_body(
        app: &Router,
        peer: &str,
        real_ip: Option<&str>,
        signed: Option<&crate::outfits::testkit::Wallet>,
        body: String,
    ) -> Response {
        use tower::ServiceExt;
        let mut req = axum::http::Request::post(PATH)
            .extension(ConnectInfo(SocketAddr::new(peer.parse().unwrap(), 4242)));
        if let Some(ip) = real_ip {
            req = req.header("x-real-ip", ip);
        }
        if let Some(w) = signed {
            for (k, v) in &crate::outfits::testkit::signed_headers(w, "post", PATH).await {
                req = req.header(k, v);
            }
        }
        app.clone()
            .oneshot(req.body(axum::body::Body::from(body)).unwrap())
            .await
            .unwrap()
    }

    async fn send_from(app: &Router, peer: &str, real_ip: Option<&str>) -> StatusCode {
        send_signed(app, peer, real_ip, None).await
    }

    /// Before the signature a public peer, or a trusted proxy's `X-Real-IP`,
    /// is the key; a rotated header from anyone else changes nothing.
    #[tokio::test]
    async fn unsigned_forwards_are_loosely_limited_per_client() {
        let app = forward_app(&["192.0.2.0/24"]);
        for n in 0..PREAUTH_PER_MINUTE {
            let spoof = format!("198.51.100.{}", n % 250);
            assert_eq!(
                send_from(&app, "203.0.113.77", Some(&spoof)).await,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            send_from(&app, "203.0.113.77", Some("198.51.100.250")).await,
            StatusCode::TOO_MANY_REQUESTS,
            "an untrusted peer's header is ignored"
        );
        for _ in 0..PREAUTH_PER_MINUTE {
            assert_eq!(
                send_from(&app, "192.0.2.9", Some("2001:db8:7:7::1")).await,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            send_from(&app, "192.0.2.10", Some("2001:db8:7:7::2")).await,
            StatusCode::TOO_MANY_REQUESTS,
            "the proxied client's /64"
        );
        assert_eq!(
            send_from(&app, "192.0.2.9", Some("203.0.113.78")).await,
            StatusCode::UNAUTHORIZED
        );
    }

    /// With no trusted proxy the gateway is the peer of every client: junk
    /// through it builds no shared bucket, and a signed tip still passes.
    #[tokio::test]
    async fn an_unlisted_gateway_peer_shares_no_bucket() {
        let app = forward_app(&[]);
        for _ in 0..3 * PREAUTH_PER_MINUTE {
            assert_eq!(
                send_from(&app, "10.9.0.2", Some("198.51.100.1")).await,
                StatusCode::UNAUTHORIZED
            );
        }
        let w = crate::outfits::testkit::scratch_wallet();
        assert_eq!(
            send_signed(&app, "10.9.0.2", None, Some(&w)).await,
            StatusCode::BAD_REQUEST,
            "past the limiters to the body check"
        );
    }

    /// Unsigned junk from one client never spends a signer's budget; each
    /// signer has its own.
    #[tokio::test]
    async fn signed_forwards_are_limited_per_signer() {
        // Over a database: without one each spend waits out the store's
        // deadline, long enough for the bucket to refill under the loop.
        let mut settings = crate::market::Settings::for_tests();
        settings.market.trusted_proxy_cidrs = vec!["192.0.2.0/24".parse().unwrap()];
        let Some(state) = crate::market::tests::support::state_with_db(settings).await else {
            eprintln!("SKIP: the signer's forward budget needs CATALYST_TEST_DATABASE_URL");
            return;
        };
        let app = forward_router(state);
        for _ in 0..PREAUTH_PER_MINUTE + 10 {
            send_from(&app, "192.0.2.1", Some("198.51.100.66")).await;
        }
        let w = crate::outfits::testkit::scratch_wallet();
        for n in 0..FORWARDS_PER_MINUTE {
            let client = format!("203.0.114.{n}");
            assert_eq!(
                send_signed(&app, "192.0.2.1", Some(&client), Some(&w)).await,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            send_signed(&app, "192.0.2.1", Some("203.0.114.200"), Some(&w)).await,
            StatusCode::TOO_MANY_REQUESTS,
            "the signer's budget, whatever its address"
        );
        let other = crate::outfits::testkit::scratch_wallet();
        assert_eq!(
            send_signed(&app, "192.0.2.1", Some("203.0.114.200"), Some(&other)).await,
            StatusCode::BAD_REQUEST
        );
    }

    /// Two processes over one database give a signer one forward budget
    /// between them. Each stands for a process's limiter, with the route's
    /// scope and capacity, over an hour's window so that neither refills
    /// while the test runs, and waits for the store as long as a loaded runner
    /// needs. Under the production deadline a slow answer leaves a process's
    /// own budget standing, which the fleet limiter's own tests cover; the
    /// route's limiter is spent through the route above.
    #[tokio::test]
    async fn two_processes_share_one_forward_budget() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            eprintln!("SKIP: the shared forward budget needs CATALYST_TEST_DATABASE_URL");
            return;
        };
        let process = || {
            FleetLimiter::new(
                FORWARDS_SCOPE,
                FORWARDS_PER_MINUTE,
                std::time::Duration::from_secs(3600),
            )
            .with_store_deadline(std::time::Duration::from_secs(30))
        };
        let (here, peer) = (process(), process());
        let signer = format!("0x{}", uuid::Uuid::new_v4().simple());
        let mut admitted = 0;
        for attempt in 0..2 * FORWARDS_PER_MINUTE {
            let limiter = if attempt % 2 == 0 { &here } else { &peer };
            if limiter.allow(&pool, &signer).await {
                admitted += 1;
            }
        }
        assert_eq!(admitted, FORWARDS_PER_MINUTE, "the budget, not twice it");
    }

    async fn tip_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM social.notifications WHERE type = 'tip_received'")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// Pending until the published index holds the transfer, then the
    /// recipient is told once; unpublished blocks, a stranger's claim and a
    /// multi-transfer transaction never notify, and the sender's cap evicts.
    #[tokio::test]
    async fn a_tip_notifies_its_recipient_once_the_index_publishes_it() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::default();
        let tip = "2500000000000000000";
        let t = now_secs();
        transfer(pool, 100, 0, &hash(1), TIPPER, RECEIVER, tip, t).await;
        assert_eq!(
            claim(pool, &settings, &hash(1), TIPPER).await.unwrap(),
            Outcome::Pending,
            "an index that is not ready answers nothing"
        );
        publish(pool, 150).await;
        let outcomes = resolve(pool, &settings, None).await.unwrap();
        assert_eq!(outcomes, vec![(hash(1), Outcome::Notified)]);
        assert_eq!(
            claim(pool, &settings, &hash(1), TIPPER).await.unwrap(),
            Outcome::Notified,
            "a repeated forward is idempotent"
        );
        assert_eq!(tip_count(pool).await, 1);
        let (address, metadata, id): (String, Value, Uuid) = sqlx::query_as(
            "SELECT address, metadata, id FROM social.notifications WHERE type = 'tip_received'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            (address.as_str(), id),
            (RECEIVER, notification_id(&hash(1)))
        );
        assert_eq!(
            metadata,
            json!({"amount": "2.5", "manaAmount": "2500000000000000000", "senderAddress": TIPPER, "receiverAddress": RECEIVER})
        );

        transfer(pool, 200, 0, &hash(2), TIPPER, RECEIVER, tip, t).await;
        assert_eq!(
            claim(pool, &settings, &hash(2), TIPPER).await.unwrap(),
            Outcome::Pending,
            "past the published block"
        );
        transfer(pool, 120, 0, &hash(3), TIPPER, RECEIVER, tip, t).await;
        assert_eq!(
            claim(
                pool,
                &settings,
                &hash(3),
                "0x00000000000000000000000000000000000000c3"
            )
            .await
            .unwrap(),
            Outcome::Pending,
            "someone else's transfer never matches"
        );
        transfer(pool, 130, 0, &hash(4), TIPPER, RECEIVER, tip, t).await;
        transfer(pool, 130, 1, &hash(4), TIPPER, RECEIVER, tip, t).await;
        assert_eq!(
            claim(pool, &settings, &hash(4), TIPPER).await.unwrap(),
            Outcome::Rejected(Rejection::NotSingleTransfer)
        );
        assert_eq!(tip_count(pool).await, 1);

        sqlx::query("UPDATE shop.tip_claim SET created_at = created_at - interval '2 hours'")
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(
            expire(pool).await.unwrap(),
            1,
            "the stranger's claim goes; hash(2)'s transfer is indexed, so it waits"
        );
        assert_eq!(stored(pool).await, vec![hash(2)]);
        publish(pool, 250).await;
        assert_eq!(
            resolve(pool, &settings, None).await.unwrap(),
            vec![(hash(2), Outcome::Notified)]
        );
        for n in 10..10 + MAX_PENDING_PER_SENDER as u8 {
            assert_eq!(
                claim(pool, &settings, &hash(n), TIPPER).await.unwrap(),
                Outcome::Pending
            );
        }
        sqlx::query("UPDATE shop.tip_claim SET created_at = created_at - interval '1 minute' WHERE transaction_hash = $1")
            .bind(hash(10))
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(
            claim(pool, &settings, &hash(99), TIPPER).await.unwrap(),
            Outcome::Pending,
            "past the sender's cap its own oldest claim makes room"
        );
        let mine: Vec<String> =
            sqlx::query_scalar("SELECT transaction_hash FROM shop.tip_claim WHERE sender = $1")
                .bind(TIPPER)
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(mine.len(), MAX_PENDING_PER_SENDER as usize);
        assert!(!mine.contains(&hash(10)) && mine.contains(&hash(99)));
        assert_eq!(
            claim(pool, &settings, &hash(11), TIPPER).await.unwrap(),
            Outcome::Pending,
            "a repeated claim is not a new one"
        );
        db.drop().await;
    }

    /// Below the minimum or mined more than the maximum age before the
    /// claim is refused with the old route's 400; the boundaries notify.
    #[tokio::test]
    async fn small_or_old_tips_are_rejected() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_thresholds").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::default();
        let t = now_secs();
        let one = "1000000000000000000";
        transfer(pool, 10, 0, &hash(1), TIPPER, RECEIVER, "1", t).await;
        transfer(
            pool,
            11,
            0,
            &hash(2),
            TIPPER,
            RECEIVER,
            "999999999999999999",
            t,
        )
        .await;
        transfer(pool, 12, 0, &hash(3), TIPPER, RECEIVER, one, t).await;
        transfer(
            pool,
            13,
            0,
            &hash(4),
            TIPPER,
            RECEIVER,
            one,
            t - 86_400 - 60,
        )
        .await;
        transfer(
            pool,
            14,
            0,
            &hash(5),
            TIPPER,
            RECEIVER,
            one,
            t - 86_400 + 60,
        )
        .await;
        transfer(pool, 15, 0, &hash(6), TIPPER, TIPPER, one, t).await;
        publish(pool, 100).await;
        let expect = [
            (1, Outcome::Rejected(Rejection::TooSmall)),
            (2, Outcome::Rejected(Rejection::TooSmall)),
            (3, Outcome::Notified),
            (4, Outcome::Rejected(Rejection::TooOld)),
            (5, Outcome::Notified),
            (6, Outcome::Rejected(Rejection::NotSingleTransfer)),
        ];
        for (n, outcome) in expect {
            assert_eq!(
                claim(pool, &settings, &hash(n), TIPPER).await.unwrap(),
                outcome,
                "tx {n}"
            );
        }
        assert_eq!(tip_count(pool).await, 2);
        assert_eq!(
            claim_count(pool).await,
            0,
            "every verdict settles its claim"
        );
        let lenient = TipSettings::parse("1", 10 * 86_400, 10).unwrap();
        transfer(pool, 16, 0, &hash(7), TIPPER, RECEIVER, "1", t - 2 * 86_400).await;
        assert_eq!(
            claim(pool, &lenient, &hash(7), TIPPER).await.unwrap(),
            Outcome::Notified,
            "the thresholds are settings"
        );
        db.drop().await;
    }

    async fn stored(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT transaction_hash FROM shop.tip_claim ORDER BY transaction_hash")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    async fn age_claim(pool: &PgPool, n: u8, minutes: i32) {
        sqlx::query(
            "UPDATE shop.tip_claim SET created_at = created_at - make_interval(mins => $2) WHERE transaction_hash = $1",
        )
        .bind(hash(n))
        .bind(minutes)
        .execute(pool)
        .await
        .unwrap();
    }

    fn other(n: u8) -> String {
        format!("0x{:040x}", 0xf00 + u32::from(n))
    }

    /// Past the global cap the oldest unmatched claim old enough to evict
    /// makes room; a matched one never goes; with none old enough a forward
    /// is retryably busy, unless the index already holds it.
    #[tokio::test]
    async fn the_pending_claims_have_a_global_cap() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_cap").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::parse(DEFAULT_MIN_AMOUNT_WEI, DEFAULT_MAX_AGE_SECS, 3).unwrap();
        for n in 1..=3u8 {
            assert_eq!(
                claim(pool, &settings, &hash(n), &other(n)).await.unwrap(),
                Outcome::Pending
            );
        }
        let Outcome::Busy { retry_after_secs } =
            claim(pool, &settings, &hash(9), &other(9)).await.unwrap()
        else {
            panic!("fresh claims are not evicted");
        };
        assert!(
            (EVICTABLE_AFTER_SECS - 5..=EVICTABLE_AFTER_SECS).contains(&retry_after_secs),
            "{retry_after_secs}"
        );
        let t = now_secs();
        let one = "1000000000000000000";
        transfer(pool, 10, 0, &hash(20), TIPPER, RECEIVER, one, t).await;
        transfer(pool, 11, 0, &hash(21), TIPPER, RECEIVER, "1", t).await;
        assert!(
            matches!(
                claim(pool, &settings, &hash(20), TIPPER).await.unwrap(),
                Outcome::Busy { .. }
            ),
            "an index that is not ready answers nothing"
        );
        publish(pool, 100).await;
        assert_eq!(
            claim(pool, &settings, &hash(20), TIPPER).await.unwrap(),
            Outcome::Notified,
            "an indexed tip is notified past the cap"
        );
        assert_eq!(
            claim(pool, &settings, &hash(21), TIPPER).await.unwrap(),
            Outcome::Rejected(Rejection::TooSmall)
        );
        assert_eq!(stored(pool).await, vec![hash(1), hash(2), hash(3)]);

        // hash(1) is the oldest but its transfer is indexed (not yet published).
        age_claim(pool, 1, 30).await;
        age_claim(pool, 2, 10).await;
        transfer(pool, 500, 0, &hash(1), &other(1), RECEIVER, one, t).await;
        // An index whose history is set apart evicts nobody's claim.
        sqlx::query("UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), quarantine_reason = 'test' WHERE indexer = 'mana_transfers'")
            .execute(pool)
            .await
            .unwrap();
        assert!(matches!(
            claim(pool, &settings, &hash(9), &other(9)).await.unwrap(),
            Outcome::Busy { .. }
        ));
        assert_eq!(stored(pool).await, vec![hash(1), hash(2), hash(3)]);
        sqlx::query("UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL WHERE indexer = 'mana_transfers'")
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(
            claim(pool, &settings, &hash(9), &other(9)).await.unwrap(),
            Outcome::Pending
        );
        assert_eq!(stored(pool).await, vec![hash(1), hash(3), hash(9)]);
        assert_eq!(tip_count(pool).await, 1);
        db.drop().await;
    }

    /// While the MANA index's recovery from a reorg searches (its
    /// publication withdrawn, its cursor marked diverged), the global cap
    /// evicts nobody's claim: the branch it recovers may hold the claim's
    /// transfer. Once it recovers with that transfer, the claim resolves.
    #[tokio::test]
    async fn a_diverged_index_evicts_nobodys_claim_at_the_global_cap() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_cap_diverged").await
        else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::parse(DEFAULT_MIN_AMOUNT_WEI, DEFAULT_MAX_AGE_SECS, 3).unwrap();
        publish(pool, 100).await;
        for n in 1..=3u8 {
            assert_eq!(
                claim(pool, &settings, &hash(n), &other(n)).await.unwrap(),
                Outcome::Pending
            );
            age_claim(pool, n, 10).await;
        }
        // The index found its cursor block on another branch: withdrawn and
        // marked diverged while its search waits on an older header.
        sqlx::query(
            "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL, \
                 diverged_at = timezone('UTC', now()) WHERE indexer = 'mana_transfers'",
        )
        .execute(pool)
        .await
        .unwrap();
        assert!(matches!(
            claim(pool, &settings, &hash(9), &other(9)).await.unwrap(),
            Outcome::Busy { .. }
        ));
        assert_eq!(stored(pool).await, vec![hash(1), hash(2), hash(3)]);
        // The recovery reads a branch that holds hash(1)'s transfer, clears
        // the mark and publishes again.
        transfer(
            pool,
            150,
            0,
            &hash(1),
            &other(1),
            RECEIVER,
            "1000000000000000000",
            now_secs(),
        )
        .await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 200, last_block_time = $1, folded_block = 200, \
                 folded_at = timezone('UTC', now()), diverged_at = NULL WHERE indexer = 'mana_transfers'",
        )
        .bind(now_secs())
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(
            claim(pool, &settings, &hash(1), &other(1)).await.unwrap(),
            Outcome::Notified
        );
        db.drop().await;
    }

    /// The cap is full of a flood's claims when a real tip is forwarded; its
    /// transfer is indexed only afterwards, and it is still notified while
    /// the flood goes on.
    #[tokio::test]
    async fn a_tip_forwarded_into_a_full_cap_is_notified_once_indexed() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_cap_late").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::parse(DEFAULT_MIN_AMOUNT_WEI, DEFAULT_MAX_AGE_SECS, 3).unwrap();
        publish(pool, 100).await;
        for n in 1..=3u8 {
            claim(pool, &settings, &hash(n), &other(n)).await.unwrap();
            age_claim(pool, n, 10).await;
        }
        assert_eq!(
            claim(pool, &settings, &hash(50), TIPPER).await.unwrap(),
            Outcome::Pending,
            "the real tip is stored"
        );
        for n in 4..=8u8 {
            claim(pool, &settings, &hash(n), &other(n)).await.unwrap();
        }
        assert!(
            stored(pool).await.contains(&hash(50)),
            "the flood cannot evict it yet"
        );
        transfer(
            pool,
            150,
            0,
            &hash(50),
            TIPPER,
            RECEIVER,
            "1000000000000000000",
            now_secs(),
        )
        .await;
        publish(pool, 200).await;
        let outcomes = resolve(pool, &settings, None).await.unwrap();
        assert!(
            outcomes.contains(&(hash(50), Outcome::Notified)),
            "{outcomes:?}"
        );
        assert_eq!(tip_count(pool).await, 1);
        db.drop().await;
    }

    /// While the MANA index has not reached blocks mined well after a claim
    /// (stalled, or catching up), no other sender's forward evicts it.
    #[tokio::test]
    async fn an_accepted_claim_outlives_a_stalled_index() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_stall").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::parse(DEFAULT_MIN_AMOUNT_WEI, DEFAULT_MAX_AGE_SECS, 3).unwrap();
        publish_at(pool, 100, now_secs() - 3_600).await;
        claim(pool, &settings, &hash(50), TIPPER).await.unwrap();
        for n in 1..=2u8 {
            claim(pool, &settings, &hash(n), &other(n)).await.unwrap();
        }
        for n in [50, 1, 2] {
            age_claim(pool, n, 30).await;
        }
        for n in 3..=8u8 {
            assert!(matches!(
                claim(pool, &settings, &hash(n), &other(n)).await.unwrap(),
                Outcome::Busy { .. }
            ));
        }
        assert_eq!(stored(pool).await, vec![hash(1), hash(2), hash(50)]);
        publish_at(pool, 200, now_secs() - 1_700).await;
        assert!(
            matches!(
                claim(pool, &settings, &hash(9), &other(9)).await.unwrap(),
                Outcome::Busy { .. }
            ),
            "the index is not yet 5 minutes past the claims"
        );
        publish_at(pool, 300, now_secs()).await;
        assert_eq!(
            claim(pool, &settings, &hash(9), &other(9)).await.unwrap(),
            Outcome::Pending,
            "an index past them may evict"
        );
        assert_eq!(stored(pool).await.len(), 3);
        db.drop().await;
    }

    /// A transfer the index holds in a shape the producer cannot read rejects
    /// its own claim; the rest of the batch is still settled.
    #[tokio::test]
    async fn a_malformed_transfer_rejects_only_its_claim() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_malformed").await else {
            return;
        };
        let pool = &db.pool;
        let settings = TipSettings::default();
        let t = now_secs();
        let one = "1000000000000000000";
        claim(pool, &settings, &hash(1), TIPPER).await.unwrap();
        claim(pool, &settings, &hash(2), TIPPER).await.unwrap();
        sqlx::query("ALTER TABLE shop.mana_transfer DROP CONSTRAINT mana_transfer_recipient_check")
            .execute(pool)
            .await
            .unwrap();
        transfer(pool, 10, 0, &hash(1), TIPPER, "0xnot-an-address", one, t).await;
        transfer(pool, 11, 0, &hash(2), TIPPER, RECEIVER, one, t).await;
        publish(pool, 100).await;
        let mut outcomes = resolve(pool, &settings, None).await.unwrap();
        outcomes.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            outcomes,
            vec![
                (hash(1), Outcome::Rejected(Rejection::Malformed)),
                (hash(2), Outcome::Notified)
            ]
        );
        assert_eq!(tip_count(pool).await, 1);
        db.drop().await;
    }

    #[test]
    fn the_tip_settings_parse() {
        let d = TipSettings::default();
        assert_eq!(d.min_amount_wei, U256::from(10u64).pow(U256::from(18u64)));
        assert_eq!((d.max_age_secs, d.max_pending), (86_400, 2_000));
        assert!(TipSettings::parse("1e18", 1, 1).is_err());
    }

    #[tokio::test]
    async fn an_unsigned_forward_is_refused() {
        use tower::ServiceExt;
        let app = forward_router(crate::market::tests::support::state_without_db());
        let res = app
            .oneshot(
                axum::http::Request::post("/events-notifier/forward-blockchain")
                    .body(axum::body::Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    async fn forward_tip(app: &Router, w: &crate::outfits::testkit::Wallet) -> Response {
        let body = json!({ "type": "tip-received", "transactionHash": hash(7) }).to_string();
        send_signed_body(app, "10.77.0.1", None, Some(w), body).await
    }

    /// Without an index walked here or elsewhere a forward is refused unstored
    /// (no cursor with the setting off; the setting on or off once a cursor
    /// exists); with either it is kept as a claim as before.
    #[tokio::test]
    async fn a_forward_needs_a_running_index() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_no_index").await else {
            return;
        };
        let app_with = |enabled: bool| {
            let mut settings = crate::market::Settings::for_tests();
            settings.market.indexes.mana_transfers_enabled = enabled;
            forward_router(std::sync::Arc::new(crate::market::MarketplaceState::new(
                db.pool.clone(),
                crate::http::Outbound::for_tests(),
                settings,
            )))
        };
        let off = app_with(false);
        let w = crate::outfits::testkit::scratch_wallet();
        let index_off = Some(json!({
            "error": "Tip confirmation is unavailable on this node",
            "code": "tip-index-unavailable",
        }));
        let behind = Some(json!({
            "error": "Tip confirmation is behind on this node, retry later",
            "retryAfter": 60,
        }));

        assert_eq!(
            refused(forward_tip(&off, &w).await).await,
            (None, index_off.clone())
        );
        assert_eq!(claim_count(&db.pool).await, 0, "nothing stored");
        // A missing cursor with the setting on depends on uptime:
        // `a_missing_cursor_waits_for_the_first_pass_only_briefly`.

        // An unpublished walk this many minutes behind, last advanced
        // `advanced` ago by the database clock.
        let walk = |full: bool, behind_mins: i64, advanced: &'static str| {
            put_cursor(
                &db.pool,
                10,
                now_secs() - behind_mins * 60,
                full,
                advanced,
                false,
            )
        };
        for (full, behind_mins, advanced, expected, why) in [
            (
                true,
                5,
                "2 hours",
                (Some("60"), behind.clone()),
                "a walk that paused",
            ),
            (
                false,
                5,
                "0 seconds",
                (None, index_off.clone()),
                "a walk without its whole history never publishes",
            ),
            (
                true,
                120,
                "0 seconds",
                (Some("60"), behind.clone()),
                "a catch-up lagging behind the hour",
            ),
            (
                true,
                300,
                "4 hours",
                (None, index_off.clone()),
                "a cursor nothing has walked for hours",
            ),
        ] {
            walk(full, behind_mins, advanced).await;
            assert_eq!(
                refused(forward_tip(&off, &w).await).await,
                (expected.0.map(String::from), expected.1),
                "{why}"
            );
        }

        let on = app_with(true);
        walk(true, 120, "0 seconds").await;
        assert_eq!(
            refused(forward_tip(&on, &w).await).await.0.as_deref(),
            Some("60"),
            "the local setting does not skip the check"
        );
        walk(true, 5, "0 seconds").await;
        assert_eq!(
            forward_tip(&on, &w).await.status(),
            StatusCode::ACCEPTED,
            "walked here"
        );
        assert_eq!(claim_count(&db.pool).await, 1);
        walk(true, 5, "2 hours").await;
        assert_eq!(
            refused(forward_tip(&on, &w).await).await.0.as_deref(),
            Some("60"),
            "a retried claim once the local walk stalled"
        );

        walk(true, 5, "0 seconds").await;
        assert_eq!(
            forward_tip(&off, &crate::outfits::testkit::scratch_wallet())
                .await
                .status(),
            StatusCode::ACCEPTED,
            "walked by another process"
        );
        walk(true, 5, "-5 minutes").await;
        assert_eq!(
            forward_tip(&off, &crate::outfits::testkit::scratch_wallet())
                .await
                .status(),
            StatusCode::ACCEPTED,
            "a database clock ahead of this node's"
        );
        db.drop().await;
    }

    /// A walk near the head serves a forward only while its cursor is one the
    /// resolver can use: bound to Polygon, out of quarantine and not diverged.
    /// Unbound, bound to another chain, in quarantine or diverged (its
    /// recovery searching), a fresh forward is refused (retryably) and nothing
    /// is stored; otherwise the same walk takes it.
    #[tokio::test]
    async fn a_forward_needs_a_cursor_the_resolver_can_use() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_unusable").await else {
            return;
        };
        let app = forward_router(std::sync::Arc::new(crate::market::MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        )));
        let w = crate::outfits::testkit::scratch_wallet();
        put_cursor(&db.pool, 10, now_secs() - 5 * 60, true, "0 seconds", false).await;
        let pool = db.pool.clone();
        let set = |sql: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query(sql).execute(&pool).await.unwrap();
            }
        };
        for (sql, why) in [
            (
                "UPDATE shop.chain_cursor SET chain_id = NULL WHERE indexer = 'mana_transfers'",
                "unbound",
            ),
            (
                "UPDATE shop.chain_cursor SET chain_id = 80002 WHERE indexer = 'mana_transfers'",
                "bound to another chain",
            ),
            (
                "UPDATE shop.chain_cursor SET chain_id = 137, quarantined_at = timezone('UTC', now()), \
                 quarantine_reason = 'test' WHERE indexer = 'mana_transfers'",
                "in quarantine",
            ),
            (
                "UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL, \
                 diverged_at = timezone('UTC', now()) WHERE indexer = 'mana_transfers'",
                "diverged, its recovery still searching",
            ),
        ] {
            set(sql).await;
            assert_eq!(
                refused(forward_tip(&app, &w).await).await.0.as_deref(),
                Some("60"),
                "{why}"
            );
            assert_eq!(claim_count(&db.pool).await, 0, "{why}: nothing stored");
        }
        set("UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL, diverged_at = NULL WHERE indexer = 'mana_transfers'").await;
        assert_eq!(
            forward_tip(&app, &w).await.status(),
            StatusCode::ACCEPTED,
            "bound and out of quarantine"
        );
        assert_eq!(claim_count(&db.pool).await, 1);
        db.drop().await;
    }

    #[test]
    fn a_missing_cursor_waits_for_the_first_pass_only_briefly() {
        let minute = std::time::Duration::from_secs(60);
        assert_eq!(missing_cursor(true, minute), IndexState::Behind);
        assert_eq!(
            missing_cursor(true, FIRST_PASS_GRACE + minute),
            IndexState::Off,
            "a walk that never started on this database"
        );
        assert_eq!(missing_cursor(false, minute), IndexState::Off);
    }

    /// A 503's `Retry-After` and body.
    async fn refused(res: Response) -> (Option<String>, Option<Value>) {
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        let retry_after = res
            .headers()
            .get(header::RETRY_AFTER)
            .map(|v| v.to_str().unwrap().to_string());
        let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
        (retry_after, serde_json::from_slice(&body).ok())
    }

    #[tokio::test]
    async fn a_walk_restarted_after_hours_down_reads_as_behind() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_restarted").await else {
            return;
        };
        let state = std::sync::Arc::new(crate::market::MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        ));
        let minute = std::time::Duration::from_secs(60);
        // The walk that starts claims the projection, then touches its cursor
        // where it stands.
        let touch = || async {
            let ix = super::super::mana_transfers::ManaTransfersIndex { net: NET };
            let owner = chain_walk::test_owner(&db.pool, &ix, &state.settings.market.indexes).await;
            let c = chain_walk::cursor(&db.pool, INDEXER_MANA, NET)
                .await
                .unwrap()
                .unwrap();
            chain_walk::touch_started(
                &db.pool,
                &owner,
                (c.last_block, c.last_block_hash.as_deref()),
            )
            .await
        };
        let updated_at = || async {
            chain_walk::cursor(&db.pool, INDEXER_MANA, NET)
                .await
                .unwrap()
                .unwrap()
                .updated_at
        };

        put_cursor(&db.pool, 10, now_secs() - 5 * 3600, true, "4 hours", false).await;
        assert_eq!(index_state(&state, minute).await, IndexState::Off);
        touch().await.unwrap();
        assert_eq!(
            index_state(&state, minute).await,
            IndexState::Behind,
            "back, but still hours behind"
        );

        put_cursor(&db.pool, 10, now_secs() - 5 * 60, true, "4 hours", false).await;
        touch().await.unwrap();
        assert_eq!(
            index_state(&state, minute).await,
            IndexState::Behind,
            "near the head, but not live until it advances"
        );
        let db_now: chrono::NaiveDateTime = sqlx::query_scalar("SELECT timezone('UTC', now())")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        let skewed = db_now.and_utc() - chain_walk::MAX_CLOCK_SKEW;
        assert!(
            !chain_walk::is_walked(
                &chain_walk::cursor(&db.pool, INDEXER_MANA, NET)
                    .await
                    .unwrap()
                    .unwrap(),
                skewed,
                chrono::Duration::seconds(ACCEPT_HORIZON_SECS),
            ),
            "not live even from a clock behind the database's"
        );

        put_cursor(&db.pool, 10, now_secs() - 5 * 60, true, "5 minutes", false).await;
        let before = updated_at().await;
        touch().await.unwrap();
        assert_eq!(updated_at().await, before, "a newer advance is kept");
        assert_eq!(index_state(&state, minute).await, IndexState::Serves);
        db.drop().await;
    }

    #[tokio::test]
    async fn a_cursor_that_cannot_be_read_is_a_500() {
        let app = forward_router(crate::market::tests::support::state_without_db());
        let res = forward_tip(&app, &crate::outfits::testkit::scratch_wallet()).await;
        assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn a_missing_cursor_is_read_with_the_setting_and_uptime() {
        let Some(db) = crate::market::tests::support::OwnDb::create("tips_no_cursor").await else {
            return;
        };
        let state_with = |enabled: bool| {
            let mut settings = crate::market::Settings::for_tests();
            settings.market.indexes.mana_transfers_enabled = enabled;
            std::sync::Arc::new(crate::market::MarketplaceState::new(
                db.pool.clone(),
                crate::http::Outbound::for_tests(),
                settings,
            ))
        };
        let (on, off) = (state_with(true), state_with(false));
        let minute = std::time::Duration::from_secs(60);
        assert_eq!(index_state(&on, minute).await, IndexState::Behind);
        assert_eq!(index_state(&on, FIRST_PASS_GRACE).await, IndexState::Off);
        assert_eq!(index_state(&off, minute).await, IndexState::Off);
        db.drop().await;
    }

    async fn claim_count(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM shop.tip_claim")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_cross_origin_forward_is_preflighted() {
        use tower::ServiceExt;
        let app = forward_router(crate::market::tests::support::state_without_db());
        let requested = "content-type,x-identity-auth-chain-0,x-identity-auth-chain-1,x-identity-auth-chain-2,x-identity-timestamp,x-identity-metadata";
        let res = app
            .clone()
            .oneshot(
                axum::http::Request::options("/events-notifier/forward-blockchain")
                    .header(header::ORIGIN, "https://auth.example.org")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                    .header(header::ACCESS_CONTROL_REQUEST_HEADERS, requested)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
        let h = res.headers();
        assert_eq!(h[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(
            h[header::ACCESS_CONTROL_ALLOW_METHODS],
            "GET,HEAD,OPTIONS,DELETE,POST,PUT"
        );
        assert_eq!(h[header::ACCESS_CONTROL_ALLOW_HEADERS], requested);
        assert_eq!(h[header::ACCESS_CONTROL_MAX_AGE], "86400");
        assert_eq!(h[header::VARY], "Access-Control-Request-Headers");

        let res = app
            .oneshot(
                axum::http::Request::post("/events-notifier/forward-blockchain")
                    .header(header::ORIGIN, "https://auth.example.org")
                    .body(axum::body::Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(res.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    }

    #[test]
    fn the_body_keeps_the_old_schema() {
        let tx = format!("0x{}", "Ab".repeat(32));
        assert_eq!(
            parse_body(format!(r#"{{"type":"tip-received","transactionHash":"{tx}"}}"#).as_bytes()),
            Ok(tx.to_ascii_lowercase())
        );
        assert!(parse_body(br#"{"type":"tip-received","transactionHash":"0x12"}"#).is_err());
        assert!(
            parse_body(format!(r#"{{"type":"other","transactionHash":"{tx}"}}"#).as_bytes())
                .is_err()
        );
        assert!(
            parse_body(
                format!(r#"{{"type":"tip-received","transactionHash":"{tx}","x":1}}"#).as_bytes()
            )
            .is_err()
        );
    }
}
