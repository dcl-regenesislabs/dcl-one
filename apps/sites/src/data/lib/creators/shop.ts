// Deep links into the Shop of this site, where the items of an approved collection are sold.
import { siteUrl } from '../catalyst/bases'

/** The item's page in the Shop, keyed by collection contract and on-chain item id like the Shop's own route. */
export function shopItemUrl(contractAddress: string, itemId: string): string {
  return `${siteUrl('/shop')}/item/${encodeURIComponent(contractAddress)}/${encodeURIComponent(itemId)}`
}

export function shopCollectionUrl(contractAddress: string): string {
  return `${siteUrl('/shop')}/collection/${encodeURIComponent(contractAddress)}`
}

/** The creator's store in the Shop: every item they sell. */
export function shopCreatorUrl(address: string): string {
  return `${siteUrl('/shop')}/items/creator/${encodeURIComponent(address.toLowerCase())}`
}
