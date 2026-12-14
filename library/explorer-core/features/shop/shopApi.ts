// Client for the public marketplace catalog (<marketplace api>/v1/catalog). Buying is a
// wallet transaction, so purchases finish on the web marketplace (as in Unity).

import { ownShopItemUrl, serviceUrl, siteUrl } from '@hud-host'
import { withUtm } from '../../lib/utm'

const CATALOG_API = `${serviceUrl('marketplaceApi')}/v1/catalog`
const MARKETPLACE = siteUrl('/marketplace')
export const SHOP_PAGE_SIZE = 24

export type ShopCategory = 'wearable' | 'emote'
export type ShopSort = 'recently_listed' | 'recently_sold' | 'cheapest' | 'most_expensive'

export interface ShopItem {
  id: string
  name: string
  thumbnail: string
  rarity: string
  category: string
  /** Marketplace path, e.g. /contracts/0x…/items/1 */
  url: string
  /** Primary sale open (minted from the collection at `price`). */
  isOnSale: boolean
  price: string
  minListingPrice?: string | null
  available?: number
}

export async function fetchShop(
  q: { category: ShopCategory; sortBy: ShopSort; search: string; skip: number },
  signal?: AbortSignal
): Promise<{ items: ShopItem[]; total: number }> {
  const params = new URLSearchParams({ first: String(SHOP_PAGE_SIZE), skip: String(q.skip), category: q.category, sortBy: q.sortBy, isOnSale: 'true' })
  if (q.search.trim() !== '') params.set('search', q.search.trim())
  const res = await fetch(`${CATALOG_API}?${params}`, { signal })
  if (!res.ok) {
    // Release the unread error body rather than leave the connection holding it.
    await res.body?.cancel()
    throw new Error(`Marketplace returned ${res.status}`)
  }
  const body = (await res.json()) as { data?: ShopItem[]; total?: number }
  if (!Array.isArray(body.data)) throw new Error('Marketplace returned an unexpected response')
  return { items: body.data, total: body.total ?? body.data.length }
}

/** A catalog item from /v3/catalog/items: the /v1/catalog shape, plus its urn, its wearable
 *  category and its price in Credits. */
export interface CreationItem extends ShopItem {
  urn: string
  priceCredits?: number
  data?: { wearable?: { category?: string } }
}

/** What a player has published, as the passport's Creations tab lists it. */
export interface Creations {
  wearables: CreationItem[]
  emotes: CreationItem[]
}

const CREATIONS_API = `${serviceUrl('marketplaceApi')}/v3/catalog/items`
/** unity-explorer's passport asks for the first 100 of each category and stops there. */
const CREATIONS_PER_CATEGORY = 100

async function fetchCatalogItems(params: URLSearchParams, signal?: AbortSignal): Promise<CreationItem[]> {
  const res = await fetch(`${CREATIONS_API}?${params}`, { signal })
  if (!res.ok) {
    // Release the unread error body rather than leave the connection holding it.
    await res.body?.cancel()
    throw new Error(`Marketplace returned ${res.status}`)
  }
  const body = (await res.json()) as { data?: CreationItem[] }
  if (!Array.isArray(body.data)) throw new Error('Marketplace returned an unexpected response')
  return body.data
}

const fetchCreationsOf = (creator: string, category: ShopCategory, signal?: AbortSignal): Promise<CreationItem[]> =>
  fetchCatalogItems(new URLSearchParams({ category, creator, includeSocialEmotes: 'false', first: String(CREATIONS_PER_CATEGORY) }), signal)

/** The catalogue's rows for these item urns, in one request: what the passport reads to tell which equipped
 *  items are on sale, and at what price. An urn the catalogue does not list has no row. */
export async function fetchCatalogItemsByUrn(urns: string[], signal?: AbortSignal): Promise<CreationItem[]> {
  if (urns.length === 0) return []
  const params = new URLSearchParams({ first: String(urns.length) })
  for (const urn of urns) params.append('urn', urn)
  return fetchCatalogItems(params, signal)
}

/** The wearables and emotes a player created (unity-explorer's passport Creations section). */
export async function fetchCreations(creator: string, signal?: AbortSignal): Promise<Creations> {
  const address = creator.toLowerCase()
  const [wearables, emotes] = await Promise.all([fetchCreationsOf(address, 'wearable', signal), fetchCreationsOf(address, 'emote', signal)])
  return { wearables, emotes }
}

/** Wei (18 decimals) → MANA with up to 2 decimals. */
export function formatMana(wei: string): string {
  const mana = Number(BigInt(wei) / 10n ** 16n) / 100
  return String(mana)
}

export function shopItemPrice(item: ShopItem): string {
  const wei = item.isOnSale ? item.price : item.minListingPrice
  if (wei == null) return 'Not for sale'
  return wei === '0' ? 'Free' : `${formatMana(wei)} MANA`
}

/** Whether an item urn names a Polygon collection item (collections-v2: a 20-byte contract and a numeric item ID), the
 *  kind the in-world Shop's catalogue lists and reads by `<contract>-<itemId>`. */
export function inWorldShopItem(urn: string): boolean {
  return inWorldShopLine(urn) != null
}

/** An in-world Shop item's collection contract and item id, read from its urn; null for any other urn. */
export function inWorldShopLine(urn: string): { contract: string; itemId: string } | null {
  const match = /^urn:decentraland:(?:matic|amoy):collections-v2:(0x[0-9a-fA-F]{40}):(\d+)$/.exec(urn)
  return match ? { contract: match[1].toLowerCase(), itemId: match[2] } : null
}

export function marketplaceUrl(item: ShopItem): string {
  // The deployment's own Shop page when it has one (`ownShopItemUrl`), else the marketplace's own path
  // (item.url is `/contracts/<contract>/items/<item>`).
  const match = /^\/contracts\/([^/]+)\/items\/([^/?#]+)/.exec(item.url)
  const own = match ? ownShopItemUrl(match[1], match[2]) : null
  return withUtm(own ?? `${MARKETPLACE}${item.url}`)
}
