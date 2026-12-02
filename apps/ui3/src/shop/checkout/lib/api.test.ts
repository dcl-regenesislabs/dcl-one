import { describe, expect, it } from "vitest";

import { catalogClient, catalogTransport, COLLECTION, ITEM_ID, PRIMARY_WEARABLE, RESALE_WEARABLE, STORE_EMOTE } from "../../discovery/fixtures";
import { createShopClient } from "@shop/api/shop";
import { fetchStoreMintState, fetchTradeForItem, resolveLiveCoupon } from "@shop/checkout/lib/api";

describe("an item line's live trade", () => {
  it("is the creator's primary sale only: an item whose only listing is a resale has none, and no trade is read", async () => {
    const transport = catalogTransport("ok", {
      "/v3/catalog/unified": (url: URL) => {
        const rows = url.searchParams.get("listingType") === "primary" ? [] : [RESALE_WEARABLE];
        return { data: rows, total: rows.length };
      },
    });
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: null });
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client)).toBeNull();
    const asked = transport.calls.map((c) => new URL(c.url, "http://shop.test"));
    expect(asked.filter((u) => u.pathname.endsWith("/v3/catalog/unified")).every((u) => u.searchParams.get("listingType") === "primary")).toBe(true);
    expect(asked.some((u) => u.pathname.includes("/v1/trades"))).toBe(false);
  });

  it("never takes a row naming a token, even if a primary read returned one", async () => {
    const client = catalogClient("ok", { "/v3/catalog/unified": { data: [RESALE_WEARABLE], total: 1 } });
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client)).toBeNull();
  });
});

describe("a line's listing, read again at checkout, on its own chain", () => {
  // At an address Ethereum and Polygon share, the item's rows can list the other network's item first.
  const ethereumTwin = { ...PRIMARY_WEARABLE, chainId: 1, network: "ETHEREUM", tradeId: "trade-ethereum-twin" };

  it("a stale trade is replaced only by the line's chain's primary listing", async () => {
    const transport = catalogTransport("ok", { "/v3/catalog/unified": { data: [ethereumTwin, PRIMARY_WEARABLE], total: 2 } });
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: null });
    await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client).catch(() => null);
    const trades = transport.calls.map((c) => new URL(c.url, "http://shop.test").pathname).filter((p) => p.includes("/trades/"));
    expect(trades.some((p) => p.endsWith(`/${PRIMARY_WEARABLE.tradeId}`))).toBe(true);
    expect(trades.some((p) => p.includes(ethereumTwin.tradeId))).toBe(false);
    // With only the twin listed, the line has no trade to be replaced by.
    const twinOnly = catalogTransport("ok", { "/v3/catalog/unified": { data: [ethereumTwin], total: 1 } });
    expect(await fetchTradeForItem(COLLECTION, ITEM_ID, 137, createShopClient({ base: "http://shop.test", mode: "canonical", transport: twinOnly, signer: null }))).toBeNull();
    expect(twinOnly.calls.some((c) => c.url.includes("/trades/"))).toBe(false);
  });

  it("the coupon is the line's own listing's: its trade on its chain, never the twin's discount", async () => {
    const ours = { id: "coupon-ours" };
    const theirs = { id: "coupon-twin" };
    const client = catalogClient("ok", {
      "/v3/catalog/unified": { data: [{ ...ethereumTwin, coupon: theirs }, { ...PRIMARY_WEARABLE, coupon: ours }], total: 2 },
    });
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: PRIMARY_WEARABLE.tradeId! }, client)).toEqual(ours);
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: "trade-gone" }, client)).toBeUndefined();
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 11_155_111 }, client)).toBeUndefined();
  });
});

describe("a line's listing, wherever it comes among the item's listings", () => {
  const twin = (i: number) => ({ ...PRIMARY_WEARABLE, chainId: 1, network: "ETHEREUM", tradeId: `trade-twin-${i}`, coupon: { id: `coupon-twin-${i}` } });
  /** The item's listings, served a page at a time with their total. */
  const paged = (rows: object[]) =>
    catalogTransport("ok", {
      "/v3/catalog/unified": (url: URL) => {
        const skip = Number(url.searchParams.get("skip") ?? 0);
        const first = Number(url.searchParams.get("first") ?? rows.length);
        return { data: rows.slice(skip, skip + first), total: rows.length };
      },
    });
  const ours = { id: "coupon-ours" };

  it("the replacement and the coupon are found sixth, behind five rows of the other network", async () => {
    const transport = paged([...Array.from({ length: 5 }, (_, i) => twin(i)), { ...PRIMARY_WEARABLE, coupon: ours }]);
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: null });
    await fetchTradeForItem(COLLECTION, ITEM_ID, 137, client).catch(() => null);
    const trades = transport.calls.map((c) => new URL(c.url, "http://shop.test").pathname).filter((p) => p.includes("/trades/"));
    expect(trades).toHaveLength(1);
    expect(trades[0]!.endsWith(`/v1/trades/${PRIMARY_WEARABLE.tradeId}`)).toBe(true);
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: PRIMARY_WEARABLE.tradeId! }, client)).toEqual(ours);
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137 }, client)).toEqual(ours);
  });

  it("an exact trade on a later page of its own network is read for, up to the first answer's total", async () => {
    const own = (i: number) => ({ ...PRIMARY_WEARABLE, tradeId: `trade-own-${i}`, coupon: { id: `coupon-own-${i}` } });
    const transport = paged([...Array.from({ length: 1000 }, (_, i) => own(i)), { ...PRIMARY_WEARABLE, tradeId: "trade-exact", coupon: ours }]);
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: null });
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: "trade-exact" }, client)).toEqual(ours);
    expect(transport.calls.map((c) => new URL(c.url, "http://shop.test").searchParams.get("skip"))).toEqual(["0", "1000"]);
    // A trade id listed nowhere: every page is read, and nothing is taken in its place.
    expect(await resolveLiveCoupon({ contractAddress: COLLECTION, itemId: ITEM_ID, chainId: 137, tradeId: "trade-nowhere" }, client)).toBeUndefined();
  });
});

describe("a store mint's live state", () => {
  /** The same item's creator trade in MANA, listed after the mint was created: newest first, it comes before the mint. */
  const LEGACY_TRADE = { ...PRIMARY_WEARABLE, source: "legacy" as const, tradeId: "trade-legacy-mint-item", itemId: STORE_EMOTE.itemId, manaWei: "1000000000000000000" };

  it("is found among the item's legacy rows, even when its creator's MANA trade comes first", async () => {
    const transport = catalogTransport("ok", {
      "/v3/catalog/unified": (url: URL) => ({ data: url.searchParams.get("source") === "legacy" ? [LEGACY_TRADE, STORE_EMOTE] : [LEGACY_TRADE], total: 2 }),
    });
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: null });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
  });

  it("reads an item's listings in one page of the node's largest size when they fit", async () => {
    const rows = [...Array.from({ length: 20 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` })), STORE_EMOTE];
    const transport = catalogTransport("ok", {
      "/v3/catalog/unified": (url: URL) => {
        const skip = Number(url.searchParams.get("skip") ?? 0);
        const first = Number(url.searchParams.get("first") ?? rows.length);
        return { data: rows.slice(skip, skip + first), total: rows.length };
      },
    });
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: null });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
    const asked = transport.calls.map((c) => new URL(c.url, "http://shop.test").searchParams);
    expect(asked.map((q) => [q.get("first"), q.get("skip")])).toEqual([["1000", "0"]]);
  });

  it("is found behind more MANA trades than a page holds, on the page the first answer's total names", async () => {
    const rows = [...Array.from({ length: 1000 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` })), STORE_EMOTE];
    const transport = catalogTransport("ok", {
      "/v3/catalog/unified": (url: URL) => {
        const skip = Number(url.searchParams.get("skip") ?? 0);
        const first = Number(url.searchParams.get("first") ?? rows.length);
        return { data: rows.slice(skip, skip + first), total: rows.length };
      },
    });
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: null });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
    const skips = transport.calls.map((c) => new URL(c.url, "http://shop.test").searchParams.get("skip"));
    expect(skips).toEqual(["0", "1000"]);
  });

  it("rejects a full page that names no total, rather than calling the mint gone", async () => {
    const page = Array.from({ length: 1000 }, (_, i) => ({ ...LEGACY_TRADE, tradeId: `trade-legacy-${i}` }));
    const client = catalogClient("ok", { "/v3/catalog/unified": { data: page } });
    await expect(fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, STORE_EMOTE.chainId, client)).rejects.toThrow(/total/);
  });

  it("is the store of the line's own chain: the other network's item at a shared address has its own", async () => {
    const twin = { ...STORE_EMOTE, chainId: 1, network: "ETHEREUM", manaWei: "9000000000000000000", available: 1 };
    const client = catalogClient("ok", { "/v3/catalog/unified": { data: [twin, STORE_EMOTE], total: 2 } });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, STORE_EMOTE.chainId, client)).toEqual({ priceWei: STORE_EMOTE.manaWei, available: STORE_EMOTE.available });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, 1, client)).toEqual({ priceWei: twin.manaWei, available: 1 });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, 11_155_111, client)).toBeNull();
  });

  it("is null when the item has no store mint any more", async () => {
    const client = catalogClient("ok", { "/v3/catalog/unified": { data: [LEGACY_TRADE], total: 1 } });
    expect(await fetchStoreMintState(COLLECTION, STORE_EMOTE.itemId!, STORE_EMOTE.chainId, client)).toBeNull();
  });
});
