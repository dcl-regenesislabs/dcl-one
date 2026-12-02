// ManaPill — the Shop header's MANA balance, beside the Credits': the Polygon MANA mark (the in-world Shop pays in
// Polygon MANA) and the MANA the buyer holds, to two decimals and never rounded up. The same pill as the Credits' (its
// stylesheet).

import { formatMana, type ManaWei } from '@shop/model/money'
import { ShopManaMark } from '@dcl/one-ui'
import styles from './CreditsPill.module.css'

export function ManaPill({ mana, className }: { mana: ManaWei; className?: string }): React.JSX.Element {
  const amount = formatMana(mana, { group: true, decimals: 2 })
  return (
    <span className={`${styles.pill} ${className ?? ''}`.trim()} role="status" aria-label={`MANA balance: ${amount}`}>
      <ShopManaMark size={24} network="polygon" />
      <span className={styles.amount}>{amount}</span>
    </span>
  )
}
