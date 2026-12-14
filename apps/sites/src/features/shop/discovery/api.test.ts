// @vitest-environment jsdom
import "../test-setup";

import { afterEach, describe, expect, it } from "vitest";

import { createShopClient } from "@shop/api/shop";
import {
  fetchClassicItemOrders,
  fetchItemMeta,
  fetchItemResales,
  fetchOwnedItemCount,
  fetchTokenById,
  fetchUnifiedListingForItem,
  pickItemListing,
} from "@shop/detail/api";
import {
  compactEquipped,
  fetchCatalogByIds,
  fetchCatalogItems,
  fetchCollection,
  fetchRelatedItems,
  fetchShopItems,
  fetchSuggestions,
  fetchTrendingItems,
  sanitizeCollectionName,
  shopListingToItem,
  unifiedListingToItem,
  withoutSale,
} from "@shop/discovery/api";
import { catalogClient, catalogRow, catalogTransport, COLLECTION, CREATOR, ITEM_ID, PRIMARY_WEARABLE, RESALE_WEARABLE, RESELLER, saleWearable, STORE_EMOTE, TOKEN_ID } from "./fixtures";
import { needsNotice } from "@shop/discovery/freshnessState";
import { indexUnavailable, readFreshness, readMirrorFreshness } from "@shop/discovery/freshness";
import { catalogNetwork } from "@shop/discovery/lib/catalogItem";

/** Creator sales off, as a page has them until the switch says yes. */
const OFF = () => false;

afterEach(() => {
  delete window.__SHOP_FLAGS__;
});

describe("the browse feed", () => {
  it("asks the canonical unified route for one card per item, with upstream's parameters", async () => {
    const client = catalogClient();
    const page = await fetchShopItems(
      { first: 48, skip: 48, category: "wearable", rarities: ["epic", "rare"], wearableCategories: ["hat"], minPriceCredits: 5, search: "hat", sortBy: "cheapest", onSale: true, listingType: "primary", contractAddresses: [] },
      { client, creatorSales: OFF },
    );
    const url = new URL(client.calls[0]!.url);
    expect(url.pathname).toBe("/shop-api/v3/catalog/unified");
    expect(Object.fromEntries(url.searchParams)).toEqual({
      category: "wearable",
      first: "48",
      skip: "48",
      contractAddress: "0x0000000000000000000000000000000000000000",
      rarity: "epic,rare",
      wearableCategory: "hat",
      minPriceCredits: "5",
      search: "hat",
      sortBy: "cheapest",
      onSale: "true",
      listingType: "primary",
      groupBy: "item",
    });
    expect(page.items.map((i) => i.listingCount)).toContain(2);
    expect(client.calls[0]!.signed).toBe(false);
  });

  it("goes to the /marketplace-api alias in legacy mode, same query", async () => {
    const transport = catalogTransport();
    const client = createShopClient({ base: "http://shop.test", mode: "legacy", transport, signer: null });
    await fetchTrendingItems({ first: 12, listingType: "primary" }, { client, creatorSales: OFF });
    const url = new URL(transport.calls[0]!.url);
    expect(url.pathname).toBe("/marketplace-api/v3/catalog/trending");
    expect(url.searchParams.get("includeSocialEmotes")).toBe("false");
  });

  it("maps a unified row: seconds to ms, a store mint keeps its MANA, a resale its token", () => {
    const sale = unifiedListingToItem(saleWearable(1_000_000_000_000), true);
    expect(sale.saleEndsAt).toBe((1_000_000_000 + 86_400) * 1000);
    expect(sale.compareAtCredits).toBe(20);
    const mint = unifiedListingToItem(STORE_EMOTE, true);
    expect(mint).toMatchObject({ acquisition: "store", manaWei: "4020000000000000000", tradeId: undefined, id: `${COLLECTION}-8` });
    const resale = unifiedListingToItem(RESALE_WEARABLE, true);
    expect(resale).toMatchObject({ tokenId: TOKEN_ID, listingType: "secondary", seller: RESELLER, available: undefined });
  });

  it("asks the creator-sales switch when the answer is mapped, not when the read starts", async () => {
    // As when the flags file answers while a read is in flight: the switch turns on before the answer arrives.
    let on = false;
    const answer = catalogTransport("ok", { "/v3/catalog/unified": { data: [saleWearable()], total: 1 } });
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", signer: null, transport: async (req) => ((on = true), answer(req)) });
    const page = await fetchShopItems({}, { client, creatorSales: () => on });
    expect(page.items[0]).toMatchObject({ priceCredits: 14, compareAtCredits: 20 });
  });

  it("with creator sales off (the default), erases the discount from the whole row, coupon included", () => {
    const raw = { ...saleWearable(), coupon: { id: "c" } as never };
    expect(withoutSale(raw)).toMatchObject({ priceCredits: 20, compareAtCredits: null, saleEndsAt: null, coupon: null });
    expect(shopListingToItem(raw, false)).toMatchObject({ priceCredits: 20, compareAtCredits: undefined, coupon: undefined });
  });

  it("carries the freshness the answer reports", async () => {
    const client = catalogClient("ok", { "/v3/catalog/unified": { data: [PRIMARY_WEARABLE], total: 1, freshness: { completedAt: "2026-09-25T10:00:00Z", complete: false, source: "tradesMirror" } } });
    const page = await fetchShopItems({}, { client, creatorSales: OFF });
    expect(page.meta.freshness).toEqual({ kind: "fresh", asOf: Date.parse("2026-09-25T10:00:00Z"), lagSeconds: null, complete: false, source: "tradesMirror" });
  });

  it("keeps the 503 unavailable envelope as an index that is catching up", async () => {
    const error = await fetchShopItems({}, { client: catalogClient("outage"), creatorSales: OFF }).catch((e) => e);
    expect(indexUnavailable(error)).toEqual({ kind: "unavailable", source: "itemsMirror", message: "the items mirror has no complete pass yet", configure: "MARKETPLACE_MIRRORS_ENABLED" });
    const other = await fetchShopItems({}, { client: catalogClient("error"), creatorSales: OFF }).catch((e) => e);
    expect(indexUnavailable(other)).toBeNull();
  });
});

describe("the catalogue and collections", () => {
  it("a creator's running sale shows on its own network's card only: Ethereum and Polygon contracts can share an address", async () => {
    // Item 7 on Polygon and the Ethereum item at the same address and ID; only the Ethereum one is on sale.
    const polygon = catalogRow(PRIMARY_WEARABLE);
    const ethereum = catalogRow({ ...PRIMARY_WEARABLE, chainId: 1, network: "ETHEREUM", name: "Ethereum Twin" });
    const sale = { ...PRIMARY_WEARABLE, chainId: 1, network: "ETHEREUM", listingType: "primary", priceCredits: 9, compareAtCredits: 12 };
    const client = catalogClient("ok", {
      "/v3/catalog/items": { data: [polygon, ethereum], total: 2 },
      "/v3/catalog/shop": { data: [sale], total: 1 },
    });
    const { items } = await fetchCatalogItems({ creator: CREATOR }, { client, creatorSales: () => true });
    expect(items.find((i) => i.chainId === 1)).toMatchObject({ priceCredits: 9, compareAtCredits: 12 });
    expect(items.find((i) => i.chainId === 137)).toMatchObject({ priceCredits: PRIMARY_WEARABLE.priceCredits });
    expect(items.find((i) => i.chainId === 137)?.compareAtCredits ?? null).toBeNull();
  });

  it("asks /v3/catalog/items with repeated rarities and an empty set as the zero address", async () => {
    const client = catalogClient();
    await fetchCatalogItems({ contractAddresses: [], rarities: ["epic", "rare"], isOnSale: false }, { client, creatorSales: OFF });
    const url = new URL(client.calls[0]!.url);
    expect(url.pathname).toBe("/shop-api/v3/catalog/items");
    expect(url.searchParams.getAll("rarity")).toEqual(["epic", "rare"]);
    expect(url.searchParams.getAll("contractAddress")).toEqual(["0x0000000000000000000000000000000000000000"]);
    expect(url.searchParams.get("isOnSale")).toBe("false");
  });

  it("asks the catalog-items route for a sub-category in the parameters it reads", async () => {
    const asked = async (wearableCategories: string[], category = "wearable") => {
      const client = catalogClient();
      await fetchCatalogItems({ category, wearableCategories }, { client, creatorSales: OFF });
      const p = new URL(client.calls[0]!.url).searchParams;
      return Object.fromEntries(["wearableCategory", "emoteCategory", "isWearableHead", "isWearableAccessory"].filter((k) => p.has(k)).map((k) => [k, p.getAll(k)]));
    };
    // The route reads one wearableCategory: a group goes through its flag, never as a list it would cut to one.
    expect(await asked(["head", "hair", "facial_hair", "eyes", "eyebrows", "mouth"])).toEqual({ isWearableHead: ["true"] });
    expect(await asked(["earring", "eyewear", "hat", "helmet", "mask", "tiara", "top_head"])).toEqual({ isWearableAccessory: ["true"] });
    // The Account page's Head section: the server's head list, without "head".
    expect(await asked(["eyebrows", "eyes", "facial_hair", "hair", "mouth"])).toEqual({ isWearableHead: ["true"] });
    // A list no group covers keeps its first value, never no filter at all.
    expect(await asked(["hat", "upper_body"])).toEqual({ wearableCategory: ["hat"] });
    expect(await asked(["hat"])).toEqual({ wearableCategory: ["hat"] });
    // An emote sub-category is emoteCategory: as wearableCategory the route would exclude every emote.
    expect(await asked(["dance"], "emote")).toEqual({ emoteCategory: ["dance"] });
  });

  it("returns catalogue rows by id in the ids' order, dropping unknown ones", async () => {
    const client = catalogClient();
    const items = await fetchCatalogByIds([`${COLLECTION}-3`, "0xdead-1", `${COLLECTION}-7`], { client, creatorSales: OFF });
    expect(items.map((i) => i.itemId)).toEqual(["3", "7"]);
    expect(new URL(client.calls[0]!.url).searchParams.getAll("id")).toHaveLength(3);
  });

  it("reads the collection's name and creator, sanitising a dcl:// name", async () => {
    expect(await fetchCollection(COLLECTION, { client: catalogClient(), creatorSales: OFF })).toMatchObject({ name: "Nacho Collection", creator: CREATOR });
    expect(sanitizeCollectionName("dcl://halloween_2019")).toBe("Halloween 2019");
  });

  it("answers the search box's three sections in one request", async () => {
    const client = catalogClient();
    const s = await fetchSuggestions("  nacho ", {}, { client, creatorSales: OFF });
    expect(new URL(client.calls[0]!.url).searchParams.get("search")).toBe("nacho");
    expect(s.items[0]).toMatchObject({ name: "Nacho Hat", creatorName: "Nacho" });
    expect(s.collections[0]!.name).toBe("Nacho Collection");
    expect(s.creators[0]!.address).toBe(CREATOR);
    expect(await fetchSuggestions("   ", {}, { client, creatorSales: OFF })).toEqual({ items: [], total: 0, collections: [], creators: [] });
  });

  it("compacts equipped collections-v2 urns and drops the rest", () => {
    expect(compactEquipped([`urn:decentraland:matic:collections-v2:${COLLECTION.toUpperCase().replace("0X", "0x")}:7`, "urn:decentraland:off-chain:base-avatars:BaseMale"])).toEqual([`${COLLECTION}-7`]);
  });
});

describe("a catalogue page's running sales", () => {
  const ON = () => true;
  const key = `${COLLECTION.toLowerCase()}-${ITEM_ID}`;
  /** The listings feed with a running sale on the fixture's primary wearable. */
  const saleFeed = (url: URL) => ({
    data: url.searchParams.get("items")?.split(",").includes(key) ? [{ ...PRIMARY_WEARABLE, priceCredits: 14, compareAtCredits: 20, saleEndsAt: 1_900_000_000 }] : [],
    total: 1,
  });

  it("asks the listings feed for exactly the items of an unscoped page and lays each one's sale on its row", async () => {
    const client = catalogClient("ok", { "/v3/catalog/unified": saleFeed });
    const page = await fetchCatalogItems({ search: "hat" }, { client, creatorSales: ON });
    expect(client.calls).toHaveLength(2);
    const lookup = new URL(client.calls[1]!.url);
    expect(lookup.pathname).toBe("/shop-api/v3/catalog/unified");
    expect(lookup.searchParams.get("listingType")).toBe("primary");
    expect(lookup.searchParams.get("first")).toBe("1000");
    expect(lookup.searchParams.get("items")?.split(",")).toContain(key);
    expect(page.items.find((i) => i.itemId === ITEM_ID)).toMatchObject({ priceCredits: 14, compareAtCredits: 20, saleEndsAt: 1_900_000_000_000 });
  });

  it("asks nothing more with creator sales off, whose mapping strips every sale", async () => {
    const client = catalogClient("ok", { "/v3/catalog/unified": saleFeed });
    const page = await fetchCatalogItems({ search: "hat" }, { client, creatorSales: OFF });
    expect(client.calls).toHaveLength(1);
    expect(page.items.find((i) => i.itemId === ITEM_ID)?.compareAtCredits).toBeUndefined();
  });

  it("asks nothing more for rows not for sale, which have no listing to carry a sale", async () => {
    const client = catalogClient("ok", { "/v3/catalog/unified": saleFeed });
    await fetchCatalogItems({ isOnSale: false }, { client, creatorSales: ON });
    expect(client.calls).toHaveLength(1);
  });

  it("keeps the page as it was when the lookup fails", async () => {
    const client = catalogClient("ok", { "/v3/catalog/unified": () => Promise.reject(new Error("down")) });
    const page = await fetchCatalogItems({ search: "hat" }, { client, creatorSales: ON });
    expect(page.items.find((i) => i.itemId === ITEM_ID)?.compareAtCredits).toBeUndefined();
  });

  it("keeps a row's price when the listings feed now names another trade for the item", async () => {
    // The creator replaced the listing between the two reads: the sale is the new trade's, not the row's.
    const replaced = (url: URL) => ({ ...saleFeed(url), data: saleFeed(url).data.map((l) => ({ ...l, tradeId: "trade-replacement" })) });
    const client = catalogClient("ok", { "/v3/catalog/unified": replaced });
    const page = await fetchCatalogItems({ search: "hat" }, { client, creatorSales: ON });
    const row = page.items.find((i) => i.itemId === ITEM_ID);
    expect(row).toMatchObject({ tradeId: PRIMARY_WEARABLE.tradeId, priceCredits: PRIMARY_WEARABLE.priceCredits });
    expect(row?.compareAtCredits).toBeUndefined();
  });

  it("prices only the row on the sale's chain when an Ethereum and a Polygon item share an address and an id", async () => {
    const polygon = catalogRow(PRIMARY_WEARABLE);
    const ethereum = { ...catalogRow({ ...PRIMARY_WEARABLE, tradeId: "trade-l1-7", network: "ETHEREUM", chainId: 1 }), id: "l1" };
    // The same trade id on the other chain is still not that row's listing.
    const sameTradeOtherChain = { ...catalogRow({ ...PRIMARY_WEARABLE, network: "ETHEREUM", chainId: 1 }), id: "l1-same-trade" };
    const client = catalogClient("ok", {
      "/v3/catalog/items": () => ({ data: [polygon, ethereum, sameTradeOtherChain], total: 3 }),
      "/v3/catalog/unified": saleFeed,
    });
    const page = await fetchCatalogItems({ search: "hat" }, { client, creatorSales: ON });
    expect(page.items.map((i) => [i.chainId, i.tradeId, i.priceCredits, i.compareAtCredits])).toEqual([
      [137, PRIMARY_WEARABLE.tradeId, 14, 20],
      [1, "trade-l1-7", PRIMARY_WEARABLE.priceCredits, undefined],
      [1, PRIMARY_WEARABLE.tradeId, PRIMARY_WEARABLE.priceCredits, undefined],
    ]);
  });

  it.each([
    ["an unscoped page", {}],
    ["a creator's page", { creator: CREATOR }],
  ])("lays no sale on %s when creator sales are switched off while the listings are read", async (_, scope) => {
    let on = true;
    const feed = (url: URL) => {
      on = false;
      return saleFeed(url);
    };
    const client = catalogClient("ok", { "/v3/catalog/unified": feed, "/v3/catalog/shop": (url: URL) => feed(new URL(`${url.href}&items=${key}`)) });
    const page = await fetchCatalogItems({ search: "hat", ...scope }, { client, creatorSales: () => on });
    expect(client.calls).toHaveLength(2);
    expect(page.items.find((i) => i.itemId === ITEM_ID)?.compareAtCredits).toBeUndefined();
  });

  it("still reads a creator's page from that creator's listings", async () => {
    const client = catalogClient();
    await fetchCatalogItems({ creator: CREATOR }, { client, creatorSales: ON });
    const lookup = new URL(client.calls[1]!.url);
    expect(lookup.pathname).toBe("/shop-api/v3/catalog/shop");
    expect(lookup.searchParams.get("creator")).toBe(CREATOR);
  });
});

describe("the related rail", () => {
  it("names the anchor's network, and leaves the route's default when the page doesn't know it", async () => {
    const client = catalogClient();
    await fetchRelatedItems(COLLECTION, ITEM_ID, { first: 15, listingType: "primary", network: "ETHEREUM" }, { client, creatorSales: OFF });
    await fetchRelatedItems(COLLECTION, ITEM_ID, { first: 15 }, { client, creatorSales: OFF });
    const [named, unnamed] = client.calls.map((call) => new URL(call.url).searchParams);
    expect(Object.fromEntries(named!)).toEqual({ contractAddress: COLLECTION, itemId: ITEM_ID, first: "15", listingType: "primary", network: "ETHEREUM" });
    expect(unnamed!.has("network")).toBe(false);
  });

  it("reads an item's network from its chain, else from its name", () => {
    expect(catalogNetwork({ chainId: 1, network: "MATIC" })).toBe("ETHEREUM");
    expect(catalogNetwork({ chainId: 11_155_111 })).toBe("ETHEREUM");
    expect(catalogNetwork({ chainId: 137 })).toBe("MATIC");
    expect(catalogNetwork({ chainId: 80_002 })).toBe("MATIC");
    expect(catalogNetwork({ network: "ethereum" })).toBe("ETHEREUM");
    expect(catalogNetwork({ network: "polygon" })).toBe("MATIC");
    expect(catalogNetwork({ chainId: 56, network: "BSC" })).toBeUndefined();
  });
});

describe("the detail reads", () => {
  it("prefers the creator's mint over a resale, then native over legacy", async () => {
    const listing = await fetchUnifiedListingForItem(COLLECTION, ITEM_ID, { client: catalogClient(), creatorSales: OFF });
    expect(listing).toMatchObject({ tradeId: "trade-primary-7", tokenId: undefined });
    const legacy = { ...unifiedListingToItem(PRIMARY_WEARABLE, false), source: "legacy" as const };
    const native = unifiedListingToItem(PRIMARY_WEARABLE, false);
    const resale = unifiedListingToItem(RESALE_WEARABLE, false);
    expect(pickItemListing([resale, legacy, native])).toBe(native);
    expect(pickItemListing([resale])).toBe(resale);
  });

  it("lists only an item's resales (a token and a trade each)", async () => {
    const resales = await fetchItemResales(COLLECTION, ITEM_ID, { client: catalogClient(), creatorSales: OFF });
    expect(resales.map((r) => r.tokenId)).toEqual([TOKEN_ID]);
  });

  it("keeps classic orders without a signed trade, with their exact MANA", async () => {
    const client = catalogClient("ok", {
      "/v1/orders": { data: [{ tokenId: "5", issuedId: "5", owner: RESELLER, contractAddress: COLLECTION, price: "3000000000000000000", tradeId: null, expiresAt: 0 }, { tokenId: "6", owner: RESELLER, contractAddress: COLLECTION, price: "1", tradeId: "t" }] },
    });
    expect(await fetchClassicItemOrders(COLLECTION, ITEM_ID, { client, creatorSales: OFF })).toEqual([{ tokenId: "5", issuedId: "5", seller: RESELLER, contractAddress: COLLECTION, priceWei: "3000000000000000000", expiresAt: null }]);
  });

  it("maps item metadata: utility trimmed, supply from a string, gender from body shapes", async () => {
    const meta = await fetchItemMeta(COLLECTION, ITEM_ID, { client: catalogClient(), creatorSales: OFF });
    expect(meta).toMatchObject({ utility: "Glows at night", available: 10, gender: "unisex", wearableCategory: "hat", creator: CREATOR, description: "A hat for the discerning nacho." });
  });

  it("reads an emote's description from its metadata, and none as empty", async () => {
    const row = (data: unknown) => catalogClient("ok", { "/v1/items": { data: [{ name: "Wave", data }], total: 1 } });
    const emote = await fetchItemMeta(COLLECTION, ITEM_ID, { client: row({ emote: { description: " A friendly wave. ", category: "greetings" } }), creatorSales: OFF });
    expect(emote).toMatchObject({ description: "A friendly wave.", wearableCategory: "greetings" });
    expect(await fetchItemMeta(COLLECTION, ITEM_ID, { client: row({ wearable: { category: "hat" } }), creatorSales: OFF })).toMatchObject({ description: "" });
  });

  it("finds a token only when the row matches it, and counts ownership softly", async () => {
    const client = catalogClient();
    expect(await fetchTokenById(COLLECTION, TOKEN_ID, { client, creatorSales: OFF })).toMatchObject({ tokenId: TOKEN_ID, owner: RESELLER, isOnSale: true, issuedId: "42" });
    expect(await fetchTokenById(COLLECTION, "999", { client, creatorSales: OFF })).toBeNull();
    expect(await fetchOwnedItemCount(RESELLER, COLLECTION, ITEM_ID, { client: catalogClient("error"), creatorSales: OFF })).toBe(0);
  });

  it("reads freshness from a body, a nested meta or the mirror status shape", () => {
    expect(readFreshness({ meta: { freshness: { indexedAt: 1_700_000_000, lagSeconds: 30 } } })).toEqual({ kind: "fresh", asOf: 1_700_000_000_000, lagSeconds: 30, complete: true, source: null });
    expect(readFreshness({ completedAt: null, inProgress: true })).toMatchObject({ complete: false });
    expect(readFreshness({ data: [] })).toBeNull();
  });

  it("reads a mirrored copy's as_of as its lag: a notice past the budget its node sends, none before", () => {
    const now = Date.parse("2026-10-02T12:00:00Z");
    const copy = (minutes: number, staleAfterSecs = 600) =>
      readFreshness({ as_of: new Date(now - minutes * 60_000).toISOString(), stale_after_secs: staleAfterSecs, data: [] }, now);
    expect(copy(20)).toEqual({ kind: "fresh", asOf: now - 20 * 60_000, lagSeconds: 1200, complete: true, source: null, staleAfterSeconds: 600 });
    expect(needsNotice(copy(20))).toBe(true);
    expect(needsNotice(copy(4))).toBe(false);
    expect(needsNotice(copy(20, 1800)), "a node with a longer interval").toBe(false);
    expect(needsNotice(copy(40, 1800))).toBe(true);
    expect(readFreshness({ as_of: "2026-10-02T11:00:00Z", freshness: { completedAt: "2026-10-02T11:59:00Z" } }, now)?.asOf).toBe(Date.parse("2026-10-02T11:59:00Z"));
  });

  it("reads the trades mirror's status as the listings' freshness, none when the mirror is off", () => {
    expect(readMirrorFreshness({ ok: true, data: { enabled: true, completedAt: "2026-09-25T10:00:00.000Z", inProgress: true } })).toEqual({
      kind: "fresh",
      asOf: Date.parse("2026-09-25T10:00:00.000Z"),
      lagSeconds: null,
      complete: true,
      source: "tradesMirror",
    });
    expect(readMirrorFreshness({ ok: true, data: { enabled: true, completedAt: null, inProgress: true } })).toMatchObject({ complete: false, asOf: null });
    expect(readMirrorFreshness({ ok: true, data: { enabled: false } })).toBeNull();
  });
});
