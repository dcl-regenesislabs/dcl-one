// The overview's rail reads, apart from the page so a client navigation's loader can send them without loading it.

import { RAIL_KEYS, readDeals, readListings, readTrending } from "@shop/discovery/overviewRails";
import { shopFlags } from "@dcl/one-ui/apps/shop/flags";
import { remoteFlagsPrimed } from "@dcl/one-ui/apps/shop/remote-flags";
import { prefetchShopQuery } from "@dcl/one-ui";
import { shopReadsAfter } from "@/data/lib/shop/reads";

/**
 * Sends the rails' reads before the page mounts, under the keys it reads: a client navigation's loader calls it with
 * its flags read, so the rails travel with the route's own requests. Trending as a visitor without the Marketplace
 * sees it (the server render primes the same). Best Deals only once the flags say creator sales are on: deals read
 * while the switch is off are mapped without their sale prices, and would sit fresh at full price after it turns on.
 */
export function prefetchOverviewRails(flags: Promise<unknown>): void {
  const reads = shopReadsAfter(flags);
  prefetchShopQuery(RAIL_KEYS.listings, (signal) => readListings(reads(signal)));
  prefetchShopQuery(RAIL_KEYS.trending("primary"), (signal) => readTrending("primary", reads(signal)));
  const deals = () => {
    if (shopFlags().creatorSales) prefetchShopQuery(RAIL_KEYS.deals, (signal) => readDeals(reads(signal)));
  };
  if (remoteFlagsPrimed()) deals();
  else void flags.then(deals, () => {});
}
