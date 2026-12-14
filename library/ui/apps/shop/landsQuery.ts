// The in-world Shop's Lands: the LAND on sale (parcels and estates), as the web Shop's LAND browse lists it
// (shop/land/api, recently listed first), a page at a time. Each is bought on its page on the web Shop, in MANA.

import { keepPreviousData, queryOptions, useQuery } from '@tanstack/react-query'
import { DEFAULT_LAND_FILTERS, fetchLandNfts, LAND_PAGE_SIZE, landData, landSortsFor, type LandFilters } from '@shop/land/api'
import { parseManaWei, type ManaWei } from '@shop/model/money'
import { shopClient } from '@shop-host'
import { nodeMapImage } from '../../../web-core/thumbnail'

/** A LAND on sale, as a Lands card shows it. */
export interface ShopLand {
  /** Its contract and token id, which also key its card. */
  contract: string
  tokenId: string
  /** "Parcel x,y", or the estate's name (its size where it has none). */
  name: string
  /** Its map picture (the node's mirror of it where there is one), when the index has one. */
  image: string | null
  owner: string
  /** Its open order's price, in MANA wei. */
  priceWei: ManaWei | null
  network: 'ethereum' | 'polygon'
  /** Where JUMP IN takes the player: the parcel, or an estate's first one; null for an estate with none listed. */
  parcel: { x: number; y: number } | null
}

/** The key every page of Lands is cached under. */
export const LANDS_KEY = ['shop', 'lands'] as const

/** The LAND browse filters the Lands FILTERS popover sets; the rest (sort, rental days, owner) stay the browse's own. */
export type LandsFilters = Pick<
  LandFilters,
  'status' | 'category' | 'minPrice' | 'maxPrice' | 'minEstateSize' | 'maxEstateSize' | 'adjacentToRoad' | 'minDistanceToPlaza' | 'maxDistanceToPlaza'
>

/** The Lands' filters before any is picked: the LAND on sale, parcels and estates alike, as the web Shop's browse opens. */
export const DEFAULT_LANDS_FILTERS: LandsFilters = {
  status: DEFAULT_LAND_FILTERS.status,
  category: DEFAULT_LAND_FILTERS.category,
  minPrice: DEFAULT_LAND_FILTERS.minPrice,
  maxPrice: DEFAULT_LAND_FILTERS.maxPrice,
  minEstateSize: DEFAULT_LAND_FILTERS.minEstateSize,
  maxEstateSize: DEFAULT_LAND_FILTERS.maxEstateSize,
  adjacentToRoad: DEFAULT_LAND_FILTERS.adjacentToRoad,
  minDistanceToPlaza: DEFAULT_LAND_FILTERS.minDistanceToPlaza,
  maxDistanceToPlaza: DEFAULT_LAND_FILTERS.maxDistanceToPlaza
}

const landQueries = {
  /**
   * A page of the LAND `filters` pick (the LAND on sale without any), matching `search` as the web Shop's LAND search does
   * (all of it without one), most recently listed first.
   */
  page: (page: number, search = '', filters: LandsFilters = DEFAULT_LANDS_FILTERS) =>
    queryOptions({
      queryKey: [...LANDS_KEY, search, filters, page] as const,
      queryFn: async ({ signal }): Promise<{ lands: ShopLand[]; total: number }> => {
        // No price bound for rentals: the index's bounds read the sale order, not the daily rate (the popover offers none).
        const priced = filters.status === 'rent' ? { ...filters, minPrice: '', maxPrice: '' } : filters
        // each status's own first order, as the web Shop's browse picks it: the rentals by their listing date, LAND not
        // for sale (and all of it) newest first
        const sort = landSortsFor(filters.status)[0] ?? DEFAULT_LAND_FILTERS.sort
        const { results, total } = await fetchLandNfts(
          { ...DEFAULT_LAND_FILTERS, ...priced, sort, search, page: page + 1 },
          { client: shopClient(), signal }
        )
        const lands = results.flatMap((r): ShopLand[] => {
          const d = landData(r)
          if (d.kind !== 'parcel' && d.kind !== 'estate') return []
          return [
            {
              contract: r.nft.contractAddress.toLowerCase(),
              tokenId: r.nft.tokenId,
              name: d.kind === 'parcel' ? `Parcel ${d.x},${d.y}` : r.nft.name.trim() || estateBySize(d.size),
              // Through the serving node's map mirror where it has one, as the web Shop's LAND cards draw it.
              image: nodeMapImage(r.nft.image) ?? null,
              owner: r.nft.owner,
              // a rental's card shows no sale price: listed For Rent, its sale order's price would read as its rate
              priceWei: filters.status !== 'rent' && r.order?.status === 'open' ? parseManaWei(r.order.price) : null,
              network: r.nft.network === 'MATIC' ? 'polygon' : 'ethereum',
              parcel: d.kind === 'parcel' ? { x: d.x, y: d.y } : (d.parcels[0] ?? null)
            }
          ]
        })
        return { lands, total }
      },
      staleTime: 60_000
    })
}

/** An unnamed estate's title, by its size: the web card has its coordinates badge to fall back on, the in-world card none. */
const estateBySize = (size: number): string => (size >= 1 ? `Estate (${size} ${size === 1 ? 'parcel' : 'parcels'})` : 'Estate')

/** How many pages `total` LAND take (one when there are none). */
export const landPageCount = (total: number): number =>
  Math.max(1, Math.ceil(total / LAND_PAGE_SIZE))

/** A page of Lands, read while `enabled`; a new page keeps the last on screen, dimmed, until it answers. */
export function useLands(page: number, enabled: boolean, search = '', filters: LandsFilters = DEFAULT_LANDS_FILTERS) {
  return useQuery({ ...landQueries.page(page, search, filters), enabled, placeholderData: keepPreviousData })
}
