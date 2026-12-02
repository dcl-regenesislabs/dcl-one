import { describe, expect, it } from "vitest";

import { createShopClient } from "../../api/shop";
import { BOOK } from "../../payment/fixtures";
import { fetchStoreMintState, fetchTradeForItem } from "./api";

const COLLECTION = BOOK.collection;
const ITEM_ID = "7";
const RESALE_WEARABLE = { contractAddress: COLLECTION, itemId: ITEM_ID, listingType: "secondary", tokenId: "42", tradeId: "resale" };
const STORE_EMOTE = { contractAddress: COLLECTION, itemId: "8", source: "legacy", acquisition: "store", manaWei: "4020000000000000000", available: 48 };

function catalog(answer: (url: URL) => unknown) {
  const calls: URL[] = [];
  const client = createShopClient({
    base: "http://shop.test",
    mode: "canonical",
    signer: null,
    transport: async (request) => {
      const url = new URL(request.url);
      calls.push(url);
      if (url.pathname !== "/shop-api/v3/catalog/unified") throw new Error("Unexpected request: " + url.pathname);
      return { status: 200, body: JSON.stringify(answer(url)) };
    },
  });
  return { client, calls };
}

describe("an item line's live trade", () => {
  it("is the creator's primary sale only: an item whose only listing is a resale has none, and no trade is read", async () => {
    const { client, calls } = catalog((url) => {
      const rows = url.searchParams.get("listingType") === "primary" ? [] : [RESALE_WEARABLE];
      return { data: rows, total: rows.length };
    });
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, client)).toBeNull();
    expect(calls.map((url) => [url.pathname, url.searchParams.get("listingType")])).toEqual([["/shop-api/v3/catalog/unified", "primary"]]);
  });

  it("never takes a row naming a token, even if a primary read returned one", async () => {
    const { client } = catalog(() => ({ data: [RESALE_WEARABLE], total: 1 }));
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, client)).toBeNull();
  });
});

describe("a store mint's live state", () => {
  /** The same item's creator trade in MANA, listed after the mint was created: newest first, it comes before the mint. */
  const LEGACY_TRADE = { contractAddress: COLLECTION, acquisition: "trade", source: "legacy" as const, tradeId: "trade-legacy-mint-item", itemId: STORE_EMOTE.itemId, manaWei: "1000000000000000000" };

  it("is found among the item's legacy rows, even when its creator's MANA trade comes first", async () => {
    const { client } = catalog((url) => ({ data: url.searchParams.get("source") === "legacy" ? [LEGACY_TRADE, STORE_EMOTE] : [LEGACY_TRADE], total: 2 }));
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
  });

  it("reads an item's listings in one page of the node's largest size when they fit", async () => {
    const rows = [...Array.from({ length: 20 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` })), STORE_EMOTE];
    const { client, calls } = catalog((url) => {
      const skip = Number(url.searchParams.get("skip") ?? 0);
      const first = Number(url.searchParams.get("first") ?? rows.length);
      return { data: rows.slice(skip, skip + first), total: rows.length };
    });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
    const asked = calls.map((url) => url.searchParams);
    expect(asked.map((q) => [q.get("first"), q.get("skip")])).toEqual([["1000", "0"]]);
  });

  it("is found behind more MANA trades than a page holds, on the page the first answer's total names", async () => {
    const rows = [...Array.from({ length: 1000 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` })), STORE_EMOTE];
    const { client, calls } = catalog((url) => {
      const skip = Number(url.searchParams.get("skip") ?? 0);
      const first = Number(url.searchParams.get("first") ?? rows.length);
      return { data: rows.slice(skip, skip + first), total: rows.length };
    });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
    const skips = calls.map((url) => url.searchParams.get("skip"));
    expect(skips).toEqual(["0", "1000"]);
  });

  it("rejects a full page that names no total, rather than calling the mint gone", async () => {
    const page = Array.from({ length: 1000 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` }));
    const { client } = catalog(() => ({ data: page }));
    await expect(fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, client)).rejects.toThrow(/total/);
  });

  it("is null when the item has no store mint any more", async () => {
    const { client } = catalog(() => ({ data: [LEGACY_TRADE], total: 1 }));
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, client)).toBeNull();
  });
});
