// from: shop@053885fd:app/src/lib/owners.ts, app/src/lib/sales.ts (fetchRoyalties)
// Who holds a creator's items today (/v1/owners/top, ranked and paged on the server) and each resale of them with
// the royalty it paid (/v1/sales/royalties). Both are store dashboard reads; amounts are MANA wei.

import { isShopApiError } from "../api/client";
import { type ShopClient } from "../api/shop";

export type TopOwner = {
  address: string;
  nfts: number;
  items: number;
  collections: number;
  /** Milliseconds. */
  lastAcquiredAt: number;
  spentWei: string;
};

export type TopOwnersSort = "nfts" | "items" | "collections" | "recent" | "spent";

/** A store too large for the server to rank answers 503: the panel says so rather than failing. */
export class TopOwnersUnavailableError extends Error {
  override name = "TopOwnersUnavailableError";
  constructor() {
    super("fetchTopOwners 503");
  }
}

export async function fetchTopOwners(
  creator: string,
  page: { sortBy?: TopOwnersSort; orderDirection?: "asc" | "desc"; first: number; skip: number },
  c: ShopClient,
): Promise<{ data: TopOwner[]; total: number }> {
  try {
    const res = await c.market.topOwners<{ data?: TopOwner[]; total?: number }>({
      creator: creator.toLowerCase(),
      first: page.first,
      skip: page.skip,
      sortBy: page.sortBy,
      orderDirection: page.orderDirection,
    });
    return { data: res.data ?? [], total: res.total ?? 0 };
  } catch (error) {
    if (isShopApiError(error) && error.status === 503) throw new TopOwnersUnavailableError();
    throw error;
  }
}

/** One resale of a creator's item and the royalty it paid. */
export type RoyaltyRow = {
  id: string;
  /** Milliseconds. */
  timestamp: number;
  contractAddress: string;
  itemId: string | null;
  tokenId: string;
  priceWei: string;
  royaltyWei: string;
  /** Who received the royalty: the item's beneficiary when one is set, else the creator. Null when not recorded. */
  collector: string | null;
  buyer: string;
  seller: string;
};

/** A page of a creator's resales, newest first, with how many there are in the window and their royalty total. */
export async function fetchRoyalties(
  filters: { creator: string; from?: number; to?: number; first: number; skip: number },
  c: ShopClient,
): Promise<{ data: RoyaltyRow[]; total: number; royaltiesWei: string }> {
  const res = await c.market.salesRoyalties<{ data?: RoyaltyRow[]; total?: number; royaltiesWei?: string }>({
    creator: filters.creator.toLowerCase(),
    first: filters.first,
    skip: filters.skip,
    from: filters.from,
    to: filters.to,
  });
  return { data: res.data ?? [], total: res.total ?? 0, royaltiesWei: res.royaltiesWei ?? "0" };
}

/**
 * The creator's cut of a resale, as an estimate from volume: `royaltiesRate` on the Polygon marketplace is 25_000
 * of 1_000_000 (2.5%). Approximate on purpose: a resale settled through the legacy marketplace splits its fees
 * differently, and the royalty goes to the item's beneficiary, who is the creator only when nobody set another.
 */
export function royaltyOf(volumeWei: bigint): bigint {
  return (volumeWei * 25_000n) / 1_000_000n;
}
