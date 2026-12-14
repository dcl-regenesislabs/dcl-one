// from: shop@94584a5c:app/src/lib/api.ts (TradeNotFoundError, fetchTrade, resolveLiveTrade,
//       resolveLiveCoupon, fetchTradeDisplay, fetchTradeForItem, fetchAssetDisplay, fetchStoreMintState,
//       pickItemListing);
//       marketplace@f3956826:webapp/src/modules/activity/actions.ts (FETCH_USER_ACTIVITY_REQUEST),
//       webapp/src/modules/sagas.ts (the Transak and Wert gateway calls). Marketplace UI: Apache-2.0,
//       Copyright 2020 Metaverse Holdings Ltd.
// The purchase rails, receipts and activity feed use the Shop client supplied by their host.

import { isShopApiError } from "../../api/client";
import { type ShopClient } from "../../api/shop";
import type { UnifiedListing } from "@catalyst-api/market/UnifiedListing";
import { ASSET_TYPE, type ListingCoupon, type SignedTrade } from "./trade";
import { isResale } from "../../market/access-rule";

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

/**
 * POST /shop-api/v1/transak/widget-url: the widget URL for buying MANA (or an asset) by card. The node answers
 * `{ ok, data: <url> }` (`widget_url` in services/catalyst/shop/src/market/transak.rs); the other shapes are older
 * servers'.
 */
export async function fetchTransakWidgetUrl(params: Record<string, unknown>, client: ShopClient): Promise<string> {
  const body = await client.onramp.transakWidgetUrl<{ data?: string | { widgetUrl?: string }; widgetUrl?: string; url?: string }>(params);
  const data = body?.data;
  const url = (typeof data === "string" ? data : data?.widgetUrl) ?? body?.widgetUrl ?? body?.url;
  if (!url || !isTransakPage(url)) throw new Error("The card provider did not return a page to open");
  return url;
}

/**
 * Whether a widget URL is Transak's own page: https, on transak.com or a subdomain, with no user info. It becomes a
 * frame allowed the camera and payments, and its origin is the one the dialog trusts for the widget's messages.
 */
export function isTransakPage(url: string): boolean {
  const page = (() => {
    try {
      return new URL(url);
    } catch {
      return null;
    }
  })();
  if (!page) return false;
  const host = page.hostname.toLowerCase();
  return page.protocol === "https:" && !page.username && !page.password && (host === "transak.com" || host.endsWith(".transak.com"));
}

export type TransakOrderStatus = {
  status: string;
  isNFTOrder?: boolean;
  transactionHash?: string | null;
  errorMessage?: string | null;
  /** The MANA the order buys, when the read says it: a finite number above 0, else absent. */
  cryptoAmount?: number;
  /** The network the MANA lands on, when the read says it: `ethereum` or `polygon`, else absent. */
  network?: "ethereum" | "polygon";
};

/**
 * GET /shop-api/v1/transak/orders/{id}: a card order's status. The node wraps Transak's own reply in its envelope, so the
 * order is two `data` layers down: `{ ok, data: { meta: { orderId }, data: { id, status, transactionHash, walletAddress,
 * errorMessage, isNFTOrder, cryptoAmount, network } } }` (`order` in services/catalyst/shop/src/market/transak.rs). A
 * reply with no status is an error, not an order still on its way. `cryptoAmount` and `network` are kept only when they
 * hold what the dialog can show: a positive finite number, and one of the two networks MANA is sold on.
 */
export async function fetchTransakOrder(orderId: string, client: ShopClient): Promise<TransakOrderStatus> {
  const outer = unwrap<unknown>(await client.onramp.transakOrder<unknown>(orderId));
  const inner = outer && typeof outer === "object" ? (outer as { data?: unknown }).data : undefined;
  const order = inner && typeof inner === "object" ? inner : outer;
  if (!order || typeof order !== "object" || typeof (order as { status?: unknown }).status !== "string") {
    throw new Error("The order read has no status");
  }
  const raw = order as Record<string, unknown>;
  const read: TransakOrderStatus = { status: raw.status as string };
  if (typeof raw.isNFTOrder === "boolean") read.isNFTOrder = raw.isNFTOrder;
  if (typeof raw.transactionHash === "string" || raw.transactionHash === null) read.transactionHash = raw.transactionHash;
  if (typeof raw.errorMessage === "string" || raw.errorMessage === null) read.errorMessage = raw.errorMessage;
  if (typeof raw.cryptoAmount === "number" && Number.isFinite(raw.cryptoAmount) && raw.cryptoAmount > 0) read.cryptoAmount = raw.cryptoAmount;
  if (raw.network === "ethereum" || raw.network === "polygon") read.network = raw.network;
  return read;
}

/** POST /shop-api/v1/wert/sign: a signed Wert session for a card purchase. */
export async function signWertSession(message: Record<string, unknown>, client: ShopClient): Promise<{ signature: string; sessionId?: string }> {
  return unwrap<{ signature: string; sessionId?: string }>(await client.onramp.wertSign<unknown>(message));
}
