// from: shop@94584a5c:app/src/lib/api.ts (usdWeiToCents, TradeNotFoundError, fetchTrade, resolveLiveTrade,
//       resolveLiveCoupon, fetchTradeDisplay, fetchTradeForItem, fetchAssetDisplay, fetchStoreMintState,
//       pickItemListing, SaleRecord/fetchUserSales, fetchOwnsItem);
//       marketplace@f3956826:webapp/src/modules/activity/actions.ts (FETCH_USER_ACTIVITY_REQUEST),
//       webapp/src/modules/sagas.ts (the Transak and Wert gateway calls). Marketplace UI: Apache-2.0,
//       Copyright 2020 Metaverse Holdings Ltd.
// The Shopping area's slice of upstream's `lib/api.ts`, on the ONE client (@shop/api/shop): what the
// purchase rails, the receipts and the activity feed read. The shared `ui3/src/shop/lib/api.ts`
// (Discovery's catalogue mappers) can re-export these under the same names.

import { isShopApiError } from "@shop/api/client";
import { type ShopClient } from "@shop/api/shop";
import type { UnifiedListing } from "@catalyst-api/market/UnifiedListing";
import { centsFromUsdWeiCeil } from "@shop/model/money";
import type { SaleRecord } from "../../history/activity";
import { ASSET_TYPE, type ListingCoupon, type SignedTrade } from "./trade";
import { isResale } from "@shop/market/access-rule";

/** Upstream `usdWeiToCents`: a USD-pegged amount (1e18 = $1) in cents, rounded UP; 0 when unparseable. */
export function usdWeiToCents(amount?: string | null): number {
  if (!amount) return 0;
  try {
    return centsFromUsdWeiCeil(BigInt(amount)) ?? 0;
  } catch {
    return 0;
  }
}

/** A trade id that no longer resolves: it was re-signed (availability, window) or it sold. */
export class TradeNotFoundError extends Error {
  override name = "TradeNotFoundError";
  constructor(readonly tradeId: string) {
    super("fetchTrade 404");
  }
}

export function isTradeNotFound(e: unknown): e is TradeNotFoundError {
  return e instanceof TradeNotFoundError || (e as { name?: string } | null)?.name === "TradeNotFoundError";
}

function unwrap<T>(body: unknown): T {
  const b = body as { data?: T } | T;
  return ((b as { data?: T })?.data ?? b) as T;
}

/** GET /shop-api/v1/trades/{id}: the signed trade needed to execute a purchase. */
export async function fetchTrade(tradeId: string, client: ShopClient): Promise<SignedTrade> {
  try {
    return unwrap<SignedTrade>(await client.market.trade<unknown>(tradeId));
  } catch (e) {
    if (isShopApiError(e) && e.status === 404) throw new TradeNotFoundError(tradeId);
    throw e;
  }
}

/** Upstream `pickItemListing`: the mint over a resale, then USD-pegged over legacy. */
export function pickItemListing(items: UnifiedListing[]): UnifiedListing | null {
  const rank = (l: UnifiedListing) => (l.tokenId ? 2 : 0) + (l.source === "native" ? 0 : 1);
  return [...items].sort((a, b) => rank(a) - rank(b))[0] ?? null;
}

/** The unified-feed listing an item page and the cart price from (`/v3/catalog/unified`). */
export async function fetchUnifiedListingForItem(contractAddress: string, itemId: string, client: ShopClient): Promise<UnifiedListing | null> {
  const body = await client.catalog.unified<{ data?: UnifiedListing[] }>({ contractAddress, itemId, first: 5 });
  return pickItemListing(body?.data ?? []);
}

/** The node's largest page (`SHOP_MAX_PAGE_SIZE`): nearly every item's listings fit one read, which no listing sold
 * or added between reads can shift. A longer list is paged, bounded by the first answer's total. */
const STORE_MINT_PAGE = 1000;

/**
 * An item's listings that `keep` takes, newest first, read in pages of the node's largest size until `enough` says so, a
 * page comes short, or the first answer's total is reached (fixed then, so a growing feed is not chased). The node can't
 * filter by network, so rows of the other network's item at a shared address may come first, however many. A full page
 * with no total to bound the search is a failed read, never "none"; a failed read rejects.
 */
async function itemListings(
  query: { contractAddress: string; itemId: string; listingType?: "primary" },
  keep: (row: UnifiedListing) => boolean,
  client: ShopClient,
  enough: (kept: UnifiedListing[]) => boolean = () => false,
): Promise<UnifiedListing[]> {
  const kept: UnifiedListing[] = [];
  let total: number | null = null;
  for (let skip = 0; ; skip += STORE_MINT_PAGE) {
    const body = await client.catalog.unified<{ data?: UnifiedListing[]; total?: number }>({ ...query, first: STORE_MINT_PAGE, skip });
    const rows = body?.data ?? [];
    kept.push(...rows.filter(keep));
    if (enough(kept) || rows.length < STORE_MINT_PAGE) return kept;
    if (total === null) {
      if (typeof body?.total !== "number" || !Number.isSafeInteger(body.total) || body.total < 0) {
        throw new Error("The item's listings came without a total, so they could not be read in full.");
      }
      total = body.total;
    }
    if (skip + rows.length >= total) return kept;
  }
}

/**
 * The live trade of an item's primary sale on `chainId`, or null when it is not on sale there. Asked for primary listings
 * only, and a row naming a token is never taken: an item line buys a mint from its creator, never a resale in its place.
 * Ethereum and Polygon contracts can share an address, so only a row on the line's own chain is that item's, wherever it
 * comes among the item's listings.
 */
export async function fetchTradeForItem(contractAddress: string, itemId: string, chainId: number, client: ShopClient): Promise<SignedTrade | null> {
  const rows = await itemListings({ contractAddress, itemId, listingType: "primary" }, (l) => !isResale(l) && l.chainId === chainId, client, (kept) => kept.length > 0);
  const listing = rows[0] ?? null;
  return listing?.tradeId ? fetchTrade(listing.tradeId, client) : null;
}

/**
 * An item's CURRENT trade, tolerant of a stale id: the known id first, and on a 404 the item's live listing (only ever by
 * the same item on the same chain). Such a replacement is discovery only: it is another listing than the one the buyer
 * reviewed, at terms of its own, so checkout never settles it (`resolveLine` and `classifyTrade` refuse a trade that isn't
 * the line's). Other failures propagate: a transient error must never swap trades.
 */
export async function resolveLiveTrade(
  item: { tradeId?: string; contractAddress: string; itemId?: string | null; chainId: number },
  client: ShopClient,
): Promise<SignedTrade | null> {
  if (item.tradeId) {
    try {
      return await fetchTrade(item.tradeId, client);
    } catch (e) {
      if (!isTradeNotFound(e) || !item.itemId) throw e;
    }
  }
  return item.itemId ? fetchTradeForItem(item.contractAddress, item.itemId, item.chainId, client) : null;
}

/**
 * The creator discount on the line's live listing, re-read at checkout; undefined when none (or unreadable). Only the
 * line's own listing counts: its trade when it names one, on its chain (the other network's item at a shared address has
 * its own listings and discounts).
 */
export async function resolveLiveCoupon(
  item: { contractAddress: string; itemId?: string | null; chainId: number; tradeId?: string },
  client: ShopClient,
): Promise<ListingCoupon | undefined> {
  if (!item.itemId) return undefined;
  try {
    // The line's trade wherever it comes among the item's listings; with none named, the best of its chain's.
    const ours = (l: UnifiedListing) => l.chainId === item.chainId && (!item.tradeId || l.tradeId === item.tradeId);
    const rows = await itemListings({ contractAddress: item.contractAddress, itemId: item.itemId }, ours, client, (kept) => !!item.tradeId && kept.length > 0);
    const row = item.tradeId ? rows[0] : pickItemListing(rows);
    return row?.coupon ?? undefined;
  } catch {
    return undefined;
  }
}

/** A mint's LIVE price and remaining supply, or null when it is no longer a store mint. A store mint is a `legacy` row
 * among its item's newest-first listings, after any MANA trade listed since, however many: the pages are read until it
 * shows up, a page comes short, or the first answer's total is reached (fixed then, so a growing feed is not chased).
 * A full page with no total to bound the search is a failed read, not a missing mint; a failed read rejects.
 * Only a row on `chainId` counts: Ethereum and Polygon contracts can share an address, and the other network's item at
 * it is another item with its own store. */
export async function fetchStoreMintState(contractAddress: string, itemId: string, chainId: number, client: ShopClient): Promise<{ priceWei: string; available: number } | null> {
  let total: number | null = null;
  for (let skip = 0; ; skip += STORE_MINT_PAGE) {
    const body = await client.catalog.unified<{ data?: UnifiedListing[]; total?: number }>({ contractAddress, itemId, source: "legacy", first: STORE_MINT_PAGE, skip });
    const rows = body?.data ?? [];
    const row = rows.find((r) => r.acquisition === "store" && r.chainId === chainId);
    if (row) return row.manaWei ? { priceWei: row.manaWei, available: typeof row.available === "number" ? row.available : 0 } : null;
    if (rows.length < STORE_MINT_PAGE) return null;
    if (total === null) {
      if (typeof body?.total !== "number" || !Number.isSafeInteger(body.total) || body.total < 0) {
        throw new Error("The item's listings came without a total, so its store mint could not be looked for.");
      }
      total = body.total;
    }
    if (skip + rows.length >= total) return null;
  }
}

/** What a receipt or an activity line shows for a bought asset. */
export type PurchaseDisplay = { name: string; thumbnail: string; contractAddress: string; tokenId?: string; itemId?: string };

type ItemRow = { name?: string; thumbnail?: string };
type NftRow = { nft?: { name?: string; image?: string } };

async function itemMeta(contractAddress: string, itemId: string, client: ShopClient): Promise<ItemRow | null> {
  const body = await client.market.items<{ data?: ItemRow[] }>({ contractAddress, itemId, first: 1 }).catch(() => null);
  return body?.data?.[0] ?? null;
}

async function nftMeta(contractAddress: string, tokenId: string, client: ShopClient): Promise<{ name?: string; image?: string } | null> {
  const body = await client.market.nfts<{ data?: NftRow[] }>({ contractAddress, tokenId, first: 1 }).catch(() => null);
  return body?.data?.[0]?.nft ?? null;
}

/** Name and thumbnail for a sold or bought asset: a token (resale) or an item (mint). Never throws. */
export async function fetchAssetDisplay(
  contractAddress: string,
  { tokenId, itemId }: { tokenId?: string | null; itemId?: string | null },
  client: ShopClient,
): Promise<PurchaseDisplay | null> {
  if (!contractAddress) return null;
  if (tokenId) {
    const meta = await nftMeta(contractAddress, tokenId, client);
    return { name: meta?.name ?? `#${tokenId}`, thumbnail: meta?.image ?? "", contractAddress, tokenId };
  }
  if (itemId) {
    const meta = await itemMeta(contractAddress, itemId, client);
    return { name: meta?.name ?? "Item", thumbnail: meta?.thumbnail ?? "", contractAddress, itemId };
  }
  return null;
}

/** A purchased trade resolved to something renderable (the sold asset's typed id, never the on-chain `value`). */
export async function fetchTradeDisplay(tradeId: string, client: ShopClient): Promise<PurchaseDisplay | null> {
  let trade: SignedTrade;
  try {
    trade = await fetchTrade(tradeId, client);
  } catch {
    return null;
  }
  const sent = trade.sent?.[0];
  const contractAddress = sent?.contractAddress ?? "";
  if (!contractAddress) return { name: "Item", thumbnail: "", contractAddress: "" };
  if (sent?.assetType === ASSET_TYPE.COLLECTION_ITEM) {
    const id = sent.itemId ?? sent.value ?? "";
    return id ? fetchAssetDisplay(contractAddress, { itemId: id }, client) : { name: "Item", thumbnail: "", contractAddress };
  }
  const id = sent?.tokenId ?? sent?.value ?? "";
  return id ? fetchAssetDisplay(contractAddress, { tokenId: id }, client) : { name: "Item", thumbnail: "", contractAddress };
}

type RawSale = {
  id: string;
  buyer: string;
  seller: string;
  contractAddress: string;
  tokenId: string | null;
  itemId: string | null;
  price: string;
  timestamp: number;
  txHash: string;
  category?: string;
  type?: string;
  chainId?: number;
};

function toSaleRecord(s: RawSale): SaleRecord {
  return {
    id: s.id,
    buyer: s.buyer,
    seller: s.seller,
    contractAddress: s.contractAddress,
    tokenId: s.tokenId ?? null,
    itemId: s.itemId ?? null,
    manaWei: s.price,
    createdAt: s.timestamp,
    txHash: s.txHash,
    category: s.category ?? s.type ?? "",
    chainId: typeof s.chainId === "number" ? s.chainId : null,
  };
}

/** The account's completed sales, by side (seller: what it sold; buyer: what it bought with MANA). MANA wei. */
export async function fetchUserSales(
  address: string,
  { role = "seller", first = 24, skip = 0 }: { role?: "seller" | "buyer"; first?: number; skip?: number } = {},
  client: ShopClient,
): Promise<{ items: SaleRecord[]; total: number }> {
  const body = await client.market.sales<{ data?: RawSale[]; total?: number }>({
    [role]: address.toLowerCase(),
    first,
    skip,
    sortBy: "recently_sold",
  });
  const items = (body?.data ?? []).map(toSaleRecord);
  return { items, total: body?.total ?? items.length };
}

/** Does `owner` hold a token of this item? (the success page's ownership check). */
export async function fetchOwnsItem(owner: string, contractAddress: string, itemId: string, client: ShopClient, signal?: AbortSignal): Promise<boolean> {
  const body = await client.market.nfts<{ total?: number; data?: unknown[] }>({ owner: owner.toLowerCase(), contractAddress, itemId, first: 1 }, { signal }).catch(() => null);
  return (body?.total ?? body?.data?.length ?? 0) > 0;
}

/** One entry of the signed wallet activity feed (`GET /shop-api/v1/activity`, marketplace FETCH_USER_ACTIVITY_REQUEST). */
export type WalletActivity = {
  id?: string;
  type?: string;
  txHash?: string;
  chainId?: number;
  status?: string;
  timestamp?: number;
  [key: string]: unknown;
};

/** The connected wallet's activity. Signed with the marketplace signer metadata. */
export async function fetchUserActivity(query: Record<string, string | number | undefined>, client: ShopClient): Promise<{ items: WalletActivity[]; total: number }> {
  const body = await client.market.activity<{ data?: WalletActivity[]; total?: number } | WalletActivity[]>(query);
  const items = Array.isArray(body) ? body : (body?.data ?? []);
  return { items, total: Array.isArray(body) ? items.length : (body?.total ?? items.length) };
}

/** POST /shop-api/v1/transak/widget-url: the widget URL for buying MANA (or an asset) by card. */
export async function fetchTransakWidgetUrl(params: Record<string, unknown>, client: ShopClient): Promise<string> {
  const body = await client.onramp.transakWidgetUrl<{ data?: { widgetUrl?: string }; widgetUrl?: string; url?: string }>(params);
  const url = body?.data?.widgetUrl ?? body?.widgetUrl ?? body?.url;
  if (!url || !/^https:\/\//.test(url)) throw new Error("The card provider did not return a page to open");
  return url;
}

export type TransakOrderStatus = { status: string; isNFTOrder?: boolean; transactionHash?: string | null; errorMessage?: string | null };

/** GET /shop-api/v1/transak/orders/{id}: a card order's status. */
export async function fetchTransakOrder(orderId: string, client: ShopClient): Promise<TransakOrderStatus> {
  const body = await client.onramp.transakOrder<{ data?: TransakOrderStatus } | TransakOrderStatus>(orderId);
  return unwrap<TransakOrderStatus>(body);
}

/** POST /shop-api/v1/wert/sign: a signed Wert session for a card purchase. */
export async function signWertSession(message: Record<string, unknown>, client: ShopClient): Promise<{ signature: string; sessionId?: string }> {
  return unwrap<{ signature: string; sessionId?: string }>(await client.onramp.wertSign<unknown>(message));
}
