import { describe, expect, it } from "vitest";

import { createShopClient } from "../../api/shop";
import { BOOK } from "../../payment/fixtures";
import { fetchStoreMintState, fetchTradeForItem, fetchTransakOrder, fetchTransakWidgetUrl, resolveLiveCoupon } from "./api";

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

describe("the Transak widget URL", () => {
  const widget = (body: unknown) => {
    const sent: unknown[] = [];
    const client = createShopClient({
      base: "http://shop.test",
      mode: "canonical",
      signer: null,
      transport: async (request) => {
        if (new URL(request.url).pathname !== "/shop-api/v1/transak/widget-url") throw new Error("Unexpected request: " + request.url);
        sent.push(JSON.parse(request.body ?? "null"));
        return { status: 200, body: JSON.stringify(body) };
      },
    });
    return { client, sent };
  };

  it("reads the node's answer, whose data is the URL itself, and sends the options as given", async () => {
    const { client, sent } = widget({ ok: true, data: "https://global.transak.com/?sessionId=s-1" });
    expect(await fetchTransakWidgetUrl({ defaultNetwork: "polygon", fiatAmount: 50 }, client)).toBe("https://global.transak.com/?sessionId=s-1");
    expect(sent).toEqual([{ defaultNetwork: "polygon", fiatAmount: 50 }]);
  });

  it("still reads the older shapes, and refuses a page that is not Transak's over https", async () => {
    expect(await fetchTransakWidgetUrl({}, widget({ data: { widgetUrl: "https://global.transak.com/w" } }).client)).toBe("https://global.transak.com/w");
    expect(await fetchTransakWidgetUrl({}, widget({ widgetUrl: "https://transak.com/w" }).client)).toBe("https://transak.com/w");
    for (const page of [
      "http://global.transak.com/w",
      "https://evil.test/w",
      "https://transak.com.evil.test/w",
      "https://transak.com.evil.example/w",
      "https://evil.example/#.transak.com",
      "https://evil.example/?x=.transak.com",
      "https://eviltransak.com/w",
      "https://user:pass@global.transak.com/w",
      "https://user@global.transak.com/w",
      "not a url",
    ])
      await expect(fetchTransakWidgetUrl({}, widget({ ok: true, data: page }).client)).rejects.toThrow("did not return a page");
  });
});

describe("the Transak order read", () => {
  const order = (body: unknown) =>
    createShopClient({
      base: "http://shop.test",
      mode: "canonical",
      signer: null,
      transport: async (request) => {
        if (new URL(request.url).pathname !== "/shop-api/v1/transak/orders/order-1") throw new Error("Unexpected request: " + request.url);
        return { status: 200, body: JSON.stringify(body) };
      },
    });

  it("reads the order two envelopes down, as the node answers it", async () => {
    const node = {
      ok: true,
      data: {
        meta: { orderId: "order-1" },
        data: { id: "order-1", status: "COMPLETED", transactionHash: "0xabc", walletAddress: "0xAbC", errorMessage: null, isNFTOrder: false },
      },
    };
    expect(await fetchTransakOrder("order-1", order(node))).toMatchObject({ status: "COMPLETED", transactionHash: "0xabc", errorMessage: null });
  });

  it("keeps the MANA amount and the network only when they hold what can be shown", async () => {
    const read = (data: Record<string, unknown>) => fetchTransakOrder("order-1", order({ ok: true, data: { meta: { orderId: "order-1" }, data: { id: "order-1", status: "PROCESSING", ...data } } }));
    expect(await read({ cryptoAmount: 512.5, network: "polygon" })).toEqual({ status: "PROCESSING", cryptoAmount: 512.5, network: "polygon" });
    for (const cryptoAmount of [0, -1, Number.NaN, "512.5", null]) expect((await read({ cryptoAmount })).cryptoAmount).toBeUndefined();
    for (const network of ["matic", "bsc", "", null, 1]) expect((await read({ network })).network).toBeUndefined();
  });

  it("still reads a single envelope, and refuses a reply with no status", async () => {
    expect(await fetchTransakOrder("order-1", order({ ok: true, data: { id: "order-1", status: "PROCESSING" } }))).toMatchObject({ status: "PROCESSING" });
    await expect(fetchTransakOrder("order-1", order({ ok: true, data: { meta: { orderId: "order-1" } } }))).rejects.toThrow("no status");
  });
});
