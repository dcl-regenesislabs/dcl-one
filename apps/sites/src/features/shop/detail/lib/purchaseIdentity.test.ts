import { describe, expect, it } from "vitest";

import type { EvmAddress } from "@shop/model/address";
import type { AssetId } from "@shop/model/asset";
import { purchaseIdentity, purchaseReviewKey } from "./purchaseIdentity";

const CONTRACT = "0x00000000000000000000000000000000000000aa";
const ITEM_ROUTE = { contractAddress: CONTRACT, itemId: "3", tokenId: null };
const TOKEN_ROUTE = { contractAddress: CONTRACT, itemId: null, tokenId: "42" };
/** A primary listing of item 3 (an item route's row), or a token 42 row (`token: true`: the NFT, or a resale of it). */
const row = (chainId: number, over: Record<string, unknown> = {}) => ({ chainId, contractAddress: CONTRACT, itemId: "3", ...over });
const tokenRow = (chainId: number, over: Record<string, unknown> = {}) => row(chainId, { tokenId: "42", ...over });

describe("what a purchase from the item page buys", () => {
  it("an item route buys the shown listing's item on the listing's own chain", () => {
    expect(purchaseIdentity(ITEM_ROUTE, { listing: row(1) })).toEqual({ kind: "ready", asset: { chainId: 1, contract: CONTRACT, token: { kind: "item", itemId: "3" } } });
    expect(purchaseIdentity(ITEM_ROUTE, { listing: row(137) })).toMatchObject({ kind: "ready", asset: { chainId: 137 } });
    // Another spelling of the same item ID is the same item.
    expect(purchaseIdentity({ ...ITEM_ROUTE, itemId: "03" }, { listing: row(1) })).toMatchObject({ kind: "ready", asset: { token: { kind: "item", itemId: "3" } } });
  });

  it("an item route whose listing is a resale buys that NFT", () => {
    expect(purchaseIdentity(ITEM_ROUTE, { listing: tokenRow(137) })).toEqual({ kind: "ready", asset: { chainId: 137, contract: CONTRACT, token: { kind: "token", tokenId: "42" } } });
  });

  it("waits for the listing: nothing else names the chain", () => {
    expect(purchaseIdentity(ITEM_ROUTE, { listing: null })).toEqual({ kind: "pending" });
    expect(purchaseIdentity(TOKEN_ROUTE, {})).toEqual({ kind: "pending" });
  });

  it("refuses a listing that isn't the route's item, or is on a chain the Shop doesn't sell on", () => {
    expect(purchaseIdentity(ITEM_ROUTE, { listing: row(1, { itemId: "4" }) })).toEqual({ kind: "conflict" });
    expect(purchaseIdentity(ITEM_ROUTE, { listing: row(1, { contractAddress: "0x00000000000000000000000000000000000000bb" }) })).toEqual({ kind: "conflict" });
    expect(purchaseIdentity(ITEM_ROUTE, { listing: row(56) })).toEqual({ kind: "conflict" });
    expect(purchaseIdentity({ ...ITEM_ROUTE, contractAddress: "not-an-address" }, { listing: row(1) })).toEqual({ kind: "conflict" });
  });

  it("refuses, rather than throwing, an ID the checks accept but the asset can't take", () => {
    // BigInt reads "0x3" as 3, so it matches the listing's item; an asset ID is decimal only.
    expect(purchaseIdentity({ ...ITEM_ROUTE, itemId: "0x3" }, { listing: row(1) })).toEqual({ kind: "conflict" });
    expect(purchaseIdentity({ ...TOKEN_ROUTE, tokenId: "0x2a" }, { token: tokenRow(1) })).toEqual({ kind: "conflict" });
  });

  it("a token route buys the token on its rows' chain, and refuses rows that disagree", () => {
    expect(purchaseIdentity(TOKEN_ROUTE, { token: tokenRow(1), tokenResale: tokenRow(1) })).toEqual({ kind: "ready", asset: { chainId: 1, contract: CONTRACT, token: { kind: "token", tokenId: "42" } } });
    expect(purchaseIdentity(TOKEN_ROUTE, { tokenResale: tokenRow(137) })).toMatchObject({ kind: "ready", asset: { chainId: 137 } });
    expect(purchaseIdentity(TOKEN_ROUTE, { token: tokenRow(1), tokenResale: tokenRow(137) })).toEqual({ kind: "conflict" });
    expect(purchaseIdentity(TOKEN_ROUTE, { token: tokenRow(1, { tokenId: "43" }) })).toEqual({ kind: "conflict" });
  });
});

describe("what a purchase dialog is reviewed on", () => {
  const asset: AssetId = { chainId: 1, contract: CONTRACT as EvmAddress, token: { kind: "token", tokenId: "42" } };
  const listing = { tradeId: "trade-1", acquisition: "trade", manaWei: "4000000000000000000" };

  it("the same asset and listing at the same price is the same review", () => {
    expect(purchaseReviewKey(asset, listing)).toBe(purchaseReviewKey({ ...asset }, { ...listing }));
  });

  it("another asset, listing (trade, order or kind of sale) or price is another review", () => {
    const reviewed = purchaseReviewKey(asset, listing);
    expect(purchaseReviewKey({ ...asset, chainId: 137 }, listing)).not.toBe(reviewed);
    expect(purchaseReviewKey(asset, { ...listing, tradeId: "trade-2" })).not.toBe(reviewed);
    expect(purchaseReviewKey(asset, { ...listing, orderId: "order-1" })).not.toBe(reviewed);
    expect(purchaseReviewKey(asset, { ...listing, acquisition: "store" })).not.toBe(reviewed);
    expect(purchaseReviewKey(asset, { ...listing, manaWei: "5000000000000000000" })).not.toBe(reviewed);
    const order = { orderId: "order-1", orderPrice: "4000000000000000000000" };
    expect(purchaseReviewKey(asset, { ...order, orderPrice: "3000000000000000000000" })).not.toBe(purchaseReviewKey(asset, order));
  });

  it("nothing is reviewed without an asset to sell", () => {
    expect(purchaseReviewKey(null, listing)).toBeNull();
  });
});
