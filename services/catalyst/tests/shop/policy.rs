//! The Shop payment rule (SHOP.md slice 1) through its public entry points:
//! the eligibility table as derived from authoritative facts, the crafted
//! credit-spend bypasses, cart partitioning, and the pinned upstream rounding
//! and chain-read vectors (`tests/fixtures/shop/`).
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test fixtures and measurements use small values"
)]

use alloy_primitives::{U256, keccak256};
use catalyst::shop::policy::{
    Authoritative, CartLine, Facts, GroupTotal, LineRefusal, MAX_CREDIT_LINES_PER_GROUP,
    MissingFact, PartitionError, Quote, Reason, Refusal, SettlementGroup, WalletGuidance,
    credit_cap, eligibility, guard_credit_spend, guard_group_credit_spend, guard_method,
    offered_splittable, partial_credit_cap, partition, quote, split_price,
};
use catalyst::shop::types::{
    AssetId, AssetKind, ChainId, ContractRef, ContractRole, CreditSizing, CustomEffect, EvmAddress,
    ExternalCall, ItemKind, ItemRecord, Lookup, ManaUsdRate, ManaWei, NameLabel, Offer,
    PaymentMethod, SaleKind, Session, SettlementCall, SettlementGroupKey, SettlementOperation,
    SignedTrade, StoreItem, TokenRecord, TokenRef, TradeAsset, TradeAssetType, TradeCoupon,
    UsdCents, parse_decimal,
};
use serde_json::{Value, json};

use PaymentMethod::{Credits, Mana};

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/shop/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn addr(text: &str) -> EvmAddress {
    EvmAddress::parse(text).unwrap()
}

fn synthetic(n: u64) -> EvmAddress {
    addr(&format!("0x{n:040x}"))
}

fn at(chain_id: ChainId, contract: EvmAddress) -> ContractRef {
    ContractRef { chain_id, contract }
}

/// The live Polygon contracts from `chain-reads.json`, synthetic addresses
/// for the rest (their role comes from the registry lookup, not the address).
struct Book {
    mana: EvmAddress,
    marketplace: ContractRef,
    store: ContractRef,
    legacy: ContractRef,
    executor: ContractRef,
    registrar: ContractRef,
    controller: ContractRef,
    eth_marketplace: ContractRef,
    eth_legacy: ContractRef,
    collection: EvmAddress,
    land: EvmAddress,
    estate: EvmAddress,
    rentals: ContractRef,
    creator: EvmAddress,
    buyer: EvmAddress,
    reseller: EvmAddress,
}

fn book() -> Book {
    let reads = fixture("chain-reads.json");
    let manager = &reads["polygon"]["creditsManager"];
    let text = |v: &Value| addr(v.as_str().unwrap());
    Book {
        mana: text(&manager["mana"]),
        marketplace: at(
            ChainId::POLYGON,
            addr("0xe38ef22abe871513555cba89adfe45ab4f548ada"),
        ),
        store: at(ChainId::POLYGON, text(&manager["collectionStore"])),
        legacy: at(ChainId::POLYGON, text(&manager["legacyMarketplace"])),
        executor: at(
            ChainId::POLYGON,
            text(&manager["allowedCustomExternalCalls"][0]["target"]),
        ),
        registrar: at(ChainId::ETHEREUM, text(&reads["ethereum"]["dclRegistrar"])),
        controller: at(ChainId::ETHEREUM, synthetic(0xc0)),
        eth_marketplace: at(ChainId::ETHEREUM, synthetic(0xe1)),
        eth_legacy: at(ChainId::ETHEREUM, synthetic(0xe2)),
        collection: synthetic(0xc011),
        land: synthetic(0x1a4d),
        estate: synthetic(0xe57a),
        rentals: at(ChainId::ETHEREUM, synthetic(0x4e47)),
        creator: synthetic(0xc4ea),
        buyer: synthetic(0xb0b),
        reseller: synthetic(0x5e11),
    }
}

fn web3(b: &Book) -> Session {
    Session::Web3 { wallet: b.buyer }
}

fn web2(b: &Book) -> Session {
    Session::Web2 { account: b.buyer }
}

const ITEM: u64 = 7;
const TOKEN: u64 = 42;

fn n(v: u64) -> U256 {
    U256::from(v)
}

fn item_record(b: &Book, chain_id: ChainId, kind: ItemKind) -> ItemRecord {
    ItemRecord {
        chain_id,
        collection: b.collection,
        item_id: n(ITEM),
        kind,
        creator: b.creator,
    }
}

fn token_record(chain_id: ChainId, contract: EvmAddress, owner: EvmAddress) -> TokenRecord {
    TokenRecord {
        asset: AssetId::token(chain_id, contract, n(TOKEN)),
        item_id: Some(n(ITEM)),
        owner,
    }
}

fn mana_price(b: &Book) -> TradeAsset {
    TradeAsset {
        asset_type: TradeAssetType::UsdPeggedMana,
        contract: b.mana,
        value: n(10).pow(n(18)),
    }
}

fn trade(b: &Book, venue: ContractRef, signer: EvmAddress, sent: Vec<TradeAsset>) -> SignedTrade {
    SignedTrade {
        venue,
        signer,
        sent,
        received: vec![mana_price(b)],
    }
}

fn collection_item(b: &Book) -> TradeAsset {
    TradeAsset {
        asset_type: TradeAssetType::CollectionItem,
        contract: b.collection,
        value: n(ITEM),
    }
}

fn erc721(contract: EvmAddress) -> TradeAsset {
    TradeAsset {
        asset_type: TradeAssetType::Erc721,
        contract,
        value: n(TOKEN),
    }
}

/// The CollectionStore price of the test item: 2.3 MANA for the wearable
/// ($1.15 at [`rate`]), 4.02 MANA for the emote ($2.01).
fn store_price(kind: ItemKind) -> ManaWei {
    let milli = if kind == ItemKind::Emote {
        4_020
    } else {
        2_300
    };
    ManaWei::new(n(milli) * n(10).pow(n(15)))
}

fn store_mint_facts(b: &Book, session: Session, kind: ItemKind) -> Facts {
    Facts {
        session,
        offer: Offer::StoreMint {
            venue: b.store,
            collection: b.collection,
            item_id: n(ITEM),
            price: store_price(kind),
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(b, ChainId::POLYGON, kind)),
        token: Lookup::Absent,
    }
}

fn creator_order_trade(b: &Book) -> SignedTrade {
    trade(b, b.marketplace, b.creator, vec![collection_item(b)])
}

fn creator_order_facts(b: &Book, session: Session, kind: ItemKind) -> Facts {
    Facts {
        session,
        offer: Offer::Trade {
            trade: creator_order_trade(b),
            coupon: None,
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(b, ChainId::POLYGON, kind)),
        token: Lookup::Absent,
    }
}

fn wearable_resale_trade(b: &Book, seller: EvmAddress) -> SignedTrade {
    trade(b, b.marketplace, seller, vec![erc721(b.collection)])
}

fn wearable_resale_facts(b: &Book, session: Session, seller: EvmAddress, kind: ItemKind) -> Facts {
    Facts {
        session,
        offer: Offer::Trade {
            trade: wearable_resale_trade(b, seller),
            coupon: None,
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(b, ChainId::POLYGON, kind)),
        token: Lookup::Found(token_record(ChainId::POLYGON, b.collection, seller)),
    }
}

fn label() -> NameLabel {
    NameLabel::parse("Nacho").unwrap()
}

fn name_registration_facts(b: &Book, session: Session, registered: Lookup<TokenRecord>) -> Facts {
    name_facts(b, session, label(), registered)
}

fn name_facts(
    b: &Book,
    session: Session,
    label: NameLabel,
    registered: Lookup<TokenRecord>,
) -> Facts {
    Facts {
        session,
        offer: Offer::NameRegistration {
            label,
            registrar: b.registrar,
            mana_venue: b.controller,
            credits_venue: b.executor,
            price: ManaWei::from_mana(100),
        },
        contract: Lookup::Found(ContractRole::NameRegistrar),
        item: Lookup::Absent,
        token: registered,
    }
}

fn name_resale_facts(b: &Book, session: Session) -> Facts {
    Facts {
        session,
        offer: Offer::Trade {
            trade: trade(
                b,
                b.eth_marketplace,
                b.reseller,
                vec![erc721(b.registrar.contract)],
            ),
            coupon: None,
        },
        contract: Lookup::Found(ContractRole::NameRegistrar),
        item: Lookup::Absent,
        token: Lookup::Unknown,
    }
}

fn parcel_resale_facts(b: &Book, session: Session) -> Facts {
    Facts {
        session,
        offer: Offer::LegacyOrder {
            venue: b.eth_legacy,
            nft: b.land,
            token_id: n(TOKEN),
            price: ManaWei::from_mana(4000),
        },
        contract: Lookup::Found(ContractRole::Land),
        item: Lookup::Absent,
        token: Lookup::Found(token_record(ChainId::ETHEREUM, b.land, b.reseller)),
    }
}

fn estate_resale_facts(b: &Book, session: Session) -> Facts {
    Facts {
        session,
        offer: Offer::Trade {
            trade: trade(b, b.eth_marketplace, b.reseller, vec![erc721(b.estate)]),
            coupon: None,
        },
        contract: Lookup::Found(ContractRole::Estate),
        item: Lookup::Absent,
        token: Lookup::Unknown,
    }
}

fn rental_facts(b: &Book, session: Session) -> Facts {
    Facts {
        session,
        offer: Offer::Rental {
            venue: b.rentals,
            contract: b.land,
            token_id: n(TOKEN),
            price: ManaWei::from_mana(30),
        },
        contract: Lookup::Found(ContractRole::Land),
        item: Lookup::Absent,
        token: Lookup::Unknown,
    }
}

fn foreign_mint_facts(b: &Book, session: Session) -> Facts {
    Facts {
        session,
        offer: Offer::StoreMint {
            venue: b.store,
            collection: synthetic(0xf0),
            item_id: n(ITEM),
            price: ManaWei::from_mana(12),
        },
        contract: Lookup::Absent,
        item: Lookup::Absent,
        token: Lookup::Absent,
    }
}

fn foreign_resale_facts(b: &Book, session: Session) -> Facts {
    Facts {
        session,
        offer: Offer::Trade {
            trade: trade(b, b.marketplace, b.reseller, vec![erc721(synthetic(0xf0))]),
            coupon: None,
        },
        contract: Lookup::Absent,
        item: Lookup::Absent,
        token: Lookup::Unknown,
    }
}

fn derive(facts: Facts) -> Authoritative {
    Authoritative::derive(facts).unwrap()
}

/// The facts that express one AssetKind x SaleKind pair, or None when no
/// offer can (a rental or a parcel is never minted, only a NAME registers).
fn facts_for(b: &Book, kind: AssetKind, sale: SaleKind, session: Session) -> Option<Facts> {
    let item_kind = |kind| {
        if kind == AssetKind::Emote {
            ItemKind::Emote
        } else {
            ItemKind::Wearable
        }
    };
    Some(match (kind, sale) {
        (AssetKind::Wearable | AssetKind::Emote, SaleKind::PrimaryMint) => {
            store_mint_facts(b, session, item_kind(kind))
        }
        (AssetKind::Wearable | AssetKind::Emote, SaleKind::Secondary) => {
            wearable_resale_facts(b, session, b.reseller, item_kind(kind))
        }
        (AssetKind::Name, SaleKind::PrimaryNameRegistration) => {
            name_registration_facts(b, session, Lookup::Absent)
        }
        (AssetKind::Name, SaleKind::Secondary) => name_resale_facts(b, session),
        (AssetKind::Parcel, SaleKind::Secondary) => parcel_resale_facts(b, session),
        (AssetKind::Estate, SaleKind::Secondary) => estate_resale_facts(b, session),
        (AssetKind::Rental, SaleKind::Secondary) => rental_facts(b, session),
        (AssetKind::Other, SaleKind::PrimaryMint) => foreign_mint_facts(b, session),
        (AssetKind::Other, SaleKind::Secondary) => foreign_resale_facts(b, session),
        _ => return None,
    })
}

#[test]
fn the_derived_table_matches_the_confirmed_rule() {
    let b = book();
    let mut derived = 0;
    for kind in AssetKind::ALL {
        for sale in SaleKind::ALL {
            for session in [Session::SignedOut, web2(&b), web3(&b)] {
                let Some(facts) = facts_for(&b, kind, sale, session) else {
                    continue;
                };
                let line = derive(facts);
                let case = format!("{kind:?} {sale:?} {session:?}");
                assert_eq!((line.kind(), line.sale()), (kind, sale), "{case}");
                let got = eligibility(&line);
                let eligible = matches!(
                    (kind, sale),
                    (
                        AssetKind::Wearable | AssetKind::Emote,
                        SaleKind::PrimaryMint
                    ) | (AssetKind::Name, SaleKind::PrimaryNameRegistration)
                );
                if eligible {
                    // MANA second where the session can pay it, written out rather than read from
                    // `pays_mana_on`: a web3 wallet anywhere, a web2 account only on Polygon (its
                    // in-app signer holds no gas), a signed-out session nowhere.
                    let mana_chain = line
                        .venue(Mana)
                        .map_or(line.asset().chain_id, |venue| venue.chain_id);
                    let want = match (session, mana_chain) {
                        (Session::Web3 { .. }, _) => vec![Credits, Mana],
                        (Session::Web2 { .. }, ChainId::POLYGON) => vec![Credits, Mana],
                        (Session::Web2 { .. }, ChainId::ETHEREUM) => vec![Credits],
                        (Session::SignedOut, _) => vec![Credits],
                        (_, chain) => panic!("{case}: no expectation for chain {chain}"),
                    };
                    assert_eq!(got.allowed, want, "{case}");
                    assert_eq!(got.default, Some(Credits), "{case}");
                    assert_eq!(got.guidance, None, "{case}");
                } else {
                    assert_eq!(got.allowed, vec![Mana], "{case}");
                    assert_eq!(got.default, Some(Mana), "{case}");
                    // a wallet is asked for where the session can't pay the MANA, written out: never
                    // from a web3 wallet, always signed out, and from a web2 account off Polygon (every
                    // Polygon line here goes through the relay; a Polygon legacy order, which doesn't,
                    // asks a web2 account too, in its own test below)
                    let mana_chain = line
                        .venue(Mana)
                        .map_or(line.asset().chain_id, |venue| venue.chain_id);
                    let asks = match (session, mana_chain) {
                        (Session::Web3 { .. }, _) => false,
                        (Session::Web2 { .. }, ChainId::POLYGON) => false,
                        (Session::Web2 { .. }, ChainId::ETHEREUM) => true,
                        (Session::SignedOut, _) => true,
                        (_, chain) => panic!("{case}: no expectation for chain {chain}"),
                    };
                    assert_eq!(got.guidance.is_some(), asks, "{case}");
                    assert!(!got.reasons.contains(&Reason::CreditsFirst), "{case}");
                    assert!(guard_method(&line, Credits).is_err(), "{case}");
                }
                derived += 1;
            }
        }
    }
    assert_eq!(
        derived,
        11 * 3,
        "eleven derivable pairs, three sessions each"
    );
}

#[test]
fn pairs_no_offer_expresses_are_refused_when_crafted() {
    let b = book();
    for (role, contract) in [
        (ContractRole::Land, b.land),
        (ContractRole::Estate, b.estate),
        (ContractRole::NameRegistrar, b.registrar.contract),
    ] {
        let crafted = Facts {
            session: web3(&b),
            offer: Offer::Trade {
                trade: trade(
                    &b,
                    b.marketplace,
                    b.creator,
                    vec![TradeAsset {
                        asset_type: TradeAssetType::CollectionItem,
                        contract,
                        value: n(ITEM),
                    }],
                ),
                coupon: None,
            },
            contract: Lookup::Found(role),
            item: Lookup::Absent,
            token: Lookup::Absent,
        };
        let asset = AssetId::item(ChainId::POLYGON, contract, n(ITEM));
        assert_eq!(
            Authoritative::derive(crafted),
            Err(Refusal::NotMintable { asset }),
            "{role:?} mint"
        );
    }
    let taken = name_registration_facts(
        &b,
        web3(&b),
        Lookup::Found(TokenRecord {
            asset: AssetId::name(b.registrar, &label()),
            item_id: None,
            owner: b.reseller,
        }),
    );
    assert_eq!(
        Authoritative::derive(taken),
        Err(Refusal::NameTaken {
            asset: AssetId::name(b.registrar, &label())
        }),
        "a registered NAME is only ever a resale"
    );
}

#[test]
fn a_creator_reselling_a_minted_token_is_a_secondary_sale() {
    let b = book();
    let line = derive(wearable_resale_facts(
        &b,
        web3(&b),
        b.creator,
        ItemKind::Wearable,
    ));
    assert_eq!(line.sale(), SaleKind::Secondary);
    assert_eq!(line.asset().token, TokenRef::Token { token_id: n(TOKEN) });
    let got = eligibility(&line);
    assert_eq!(got.allowed, vec![Mana]);
    assert_eq!(got.reasons, vec![Reason::SecondarySale]);
    assert!(matches!(
        guard_credit_spend(&line, &authorize(ChainId::POLYGON)),
        Err(Refusal::CreditsNotAllowed {
            sale: SaleKind::Secondary,
            ..
        })
    ));
    let op = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::MarketplaceAccept {
            venue: b.marketplace,
            trades: vec![wearable_resale_trade(&b, b.creator)],
            coupons: vec![],
        },
    };
    assert!(matches!(
        guard_credit_spend(&line, &op),
        Err(Refusal::CreditsNotAllowed { .. })
    ));
    let primary = derive(creator_order_facts(&b, web3(&b), ItemKind::Wearable));
    assert_eq!(
        guard_credit_spend(&primary, &op),
        Err(Refusal::SecondaryCreditSpend {
            asset: line.asset()
        }),
        "the creator's own order for the same item does not license spending on the minted token"
    );
}

fn cart(line: Authoritative, method: PaymentMethod) -> CartLine {
    CartLine { line, method }
}

/// $0.50 per MANA, 8 decimals (upstream shop `mana-rate.spec.ts` RATE_HALF).
fn rate() -> ManaUsdRate {
    ManaUsdRate::new(n(50_000_000), 8).unwrap()
}

fn priced(cart: &[CartLine]) -> Result<Vec<SettlementGroup>, PartitionError> {
    partition(cart, Some(&rate()))
}

/// The rate, upstream's 2% oracle buffer and `headroom_pct`.
fn sizing(headroom_pct: u32) -> CreditSizing {
    CreditSizing::new(rate(), 200, headroom_pct).unwrap()
}

/// Authorizing a zero-value credit: the tests that use it judge the lines.
fn authorize(chain_id: ChainId) -> SettlementOperation {
    SettlementOperation::AuthorizeCredit {
        chain_id,
        value: ManaWei::ZERO,
        sizing: sizing(100),
        leg: None,
    }
}

#[test]
fn a_land_line_mixed_into_a_credits_group_is_refused_at_every_entry() {
    let b = book();
    let wearable = derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable));
    let parcel = derive(parcel_resale_facts(&b, web3(&b)));
    let emote = derive(store_mint_facts(&b, web3(&b), ItemKind::Emote));

    let refused = priced(&[
        cart(wearable.clone(), Credits),
        cart(parcel.clone(), Credits),
        cart(emote.clone(), Credits),
    ])
    .unwrap_err()
    .refused;
    assert_eq!(
        refused,
        vec![LineRefusal {
            index: 1,
            refusal: Refusal::MethodNotAllowed {
                asset: parcel.asset(),
                method: Credits,
                allowed: vec![Mana]
            },
        }],
        "the parcel is refused, not moved to MANA or dropped"
    );

    assert!(matches!(
        guard_group_credit_spend(
            &[wearable.clone(), parcel.clone()],
            &authorize(ChainId::POLYGON)
        ),
        Err(Refusal::CreditsNotAllowed {
            kind: AssetKind::Parcel,
            ..
        })
    ));

    let land_on_polygon = trade(&b, b.marketplace, b.reseller, vec![erc721(b.land)]);
    let crafted = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::MarketplaceAccept {
            venue: b.marketplace,
            trades: vec![creator_order_trade(&b), land_on_polygon],
            coupons: vec![],
        },
    };
    let order = derive(creator_order_facts(&b, web3(&b), ItemKind::Wearable));
    assert_eq!(
        guard_credit_spend(&order, &crafted),
        Err(Refusal::SecondaryCreditSpend {
            asset: AssetId::token(ChainId::POLYGON, b.land, n(TOKEN))
        })
    );

    let extra_mint = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::CollectionStoreBuy {
            venue: b.store,
            items: vec![
                StoreItem {
                    collection: b.collection,
                    item_id: n(ITEM),
                    price: ManaWei::from_mana(12),
                },
                StoreItem {
                    collection: b.collection,
                    item_id: n(ITEM + 1),
                    price: ManaWei::from_mana(12),
                },
            ],
        },
    };
    assert_eq!(
        guard_credit_spend(&wearable, &extra_mint),
        Err(Refusal::AssetNotInGroup {
            asset: AssetId::item(ChainId::POLYGON, b.collection, n(ITEM + 1))
        }),
        "a batch cannot carry an unauthorized line under the group's credit"
    );
}

#[test]
fn a_hybrid_credits_and_mana_payment_on_a_resale_is_refused() {
    let b = book();
    let resale = derive(wearable_resale_facts(
        &b,
        web3(&b),
        b.reseller,
        ItemKind::Emote,
    ));
    let hybrid = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::from_mana(50),
        call: ExternalCall::MarketplaceAccept {
            venue: b.marketplace,
            trades: vec![wearable_resale_trade(&b, b.reseller)],
            coupons: vec![],
        },
    };
    assert!(matches!(
        guard_credit_spend(&resale, &hybrid),
        Err(Refusal::CreditsNotAllowed { .. })
    ));
    let primary = derive(creator_order_facts(&b, web3(&b), ItemKind::Emote));
    assert_eq!(
        guard_credit_spend(&primary, &hybrid),
        Err(Refusal::SecondaryCreditSpend {
            asset: resale.asset()
        })
    );

    let primary_hybrid = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::from_mana(50),
        call: ExternalCall::MarketplaceAccept {
            venue: b.marketplace,
            trades: vec![creator_order_trade(&b)],
            coupons: vec![],
        },
    };
    assert_eq!(
        guard_credit_spend(&primary, &primary_hybrid),
        Ok(()),
        "mixed payment stays within the web3 MANA option"
    );
    let web2_primary = derive(creator_order_facts(&b, web2(&b), ItemKind::Emote));
    assert_eq!(
        guard_credit_spend(&web2_primary, &primary_hybrid),
        Err(Refusal::ManaRemainderNotAllowed {
            asset: web2_primary.asset()
        })
    );
}

#[test]
fn a_relayed_custom_call_decoding_to_a_resale_is_refused() {
    let b = book();
    let primary = derive(creator_order_facts(&b, web3(&b), ItemKind::Wearable));
    let execute = [0xfd, 0x16, 0x5a, 0x73];
    let forwarded_resale = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::Custom {
            venue: b.executor,
            selector: execute,
            effect: CustomEffect::Call(Box::new(ExternalCall::MarketplaceAccept {
                venue: b.marketplace,
                trades: vec![wearable_resale_trade(&b, b.reseller)],
                coupons: vec![],
            })),
        },
    };
    assert_eq!(
        guard_credit_spend(&primary, &forwarded_resale),
        Err(Refusal::ForwardedCustomCall {
            target: b.executor.contract,
            selector: execute
        })
    );
    let legacy_behind_custom = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::Custom {
            venue: at(ChainId::POLYGON, synthetic(0xa99)),
            selector: [1, 2, 3, 4],
            effect: CustomEffect::Call(Box::new(ExternalCall::LegacyExecuteOrder {
                venue: b.legacy,
                nft: b.collection,
                token_id: n(TOKEN),
                price: ManaWei::from_mana(3),
            })),
        },
    };
    assert_eq!(
        guard_credit_spend(&primary, &legacy_behind_custom),
        Err(Refusal::ForwardedCustomCall {
            target: synthetic(0xa99),
            selector: [1, 2, 3, 4]
        })
    );
    let opaque = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::Custom {
            venue: b.executor,
            selector: execute,
            effect: CustomEffect::Opaque,
        },
    };
    assert_eq!(
        guard_credit_spend(&primary, &opaque),
        Err(Refusal::UndecodedCustomCall {
            target: b.executor.contract,
            selector: execute
        })
    );

    let name = derive(name_registration_facts(&b, web3(&b), Lookup::Absent));
    let register = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::Custom {
            venue: b.executor,
            selector: execute,
            effect: CustomEffect::NameRegistration {
                registrar: b.registrar,
                label: NameLabel::parse("nacho").unwrap(),
            },
        },
    };
    assert_eq!(
        guard_credit_spend(&name, &register),
        Ok(()),
        "the NAME identity is case-insensitive"
    );
    let resold_name = derive(name_resale_facts(&b, web3(&b)));
    assert!(matches!(
        guard_credit_spend(&resold_name, &register),
        Err(Refusal::CreditsNotAllowed { .. })
    ));
}

#[test]
fn a_custom_call_through_the_name_executor_never_settles_a_store_line() {
    let b = book();
    let execute = [0xfd, 0x16, 0x5a, 0x73];
    let mint = derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable));
    assert_eq!(mint.venue(Credits), Some(b.store));
    let store_buy = ExternalCall::CollectionStoreBuy {
        venue: b.store,
        items: vec![StoreItem {
            collection: b.collection,
            item_id: n(ITEM),
            price: ManaWei::from_mana(12),
        }],
    };
    let through_executor = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::Custom {
            venue: b.executor,
            selector: execute,
            effect: CustomEffect::Call(Box::new(store_buy.clone())),
        },
    };
    assert_eq!(
        guard_credit_spend(&mint, &through_executor),
        Err(Refusal::ForwardedCustomCall {
            target: b.executor.contract,
            selector: execute
        }),
        "the executor draws its own 100 MANA and forwards router calldata; a decoded inner call proves nothing"
    );
    let direct = SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: store_buy,
    };
    assert_eq!(
        guard_credit_spend(&mint, &direct),
        Ok(()),
        "the manager's typed store route settles it"
    );
}

#[test]
fn a_listing_import_of_a_secondary_token_is_refused() {
    let b = book();
    let listing = wearable_resale_trade(&b, b.reseller);
    let resale = derive(wearable_resale_facts(
        &b,
        Session::SignedOut,
        b.reseller,
        ItemKind::Wearable,
    ));
    let import = SettlementOperation::CreditListing { trade: listing };
    assert!(matches!(
        guard_credit_spend(&resale, &import),
        Err(Refusal::CreditsNotAllowed { .. })
    ));
    let primary = derive(creator_order_facts(
        &b,
        Session::SignedOut,
        ItemKind::Wearable,
    ));
    assert_eq!(
        guard_credit_spend(&primary, &import),
        Err(Refusal::SecondaryCreditSpend {
            asset: resale.asset()
        })
    );
    let primary_import = SettlementOperation::CreditListing {
        trade: creator_order_trade(&b),
    };
    assert_eq!(
        guard_credit_spend(&primary, &primary_import),
        Ok(()),
        "primary inventory may be imported"
    );
}

#[test]
fn the_legacy_broker_spends_credits_on_mints_only() {
    let b = book();
    let resale = derive(Facts {
        session: web2(&b),
        offer: Offer::LegacyOrder {
            venue: b.legacy,
            nft: b.collection,
            token_id: n(TOKEN),
            price: ManaWei::from_mana(20),
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(&b, ChainId::POLYGON, ItemKind::Wearable)),
        token: Lookup::Found(token_record(ChainId::POLYGON, b.collection, b.reseller)),
    });
    let buy_resale = SettlementOperation::LedgerBroker {
        debit: UsdCents::new(500),
        call: ExternalCall::LegacyExecuteOrder {
            venue: b.legacy,
            nft: b.collection,
            token_id: n(TOKEN),
            price: ManaWei::from_mana(20),
        },
    };
    assert!(matches!(
        guard_credit_spend(&resale, &buy_resale),
        Err(Refusal::CreditsNotAllowed { .. })
    ));
    let primary = derive(store_mint_facts(&b, web2(&b), ItemKind::Wearable));
    assert_eq!(
        guard_credit_spend(&primary, &buy_resale),
        Err(Refusal::SecondaryCreditSpend {
            asset: resale.asset()
        })
    );
    let buy_mint = SettlementOperation::LedgerBroker {
        debit: UsdCents::new(500),
        call: ExternalCall::CollectionStoreBuy {
            venue: b.store,
            items: vec![StoreItem {
                collection: b.collection,
                item_id: n(ITEM),
                price: ManaWei::from_mana(20),
            }],
        },
    };
    assert_eq!(guard_credit_spend(&primary, &buy_mint), Ok(()));
    let unpaid = SettlementOperation::LedgerBroker {
        debit: UsdCents::ZERO,
        call: buy_resale_call(&b),
    };
    assert_eq!(
        guard_credit_spend(&resale, &unpaid),
        Ok(()),
        "no debit, no credit spent"
    );
}

#[test]
fn a_negative_broker_debit_is_refused() {
    let b = book();
    let resale = derive(Facts {
        session: web2(&b),
        offer: Offer::LegacyOrder {
            venue: b.legacy,
            nft: b.collection,
            token_id: n(TOKEN),
            price: ManaWei::from_mana(20),
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(&b, ChainId::POLYGON, ItemKind::Wearable)),
        token: Lookup::Found(token_record(ChainId::POLYGON, b.collection, b.reseller)),
    });
    let refund = SettlementOperation::LedgerBroker {
        debit: UsdCents::new(-100),
        call: buy_resale_call(&b),
    };
    assert_eq!(
        guard_credit_spend(&resale, &refund),
        Err(Refusal::NegativeDebit {
            debit: UsdCents::new(-100)
        }),
        "a debit that credits the ledger never pays for a resale or LAND buy"
    );
    let primary = derive(store_mint_facts(&b, web2(&b), ItemKind::Wearable));
    assert_eq!(
        guard_credit_spend(&primary, &refund),
        Err(Refusal::NegativeDebit {
            debit: UsdCents::new(-100)
        })
    );
}

/// A wearable resale on the Polygon marketplace's legacy order book: the buyer's own wallet sends its
/// `executeOrder`, so the relay doesn't take it.
fn polygon_legacy_order_facts(b: &Book, session: Session) -> Facts {
    Facts {
        session,
        offer: Offer::LegacyOrder {
            venue: b.legacy,
            nft: b.collection,
            token_id: n(TOKEN),
            price: ManaWei::from_mana(20),
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(b, ChainId::POLYGON, ItemKind::Wearable)),
        token: Lookup::Found(token_record(ChainId::POLYGON, b.collection, b.reseller)),
    }
}

#[test]
fn a_web2_account_is_asked_for_a_wallet_and_gas_on_a_polygon_legacy_order_but_not_on_a_trade() {
    let b = book();
    // the same resale through the relayed `accept`: a web2 account pays its MANA with no wallet
    let trade = derive(wearable_resale_facts(
        &b,
        web2(&b),
        b.reseller,
        ItemKind::Wearable,
    ));
    assert_eq!(eligibility(&trade).allowed, vec![Mana]);
    assert_eq!(eligibility(&trade).guidance, None);
    // a legacy order is the buyer's own transaction: a wallet, and its gas on Polygon too
    let legacy = derive(polygon_legacy_order_facts(&b, web2(&b)));
    assert_eq!(eligibility(&legacy).allowed, vec![Mana]);
    assert_eq!(
        eligibility(&legacy).guidance,
        Some(WalletGuidance {
            chain_id: ChainId::POLYGON,
            native_gas_required: true,
            account: Some(b.buyer)
        })
    );
    // a web3 wallet sends it itself: no guidance
    let web3 = derive(polygon_legacy_order_facts(
        &b,
        Session::Web3 { wallet: b.buyer },
    ));
    assert_eq!(eligibility(&web3).guidance, None);
}

fn buy_resale_call(b: &Book) -> ExternalCall {
    ExternalCall::LegacyExecuteOrder {
        venue: b.legacy,
        nft: b.collection,
        token_id: n(TOKEN),
        price: ManaWei::from_mana(20),
    }
}

#[test]
fn mana_operations_and_signed_out_spends() {
    let b = book();
    let parcel = derive(parcel_resale_facts(&b, web2(&b)));
    let direct = SettlementOperation::Mana {
        call: ExternalCall::LegacyExecuteOrder {
            venue: b.eth_legacy,
            nft: b.land,
            token_id: n(TOKEN),
            price: ManaWei::from_mana(4000),
        },
    };
    assert_eq!(guard_credit_spend(&parcel, &direct), Ok(()));
    assert_eq!(
        eligibility(&parcel).guidance,
        Some(WalletGuidance {
            chain_id: ChainId::ETHEREUM,
            native_gas_required: true,
            account: Some(b.buyer)
        })
    );
    let signed_out = derive(store_mint_facts(&b, Session::SignedOut, ItemKind::Wearable));
    assert_eq!(
        eligibility(&signed_out).reasons,
        vec![Reason::CreditsFirst, Reason::SignInForCredits]
    );
    assert_eq!(
        guard_credit_spend(&signed_out, &authorize(ChainId::POLYGON)),
        Err(Refusal::NotSignedIn)
    );
    let web2_line = derive(store_mint_facts(&b, web2(&b), ItemKind::Wearable));
    assert_eq!(
        guard_credit_spend(&web2_line, &authorize(ChainId::ETHEREUM)),
        Err(Refusal::CreditsChainUnsupported {
            chain_id: ChainId::ETHEREUM
        })
    );
    assert_eq!(
        guard_credit_spend(&web2_line, &authorize(ChainId::POLYGON)),
        Ok(())
    );
    let mixed_targets = [
        web2_line.clone(),
        derive(creator_order_facts(&b, web2(&b), ItemKind::Wearable)),
    ];
    assert_eq!(
        guard_group_credit_spend(&mixed_targets, &authorize(ChainId::POLYGON)),
        Err(Refusal::MixedGroup),
        "one credit covers one external call"
    );
    assert_eq!(
        guard_group_credit_spend(&[], &authorize(ChainId::POLYGON)),
        Err(Refusal::EmptyGroup)
    );
}

#[test]
fn missing_facts_make_a_purchase_unavailable_not_mana_only() {
    let b = book();
    let mut facts = store_mint_facts(&b, web3(&b), ItemKind::Wearable);
    facts.item = Lookup::Unknown;
    assert_eq!(
        Authoritative::derive(facts),
        Err(Refusal::Incomplete {
            missing: MissingFact::CollectionItem
        })
    );
    let mut facts = store_mint_facts(&b, web3(&b), ItemKind::Wearable);
    facts.contract = Lookup::Unknown;
    assert_eq!(
        Authoritative::derive(facts),
        Err(Refusal::Incomplete {
            missing: MissingFact::ContractRegistry
        })
    );
    let mut facts = store_mint_facts(&b, web3(&b), ItemKind::Wearable);
    facts.item = Lookup::Absent;
    assert!(matches!(
        Authoritative::derive(facts),
        Err(Refusal::UnknownItem { .. })
    ));
    let mut facts = store_mint_facts(&b, web3(&b), ItemKind::Wearable);
    facts.item = Lookup::Found(ItemRecord {
        item_id: n(ITEM + 9),
        ..item_record(&b, ChainId::POLYGON, ItemKind::Wearable)
    });
    assert!(matches!(
        Authoritative::derive(facts),
        Err(Refusal::RecordMismatch { .. })
    ));
    assert_eq!(
        Authoritative::derive(name_registration_facts(&b, web3(&b), Lookup::Unknown)),
        Err(Refusal::Incomplete {
            missing: MissingFact::NameRegistry
        })
    );
    let mut on_land = name_registration_facts(&b, web3(&b), Lookup::Absent);
    let Offer::NameRegistration { registrar, .. } = &mut on_land.offer else {
        unreachable!()
    };
    *registrar = at(ChainId::ETHEREUM, b.land);
    let asset = AssetId::name(at(ChainId::ETHEREUM, b.land), &label());
    for (role, want) in [
        (
            Lookup::Found(ContractRole::Land),
            Err(Refusal::NotARegistrar { asset }),
        ),
        (Lookup::Absent, Err(Refusal::NotARegistrar { asset })),
        (
            Lookup::Unknown,
            Err(Refusal::Incomplete {
                missing: MissingFact::ContractRegistry,
            }),
        ),
    ] {
        let facts = Facts {
            contract: role.clone(),
            ..on_land.clone()
        };
        assert_eq!(
            Authoritative::derive(facts),
            want,
            "a registration reads the registry role of its registrar: {role:?}"
        );
    }
    let mut resale = wearable_resale_facts(&b, web3(&b), b.reseller, ItemKind::Wearable);
    resale.contract = Lookup::Unknown;
    let line = derive(resale);
    assert_eq!(
        eligibility(&line).allowed,
        vec![Mana],
        "a resale needs no index to stay MANA only"
    );
}

#[test]
fn bundles_foreign_contracts_and_l1_mints_are_mana_only() {
    let b = book();
    let bundle = derive(Facts {
        session: web3(&b),
        offer: Offer::Trade {
            trade: trade(
                &b,
                b.marketplace,
                b.creator,
                vec![collection_item(&b), collection_item(&b)],
            ),
            coupon: None,
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(&b, ChainId::POLYGON, ItemKind::Wearable)),
        token: Lookup::Absent,
    });
    assert_eq!(eligibility(&bundle).reasons, vec![Reason::Bundle]);
    assert_eq!(
        eligibility(&derive(foreign_mint_facts(&b, web3(&b)))).reasons,
        vec![Reason::NotDecentralandItem]
    );
    let l1_mint = derive(Facts {
        session: web3(&b),
        offer: Offer::StoreMint {
            venue: at(ChainId::ETHEREUM, synthetic(0x5701)),
            collection: b.collection,
            item_id: n(ITEM),
            price: ManaWei::from_mana(12),
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(&b, ChainId::ETHEREUM, ItemKind::Wearable)),
        token: Lookup::Absent,
    });
    assert_eq!(
        eligibility(&l1_mint).reasons,
        vec![Reason::CreditsChainUnsupported]
    );
    let unpaid = trade(&b, b.marketplace, b.creator, vec![collection_item(&b)]);
    let no_mana = SignedTrade {
        received: vec![erc721(b.collection)],
        ..unpaid
    };
    assert!(matches!(
        Authoritative::derive(Facts {
            session: web3(&b),
            offer: Offer::Trade {
                trade: no_mana,
                coupon: None
            },
            contract: Lookup::Found(ContractRole::Collection),
            item: Lookup::Absent,
            token: Lookup::Absent,
        }),
        Err(Refusal::UnsupportedTrade { .. })
    ));
}

#[test]
fn a_mixed_cart_partitions_by_method_chain_and_contract() {
    let b = book();
    let lines = vec![
        cart(
            derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable)),
            Credits,
        ),
        cart(
            derive(wearable_resale_facts(
                &b,
                web3(&b),
                b.reseller,
                ItemKind::Wearable,
            )),
            Mana,
        ),
        cart(
            derive(store_mint_facts(&b, web3(&b), ItemKind::Emote)),
            Credits,
        ),
        cart(
            derive(name_registration_facts(&b, web3(&b), Lookup::Absent)),
            Credits,
        ),
        cart(derive(parcel_resale_facts(&b, web3(&b))), Mana),
        cart(
            derive(creator_order_facts(&b, web3(&b), ItemKind::Wearable)),
            Mana,
        ),
        cart(
            derive(name_registration_facts(&b, web3(&b), Lookup::Absent)),
            Mana,
        ),
    ];
    let groups = priced(&lines).unwrap();
    let got: Vec<(SettlementGroupKey, Vec<usize>, GroupTotal, bool)> = groups
        .into_iter()
        .map(|g| (g.key, g.lines, g.total, g.mana_remainder_allowed))
        .collect();
    let key = |method, venue: ContractRef, call| SettlementGroupKey {
        method,
        chain_id: venue.chain_id,
        contract: venue.contract,
        call,
    };
    let mana_total = |whole| GroupTotal::Mana {
        amount: ManaWei::from_mana(whole),
    };
    let name = SettlementCall::One {
        asset: AssetId::name(b.registrar, &label()),
    };
    let parcel = SettlementCall::One {
        asset: AssetId::token(ChainId::ETHEREUM, b.land, n(TOKEN)),
    };
    assert_eq!(
        got,
        vec![
            (
                key(Credits, b.store, SettlementCall::StoreBuy),
                vec![0, 2],
                GroupTotal::Credits {
                    quoted: UsdCents::new(316),
                    charged: UsdCents::new(330)
                },
                true
            ),
            (
                key(Mana, b.marketplace, SettlementCall::Accept),
                vec![1, 5],
                mana_total(4),
                false
            ),
            (
                key(Credits, b.executor, name),
                vec![3],
                GroupTotal::Credits {
                    quoted: UsdCents::new(5000),
                    charged: UsdCents::new(5000)
                },
                true
            ),
            (
                key(Mana, b.eth_legacy, parcel),
                vec![4],
                mana_total(4000),
                false
            ),
            (
                key(Mana, b.controller, name),
                vec![6],
                mana_total(100),
                false
            ),
        ]
    );
}

const EXECUTE: [u8; 4] = [0xfd, 0x16, 0x5a, 0x73];

/// The call a guarded `useCredits` would make for one credits group.
fn group_call(key: &SettlementGroupKey, lines: &[Authoritative]) -> ExternalCall {
    let venue = at(key.chain_id, key.contract);
    match key.call {
        SettlementCall::Accept | SettlementCall::AcceptWithCoupon => {
            let (trades, coupons): (Vec<SignedTrade>, Vec<Option<TradeCoupon>>) = lines
                .iter()
                .map(|line| match line.offer() {
                    Offer::Trade { trade, coupon } => (trade.clone(), *coupon),
                    other => panic!("not a trade: {other:?}"),
                })
                .unzip();
            ExternalCall::MarketplaceAccept {
                venue,
                trades,
                coupons: coupons.into_iter().flatten().collect(),
            }
        }
        SettlementCall::StoreBuy => ExternalCall::CollectionStoreBuy {
            venue,
            items: lines
                .iter()
                .map(|line| match line.offer() {
                    Offer::StoreMint {
                        collection,
                        item_id,
                        ..
                    } => StoreItem {
                        collection: *collection,
                        item_id: *item_id,
                        price: ManaWei::from_mana(12),
                    },
                    other => panic!("not a mint: {other:?}"),
                })
                .collect(),
        },
        SettlementCall::One { .. } => match lines[0].offer() {
            Offer::NameRegistration {
                label, registrar, ..
            } => ExternalCall::Custom {
                venue,
                selector: EXECUTE,
                effect: CustomEffect::NameRegistration {
                    registrar: *registrar,
                    label: label.clone(),
                },
            },
            other => panic!("no credits call settles {other:?}"),
        },
    }
}

fn coupon() -> TradeCoupon {
    TradeCoupon {
        contract: synthetic(0xc0b0),
        discount_ppm: 300_000,
    }
}

fn discounted_order_facts(b: &Book, session: Session, kind: ItemKind) -> Facts {
    Facts {
        offer: Offer::Trade {
            trade: creator_order_trade(b),
            coupon: Some(coupon()),
        },
        ..creator_order_facts(b, session, kind)
    }
}

#[test]
fn discounted_and_plain_trades_settle_in_separate_groups() {
    let b = book();
    let plain = derive(creator_order_facts(&b, web3(&b), ItemKind::Wearable));
    let discounted = derive(discounted_order_facts(&b, web3(&b), ItemKind::Emote));
    let groups = priced(&[
        cart(plain.clone(), Credits),
        cart(discounted.clone(), Credits),
        cart(plain.clone(), Credits),
    ])
    .unwrap();
    let got: Vec<(SettlementCall, Vec<usize>)> = groups
        .iter()
        .map(|g| (g.key.call, g.lines.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            (SettlementCall::Accept, vec![0, 2]),
            (SettlementCall::AcceptWithCoupon, vec![1])
        ]
    );
    assert_eq!(
        groups[0].key.contract, groups[1].key.contract,
        "same marketplace, different calls"
    );
    assert_eq!(
        guard_group_credit_spend(
            &[plain.clone(), discounted.clone()],
            &authorize(ChainId::POLYGON)
        ),
        Err(Refusal::MixedGroup),
        "one useCredits call carries one selector"
    );
    let with_coupons = |coupons| SettlementOperation::UseCredits {
        chain_id: ChainId::POLYGON,
        max_uncredited: ManaWei::ZERO,
        call: ExternalCall::MarketplaceAccept {
            venue: b.marketplace,
            trades: vec![creator_order_trade(&b)],
            coupons,
        },
    };
    assert_eq!(
        guard_credit_spend(&discounted, &with_coupons(vec![coupon()])),
        Ok(())
    );
    assert_eq!(
        guard_credit_spend(&discounted, &with_coupons(vec![])),
        Err(Refusal::WrongCall {
            asset: discounted.asset()
        }),
        "a plain accept does not settle a discounted line"
    );
    assert_eq!(
        guard_credit_spend(&plain, &with_coupons(vec![coupon()])),
        Err(Refusal::WrongCall {
            asset: plain.asset()
        })
    );
    assert!(matches!(
        guard_credit_spend(&discounted, &with_coupons(vec![coupon(), coupon()])),
        Err(Refusal::UnsupportedTrade { .. })
    ));

    let resale = Facts {
        offer: Offer::Trade {
            trade: wearable_resale_trade(&b, b.reseller),
            coupon: Some(coupon()),
        },
        ..wearable_resale_facts(&b, web3(&b), b.reseller, ItemKind::Wearable)
    };
    assert!(
        matches!(
            Authoritative::derive(resale),
            Err(Refusal::UnsupportedTrade { .. })
        ),
        "a coupon discounts collection items only"
    );
    let free = Facts {
        offer: Offer::Trade {
            trade: creator_order_trade(&b),
            coupon: Some(TradeCoupon {
                discount_ppm: TradeCoupon::PPM,
                ..coupon()
            }),
        },
        ..creator_order_facts(&b, web3(&b), ItemKind::Wearable)
    };
    assert!(matches!(
        Authoritative::derive(free),
        Err(Refusal::UnsupportedTrade { .. })
    ));
}

#[test]
fn a_credit_is_bounded_by_its_groups_quoted_need() {
    let b = book();
    let lines = [
        derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable)),
        derive(store_mint_facts(&b, web3(&b), ItemKind::Emote)),
    ];
    let signed = |value, headroom| SettlementOperation::AuthorizeCredit {
        chain_id: ChainId::POLYGON,
        value,
        sizing: sizing(headroom),
        leg: None,
    };
    let need = ManaWei::new(n(6_446_400) * n(10).pow(n(12)));
    assert_eq!(
        sizing(100).cap(UsdCents::new(316)),
        Some(need),
        "316c at $0.50 plus the 2% buffer: 6.4464 MANA"
    );
    assert_eq!(guard_group_credit_spend(&lines, &signed(need, 100)), Ok(()));
    let over = need.checked_add(ManaWei::new(n(1))).unwrap();
    assert_eq!(
        guard_group_credit_spend(&lines, &signed(over, 100)),
        Err(Refusal::CreditValueTooLarge {
            value: over,
            cap: need
        }),
        "a credit signed above its group's need"
    );
    let upstream = sizing(150).cap(UsdCents::new(316)).unwrap();
    assert_eq!(
        guard_group_credit_spend(&lines, &signed(upstream, 150)),
        Ok(())
    );
    assert_eq!(
        upstream.get() - need.get(),
        need.get() / n(2),
        "at upstream's 150% the unconsumed half of the need stays spendable by the buyer until expiry"
    );
    assert_eq!(
        CreditSizing::new(rate(), 200, 151),
        None,
        "never above upstream's headroom"
    );
    assert_eq!(
        CreditSizing::new(rate(), 200, 99),
        None,
        "never below the need"
    );
    assert_eq!(CreditSizing::new(rate(), 1_001, 100), None);
}

/// A credit for the Credits part of one line (the rest paid in MANA in the
/// same call) is that part's share of the MANA the sale moves, with no buffer:
/// with the buyer's gap it adds up to exactly the price, and the guard refuses
/// one wei more even though the whole-price cap is far above it.
#[test]
fn a_partial_credit_is_its_parts_share_of_the_lines_mana_price() {
    let b = book();
    let hat = [derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable))];
    let Ok(Quote::Credits { quoted }) = quote(&hat[0], Credits, Some(&rate())) else {
        panic!("a store mint has a credits quote");
    };
    let Ok(Quote::Mana { amount: price, .. }) = quote(&hat[0], Mana, Some(&rate())) else {
        panic!("a store mint has a MANA quote");
    };
    let (p, q) = (price.get(), U256::from(quoted.get() as u64));
    // Every part of the price in whole credits, and one that is not a multiple of ten.
    let legs: Vec<i64> = (1..=quoted.get() / 10)
        .map(|c| c * 10)
        .filter(|&c| c < quoted.get())
        .chain([quoted.get() / 2])
        .collect();
    assert!(legs.len() > 3, "{quoted} leaves several parts to check");
    for leg in legs {
        let l = U256::from(leg as u64);
        let value = partial_credit_cap(&hat, &sizing(100), UsdCents::new(leg)).unwrap();
        let gap = (p * (q - l)).div_ceil(q);
        assert_eq!(value.get(), p * l / q, "floor(price * {leg} / {quoted})");
        assert!(value.get() * q <= p * l, "never above the part's share");
        assert_eq!(value.get() + gap, p, "credit and gap are the price, {leg}");
    }

    let leg = UsdCents::new(quoted.get() / 2);
    let share = partial_credit_cap(&hat, &sizing(100), leg).unwrap();
    let signed = |value, leg| SettlementOperation::AuthorizeCredit {
        chain_id: ChainId::POLYGON,
        value,
        sizing: sizing(100),
        leg,
    };
    assert_eq!(
        guard_group_credit_spend(&hat, &signed(share, Some(leg))),
        Ok(())
    );
    let over = share.checked_add(ManaWei::new(n(1))).unwrap();
    let whole = credit_cap(&hat, &sizing(100)).unwrap();
    assert!(
        over < whole,
        "one wei over the share is still under the whole cap"
    );
    assert_eq!(
        guard_group_credit_spend(&hat, &signed(over, Some(leg))),
        Err(Refusal::CreditValueTooLarge {
            value: over,
            cap: share
        }),
        "the guard bounds a partial credit by its part, not the line"
    );
    assert_eq!(
        guard_group_credit_spend(&hat, &signed(over, None)),
        Ok(()),
        "the same value is inside a whole-price credit's bound"
    );
    for other in [
        sizing(150),
        CreditSizing::new(rate(), 0, 100).unwrap(),
        CreditSizing::new(rate(), 1_000, 150).unwrap(),
    ] {
        assert_eq!(
            partial_credit_cap(&hat, &other, leg),
            Ok(share),
            "neither the buffer nor the headroom adds to a part"
        );
    }

    let asset = hat[0].asset();
    for bad in [0, -10, quoted.get(), quoted.get() + 10] {
        let bad = UsdCents::new(bad);
        let out_of_range = Refusal::PartialCreditOutOfRange {
            asset,
            leg: bad,
            quoted,
        };
        assert_eq!(
            partial_credit_cap(&hat, &sizing(100), bad),
            Err(out_of_range.clone()),
            "{bad}"
        );
        assert_eq!(
            guard_group_credit_spend(&hat, &signed(ManaWei::ZERO, Some(bad))),
            Err(out_of_range),
            "{bad}"
        );
    }
    let two = [
        hat[0].clone(),
        derive(store_mint_facts(&b, web3(&b), ItemKind::Emote)),
    ];
    assert_eq!(
        guard_group_credit_spend(&two, &signed(ManaWei::ZERO, Some(leg))),
        Err(Refusal::GroupTooLarge { lines: 2, max: 1 }),
        "a Credits part pays one line alone"
    );
    let web2_hat = [derive(store_mint_facts(&b, web2(&b), ItemKind::Wearable))];
    assert_eq!(
        partial_credit_cap(&web2_hat, &sizing(100), leg),
        Err(Refusal::ManaRemainderNotAllowed { asset }),
        "the rest is MANA, which a web2 session cannot pay"
    );

    // A mint priced at `wei` MANA wei, with its own asset.
    let priced = |wei: U256| {
        [derive(Facts {
            offer: Offer::StoreMint {
                venue: b.store,
                collection: b.collection,
                item_id: n(ITEM),
                price: ManaWei::new(wei),
            },
            ..store_mint_facts(&b, web3(&b), ItemKind::Wearable)
        })]
    };
    // A share that floors to zero is refused: at 1e20 USD per MANA one wei is
    // a $100 quote, and ten cents of it is no wei at all.
    let dear = CreditSizing::new(ManaUsdRate::new(n(10).pow(n(20)), 0).unwrap(), 200, 100).unwrap();
    let wei = priced(n(1));
    assert_eq!(
        quote(&wei[0], Credits, Some(&dear.rate())),
        Ok(Quote::Credits {
            quoted: UsdCents::new(10_000)
        })
    );
    assert_eq!(
        partial_credit_cap(&wei, &dear, UsdCents::new(10)),
        Err(Refusal::NonPositiveQuote {
            asset: wei[0].asset()
        })
    );
    // An overflow is refused, not wrapped: at the widest rate the type takes
    // (36 decimals) the largest quote's price times its part is past U256.
    let cheap = CreditSizing::new(ManaUsdRate::new(n(1), 36).unwrap(), 200, 100).unwrap();
    let fortune = priced(n(9) * n(10).pow(n(70)));
    let Ok(Quote::Credits { quoted: huge }) = quote(&fortune[0], Credits, Some(&cheap.rate()))
    else {
        panic!("the fortune is quoted");
    };
    assert_eq!(
        partial_credit_cap(&fortune, &cheap, UsdCents::new(huge.get() - 10)),
        Err(Refusal::AmountOverflow {
            asset: fortune[0].asset()
        })
    );
}

/// A listing priced in MANA with a creator coupon: the part's share is of the
/// MANA the coupon leaves, as the contract computes it.
#[test]
fn a_partial_credit_for_a_couponed_listing_is_its_share_of_the_discounted_mana() {
    let b = book();
    // 2.5 MANA, signed in MANA (ERC-20), with the creator's 30% coupon.
    let signed = n(25) * n(10).pow(n(17));
    let order = [derive(Facts {
        offer: Offer::Trade {
            trade: SignedTrade {
                received: vec![TradeAsset {
                    asset_type: TradeAssetType::Erc20,
                    contract: b.mana,
                    value: signed,
                }],
                ..creator_order_trade(&b)
            },
            coupon: Some(coupon()),
        },
        ..creator_order_facts(&b, web3(&b), ItemKind::Wearable)
    })];
    let ppm = n(u64::from(coupon().discount_ppm));
    let kept = signed - signed * ppm / n(1_000_000);
    let Ok(Quote::Mana { amount, .. }) = quote(&order[0], Mana, Some(&rate())) else {
        panic!("a MANA listing has a MANA quote");
    };
    assert_eq!(amount.get(), kept, "price - floor(price * ppm / 1e6)");
    let Ok(Quote::Credits { quoted }) = quote(&order[0], Credits, Some(&rate())) else {
        panic!("and a credits quote");
    };
    let leg = UsdCents::new((quoted.get() / 2) / 10 * 10);
    let q = U256::from(quoted.get() as u64);
    let l = U256::from(leg.get() as u64);
    let value = partial_credit_cap(&order, &sizing(100), leg).unwrap();
    assert_eq!(value.get(), kept * l / q);
    assert_eq!(value.get() + (kept * (q - l)).div_ceil(q), kept);
}

/// The split vector: a listing of 101 MANA wei with a 10% coupon moves
/// P = 101 - floor(101 * 10%) = 91 MANA wei; quoted 30 cents, a 10-cent part.
/// The credit is C = floor(91 * 10 / 30) = 30 and the buyer's MANA
/// G = 91 - 30 = 61 = ceil(91 * 20 / 30), whatever buffer or headroom the node
/// runs with; the guard takes C and refuses C + 1.
#[test]
fn the_split_vector_is_one_credit_and_gap_whatever_the_buffer_and_headroom() {
    let b = book();
    let order = [derive(Facts {
        offer: Offer::Trade {
            trade: SignedTrade {
                received: vec![TradeAsset {
                    asset_type: TradeAssetType::Erc20,
                    contract: b.mana,
                    value: n(101),
                }],
                ..creator_order_trade(&b)
            },
            coupon: Some(TradeCoupon {
                discount_ppm: 100_000,
                ..coupon()
            }),
        },
        ..creator_order_facts(&b, web3(&b), ItemKind::Wearable)
    })];
    // 3.2e15 USD a MANA: 101 wei is $0.3232, 33 cents rounded up, 30 after the coupon.
    let rate = ManaUsdRate::new(n(3_200_000_000_000_000), 0).unwrap();
    assert_eq!(split_price(&order[0]), Ok(ManaWei::new(n(91))));
    // A line the rule splits is offered `splittable` only while the node's rollout is on.
    assert!(offered_splittable(true, &order[0]));
    assert!(!offered_splittable(false, &order[0]));
    assert_eq!(
        quote(&order[0], Credits, Some(&rate)),
        Ok(Quote::Credits {
            quoted: UsdCents::new(30)
        })
    );
    let part = UsdCents::new(10);
    for headroom in [100, 150] {
        for buffer in [0, 200, 1_000] {
            let sizing = CreditSizing::new(rate, buffer, headroom).unwrap();
            let credit = partial_credit_cap(&order, &sizing, part).unwrap();
            assert_eq!(credit, ManaWei::new(n(30)), "{buffer} bps, {headroom}%");
            let gap = n(91) - credit.get();
            assert_eq!(gap, n(61));
            assert_eq!(gap, (n(91) * n(20)).div_ceil(n(30)), "the UI's gap");
            assert!(
                credit <= credit_cap(&order, &sizing).unwrap(),
                "under the whole cap"
            );
            let signed = |value| SettlementOperation::AuthorizeCredit {
                chain_id: ChainId::POLYGON,
                value,
                sizing,
                leg: Some(part),
            };
            assert_eq!(guard_group_credit_spend(&order, &signed(credit)), Ok(()));
            assert_eq!(
                guard_group_credit_spend(&order, &signed(ManaWei::new(n(31)))),
                Err(Refusal::CreditValueTooLarge {
                    value: ManaWei::new(n(31)),
                    cap: credit
                })
            );
        }
    }
}

/// Only terms that fix the MANA the sale moves have a Credits part: a listing
/// paid in another ERC-20 than the chain's MANA, a NAME and a bundle have
/// none, refused by the same function the issuance and the guard call.
#[test]
fn a_credits_part_needs_a_line_paid_in_the_chains_mana() {
    let b = book();
    let paid_in = |token: EvmAddress| {
        [derive(Facts {
            offer: Offer::Trade {
                trade: SignedTrade {
                    received: vec![TradeAsset {
                        asset_type: TradeAssetType::Erc20,
                        contract: token,
                        value: n(25) * n(10).pow(n(17)),
                    }],
                    ..creator_order_trade(&b)
                },
                coupon: None,
            },
            ..creator_order_facts(&b, web3(&b), ItemKind::Wearable)
        })]
    };
    let mana = paid_in(b.mana);
    assert_eq!(
        split_price(&mana[0]),
        Ok(ManaWei::new(n(25) * n(10).pow(n(17))))
    );
    assert!(partial_credit_cap(&mana, &sizing(100), UsdCents::new(50)).is_ok());
    let other = paid_in(synthetic(0xe2c0));
    let not_mana = Refusal::PartialCreditUnavailable {
        asset: other[0].asset(),
        detail: "its listing is not paid in the chain's MANA",
    };
    assert_eq!(split_price(&other[0]), Err(not_mana.clone()));
    assert_eq!(
        partial_credit_cap(&other, &sizing(100), UsdCents::new(50)),
        Err(not_mana.clone())
    );
    assert_eq!(
        guard_group_credit_spend(
            &other,
            &SettlementOperation::AuthorizeCredit {
                chain_id: ChainId::POLYGON,
                value: ManaWei::ZERO,
                sizing: sizing(100),
                leg: Some(UsdCents::new(50)),
            }
        ),
        Err(not_mana)
    );
    let name = derive(name_facts(
        &b,
        web3(&b),
        NameLabel::parse("alice").unwrap(),
        Lookup::Absent,
    ));
    assert_eq!(
        split_price(&name),
        Err(Refusal::PartialCreditUnavailable {
            asset: name.asset(),
            detail: "a NAME registration is paid whole",
        })
    );
    let bundle = derive(Facts {
        session: web3(&b),
        offer: Offer::Trade {
            trade: SignedTrade {
                received: vec![TradeAsset {
                    asset_type: TradeAssetType::Erc20,
                    contract: b.mana,
                    value: n(10).pow(n(18)),
                }],
                ..trade(
                    &b,
                    b.marketplace,
                    b.creator,
                    vec![collection_item(&b), collection_item(&b)],
                )
            },
            coupon: None,
        },
        contract: Lookup::Found(ContractRole::Collection),
        item: Lookup::Found(item_record(&b, ChainId::POLYGON, ItemKind::Wearable)),
        token: Lookup::Absent,
    });
    assert_eq!(
        split_price(&bundle),
        Err(Refusal::PartialCreditUnavailable {
            asset: bundle.asset(),
            detail: "a bundle is paid whole",
        })
    );
    let mint = derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable));
    assert!(
        split_price(&mint).is_ok(),
        "a store mint is paid in MANA by its store"
    );
}

/// A USD-pegged line has no Credits part: its MANA is only fixed when the
/// marketplace reads its feed at settlement, so no share can be signed now.
#[test]
fn a_usd_pegged_line_is_refused_a_credits_part() {
    let b = book();
    let pegged = [derive(Facts {
        offer: Offer::Trade {
            trade: SignedTrade {
                received: vec![TradeAsset {
                    asset_type: TradeAssetType::UsdPeggedMana,
                    contract: b.mana,
                    value: n(100) * n(10).pow(n(16)),
                }],
                ..creator_order_trade(&b)
            },
            coupon: None,
        },
        ..creator_order_facts(&b, web3(&b), ItemKind::Wearable)
    })];
    let refused = Refusal::PartialCreditUnavailable {
        asset: pegged[0].asset(),
        detail: "its price is set in USD, so its MANA is only known at settlement",
    };
    assert_eq!(split_price(&pegged[0]), Err(refused.clone()));
    let at_feed =
        sizing(100).with_settlement_rate(ManaUsdRate::parse_usd_per_mana("0.55").unwrap());
    for sizing in [sizing(100), at_feed] {
        assert_eq!(
            partial_credit_cap(&pegged, &sizing, UsdCents::new(40)),
            Err(refused.clone())
        );
        assert_eq!(
            guard_group_credit_spend(
                &pegged,
                &SettlementOperation::AuthorizeCredit {
                    chain_id: ChainId::POLYGON,
                    value: ManaWei::ZERO,
                    sizing,
                    leg: Some(UsdCents::new(40)),
                }
            ),
            Err(refused.clone())
        );
    }
    assert!(
        credit_cap(&pegged, &sizing(100)).is_ok(),
        "its whole price still has a credit"
    );
}

#[test]
fn two_name_registrations_are_two_credits_groups() {
    let b = book();
    let alice = derive(name_facts(
        &b,
        web3(&b),
        NameLabel::parse("alice").unwrap(),
        Lookup::Absent,
    ));
    let bobby = derive(name_facts(
        &b,
        web3(&b),
        NameLabel::parse("bobby").unwrap(),
        Lookup::Absent,
    ));
    let groups = priced(&[cart(alice.clone(), Credits), cart(bobby.clone(), Credits)]).unwrap();
    assert_eq!(
        groups.iter().map(|g| g.lines.clone()).collect::<Vec<_>>(),
        vec![vec![0], vec![1]]
    );
    assert_eq!(
        groups[0].key.call,
        SettlementCall::One {
            asset: alice.asset()
        }
    );
    assert_eq!(
        guard_group_credit_spend(
            &[alice.clone(), bobby.clone()],
            &authorize(ChainId::POLYGON)
        ),
        Err(Refusal::MixedGroup),
        "one executor call registers one label, so one credit never covers two"
    );
}

#[test]
fn the_partition_and_the_use_credits_guard_agree_for_every_group_shape() {
    let b = book();
    let lines = [
        derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable)),
        derive(creator_order_facts(&b, web3(&b), ItemKind::Wearable)),
        derive(name_facts(
            &b,
            web3(&b),
            NameLabel::parse("alice").unwrap(),
            Lookup::Absent,
        )),
        derive(discounted_order_facts(&b, web3(&b), ItemKind::Wearable)),
        derive(store_mint_facts(&b, web3(&b), ItemKind::Emote)),
        derive(creator_order_facts(&b, web3(&b), ItemKind::Emote)),
        derive(name_facts(
            &b,
            web3(&b),
            NameLabel::parse("bobby").unwrap(),
            Lookup::Absent,
        )),
        derive(discounted_order_facts(&b, web3(&b), ItemKind::Emote)),
    ];
    let cart_lines: Vec<CartLine> = lines
        .iter()
        .map(|line| cart(line.clone(), Credits))
        .collect();
    let groups = priced(&cart_lines).unwrap();
    assert_eq!(
        groups.len(),
        5,
        "store, plain accept, discounted accept, and one per NAME"
    );
    let members = |group: &SettlementGroup| -> Vec<Authoritative> {
        group.lines.iter().map(|&i| lines[i].clone()).collect()
    };
    for group in &groups {
        let group_lines = members(group);
        let case = format!("{:?}", group.key);
        let GroupTotal::Credits { quoted, .. } = group.total else {
            panic!("a credits group: {case}")
        };
        let exact = SettlementOperation::AuthorizeCredit {
            chain_id: group.key.chain_id,
            value: sizing(100).cap(quoted).unwrap(),
            sizing: sizing(100),
            leg: None,
        };
        assert_eq!(
            guard_group_credit_spend(&group_lines, &exact),
            Ok(()),
            "{case}"
        );
        let spend = SettlementOperation::UseCredits {
            chain_id: group.key.chain_id,
            max_uncredited: ManaWei::ZERO,
            call: group_call(&group.key, &group_lines),
        };
        assert_eq!(
            guard_group_credit_spend(&group_lines, &spend),
            Ok(()),
            "{case}"
        );
    }
    for (i, one) in groups.iter().enumerate() {
        for other in &groups[i + 1..] {
            let merged: Vec<Authoritative> =
                members(one).into_iter().chain(members(other)).collect();
            assert_eq!(
                guard_group_credit_spend(&merged, &authorize(ChainId::POLYGON)),
                Err(Refusal::MixedGroup),
                "{:?} + {:?}",
                one.key,
                other.key
            );
        }
    }
}

/// A group with a USD-pegged line is sized at the feed its marketplace
/// settles that line at, bounded by the cap its quote allowed before; a
/// MANA-priced line keeps its quoted cents at the quote rate. The cents
/// debited never change.
#[test]
fn a_usd_pegged_line_is_sized_at_the_settlement_feed_within_the_reference_cap() {
    let b = book();
    let order_with = |received: TradeAsset, coupon: Option<TradeCoupon>| {
        derive(Facts {
            offer: Offer::Trade {
                trade: SignedTrade {
                    received: vec![received],
                    ..creator_order_trade(&b)
                },
                coupon,
            },
            ..creator_order_facts(&b, web3(&b), ItemKind::Wearable)
        })
    };
    let usd = |cents: u64| TradeAsset {
        asset_type: TradeAssetType::UsdPeggedMana,
        contract: b.mana,
        value: n(cents) * n(10).pow(n(16)),
    };
    let mana = |milli: u64| TradeAsset {
        asset_type: TradeAssetType::Erc20,
        contract: b.mana,
        value: n(milli) * n(10).pow(n(15)),
    };
    let wei = |milli: u64| ManaWei::new(n(milli) * n(10).pow(n(15)));
    let exact = |v: u64| ManaWei::new(n(v));
    let feed = |usd_per_mana: &str| ManaUsdRate::parse_usd_per_mana(usd_per_mana).unwrap();
    let at = |headroom: u32, usd_per_mana: &str| {
        sizing(headroom).with_settlement_rate(feed(usd_per_mana))
    };

    // USD 1 + 10 MANA, quote rate 0.50, feed 1.00: 600 cents quoted, need
    // 1 + 10 MANA, cap 11.22, under the 12.24 the quote allowed.
    let mixed = [order_with(usd(100), None), order_with(mana(10_000), None)];
    let cents: Vec<_> = mixed
        .iter()
        .map(|line| quote(line, Credits, Some(&rate())))
        .collect();
    assert_eq!(
        cents,
        vec![
            Ok(Quote::Credits {
                quoted: UsdCents::new(100)
            }),
            Ok(Quote::Credits {
                quoted: UsdCents::new(500)
            }),
        ],
        "600 cents quoted either way"
    );
    assert_eq!(credit_cap(&mixed, &at(100, "1")), Ok(wei(11_220)));
    assert_eq!(
        credit_cap(&mixed, &sizing(100)),
        Ok(wei(12_240)),
        "without a feed: the 600 cents at the quote rate, as before"
    );
    let signed = |value, sizing| SettlementOperation::AuthorizeCredit {
        chain_id: ChainId::POLYGON,
        value,
        sizing,
        leg: None,
    };
    assert_eq!(
        guard_group_credit_spend(&mixed, &signed(wei(11_220), at(100, "1"))),
        Ok(())
    );
    let over = wei(11_220).checked_add(ManaWei::new(n(1))).unwrap();
    assert_eq!(
        guard_group_credit_spend(&mixed, &signed(over, at(100, "1"))),
        Err(Refusal::CreditValueTooLarge {
            value: over,
            cap: wei(11_220)
        }),
        "the guard checks the same bound the sizing signed"
    );

    // $1 alone, quote 0.50: the reference cap is 2.04 MANA.
    let pegged = [order_with(usd(100), None)];
    assert_eq!(credit_cap(&pegged, &sizing(100)), Ok(wei(2_040)));
    // A feed a little below the quote: the need (2.0202) fits, and the
    // buffered need (2.0606) is held to the reference.
    assert_eq!(
        credit_cap(&pegged, &at(100, "0.495")),
        Ok(wei(2_040)),
        "the feed spends part of the margin, never more than the reference"
    );
    // Further below: the need itself (2.2222) is above the reference.
    assert_eq!(
        credit_cap(&pegged, &at(100, "0.45")),
        Err(Refusal::SettlementNeedAboveReference {
            need: exact(2_222_222_222_222_222_222),
            reference: wei(2_040),
        }),
        "a credit already short at the feed is not signed"
    );
    assert_eq!(
        guard_group_credit_spend(&pegged, &signed(wei(2_040), at(100, "0.45"))),
        Err(Refusal::SettlementNeedAboveReference {
            need: exact(2_222_222_222_222_222_222),
            reference: wei(2_040),
        }),
        "the guard refuses it too"
    );
    // A feed above the quote: a smaller cap (1.8181 * 1.02, flooring).
    assert_eq!(
        credit_cap(&pegged, &at(100, "0.55")),
        Ok(exact(1_854_545_454_545_454_544))
    );
    // An explicit headroom of 150 lifts the reference (3.06) and the
    // buffered need (3.3999) is held to it.
    assert_eq!(credit_cap(&pegged, &at(150, "0.45")), Ok(wei(3_060)));
    // A feed answering almost nothing cannot lift the credit past the quote.
    assert!(matches!(
        credit_cap(
            &pegged,
            &sizing(100).with_settlement_rate(ManaUsdRate::new(n(1), 18).unwrap())
        ),
        Err(Refusal::SettlementNeedAboveReference { .. })
    ));

    // A coupon applies to the USD amount before the conversion, as the
    // contract does: $1.01 at 33.3333% off, feed 0.60, no buffer. Converting
    // first and discounting after would give one wei more.
    let couponed = [order_with(
        usd(101),
        Some(TradeCoupon {
            discount_ppm: 333_333,
            ..coupon()
        }),
    )];
    let unbuffered = CreditSizing::new(rate(), 0, 100)
        .unwrap()
        .with_settlement_rate(feed("0.6"));
    assert_eq!(
        credit_cap(&couponed, &unbuffered),
        Ok(exact(1_122_222_783_333_333_333)),
        "floor((1.01e18 - floor(1.01e18 * 333333 / 1e6)) * 1e18 / 0.6e18)"
    );

    assert_eq!(at(100, "0.45").recorded_rate(), feed("0.45"));
    assert_eq!(sizing(100).recorded_rate(), rate());
}

#[test]
fn quotes_come_from_the_offer_and_the_rate_only() {
    let b = book();
    let usd = |cents: u64| TradeAsset {
        asset_type: TradeAssetType::UsdPeggedMana,
        contract: b.mana,
        value: n(cents) * n(10).pow(n(16)),
    };
    let order_with = |received: TradeAsset, coupon| {
        derive(Facts {
            offer: Offer::Trade {
                trade: SignedTrade {
                    received: vec![received],
                    ..creator_order_trade(&b)
                },
                coupon,
            },
            ..creator_order_facts(&b, web3(&b), ItemKind::Wearable)
        })
    };
    let credits = |cents| {
        Ok(Quote::Credits {
            quoted: UsdCents::new(cents),
        })
    };
    let mana_wei = |milli: u64| {
        Ok(Quote::Mana {
            amount: ManaWei::new(n(milli) * n(10).pow(n(15))),
            usd_cents: None,
        })
    };
    // A USD-pegged trade's MANA quote also carries its USD price: the cents its
    // credits quote is, from the same function.
    let pegged_mana = |milli: u64, cents| {
        Ok(Quote::Mana {
            amount: ManaWei::new(n(milli) * n(10).pow(n(15))),
            usd_cents: Some(UsdCents::new(cents)),
        })
    };
    let usd_cents_of = |q: Result<Quote, Refusal>| match q {
        Ok(Quote::Mana { usd_cents, .. }) => usd_cents,
        other => panic!("a MANA quote: {other:?}"),
    };

    let pegged = order_with(usd(100), None);
    assert_eq!(
        quote(&pegged, Credits, None),
        credits(100),
        "a USD-pegged trade's credit price is its signed amount"
    );
    assert_eq!(
        quote(&pegged, Mana, Some(&rate())),
        pegged_mana(2_000, 100),
        "$1 at $0.50 per MANA, and its $1"
    );
    assert_eq!(
        quote(&pegged, Mana, None),
        Err(Refusal::Incomplete {
            missing: MissingFact::ManaUsdRate
        })
    );
    let odd = order_with(
        TradeAsset {
            value: n(1_234_500_000_000_000_000),
            ..usd(0)
        },
        None,
    );
    assert_eq!(quote(&odd, Credits, None), credits(124), "cents round up");
    assert_eq!(
        usd_cents_of(quote(&odd, Mana, Some(&rate()))),
        Some(UsdCents::new(124)),
        "the MANA quote's cents round up as the credits quote's do"
    );

    let legacy = order_with(
        TradeAsset {
            asset_type: TradeAssetType::Erc20,
            contract: b.mana,
            value: n(3) * n(10).pow(n(18)),
        },
        None,
    );
    assert_eq!(
        quote(&legacy, Mana, None),
        mana_wei(3_000),
        "a trade priced in MANA carries no USD price"
    );
    assert_eq!(quote(&legacy, Credits, Some(&rate())), credits(150));

    let discounted = order_with(usd(100), Some(coupon()));
    assert_eq!(
        quote(&discounted, Credits, None),
        credits(70),
        "the coupon lowers the signed price at settlement"
    );
    assert_eq!(
        quote(&discounted, Mana, Some(&rate())),
        pegged_mana(1_400, 70),
        "the coupon lowers the USD price it carries too"
    );

    // The coupon applies to the signed USD amount first, as the contract does
    // (`amount - floor(amount * ppm / 1e6)`), and only that converts: 7 USD-wei
    // at $0.30 and 50% off is 4 USD-wei, so 13 MANA-wei; converting first and
    // discounting after would quote 12 (floor(70 / 3) = 23, then ceil(11.5)).
    let half = TradeCoupon {
        discount_ppm: 500_000,
        ..coupon()
    };
    let tiny = order_with(
        TradeAsset {
            value: n(7),
            ..usd(0)
        },
        Some(half),
    );
    let thirty_cents = ManaUsdRate::new(n(30_000_000), 8).unwrap();
    let Ok(Quote::Credits { quoted: tiny_cents }) = quote(&tiny, Credits, None) else {
        panic!("a USD-pegged trade has a credits quote");
    };
    assert_eq!(
        quote(&tiny, Mana, Some(&thirty_cents)),
        Ok(Quote::Mana {
            amount: ManaWei::new(n(13)),
            usd_cents: Some(tiny_cents)
        })
    );

    let mint = derive(store_mint_facts(&b, web3(&b), ItemKind::Wearable));
    assert_eq!(quote(&mint, Credits, Some(&rate())), credits(115));
    assert_eq!(
        quote(&mint, Mana, None),
        mana_wei(2_300),
        "a mint carries no USD price"
    );
    let name = derive(name_registration_facts(&b, web3(&b), Lookup::Absent));
    assert_eq!(
        quote(&name, Credits, Some(&rate())),
        credits(5000),
        "100 MANA at $0.50"
    );

    let resale = derive(wearable_resale_facts(
        &b,
        web3(&b),
        b.reseller,
        ItemKind::Wearable,
    ));
    assert!(matches!(
        quote(&resale, Credits, Some(&rate())),
        Err(Refusal::MethodNotAllowed { .. })
    ));
    assert_eq!(
        usd_cents_of(quote(&resale, Mana, Some(&rate()))),
        Some(UsdCents::new(100)),
        "a USD-pegged resale paid in MANA carries its $1, though it offers no credits"
    );
    assert_eq!(
        usd_cents_of(quote(&name, Mana, Some(&rate()))),
        None,
        "a NAME carries no USD price"
    );
    let parcel = derive(parcel_resale_facts(&b, web3(&b)));
    assert_eq!(
        usd_cents_of(quote(&parcel, Mana, Some(&rate()))),
        None,
        "a legacy order carries no USD price"
    );
    assert_eq!(
        priced(&[cart(mint.clone(), Credits), cart(pegged, Credits)]).unwrap()[1].quotes,
        vec![Quote::Credits {
            quoted: UsdCents::new(100)
        }],
        "the partition carries the quotes it computed"
    );
}

#[test]
fn a_cart_never_reroutes_a_line() {
    let b = book();
    let web2_primary = derive(store_mint_facts(&b, web2(&b), ItemKind::Wearable));
    let groups = priced(&[
        cart(web2_primary.clone(), Credits),
        cart(
            derive(wearable_resale_facts(
                &b,
                web2(&b),
                b.reseller,
                ItemKind::Wearable,
            )),
            Mana,
        ),
    ])
    .unwrap();
    assert!(
        !groups[0].mana_remainder_allowed,
        "no MANA leg without a web3 wallet"
    );
    let mut free = store_mint_facts(&b, web2(&b), ItemKind::Wearable);
    let Offer::StoreMint { price, .. } = &mut free.offer else {
        unreachable!()
    };
    *price = ManaWei::ZERO;
    let free = derive(free);
    // A web2 account pays MANA alone on this Polygon mint (a relayed payment), in a group of its own.
    let web2_mana = priced(&[cart(web2_primary.clone(), Mana)]).unwrap();
    assert_eq!(web2_mana[0].key.method, Mana);
    // A session that can't pay MANA (signed out) is refused it, never moved to Credits.
    let signed_out_primary = derive(store_mint_facts(&b, Session::SignedOut, ItemKind::Wearable));
    let refused = priced(&[
        cart(signed_out_primary, Mana),
        cart(web2_primary.clone(), Credits),
        cart(free, Credits),
    ])
    .unwrap_err()
    .refused;
    let asset = web2_primary.asset();
    assert_eq!(
        refused,
        vec![
            LineRefusal {
                index: 0,
                refusal: Refusal::MethodNotAllowed {
                    asset,
                    method: Mana,
                    allowed: vec![Credits]
                }
            },
            LineRefusal {
                index: 2,
                refusal: Refusal::NonPositiveQuote { asset }
            },
        ]
    );
    assert_eq!(
        partition(&[cart(web2_primary.clone(), Credits)], None)
            .unwrap_err()
            .refused,
        vec![LineRefusal {
            index: 0,
            refusal: Refusal::Incomplete {
                missing: MissingFact::ManaUsdRate
            }
        }],
        "a MANA-priced mint has no credit price without the reference rate"
    );
    let many: Vec<CartLine> = (0..=MAX_CREDIT_LINES_PER_GROUP)
        .map(|_| cart(web2_primary.clone(), Credits))
        .collect();
    let refused = priced(&many).unwrap_err().refused;
    assert_eq!(refused.len(), MAX_CREDIT_LINES_PER_GROUP + 1);
    assert!(
        refused
            .iter()
            .all(|r| matches!(r.refusal, Refusal::GroupTooLarge { lines: 31, max: 30 }))
    );
}

fn u256(v: &Value) -> U256 {
    parse_decimal(v.as_str().unwrap()).unwrap()
}

fn cents(v: &Value) -> UsdCents {
    UsdCents::new(v.as_i64().unwrap())
}

#[test]
fn rounding_matches_the_pinned_upstream_vectors() {
    let v = fixture("rounding-vectors.json");
    let pairs = |name: &str| -> Vec<(i64, i64)> {
        v[name]["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c[0].as_i64().unwrap(), c[1].as_i64().unwrap()))
            .collect()
    };
    for (quoted, charged) in pairs("chargeForQuote") {
        assert_eq!(
            UsdCents::new(quoted).charge_for_quote(),
            Some(UsdCents::new(charged)),
            "{quoted}"
        );
    }
    for quoted in v["chargeForQuote"]["refused"].as_array().unwrap() {
        assert_eq!(cents(quoted).charge_for_quote(), None);
    }
    for (c, credits) in pairs("creditsCeil") {
        assert_eq!(UsdCents::new(c).credits_ceil(), credits, "ceil {c}");
    }
    for (c, credits) in pairs("creditsFloor") {
        assert_eq!(UsdCents::new(c).credits_floor(), credits, "floor {c}");
    }
    for (c, leg) in pairs("wholeCreditsFloor") {
        assert_eq!(
            UsdCents::new(c).whole_credits_floor(),
            UsdCents::new(leg),
            "leg {c}"
        );
    }
    for c in v["usdCentsToManaWei"]["cases"].as_array().unwrap() {
        let got = ManaWei::from_usd_cents(
            cents(&c["cents"]),
            u256(&c["rate"]),
            c["decimals"].as_u64().unwrap() as u8,
            c["bufferBps"].as_u64().unwrap() as u32,
        );
        assert_eq!(got, Some(ManaWei::new(u256(&c["manaWei"]))), "{c}");
    }
    for c in v["usdCentsToManaWei"]["refused"].as_array().unwrap() {
        assert_eq!(
            ManaWei::from_usd_cents(cents(&c["cents"]), u256(&c["rate"]), 8, 200),
            None,
            "{c}"
        );
    }
    for c in v["capHeadroom"]["cases"].as_array().unwrap() {
        let got = ManaWei::new(u256(&c["quotedWei"]))
            .with_cap_headroom(c["pct"].as_u64().unwrap() as u32);
        assert_eq!(got, Some(ManaWei::new(u256(&c["capWei"]))));
    }
    for c in v["manaForRemainder"]["cases"].as_array().unwrap() {
        let got = ManaWei::for_remainder(
            cents(&c["remainder"]),
            cents(&c["price"]),
            ManaWei::new(u256(&c["priceWei"])),
        );
        assert_eq!(got, Some(ManaWei::new(u256(&c["wei"]))), "{c}");
    }
    for c in v["usdWeiToCents"]["cases"].as_array().unwrap() {
        assert_eq!(
            UsdCents::from_usd_wei_ceil(u256(&c[0])),
            Some(cents(&c[1])),
            "{c}"
        );
    }
    let rate_of = |c: &Value| {
        ManaUsdRate::new(u256(&c["rate"]), c["decimals"].as_u64().unwrap() as u8).unwrap()
    };
    for c in v["manaWeiToUsdCents"]["cases"].as_array().unwrap() {
        assert_eq!(
            ManaWei::new(u256(&c["manaWei"])).usd_cents_ceil(rate_of(c)),
            Some(cents(&c["cents"])),
            "{c}"
        );
    }
    for c in v["usdWeiToManaWei"]["cases"].as_array().unwrap() {
        assert_eq!(
            ManaWei::from_usd_wei(u256(&c["usdWei"]), rate_of(c)),
            Some(ManaWei::new(u256(&c["manaWei"]))),
            "{c}"
        );
    }
    for c in v["discountedUsdCents"]["cases"].as_array().unwrap() {
        let ppm = c[1].as_u64().unwrap() as u32;
        assert_eq!(cents(&c[0]).discounted(ppm), Some(cents(&c[2])), "{c}");
    }
    assert_eq!(
        ManaUsdRate::new(n(0), 8),
        None,
        "a non-positive answer is no rate"
    );
    assert_eq!(UsdCents::from_credits(41), Some(UsdCents::new(410)));
}

#[test]
fn identities_and_the_chain_reads() {
    let reads = fixture("chain-reads.json");
    for (signature, selector) in reads["selectors"].as_object().unwrap() {
        let hash = keccak256(signature.as_bytes());
        assert_eq!(
            format!("0x{}", hex_of(&hash[..4])),
            selector.as_str().unwrap(),
            "{signature}"
        );
    }
    let expected = reads["ethereum"]["getTokenId"]["Nacho"].as_str().unwrap();
    assert_eq!(
        format!("0x{}", hex_of(&label().token_id().to_be_bytes::<32>())),
        expected
    );
    let manager = &reads["polygon"]["creditsManager"];
    assert_eq!(
        (
            manager["primarySalesAllowed"].as_bool(),
            manager["secondarySalesAllowed"].as_bool()
        ),
        (Some(true), Some(false)),
        "the shared manager agrees with the rule today; issuance still refuses a shared manager (docs/shop/CONTRACTS.md)"
    );

    let mixed = addr(
        "0x8B3A40CA1B6F5CAFC99D112A4D02E897D1FD8CC5"
            .to_lowercase()
            .as_str(),
    );
    assert_eq!(
        EvmAddress::parse("0x8B3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5").unwrap(),
        mixed
    );
    assert_eq!(
        mixed.to_string(),
        "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5"
    );
    assert!(EvmAddress::parse("8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5").is_err());
    assert!(EvmAddress::parse("0x8b3a").is_err());

    let item = AssetId::item(ChainId::POLYGON, mixed, n(ITEM));
    let token = AssetId::token(ChainId::POLYGON, mixed, n(ITEM));
    assert_ne!(
        item, token,
        "an item id and a token id with the same number are different assets"
    );
    assert_eq!(
        serde_json::to_value(item).unwrap(),
        json!({"chainId": 137, "contract": "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5", "token": {"kind": "item", "itemId": "7"}})
    );
    let back: AssetId = serde_json::from_value(serde_json::to_value(token).unwrap()).unwrap();
    assert_eq!(back, token);
    assert_eq!(
        serde_json::to_value(ManaWei::from_mana(2)).unwrap(),
        json!("2000000000000000000")
    );
    assert!(
        NameLabel::parse("a").is_err()
            && NameLabel::parse("dash-es").is_err()
            && NameLabel::parse("sixteencharacter").is_err()
    );
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
