// The two money figures the Shop shows, each in its own unit and never summed across units: whole
// credits (with the mark and a screen-reader unit), and MANA to two decimals, rounded up, with its
// network (the exact amount in its title).

import { ShopManaMark } from './ShopManaMark'
import { isPolygon } from '../../../shop/model/chain'
import { formatMana, formatManaPrice, type ManaWei } from '../../../shop/model/money'
import { creditsUnit, formatCreditsFull } from '../../../shop/checkout/lib/currency'
import { ShopCreditMark } from './ShopCreditMark'
import styles from './ShopCurrencyAmount.module.css'

export function ShopCreditsAmount({
  credits,
  size = 14,
  className = ''
}: {
  credits: number
  size?: number
  className?: string
}) {
  return (
    <span className={`${styles.root} ${className}`.trim()}>
      <ShopCreditMark size={size} />
      <span className={styles.value}>{formatCreditsFull(credits)}</span>
      <span className={styles.unit}>{creditsUnit(credits)}</span>
    </span>
  )
}

export function ShopManaAmount({
  wei,
  chainId,
  size = 14,
  className = ''
}: {
  wei: bigint
  chainId?: number
  size?: number
  className?: string
}) {
  return (
    <span className={`${styles.root} ${className}`.trim()}>
      <ShopManaMark
        size={size}
        network={chainId !== undefined && isPolygon(chainId) ? 'polygon' : 'ethereum'}
      />
      <span className={styles.value} title={`${formatMana(wei as ManaWei, { group: true })} MANA`}>
        {formatManaPrice(wei as ManaWei)}
      </span>
      <span className={styles.unit}>MANA</span>
    </span>
  )
}
