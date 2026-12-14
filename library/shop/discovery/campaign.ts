// The active campaign and its rail, read the same way by the server render that primes them and by the page.

import type { Campaign } from "@catalyst-api/market/Campaign";
import { campaignContracts, campaignItemIds } from "../model/campaign";
import { fetchCatalogByIds, fetchShopItems, type Opts } from "./api";
import type { CatalogItem } from "./lib/catalogItem";

export const CAMPAIGN_RAIL_SIZE = 12;

export const CAMPAIGN_KEYS = {
  active: ["shop-campaign"],
  /** The campaign's id and update time: an edit to its items is a new rail. */
  rail: (campaign: Pick<Campaign, "id" | "updatedAt">) => ["shop-campaign-rail", campaign.id, campaign.updatedAt],
} as const;

/** The campaign running now, or null when none is: the clients show nothing of a campaign then. */
export async function readActiveCampaign(opts: Opts): Promise<Campaign | null> {
  const body = await opts.client.campaigns.active({ signal: opts.signal });
  return body?.data ?? null;
}

/** The campaign's single items as the catalogue lists them, in the campaign's order: its first `limit`, or every one. */
export async function readCampaignItems(campaign: Pick<Campaign, "items">, opts: Opts, limit = Infinity): Promise<CatalogItem[]> {
  const ids = campaignItemIds(campaign).slice(0, limit);
  return ids.length ? fetchCatalogByIds(ids, opts) : [];
}

/**
 * The campaign's rail: its single items first, then the newest primary sales of its collections, each item once, at
 * most CAMPAIGN_RAIL_SIZE. Empty when the campaign selects nothing on sale. Either read failing leaves the other's
 * items; both failing is the rail's error.
 */
export async function readCampaignRail(campaign: Pick<Campaign, "items" | "collections">, opts: Opts): Promise<CatalogItem[]> {
  const contracts = campaignContracts(campaign);
  const [single, newest] = await Promise.allSettled([
    // Twice the rail: a curated item the catalogue no longer returns gives its place to a later curated one.
    readCampaignItems(campaign, opts, CAMPAIGN_RAIL_SIZE * 2),
    contracts.length
      ? fetchShopItems({ first: CAMPAIGN_RAIL_SIZE, sortBy: "newest", listingType: "primary", contractAddresses: contracts }, opts).then((page) => page.items)
      : Promise.resolve([] as CatalogItem[]),
  ]);
  if (single.status === "rejected" && newest.status === "rejected") throw single.reason;
  const seen = new Set<string>();
  const rail: CatalogItem[] = [];
  for (const item of [...(single.status === "fulfilled" ? single.value : []), ...(newest.status === "fulfilled" ? newest.value : [])]) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    rail.push(item);
    if (rail.length === CAMPAIGN_RAIL_SIZE) break;
  }
  return rail;
}
