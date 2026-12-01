// A card or panel price, as the Shop's card rule (library/shop discovery/cardPrice) decided it: credits with
// their mark (or, `coin="full"`, the design's full-colour Credits coin), MANA with the MANA mark of its network
// (Polygon unless `network` says Ethereum, as a NAME's resale does), or the reason there is no price.

import { formatCredits, formatCreditsFull } from '@shop/checkout/lib/currency'
import { CreditMark } from '@shop-host'
import type { CardPrice } from '@shop/discovery/cardPrice'
import { formatMana } from '@shop/model/money'
import { ShopManaMark } from '@dcl/one-ui'
import creditsCoin from '../assets/modal/credits-coin.svg'

export function PriceTag({
  price,
  size = 16,
  coin = 'mark',
  network = 'polygon',
}: {
  price: CardPrice
  size?: number
  coin?: 'mark' | 'full'
  network?: 'ethereum' | 'polygon'
}): React.JSX.Element {
  switch (price.kind) {
    case 'credits':
      return (
        <span title={`${formatCreditsFull(price.credits)} Credits`}>
          {coin === 'full' ? <img src={creditsCoin} alt="" width={size} height={size} /> : <CreditMark size={size} />}
          {formatCredits(price.credits)}
        </span>
      )
    case 'mana':
      return (
        <span title={`${formatMana(price.mana, { group: true })} MANA`}>
          <ShopManaMark size={size} network={network} />
          {formatMana(price.mana, { group: true, decimals: 2 })}
        </span>
      )
    case 'manaAtCheckout':
      return (
        <span>
          <ShopManaMark size={size} network={network} />
          MANA
        </span>
      )
    case 'creditsUnavailable':
      return <span>Price unavailable</span>
    case 'soldOut':
      return <span>Sold out</span>
    case 'notForSale':
      return <span>Not for sale</span>
  }
}

/** Whether the buyer can buy this primary sale here, with credits (the in-world Shop's rail). */
export const buyableInWorld = (price: CardPrice): boolean => price.kind === 'credits'
