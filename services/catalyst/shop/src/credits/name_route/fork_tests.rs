//! A NAME route as this node builds and signs it, spent through dcl-one's
//! CreditsManager on an anvil fork of Polygon.
//!
//! The fork holds the manager as deployed. On it, the test:
//! - deploys the NAME executor from its pinned source
//!   (`tests/fixtures/shop/across-name-route/executor.json`, the code of the
//!   executor already verified on Polygon), wired to the manager, MANA and
//!   Across's periphery, with the fee cap and MANA/USD feed of that executor;
//! - gives a test account the manager's admin role by a storage write (the
//!   test names no deployed admin), and with it allows the executor's
//!   `execute` and grants one test key the credits signer role and another
//!   the external call signer role;
//! - replaces the periphery's code with a stub that pulls the MANA approved
//!   to it, since Across's recorded quote cannot fill on a fork. What this
//!   tests is the node's signature, its hash and the MANA each contract
//!   moves, not Across.
//!
//! Then it checks that:
//! - the node's gate refuses the executor before the grant and the role, and
//!   opens after;
//! - `useCredits` with the node's route and credit succeeds: the manager
//!   recovers the node's co-signer from its own hash of the call;
//! - the manager pays exactly the NAME price, and the credit's spent value
//!   records it;
//! - the executor pays only the fee it approved, and the periphery receives
//!   the price and that fee;
//! - the route used again, with a fresh credit, reverts
//!   `UsedCustomExternalCall` with the node's call hash.
//!
//! Runs when `NAME_ROUTE_FORK_RPC_URL` names a Polygon RPC and anvil is on
//! PATH (or `ANVIL_BIN`); otherwise it says so and passes.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use alloy::signers::local::PrivateKeySigner;
use alloy_primitives::{Address, B256, U256, address, keccak256, uint};
use alloy_sol_types::{SolCall, SolError, SolValue, sol};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::across::{Quote, QuoteRequest, Quotes};
use super::route::{self, NAME_PRICE_WEI, POLYGON_TO_ETHEREUM, Pins, Terms};
use super::route_tests::rebound;
use super::{NameRoutes, answer, signed_call};
use crate::credits::digest::{CreditIdentity, TreasuryWallet, parse_bytes32};
use crate::credits::settlement::{ChainGate, IssuanceGate};
use crate::evm::chain::ChainComponent;
use crate::http::Outbound;
use crate::policy_entry::{DCL_ONE_POLYGON_MANAGER, credits_abi};

const FIXTURE: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/services/catalyst/tests/fixtures/shop/across-name-route/executor.json"
));
/// The executor deployed on Polygon from the same source (the registry's
/// `RegisterNameCrossChainExecutor_ACROSS`): the new one copies its fee cap
/// and MANA/USD feed.
const DEPLOYED_EXECUTOR: Address = address!("0xc9a9c416fbfd424d09e3f905142799abb10c2fa7");
const NAME: &str = "dcloneforktest";
const RECOVERY: Address = address!("0x00000000000000000000000000000000000000ee");
/// The MANA/USD feed's rate when the recorded quote was made (`route_tests`):
/// the floor its deposit clears.
const RATE_AT_QUOTE: U256 = uint!(4974284_U256);
const MANA_WEI: U256 = uint!(1_000_000_000_000_000_000_U256);

sol! {
    function grantRole(bytes32 role, address account);
    function hasRole(bytes32 role, address account) returns (bool);
    function allowCustomExternalCall(address target, bytes4 selector, bool allowed);
    function balanceOf(address owner) returns (uint256);
    function spentValue(bytes32 creditHash) returns (uint256);
    function executor() returns (address);
    function maxUSDFee() returns (uint256);
    function manaUSDAggregator() returns (address);
    function manaUSDAggregatorTolerance() returns (uint256);
    error UsedCustomExternalCall(bytes32 customExternalCallHash);
}

fn anvil_bin() -> Option<String> {
    if let Ok(bin) = std::env::var("ANVIL_BIN") {
        return Some(bin);
    }
    Command::new("anvil")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
        .then(|| "anvil".to_string())
}

struct Anvil {
    child: std::process::Child,
    url: String,
    http: reqwest::Client,
}

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Anvil {
    /// A fork of `fork_url` at its head, every account unlocked.
    async fn fork(bin: &str, fork_url: &str) -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let child = Command::new(bin)
            .args(["--fork-url", fork_url, "--auto-impersonate", "--silent"])
            .args(["--port", &port.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("anvil starts");
        let anvil = Self {
            child,
            url: format!("http://127.0.0.1:{port}"),
            http: reqwest::Client::new(),
        };
        for _ in 0..200 {
            if anvil.try_rpc("eth_chainId", json!([])).await.is_ok() {
                return anvil;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("anvil did not answer on {}", anvil.url);
    }

    async fn try_rpc(&self, method: &str, params: Value) -> Result<Value, Value> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let answer: Value = self
            .http
            .post(&self.url)
            .json(&body)
            .send()
            .await
            .map_err(|e| json!(e.to_string()))?
            .json()
            .await
            .map_err(|e| json!(e.to_string()))?;
        match answer.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(answer["result"].clone()),
        }
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        self.try_rpc(method, params)
            .await
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    /// Sends `data` from `from` (impersonated) and returns the receipt. Each
    /// block is one second after the last, not wall-clock time: the executor
    /// reads a MANA/USD feed it holds stale after 54 seconds, and the fork's
    /// own reads of Polygon take longer than that.
    async fn send(&self, from: Address, to: Option<Address>, data: &[u8]) -> Value {
        let next = self.block_timestamp().await + 1;
        self.rpc("evm_setNextBlockTimestamp", json!([next])).await;
        let mut tx =
            json!({"from": from, "data": format!("0x{}", hex::encode(data)), "gas": "0x989680"});
        if let Some(to) = to {
            tx["to"] = json!(to);
        }
        let hash = self.rpc("eth_sendTransaction", json!([tx])).await;
        // anvil mines on its own task: the receipt follows the hash.
        for _ in 0..100 {
            let receipt = self.rpc("eth_getTransactionReceipt", json!([hash])).await;
            if !receipt.is_null() {
                return receipt;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no receipt for {hash}");
    }

    async fn send_ok(&self, from: Address, to: Address, data: &[u8], what: &str) {
        let receipt = self.send(from, Some(to), data).await;
        assert_eq!(receipt["status"], "0x1", "{what} reverted: {receipt}");
    }

    async fn call(&self, from: Address, to: Address, data: &[u8]) -> Result<Vec<u8>, Value> {
        let tx = json!({"from": from, "to": to, "data": format!("0x{}", hex::encode(data))});
        let out = self.try_rpc("eth_call", json!([tx, "latest"])).await?;
        Ok(hex::decode(out.as_str().unwrap().trim_start_matches("0x")).unwrap())
    }

    async fn read(&self, to: Address, data: &[u8]) -> Vec<u8> {
        self.call(Address::ZERO, to, data)
            .await
            .unwrap_or_else(|e| panic!("eth_call to {to}: {e}"))
    }

    async fn word(&self, to: Address, data: &[u8]) -> U256 {
        U256::from_be_slice(&self.read(to, data).await[..32])
    }

    async fn address(&self, to: Address, data: &[u8]) -> Address {
        Address::from_slice(&self.read(to, data).await[12..32])
    }

    async fn storage(&self, contract: Address, slot: B256) -> B256 {
        let value = self
            .rpc("eth_getStorageAt", json!([contract, slot, "latest"]))
            .await;
        parse_bytes32(value.as_str().unwrap()).unwrap()
    }

    async fn set_storage(&self, contract: Address, slot: B256, value: B256) {
        self.rpc("anvil_setStorageAt", json!([contract, slot, value]))
            .await;
    }

    /// Writes `value` at the entry `key(slot)` of a mapping declared at
    /// `slot`, for the first slot under 64 where `holds` then reads true; the
    /// other tries are put back.
    async fn write_mapping(
        &self,
        contract: Address,
        key: impl Fn(U256) -> B256,
        value: B256,
        holds: impl AsyncFn(&Self) -> bool,
    ) {
        for slot in 0..64u64 {
            let entry = key(U256::from(slot));
            let before = self.storage(contract, entry).await;
            self.set_storage(contract, entry, value).await;
            if holds(self).await {
                return;
            }
            self.set_storage(contract, entry, before).await;
        }
        panic!("no mapping slot of {contract} under 64 takes the write");
    }

    async fn block_timestamp(&self) -> u64 {
        let block = self
            .rpc("eth_getBlockByNumber", json!(["latest", false]))
            .await;
        u64::from_str_radix(
            block["timestamp"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
            16,
        )
        .unwrap()
    }
}

fn word(value: impl Into<U256>) -> B256 {
    B256::from(value.into())
}

fn account_word(account: Address) -> B256 {
    B256::left_padding_from(account.as_slice())
}

/// `keccak256(key ‖ slot)`: a mapping entry's storage slot.
fn entry(key: B256, slot: U256) -> B256 {
    keccak256([key.as_slice(), word(slot).as_slice()].concat())
}

/// An `AccessControl` role's member entry: `_roles[role].hasRole[account]`.
fn role_entry(role: B256, account: Address, slot: U256) -> B256 {
    entry(
        account_word(account),
        U256::from_be_bytes(entry(role, slot).0),
    )
}

struct NoQuotes;

#[async_trait]
impl Quotes for NoQuotes {
    async fn swap_approval(&self, _: &Pins, _: &QuoteRequest) -> Result<Quote, String> {
        Err("the fork test builds its route from the recorded quote".into())
    }
}

/// A throwaway key, as hex, and its address.
fn key() -> (String, Address) {
    let key = PrivateKeySigner::random();
    (hex::encode(key.to_bytes()), key.address())
}

fn wallet(key: &str) -> TreasuryWallet {
    TreasuryWallet::from_hex(key).unwrap()
}

fn use_credits(
    credit: &CreditIdentity,
    credit_signature: &str,
    answer: &Value,
    max_credited: U256,
) -> Vec<u8> {
    let call = &answer["externalCall"];
    let bytes =
        |field: &str| hex::decode(call[field].as_str().unwrap().trim_start_matches("0x")).unwrap();
    let signature = |hex_text: &str| hex::decode(hex_text.trim_start_matches("0x")).unwrap();
    credits_abi::useCreditsCall {
        _args: credits_abi::UseCreditsArgs {
            credits: vec![credits_abi::Credit {
                value: credit.value,
                expiresAt: U256::from(credit.expires_at),
                salt: credit.salt,
            }],
            creditsSignatures: vec![signature(credit_signature).into()],
            externalCall: credits_abi::ExternalCall {
                target: call["target"].as_str().unwrap().parse().unwrap(),
                selector: bytes("selector").as_slice().try_into().unwrap(),
                data: bytes("data").into(),
                expiresAt: U256::from(call["expiresAt"].as_u64().unwrap()),
                salt: parse_bytes32(call["salt"].as_str().unwrap()).unwrap(),
            },
            customExternalCallSignature: signature(
                answer["customExternalCallSignature"].as_str().unwrap(),
            )
            .into(),
            maxUncreditedValue: U256::ZERO,
            maxCreditedValue: max_credited,
        },
    }
    .abi_encode()
}

#[tokio::test]
async fn the_managers_fork_spends_a_name_credit_through_the_route_this_node_signs_once() {
    let Ok(fork_url) = std::env::var("NAME_ROUTE_FORK_RPC_URL") else {
        eprintln!("skipped: NAME_ROUTE_FORK_RPC_URL names no Polygon RPC to fork");
        return;
    };
    let Some(bin) = anvil_bin() else {
        eprintln!("skipped: no anvil on PATH or in ANVIL_BIN");
        return;
    };
    let anvil = Anvil::fork(&bin, &fork_url).await;
    assert_eq!(
        anvil.rpc("eth_chainId", json!([])).await,
        "0x89",
        "a fork of Polygon"
    );

    let pins = &POLYGON_TO_ETHEREUM;
    let manager = DCL_ONE_POLYGON_MANAGER;
    let mana = pins.swap_token;
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let admin = address!("0x000000000000000000000000000000000000a11c");
    let buyer = PrivateKeySigner::random().address();
    let (credits_key, credits_signer_address) = key();
    let (co_signer_key, co_signer_address) = key();
    let credits_signer = wallet(&credits_key);
    for account in [admin, buyer] {
        anvil
            .rpc("anvil_setBalance", json!([account, "0x56bc75e2d63100000"]))
            .await;
    }

    // The executor, from its pinned source, configured as the deployed one.
    let fee_cap = anvil
        .word(DEPLOYED_EXECUTOR, &maxUSDFeeCall {}.abi_encode())
        .await;
    let feed = anvil
        .address(DEPLOYED_EXECUTOR, &manaUSDAggregatorCall {}.abi_encode())
        .await;
    let tolerance = anvil
        .word(
            DEPLOYED_EXECUTOR,
            &manaUSDAggregatorToleranceCall {}.abi_encode(),
        )
        .await;
    let creation = fixture["executor"]["bytecode"].as_str().unwrap();
    let mut deploy = hex::decode(creation.trim_start_matches("0x")).unwrap();
    deploy.extend(
        (
            admin,
            manager,
            mana,
            pins.periphery,
            fee_cap,
            feed,
            tolerance,
        )
            .abi_encode_params(),
    );
    let receipt = anvil.send(admin, None, &deploy).await;
    assert_eq!(receipt["status"], "0x1", "the executor deploys: {receipt}");
    let executor: Address = receipt["contractAddress"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        anvil.address(executor, &executorCall {}.abi_encode()).await,
        pins.periphery
    );

    // The node's gate, before the manager knows the executor or the co-signer.
    let chain = Arc::new(ChainComponent::new(
        Outbound::for_tests(),
        &anvil.url,
        Duration::from_secs(30),
    ));
    let refused = ChainGate::new(chain.clone(), 137)
        .check_name_route(manager, co_signer_address, executor, pins.periphery)
        .await;
    assert!(
        refused.is_err(),
        "the gate refuses an executor the manager does not allow"
    );

    // The manager's admin role for the test account, then its grants.
    let admin_role = B256::ZERO;
    anvil
        .write_mapping(
            manager,
            |slot| role_entry(admin_role, admin, slot),
            word(U256::from(1u8)),
            async |anvil: &Anvil| {
                anvil
                    .word(
                        manager,
                        &hasRoleCall {
                            role: admin_role,
                            account: admin,
                        }
                        .abi_encode(),
                    )
                    .await
                    == U256::from(1u8)
            },
        )
        .await;
    let allow = allowCustomExternalCallCall {
        target: executor,
        selector: crate::policy_entry::EXECUTOR_EXECUTE_SELECTOR.into(),
        allowed: true,
    };
    anvil
        .send_ok(
            admin,
            manager,
            &allow.abi_encode(),
            "allowCustomExternalCall",
        )
        .await;
    for (role, account) in [
        (keccak256("CREDITS_SIGNER_ROLE"), credits_signer_address),
        (keccak256("EXTERNAL_CALL_SIGNER_ROLE"), co_signer_address),
    ] {
        anvil
            .send_ok(
                admin,
                manager,
                &grantRoleCall { role, account }.abi_encode(),
                "grantRole",
            )
            .await;
    }
    let gate = ChainGate::new(chain.clone(), 137);
    assert_eq!(gate.check(manager, credits_signer_address).await, Ok(()));
    assert_eq!(
        gate.check_name_route(manager, co_signer_address, executor, pins.periphery)
            .await,
        Ok(()),
        "the gate opens once the manager allows the executor and the co-signer holds its role"
    );

    // MANA where it is spent: the manager's for the price, the executor's float for the fee.
    let balance = async |of: Address| {
        anvil
            .word(mana, &balanceOfCall { owner: of }.abi_encode())
            .await
    };
    for (holder, amount) in [
        (manager, MANA_WEI * U256::from(1_000u16)),
        (executor, MANA_WEI * U256::from(50u8)),
    ] {
        let wanted = word(amount);
        anvil
            .write_mapping(
                mana,
                |slot| entry(account_word(holder), slot),
                wanted,
                async |anvil: &Anvil| {
                    anvil
                        .word(mana, &balanceOfCall { owner: holder }.abi_encode())
                        .await
                        == amount
                },
            )
            .await;
    }
    let stub = fixture["peripheryStub"]["runtime"].as_str().unwrap();
    anvil
        .rpc("anvil_setCode", json!([pins.periphery, stub]))
        .await;

    // The route as `issue` builds and signs it, over Across's recorded quote made out to this executor.
    let now = anvil.block_timestamp().await;
    let expires_at = now + super::ROUTE_TTL_SECS;
    let fill_deadline = u32::try_from(expires_at + 3_600).unwrap();
    let quote = Quote {
        id: "recorded".into(),
        to: pins.periphery,
        chain_id: pins.origin_chain_id,
        data: rebound(executor, RECOVERY, NAME, buyer, fill_deadline, |_| {}),
        expires_at: Some(expires_at),
        expected_fill_time: 2,
    };
    let routes = NameRoutes {
        pins: *pins,
        chain_id: 137,
        manager,
        executor,
        recovery: RECOVERY,
        tag: route::integrator_tag([0xdc, 0x1d]),
        max_overhead_wei: MANA_WEI * U256::from(40u8),
        rate_tolerance_bps: 1_000,
        credits_signer: wallet(&credits_key),
        co_signer: wallet(&co_signer_key),
        quotes: Arc::new(NoQuotes),
    };
    let terms = Terms {
        executor,
        recovery: RECOVERY,
        name: NAME.to_string(),
        beneficiary: buyer,
        max_overhead_wei: routes.max_overhead_wei,
        min_output_amount: route::min_output_amount(RATE_AT_QUOTE, 8, 6, 1_000).unwrap(),
        expires_at,
        tag: routes.tag,
    };
    let checked = route::check(&routes.pins, &terms, quote.to, quote.chain_id, &quote.data)
        .expect("the recorded route passes the node's checks");
    let mut random = [0u8; 16];
    random.copy_from_slice(&keccak256(now.to_be_bytes())[..16]);
    let call = signed_call(
        &routes,
        buyer,
        NAME,
        &quote,
        checked.fee_buffer_wei,
        expires_at,
        random,
    );
    let signature = routes.co_signer.sign_external_call(&call).unwrap();
    let answered = answer(&routes, &call, &signature, &quote);

    // A NAME credit worth the price, signed by the node's credits signer.
    let credit = |salt: u8| CreditIdentity {
        sender: buyer,
        chain_id: 137,
        manager,
        value: NAME_PRICE_WEI,
        expires_at: now + 3_600,
        salt: B256::repeat_byte(salt),
    };
    let first = credit(1);
    let sent = use_credits(
        &first,
        &credits_signer.sign_credit(&first).unwrap(),
        &answered,
        NAME_PRICE_WEI,
    );

    let before = (
        balance(manager).await,
        balance(executor).await,
        balance(pins.periphery).await,
    );
    let receipt = anvil.send(buyer, Some(manager), &sent).await;
    assert_eq!(
        receipt["status"], "0x1",
        "useCredits with the node's route reverted: {receipt}"
    );
    let after = (
        balance(manager).await,
        balance(executor).await,
        balance(pins.periphery).await,
    );

    assert_eq!(
        before.0 - after.0,
        NAME_PRICE_WEI,
        "the manager pays exactly the NAME price"
    );
    assert_eq!(
        anvil
            .word(
                manager,
                &spentValueCall {
                    creditHash: first.credit_hash()
                }
                .abi_encode()
            )
            .await,
        NAME_PRICE_WEI,
        "the credit records the price as spent"
    );
    assert_eq!(
        before.1 - after.1,
        checked.fee_buffer_wei,
        "the executor pays only the fee it approved"
    );
    assert_eq!(
        after.2 - before.2,
        NAME_PRICE_WEI + checked.fee_buffer_wei,
        "the periphery receives the price and the fee"
    );

    eprintln!(
        "fork of Polygon at block {}: the manager paid {} wei, the executor {} wei (its fee buffer), the periphery received {} wei",
        anvil.rpc("eth_blockNumber", json!([])).await,
        before.0 - after.0,
        before.1 - after.1,
        after.2 - before.2,
    );

    // The same route again, with a fresh credit: the manager has used the node's call hash.
    let second = credit(2);
    let again = use_credits(
        &second,
        &credits_signer.sign_credit(&second).unwrap(),
        &answered,
        NAME_PRICE_WEI,
    );
    let reverted = anvil.call(buyer, manager, &again).await.unwrap_err();
    let data = reverted["data"].as_str().unwrap_or_default();
    assert_eq!(
        data,
        format!(
            "0x{}",
            hex::encode(
                UsedCustomExternalCall {
                    customExternalCallHash: call.hash()
                }
                .abi_encode()
            )
        ),
        "a route is spent once, under the node's hash: {reverted}"
    );
}
