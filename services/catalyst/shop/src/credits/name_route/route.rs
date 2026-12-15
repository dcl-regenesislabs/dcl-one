//! The checks a route passes before the node signs it, on the bytes that
//! execute: Across's `swapTx` is decoded against the ABI of the allowed
//! `SpokePoolPeriphery` (`swapAndBridge`, the one function it may call) and its
//! deposit message against the `MulticallHandler`'s `Instructions`, each
//! re-encoded and compared byte for byte, so a field cannot hide in trailing
//! data or an aliased offset. Any failure refuses the route; a change on
//! Across's side makes routes unavailable, never unsafe.
//!
//! What the checks bound:
//!
//! - **Origin (Polygon).** The executor approves the periphery for the NAME
//!   price plus the fee buffer it signs, and the periphery reverts unless the
//!   swap returns `minExpectedInputTokenAmount`. That amount must cover the
//!   deposit's `outputAmount`, and `outputAmount` must be worth the NAME price
//!   at this node's MANA/USD rate, less a tolerance. So a dishonest response
//!   cannot deposit dust and keep the rest: either the whole `useCredits`
//!   reverts and no credit is spent, or the deposit carries the NAME's value,
//!   less at most the rate tolerance.
//! - **Destination (Ethereum).** The handler runs the calls atomically and
//!   sends the fill token to `fallbackRecipient` when one reverts. Our three
//!   calls (`approve`, `register`, the balance sweep to our recovery address)
//!   appear exactly once, in order, with every argument pinned; calls before
//!   them can only make `register` revert, and calls after them find no MANA.
//!
//! What a dishonest response can still cost is the fee buffer plus the rate
//! tolerance, DCL's money, never the buyer's NAME price.

use alloy_primitives::{Address, B256, Bytes, U256, address, uint};
use alloy_sol_types::{SolCall, SolValue, sol};

sol! {
    /// `SpokePoolPeripheryInterface.Fees`.
    struct Fees {
        uint256 amount;
        address recipient;
    }

    /// `SpokePoolPeripheryInterface.BaseDepositData`.
    struct BaseDepositData {
        address inputToken;
        bytes32 outputToken;
        uint256 outputAmount;
        address depositor;
        bytes32 recipient;
        uint256 destinationChainId;
        bytes32 exclusiveRelayer;
        uint32 quoteTimestamp;
        uint32 fillDeadline;
        uint32 exclusivityParameter;
        bytes message;
    }

    /// `SpokePoolPeripheryInterface.SwapAndDepositData`.
    struct SwapAndDepositData {
        Fees submissionFees;
        BaseDepositData depositData;
        address swapToken;
        address exchange;
        uint8 transferType;
        uint256 swapTokenAmount;
        uint256 minExpectedInputTokenAmount;
        bytes routerCalldata;
        bool enableProportionalAdjustment;
        address spokePool;
        uint256 nonce;
    }

    /// `SpokePoolPeriphery.swapAndBridge`.
    function swapAndBridge(SwapAndDepositData swapAndDepositData) external payable;

    /// `MulticallHandler.Call`.
    #[derive(Debug, PartialEq, Eq)]
    struct HandlerCall {
        address target;
        bytes callData;
        uint256 value;
    }

    /// `MulticallHandler.Instructions`, the deposit message.
    struct Instructions {
        HandlerCall[] calls;
        address fallbackRecipient;
    }

    /// `MulticallHandler.Replacement`.
    struct Replacement {
        address token;
        uint256 offset;
    }

    /// `MulticallHandler.makeCallWithBalance`.
    function makeCallWithBalance(address target, bytes callData, uint256 value, Replacement[] replacement) external;

    function approve(address spender, uint256 value) external returns (bool);
    function transfer(address to, uint256 value) external returns (bool);

    /// `DCLControllerV2.register`.
    function register(string _name, address _beneficiary) external;

    /// `RegisterNameCrossChainExecutor.ExternalCall`.
    struct ExecutorCall {
        address target;
        bytes data;
        bytes extra;
    }

    /// `RegisterNameCrossChainExecutor.execute`.
    function execute(ExecutorCall _args) external;
}

/// The NAME price `DCLControllerV2` charges and the executor pulls from the
/// manager (`NAME_PRICE`): 100 MANA.
pub const NAME_PRICE_WEI: U256 = uint!(100_000_000_000_000_000_000_U256);

/// The smallest fee buffer the node signs (upstream's `minBuf`).
pub const MIN_FEE_BUFFER_WEI: U256 = uint!(2_000_000_000_000_000_000_U256);

/// The byte offset of `transfer`'s amount in its calldata (selector, then the
/// address word), where the handler writes its MANA balance.
pub const TRANSFER_AMOUNT_OFFSET: u64 = 36;

/// The contracts one Across route touches, pinned: the periphery the executor
/// calls, the deposit's tokens, spoke pool and destination handler, and the
/// NAME contracts on Ethereum. A rotation on Across's side is a code change,
/// reviewed with the decoder it may need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pins {
    pub origin_chain_id: u64,
    /// `SpokePoolPeriphery` on the origin chain, the only `swapTx.to`.
    pub periphery: Address,
    /// The origin `SpokePool` the periphery deposits into.
    pub spoke_pool: Address,
    /// The token the executor holds and swaps: MANA on Polygon.
    pub swap_token: Address,
    /// The token bridged: USDC on Polygon.
    pub input_token: Address,
    pub destination_chain_id: u64,
    /// The token delivered on Ethereum: USDC.
    pub output_token: Address,
    pub output_token_decimals: u8,
    /// Across's `MulticallHandler` on Ethereum, the deposit's recipient.
    pub handler: Address,
    /// MANA on Ethereum.
    pub ethereum_mana: Address,
    /// `DCLControllerV2` on Ethereum.
    pub controller: Address,
}

/// Polygon → Ethereum, as Across answered `/swap/approval` on 2026-12-12
/// (`services/catalyst/tests/fixtures/shop/across-name-route/`), each address a
/// Sourcify match on its chain.
pub const POLYGON_TO_ETHEREUM: Pins = Pins {
    origin_chain_id: 137,
    periphery: address!("0x97ccdbea4632140639ad5ea9b944aa034eb15fd4"),
    spoke_pool: address!("0x9295ee1d8c5b022be115a2ad3c30c72e34e7f096"),
    swap_token: address!("0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4"),
    input_token: address!("0x3c499c542cef5e3811e1192ce70d8cc03d5c3359"),
    destination_chain_id: 1,
    output_token: address!("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"),
    output_token_decimals: 6,
    handler: address!("0x0f7ae28de1c8532170ad4ee566b5801485c13a0e"),
    ethereum_mana: address!("0x0f5d2fb29fb7d3cfee444a200298f468908cc942"),
    controller: address!("0xbe92b49aee993adea3a002adcda189a2b7dec56c"),
};

/// Across's attribution tag on `swapTx.data`: its delimiter `0x1dc0de`, the
/// request's 2-byte `integratorId`, then `0x73c0de`. Past the ABI-encoded
/// arguments, so the periphery never reads it.
pub fn integrator_tag(integrator_id: [u8; 2]) -> [u8; 8] {
    [
        0x1d,
        0xc0,
        0xde,
        integrator_id[0],
        integrator_id[1],
        0x73,
        0xc0,
        0xde,
    ]
}

/// What one route must deliver, from this node's configuration and request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terms {
    /// Our `RegisterNameCrossChainExecutor`, the deposit's depositor.
    pub executor: Address,
    /// Where leftovers and a failed registration's value go on Ethereum.
    pub recovery: Address,
    /// The NAME, exactly as `register` receives it.
    pub name: String,
    pub beneficiary: Address,
    /// The most MANA over the NAME price a route may take from the executor.
    pub max_overhead_wei: U256,
    /// The least `outputAmount`, in output-token units.
    pub min_output_amount: U256,
    /// The route's `expiresAt`: the deposit must still be fillable then.
    pub expires_at: u64,
    /// The only bytes `swapTx.data` may carry past the call: [`integrator_tag`].
    pub tag: [u8; 8],
}

/// What the checks read off a route that passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// MANA over the NAME price the periphery pulls from the executor.
    pub overhead_wei: U256,
    /// The fee the node signs in `extra`: the executor approves the periphery
    /// for the NAME price plus this.
    pub fee_buffer_wei: U256,
    pub output_amount: U256,
}

/// Why a route is refused. [`Refusal::CostTooHigh`] is the network's price,
/// every other is the response's shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    CostTooHigh { overhead_wei: U256 },
    Shape(&'static str),
}

fn shape<T>(why: &'static str) -> Result<T, Refusal> {
    Err(Refusal::Shape(why))
}

fn word(address: Address) -> B256 {
    B256::left_padding_from(address.as_slice())
}

/// `approve(controller, NAME price)` on Ethereum MANA.
pub fn approve_call(pins: &Pins) -> HandlerCall {
    HandlerCall {
        target: pins.ethereum_mana,
        callData: approveCall {
            spender: pins.controller,
            value: NAME_PRICE_WEI,
        }
        .abi_encode()
        .into(),
        value: U256::ZERO,
    }
}

/// `register(name, beneficiary)`'s calldata, selector included.
pub fn register_calldata(name: &str, beneficiary: Address) -> Vec<u8> {
    registerCall {
        _name: name.to_string(),
        _beneficiary: beneficiary,
    }
    .abi_encode()
}

/// `register(name, beneficiary)` on the controller.
pub fn register_call(pins: &Pins, name: &str, beneficiary: Address) -> HandlerCall {
    HandlerCall {
        target: pins.controller,
        callData: register_calldata(name, beneficiary).into(),
        value: U256::ZERO,
    }
}

/// The handler's `makeCallWithBalance(MANA, transfer(recovery, 0), 0, [(MANA, 36)])`:
/// every MANA the handler holds, to `recovery`.
pub fn sweep_call(pins: &Pins, recovery: Address) -> HandlerCall {
    HandlerCall {
        target: pins.handler,
        callData: makeCallWithBalanceCall {
            target: pins.ethereum_mana,
            callData: transferCall {
                to: recovery,
                value: U256::ZERO,
            }
            .abi_encode()
            .into(),
            value: U256::ZERO,
            replacement: vec![Replacement {
                token: pins.ethereum_mana,
                offset: U256::from(TRANSFER_AMOUNT_OFFSET),
            }],
        }
        .abi_encode()
        .into(),
        value: U256::ZERO,
    }
}

/// The executor's fee buffer for an overhead (upstream's `computeSourceBuffer`):
/// the overhead plus 10%, at most the cap, at least [`MIN_FEE_BUFFER_WEI`].
pub fn fee_buffer(overhead_wei: U256, max_overhead_wei: U256) -> U256 {
    let with_margin = overhead_wei * U256::from(11_000u32) / U256::from(10_000u32);
    with_margin.min(max_overhead_wei).max(MIN_FEE_BUFFER_WEI)
}

/// The least `outputAmount` a route may deposit: the NAME price at `rate`
/// (USD per MANA at `rate_decimals`), in units of a USD token with
/// `token_decimals`, less `tolerance_bps`.
pub fn min_output_amount(
    rate: U256,
    rate_decimals: u8,
    token_decimals: u8,
    tolerance_bps: u32,
) -> Option<U256> {
    let tolerance_bps = U256::from(tolerance_bps);
    let whole = U256::from(10_000u32);
    if tolerance_bps >= whole {
        return None;
    }
    // price_wei / 1e18 MANA × rate / 10^rate_decimals USD × 10^token_decimals units.
    let numerator = NAME_PRICE_WEI
        .checked_mul(rate)?
        .checked_mul(U256::from(10u8).checked_pow(U256::from(token_decimals))?)?;
    let denominator = U256::from(10u8).checked_pow(U256::from(18u32 + u32::from(rate_decimals)))?;
    Some(numerator / denominator * (whole - tolerance_bps) / whole)
}

/// Every check, on the response's `swapTx` (`to`, `chainId`, `data`).
pub fn check(
    pins: &Pins,
    terms: &Terms,
    to: Address,
    chain_id: u64,
    data: &[u8],
) -> Result<Checked, Refusal> {
    if chain_id != pins.origin_chain_id {
        return shape("the route's transaction is for another chain");
    }
    if to != pins.periphery {
        return shape("the route calls a contract other than the allowed periphery");
    }
    let Ok(call) = swapAndBridgeCall::abi_decode(data) else {
        return shape("the route's call does not decode as swapAndBridge");
    };
    let canonical = call.abi_encode();
    let suffix = data.strip_prefix(canonical.as_slice());
    if suffix != Some(&[][..]) && suffix != Some(&terms.tag[..]) {
        return shape("the route's call is not canonically encoded");
    }
    let swap = &call.swapAndDepositData;
    let deposit = &swap.depositData;

    // The deposit.
    if swap.submissionFees.amount != U256::ZERO {
        return shape("the route pays a submission fee");
    }
    if deposit.inputToken != pins.input_token
        || deposit.outputToken != word(pins.output_token)
        || swap.swapToken != pins.swap_token
    {
        return shape("the route bridges other tokens");
    }
    if deposit.depositor != terms.executor {
        return shape("the route's depositor is not the executor");
    }
    if deposit.recipient != word(pins.handler) {
        return shape("the route's deposit goes to another recipient than the handler");
    }
    if deposit.destinationChainId != U256::from(pins.destination_chain_id) {
        return shape("the route's deposit goes to another chain");
    }
    if swap.spokePool != pins.spoke_pool {
        return shape("the route deposits into another spoke pool");
    }
    if swap.nonce != U256::ZERO {
        return shape("the route's deposit carries a nonce");
    }

    // The amounts.
    if swap.swapTokenAmount < NAME_PRICE_WEI {
        return shape("the route swaps less MANA than the NAME price");
    }
    let overhead_wei = swap.swapTokenAmount - NAME_PRICE_WEI;
    if overhead_wei > terms.max_overhead_wei {
        return Err(Refusal::CostTooHigh { overhead_wei });
    }
    let fee_buffer_wei = fee_buffer(overhead_wei, terms.max_overhead_wei);
    if swap.swapTokenAmount > NAME_PRICE_WEI + fee_buffer_wei {
        return shape("the route swaps more MANA than the executor approves");
    }
    if swap.minExpectedInputTokenAmount < deposit.outputAmount {
        return shape("the route's swap may return less than its deposit delivers");
    }
    if deposit.outputAmount < terms.min_output_amount {
        return shape("the route's deposit is worth less than the NAME price");
    }
    if u64::from(deposit.fillDeadline) < terms.expires_at {
        return shape("the route's deposit can no longer be filled when the route expires");
    }

    // The message.
    let Ok(instructions) = Instructions::abi_decode(&deposit.message) else {
        return shape("the deposit message does not decode as the handler's instructions");
    };
    if instructions.abi_encode() != deposit.message.as_ref() {
        return shape("the deposit message is not canonically encoded");
    }
    if terms.recovery == Address::ZERO || instructions.fallbackRecipient != terms.recovery {
        return shape("the deposit's fallback recipient is not the recovery address");
    }
    if instructions.calls.iter().any(|c| c.value != U256::ZERO) {
        return shape("a call in the deposit message carries value");
    }
    let ours = [
        approve_call(pins),
        register_call(pins, &terms.name, terms.beneficiary),
        sweep_call(pins, terms.recovery),
    ];
    for call in &ours {
        if instructions.calls.iter().filter(|c| *c == call).count() != 1 {
            return shape("the deposit message does not hold the registration exactly once");
        }
    }
    let Some(at) = instructions.calls.iter().position(|c| *c == ours[0]) else {
        return shape("the deposit message does not hold the registration exactly once");
    };
    if instructions.calls.get(at..at + ours.len()) != Some(&ours[..]) {
        return shape("the registration's calls are not contiguous and in order");
    }

    // The sanity guard, independent of the decoding above.
    let register = register_calldata(&terms.name, terms.beneficiary);
    if occurrences(data, &register) != 1 {
        return shape("the route's call does not hold the register calldata exactly once");
    }
    if occurrences(data, word(pins.controller).as_slice()) == 0 {
        return shape("the route's call does not name the controller");
    }

    Ok(Checked {
        overhead_wei,
        fee_buffer_wei,
        output_amount: deposit.outputAmount,
    })
}

fn occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || needle.len() > haystack.len() {
        return 0;
    }
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

/// The `data` of the custom external call: `execute`'s arguments, without its
/// selector (the manager prepends `selector`).
pub fn execute_data(periphery: Address, swap_data: &[u8], fee_buffer_wei: U256) -> Vec<u8> {
    let call = executeCall {
        _args: ExecutorCall {
            target: periphery,
            data: Bytes::copy_from_slice(swap_data),
            extra: fee_buffer_wei.abi_encode().into(),
        },
    };
    call.abi_encode()[4..].to_vec()
}

/// The domain of the salt binding.
pub const BINDING_DOMAIN: &str = "dcl-one:name-route:v1";

/// The first 16 bytes of `keccak256(abi.encode("dcl-one:name-route:v1", name, beneficiary))`:
/// the half of the signed `salt` that names what the route registers and for whom.
pub fn binding(name: &str, beneficiary: Address) -> [u8; 16] {
    let hash = alloy_primitives::keccak256(
        (BINDING_DOMAIN.to_string(), name.to_string(), beneficiary).abi_encode_params(),
    );
    let mut out = [0u8; 16];
    out.copy_from_slice(&hash[..16]);
    out
}

/// The route's `salt`: the binding, then 16 random bytes.
pub fn salt(name: &str, beneficiary: Address, random: [u8; 16]) -> B256 {
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(&binding(name, beneficiary));
    out[16..].copy_from_slice(&random);
    B256::from(out)
}
