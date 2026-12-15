//! The checks against Across's recorded `/swap/approval` answer
//! (`tests/fixtures/shop/across-name-route/swap-approval.json`: quote
//! `n8vjs-1797100639233-c20348537bf7`, upstream's executor as the depositor
//! and upstream's recovery address, so nothing in it is this node's), and
//! each field of it altered.

use alloy_primitives::{Address, B256, Bytes, U256, address, uint};
use alloy_sol_types::{SolCall, SolValue};
use serde_json::Value;

use super::route::*;

const RECORDED: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/services/catalyst/tests/fixtures/shop/across-name-route/swap-approval.json"
));

const EXECUTOR: Address = address!("0xc9a9c416fbfd424d09e3f905142799abb10c2fa7");
const RECOVERY: Address = address!("0xa66e7d44616854b512731a67055e70976036a048");
const BENEFICIARY: Address = address!("0x000000000000000000000000000000000000dead");
const NAME: &str = "dclonefixture1";
/// The MANA/USD feed's round when the quote was made (round updated at
/// 1797100625, read on Polygon): 0.04974284 USD per MANA, 8 decimals.
pub(super) const RATE_AT_QUOTE: U256 = uint!(4974284_U256);
const QUOTE_EXPIRY: u64 = 1797100700;

pub(super) fn recorded() -> Value {
    serde_json::from_str(RECORDED).unwrap()
}

pub(super) fn recorded_data() -> Vec<u8> {
    let data = recorded()["swapTx"]["data"].as_str().unwrap().to_string();
    hex::decode(data.trim_start_matches("0x")).unwrap()
}

/// The recorded route made out to `executor`, `recovery`, `name` and
/// `beneficiary`, filled no earlier than `fill_deadline`, `change`d last:
/// what an honest Across answers another node's request with.
pub(super) fn rebound(
    executor: Address,
    recovery: Address,
    name: &str,
    beneficiary: Address,
    fill_deadline: u32,
    change: impl FnOnce(&mut SwapAndDepositData),
) -> Vec<u8> {
    let pins = &POLYGON_TO_ETHEREUM;
    altered(|swap| {
        swap.depositData.depositor = executor;
        swap.depositData.fillDeadline = fill_deadline;
        swap.depositData.message = Instructions {
            calls: vec![
                approve_call(pins),
                register_call(pins, name, beneficiary),
                sweep_call(pins, recovery),
            ],
            fallbackRecipient: recovery,
        }
        .abi_encode()
        .into();
        change(swap);
    })
}

fn terms() -> Terms {
    Terms {
        executor: EXECUTOR,
        recovery: RECOVERY,
        name: NAME.to_string(),
        beneficiary: BENEFICIARY,
        max_overhead_wei: uint!(40_000_000_000_000_000_000_U256),
        min_output_amount: min_output_amount(RATE_AT_QUOTE, 8, 6, 1_000).unwrap(),
        expires_at: QUOTE_EXPIRY,
        tag: integrator_tag([0xdc, 0x1d]),
    }
}

fn run(terms: &Terms, data: &[u8]) -> Result<Checked, Refusal> {
    check(
        &POLYGON_TO_ETHEREUM,
        terms,
        POLYGON_TO_ETHEREUM.periphery,
        137,
        data,
    )
}

fn decoded() -> SwapAndDepositData {
    swapAndBridgeCall::abi_decode(&recorded_data())
        .unwrap()
        .swapAndDepositData
}

fn encoded(swap: SwapAndDepositData) -> Vec<u8> {
    let mut data = swapAndBridgeCall {
        swapAndDepositData: swap,
    }
    .abi_encode();
    data.extend_from_slice(&integrator_tag([0xdc, 0x1d]));
    data
}

fn altered(change: impl FnOnce(&mut SwapAndDepositData)) -> Vec<u8> {
    let mut swap = decoded();
    change(&mut swap);
    encoded(swap)
}

fn with_message(change: impl FnOnce(&mut Instructions)) -> Vec<u8> {
    altered(|swap| {
        let mut message = Instructions::abi_decode(&swap.depositData.message).unwrap();
        change(&mut message);
        swap.depositData.message = message.abi_encode().into();
    })
}

fn refused(data: &[u8]) -> &'static str {
    match run(&terms(), data) {
        Err(Refusal::Shape(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn the_recorded_route_passes_with_its_overhead_and_buffer() {
    let checked = run(&terms(), &recorded_data()).unwrap();
    // 111.368613933965295629 MANA in, 100 for the NAME.
    assert_eq!(checked.overhead_wei, uint!(11_368_613_933_965_295_629_U256));
    // 1.1 × the overhead, under the 40 MANA cap.
    assert_eq!(
        checked.fee_buffer_wei,
        uint!(12_505_475_327_361_825_191_U256)
    );
    assert_eq!(checked.output_amount, U256::from(5_033_697u64));
}

#[test]
fn the_floor_is_the_name_price_at_the_rate_less_the_tolerance() {
    // 100 MANA × 0.04974284 = 4.974284 USD; less 10% = 4.4768556, floored.
    assert_eq!(
        min_output_amount(RATE_AT_QUOTE, 8, 6, 1_000),
        Some(U256::from(4_476_855u64))
    );
    assert_eq!(
        min_output_amount(RATE_AT_QUOTE, 8, 6, 0),
        Some(U256::from(4_974_284u64))
    );
    assert_eq!(min_output_amount(RATE_AT_QUOTE, 8, 6, 10_000), None);
    // The recorded deposit (5.033697 USDC) is 1.2% over the feed: an Ethereum swap's cost.
    let at_feed = min_output_amount(RATE_AT_QUOTE, 8, 6, 0).unwrap();
    assert!(U256::from(5_033_697u64) > at_feed);
}

#[test]
fn the_fee_buffer_has_a_margin_a_cap_and_a_floor() {
    let cap = uint!(40_000_000_000_000_000_000_U256);
    assert_eq!(fee_buffer(U256::ZERO, cap), MIN_FEE_BUFFER_WEI);
    assert_eq!(
        fee_buffer(uint!(10_000_000_000_000_000_000_U256), cap),
        uint!(11_000_000_000_000_000_000_U256)
    );
    assert_eq!(fee_buffer(uint!(39_000_000_000_000_000_000_U256), cap), cap);
}

#[test]
fn a_route_over_the_overhead_cap_costs_too_much() {
    let mut cheap = terms();
    cheap.max_overhead_wei = uint!(10_000_000_000_000_000_000_U256);
    assert_eq!(
        run(&cheap, &recorded_data()),
        Err(Refusal::CostTooHigh {
            overhead_wei: uint!(11_368_613_933_965_295_629_U256)
        })
    );
}

#[test]
fn the_transaction_must_be_the_periphery_on_polygon() {
    let data = recorded_data();
    let other = address!("0x00000000000000000000000000000000000000aa");
    assert!(matches!(
        check(&POLYGON_TO_ETHEREUM, &terms(), other, 137, &data),
        Err(Refusal::Shape(_))
    ));
    assert!(matches!(
        check(
            &POLYGON_TO_ETHEREUM,
            &terms(),
            POLYGON_TO_ETHEREUM.periphery,
            1,
            &data
        ),
        Err(Refusal::Shape(_))
    ));
}

#[test]
fn a_non_canonical_or_foreign_call_is_refused() {
    let mut trailing = recorded_data();
    trailing.push(0);
    assert_eq!(
        refused(&trailing),
        "the route's call is not canonically encoded"
    );
    // Across's tag for another integrator, or a tag-sized payload.
    let mut other_tag = recorded_data();
    let at = other_tag.len() - 4;
    other_tag[at] ^= 1;
    assert_eq!(
        refused(&other_tag),
        "the route's call is not canonically encoded"
    );
    // Without the tag the call is the same call.
    let mut untagged = recorded_data();
    untagged.truncate(untagged.len() - 8);
    assert!(run(&terms(), &untagged).is_ok());
    let mut selector = recorded_data();
    selector[0] ^= 1;
    assert_eq!(
        refused(&selector),
        "the route's call does not decode as swapAndBridge"
    );
    let message = altered(|swap| {
        let mut bytes = swap.depositData.message.to_vec();
        bytes.extend_from_slice(&[0u8; 32]);
        swap.depositData.message = bytes.into();
    });
    assert_eq!(
        refused(&message),
        "the deposit message is not canonically encoded"
    );
}

#[test]
fn each_deposit_field_is_held() {
    let other = address!("0x00000000000000000000000000000000000000aa");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "submission fee",
            altered(|s| s.submissionFees.amount = U256::from(1u8)),
        ),
        ("input token", altered(|s| s.depositData.inputToken = other)),
        (
            "output token",
            altered(|s| s.depositData.outputToken = B256::left_padding_from(other.as_slice())),
        ),
        ("swap token", altered(|s| s.swapToken = other)),
        ("depositor", altered(|s| s.depositData.depositor = other)),
        (
            "recipient",
            altered(|s| s.depositData.recipient = B256::left_padding_from(other.as_slice())),
        ),
        (
            "destination",
            altered(|s| s.depositData.destinationChainId = U256::from(10u8)),
        ),
        ("spoke pool", altered(|s| s.spokePool = other)),
        ("nonce", altered(|s| s.nonce = U256::from(1u8))),
    ];
    for (field, data) in cases {
        assert!(
            matches!(run(&terms(), &data), Err(Refusal::Shape(_))),
            "{field}"
        );
    }
}

#[test]
fn each_amount_is_held() {
    let swap = decoded();
    let output = swap.depositData.outputAmount;
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "swap below the deposit",
            altered(|s| s.minExpectedInputTokenAmount = output - U256::from(1u8)),
            "the route's swap may return less than its deposit delivers",
        ),
        (
            "deposit below the floor",
            altered(|s| {
                s.depositData.outputAmount = U256::from(4_476_854u64);
            }),
            "the route's deposit is worth less than the NAME price",
        ),
        (
            "dust deposit with a dust swap",
            altered(|s| {
                s.depositData.outputAmount = U256::from(1u8);
                s.minExpectedInputTokenAmount = U256::from(1u8);
            }),
            "the route's deposit is worth less than the NAME price",
        ),
        (
            "less MANA than the price",
            altered(|s| s.swapTokenAmount = NAME_PRICE_WEI - U256::from(1u8)),
            "the route swaps less MANA than the NAME price",
        ),
        (
            "deadline before the route expires",
            altered(|s| s.depositData.fillDeadline = u32::try_from(QUOTE_EXPIRY - 1).unwrap()),
            "the route's deposit can no longer be filled when the route expires",
        ),
    ];
    for (case, data, why) in cases {
        assert_eq!(refused(&data), why, "{case}");
    }
    // A buffer under what the swap takes: the cap at the overhead, the margin cut.
    let mut tight = terms();
    tight.max_overhead_wei = uint!(11_368_613_933_965_295_629_U256);
    assert_eq!(
        run(&tight, &recorded_data()).unwrap().fee_buffer_wei,
        tight.max_overhead_wei
    );
}

#[test]
fn the_fallback_recipient_is_the_recovery_address() {
    let other = address!("0x00000000000000000000000000000000000000aa");
    assert_eq!(
        refused(&with_message(|m| m.fallbackRecipient = other)),
        "the deposit's fallback recipient is not the recovery address"
    );
    assert_eq!(
        refused(&with_message(|m| m.fallbackRecipient = Address::ZERO)),
        "the deposit's fallback recipient is not the recovery address"
    );
}

#[test]
fn our_block_is_there_once_contiguous_and_in_order() {
    let at = |m: &Instructions| {
        m.calls
            .iter()
            .position(|c| *c == approve_call(&POLYGON_TO_ETHEREUM))
            .unwrap()
    };
    let once = "the deposit message does not hold the registration exactly once";
    assert_eq!(
        refused(&with_message(|m| {
            let i = at(m);
            m.calls.remove(i + 1);
        })),
        once,
        "missing"
    );
    assert_eq!(
        refused(&with_message(|m| {
            let i = at(m);
            let register = m.calls[i + 1].clone();
            m.calls.push(register);
        })),
        once,
        "doubled"
    );
    assert_eq!(
        refused(&with_message(|m| {
            let i = at(m);
            m.calls.swap(i, i + 1);
        })),
        "the registration's calls are not contiguous and in order",
        "reordered"
    );
    assert_eq!(
        refused(&with_message(|m| {
            let i = at(m);
            let drain = m.calls[i + 3].clone();
            m.calls.insert(i + 1, drain);
        })),
        "the registration's calls are not contiguous and in order",
        "split"
    );
}

#[test]
fn every_argument_of_our_block_is_pinned() {
    let pins = POLYGON_TO_ETHEREUM;
    let other = address!("0x00000000000000000000000000000000000000aa");
    let once = "the deposit message does not hold the registration exactly once";
    let replace = |index: usize, call: HandlerCall| {
        with_message(move |m| {
            let at = m
                .calls
                .iter()
                .position(|c| *c == approve_call(&pins))
                .unwrap();
            m.calls[at + index] = call;
        })
    };
    let approve = |spender: Address, value: U256, target: Address| HandlerCall {
        target,
        callData: approveCall { spender, value }.abi_encode().into(),
        value: U256::ZERO,
    };
    let sweep = |token: Address, to: Address, offset: u64, replaced: Address| HandlerCall {
        target: pins.handler,
        callData: makeCallWithBalanceCall {
            target: token,
            callData: transferCall {
                to,
                value: U256::ZERO,
            }
            .abi_encode()
            .into(),
            value: U256::ZERO,
            replacement: vec![Replacement {
                token: replaced,
                offset: U256::from(offset),
            }],
        }
        .abi_encode()
        .into(),
        value: U256::ZERO,
    };
    let cases = vec![
        (
            "approve spender",
            replace(0, approve(other, NAME_PRICE_WEI, pins.ethereum_mana)),
        ),
        (
            "approve amount",
            replace(
                0,
                approve(
                    pins.controller,
                    NAME_PRICE_WEI + U256::from(1u8),
                    pins.ethereum_mana,
                ),
            ),
        ),
        (
            "approve token",
            replace(0, approve(pins.controller, NAME_PRICE_WEI, other)),
        ),
        (
            "register name",
            replace(1, register_call(&pins, "dclonefixture2", BENEFICIARY)),
        ),
        (
            "register beneficiary",
            replace(1, register_call(&pins, NAME, other)),
        ),
        (
            "register target",
            replace(
                1,
                HandlerCall {
                    target: other,
                    ..register_call(&pins, NAME, BENEFICIARY)
                },
            ),
        ),
        (
            "sweep recipient",
            replace(2, sweep(pins.ethereum_mana, other, 36, pins.ethereum_mana)),
        ),
        (
            "sweep offset",
            replace(
                2,
                sweep(pins.ethereum_mana, RECOVERY, 4, pins.ethereum_mana),
            ),
        ),
        (
            "sweep replacement token",
            replace(2, sweep(pins.ethereum_mana, RECOVERY, 36, other)),
        ),
        (
            "sweep token",
            replace(2, sweep(other, RECOVERY, 36, pins.ethereum_mana)),
        ),
        (
            "sweep target",
            replace(
                2,
                HandlerCall {
                    target: other,
                    ..sweep_call(&pins, RECOVERY)
                },
            ),
        ),
    ];
    for (case, data) in cases {
        assert_eq!(refused(&data), once, "{case}");
    }
    let mut renamed = terms();
    renamed.name = "dclonefixture2".to_string();
    assert!(run(&renamed, &recorded_data()).is_err(), "another name");
    let mut rebeneficiary = terms();
    rebeneficiary.beneficiary = other;
    assert!(
        run(&rebeneficiary, &recorded_data()).is_err(),
        "another beneficiary"
    );
}

#[test]
fn a_call_with_value_is_refused_before_or_after_our_block() {
    let with_value = "a call in the deposit message carries value";
    assert_eq!(
        refused(&with_message(|m| m.calls[0].value = U256::from(1u8))),
        with_value,
        "before"
    );
    assert_eq!(
        refused(&with_message(|m| {
            let last = m.calls.len() - 1;
            m.calls[last].value = U256::from(1u8);
        })),
        with_value,
        "after"
    );
}

#[test]
fn any_value_free_call_may_follow_or_precede_our_block() {
    let anything = HandlerCall {
        target: address!("0x00000000000000000000000000000000000000aa"),
        callData: Bytes::from_static(&[0xde, 0xad, 0xbe, 0xef]),
        value: U256::ZERO,
    };
    let before = anything.clone();
    assert!(run(&terms(), &with_message(|m| m.calls.insert(0, before))).is_ok());
    assert!(run(&terms(), &with_message(|m| m.calls.push(anything))).is_ok());
}

#[test]
fn the_substring_guard_refuses_a_second_register_calldata() {
    let register = register_calldata(NAME, BENEFICIARY);
    let data = altered(|s| {
        let mut router = s.routerCalldata.to_vec();
        router.extend_from_slice(&register);
        s.routerCalldata = router.into();
    });
    assert_eq!(
        refused(&data),
        "the route's call does not hold the register calldata exactly once"
    );
}

#[test]
fn the_execute_data_wraps_the_route_and_signs_the_buffer() {
    let data = recorded_data();
    let buffer = uint!(12_505_475_327_361_825_191_U256);
    let wrapped = execute_data(POLYGON_TO_ETHEREUM.periphery, &data, buffer);
    let mut call = executeCall::SELECTOR.to_vec();
    call.extend_from_slice(&wrapped);
    let decoded = executeCall::abi_decode(&call).unwrap()._args;
    assert_eq!(decoded.target, POLYGON_TO_ETHEREUM.periphery);
    assert_eq!(decoded.data.as_ref(), data.as_slice());
    assert_eq!(U256::abi_decode(&decoded.extra).unwrap(), buffer);
    assert_eq!(
        executeCall::SELECTOR,
        crate::policy_entry::EXECUTOR_EXECUTE_SELECTOR
    );
}

#[test]
fn the_salt_binds_the_name_and_the_beneficiary() {
    let random = [7u8; 16];
    let salt = salt(NAME, BENEFICIARY, random);
    assert_eq!(&salt[..16], &binding(NAME, BENEFICIARY));
    assert_eq!(&salt[16..], &random);
    assert_ne!(
        binding("dclonefixture2", BENEFICIARY),
        binding(NAME, BENEFICIARY)
    );
    assert_ne!(
        binding(NAME, Address::repeat_byte(1)),
        binding(NAME, BENEFICIARY)
    );
    // The name's bytes as sent: another case is another binding.
    assert_ne!(
        binding("DclOneFixture1", BENEFICIARY),
        binding(NAME, BENEFICIARY)
    );
}

#[test]
fn across_tags_the_recorded_call_with_the_integrator_id_sent() {
    let data = recorded_data();
    assert_eq!(&data[data.len() - 8..], &integrator_tag([0xdc, 0x1d]));
    assert_eq!((data.len() - 4 - 8) % 32, 0);
}

#[test]
fn the_selectors_are_the_deployed_ones() {
    assert_eq!(swapAndBridgeCall::SELECTOR, [0x11, 0x05, 0x60, 0xad]);
    assert_eq!(registerCall::SELECTOR, [0x1e, 0x59, 0xc5, 0x29]);
    assert_eq!(makeCallWithBalanceCall::SELECTOR, [0xc4, 0x1e, 0x82, 0x95]);
    assert_eq!(approveCall::SELECTOR, [0x09, 0x5e, 0xa7, 0xb3]);
    assert_eq!(transferCall::SELECTOR, [0xa9, 0x05, 0x9c, 0xbb]);
}
