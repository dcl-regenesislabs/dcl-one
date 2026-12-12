// @vitest-environment jsdom
import "../test-setup";

import { describe, expect, it } from "vitest";

import { manaWei } from "@shop/model/money";
import { SIGNED_OUT, web2, web3 } from "@shop/payment/fixtures";
import { shopListingToItem, unifiedListingToItem } from "@shop/discovery/api";
import { cardEligibility, cardPrice, isSoldOutPrimary } from "@shop/discovery/cardPrice";
import { catalogRow, L1_MINT, PRIMARY_WEARABLE, RESALE_WEARABLE, STORE_EMOTE, UNPRICED_WEARABLE, saleWearable } from "./fixtures";
import { toCatalogItem, type CatalogItem } from "@shop/discovery/lib/catalogItem";

const SESSIONS = [SIGNED_OUT, web2(), web3()] as const;

describe("an eligible primary card", () => {
  it.each(SESSIONS)("shows credits as the price for %o", (session) => {
    const price = cardPrice(unifiedListingToItem(PRIMARY_WEARABLE, false), session);
    expect(price).toEqual({ kind: "credits", credits: 12, compareAt: null, mana: null });
  });

  it("adds the exact MANA of a MANA-priced mint only for a web3 wallet, credits still first", () => {
    const item = unifiedListingToItem(STORE_EMOTE, false);
    expect(cardPrice(item, web3())).toEqual({ kind: "credits", credits: 21, compareAt: null, mana: manaWei(4_020_000_000_000_000_000n) });
    expect(cardPrice(item, web2())).toMatchObject({ kind: "credits", mana: null });
    expect(cardPrice(item, SIGNED_OUT)).toMatchObject({ kind: "credits", mana: null });
  });

  it("keeps a running sale's compare-at when creator sales are on", () => {
    expect(cardPrice(unifiedListingToItem(saleWearable(), true), web2())).toMatchObject({ kind: "credits", credits: 14, compareAt: 20 });
  });

  it("states a missing credit price as unavailable and never moves to MANA", () => {
    for (const session of SESSIONS) expect(cardPrice(unifiedListingToItem(UNPRICED_WEARABLE, false), session).kind).toBe("creditsUnavailable");
    const mintWithoutCredits = { ...unifiedListingToItem(STORE_EMOTE, false), priceCredits: 0 };
    expect(cardPrice(mintWithoutCredits, web3())).toEqual({ kind: "creditsUnavailable", mana: manaWei(4_020_000_000_000_000_000n) });
  });
});

describe("a MANA-only card", () => {
  it.each(SESSIONS)("a resale never shows its feed credit figure (%o)", (session) => {
    const item = unifiedListingToItem(RESALE_WEARABLE, false);
    expect(item.priceCredits).toBe(10);
    const price = cardPrice(item, session);
    expect(price.kind).toBe("manaAtCheckout");
    expect(price).toMatchObject({ reasons: ["secondarySale"] });
  });

  it("a creator reselling a minted token is still a resale", () => {
    const item: CatalogItem = { ...unifiedListingToItem(RESALE_WEARABLE, false), seller: PRIMARY_WEARABLE.creator };
    expect(cardPrice(item, web3()).kind).toBe("manaAtCheckout");
  });

  it("a row the feed labels secondary is judged a resale even without a token id", () => {
    const item: CatalogItem = { ...unifiedListingToItem(PRIMARY_WEARABLE, false), listingType: "secondary" };
    expect(cardPrice(item, web3()).kind).toBe("manaAtCheckout");
  });

  it("a resale with an exact MANA order shows that MANA", () => {
    const item: CatalogItem = { ...unifiedListingToItem(RESALE_WEARABLE, false), manaWei: "2000000000000000000" };
    expect(cardPrice(item, web2())).toEqual({ kind: "mana", mana: manaWei(2_000_000_000_000_000_000n), reasons: ["secondarySale"] });
  });

  it("an Ethereum mint is MANA only: credits settle on Polygon", () => {
    const price = cardPrice(unifiedListingToItem(L1_MINT, false), web3());
    expect(price).toEqual({ kind: "mana", mana: manaWei(12_000_000_000_000_000_000n), reasons: ["creditsChainUnsupported"] });
  });

  it("LAND and anything not a Decentraland wearable or emote is MANA only", () => {
    const parcel: CatalogItem = { ...unifiedListingToItem(RESALE_WEARABLE, false), category: "parcel", manaWei: "4000000000000000000000" };
    expect(cardPrice(parcel, web2())).toMatchObject({ kind: "mana", reasons: expect.arrayContaining(["landOrRental", "secondarySale"]) });
    const other: CatalogItem = { ...unifiedListingToItem(PRIMARY_WEARABLE, false), category: "something" };
    expect(cardPrice(other, web3())).toMatchObject({ kind: "manaAtCheckout", reasons: ["notDecentralandItem"] });
  });
});

describe("cards with nothing to buy", () => {
  it("a primary with no stock left is sold out", () => {
    expect(cardPrice({ ...unifiedListingToItem(PRIMARY_WEARABLE, false), available: 0 }, web3()).kind).toBe("soldOut");
  });

  it("only a primary with exactly zero copies left is sold out", () => {
    expect(isSoldOutPrimary({ available: 0 })).toBe(true);
    expect(isSoldOutPrimary({ available: 1 })).toBe(false);
    expect(isSoldOutPrimary({ available: null })).toBe(false);
    expect(isSoldOutPrimary({})).toBe(false);
    expect(isSoldOutPrimary({ available: 0, tokenId: "7" })).toBe(false);
    expect(isSoldOutPrimary({ available: 0, listingType: "secondary" })).toBe(false);
  });

  it("a catalogue row not on sale is not for sale", () => {
    const item = { ...shopListingToItem(PRIMARY_WEARABLE, false), tradeId: undefined, priceCredits: 0, onSale: false };
    expect(cardPrice(item, web3()).kind).toBe("notForSale");
  });

  it("a closed mint is not for sale, even with the trade row it left behind", () => {
    // Upstream's catalogue row for a closed mint: still on sale, price "0", no credit price, its trade row kept.
    const item = toCatalogItem({ ...catalogRow(PRIMARY_WEARABLE), price: "0", priceCredits: 0 });
    expect(item.hasPrimaryListing).toBe(false);
    expect(item.tradeId).toBeTruthy();
    expect(cardPrice(item, web3()).kind).toBe("notForSale");
    expect(cardPrice({ ...item, hasPrimaryListing: undefined }, web3()).kind).toBe("creditsUnavailable");
  });
});

describe("the eligibility a card reads", () => {
  it("is null for a row that names no asset", () => {
    expect(cardEligibility({ ...unifiedListingToItem(PRIMARY_WEARABLE, false), contractAddress: "nope" }, web2())).toBeNull();
    expect(cardEligibility({ ...unifiedListingToItem(PRIMARY_WEARABLE, false), itemId: null }, web2())).toBeNull();
  });

  it("asks a web2 account for a wallet on a Polygon resale only when it's a legacy order, not a listed trade", () => {
    const trade = unifiedListingToItem(RESALE_WEARABLE, false);
    // a listed trade settles through the relayed `accept`: a web2 account pays its MANA with no wallet
    expect(cardEligibility(trade, web2())?.guidance).toBeNull();
    // with no trade it's a legacy order, the buyer's own wallet's executeOrder: a wallet, and its gas, are asked for
    expect(cardEligibility({ ...trade, tradeId: undefined }, web2())?.guidance).toMatchObject({ nativeGasRequired: true });
  });
});
