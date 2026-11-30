import { fetchShopItems, fetchTrendingItems, type Opts } from "./api";

export const readListings = (opts: Opts) => fetchShopItems({ first: 12, sortBy: "newest", listingType: "primary" }, opts);
export const readTrending = (listingType: "primary" | undefined, opts: Opts) => fetchTrendingItems({ first: 12, listingType }, opts);
export const readDeals = (opts: Opts) => fetchShopItems({ first: 12, discounted: true, sortBy: "discount", listingType: "primary" }, opts);

/** The rails' query keys, the same for the page, this prefetch and the server render that primes them. */
export const RAIL_KEYS = {
  listings: ["overview-listings"],
  trending: (listingType: "primary" | undefined) => ["overview-trending", listingType ?? "all"],
  deals: ["overview-deals"],
} as const;
