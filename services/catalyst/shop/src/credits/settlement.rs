// from: credits-server@465e628bc:src/logic/usd-reconciler.ts (settle on indexed consumption, recover a released intent), src/logic/credits-revoker.ts (revokeCredits by credit hash), offchain-marketplace-contract@87350c63e:src/credits/CreditsManagerPolygon.sol (the flags, roles and allowlist the gate reads); docs/shop/CONTRACTS.md ("Checks a dedicated manager must pass", "No spendable remainder")
//! Everything after the signature:
//!
//! - **The issuance gate** ([`IssuanceGate`], [`ChainGate`]): before any
//!   credit is signed, the configured CreditsManager is read on chain:
//!   `secondarySalesAllowed()` false, `primarySalesAllowed()` true, not
//!   paused, our signer holds `CREDITS_SIGNER_ROLE`, the known pass-through
//!   NAME executors are not allowlisted, the manager is not one of the shared
//!   upstream managers, and the endpoint serves the configured chain. Any
//!   failed or unreadable check refuses issuance (fail closed); the verdict
//!   is memoised for [`GATE_TTL`], so a flipped flag stops issuance within a
//!   minute. A publication credit ([`IssuanceGate::check_publication`])
//!   also needs the manager to allow the collection manager's
//!   `createCollection` as a custom external call and the external-call
//!   signer to hold `EXTERNAL_CALL_SIGNER_ROLE`.
//! - **Settlement** ([`settle`]): the CreditUsed logs the index wrote
//!   (`credits.usages`) become ledger effects exactly once per log
//!   (`credits.usage_settlements`, PK = the log's key, written in the
//!   transaction of the debit). The first log of a salt settles the group's
//!   purchase (its charged cents, the ledger key `credit-used:<salt>`), any
//!   later log a remainder the buyer spent directly, at the credit's oracle
//!   rate rounded up to whole credits. The authorization becomes `consumed`
//!   whatever it was (`retired`, `released`, `expired`: a cancel or an expiry
//!   is not proof a signed credit went unused), and its hash is queued for
//!   revocation. A debit the balance cannot cover rolls back and is retried
//!   by the reconciler's full pass. A credit used after its hold was released
//!   or expired, one consumed near its MANA cap, and one its wallet cannot
//!   cover each queue an alert (`alerts.rs`): the first two in the
//!   settlement's transaction, the last once that rolled back.
//! - **Revocation** ([`Revoker`], the `credits-settlement` job): the outbox
//!   `credits.revocations` is drained with `revokeCredits(bytes32[])` from
//!   the `CREDITS_REVOKER_KEY_FILE` signer when one is configured. Each
//!   transaction is signed and recorded (`pending` to `sent`, with its hash
//!   and bytes, fenced on `pending`) before it is sent, so of two passes over
//!   the same row only the one that records sends. A `sent` row without a
//!   receipt re-sends its recorded bytes; one that can never mine (two dead
//!   looks ten minutes apart) returns to `pending` and is signed again.
//!   Every later write is fenced on the status and hash the pass read, so a
//!   stale pass cannot move a row backwards or overwrite its outcome.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use alloy_primitives::{Address, B256, Bytes, U256, keccak256};
use alloy_sol_types::{SolCall, SolValue, sol};
use async_trait::async_trait;
use sqlx::Row;

use super::alerts;
use super::errors::ApiError;
use super::events;
use super::metrics;
use super::reconcile::CreditUsageDiff;
use super::store::{Credits, now};
use crate::evm::chain::ChainComponent;
use crate::evm::errors::ApiError as SendError;
use crate::evm::signer::{DirectSigner, Rebroadcast, ReceiptOutcome, SignedTx};
use crate::jobs::{JobContext, Jobs, PeriodicCfg};
use crate::policy_entry::EXECUTOR_EXECUTE_SELECTOR;
use crate::shared::cache::TtlMap;
use crate::shared::writes::{PassGate, WRITES_DISABLED_MESSAGE};
use crate::types::{ManaUsdRate, ManaWei, UsdCents};

pub const GATE_SOURCE: &str = "credits-manager-gate";
pub const GATE_CONFIGURE: &str = "CREDITS_MANAGER_CONTRACT";
pub const GATE_TTL: Duration = Duration::from_secs(60);
pub const JOB_NAME: &str = "credits-settlement";
/// Revocations one pass drives at most.
const REVOCATIONS_PER_PASS: i64 = 20;
const REVOCATION_MAX_ATTEMPTS: i32 = 10;
const REVOCATION_GAS_CAP: u64 = 300_000;
/// How far apart two dead looks at a recorded revocation must be before the
/// row goes back to `pending`: one lookup can be wrong (a lagging
/// load-balanced backend), two looks ten minutes apart agreeing are taken as final.
const REVOCATION_DEAD_CONFIRM_SECS: u32 = 600;
/// The oldest recorded send a dead look may release. Nodes may prune the
/// lookup index of old transactions, so for an older send a missing receipt
/// is not evidence: it is logged and left for manual reconciliation.
const REVOCATION_DEAD_RELEASE_MAX_AGE_DAYS: i32 = 7;
/// Logs one settlement statement lists (keyset over the log key).
const SETTLE_BATCH: i64 = 200;

/// The shared upstream managers v2 refuses to issue credits for
/// (docs/shop/CONTRACTS.md, "Refuse shared managers").
pub const SHARED_MANAGERS: [&str; 4] = [
    "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5",
    "0xe9f961e6ded4e1476bbee4faab886d63a2493eb9",
    "0x8052a560e6e6ac86eeb7e711a4497f639b322fb3",
    "0x037566bc90f85e76587e1b07f9184585f09c1420",
];

/// Why `CREDITS_MANAGER_CONTRACT` issues nothing when it names a manager
/// this node does not own; `None` when it names one it does.
pub fn shared_manager(manager: Address) -> Option<String> {
    let lower = format!("{manager:#x}");
    SHARED_MANAGERS.contains(&lower.as_str()).then(|| {
        format!(
            "CREDITS_MANAGER_CONTRACT {lower} is a shared upstream manager (docs/shop/CONTRACTS.md)"
        )
    })
}

/// The pass-through NAME executors (CORAL/Squid and Across), whose
/// `execute` selector is [`EXECUTOR_EXECUTE_SELECTOR`]: a manager that
/// allowlists one lets a custom call
/// reach a resale (CONTRACTS.md, "Can a custom call reach a resale?").
pub const PASS_THROUGH_EXECUTORS: [&str; 3] = [
    "0x84c682b1b862859730446bca5b853a5693aefc84",
    "0xc9a9c416fbfd424d09e3f905142799abb10c2fa7",
    "0x5e359ebd4cc379f46020fac720261dc9c1d80404",
];

sol! {
    interface ICreditsManager {
        function primarySalesAllowed() external view returns (bool);
        function secondarySalesAllowed() external view returns (bool);
        function paused() external view returns (bool);
        function hasRole(bytes32 role, address account) external view returns (bool);
        function allowedCustomExternalCalls(address target, bytes4 selector) external view returns (bool);
        function revokeCredits(bytes32[] creditHashes) external;
        function isRevoked(bytes32 creditHash) external view returns (bool);
    }

    /// dcl-one's `RegisterNameCrossChainExecutor` (src/credits/name_route).
    interface INameExecutor {
        function creditsManager() external view returns (address);
        function executor() external view returns (address);
        function mana() external view returns (address);
        function paused() external view returns (bool);
        function NAME_PRICE() external view returns (uint256);
    }
}

pub fn credits_signer_role() -> B256 {
    keccak256(b"CREDITS_SIGNER_ROLE")
}

pub fn external_call_signer_role() -> B256 {
    keccak256(b"EXTERNAL_CALL_SIGNER_ROLE")
}

/// `revokeCredits([hash])` calldata.
pub fn revoke_calldata(credit_hash: B256) -> Bytes {
    Bytes::from(
        ICreditsManager::revokeCreditsCall {
            creditHashes: vec![credit_hash],
        }
        .abi_encode(),
    )
}

/// Whether the configured manager may have credits issued against it now.
#[async_trait]
pub trait IssuanceGate: Send + Sync {
    /// `Err(reason)` refuses; the reason names the check, never a URL.
    async fn check(&self, manager: Address, signer: Address) -> Result<(), String>;

    /// Whether `manager` executes `createCollection` on `collection_manager`
    /// as a custom external call co-signed by `signer`.
    async fn check_publication(
        &self,
        manager: Address,
        signer: Address,
        collection_manager: Address,
    ) -> Result<(), String>;

    /// Whether `manager` executes dcl-one's NAME `executor` as a custom
    /// external call co-signed by `signer`, and the executor serves `manager`
    /// through `periphery`, unpaused, at the NAME price (src/credits/name_route).
    async fn check_name_route(
        &self,
        _manager: Address,
        _signer: Address,
        _executor: Address,
        _periphery: Address,
    ) -> Result<(), String> {
        Err("this gate does not check NAME routes".to_string())
    }
}

/// The gate over a JSON-RPC endpoint of the credits chain.
pub struct ChainGate {
    chain: Arc<ChainComponent>,
    chain_id: u64,
    memo: TtlMap<(Address, Address), Result<(), String>>,
    publication_memo: TtlMap<(Address, Address, Address), Result<(), String>>,
    name_route_memo: TtlMap<(Address, Address, Address, Address), Result<(), String>>,
}

impl ChainGate {
    pub fn new(chain: Arc<ChainComponent>, chain_id: u64) -> Self {
        Self {
            chain,
            chain_id,
            memo: TtlMap::new(GATE_TTL),
            publication_memo: TtlMap::new(GATE_TTL),
            name_route_memo: TtlMap::new(GATE_TTL),
        }
    }

    async fn evaluate_name_route(
        &self,
        manager: Address,
        signer: Address,
        executor: Address,
        periphery: Address,
    ) -> Result<(), String> {
        let allowed = ICreditsManager::allowedCustomExternalCallsCall {
            target: executor,
            selector: EXECUTOR_EXECUTE_SELECTOR.into(),
        }
        .abi_encode();
        if !self
            .read_bool(
                manager,
                allowed,
                "allowedCustomExternalCalls(NAME executor, execute)",
            )
            .await?
        {
            return Err(format!(
                "the manager does not allow execute on the NAME executor {executor:#x} as a custom external call"
            ));
        }
        let role = ICreditsManager::hasRoleCall {
            role: external_call_signer_role(),
            account: signer,
        }
        .abi_encode();
        if !self
            .read_bool(manager, role, "hasRole(EXTERNAL_CALL_SIGNER_ROLE, signer)")
            .await?
        {
            return Err(format!(
                "the configured external-call signer {signer:#x} does not hold EXTERNAL_CALL_SIGNER_ROLE on the manager"
            ));
        }
        let served = self
            .read_address(
                executor,
                INameExecutor::creditsManagerCall {}.abi_encode(),
                "the NAME executor's creditsManager()",
            )
            .await?;
        if served != manager {
            return Err(format!(
                "the NAME executor serves the manager {served:#x}, not this one"
            ));
        }
        let through = self
            .read_address(
                executor,
                INameExecutor::executorCall {}.abi_encode(),
                "the NAME executor's executor()",
            )
            .await?;
        if through != periphery {
            return Err(format!(
                "the NAME executor forwards to {through:#x}, not the pinned periphery"
            ));
        }
        let mana = self
            .read_address(
                executor,
                INameExecutor::manaCall {}.abi_encode(),
                "the NAME executor's mana()",
            )
            .await?;
        if mana != crate::credits::name_route::route::POLYGON_TO_ETHEREUM.swap_token {
            return Err(format!("the NAME executor pulls {mana:#x}, not MANA"));
        }
        if self
            .read_bool(
                executor,
                INameExecutor::pausedCall {}.abi_encode(),
                "the NAME executor's paused()",
            )
            .await?
        {
            return Err("the NAME executor is paused".to_string());
        }
        let price = self
            .chain
            .eth_call(executor, &INameExecutor::NAME_PRICECall {}.abi_encode())
            .await
            .map_err(|e| {
                format!(
                    "the NAME executor's NAME_PRICE() could not be read ({})",
                    redact(&e.to_string())
                )
            })
            .and_then(|bytes| {
                U256::abi_decode(&bytes)
                    .map_err(|_| "the NAME executor's NAME_PRICE() is not a uint256".to_string())
            })?;
        if price != crate::credits::name_route::route::NAME_PRICE_WEI {
            return Err(format!(
                "the NAME executor's NAME_PRICE() is {price}, not 100 MANA"
            ));
        }
        Ok(())
    }

    async fn read_address(
        &self,
        contract: Address,
        data: Vec<u8>,
        what: &str,
    ) -> Result<Address, String> {
        let bytes = self
            .chain
            .eth_call(contract, &data)
            .await
            .map_err(|e| format!("{what} could not be read ({})", redact(&e.to_string())))?;
        Address::abi_decode(&bytes)
            .map_err(|_| format!("{what} answered {} bytes, not an address", bytes.len()))
    }

    async fn evaluate_publication(
        &self,
        manager: Address,
        signer: Address,
        collection_manager: Address,
    ) -> Result<(), String> {
        let allowed = ICreditsManager::allowedCustomExternalCallsCall {
            target: collection_manager,
            selector: super::publication::createCollectionCall::SELECTOR.into(),
        }
        .abi_encode();
        if !self
            .read_bool(
                manager,
                allowed,
                "allowedCustomExternalCalls(CollectionManager, createCollection)",
            )
            .await?
        {
            return Err(format!(
                "the manager does not allow createCollection on {collection_manager:#x} as a custom external call"
            ));
        }
        let role = ICreditsManager::hasRoleCall {
            role: external_call_signer_role(),
            account: signer,
        }
        .abi_encode();
        if !self
            .read_bool(manager, role, "hasRole(EXTERNAL_CALL_SIGNER_ROLE, signer)")
            .await?
        {
            return Err(format!(
                "the configured external-call signer {signer:#x} does not hold EXTERNAL_CALL_SIGNER_ROLE on the manager"
            ));
        }
        Ok(())
    }

    async fn read_bool(
        &self,
        contract: Address,
        data: Vec<u8>,
        what: &str,
    ) -> Result<bool, String> {
        let bytes = self
            .chain
            .eth_call(contract, &data)
            .await
            .map_err(|e| format!("{what} could not be read ({})", redact(&e.to_string())))?;
        bool::abi_decode(&bytes)
            .map_err(|_| format!("{what} answered {} bytes, not a bool", bytes.len()))
    }

    async fn evaluate(&self, manager: Address, signer: Address) -> Result<(), String> {
        if let Some(refusal) = shared_manager(manager) {
            return Err(refusal);
        }
        let chain =
            self.chain.get_chain_id().await.map_err(|e| {
                format!("eth_chainId could not be read ({})", redact(&e.to_string()))
            })?;
        if chain != self.chain_id {
            return Err(format!(
                "the RPC endpoint serves chain {chain}, the credits chain is {}",
                self.chain_id
            ));
        }
        if self
            .read_bool(
                manager,
                ICreditsManager::pausedCall {}.abi_encode(),
                "paused()",
            )
            .await?
        {
            return Err("the CreditsManager is paused".to_string());
        }
        if !self
            .read_bool(
                manager,
                ICreditsManager::primarySalesAllowedCall {}.abi_encode(),
                "primarySalesAllowed()",
            )
            .await?
        {
            return Err(
                "primarySalesAllowed() is false: no primary purchase can settle".to_string(),
            );
        }
        if self
            .read_bool(
                manager,
                ICreditsManager::secondarySalesAllowedCall {}.abi_encode(),
                "secondarySalesAllowed()",
            )
            .await?
        {
            return Err(
                "secondarySalesAllowed() is true: a credit could be spent on a resale".to_string(),
            );
        }
        let role = ICreditsManager::hasRoleCall {
            role: credits_signer_role(),
            account: signer,
        }
        .abi_encode();
        if !self
            .read_bool(manager, role, "hasRole(CREDITS_SIGNER_ROLE, signer)")
            .await?
        {
            return Err(format!(
                "the configured signer {signer:#x} does not hold CREDITS_SIGNER_ROLE on the manager"
            ));
        }
        for executor in PASS_THROUGH_EXECUTORS {
            let target = Address::from_str(executor).expect("a pinned address");
            let call = ICreditsManager::allowedCustomExternalCallsCall {
                target,
                selector: EXECUTOR_EXECUTE_SELECTOR.into(),
            }
            .abi_encode();
            if self
                .read_bool(
                    manager,
                    call,
                    "allowedCustomExternalCalls(executor, execute)",
                )
                .await?
            {
                return Err(format!(
                    "the manager allowlists the pass-through executor {executor}: a custom call could reach a resale"
                ));
            }
        }
        Ok(())
    }
}

fn redact(message: &str) -> String {
    let mut out = String::new();
    for word in message.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(if word.contains("://") { "<url>" } else { word });
    }
    out.chars().take(200).collect()
}

#[async_trait]
impl IssuanceGate for ChainGate {
    async fn check(&self, manager: Address, signer: Address) -> Result<(), String> {
        let verdict: Result<Result<(), String>, ()> = self
            .memo
            .get_or_fetch((manager, signer), || async {
                Ok::<_, ()>(self.evaluate(manager, signer).await)
            })
            .await;
        verdict.unwrap_or_else(|_| Err("gate unavailable".to_string()))
    }

    async fn check_publication(
        &self,
        manager: Address,
        signer: Address,
        collection_manager: Address,
    ) -> Result<(), String> {
        let verdict: Result<Result<(), String>, ()> = self
            .publication_memo
            .get_or_fetch((manager, signer, collection_manager), || async {
                Ok::<_, ()>(
                    self.evaluate_publication(manager, signer, collection_manager)
                        .await,
                )
            })
            .await;
        verdict.unwrap_or_else(|_| Err("gate unavailable".to_string()))
    }

    async fn check_name_route(
        &self,
        manager: Address,
        signer: Address,
        executor: Address,
        periphery: Address,
    ) -> Result<(), String> {
        let verdict: Result<Result<(), String>, ()> = self
            .name_route_memo
            .get_or_fetch((manager, signer, executor, periphery), || async {
                Ok::<_, ()>(
                    self.evaluate_name_route(manager, signer, executor, periphery)
                        .await,
                )
            })
            .await;
        verdict.unwrap_or_else(|_| Err("gate unavailable".to_string()))
    }
}

/// No endpoint to read the manager from: issuance stays refused.
pub struct ClosedGate;

#[async_trait]
impl IssuanceGate for ClosedGate {
    async fn check(&self, _manager: Address, _signer: Address) -> Result<(), String> {
        Err("no RPC endpoint reads the CreditsManager (RPC_ENDPOINT_POLYGON with CREDITS_USAGE_INDEX_ENABLED)".to_string())
    }

    async fn check_publication(
        &self,
        manager: Address,
        signer: Address,
        _collection_manager: Address,
    ) -> Result<(), String> {
        self.check(manager, signer).await
    }

    async fn check_name_route(
        &self,
        manager: Address,
        signer: Address,
        _executor: Address,
        _periphery: Address,
    ) -> Result<(), String> {
        self.check(manager, signer).await
    }
}

/// The tests' gate: a fixed verdict.
pub struct FixedGate(pub Result<(), String>);

#[async_trait]
impl IssuanceGate for FixedGate {
    async fn check(&self, _manager: Address, _signer: Address) -> Result<(), String> {
        self.0.clone()
    }

    async fn check_publication(
        &self,
        _manager: Address,
        _signer: Address,
        _collection_manager: Address,
    ) -> Result<(), String> {
        self.0.clone()
    }

    async fn check_name_route(
        &self,
        _manager: Address,
        _signer: Address,
        _executor: Address,
        _periphery: Address,
    ) -> Result<(), String> {
        self.0.clone()
    }
}

/// One CreditUsed log awaiting settlement.
#[derive(Debug, Clone)]
struct Candidate {
    block_number: i64,
    log_index: i32,
    salt: String,
    sender: String,
    value_wei: String,
    tx_hash: String,
}

const CANDIDATES_SQL: &str = "SELECT u.block_number, u.log_index, u.salt, u.sender, u.value_wei::text AS value_wei, u.tx_hash \
     FROM credits.usages u \
     JOIN credits.authorizations a ON a.id = u.salt \
     LEFT JOIN credits.usage_settlements s ON s.chain_id = u.chain_id AND s.block_number = u.block_number AND s.log_index = u.log_index \
     WHERE u.chain_id = $1 AND u.contract = $2 AND u.block_number > $3 AND u.block_number <= $4 \
       AND s.chain_id IS NULL AND (u.block_number, u.log_index) > ($5, $6) \
     ORDER BY u.block_number, u.log_index \
     LIMIT $7";

/// Settles the logs of `(since, through]` not yet settled, in log order;
/// every attempt is reported, a refused debit with `consumed: false`.
pub async fn settle(
    credits: &Credits,
    chain_id: i64,
    contract: &str,
    since: i64,
    through: i64,
) -> Result<Vec<CreditUsageDiff>, ApiError> {
    settle_fenced(credits, chain_id, contract, since, through, None).await
}

/// [`settle`] for the usage index's leased pass: each log's transaction checks
/// `fence` before it commits, so a pass still running after another process
/// took the lease settles nothing more and ends at its first refused log.
pub async fn settle_fenced(
    credits: &Credits,
    chain_id: i64,
    contract: &str,
    since: i64,
    through: i64,
    fence: Option<&crate::jobs::Fence>,
) -> Result<Vec<CreditUsageDiff>, ApiError> {
    let mut out = Vec::new();
    let (mut after_block, mut after_log) = (-1i64, -1i32);
    loop {
        let rows = sqlx::query(CANDIDATES_SQL)
            .bind(chain_id)
            .bind(contract)
            .bind(since)
            .bind(through)
            .bind(after_block)
            .bind(after_log)
            .bind(SETTLE_BATCH)
            .fetch_all(&credits.pool)
            .await?;
        let n = rows.len();
        for r in rows {
            let candidate = Candidate {
                block_number: r.get("block_number"),
                log_index: r.get("log_index"),
                salt: r.get("salt"),
                sender: r.get("sender"),
                value_wei: r.get("value_wei"),
                tx_hash: r.get("tx_hash"),
            };
            after_block = candidate.block_number;
            after_log = candidate.log_index;
            out.push(
                credits
                    .settle_usage(chain_id, contract, &candidate, fence)
                    .await?,
            );
        }
        if i64::try_from(n).is_ok_and(|n| n < SETTLE_BATCH) {
            return Ok(out);
        }
    }
}

/// Whole credits a remainder of `value_wei` costs at the credit's oracle
/// rate: USD cents rounded up, then up to a whole credit; a positive
/// remainder below a cent (the rate conversion floors at a USD-wei) still
/// costs one, so no spend settles free. `None` for a row without a rate (a
/// pre-protocol pledge, never spendable on chain).
pub fn remainder_credits(
    value_wei: &str,
    oracle_rate: Option<&str>,
    oracle_decimals: Option<i16>,
) -> Option<i64> {
    let rate = ManaUsdRate::new(
        U256::from_str_radix(oracle_rate?, 10).ok()?,
        u8::try_from(oracle_decimals?).ok()?,
    )?;
    let value = ManaWei::new(U256::from_str_radix(value_wei, 10).ok()?);
    Some(match value.usd_cents_ceil(rate)?.charge_for_quote() {
        Some(charge) => charge.credits_ceil(),
        None => i64::from(!value.is_zero()),
    })
}

/// The kind of a log left for later: an earlier use of its credit is not
/// settled yet, and the purchase must be the credit's first use.
pub const DEFERRED: &str = "deferred";

/// One line of a settled credit, as its event reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupLineCharge {
    position: i32,
    charged_cents: i64,
    trade_id: Option<String>,
}

/// A purchase's settled lines as credits-server reported them, one per
/// intent: each line's charged cents, its trade and its share of the MANA the
/// log moved, pro rata by cents, the rounding remainder to the largest line
/// (the first by position among equals). A credit without line rows (a
/// single-line reserve) is one line with its own cents and trade.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SettledLine {
    usd_cents: i64,
    trade_id: Option<String>,
    mana_settled_wei: String,
}

fn settled_lines(
    usd_cents: i64,
    trade_id: Option<&str>,
    lines: &[GroupLineCharge],
    value_wei: &str,
) -> Vec<SettledLine> {
    if lines.is_empty() {
        return vec![SettledLine {
            usd_cents,
            trade_id: trade_id.map(str::to_string),
            mana_settled_wei: value_wei.to_string(),
        }];
    }
    let total = U256::from_str_radix(value_wei, 10).unwrap_or_else(|_| {
        tracing::warn!(
            value_wei,
            "a settled credit's MANA is not a decimal number; its lines report 0"
        );
        U256::ZERO
    });
    let group_cents: i64 = lines.iter().map(|l| l.charged_cents.max(0)).sum();
    // total * cents / group as (total / group) * cents + (total % group) *
    // cents / group: neither product can overflow, since a line's cents are
    // at most the group's, whatever the total.
    let mut shares: Vec<U256> = lines
        .iter()
        .map(|l| match u64::try_from(group_cents) {
            Ok(group) if group > 0 => {
                let (group, cents) = (
                    U256::from(group),
                    U256::from(u64::try_from(l.charged_cents).unwrap_or(0)),
                );
                total / group * cents + total % group * cents / group
            }
            _ => U256::ZERO,
        })
        .collect();
    let allocated = shares.iter().fold(U256::ZERO, |sum, share| sum + *share);
    let largest = lines
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            a.charged_cents
                .cmp(&b.charged_cents)
                .then(b.position.cmp(&a.position))
        })
        .map_or(0, |(i, _)| i);
    shares[largest] += total - allocated;
    lines
        .iter()
        .zip(shares)
        .map(|(line, share)| SettledLine {
            usd_cents: line.charged_cents,
            trade_id: line.trade_id.clone(),
            mana_settled_wei: share.to_string(),
        })
        .collect()
}

impl Credits {
    /// One log's settlement in one transaction: the authorization row is
    /// locked, the kind decided from the settlements already recorded, the
    /// status flipped to `consumed` (so its own pledge no longer counts as
    /// held against the debit), the debit made under an idempotency key, the
    /// settlement row inserted and the revocation queued. A concurrent
    /// pass loses on the settlement PK and moves nothing.
    async fn settle_usage(
        &self,
        chain_id: i64,
        contract: &str,
        c: &Candidate,
        fence: Option<&crate::jobs::Fence>,
    ) -> Result<CreditUsageDiff, ApiError> {
        let mut tx = self.pool.begin().await?;
        // The settlement facts are read in their own statements once the lock
        // is held, at a pinned READ COMMITTED: a statement that waited for
        // the lock still reads from the snapshot it started with, so a count
        // taken alongside the lock could miss the settlement the previous
        // holder just committed, and two passes would both settle a purchase.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        let row = sqlx::query(
            "SELECT address, usd_cents, oracle_rate::text AS oracle_rate, oracle_decimals, credit_hash, status, trade_id \
             FROM credits.authorizations WHERE id = $1 FOR UPDATE",
        )
        .bind(&c.salt)
        .fetch_one(&mut *tx)
        .await?;
        let address: String = row.get("address");
        let usd_cents: i64 = row.get("usd_cents");
        let oracle_rate: Option<String> = row.get("oracle_rate");
        let oracle_decimals: Option<i16> = row.get("oracle_decimals");
        let credit_hash: Option<String> = row.get("credit_hash");
        // Released or expired: its hold no longer counted against the balance.
        let status: String = row.get("status");
        let recovered = matches!(status.as_str(), "released" | "expired");
        // A later log of an already consumed credit (a remainder) moves no pledge.
        let newly_consumed = status != "consumed";
        let trade_id: Option<String> = row.get("trade_id");
        // Another pass settled this log while this one waited for the lock.
        if let Some(recorded) = sqlx::query(
            "SELECT kind, debited_credits::text AS debited FROM credits.usage_settlements \
             WHERE chain_id = $1 AND block_number = $2 AND log_index = $3",
        )
        .bind(chain_id)
        .bind(c.block_number)
        .bind(c.log_index)
        .fetch_optional(&mut *tx)
        .await?
        {
            tx.rollback().await?;
            return Ok(CreditUsageDiff {
                credit_id: c.salt.clone(),
                address,
                debited: recorded.get("debited"),
                consumed: true,
                replayed: true,
                new_balance: String::new(),
                kind: recorded.get("kind"),
            });
        }
        // A credit's purchase is its first use: a log waits while an earlier
        // log of its salt is unsettled, whichever pass reached it first, and
        // the pass that covers the earlier one settles both in order.
        let earlier_unsettled: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM credits.usages u \
                 WHERE u.salt = $1 AND u.chain_id = $2 AND u.contract = $3 \
                   AND (u.block_number, u.log_index) < ($4, $5) \
                   AND NOT EXISTS (SELECT 1 FROM credits.usage_settlements s \
                                   WHERE s.chain_id = u.chain_id AND s.block_number = u.block_number \
                                     AND s.log_index = u.log_index))",
        )
        .bind(&c.salt)
        .bind(chain_id)
        .bind(contract)
        .bind(c.block_number)
        .bind(c.log_index)
        .fetch_one(&mut *tx)
        .await?;
        if earlier_unsettled {
            tx.rollback().await?;
            return Ok(CreditUsageDiff {
                credit_id: c.salt.clone(),
                address,
                debited: "0".into(),
                consumed: false,
                replayed: false,
                new_balance: String::new(),
                kind: DEFERRED.to_string(),
            });
        }
        let settled: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM credits.usage_settlements WHERE authorization_id = $1",
        )
        .bind(&c.salt)
        .fetch_one(&mut *tx)
        .await?;
        let lines: Vec<GroupLineCharge> = sqlx::query(
            "SELECT position, charged_cents, trade_id FROM credits.authorization_lines \
             WHERE authorization_id = $1 ORDER BY position",
        )
        .bind(&c.salt)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(|r| GroupLineCharge {
            position: r.get("position"),
            charged_cents: r.get("charged_cents"),
            trade_id: r.get("trade_id"),
        })
        .collect();
        if c.sender != address {
            tracing::warn!(credit = %c.salt, %address, sender = %c.sender, "credits-settlement: a credit this node signed for one wallet was used by another; debiting the signer's wallet");
        }
        let (kind, credits) = if settled == 0 {
            ("purchase", UsdCents::new(usd_cents).credits_ceil())
        } else {
            match remainder_credits(&c.value_wei, oracle_rate.as_deref(), oracle_decimals) {
                Some(credits) => ("remainder", credits),
                None => {
                    tracing::error!(credit = %c.salt, value = %c.value_wei, "credits-settlement: a remainder was spent on a credit without an oracle rate; nothing to price it with");
                    ("remainder", 0)
                }
            }
        };
        let amount = credits.to_string();
        let key = if kind == "purchase" {
            format!("credit-used:{}", c.salt)
        } else {
            format!("credit-used:{}:{}:{}", c.salt, c.block_number, c.log_index)
        };
        // Out of the held set before the debit: the wallet's held sum counts
        // `authorized` and `retired` pledges, and this credit's own pledge is
        // the one being paid, not a hold against it. A refused debit rolls
        // the status back with the transaction.
        sqlx::query("UPDATE credits.authorizations SET status = 'consumed', consumed_at = COALESCE(consumed_at, $2) WHERE id = $1")
            .bind(&c.salt)
            .bind(now())
            .execute(&mut *tx)
            .await?;
        let spent = match self
            .settle_in_tx(&mut tx, &address, &amount, &key, Some(&key))
            .await
        {
            Ok(spent) => spent,
            Err(ApiError::Database(e)) => return Err(ApiError::Database(e)),
            Err(e) => {
                tx.rollback().await?;
                tracing::error!(credit = %c.salt, %address, kind, error = %e, "credit-used debit FAILED: the credit was used on chain but the wallet cannot cover it; retried by the reconciler's full pass");
                // Once per log, however often the fold retries it. A failed
                // insert is logged and the pass goes on: the next fold retries
                // the debit and queues the alert then.
                let queued = async {
                    alerts::record(
                        &mut *self.pool.acquire().await?,
                        alerts::UNPAID_CONSUMPTION,
                        &format!("{chain_id}:{}:{}", c.block_number, c.log_index),
                        serde_json::json!({
                            "salt": c.salt, "address": address, "status": status, "kind": kind,
                            "debitedCredits": amount, "txHash": c.tx_hash, "valueWei": c.value_wei,
                        }),
                    )
                    .await
                }
                .await;
                if let Err(error) = queued {
                    tracing::error!(credit = %c.salt, %error, "queueing the unpaid-consumption alert failed; the next fold retries it");
                }
                return Ok(CreditUsageDiff {
                    credit_id: c.salt.clone(),
                    address,
                    debited: amount,
                    consumed: false,
                    replayed: false,
                    new_balance: String::new(),
                    kind: kind.to_string(),
                });
            }
        };
        sqlx::query(
            "INSERT INTO credits.usage_settlements (chain_id, block_number, log_index, authorization_id, address, kind, value_wei, debited_credits, tx_ref) \
             VALUES ($1, $2, $3, $4, $5, $6, $7::numeric, $8::numeric, $9)",
        )
        .bind(chain_id)
        .bind(c.block_number)
        .bind(c.log_index)
        .bind(&c.salt)
        .bind(&address)
        .bind(kind)
        .bind(&c.value_wei)
        .bind(&amount)
        .bind(&key)
        .execute(&mut *tx)
        .await?;
        if let Some(hash) = credit_hash {
            enqueue_revocation(&mut tx, &hash, &c.salt, chain_id, contract, "consumed").await?;
        }
        if recovered {
            alerts::record(
                &mut tx,
                alerts::RECOVERED_CONSUMPTION,
                &c.salt,
                serde_json::json!({
                    "salt": c.salt, "address": address, "status": status, "usdCents": usd_cents,
                    "debitedCredits": amount, "txHash": c.tx_hash, "valueWei": c.value_wei,
                }),
            )
            .await?;
        }
        alerts::record_cap_near_limit(&mut tx, &c.salt, &c.tx_hash).await?;
        // The feed's line, once: a replayed debit was reported when recorded.
        if kind == "purchase" && !spent.replayed {
            alerts::record_purchase_settled(
                &mut tx,
                &c.salt,
                chain_id,
                &c.tx_hash,
                &c.value_wei,
                recovered,
            )
            .await?;
        }
        // Last before the commit: a pass whose lease another process took
        // moves no ledger row.
        if let Some(fence) = fence {
            fence
                .check(&mut tx)
                .await
                .map_err(|refused| match refused {
                    crate::jobs::FenceError::Database(e) => ApiError::from(e),
                    fenced => ApiError::conflict(fenced.to_string()),
                })?;
        }
        tx.commit().await?;
        // This pass inserted the log's settlement row (its key), so the log
        // and the pledge's move are counted once, after the commit.
        metrics::settlement(kind, recovered);
        if newly_consumed {
            metrics::pledges(metrics::Pledge::Consumed, 1);
        }
        // The settlement row's key makes this the one pass that recorded the
        // purchase, so it is reported once, after the commit: one event per
        // line, as credits-server reported one per intent. A purchase debit
        // the ledger already held (a replay: the purchase was recorded, and
        // reported, before this settlement row) is not reported again.
        if kind == "purchase" && !spent.replayed {
            for line in settled_lines(usd_cents, trade_id.as_deref(), &lines, &c.value_wei) {
                events::fire(
                    self.revenue_events(),
                    events::USD_PURCHASE_SETTLED,
                    events::purchase_settled(&events::PurchaseSettled {
                        salt: &c.salt,
                        user_address: &address,
                        usd_cents: line.usd_cents,
                        mana_settled_wei: &line.mana_settled_wei,
                        trade_id: line.trade_id.as_deref(),
                        tx_hash: &c.tx_hash,
                        recovered,
                    }),
                );
            }
        }
        Ok(CreditUsageDiff {
            credit_id: c.salt.clone(),
            address,
            debited: amount,
            consumed: true,
            replayed: spent.replayed,
            new_balance: spent.available,
            kind: kind.to_string(),
        })
    }

    /// The lines of a group in request order (the batch echo, the history).
    pub async fn authorization_lines(
        &self,
        id: &str,
    ) -> Result<Vec<super::authorize::GroupLine>, ApiError> {
        let rows = sqlx::query(
            "SELECT quoted_cents, charged_cents, sale_kind, asset_kind, asset_chain_id, asset_contract, asset_item_id::text AS asset_item_id, \
                    asset_token_id::text AS asset_token_id, trade_id, contract_address, item_id, registered_name \
             FROM credits.authorization_lines WHERE authorization_id = $1 ORDER BY position",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| super::authorize::GroupLine {
                quoted_cents: r.get("quoted_cents"),
                charged_cents: r.get("charged_cents"),
                sale_kind: leak(r.get::<String, _>("sale_kind")),
                asset_kind: leak(r.get::<String, _>("asset_kind")),
                asset_chain_id: r.get("asset_chain_id"),
                asset_contract: r.get("asset_contract"),
                asset_item_id: r.get("asset_item_id"),
                asset_token_id: r.get("asset_token_id"),
                trade_id: r.get("trade_id"),
                contract_address: r.get("contract_address"),
                item_id: r.get("item_id"),
                registered_name: r.get("registered_name"),
            })
            .collect())
    }
}

/// The store's small closed vocabularies back to their static names.
fn leak(s: String) -> &'static str {
    match s.as_str() {
        "primary_mint" => "primary_mint",
        "primary_name_registration" => "primary_name_registration",
        "secondary" => "secondary",
        "publication_fee" => "publication_fee",
        "wearable" => "wearable",
        "emote" => "emote",
        "name" => "name",
        "collection" => "collection",
        _ => "other",
    }
}

/// Queues `credit_hash` for `revokeCredits`; a hash already queued keeps its row.
pub async fn enqueue_revocation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    credit_hash: &str,
    authorization_id: &str,
    chain_id: i64,
    contract: &str,
    reason: &str,
) -> Result<bool, ApiError> {
    let res = sqlx::query(
        "INSERT INTO credits.revocations (credit_hash, authorization_id, chain_id, contract, reason) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (credit_hash) DO NOTHING",
    )
    .bind(credit_hash)
    .bind(authorization_id)
    .bind(chain_id)
    .bind(contract)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// What one revocation pass did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RevocationOutcome {
    pub sent: usize,
    pub confirmed: usize,
    pub failed: usize,
    pub errors: usize,
    /// Recorded sends that can never mine, returned to `pending` to be signed again.
    pub released: usize,
}

/// One unfinished `credits.revocations` row as a pass read it.
#[derive(Debug, Clone)]
pub(super) struct RevocationRow {
    pub credit_hash: String,
    pub contract: String,
    pub status: String,
    pub tx_hash: Option<String>,
    pub signed_tx: Option<String>,
}

impl RevocationRow {
    fn from_row(r: &sqlx::postgres::PgRow) -> Self {
        Self {
            credit_hash: r.get("credit_hash"),
            contract: r.get("contract"),
            status: r.get("status"),
            tx_hash: r.get("tx_hash"),
            signed_tx: r.get("signed_tx"),
        }
    }
}

/// What one row's step did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RevocationStep {
    Sent,
    Confirmed,
    Failed,
    Error,
    Released,
    /// Nothing to do yet, or another pass moved the row first.
    Nothing,
}

/// How far the record step of a broadcast got.
const RECORD_NOT_REACHED: u8 = 0;
const RECORD_LOST: u8 = 1;
const RECORD_STORED: u8 = 2;

/// The `revokeCredits` sender: the revoker key over the credits chain.
pub struct Revoker {
    pub credits: Credits,
    pub signer: Arc<DirectSigner>,
    pub chain_id: i64,
}

impl Revoker {
    /// `CREDITS_REVOKER_KEY_FILE` over the usage index's endpoint; the error
    /// names the variable, never the key.
    pub fn new(
        credits: Credits,
        chain: Arc<ChainComponent>,
        key: &str,
        chain_id: i64,
    ) -> Result<Self, String> {
        let signer = DirectSigner::new(
            chain,
            key,
            u64::try_from(chain_id).map_err(|_| format!("invalid chain id {chain_id}"))?,
            REVOCATION_GAS_CAP,
            Duration::from_secs(1),
            Duration::from_secs(60),
        )
        .map_err(|_| "invalid CREDITS_REVOKER_KEY: not a 32-byte secp256k1 key".to_string())?
        .with_nonce_lock(credits.pool.clone());
        Ok(Self {
            credits,
            signer: Arc::new(signer),
            chain_id,
        })
    }

    /// One durable bounded sweep page: broadcast a `pending` row, poll a
    /// `sent` row; every chain call runs with no transaction open.
    pub async fn run_pass(&self, ctx: Option<&JobContext>) -> Result<RevocationOutcome, ApiError> {
        let mut outcome = RevocationOutcome::default();
        let rows = revocation_batch(&self.credits.pool, self.chain_id).await?;
        for r in rows {
            if ctx.is_some_and(|c| c.is_cancelled()) {
                break;
            }
            match self.step(&RevocationRow::from_row(&r)).await? {
                RevocationStep::Sent => outcome.sent += 1,
                RevocationStep::Confirmed => outcome.confirmed += 1,
                RevocationStep::Failed => outcome.failed += 1,
                RevocationStep::Error => outcome.errors += 1,
                RevocationStep::Released => outcome.released += 1,
                RevocationStep::Nothing => {}
            }
        }
        if let Some(ctx) = ctx {
            ctx.progress(format!(
                "revocations: {} sent, {} confirmed, {} failed, {} errors, {} released",
                outcome.sent, outcome.confirmed, outcome.failed, outcome.errors, outcome.released
            ));
        }
        Ok(outcome)
    }

    /// Drives one row from the state a pass read. Every write is fenced on
    /// that state (the status and, past `pending`, the recorded hash), so a
    /// pass working from a stale read changes nothing another pass moved.
    pub(super) async fn step(&self, row: &RevocationRow) -> Result<RevocationStep, ApiError> {
        if row.status == "pending" {
            return self.broadcast(row).await;
        }
        let Some(hash) = row.tx_hash.as_deref() else {
            return Ok(RevocationStep::Nothing);
        };
        let settled = |moved: bool, step: RevocationStep| {
            if moved { step } else { RevocationStep::Nothing }
        };
        match self.signer.fetch_receipt_once(hash).await {
            Ok((ReceiptOutcome::Confirmed, _)) => Ok(settled(
                self.settle(&row.credit_hash, hash, "confirmed", None)
                    .await?,
                RevocationStep::Confirmed,
            )),
            Ok((ReceiptOutcome::Reverted, _)) => Ok(settled(
                self.settle(
                    &row.credit_hash,
                    hash,
                    "failed",
                    Some("revokeCredits reverted"),
                )
                .await?,
                RevocationStep::Failed,
            )),
            Ok((ReceiptOutcome::Pending, _)) => match row.signed_tx.as_deref() {
                Some(raw) => self.resend(&row.credit_hash, hash, raw).await,
                // A send recorded without its bytes is left to its receipt.
                None => Ok(RevocationStep::Nothing),
            },
            Err(e) => {
                self.note_sent_error(&row.credit_hash, hash, &e.to_string(), true)
                    .await?;
                Ok(RevocationStep::Error)
            }
        }
    }

    /// Signs `revokeCredits` and records it before it is sent: the record
    /// moves the row from `pending` to `sent` with the hash and the signed
    /// bytes, fenced on `pending`, so of two passes over the same row one
    /// records and sends and the other sends nothing.
    async fn broadcast(&self, row: &RevocationRow) -> Result<RevocationStep, ApiError> {
        let call = B256::from_str(&row.credit_hash)
            .map_err(|_| "credit hash is not bytes32".to_string())
            .and_then(|hash| {
                Address::from_str(&row.contract)
                    .map(|to| (to, revoke_calldata(hash)))
                    .map_err(|_| "manager is not an address".to_string())
            });
        let (to, data) = match call {
            Ok(call) => call,
            Err(e) => {
                self.note_pending_error(&row.credit_hash, &e).await?;
                return Ok(RevocationStep::Error);
            }
        };
        let stage = AtomicU8::new(RECORD_NOT_REACHED);
        let recorded = std::sync::OnceLock::<String>::new();
        let pool = &self.credits.pool;
        let credit_hash = row.credit_hash.as_str();
        let sent = self
            .signer
            .send_direct_call_recorded(to, data, |signed| {
                let (stage, recorded) = (&stage, &recorded);
                async move {
                    let stored = record_revocation_send(pool, credit_hash, &signed).await?;
                    if stored {
                        let _ = recorded.set(signed.hash.clone());
                    }
                    stage.store(
                        if stored { RECORD_STORED } else { RECORD_LOST },
                        Ordering::SeqCst,
                    );
                    if stored {
                        Ok(())
                    } else {
                        Err(SendError::Conflict(format!(
                            "revocation {credit_hash} is no longer pending; nothing was sent"
                        )))
                    }
                }
            })
            .await;
        match (sent, stage.load(Ordering::SeqCst)) {
            (Ok(_), _) => Ok(RevocationStep::Sent),
            // Another pass recorded first: its transaction is the row's.
            (Err(_), RECORD_LOST) => Ok(RevocationStep::Nothing),
            // Recorded, the send failed: the next pass re-sends the bytes,
            // so the failure is noted without spending an attempt.
            (Err(e), RECORD_STORED) => {
                tracing::warn!(credit_hash = %row.credit_hash, error = %e, "recorded revokeCredits was not sent; the next pass re-sends it");
                if let Some(hash) = recorded.get() {
                    self.note_sent_error(&row.credit_hash, hash, &e.to_string(), false)
                        .await?;
                }
                Ok(RevocationStep::Error)
            }
            (Err(e), _) => {
                self.note_pending_error(&row.credit_hash, &e.to_string())
                    .await?;
                Ok(RevocationStep::Error)
            }
        }
    }

    /// Re-sends the recorded bytes of a `sent` row with no receipt. A send
    /// that can never mine (a finalized transaction holds its nonce),
    /// confirmed by two looks [`REVOCATION_DEAD_CONFIRM_SECS`] apart, goes
    /// back to `pending` so the next pass signs it again. Waiting for
    /// finality or a refused send spends no attempt: the row stays in the
    /// sweep until it settles. Recorded bytes that cannot be re-sent (not
    /// hex, or hashing to another hash than the row's) spend one, so such a
    /// row leaves the sweep at the attempt limit.
    async fn resend(
        &self,
        credit_hash: &str,
        tx_hash: &str,
        raw: &str,
    ) -> Result<RevocationStep, ApiError> {
        match self.signer.rebroadcast(tx_hash, raw).await {
            Ok(Rebroadcast::Dead) => self.dead_look(credit_hash, tx_hash).await,
            Ok(_) => {
                sqlx::query(
                    "UPDATE credits.revocations SET dead_seen_at = NULL \
                     WHERE credit_hash = $1 AND status = 'sent' AND tx_hash = $2 AND dead_seen_at IS NOT NULL",
                )
                .bind(credit_hash)
                .bind(tx_hash)
                .execute(&self.credits.pool)
                .await?;
                Ok(RevocationStep::Nothing)
            }
            Err(e) => {
                let permanent = matches!(e, SendError::Internal(_));
                self.note_sent_error(credit_hash, tx_hash, &e.to_string(), permanent)
                    .await?;
                Ok(RevocationStep::Error)
            }
        }
    }

    /// Notes a dead look at the recorded send and releases the row once an
    /// earlier look at least [`REVOCATION_DEAD_CONFIRM_SECS`] ago agrees.
    async fn dead_look(
        &self,
        credit_hash: &str,
        tx_hash: &str,
    ) -> Result<RevocationStep, ApiError> {
        let looked: Option<(bool, bool)> = sqlx::query_as(
            "UPDATE credits.revocations SET dead_seen_at = COALESCE(dead_seen_at, timezone('UTC', now())) \
             WHERE credit_hash = $1 AND status = 'sent' AND tx_hash = $2 \
             RETURNING dead_seen_at <= timezone('UTC', now()) - make_interval(secs => $3) AS confirmed, \
                       COALESCE(sent_at >= timezone('UTC', now()) - make_interval(days => $4), false) AS recent",
        )
        .bind(credit_hash)
        .bind(tx_hash)
        .bind(f64::from(REVOCATION_DEAD_CONFIRM_SECS))
        .bind(REVOCATION_DEAD_RELEASE_MAX_AGE_DAYS)
        .fetch_optional(&self.credits.pool)
        .await?;
        match looked {
            None | Some((false, true)) => Ok(RevocationStep::Nothing),
            Some((_, false)) => {
                tracing::error!(credit_hash = %credit_hash, tx_hash = %tx_hash, "recorded revokeCredits looks dead but was sent too long ago to trust a missing receipt; reconcile manually");
                self.note_sent_error(
                    credit_hash,
                    tx_hash,
                    "recorded transaction looks dead but is too old to release; reconcile manually",
                    true,
                )
                .await?;
                Ok(RevocationStep::Error)
            }
            Some((true, true)) => {
                if !release_dead_revocation(&self.credits.pool, credit_hash, tx_hash).await? {
                    return Ok(RevocationStep::Nothing);
                }
                tracing::error!(credit_hash = %credit_hash, tx_hash = %tx_hash, "recorded revokeCredits can never mine; signing it again");
                Ok(RevocationStep::Released)
            }
        }
    }

    /// Moves a `sent` row to its outcome; `false` when the row no longer
    /// holds `tx_hash` as `sent` (another pass settled or released it).
    async fn settle(
        &self,
        credit_hash: &str,
        tx_hash: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<bool, ApiError> {
        let res = sqlx::query(
            "UPDATE credits.revocations SET status = $3, last_error = $4, dead_seen_at = NULL, \
                 attempts = attempts + CASE WHEN $4 IS NULL THEN 0 ELSE 1 END, updated_at = timezone('UTC', now()) \
             WHERE credit_hash = $1 AND status = 'sent' AND tx_hash = $2",
        )
        .bind(credit_hash)
        .bind(tx_hash)
        .bind(status)
        .bind(error)
        .execute(&self.credits.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Notes a failure before anything was recorded, on a row still `pending`.
    async fn note_pending_error(&self, credit_hash: &str, error: &str) -> Result<(), ApiError> {
        sqlx::query(
            "UPDATE credits.revocations SET last_error = $2, attempts = attempts + 1, \
                 updated_at = timezone('UTC', now()) \
             WHERE credit_hash = $1 AND status = 'pending'",
        )
        .bind(credit_hash)
        .bind(error)
        .execute(&self.credits.pool)
        .await?;
        Ok(())
    }

    /// Notes a failure on a row still `sent` with `tx_hash`; `count` spends
    /// one of its attempts.
    async fn note_sent_error(
        &self,
        credit_hash: &str,
        tx_hash: &str,
        error: &str,
        count: bool,
    ) -> Result<(), ApiError> {
        sqlx::query(
            "UPDATE credits.revocations SET last_error = $3, \
                 attempts = attempts + CASE WHEN $4 THEN 1 ELSE 0 END, updated_at = timezone('UTC', now()) \
             WHERE credit_hash = $1 AND status = 'sent' AND tx_hash = $2",
        )
        .bind(credit_hash)
        .bind(tx_hash)
        .bind(error)
        .bind(count)
        .execute(&self.credits.pool)
        .await?;
        Ok(())
    }
}

/// The record step of a revocation's broadcast: `pending` to `sent` with the
/// signed transaction, before it is sent. `false` when the row is no longer
/// `pending`, and then nothing may be sent.
pub(super) async fn record_revocation_send(
    pool: &sqlx::PgPool,
    credit_hash: &str,
    signed: &SignedTx,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        "UPDATE credits.revocations SET status = 'sent', tx_hash = $2, signed_tx = $3, \
             sent_at = timezone('UTC', now()), dead_seen_at = NULL, last_error = NULL, \
             updated_at = timezone('UTC', now()) \
         WHERE credit_hash = $1 AND status = 'pending'",
    )
    .bind(credit_hash)
    .bind(&signed.hash)
    .bind(&signed.raw)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Returns a dead recorded send to `pending`. Fenced on the send still being
/// the row's and its first dead look still being at least
/// [`REVOCATION_DEAD_CONFIRM_SECS`] old, so a look that found it alive in
/// between releases nothing.
pub(super) async fn release_dead_revocation(
    pool: &sqlx::PgPool,
    credit_hash: &str,
    tx_hash: &str,
) -> Result<bool, ApiError> {
    let res = sqlx::query(
        "UPDATE credits.revocations SET status = 'pending', tx_hash = NULL, signed_tx = NULL, \
             sent_at = NULL, dead_seen_at = NULL, last_error = $3, updated_at = timezone('UTC', now()) \
         WHERE credit_hash = $1 AND status = 'sent' AND tx_hash = $2 \
           AND dead_seen_at <= timezone('UTC', now()) - make_interval(secs => $4)",
    )
    .bind(credit_hash)
    .bind(tx_hash)
    .bind(format!("recorded transaction {tx_hash} can never mine; signed again"))
    .bind(f64::from(REVOCATION_DEAD_CONFIRM_SECS))
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// How often the settlement job reports the processing orders past
/// [`super::orders::REPORT_PROCESSING_AFTER`]: daily, not on every pass.
pub(super) const REPORT_STALE_PROCESSING_EVERY: Duration = Duration::from_secs(24 * 3600);

/// The settlement job's report of processing orders that outlived their
/// payment's delay: an error log, at most once per `every`, so the order
/// nothing else will move reaches a person without a line every pass. The
/// limit is held in memory, per process: a restart, or another replica
/// taking over the job's lease, reports again at its first pass.
#[derive(Default)]
pub(super) struct StaleProcessingReport {
    last: parking_lot::Mutex<Option<std::time::Instant>>,
}

impl StaleProcessingReport {
    /// What it counted when the report was due and the count succeeded;
    /// `None` when it was not due yet, or the count failed (retried next pass).
    pub(super) async fn run(
        &self,
        credits: &Credits,
        every: Duration,
    ) -> Option<super::orders::StaleProcessing> {
        let due = {
            let last = self.last.lock();
            last.is_none_or(|at| at.elapsed() >= every)
        };
        if !due {
            return None;
        }
        let stale = match credits
            .stale_processing_orders(super::orders::REPORT_PROCESSING_AFTER)
            .await
        {
            Ok(stale) => stale,
            Err(e) => {
                tracing::warn!(error = %e, "could not count the pack orders still processing");
                return None;
            }
        };
        *self.last.lock() = Some(std::time::Instant::now());
        if stale.count > 0 {
            tracing::error!(
                count = stale.count,
                oldest_order = stale.oldest_order.as_deref().unwrap_or(""),
                "pack orders still processing long after their session completed: their payment's outcome event was likely lost; check each payment at Stripe"
            );
        }
        Some(stale)
    }
}

/// The `credits-settlement` job runs the revocation pass every `interval`
/// when a revoker is configured. It writes local authority, so it runs only
/// while `OPS_WRITES_ENABLED` is on. Each pass
/// also reports, daily, the processing orders nothing moved
/// ([`settlement_job_pass`]).
pub fn spawn_settlement_job(
    jobs: &Jobs,
    credits: Credits,
    revoker: Option<Arc<Revoker>>,
    writes_enabled: bool,
    interval: Duration,
) {
    if !writes_enabled {
        tracing::info!(
            "OPS_WRITES_ENABLED=false: the credits settlement job (revocations, processing report) is not running"
        );
        return;
    }
    if revoker.is_none() {
        tracing::info!(
            "CREDITS_REVOKER_KEY_FILE unset: credit revocations queue in credits.revocations and are not sent"
        );
    }
    let gate = Arc::new(PassGate::new(JOB_NAME));
    let report = Arc::new(StaleProcessingReport::default());
    // The pass's gauges are cleared when the lease they were set under ends.
    let gauges = Arc::new(metrics::LeaseGauges::settlement());
    jobs.spawn_periodic_leased(
        JOB_NAME,
        PeriodicCfg::every(interval)
            .with_jitter(Duration::from_secs(5))
            .with_error_backoff(Duration::from_secs(300)),
        move |ctx| {
            let credits = credits.clone();
            let revoker = revoker.clone();
            let gate = gate.clone();
            let report = report.clone();
            gauges.arm(&ctx.cancel);
            async move {
                settlement_job_pass(
                    &credits,
                    revoker.as_deref(),
                    &gate,
                    writes_enabled,
                    Some(&ctx),
                    &report,
                )
                .await
                .map(|_| ())
            }
        },
    );
}

/// One pass of the settlement job: [`settlement_pass`], then the daily
/// report. The report only reads, so a pass whose revocations failed still runs it: an order stuck processing is not silenced by
/// another failure. A pass with the switch off skips it, as it skips every
/// write: this node does not speak for the ledger yet.
pub(super) async fn settlement_job_pass(
    credits: &Credits,
    revoker: Option<&Revoker>,
    gate: &PassGate,
    writes_enabled: bool,
    ctx: Option<&JobContext>,
    report: &StaleProcessingReport,
) -> anyhow::Result<bool> {
    let ran = settlement_pass(credits, revoker, gate, writes_enabled, ctx).await;
    if !matches!(ran, Ok(false)) {
        report.run(credits, REPORT_STALE_PROCESSING_EVERY).await;
    }
    ran
}

/// One settlement pass; `false` when the switch is off and nothing was written.
pub(super) async fn settlement_pass(
    credits: &Credits,
    revoker: Option<&Revoker>,
    gate: &PassGate,
    writes_enabled: bool,
    ctx: Option<&JobContext>,
) -> anyhow::Result<bool> {
    if !gate.allows(writes_enabled) {
        if let Some(ctx) = ctx {
            ctx.progress(WRITES_DISABLED_MESSAGE);
        }
        return Ok(false);
    }
    let revoked = match revoker {
        Some(revoker) => Some(revoker.run_pass(ctx).await),
        None => None,
    };
    if let Some(Ok(outcome)) = &revoked {
        metrics::revocations(outcome.sent, outcome.confirmed, outcome.failed);
    }
    // The settlement gauges, from one read per pass, taken whatever the
    // revoker did (an RPC outage is when pending revocations matter); a
    // failed read leaves them as they were and never fails the pass.
    match metrics::Snapshot::read(credits).await {
        Ok(snapshot) => snapshot.record(),
        Err(e) => {
            tracing::warn!(error = %e, "credits metrics snapshot failed; gauges keep their last values")
        }
    }
    if let Some(Err(e)) = revoked {
        return Err(anyhow::anyhow!("{e}"));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the fake chain answers for dcl-one's NAME executor and manager.
    #[derive(Clone)]
    struct NameChain {
        manager: Address,
        executor: Address,
        signer: Address,
        allowed: bool,
        role: bool,
        served: Address,
        through: Address,
        mana: Address,
        paused: bool,
        price: U256,
    }

    fn name_chain() -> NameChain {
        let pins = crate::credits::name_route::route::POLYGON_TO_ETHEREUM;
        let manager = crate::policy_entry::DCL_ONE_POLYGON_MANAGER;
        NameChain {
            manager,
            executor: Address::repeat_byte(0xe1),
            signer: Address::repeat_byte(0x51),
            allowed: true,
            role: true,
            served: manager,
            through: pins.periphery,
            mana: pins.swap_token,
            paused: false,
            price: crate::credits::name_route::route::NAME_PRICE_WEI,
        }
    }

    /// A JSON-RPC endpoint answering the NAME route's reads from `c`; any
    /// other call reverts.
    async fn serve_names(c: NameChain) -> String {
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
                let c = c.clone();
                async move {
                    let id = req.get("id").cloned().unwrap_or(serde_json::json!(1));
                    let to: Address = req["params"][0]["to"].as_str().unwrap_or_default().parse().unwrap_or_default();
                    let data = hex::decode(req["params"][0]["data"].as_str().unwrap_or("0x").trim_start_matches("0x")).unwrap_or_default();
                    let on = |contract: Address, selector: [u8; 4]| to == contract && data.starts_with(&selector);
                    let out: Option<Vec<u8>> = if on(c.manager, ICreditsManager::allowedCustomExternalCallsCall::SELECTOR) {
                        let call = ICreditsManager::allowedCustomExternalCallsCall::abi_decode(&data).unwrap();
                        Some((c.allowed && call.target == c.executor && call.selector.0 == EXECUTOR_EXECUTE_SELECTOR).abi_encode())
                    } else if on(c.manager, ICreditsManager::hasRoleCall::SELECTOR) {
                        let call = ICreditsManager::hasRoleCall::abi_decode(&data).unwrap();
                        Some((c.role && call.role == external_call_signer_role() && call.account == c.signer).abi_encode())
                    } else if on(c.executor, INameExecutor::creditsManagerCall::SELECTOR) {
                        Some(c.served.abi_encode())
                    } else if on(c.executor, INameExecutor::executorCall::SELECTOR) {
                        Some(c.through.abi_encode())
                    } else if on(c.executor, INameExecutor::manaCall::SELECTOR) {
                        Some(c.mana.abi_encode())
                    } else if on(c.executor, INameExecutor::pausedCall::SELECTOR) {
                        Some(c.paused.abi_encode())
                    } else if on(c.executor, INameExecutor::NAME_PRICECall::SELECTOR) {
                        Some(c.price.abi_encode())
                    } else {
                        None
                    };
                    axum::Json(match out {
                        Some(out) => serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": format!("0x{}", hex::encode(out)) }),
                        None => serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "execution reverted" } }),
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/")
    }

    async fn name_route_verdict(c: NameChain) -> Result<(), String> {
        let url = serve_names(c.clone()).await;
        let chain = Arc::new(ChainComponent::new(
            crate::http::Outbound::for_tests(),
            &url,
            Duration::from_secs(10),
        ));
        let periphery = crate::credits::name_route::route::POLYGON_TO_ETHEREUM.periphery;
        ChainGate::new(chain, 137)
            .check_name_route(c.manager, c.signer, c.executor, periphery)
            .await
    }

    #[tokio::test]
    async fn the_gate_reads_the_grant_the_role_and_the_executors_wiring_for_a_name_route() {
        assert_eq!(name_route_verdict(name_chain()).await, Ok(()));
        type Case = (fn(&mut NameChain), &'static str);
        let cases: [Case; 7] = [
            (
                |c| c.allowed = false,
                "does not allow execute on the NAME executor",
            ),
            (
                |c| c.role = false,
                "does not hold EXTERNAL_CALL_SIGNER_ROLE",
            ),
            (
                |c| c.served = Address::repeat_byte(0x77),
                "serves the manager",
            ),
            (
                |c| c.through = Address::repeat_byte(0x77),
                "not the pinned periphery",
            ),
            (|c| c.mana = Address::repeat_byte(0x77), "not MANA"),
            (|c| c.paused = true, "is paused"),
            (|c| c.price = U256::from(1u8), "not 100 MANA"),
        ];
        for (change, why) in cases {
            let mut c = name_chain();
            change(&mut c);
            let refused = name_route_verdict(c).await.unwrap_err();
            assert!(refused.contains(why), "{why}: {refused}");
        }
    }

    #[tokio::test]
    async fn a_revoker_refuses_a_negative_chain_id() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/nowhere")
            .unwrap();
        let chain = Arc::new(ChainComponent::new(
            crate::http::Outbound::for_tests(),
            "http://127.0.0.1:1",
            Duration::from_secs(1),
        ));
        let key = format!("0x{}", "11".repeat(32));
        let err = Revoker::new(Credits::new(pool), chain, &key, -1).err();
        assert_eq!(err.as_deref(), Some("invalid chain id -1"));
    }

    #[test]
    fn the_role_and_calldata_match_the_contract() {
        assert_eq!(credits_signer_role(), keccak256(b"CREDITS_SIGNER_ROLE"));
        let has_role = ICreditsManager::hasRoleCall {
            role: credits_signer_role(),
            account: Address::ZERO,
        }
        .abi_encode();
        assert_eq!(&has_role[..4], &keccak256(b"hasRole(bytes32,address)")[..4]);
        let data = revoke_calldata(B256::repeat_byte(0x11));
        assert_eq!(&data[..4], &keccak256(b"revokeCredits(bytes32[])")[..4]);
        assert_eq!(data.len(), 4 + 32 * 3, "offset, length, one hash");
        assert_eq!(
            EXECUTOR_EXECUTE_SELECTOR,
            keccak256(b"execute((address,bytes,bytes))")[..4],
            "the executors' execute selector (docs/shop/CONTRACTS.md)"
        );
    }

    #[test]
    fn a_remainder_is_priced_at_the_credits_rate_and_rounds_up_to_whole_credits() {
        assert_eq!(
            remainder_credits("3000000000000000000", Some("300000000000000000"), Some(18)),
            Some(9),
            "3 MANA at 0.30 USD is 90 cents: 9 credits"
        );
        assert_eq!(
            remainder_credits("3000000000000000010", Some("300000000000000000"), Some(18)),
            Some(10),
            "a USD-wei over 90 cents rounds up to 91, and the cent to the next credit"
        );
        assert_eq!(
            remainder_credits("1", Some("300000000000000000"), Some(18)),
            Some(1),
            "any positive remainder costs a credit"
        );
        assert_eq!(remainder_credits("3000000000000000000", None, None), None);
        assert_eq!(remainder_credits("x", Some("1"), Some(18)), None);
    }

    #[test]
    fn a_settled_purchase_reports_each_line_with_its_share_of_the_mana() {
        let line = |position: i32, charged_cents: i64, trade: &str| GroupLineCharge {
            position,
            charged_cents,
            trade_id: Some(trade.to_string()),
        };
        assert_eq!(
            settled_lines(700, Some("t0"), &[], "12345"),
            [SettledLine {
                usd_cents: 700,
                trade_id: Some("t0".into()),
                mana_settled_wei: "12345".into()
            }],
            "a single-line credit is one line with its own trade"
        );
        let shares = |lines: &[GroupLineCharge], wei: &str| {
            settled_lines(0, Some("first"), lines, wei)
                .into_iter()
                .map(|l| (l.usd_cents, l.trade_id.unwrap(), l.mana_settled_wei))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shares(
                &[line(0, 300, "a"), line(1, 500, "b"), line(2, 200, "c")],
                "1001"
            ),
            [
                (300, "a".into(), "300".into()),
                (500, "b".into(), "501".into()),
                (200, "c".into(), "200".into())
            ],
            "pro rata, the remainder to the largest line; the parent's trade is not every line's"
        );
        assert_eq!(
            shares(&[line(0, 100, "a"), line(1, 100, "b")], "3"),
            [(100, "a".into(), "2".into()), (100, "b".into(), "1".into())],
            "among equals the first by position takes the remainder"
        );
        let half: U256 = U256::from(1u8) << 254usize;
        let whole: U256 = half * U256::from(2u8);
        assert_eq!(
            shares(&[line(0, 2, "a"), line(1, 2, "b")], &whole.to_string()),
            [
                (2, "a".into(), half.to_string()),
                (2, "b".into(), half.to_string())
            ],
            "no product overflows, at 2^255 wei"
        );
        let big = "123456789012345678901234567890123456789";
        let sum = shares(&[line(0, 333, "a"), line(1, 667, "b")], big)
            .iter()
            .fold(U256::ZERO, |s, (_, _, w)| {
                s + U256::from_str_radix(w, 10).unwrap()
            });
        assert_eq!(sum.to_string(), big, "the shares add up to what moved");
    }

    #[test]
    fn redaction_hides_urls() {
        assert_eq!(
            redact("post https://rpc.example/v1/SECRET failed"),
            "post <url> failed"
        );
    }
}

async fn revocation_batch(
    pool: &sqlx::PgPool,
    chain: i64,
) -> sqlx::Result<Vec<sqlx::postgres::PgRow>> {
    let mut sweep = crate::worker_progress::Sweep::begin(pool, "credit_revocations", chain).await?;
    let mut rows = Vec::new();
    for _ in 0..2 {
        if sweep.key_position == sweep.key_ceiling {
            sweep.key_position = vec![String::new()];
            sweep.started_at = sqlx::query_scalar("SELECT timezone('UTC', clock_timestamp())")
                .fetch_one(&mut *sweep.tx)
                .await?;
            let upper: Option<String> = sqlx::query_scalar("SELECT max(credit_hash) FROM credits.revocations WHERE status IN ('pending', 'sent') AND chain_id = $1 AND attempts < $2 AND created_at <= $3")
                .bind(chain).bind(REVOCATION_MAX_ATTEMPTS).bind(sweep.started_at).fetch_one(&mut *sweep.tx).await?;
            sweep.key_ceiling = vec![upper.unwrap_or_default()];
        }
        rows = sqlx::query("SELECT credit_hash, contract, status, tx_hash, signed_tx, attempts FROM credits.revocations WHERE status IN ('pending', 'sent') AND chain_id = $1 AND attempts < $2 AND credit_hash > $3 AND credit_hash <= $4 AND created_at <= $6 ORDER BY credit_hash LIMIT $5")
            .bind(chain).bind(REVOCATION_MAX_ATTEMPTS).bind(&sweep.key_position[0]).bind(&sweep.key_ceiling[0]).bind(REVOCATIONS_PER_PASS).bind(sweep.started_at)
            .fetch_all(&mut *sweep.tx).await?;
        if let Some(last) = rows.last() {
            sweep.key_position = vec![last.get("credit_hash")];
            break;
        }
        sweep.key_position = sweep.key_ceiling.clone();
    }
    sweep.commit().await?;
    Ok(rows)
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[tokio::test]
    async fn revocation_sweep_reaches_ready_tail_and_resumes_after_restart() {
        let Some(db) = crate::test_db::OwnDatabase::create("revocation_sweep").await else {
            return;
        };
        sqlx::query("INSERT INTO credits.revocations (credit_hash, authorization_id, chain_id, contract, reason, status, tx_hash) SELECT '0x' || lpad(to_hex(n * 100), 64, '0'), n::text, 137, '0x0000000000000000000000000000000000000001', 'test', 'sent', CASE WHEN n = 21 THEN 'ready' ELSE 'pending' END FROM generate_series(1, 21) n").execute(&db.pool).await.unwrap();
        let first = revocation_batch(&db.pool, 137).await.unwrap();
        assert_eq!(first.len(), 20);
        assert!(
            first
                .iter()
                .all(|r| r.get::<String, _>("tx_hash") == "pending")
        );
        assert!(revocation_batch(&db.pool, 1).await.unwrap().is_empty());
        sqlx::query("INSERT INTO credits.revocations (credit_hash, authorization_id, chain_id, contract, reason) VALUES ('0x' || lpad(to_hex(2050), 64, '0'), 'new', 137, '0x0000000000000000000000000000000000000001', 'new')").execute(&db.pool).await.unwrap();
        let next = revocation_batch(&db.pool, 137).await.unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].get::<String, _>("tx_hash"), "ready");
        let retry = revocation_batch(&db.pool, 137).await.unwrap();
        assert_eq!(
            retry[0].get::<String, _>("credit_hash"),
            first[0].get::<String, _>("credit_hash")
        );
        db.drop().await;
    }
}
