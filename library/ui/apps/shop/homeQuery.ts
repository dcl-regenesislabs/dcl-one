// The Shop's All home: the published outfits, what is trending and what is new, read through the web
// Shop's client and fetchers (shop/api, shop/discovery/api) behind TanStack key and options factories.

import { queryOptions, useQuery } from '@tanstack/react-query'
import { isShopApiError } from '@shop/api/client'
import { fetchCatalogItemByUrn, fetchCatalogRowsByIds, fetchShopItems, fetchTrendingItems } from '@shop/discovery/api'
import { outfitItemKey, outfitRefKey, parseOutfitItemRef, resolveOutfitItems, type OutfitItemRef } from '@shop/discovery/lib/outfitRef'
import { listingTypeFor } from '@shop/market/access-rule'
import { readActiveCampaign, readCampaignRail } from '@shop/discovery/campaign'
import type { Campaign } from '@catalyst-api/market/Campaign'
import { shopClient } from '@shop-host'
import { shopReads } from '@shop-host'

export const HOME_ROW_SIZE = 12

export interface OutfitSummary {
  id: string
  name: string
  /** The outfit's picture, or null without one. */
  image: string | null
  /** Each item's contract and ID, and its network when the outfit names it: Ethereum and Polygon can share an address. */
  items: OutfitItemRef[]
  gradientFrom: string
  gradientTo: string
}

const HEX = /^#[0-9a-f]{6}$/i

/** The published outfits, as the web Shop's Overview reads them; none when the node serves none. */
export async function fetchOutfits(signal?: AbortSignal): Promise<OutfitSummary[]> {
  let body: unknown
  try {
    body = await shopClient().outfits.list(undefined, { signal })
  } catch (e) {
    if (isShopApiError(e) && (e.status === 404 || e.code === 'noLegacyAlias')) return []
    throw e
  }
  const list = body != null && typeof body === 'object' && 'outfits' in body ? (body as { outfits: unknown }).outfits : body
  if (!Array.isArray(list)) return []
  const out: OutfitSummary[] = []
  for (const raw of list as Partial<{ id: string; name: string; thumbnailHash: string; items: unknown[]; gradientFrom: string; gradientTo: string; published: boolean }>[]) {
    if (raw == null || typeof raw.id !== 'string' || typeof raw.name !== 'string' || !Array.isArray(raw.items) || raw.published === false) continue
    const items = raw.items.map(parseOutfitItemRef).filter((i): i is OutfitItemRef => i != null)
    out.push({
      id: raw.id,
      name: raw.name,
      image: raw.thumbnailHash ? shopClient().outfits.thumbnailUrl(raw.thumbnailHash) : null,
      items,
      gradientFrom: HEX.test(raw.gradientFrom ?? '') ? (raw.gradientFrom as string) : '',
      gradientTo: HEX.test(raw.gradientTo ?? '') ? (raw.gradientTo as string) : ''
    })
  }
  return out
}

export const homeQueries = {
  outfits: () => queryOptions({ queryKey: ['shop', 'home', 'outfits'] as const, queryFn: ({ signal }) => fetchOutfits(signal), staleTime: 60_000 }),
  /**
   * An outfit's items, to dress the avatar in it and to price and buy it: each reference's own item, once
   * (resolveOutfitItems). One that names no item, or a network's twin it can't tell apart, has none, so fewer items than
   * references means the outfit isn't complete.
   */
  outfitItems: (outfit: OutfitSummary) =>
    queryOptions({
      // The references are inputs too, networks included: an outfit republished under the same id names others.
      queryKey: ['shop', 'home', 'outfit-items', outfit.id, outfit.items.map(outfitRefKey)] as const,
      queryFn: async ({ signal }) => {
        // Every network's row of each contract and ID: the reference picks its own.
        const rows = await fetchCatalogRowsByIds([...new Set(outfit.items.map(outfitItemKey))], shopReads(signal))
        return resolveOutfitItems(outfit.items, rows)
      },
      staleTime: 60_000
    }),
  /**
   * `creatorSales` is the rollout the rows' mapping reads (discounted prices), so it is part of the key. Without
   * `marketplace` (its rollout, for a player who is not a guest) the rows are creators' primary sales only: a resale is
   * the Marketplace's.
   */
  trending: ({ creatorSales, marketplace }: Rollouts) =>
    queryOptions({
      queryKey: ['shop', 'home', 'trending', { creatorSales, marketplace }] as const,
      queryFn: ({ signal }) => fetchTrendingItems({ first: HOME_ROW_SIZE, listingType: listingTypeFor(marketplace) }, shopReads(signal)),
      staleTime: 60_000
    }),
  /**
   * The item another HUD surface asked the Shop to open on (the passport's SHOP): the catalogue's row of that urn's own
   * network, contract and item ID, with the sale its creator runs, so its panel prices it as a grid would. Null for an urn
   * the catalogue does not list.
   * `creatorSales` is the rollout the row's mapping reads, so it is part of the key.
   */
  askedItem: (urn: string, creatorSales: boolean) =>
    queryOptions({
      queryKey: ['shop', 'asked-item', urn, { creatorSales }] as const,
      queryFn: ({ signal }) => fetchCatalogItemByUrn(urn, shopReads(signal)),
      staleTime: 60_000
    }),
  newest: ({ creatorSales, marketplace }: Rollouts) =>
    queryOptions({
      queryKey: ['shop', 'home', 'newest', { creatorSales, marketplace }] as const,
      queryFn: async ({ signal }) => (await fetchShopItems({ sortBy: 'newest', onSale: true, first: HOME_ROW_SIZE, listingType: listingTypeFor(marketplace) }, shopReads(signal))).items,
      staleTime: 60_000
    })
}

/** The campaign running now (shop-api's `/v1/campaigns/active`), or null: the home shows nothing of one then. */
const campaignQuery = () =>
  queryOptions({ queryKey: ['shop', 'campaign', 'active'] as const, queryFn: ({ signal }) => readActiveCampaign(shopReads(signal)), staleTime: 60_000 })

/** The campaign's row: its single items, then its collections' newest primary sales, each once (readCampaignRail). */
const campaignRailQuery = (campaign: Pick<Campaign, 'id' | 'updatedAt' | 'items' | 'collections'>, creatorSales: boolean) =>
  queryOptions({
    // An edit to the campaign is a new row; the rollout is the one the rows' mapping reads.
    queryKey: ['shop', 'campaign', 'rail', campaign.id, campaign.updatedAt, { creatorSales }] as const,
    queryFn: ({ signal }) => readCampaignRail(campaign, shopReads(signal)),
    staleTime: 60_000
  })

export const useActiveCampaign = (enabled: boolean) => useQuery({ ...campaignQuery(), enabled })
export const useCampaignRail = (campaign: Campaign | null | undefined, creatorSales: boolean, enabled: boolean) =>
  useQuery({
    ...campaignRailQuery(campaign ?? { id: '', updatedAt: 0, items: [], collections: [] }, creatorSales),
    enabled: enabled && campaign != null
  })

export type Rollouts = { creatorSales: boolean; marketplace: boolean }

export const useShopOutfits = (enabled: boolean) => useQuery({ ...homeQueries.outfits(), enabled })
export const useTrending = (rollouts: Rollouts, enabled: boolean) => useQuery({ ...homeQueries.trending(rollouts), enabled })
export const useNewest = (rollouts: Rollouts, enabled: boolean) => useQuery({ ...homeQueries.newest(rollouts), enabled })
