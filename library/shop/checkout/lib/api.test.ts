import { describe, expect, it } from "vitest";

import { createShopClient } from "../../api/shop";
import { BOOK } from "../../payment/fixtures";
import { fetchStoreMintState, fetchTradeForItem, resolveLiveCoupon } from "./api";

const COLLECTION = BOOK.collection;
const ITEM_ID = "7";
const PRIMARY_WEARABLE = { contractAddress: COLLECTION, itemId: ITEM_ID, source: "native", chainId: 137, listingType: "primary", tokenId: null, tradeId: "trade-primary" };
const RESALE_WEARABLE = { contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, listingType: "secondary", tokenId: "42", tradeId: "resale" };
const STORE_EMOTE = { contractAddress: COLLECTION, itemId: "8", chainId: 137, source: "legacy", acquisition: "store", manaWei: "4020000000000000000", available: 48 };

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
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client)).toBeNull();
    expect(calls.map((url) => [url.pathname, url.searchParams.get("listingType")])).toEqual([["/shop-api/v3/catalog/unified", "primary"]]);
  });

  it("never takes a row naming a token, even if a primary read returned one", async () => {
    const { client } = catalog(() => ({ data: [RESALE_WEARABLE], total: 1 }));
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client)).toBeNull();
  });
});

describe("a line's listing, read again at checkout, on its own chain", () => {
  // At an address Ethereum and Polygon share, the item's rows can list the other network's item first.
  const ethereumTwin = { ...PRIMARY_WEARABLE, chainId: 1, network: "ETHEREUM", tradeId: "trade-ethereum-twin" };

  it("a stale trade is replaced only by the line's chain's primary listing", async () => {
    const { client, calls } = catalog(() => ({ data: [ethereumTwin, PRIMARY_WEARABLE], total: 2 }));
    await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client).catch(() => null);
    const trades = calls.map((url) => url.pathname).filter((p) => p.includes("/trades/"));
    expect(trades.some((p) => p.endsWith(`/${PRIMARY_WEARABLE.tradeId}`))).toBe(true);
    expect(trades.some((p) => p.includes(ethereumTwin.tradeId))).toBe(false);
    // With only the twin listed, the line has no trade to be replaced by.
    const twinOnly = catalog(() => ({ data: [ethereumTwin], total: 1 }));
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, 137, twinOnly.client)).toBeNull();
    expect(twinOnly.calls.some((c) => c.pathname.includes("/trades/"))).toBe(false);
  });

  it("the coupon is the line's own listing's: its trade on its chain, never the twin's discount", async () => {
    const ours = { id: "coupon-ours" };
    const theirs = { id: "coupon-twin" };
    const { client } = catalog(() => ({ data: [{ ...ethereumTwin, coupon: theirs }, { ...PRIMARY_WEARABLE, coupon: ours }], total: 2 }));
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: PRIMARY_WEARABLE.tradeId }, client)).toEqual(ours);
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: "trade-gone" }, client)).toBeUndefined();
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 11_155_111 }, client)).toBeUndefined();
  });
});

describe("a line's listing, wherever it comes among the item's listings", () => {
  const twin = (i: number) => ({ ...PRIMARY_WEARABLE, chainId: 1, network: "ETHEREUM", tradeId: `trade-twin-${i}`, coupon: { id: `coupon-twin-${i}` } });
  /** The item's listings, served a page at a time with their total. */
  const paged = (rows: object[]) =>
    catalog((url) => {
        const skip = Number(url.searchParams.get("skip") ?? 0);
        const first = Number(url.searchParams.get("first") ?? rows.length);
        return { data: rows.slice(skip, skip + first), total: rows.length };
    });
  const ours = { id: "coupon-ours" };

  it("the replacement and the coupon are found sixth, behind five rows of the other network", async () => {
    const { client, calls } = paged([...Array.from({ length: 5 }, (_, i) => twin(i)), { ...PRIMARY_WEARABLE, coupon: ours }]);
    await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client).catch(() => null);
    const trades = calls.map((url) => url.pathname).filter((p) => p.includes("/trades/"));
    expect(trades).toHaveLength(1);
    expect(trades[0]!.endsWith(`/v1/trades/${PRIMARY_WEARABLE.tradeId}`)).toBe(true);
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: PRIMARY_WEARABLE.tradeId }, client)).toEqual(ours);
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137 }, client)).toEqual(ours);
  });

  it("an exact trade on a later page of its own network is read for, up to the first answer's total", async () => {
    const own = (i: number) => ({ ...PRIMARY_WEARABLE, tradeId: `trade-own-${i}`, coupon: { id: `coupon-own-${i}` } });
    const { client, calls } = paged([...Array.from({ length: 1000 }, (_, i) => own(i)), { ...PRIMARY_WEARABLE, tradeId: "trade-exact", coupon: ours }]);
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: "trade-exact" }, client)).toEqual(ours);
    expect(calls.map((url) => url.searchParams.get("skip"))).toEqual(["0", "1000"]);
    // A trade id listed nowhere: every page is read, and nothing is taken in its place.
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: "trade-nowhere" }, client)).toBeUndefined();
  });
});

describe("a store mint's live state", () => {
  /** The same item's creator trade in MANA, listed after the mint was created: newest first, it comes before the mint. */
  const LEGACY_TRADE = { contractAddress: COLLECTION, acquisition: "trade", source: "legacy" as const, tradeId: "trade-legacy-mint-item", itemId: STORE_EMOTE.itemId, manaWei: "1000000000000000000" };

  it("is found among the item's legacy rows, even when its creator's MANA trade comes first", async () => {
    const { client } = catalog((url) => ({ data: url.searchParams.get("source") === "legacy" ? [LEGACY_TRADE, STORE_EMOTE] : [LEGACY_TRADE], total: 2 }));
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
  });

  it("reads an item's listings in one page of the node's largest size when they fit", async () => {
    const rows = [...Array.from({ length: 20 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` })), STORE_EMOTE];
    const { client, calls } = catalog((url) => {
      const skip = Number(url.searchParams.get("skip") ?? 0);
      const first = Number(url.searchParams.get("first") ?? rows.length);
      return { data: rows.slice(skip, skip + first), total: rows.length };
    });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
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
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
    const skips = calls.map((url) => url.searchParams.get("skip"));
    expect(skips).toEqual(["0", "1000"]);
  });

  it("rejects a full page that names no total, rather than calling the mint gone", async () => {
    const page = Array.from({ length: 1000 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` }));
    const { client } = catalog(() => ({ data: page }));
    await expect(fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, STORE_EMOTE.chainId, client)).rejects.toThrow(/total/);
  });

  it("is the store of the line's own chain: the other network's item at a shared address has its own", async () => {
    const twin = { ...STORE_EMOTE, chainId: 1, network: "ETHEREUM", manaWei: "9000000000000000000", available: 1 };
    const { client } = catalog(() => ({ data: [twin, STORE_EMOTE], total: 2 }));
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, 1, client)).toEqual({ priceWei: twin.manaWei, available: 1 });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, 11_155_111, client)).toBeNull();
  });

  it("is null when the item has no store mint any more", async () => {
    const { client } = catalog(() => ({ data: [LEGACY_TRADE], total: 1 }));
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId, STORE_EMOTE.chainId, client)).toBeNull();
  });
});
