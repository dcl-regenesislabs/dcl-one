// from: shop@3a322cf9:app/src/pages/Cart.tsx (the summary panel: TotalLine "Total: N items" + TotalValue).
// The total alone, as upstream draws it: the balance and a shortfall are not stated here, the rail buttons
// below (PaymentCtas) are the choice, and the credits fallback opens the top-up.
import { ShopManaAmount } from './ShopCurrencyAmount'
import { chainLabel } from '../../../shop/model/chain'
import { creditsFloor, formatUsd, type ManaWei, type UsdCents } from '../../../shop/model/money'

import { ShopCatalogueCreditsAmount as ShopCredits } from './ShopCataloguePrice'
import styles from './ShopCartSummary.module.css'

export type CartSummaryProps = {
  partition: {
    totals: { credits: { charged: UsdCents; quoted: UsdCents } }
    groups: readonly {
      key: { chainId: number }
      total: { method: 'credits' } | { method: 'mana'; amount: ManaWei }
    }[]
  } | null
  units: number
}

export function ShopCartSummary({ partition, units }: CartSummaryProps) {
  const credits = partition?.totals.credits
  const manaByChain = new Map<number, bigint>()
  for (const g of partition?.groups ?? []) {
    if (g.total.method === 'mana')
      manaByChain.set(g.key.chainId, (manaByChain.get(g.key.chainId) ?? 0n) + g.total.amount)
  }

  return (
    <dl className={styles.root} aria-label="Totals">
      <div className={styles.total}>
        <dt>
          Total: {units} {units === 1 ? 'item' : 'items'}
        </dt>
        <dd className={styles.values}>
          {credits && credits.charged > 0 ? (
            <span className={styles.value} data-testid="total-credits">
              <ShopCredits
                credits={creditsFloor(credits.charged)}
                className={styles.amount}
                coinClassName={styles.coin}
              />
              {credits.quoted !== credits.charged ? (
                <span className={styles.sub}>priced {formatUsd(credits.quoted)}</span>
              ) : null}
            </span>
          ) : null}
          {[...manaByChain].map(([chainId, wei]) => (
            <span key={chainId} className={styles.value} data-testid={`total-mana-${chainId}`}>
              <span className={styles.sub}>MANA on {chainLabel(chainId)}</span>
              <ShopManaAmount className={styles.mana} wei={wei} chainId={chainId} size={24} />
            </span>
          ))}
          {!(credits && credits.charged > 0) && manaByChain.size === 0 ? (
            <span className={`${styles.value} ${styles.na}`} aria-label="Total not priced yet">
              —
            </span>
          ) : null}
        </dd>
      </div>
    </dl>
  )
}
