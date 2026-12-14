use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use futures::future::join_all;
use sqlx::{PgPool, Row};

use super::chain::CouponChainReader;
use super::contracts::{CouponContracts, coupon_contracts, find_coupon_contracts};
use super::errors::{
    ALREADY_CANCELLED, AT_LEAST_ONE_USE, CouponError, EFFECTIVE_BEFORE_EXPIRY,
    EXPIRATION_IN_THE_FUTURE, NO_ALLOWED_ROOT, NO_COLLECTIONS, NO_EXTERNAL_CHECKS, NO_USES_LEFT,
    ONLY_PERCENTAGE_DISCOUNTS, RUNS_TOO_LONG, SCHEDULED_TOO_FAR_AHEAD, discount_out_of_bounds,
    too_many_collections,
};
use super::merkle::{MerkleError, collections_root, from_hex32, to_hex32, unique_collections};
use super::signature::{
    DISCOUNT_TYPE_RATE, coupon_signing_hash, digest_coupon_state_key, encode_coupon_data,
    hashed_signature_bytes, legacy_coupon_state_key, resolve_coupon_signature,
};
use super::types::{
    Coupon, CouponCreation, CouponPagination, CouponState, CouponStatus, CouponStoredState,
    DEFAULT_PAGE_LIMIT, DbCouponWithState, MAX_COUPON_COLLECTIONS, MAX_COUPON_DURATION_MS,
    MAX_COUPON_SCHEDULE_AHEAD_MS, MAX_DISCOUNT_PPM, MIN_DISCOUNT_PPM,
};
use crate::jobs::JobContext;
use crate::market::listings::{TradeChecksInput, checks_json, network_for_chain};

/// The SQL of the old `sql.rs`, on v2's schema: `shop.coupons` and
/// `coupon_state` with `timestamp without time zone` UTC columns, the time
/// of the due set a bound parameter, the creator check on the collections
/// mirror instead of the squid.
mod sql {
    /// Coupon insert plus its state row in one statement: binds $1-$15 as
    /// the coupon, $16 uses, $17 cancelled, $18 revoked.
    pub const INSERT_COUPON_WITH_STATE: &str = "WITH c AS (\
           INSERT INTO shop.coupons \
             (network, chain_id, signer, signature, hashed_signature, state_key, coupon_manager, \
              coupon_address, checks, discount_type, discount_ppm, root, collections, \
              effective_since, expires_at) \
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) \
           RETURNING id, created_at\
         ), s AS (\
           INSERT INTO shop.coupon_state (coupon_id, uses, cancelled, revoked, checked_at) \
           SELECT id, $16, $17, $18, timezone('UTC', now()) FROM c \
           ON CONFLICT (coupon_id) DO UPDATE SET \
             uses = EXCLUDED.uses, cancelled = EXCLUDED.cancelled, \
             revoked = EXCLUDED.revoked, checked_at = EXCLUDED.checked_at\
         ) \
         SELECT id::text, created_at FROM c";

    /// The refreshed state, stored only over the state the refresh selected
    /// the coupon with (`$5`, its `checked_at`; NULL for none): a read that
    /// began before another write of the row does not replace that write.
    /// Of two overlapping refreshes that selected the same state, the first
    /// to write is kept, which may be the older chain read; uses, `cancelled`
    /// and `revoked` only grow on chain, so the next refresh stores the rest.
    pub const UPSERT_COUPON_STATE: &str = "INSERT INTO shop.coupon_state (coupon_id, uses, cancelled, revoked, checked_at) \
         VALUES ($1::uuid, $2, $3, $4, timezone('UTC', now())) \
         ON CONFLICT (coupon_id) DO UPDATE SET \
           uses = EXCLUDED.uses, cancelled = EXCLUDED.cancelled, \
           revoked = EXCLUDED.revoked, checked_at = EXCLUDED.checked_at \
         WHERE shop.coupon_state.checked_at = $5";

    const SELECT_WITH_STATE: &str = "SELECT c.id::text AS id, c.network, c.chain_id, c.signer, c.signature, c.state_key, \
                c.coupon_manager, c.coupon_address, c.checks, c.discount_type, c.discount_ppm, \
                c.root, c.collections, c.effective_since, c.expires_at, c.created_at, \
                cs.uses AS state_uses, cs.cancelled AS state_cancelled, \
                cs.revoked AS state_revoked, cs.checked_at AS state_checked_at \
         FROM shop.coupons c \
         LEFT JOIN shop.coupon_state cs ON cs.coupon_id = c.id";

    /// `coupons_signer_created_idx`: a creator's page, newest first.
    pub fn coupons_by_signer() -> String {
        format!(
            "{SELECT_WITH_STATE} WHERE c.signer = $1 ORDER BY c.created_at DESC LIMIT $2 OFFSET $3"
        )
    }

    pub fn coupon_by_id() -> String {
        format!("{SELECT_WITH_STATE} WHERE c.id = $1::uuid")
    }

    /// The coupons whose on-chain state is worth re-reading at `$2`: live
    /// ones and ones starting within a day, least recently checked first,
    /// bounded; cancelled and revoked ones cannot revert and are left out.
    pub fn coupons_to_refresh() -> String {
        format!(
            "{SELECT_WITH_STATE} WHERE c.expires_at > $2 \
               AND c.effective_since <= $2 + interval '1 day' \
               AND cs.cancelled IS NOT TRUE \
               AND cs.revoked IS NOT TRUE \
             ORDER BY cs.checked_at ASC NULLS FIRST \
             LIMIT $1"
        )
    }

    /// Who created each collection on the coupon's own chain (the same
    /// address on another chain is another contract), with the catalogue
    /// state of the chain's network (`$3`) in the same statement: one row per
    /// collection found, or one row of state alone.
    pub static COLLECTION_CREATORS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "SELECT {columns}, c.contract_address AS collection, c.creator \
             FROM (SELECT $3::text AS network) AS n {joins} \
             LEFT JOIN shop.collections c ON c.contract_address = ANY($1) AND c.chain_id = $2",
            columns = crate::market::catalogue::STATE_COLUMNS,
            joins = *crate::market::catalogue::STATE_JOINS,
        )
    });
}

const REFRESH_BATCH: i64 = 200;
/// How many coupons of a batch are read from chain at once -- enough to keep a tick short of its
/// interval, small enough not to hand the RPC the whole batch in one burst.
const REFRESH_CONCURRENCY: usize = 10;
const PG_UNIQUE_VIOLATION: &str = "23505";
const SIGNATURE_HEX_LEN: usize = 132;

fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some(PG_UNIQUE_VIOLATION))
}

fn ms_to_utc(ms: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms).single()
}

fn is_zero_bytes32(value: &str) -> bool {
    value.is_empty() || value.eq_ignore_ascii_case("0x") || {
        let zero = format!("0x{}", "00".repeat(32));
        value.eq_ignore_ascii_case(&zero)
    }
}

/// Everything about a posted coupon that could be settled without touching the database or the
/// chain, in upstream's own order: which error a malformed request surfaces as is observable to
/// the shop.
#[derive(Debug)]
pub struct ValidatedCoupon {
    pub contracts: CouponContracts,
    pub network: String,
    pub collections: Vec<String>,
    pub root: [u8; 32],
    pub data: Vec<u8>,
    pub signature: String,
    pub hashed_signature: [u8; 32],
    pub state_key: [u8; 32],
}

/// A coupon body past every local check ([`CouponsComponent::prepare`]),
/// with the keys derived from it. `hashed_signature` and `state_key` are
/// the unique keys its row is stored under; `digest_key` is `None` when the
/// digest state key could not be derived (refused as an invalid signature
/// at admission, after the manager's allow-list and index answers, as the
/// POST always refused it).
#[derive(Debug)]
pub struct Prepared {
    pub creation: CouponCreation,
    pub signer: String,
    pub validated: ValidatedCoupon,
    pub hashed_signature: String,
    pub state_key: String,
    digest_key: Option<String>,
}

/// What a job's admission adds to the POST's: the lease it runs under,
/// checked last before the commit, and the time before which a coupon that
/// already took effect has its favorite-discount announcement closed in the
/// same transaction (history is never announced).
pub struct JobAdmission<'a> {
    /// The job's context; `None` where the job runs without leases (tests).
    pub ctx: Option<&'a JobContext>,
    pub close_announcement_before: Option<NaiveDateTime>,
}

fn normalize_collections(collections: &[String]) -> Result<Vec<String>, CouponError> {
    let unique = unique_collections(collections);
    if unique.is_empty() {
        return Err(CouponError::InvalidCollections(NO_COLLECTIONS.to_string()));
    }
    if unique.len() > MAX_COUPON_COLLECTIONS {
        return Err(CouponError::InvalidCollections(too_many_collections()));
    }
    Ok(unique)
}

fn validate_checks(checks: &TradeChecksInput, now_ms: i64) -> Result<(), CouponError> {
    let invalid = |why: &str| Err(CouponError::InvalidChecks(why.to_string()));
    if checks.uses < 1 {
        return invalid(AT_LEAST_ONE_USE);
    }
    if checks.expiration <= now_ms {
        return invalid(EXPIRATION_IN_THE_FUTURE);
    }
    if checks.effective >= checks.expiration {
        return invalid(EFFECTIVE_BEFORE_EXPIRY);
    }
    if checks.effective > now_ms.saturating_add(MAX_COUPON_SCHEDULE_AHEAD_MS) {
        return invalid(SCHEDULED_TOO_FAR_AHEAD);
    }
    if checks
        .expiration
        .saturating_sub(checks.effective.max(now_ms))
        > MAX_COUPON_DURATION_MS
    {
        return invalid(RUNS_TOO_LONG);
    }
    // The shop applies a coupon for whoever is buying, so one restricted to an allow-list or to
    // external checks would fail at checkout for everyone it is shown to.
    if !is_zero_bytes32(&checks.allowed_root) {
        return invalid(NO_ALLOWED_ROOT);
    }
    if checks.external_checks.iter().flatten().next().is_some() {
        return invalid(NO_EXTERNAL_CHECKS);
    }
    Ok(())
}

fn has_valid_v(signature: &str) -> bool {
    let trimmed = signature.strip_prefix("0x").unwrap_or(signature);
    trimmed
        .get(trimmed.len().saturating_sub(2)..)
        .and_then(|byte| u8::from_str_radix(byte, 16).ok())
        .is_some_and(|v| v == 27 || v == 28)
}

fn merkle_to_collections_error(e: MerkleError) -> CouponError {
    CouponError::InvalidCollections(e.to_string())
}

pub fn validate_creation(
    coupon: &CouponCreation,
    signer: &str,
    now_ms: i64,
) -> Result<ValidatedCoupon, CouponError> {
    if !coupon.signer.eq_ignore_ascii_case(signer) {
        return Err(CouponError::InvalidSigner);
    }

    let candidates = coupon_contracts(coupon.chain_id);
    let Some(first) = candidates.first() else {
        return Err(CouponError::UnsupportedChain(coupon.chain_id));
    };

    // One CollectionDiscountCoupon per chain, whichever manager the coupon is for.
    if !coupon
        .coupon_address
        .eq_ignore_ascii_case(first.collection_discount_coupon)
    {
        return Err(CouponError::InvalidAddress);
    }

    // The domain salt binds the signature to `chainId`; `network` is only a label, so a
    // mismatched one would make every later query that filters coupons by network miss.
    let network =
        network_for_chain(coupon.chain_id).ok_or(CouponError::UnsupportedChain(coupon.chain_id))?;
    if coupon.network != network {
        return Err(CouponError::InvalidNetwork);
    }

    if coupon.discount_type != DISCOUNT_TYPE_RATE {
        return Err(CouponError::InvalidDiscount(
            ONLY_PERCENTAGE_DISCOUNTS.to_string(),
        ));
    }
    if coupon.discount < MIN_DISCOUNT_PPM || coupon.discount > MAX_DISCOUNT_PPM {
        return Err(CouponError::InvalidDiscount(discount_out_of_bounds()));
    }

    let collections = normalize_collections(&coupon.collections)?;
    validate_checks(&coupon.checks, now_ms)?;

    if coupon.signature.len() != SIGNATURE_HEX_LEN || !has_valid_v(&coupon.signature) {
        return Err(CouponError::InvalidSignature);
    }
    // ECDSA lets the same signature be re-encoded with a flipped `s` and `v`. Both recover the
    // same signer but hash differently, so the two spellings would key two rows to one on-chain
    // coupon; the recovery helper refuses the non-canonical form outright.
    let signature = coupon.signature.to_lowercase();

    let root = collections_root(&collections).map_err(merkle_to_collections_error)?;
    let data = encode_coupon_data(coupon.discount_type, coupon.discount, root);
    // Whichever manager the creator signed against is the one the coupon belongs to.
    let contracts = resolve_coupon_signature(
        coupon.chain_id,
        &candidates,
        &coupon.checks,
        &coupon.coupon_address,
        &data,
        &signature,
        signer,
    )
    .ok_or(CouponError::InvalidSignature)?;

    let hashed_signature =
        hashed_signature_bytes(&signature).map_err(|_| CouponError::InvalidSignature)?;
    let state_key =
        legacy_coupon_state_key(signer, &signature).map_err(|_| CouponError::InvalidSignature)?;

    Ok(ValidatedCoupon {
        contracts,
        network: network.to_string(),
        collections,
        root,
        data,
        signature,
        hashed_signature,
        state_key,
    })
}

/// Creator-signed discount coupons for the shop.
///
/// A coupon is validated the way a trade is: the caller must be its signer, the EIP-712
/// signature must verify against one of the chain's CouponManagers, and everything the contract
/// will check at purchase time (creator, coupon allow-list, indexes, window) is checked here
/// first so a coupon that can never settle is never shown.
///
/// Each off-chain marketplace version has its own manager and only redeems coupons signed
/// against it, so the coupon is stored with the manager that verified it and reports that
/// marketplace.
#[derive(Clone)]
pub struct CouponsComponent {
    pool: PgPool,
    chain: Arc<dyn CouponChainReader>,
}

impl CouponsComponent {
    pub fn new(pool: PgPool, chain: Arc<dyn CouponChainReader>) -> Self {
        Self { pool, chain }
    }

    /// Every check a coupon body passes without the database or the chain
    /// ([`validate_creation`] for `signer`), and the keys its admission and
    /// its held lookup use, all derived here: nothing an upstream reported
    /// about the coupon (its id, root or manager) is taken on trust.
    pub fn prepare(
        coupon: CouponCreation,
        signer: &str,
        now_ms: i64,
    ) -> Result<Prepared, CouponError> {
        let validated = validate_creation(&coupon, signer, now_ms)?;
        let state_key = to_hex32(validated.state_key);
        let digest_key = coupon_signing_hash(
            coupon.chain_id,
            &validated.contracts,
            &coupon.checks,
            &coupon.coupon_address,
            &validated.data,
        )
        .ok()
        .and_then(|digest| digest_coupon_state_key(signer, digest).ok())
        .map(to_hex32);
        Ok(Prepared {
            signer: signer.to_owned(),
            hashed_signature: to_hex32(validated.hashed_signature),
            creation: coupon,
            validated,
            state_key,
            digest_key,
        })
    }

    /// The signer created every collection the coupon covers, on its chain
    /// (the collections mirror, or the collections index's authorizing
    /// publication on a network it owns).
    pub async fn check_creator(&self, prepared: &Prepared) -> Result<(), CouponError> {
        self.validate_creator(
            &prepared.signer,
            &prepared.validated.collections,
            prepared.creation.chain_id,
        )
        .await
    }

    /// Whether this node already stores the coupon, under any of the keys
    /// its insert is unique on.
    pub async fn is_held(&self, prepared: &Prepared) -> Result<bool, CouponError> {
        let held: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM shop.coupons \
             WHERE signature = $1 OR hashed_signature = $2 OR state_key = $3 LIMIT 1",
        )
        .bind(&prepared.validated.signature)
        .bind(&prepared.hashed_signature)
        .bind(&prepared.state_key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(held.is_some())
    }

    /// Asks the coupon's manager what [`prepare`](Self::prepare) cannot
    /// know (the coupon contract allowed, the signature indexes current, the
    /// coupon not cancelled and with uses left) and stores the coupon with
    /// that state in one transaction. A job's admission (`job`) checks its
    /// lease fence last before the commit, and may close the coupon's
    /// favorite-discount announcement in the same transaction.
    pub async fn admit(
        &self,
        prepared: Prepared,
        now_ms: i64,
        job: Option<&JobAdmission<'_>>,
    ) -> Result<Coupon, CouponError> {
        let Prepared {
            creation: coupon,
            signer,
            validated,
            state_key,
            digest_key,
            hashed_signature,
        } = prepared;
        let signer = signer.as_str();

        // The three manager reads are independent; their results are checked in the original
        // order so a coupon failing several checks still gets the same error as before.
        let state_fut = async {
            match &digest_key {
                Some(digest_key) => self
                    .chain
                    .read_state(
                        coupon.chain_id,
                        validated.contracts.coupon_manager.address,
                        &[digest_key.clone(), state_key.clone()],
                    )
                    .await
                    .map(Some),
                None => Ok(None),
            }
        };
        let (allowed, indexes, chain_state) = tokio::join!(
            self.chain.read_coupon_allowed(
                coupon.chain_id,
                validated.contracts.coupon_manager.address,
                &coupon.coupon_address,
            ),
            self.chain.read_indexes(
                coupon.chain_id,
                validated.contracts.coupon_manager.address,
                signer,
            ),
            state_fut,
        );

        // Each manager keeps its own allow-list of coupon contracts, and an older one may never
        // have learnt the current CollectionDiscountCoupon, so `applyCoupon` would revert on a
        // coupon that verifies here.
        let allowed = allowed.map_err(|e| CouponError::Internal(e.to_string()))?;
        if !allowed {
            return Err(CouponError::NotAllowed);
        }

        // The contract rejects a coupon whose indexes lag the manager's, so a stale one is
        // refused now rather than shown to buyers and failing at checkout.
        let indexes = indexes.map_err(|e| CouponError::Internal(e.to_string()))?;
        if indexes.contract_signature_index != coupon.checks.contract_signature_index
            || indexes.signer_signature_index != coupon.checks.signer_signature_index
        {
            return Err(CouponError::InvalidSignatureIndex);
        }

        if digest_key.is_none() {
            return Err(CouponError::InvalidSignature);
        }
        let chain_state = chain_state
            .map_err(|e| CouponError::Internal(e.to_string()))?
            .ok_or_else(|| CouponError::Internal("coupon state was not read".to_string()))?;
        if chain_state.cancelled {
            return Err(CouponError::AlreadyUnusable(ALREADY_CANCELLED.to_string()));
        }
        let signed_uses = i64::try_from(coupon.checks.uses).map_err(|_| {
            CouponError::InvalidChecks(format!("uses {} is past i64", coupon.checks.uses))
        })?;
        if chain_state.uses >= signed_uses {
            return Err(CouponError::AlreadyUnusable(NO_USES_LEFT.to_string()));
        }
        // The indexes were just checked against the manager, so nothing is revoked yet.
        let state = CouponStoredState {
            uses: chain_state.uses,
            cancelled: chain_state.cancelled,
            revoked: false,
        };

        let checks = checks_json(&coupon.checks);
        let effective_since = ms_to_utc(coupon.checks.effective).ok_or_else(|| {
            CouponError::InvalidChecks(format!("unrepresentable time {}", coupon.checks.effective))
        })?;
        let expires_at = ms_to_utc(coupon.checks.expiration).ok_or_else(|| {
            CouponError::InvalidChecks(format!("unrepresentable time {}", coupon.checks.expiration))
        })?;

        let chain_id = i32::try_from(coupon.chain_id)
            .map_err(|_| CouponError::UnsupportedChain(coupon.chain_id))?;
        let discount_type = i16::try_from(coupon.discount_type)
            .map_err(|_| CouponError::InvalidDiscount(ONLY_PERCENTAGE_DISCOUNTS.to_string()))?;
        let discount_ppm = i32::try_from(coupon.discount)
            .map_err(|_| CouponError::InvalidDiscount(discount_out_of_bounds()))?;
        let state_uses = uses_column(state.uses)?;

        let mut tx = self.pool.begin().await?;
        let inserted: (String, NaiveDateTime) = sqlx::query_as(sql::INSERT_COUPON_WITH_STATE)
            .bind(&validated.network)
            .bind(chain_id)
            .bind(coupon.signer.to_lowercase())
            .bind(&validated.signature)
            .bind(&hashed_signature)
            .bind(&state_key)
            .bind(validated.contracts.coupon_manager.address.to_lowercase())
            .bind(coupon.coupon_address.to_lowercase())
            .bind(&checks)
            .bind(discount_type)
            .bind(discount_ppm)
            .bind(to_hex32(validated.root))
            .bind(&validated.collections)
            .bind(effective_since.naive_utc())
            .bind(expires_at.naive_utc())
            .bind(state_uses)
            .bind(state.cancelled)
            .bind(state.revoked)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| {
                if is_unique_violation(&e) {
                    CouponError::Duplicate
                } else {
                    CouponError::Db(e)
                }
            })?;
        let (id, created_at) = inserted;
        if let Some(job) = job {
            if let Some(before) = job.close_announcement_before
                && effective_since.naive_utc() <= before
            {
                sqlx::query(
                    "INSERT INTO shop.coupon_favorites_announcement (coupon_id, notified_at) \
                     VALUES ($1::uuid, $2) ON CONFLICT (coupon_id) DO NOTHING",
                )
                .bind(&id)
                .bind(ms_to_utc(now_ms).map(|t| t.naive_utc()))
                .execute(&mut *tx)
                .await?;
            }
            // Last before the commit: a pass whose lease another process took stores nothing.
            // Only a lease another acquisition claimed is `Fenced`; a check that failed is the
            // database's error, not proof the pass is stale.
            if let Some(ctx) = job.ctx {
                ctx.check_fence(&mut tx).await.map_err(|e| match e {
                    crate::jobs::FenceError::Database(db) => CouponError::Db(db),
                    stale @ crate::jobs::FenceError::Fenced { .. } => {
                        CouponError::Fenced(stale.to_string())
                    }
                })?;
            }
        }
        tx.commit().await?;

        tracing::info!(
            coupon = %id,
            signer = %signer,
            collections = validated.collections.len(),
            imported = job.is_some(),
            "coupon created"
        );

        let row = DbCouponWithState {
            id,
            network: validated.network,
            chain_id,
            signer: coupon.signer.to_lowercase(),
            signature: validated.signature,
            state_key,
            coupon_manager: validated.contracts.coupon_manager.address.to_lowercase(),
            coupon_address: coupon.coupon_address.to_lowercase(),
            checks,
            discount_type,
            discount_ppm,
            root: to_hex32(validated.root),
            collections: validated.collections,
            effective_since: effective_since.naive_utc(),
            expires_at: expires_at.naive_utc(),
            created_at,
            state_uses: Some(state_uses),
            state_cancelled: Some(state.cancelled),
            state_revoked: Some(state.revoked),
            state_checked_at: ms_to_utc(now_ms).map(|t| t.naive_utc()),
        };
        Ok(to_coupon(&row, now_ms))
    }

    /// `POST /v1/coupons` after its signed fetch: the local checks, the
    /// creator, then the manager and the insert, in that order.
    pub async fn add_coupon(
        &self,
        coupon: CouponCreation,
        signer: &str,
        now_ms: i64,
    ) -> Result<Coupon, CouponError> {
        let prepared = Self::prepare(coupon, signer, now_ms)?;
        self.check_creator(&prepared).await?;
        self.admit(prepared, now_ms, None).await
    }

    async fn validate_creator(
        &self,
        signer: &str,
        collections: &[String],
        chain_id: i64,
    ) -> Result<(), CouponError> {
        let network = u64::try_from(chain_id)
            .ok()
            .and_then(crate::evm::contracts_addrs::mirror_network)
            .unwrap_or("");
        let chain_id_col =
            i32::try_from(chain_id).map_err(|_| CouponError::UnsupportedChain(chain_id))?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql::COLLECTION_CREATORS.as_str()))
            .bind(collections)
            .bind(chain_id_col)
            .bind(network)
            .fetch_all(&self.pool)
            .await?;
        // On a network the collections index owns, a coupon is authorized
        // only under its authorizing publication.
        if let Some(first) = rows.first() {
            let state = crate::market::catalogue::NetworkState::from_row(first)?;
            if let Some(Err(why)) = state.owned_verdict(
                chain_id,
                crate::market::catalogue::Purpose::Authorize,
                Utc::now(),
            ) {
                return Err(CouponError::CatalogueUnavailable(why));
            }
        }
        let mut creators: HashMap<String, Option<String>> = HashMap::new();
        for row in &rows {
            if let Some(id) = row.try_get::<Option<String>, _>("collection")? {
                let creator: Option<String> = row.try_get("creator")?;
                creators.insert(id.to_lowercase(), creator.map(|c| c.to_lowercase()));
            }
        }
        let signer = signer.to_lowercase();
        for collection in collections {
            if creators.get(collection).and_then(|c| c.as_deref()) != Some(signer.as_str()) {
                return Err(CouponError::NotCollectionCreator(collection.clone()));
            }
        }
        Ok(())
    }

    pub async fn get_coupons_by_signer(
        &self,
        signer: &str,
        pagination: CouponPagination,
    ) -> Result<Vec<Coupon>, CouponError> {
        let rows: Vec<DbCouponWithState> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql::coupons_by_signer()))
                .bind(signer.to_lowercase())
                .bind(pagination.limit.unwrap_or(DEFAULT_PAGE_LIMIT))
                .bind(pagination.offset.unwrap_or(0))
                .fetch_all(&self.pool)
                .await?;
        let now = Utc::now().timestamp_millis();
        Ok(rows.iter().map(|row| to_coupon(row, now)).collect())
    }

    pub async fn get_coupon(&self, id: &str) -> Result<Coupon, CouponError> {
        let row: Option<DbCouponWithState> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql::coupon_by_id()))
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        let row = row.ok_or_else(|| CouponError::NotFound(id.to_string()))?;
        Ok(to_coupon(&row, Utc::now().timestamp_millis()))
    }

    /// Re-reads the on-chain state of every live or upcoming coupon. Answers how many were
    /// refreshed.
    pub async fn refresh_state(&self) -> Result<usize, CouponError> {
        let rows: Vec<DbCouponWithState> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql::coupons_to_refresh()))
                .bind(REFRESH_BATCH)
                .bind(Utc::now().naive_utc())
                .fetch_all(&self.pool)
                .await?;

        // Every coupon of one creator shares a signer, so the indexes cost roughly one read per
        // creator per tick rather than one per coupon. A failed read is not cached, so the next
        // chunk tries again instead of every later coupon of that signer inheriting one unlucky
        // timeout for the rest of the tick.
        let mut indexes = HashMap::new();
        let mut refreshed = 0usize;

        for chunk in rows.chunks(REFRESH_CONCURRENCY) {
            let readable: Vec<(&DbCouponWithState, Vec<String>)> = chunk
                .iter()
                .filter_map(|row| match state_keys_of(row) {
                    Some(keys) => Some((row, keys)),
                    None => {
                        tracing::warn!(
                            coupon_id = %row.id,
                            manager = %row.coupon_manager,
                            "coupon manager is not in the contract registry; leaving on-chain \
                             state unrefreshed"
                        );
                        None
                    }
                })
                .collect();

            let mut wanted: Vec<&DbCouponWithState> = Vec::new();
            for (row, _) in readable.iter() {
                let key = index_key(row);
                if !indexes.contains_key(&key) && !wanted.iter().any(|r| index_key(r) == key) {
                    wanted.push(row);
                }
            }
            let reads = join_all(wanted.iter().map(|row| {
                self.chain
                    .read_indexes(row.chain_id as i64, &row.coupon_manager, &row.signer)
            }))
            .await;
            for (row, read) in wanted.iter().zip(reads) {
                match read {
                    Ok(value) => {
                        indexes.insert(index_key(row), value);
                    }
                    Err(e) => tracing::warn!(
                        error = %e,
                        signer = %row.signer,
                        "could not read the coupon manager signature indexes"
                    ),
                }
            }

            let states = join_all(readable.iter().map(|(row, keys)| {
                self.chain
                    .read_state(row.chain_id as i64, &row.coupon_manager, keys)
            }))
            .await;
            for ((row, _), state) in readable.into_iter().zip(states) {
                let Some(index) = indexes.get(&index_key(row)) else {
                    continue;
                };
                let state = match state {
                    Ok(state) => state,
                    Err(e) => {
                        tracing::warn!(error = %e, coupon = %row.id, "could not refresh the state of a coupon");
                        continue;
                    }
                };
                // `cancelSignature` takes a coupon's whole calldata, so a creator ending every
                // sale at once reaches for `increaseSignerSignatureIndex()` instead. That leaves
                // `cancelled` false while the contract refuses the coupon.
                let Some(stored) = row.stored_checks() else {
                    tracing::warn!(coupon = %row.id, "skipping a coupon whose stored checks are unreadable");
                    continue;
                };
                let revoked = index.contract_signature_index != stored.contract_signature_index
                    || index.signer_signature_index != stored.signer_signature_index;
                match self
                    .upsert_state(
                        &row.id,
                        CouponStoredState {
                            uses: state.uses,
                            cancelled: state.cancelled,
                            revoked,
                        },
                        row.state_checked_at,
                    )
                    .await
                {
                    Ok(true) => refreshed += 1,
                    Ok(false) => tracing::info!(
                        coupon = %row.id,
                        "coupon state written since this refresh read it; keeping the newer state"
                    ),
                    Err(e) => {
                        tracing::warn!(error = %e, coupon = %row.id, "could not store the refreshed coupon state")
                    }
                }
            }
        }

        // A per-tick line, not just the per-coupon warnings: failures are swallowed rather than
        // thrown, so a batch quietly failing half its reads would otherwise look exactly like a
        // batch succeeding.
        tracing::info!(
            "Refreshed the on-chain state of {refreshed}/{} coupon(s)",
            rows.len()
        );
        Ok(refreshed)
    }

    /// Stores `state` over the state read at `read_checked_at`; `false` when
    /// the row was written since, which leaves it as it is.
    async fn upsert_state(
        &self,
        id: &str,
        state: CouponStoredState,
        read_checked_at: Option<NaiveDateTime>,
    ) -> Result<bool, CouponError> {
        let stored = sqlx::query(sql::UPSERT_COUPON_STATE)
            .bind(id)
            .bind(uses_column(state.uses)?)
            .bind(state.cancelled)
            .bind(state.revoked)
            .bind(read_checked_at)
            .execute(&self.pool)
            .await?;
        Ok(stored.rows_affected() == 1)
    }
}

/// Both slots this coupon could live in. `state_key` is the stored one, for the managers that
/// key on the signature bytes; the digest slot is rebuilt here, which the row can afford because
/// it names the manager it was signed against and so carries that EIP-712 domain by reference. A
/// manager the registry has stopped listing leaves nothing to rebuild from -- and could not have
/// taken the coupon in the first place -- so the read is refused and the row keeps its last known
/// state.
pub(super) fn state_keys_of(row: &DbCouponWithState) -> Option<Vec<String>> {
    let chain_id = row.chain_id as i64;
    let contracts = find_coupon_contracts(chain_id, &row.coupon_manager)?;
    let checks: TradeChecksInput = serde_json::from_value(row.checks.clone()).ok()?;
    let data = encode_coupon_data(
        row.discount_type as i64,
        row.discount_ppm as i64,
        from_hex32(&row.root)?,
    );
    let digest =
        coupon_signing_hash(chain_id, &contracts, &checks, &row.coupon_address, &data).ok()?;
    Some(vec![
        to_hex32(digest_coupon_state_key(&row.signer, digest).ok()?),
        row.state_key.clone(),
    ])
}

/// Consumed uses as the `integer` column that stores them.
fn uses_column(uses: i64) -> Result<i32, CouponError> {
    i32::try_from(uses)
        .map_err(|_| CouponError::Internal(format!("coupon uses {uses} do not fit their column")))
}

fn index_key(row: &DbCouponWithState) -> String {
    format!("{}:{}:{}", row.chain_id, row.coupon_manager, row.signer)
}

pub fn to_coupon(row: &DbCouponWithState, now_ms: i64) -> Coupon {
    let state = match (row.state_checked_at, row.state_uses, row.state_cancelled) {
        (Some(checked_at), Some(uses), Some(cancelled)) => Some(CouponState {
            uses: uses as i64,
            cancelled,
            revoked: row.state_revoked.unwrap_or(false),
            checked_at: checked_at.and_utc().timestamp_millis(),
        }),
        _ => None,
    };
    let effective_since = row.effective_since.and_utc().timestamp_millis();
    let expires_at = row.expires_at.and_utc().timestamp_millis();
    let signed_uses = row.stored_checks().map(|c| c.uses);

    let status = match state {
        Some(state) if state.cancelled => CouponStatus::Cancelled,
        Some(state) if state.revoked => CouponStatus::Revoked,
        Some(state) if signed_uses.is_some_and(|u| state.uses >= u) => CouponStatus::Exhausted,
        _ if expires_at <= now_ms => CouponStatus::Ended,
        _ if effective_since > now_ms => CouponStatus::Scheduled,
        _ => CouponStatus::Active,
    };

    Coupon {
        id: row.id.clone(),
        signer: row.signer.clone(),
        chain_id: row.chain_id as i64,
        network: row.network.clone(),
        checks: row.checks.clone(),
        coupon_manager: row.coupon_manager.clone(),
        marketplace: find_coupon_contracts(row.chain_id as i64, &row.coupon_manager)
            .map(|contracts| contracts.marketplace),
        coupon_address: row.coupon_address.clone(),
        discount_type: row.discount_type as i64,
        discount: row.discount_ppm as i64,
        root: row.root.clone(),
        collections: row.collections.clone(),
        signature: row.signature.clone(),
        created_at: row.created_at.and_utc().timestamp_millis(),
        state,
        status,
    }
}

#[cfg(test)]
mod creator_tests {
    use super::super::chain::ChainReadError;
    use super::super::types::{CouponChainIndexes, CouponChainState};
    use super::*;
    use crate::market::catalogue::owning;

    const COLLECTION: &str = "0x00000000000000000000000000000000000c0c01";
    const CREATOR: &str = "0x00000000000000000000000000000000000c4ea7";
    const OTHER: &str = "0x00000000000000000000000000000000000000e5";

    #[test]
    fn coupon_uses_past_their_column_are_refused() {
        assert_eq!(uses_column(3).unwrap(), 3);
        assert!(matches!(
            uses_column(i64::from(i32::MAX) + 1),
            Err(CouponError::Internal(_))
        ));
    }

    /// The creator check reads no chain.
    struct NoChain;

    #[async_trait::async_trait]
    impl CouponChainReader for NoChain {
        async fn read_coupon_allowed(
            &self,
            chain_id: i64,
            _: &str,
            _: &str,
        ) -> Result<bool, ChainReadError> {
            Err(ChainReadError::NotConfigured(chain_id))
        }
        async fn read_indexes(
            &self,
            chain_id: i64,
            _: &str,
            _: &str,
        ) -> Result<CouponChainIndexes, ChainReadError> {
            Err(ChainReadError::NotConfigured(chain_id))
        }
        async fn read_state(
            &self,
            chain_id: i64,
            _: &str,
            _: &[String],
        ) -> Result<CouponChainState, ChainReadError> {
            Err(ChainReadError::NotConfigured(chain_id))
        }
    }

    /// A coupon prices its collections on every page that shows them, so
    /// only their creator may store one. On a network the mirrors serve the
    /// check reads the rows as it always has; on one the collections index
    /// owns, only under its authorizing publication.
    #[tokio::test]
    async fn the_creator_check_follows_the_source_of_the_coupons_network() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::query("INSERT INTO shop.collections (network,contract_address,chain_id,name,creator,owner,urn,is_completed,is_approved,is_editable,created_at,updated_at,reviewed_at,mirrored_at) VALUES ('matic',$1,137,'Coupon fixture',$2,$2,'urn:coupon-creator',true,true,false,0,0,0,now())")
            .bind(COLLECTION)
            .bind(CREATOR)
            .execute(&pool)
            .await
            .unwrap();
        let coupons = CouponsComponent::new(pool.clone(), Arc::new(NoChain));
        let check = |signer: &'static str, collection: &'static str| {
            let coupons = coupons.clone();
            async move {
                coupons
                    .validate_creator(signer, &[collection.to_string()], 137)
                    .await
            }
        };
        let refused = |r: Result<(), CouponError>| match r {
            Err(CouponError::CatalogueUnavailable(why)) => why,
            other => panic!("expected the index to refuse: {other:?}"),
        };

        // The mirrors serve Polygon: as before this change.
        check(CREATOR, COLLECTION).await.unwrap();
        assert!(matches!(
            check(OTHER, COLLECTION).await,
            Err(CouponError::NotCollectionCreator(_))
        ));
        assert!(matches!(
            check(CREATOR, OTHER).await,
            Err(CouponError::NotCollectionCreator(_))
        ));

        // Owned and published a minute ago: the same answers.
        owning::own(&pool, "matic", 137, 100, 60).await;
        check(CREATOR, COLLECTION).await.unwrap();
        assert!(matches!(
            check(OTHER, COLLECTION).await,
            Err(CouponError::NotCollectionCreator(_))
        ));

        // A creatorship transfer walked past the publication, a stale
        // publication, a rewind: no coupon is authorized on them.
        owning::walk_past(&pool, "matic", 101, COLLECTION).await;
        assert!(refused(check(CREATOR, COLLECTION).await).contains("walked"));
        owning::own(&pool, "matic", 137, 101, 31 * 60).await;
        refused(check(CREATOR, COLLECTION).await);
        owning::own(&pool, "matic", 137, 101, 60).await;
        check(CREATOR, COLLECTION).await.unwrap();
        owning::rewind(&pool, "matic").await;
        refused(check(CREATOR, OTHER).await);
    }
}
