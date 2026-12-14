// from: shop@94584a5c:app/src/lib/api.ts (the catalogue feeds and their mappers), app/src/lib/collections.ts,
//       app/src/lib/rankings.ts, app/src/lib/search.ts;
//       marketplace@f3956826:webapp/src/modules/vendor/decentraland/{catalog,collection,item,nft,order,sale}/api.ts,
//       webapp/src/modules/{account,collection,contract,item,nft}/actions.ts (the FETCH_* reads)
// Licence of the Marketplace parts: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.

import type { CreatorProfile } from "@catalyst-api/market/CreatorProfile";
import type { ShopCoupon } from "@catalyst-api/market/ShopCoupon";
import type { SuggestionReason } from "@catalyst-api/market/SuggestionReason";
import { type ShopClient } from "../api/shop";
import { readFreshness, type IndexFreshness } from "./freshness";
import { catalogRowsByIds, firstRowPerKey } from "./lib/catalogRows";
import { itemIdFromUrn, itemUrn } from "../detail/lib/urn";
import { catalogCategoryParams } from "./lib/categories";
import { toCatalogItem, type CatalogItem, type CatalogNetwork, type ListingAcquisition, type ListingSource, type RawCollectionItem } from "./lib/catalogItem";
import type { QueryParams } from "../api/client";

/**
 * What a read is made with, all of it the host's: its client, whether creators' running sales show, and the caller's
 * signal. `creatorSales` is the host's creator-sales switch, asked when the answer is mapped (as it was when the read
 * asked the page itself): the switch may answer while a read is in flight. Off, a listing reads at its full price.
 */
export type Opts = { client: ShopClient; creatorSales: () => boolean; signal?: AbortSignal };
export type PageMeta = { freshness: IndexFreshness | null };
export type ItemsPage<T = CatalogItem> = { items: T[]; total: number; meta: PageMeta };

const ZERO_ADDRESS = "0x0000000000000000000000000000000000000000";

function o(opts: Opts) {
  return opts.signal ? { signal: opts.signal } : undefined;
}

type DataTotal<T> = { data?: T[]; total?: number };

export type ShopSort = "newest" | "cheapest" | "most_expensive" | "name" | "discount" | "relevance";

export type ShopListingRaw = {
  tradeId: string | null;
  listingType: "primary" | "secondary";
  contractAddress: string;
  itemId: string | null;
  tokenId: string | null;
  name: string;
  thumbnail: string;
  rarity: string;
  category: string;
  wearableCategory: string | null;
  gender?: "male" | "female" | "unisex" | null;
  creator: string;
  priceCredits: number;
  available: number;
  network: string;
  chainId: number;
  isSmart?: boolean;
  emoteLoop?: boolean | null;
  seller?: string | null;
  issuedId?: string | null;
  compareAtCredits?: number | null;
  saleEndsAt?: number | null;
  coupon?: ShopCoupon | null;
  saleUnitsLeft?: number | null;
  creatorProfile?: CreatorProfile;
};

export type UnifiedListingRaw = ShopListingRaw & { source: ListingSource; acquisition?: ListingAcquisition; manaWei?: string | null };
type ShopItemRaw = UnifiedListingRaw & { listingCount?: number };

export type UnifiedListing = CatalogItem & { source: ListingSource; acquisition: ListingAcquisition; manaWei: string | null };

export type ShopListingFilters = {
  category?: string;
  first?: number;
  skip?: number;
  contractAddress?: string;
  contractAddresses?: string[];
  itemIds?: string[];
  itemId?: string;
  creator?: string;
  /** Any of these creators (the browse page's creators filter); wins over `creator`. */
  creators?: string[];
  rarities?: string[];
  wearableCategories?: string[];
  wearableGenders?: string[];
  minPriceCredits?: number;
  maxPriceCredits?: number;
  search?: string;
  sortBy?: ShopSort;
  isSmart?: boolean;
  onSale?: boolean;
  discounted?: boolean;
  listingType?: "primary" | "secondary";
} & EmoteAttributeFilters;

/** The emote attributes both catalog routes filter on. */
export type EmoteAttributeFilters = {
  emotePlayMode?: "simple" | "loop";
  emoteHasSound?: boolean;
  emoteHasGeometry?: boolean;
};

function emoteAttributeParams({ emotePlayMode, emoteHasSound, emoteHasGeometry }: EmoteAttributeFilters): QueryParams {
  const q: QueryParams = {};
  if (emotePlayMode) q.emotePlayMode = emotePlayMode;
  if (emoteHasSound) q.emoteHasSound = "true";
  if (emoteHasGeometry) q.emoteHasGeometry = "true";
  return q;
}

function listingRowId(l: ShopListingRaw): string {
  if (l.tradeId) return l.tradeId;
  const suffix = l.tokenId ? `t${l.tokenId}` : (l.itemId ?? "");
  return `${(l.contractAddress ?? "").toLowerCase()}-${suffix}`;
}

export function withoutSale(l: ShopListingRaw): ShopListingRaw {
  if (l.compareAtCredits == null) return { ...l, saleUnitsLeft: null, coupon: null };
  return { ...l, priceCredits: l.compareAtCredits, compareAtCredits: null, saleEndsAt: null, saleUnitsLeft: null, coupon: null };
}

export function shopListingToItem(raw: ShopListingRaw, creatorSales: boolean): CatalogItem {
  const l = creatorSales ? raw : withoutSale(raw);
  return {
    id: listingRowId(l),
    tradeId: l.tradeId ?? undefined,
    listingType: l.listingType,
    name: l.name,
    creator: l.creator,
    contractAddress: l.contractAddress,
    itemId: l.itemId,
    tokenId: l.tokenId ?? undefined,
    category: l.category,
    wearableCategory: l.wearableCategory ?? undefined,
    rarity: l.rarity,
    network: l.network,
    chainId: l.chainId,
    thumbnail: l.thumbnail,
    priceCredits: l.priceCredits,
    gender: l.gender ?? null,
    isSmart: l.isSmart ?? false,
    emoteLoop: l.emoteLoop,
    available: l.listingType === "primary" ? l.available : undefined,
    seller: l.seller ?? undefined,
    issuedId: l.issuedId ?? undefined,
    compareAtCredits: l.compareAtCredits != null && l.compareAtCredits > l.priceCredits ? l.compareAtCredits : undefined,
    saleEndsAt: l.saleEndsAt != null ? l.saleEndsAt * 1000 : undefined,
    coupon: l.coupon ?? undefined,
    saleUnitsLeft: l.saleUnitsLeft ?? undefined,
    onSale: true,
    creatorProfile: l.creatorProfile ?? undefined,
  };
}

export function unifiedListingToItem(l: UnifiedListingRaw, creatorSales: boolean): UnifiedListing {
  return { ...shopListingToItem(l, creatorSales), source: l.source, acquisition: l.acquisition ?? "trade", manaWei: l.manaWei ?? null };
}

function shopItemToItem(l: ShopItemRaw, creatorSales: boolean): UnifiedListing {
  return { ...unifiedListingToItem(l, creatorSales), listingCount: l.listingCount };
}

function shopQuery(params: ShopListingFilters): QueryParams {
  const q: QueryParams = {};
  if (params.category === "wearable" || params.category === "emote") q.category = params.category;
  if (params.first != null) q.first = params.first;
  if (params.skip != null) q.skip = params.skip;
  if (params.contractAddresses) q.contractAddress = params.contractAddresses.length ? params.contractAddresses.join(",") : ZERO_ADDRESS;
  else if (params.contractAddress) q.contractAddress = params.contractAddress;
  if (params.itemIds?.length) q.items = params.itemIds.join(",");
  if (params.itemId != null) q.itemId = params.itemId;
  if (params.creators?.length) q.creator = params.creators.join(",");
  else if (params.creator) q.creator = params.creator;
  if (params.rarities?.length) q.rarity = params.rarities.join(",");
  if (params.wearableCategories?.length) q.wearableCategory = params.wearableCategories.join(",");
  if (params.wearableGenders?.length) q.wearableGender = params.wearableGenders.join(",");
  if (params.minPriceCredits != null) q.minPriceCredits = params.minPriceCredits;
  if (params.maxPriceCredits != null) q.maxPriceCredits = params.maxPriceCredits;
  if (params.search) q.search = params.search;
  if (params.sortBy) q.sortBy = params.sortBy;
  if (params.isSmart) q.isSmart = "true";
  if (params.onSale != null) q.onSale = String(params.onSale);
  if (params.discounted != null) q.discounted = String(params.discounted);
  if (params.listingType) q.listingType = params.listingType;
  return { ...q, ...emoteAttributeParams(params) };
}

export async function fetchShopListingsRaw(
  params: ShopListingFilters,
  opts: Opts,
): Promise<{ listings: ShopListingRaw[]; total: number; creatorSalesLive: boolean; meta: PageMeta }> {
  const json = await opts.client.catalog.shop<DataTotal<ShopListingRaw>>(shopQuery(params), o(opts));
  return { listings: json.data ?? [], total: json.total ?? 0, creatorSalesLive: opts.creatorSales(), meta: { freshness: readFreshness(json) } };
}

type PeggedPrice = { priceCredits: number; tradeId?: string; compareAtCredits?: number; saleEndsAt?: number };

async function peggedPrices(scope: { contractAddress: string } | { creator: string }, keyOf: (l: ShopListingRaw) => string, opts: Opts) {
  const map: Record<string, PeggedPrice> = {};
  const PAGE = 200;
  for (let skip = 0; ; skip += PAGE) {
    const { listings, total, creatorSalesLive } = await fetchShopListingsRaw({ ...scope, first: PAGE, skip, listingType: "primary" }, opts);
    for (const l of listings) {
      if (l.listingType !== "primary" || l.itemId == null) continue;
      map[keyOf(l)] = {
        priceCredits: l.priceCredits,
        ...(l.tradeId ? { tradeId: l.tradeId } : {}),
        ...(creatorSalesLive && l.compareAtCredits != null ? { compareAtCredits: l.compareAtCredits } : {}),
        ...(creatorSalesLive && l.saleEndsAt != null ? { saleEndsAt: l.saleEndsAt * 1000 } : {}),
      };
    }
    if (listings.length < PAGE || (total > 0 && skip + listings.length >= total)) break;
  }
  return map;
}

export function fetchPeggedPrimaryPrices(contractAddress: string, opts: Opts): Promise<Record<string, PeggedPrice>> {
  return peggedPrices({ contractAddress }, (l) => String(l.itemId), opts);
}

export function fetchCreatorPeggedPrimaryPrices(creator: string, opts: Opts): Promise<Record<string, PeggedPrice>> {
  return peggedPrices({ creator: creator.toLowerCase() }, (l) => `${l.contractAddress.toLowerCase()}-${l.itemId}`, opts);
}

export async function fetchListings({ first = 100, ...filters }: ShopListingFilters = {}, opts: Opts): Promise<ItemsPage> {
  const { listings, total, meta } = await fetchShopListingsRaw({ ...filters, first }, opts);
  return { items: listings.map((l) => shopListingToItem(l, opts.creatorSales())), total, meta };
}

function unifiedQuery(first: number, filters: ShopListingFilters, groupBy?: "item"): QueryParams {
  return { ...shopQuery({ ...filters, first }), ...(groupBy ? { groupBy } : {}) };
}

export async function fetchUnified({ first = 100, ...filters }: ShopListingFilters = {}, opts: Opts): Promise<ItemsPage<UnifiedListing>> {
  const json = await opts.client.catalog.unified<DataTotal<UnifiedListingRaw>>(unifiedQuery(first, filters), o(opts));
  const data = json.data ?? [];
  return { items: data.map((l) => unifiedListingToItem(l, opts.creatorSales())), total: json.total ?? data.length, meta: { freshness: readFreshness(json) } };
}

export async function fetchShopItems({ first = 100, ...filters }: ShopListingFilters = {}, opts: Opts): Promise<ItemsPage<UnifiedListing>> {
  const json = await opts.client.catalog.unified<DataTotal<ShopItemRaw>>(unifiedQuery(first, filters, "item"), o(opts));
  const data = json.data ?? [];
  return { items: data.map((l) => shopItemToItem(l, opts.creatorSales())), total: json.total ?? data.length, meta: { freshness: readFreshness(json) } };
}

/**
 * Items like the anchor, for the item page's rail. `network` names the anchor's network: Ethereum and Polygon contracts
 * can share an address, and without it the route reads Polygon's item first.
 */
export async function fetchRelatedItems(
  contractAddress: string,
  itemId: string,
  { first = 10, listingType, network }: { first?: number; listingType?: "primary" | "secondary"; network?: CatalogNetwork } = {},
  opts: Opts,
): Promise<UnifiedListing[]> {
  const json = await opts.client.catalog.related<{ data?: ShopItemRaw[] }>({ contractAddress, itemId, first, listingType, network }, o(opts));
  return (json.data ?? []).map((l) => shopItemToItem(l, opts.creatorSales()));
}

export async function fetchTrendingItems(
  { first = 12, listingType }: { first?: number; listingType?: "primary" | "secondary" } = {},
  opts: Opts,
): Promise<UnifiedListing[]> {
  const json = await opts.client.catalog.trending<{ data?: ShopItemRaw[] }>({ first, includeSocialEmotes: "false", listingType }, o(opts));
  return (json.data ?? []).map((l) => shopItemToItem(l, opts.creatorSales()));
}

export type SuggestedItem = UnifiedListing & { reason: SuggestionReason; score: number };
export type SuggestedItemsResult = { data: SuggestedItem[]; personalized: boolean; algorithm: string };

const EQUIPPED_URN = /^urn:decentraland:(?:matic|amoy):collections-v2:(0x[0-9a-f]{40}):(\d+)$/i;

export function compactEquipped(urns: string[]): string[] {
  const ids: string[] = [];
  for (const urn of urns) {
    const match = EQUIPPED_URN.exec(urn.trim());
    if (match) ids.push(`${match[1]!.toLowerCase()}-${match[2]}`);
  }
  return ids;
}

export async function fetchSuggestedItems(
  {
    address,
    seeds,
    bodyShape,
    equipped,
    exclude,
    category,
    first = 12,
  }: { address?: string; seeds?: string[]; bodyShape?: string; equipped?: string[]; exclude?: string[]; category?: string; first?: number } = {},
  opts: Opts,
): Promise<SuggestedItemsResult> {
  const q: QueryParams = { first };
  if (address) q.address = address;
  if (seeds?.length) q.seeds = seeds.join(",");
  if (bodyShape) q.bodyShape = bodyShape;
  if (equipped?.length) q.equipped = compactEquipped(equipped).join(",");
  if (exclude?.length) q.exclude = exclude.join(",");
  if (category) q.category = category;
  const json = await opts.client.catalog.suggested<{
    data?: Array<ShopItemRaw & { reason?: SuggestionReason; score?: number }>;
    personalized?: boolean;
    algorithm?: string;
  }>(q, o(opts));
  return {
    data: (json.data ?? []).map((row) => ({ ...shopItemToItem(row, opts.creatorSales()), reason: row.reason ?? { kind: "trending" }, score: row.score ?? 0 })),
    personalized: json.personalized === true,
    algorithm: json.algorithm ?? "unknown",
  };
}

/**
 * Every catalogue row for these `contract-itemId` ids. Ethereum and Polygon contracts can share an address, so one id can
 * have a row on each network: a caller that has to tell them apart reads them all here.
 */
export async function fetchCatalogRowsByIds(ids: string[], opts: Opts): Promise<CatalogItem[]> {
  return (await catalogRowsByIds<RawCollectionItem>(opts.client, ids, opts.signal)).map(toCatalogItem);
}

/** One item per ID, the first row the catalogue lists for it. A caller that tells the networks apart reads every row (above). */
export async function fetchCatalogByIds(ids: string[], opts: Opts): Promise<CatalogItem[]> {
  const byId = firstRowPerKey(await fetchCatalogRowsByIds(ids, opts), (item) => item.id);
  return ids.map((id) => byId.get(id)).filter((item): item is CatalogItem => !!item);
}

/**
 * These items as the catalogue lists them, in this order, with the sale each one's creator is running on its listing
 * (`withRunningSales`): the prices a grid of chosen items (the in-world Shop's favourites) shows, as its catalogue does.
 */
export async function fetchCatalogByIdsWithSales(ids: string[], opts: Opts): Promise<CatalogItem[]> {
  return withRunningSales(await fetchCatalogByIds(ids, opts), {}, opts);
}

/**
 * Every catalogue row for these ids, each network's own (`fetchCatalogRowsByIds`), with its creator's running sale: for
 * a caller that has to keep an item on its network and then sells at the price it read, as the in-world Shop's search
 * suggestions do. Strict: a sale that had to be read and couldn't be fails the read, rather than leave the list price.
 */
export async function fetchCatalogRowsByIdsWithSales(ids: string[], opts: Opts): Promise<CatalogItem[]> {
  return withRunningSales(await fetchCatalogRowsByIds(ids, opts), {}, opts, true);
}

/**
 * The item an item urn names, as the catalogue lists it, with the sale its creator runs on its listing: the row of that
 * urn's own network, contract and item ID (a contract address can name another item on another network), or null when the
 * catalogue lists none.
 */
export async function fetchCatalogItemByUrn(urn: string, opts: Opts): Promise<CatalogItem | null> {
  const id = itemIdFromUrn(urn);
  if (id == null) return null;
  const wanted = urn.toLowerCase();
  const row = (await fetchCatalogRowsByIds([id], opts)).find((item) => itemUrn(item)?.toLowerCase() === wanted) ?? null;
  return row == null ? null : ((await withRunningSales([row], {}, opts))[0] ?? row);
}

export type CatalogItemsFilters = {
  first?: number;
  skip?: number;
  category?: string;
  creator?: string;
  /** Any of these creators (the browse page's creators filter); wins over `creator`. */
  creators?: string[];
  contractAddress?: string;
  contractAddresses?: string[];
  rarities?: string[];
  wearableCategories?: string[];
  wearableGenders?: string[];
  search?: string;
  sortBy?: string;
  isWearableSmart?: boolean;
  isOnSale?: boolean;
  minPriceCredits?: number;
  maxPriceCredits?: number;
} & EmoteAttributeFilters;

/**
 * The catalogue's rows with the sale each one's creator is running: `/v3/catalog/items` joins no coupon, so it knows list
 * prices only. A page scoped to a creator or a collection reads that scope's primary listings; any other page (a search,
 * the whole catalogue) asks for exactly the items on it, so a search result shows the same sale its item page does
 * (upstream's shop#575). Only the listings feed takes `items=`.
 *
 * A sale is laid on a row only when it is for the listing that row names: the same trade on the same chain. The two
 * reads are not one snapshot (the creator may have replaced the listing in between), and an Ethereum and a Polygon
 * collection can share an address and an item id, so matching by those alone could price a row with another listing's
 * sale. A row naming no trade (a classic MANA listing) carries no coupon here and keeps its price.
 *
 * Skipped with creator sales off, since the mapping strips every sale anyway, and asked again once the read is back, so
 * a switch turned off meanwhile still wins. Silent on failure: an overlay that cannot resolve leaves the page as it was,
 * unless `strict`, where the failure is thrown (a caller that sells at the price it read).
 */
async function withRunningSales(items: CatalogItem[], scope: { creator?: string; contractAddress?: string }, opts: Opts, strict = false): Promise<CatalogItem[]> {
  const keyed = items.filter((i) => i.itemId != null && i.tradeId != null);
  if (keyed.length === 0 || !opts.creatorSales()) return items;
  try {
    const listings: ShopListingRaw[] =
      scope.creator || scope.contractAddress
        ? (await fetchShopListingsRaw({ ...scope, first: 200, listingType: "primary" }, opts)).listings
        : await primaryListingsOf([...new Set(keyed.map((i) => `${i.contractAddress.toLowerCase()}-${i.itemId}`))], opts);
    if (!opts.creatorSales()) return items;
    const sales = new Map<string, ShopListingRaw>();
    for (const l of listings) {
      if (l.listingType !== "primary" || l.itemId == null || !l.tradeId || l.compareAtCredits == null) continue;
      sales.set(l.tradeId, l);
    }
    if (sales.size === 0) return items;
    return items.map((item) => {
      const sale = item.tradeId == null ? undefined : sales.get(item.tradeId);
      if (!sale || sale.chainId !== item.chainId || sale.itemId !== item.itemId || sale.contractAddress.toLowerCase() !== item.contractAddress.toLowerCase()) return item;
      return {
        ...item,
        compareAtCredits: sale.compareAtCredits!,
        priceCredits: sale.priceCredits,
        ...(sale.saleEndsAt != null ? { saleEndsAt: sale.saleEndsAt * 1000 } : {}),
      };
    });
  } catch (error) {
    // `strict`: a caller about to sell at the price shown can't take the list price for a sale it couldn't read.
    if (strict) throw error;
    return items;
  }
}

/** The primary listings of these `<contract>-<itemId>` items, from the listings feed (one page of up to 1000 rows). */
async function primaryListingsOf(itemIds: string[], opts: Opts): Promise<UnifiedListingRaw[]> {
  const json = await opts.client.catalog.unified<DataTotal<UnifiedListingRaw>>(unifiedQuery(1000, { itemIds, listingType: "primary" }), o(opts));
  return json.data ?? [];
}

export async function fetchCatalogItems(
  {
    first = 48,
    skip = 0,
    category,
    creator,
    creators,
    contractAddress,
    contractAddresses,
    rarities,
    wearableCategories,
    wearableGenders,
    search,
    sortBy,
    isWearableSmart,
    isOnSale,
    minPriceCredits,
    maxPriceCredits,
    ...emote
  }: CatalogItemsFilters = {},
  opts: Opts,
): Promise<ItemsPage> {
  const q: QueryParams = { first, skip, includeSocialEmotes: "false" };
  if (category === "wearable" || category === "emote") q.category = category;
  if (creators?.length) q.creator = creators;
  else if (creator) q.creator = creator;
  if (contractAddresses) q.contractAddress = contractAddresses.length ? contractAddresses : [ZERO_ADDRESS];
  else if (contractAddress) q.contractAddress = contractAddress;
  if (rarities?.length) q.rarity = rarities;
  Object.assign(q, catalogCategoryParams(wearableCategories));
  if (wearableGenders?.length) q.wearableGender = wearableGenders;
  if (search) q.search = search;
  if (sortBy) q.sortBy = sortBy;
  if (isWearableSmart) q.isWearableSmart = "true";
  if (isOnSale != null) q.isOnSale = String(isOnSale);
  if (minPriceCredits != null) q.minPriceCredits = minPriceCredits;
  if (maxPriceCredits != null) q.maxPriceCredits = maxPriceCredits;
  Object.assign(q, emoteAttributeParams(emote));
  const json = await opts.client.catalog.items<DataTotal<RawCollectionItem>>(q, o(opts));
  const rows = (json.data ?? []).map(toCatalogItem);
  // Not-for-sale rows have no listing to carry a sale, so there is nothing to ask for.
  const items = isOnSale === false ? rows : await withRunningSales(rows, { creator, contractAddress }, opts);
  return { items, total: json.total ?? skip + items.length, meta: { freshness: readFreshness(json) } };
}

export type CollectionItemsFilters = {
  category?: string;
  rarities?: string[];
  wearableCategories?: string[];
  minPriceCredits?: number;
  maxPriceCredits?: number;
  sortBy?: string;
};

export async function fetchCollectionItems(
  contractAddress: string,
  { first = 20, skip = 0, ...filters }: { first?: number; skip?: number } & CollectionItemsFilters = {},
  opts: Opts,
): Promise<ItemsPage> {
  return fetchCatalogItems(
    {
      contractAddress,
      first,
      skip,
      category: filters.category && filters.category !== "all" ? filters.category : undefined,
      rarities: filters.rarities,
      wearableCategories: filters.wearableCategories,
      minPriceCredits: filters.minPriceCredits,
      maxPriceCredits: filters.maxPriceCredits,
      sortBy: filters.sortBy,
    },
    opts,
  );
}

type RawCollection = { contractAddress: string; name?: string; creator?: string; size?: number; isOnSale?: boolean; chainId?: number; network?: string };

export type CollectionMeta = { contractAddress: string; name: string; creator: string; chainId?: number; network?: string };
export type CollectionSummary = CollectionMeta & { itemCount: number; isOnSale?: boolean };

export function sanitizeCollectionName(name: string): string {
  if (!name.startsWith("dcl://")) return name;
  return name
    .slice("dcl://".length)
    .split("_")
    .map((word) => (word ? word.charAt(0).toUpperCase() + word.slice(1) : ""))
    .join(" ");
}

function toCollection(c: RawCollection): CollectionSummary {
  return {
    contractAddress: c.contractAddress,
    name: sanitizeCollectionName(c.name ?? ""),
    creator: c.creator ?? "",
    itemCount: c.size ?? 0,
    isOnSale: c.isOnSale,
    chainId: c.chainId,
    network: c.network,
  };
}

export async function fetchCreatorCollections(
  creator: string,
  { first = 24, skip = 0 }: { first?: number; skip?: number } = {},
  opts: Opts,
): Promise<{ collections: CollectionSummary[]; total: number }> {
  const json = await opts.client.market.collections<DataTotal<RawCollection>>({ creator, first, skip, sortBy: "newest" }, o(opts));
  const collections = (json.data ?? []).map(toCollection);
  return { collections, total: json.total ?? skip + collections.length };
}

export async function fetchCollection(contractAddress: string, opts: Opts): Promise<CollectionMeta | null> {
  const json = await opts.client.market.collections<DataTotal<RawCollection>>({ contractAddress, first: 1 }, o(opts));
  const row = json.data?.[0];
  return row && row.contractAddress ? toCollection(row) : null;
}

export type ShopCreatorRank = { id: string; volumeWei?: string; sales: number; totalSales?: number; collections?: number; items?: number; profile?: CreatorProfile };

export async function fetchShopTopCreators(first: number, days: number, opts: Opts): Promise<ShopCreatorRank[]> {
  const json = await opts.client.catalog.creators<{ data?: ShopCreatorRank[] }>({ first, days }, o(opts));
  return json.data ?? [];
}

export type SuggestedSearchItem = CatalogItem & { creatorName: string | null };
export type CollectionHit = { contractAddress: string; name: string; creator: string; creatorName: string | null; items: number; sales: number };
export type CreatorHit = { address: string; name: string; face?: string };
export type Suggestions = { items: SuggestedSearchItem[]; total: number; collections: CollectionHit[]; creators: CreatorHit[] };
export type SuggestionSizes = { items?: number; collections?: number; creators?: number };

export const EMPTY_SUGGESTIONS: Suggestions = { items: [], total: 0, collections: [], creators: [] };

type RawSuggestions = {
  items?: { data?: (RawCollectionItem & { creatorName?: string | null })[]; total?: number };
  collections?: { data?: Partial<CollectionHit>[] };
  creators?: { data?: { address?: string; name?: string; face?: string | null }[] };
};

export async function fetchSuggestions(search: string, { items = 5, collections = 4, creators = 4 }: SuggestionSizes = {}, opts: Opts): Promise<Suggestions> {
  const term = search.trim();
  if (!term) return EMPTY_SUGGESTIONS;
  const body = await opts.client.catalog.suggest<RawSuggestions>({ search: term, items, collections, creators }, o(opts));
  return {
    items: (body.items?.data ?? []).map((row) => ({ ...toCatalogItem(row), creatorName: row.creatorName ?? null })),
    total: body.items?.total ?? 0,
    collections: (body.collections?.data ?? [])
      .filter((x) => x.contractAddress && x.name)
      .map((x) => ({
        contractAddress: x.contractAddress!,
        name: x.name!,
        creator: x.creator ?? "",
        creatorName: x.creatorName ?? null,
        items: x.items ?? 0,
        sales: x.sales ?? 0,
      })),
    creators: (body.creators?.data ?? [])
      .filter((x) => x.address && x.name)
      .map((x) => ({ address: x.address!.toLowerCase(), name: x.name!, face: x.face ?? undefined })),
  };
}
