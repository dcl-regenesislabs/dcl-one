// The in-world search box's suggestions (DS searchbar-white, state=results-shop): the first items and collections that
// match what is typed, from one catalog suggest request, how many items match in all, and each collection's first item
// for its thumbnail. A suggested item is read again with its running creator sale, as the catalogue's rows are
// (fetchCatalogRowsByIdsWithSales): the suggest rows carry no sale price. An item is its id on its network: one contract and
// item id can name an item on Ethereum and another on Polygon, and the read by id answers both.

import { keepPreviousData, useQueries, useQuery } from '@tanstack/react-query'
import { fetchCatalogRowsByIdsWithSales, fetchCollectionItems, fetchSuggestions } from '@shop/discovery/api'
import { catalogNetwork, type CatalogItem } from '@shop/discovery/lib/catalogItem'
import { sameListing } from './listingKey'
import { shopReads } from '@shop-host'

/** As many as the design's panel lists: five items and three collections. The in-world panel shows no creators; one is
 *  asked for, the fewest the endpoint takes, and left unused. */
const SIZES = { items: 5, collections: 3, creators: 1 }

/** The suggestions for `query` (trimmed), read while `enabled`; the last answer stays while the next is read. */
export function useSearchSuggestions(query: string, enabled: boolean) {
  return useQuery({
    queryKey: ['shop', 'suggestions', query] as const,
    queryFn: ({ signal }) => fetchSuggestions(query, SIZES, shopReads(signal)),
    enabled: enabled && query !== '',
    staleTime: 60_000,
    placeholderData: keepPreviousData
  })
}

/** Each collection's first item, for its suggestion's thumbnail (the web Shop's suggestion reads the same four). */
export function useCollectionCovers(contracts: readonly string[]): (CatalogItem | null)[] {
  return useQueries({
    queries: contracts.map((contract) => ({
      queryKey: ['collection-preview', contract] as const,
      queryFn: ({ signal }: { signal: AbortSignal }) => fetchCollectionItems(contract, { first: 4 }, shopReads(signal)),
      staleTime: 5 * 60_000
    })),
    combine: (results) => results.map((r) => r.data?.items[0] ?? null)
  })
}

/**
 * A suggested item's price, confirmed: the row of a read of its own (no cache, and no request shared with an earlier
 * confirmation still on its way) on the suggestion's own network, with its running sale, and when that read answered.
 * Null when the price can't be confirmed: the read failed (its sale's read included), or answered without that
 * network's row.
 */
export async function suggestedItemWithSale(item: CatalogItem, signal?: AbortSignal): Promise<{ item: CatalogItem; at: number } | null> {
  try {
    const rows = await fetchCatalogRowsByIdsWithSales([item.id], shopReads(signal))
    // The suggest rows name their network (chainId and network, as the catalogue's do); one that didn't could still be
    // matched when the read answers a single row.
    const row = rows.find((r) => sameListing(r, item)) ?? (catalogNetwork(item) == null && rows.length === 1 ? rows[0] : undefined)
    return row == null ? null : { item: row, at: Date.now() }
  } catch {
    return null
  }
}
