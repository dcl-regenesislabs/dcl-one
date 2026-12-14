// An item in the in-world Shop is its id on its network: one contract and item id can name an item on Ethereum and
// another on Polygon (the catalogue lists both under the same id), so the panel, the try-on and the emote playing tell
// them apart by both.

import { catalogNetwork, type CatalogItem } from '@shop/discovery/lib/catalogItem'

type Listing = Pick<CatalogItem, 'id' | 'chainId' | 'network'>

/** The item's id on its network, as one string (the try-on and the emote playing keep it). */
export const listingKey = (item: Listing): string => `${catalogNetwork(item) ?? ''}:${item.id}`

/** Whether two rows are the same item: the same id on the same network. */
export const sameListing = (a: Listing, b: Listing): boolean => listingKey(a) === listingKey(b)

/** A row's price terms: its credits, its compare-at and the sale's end (what the panel and the cart charge from), its MANA
 *  and the trade it buys. */
export const priceTerms = (item: CatalogItem): string =>
  [item.priceCredits, item.compareAtCredits ?? '', item.saleEndsAt ?? '', item.manaWei ?? '', item.tradeId ?? ''].join(':')

/** Whether two rows of one item charge the same (`priceTerms`). */
export const samePrice = (a: CatalogItem, b: CatalogItem): boolean => priceTerms(a) === priceTerms(b)
