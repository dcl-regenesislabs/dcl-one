// from: shop@2d3bf62:app/src/components/SaleTag/SaleTag.tsx, app/src/components/SaleTag/SaleTag.styles.ts
import { t } from '../../../shop/discovery/intl'
import styles from './ShopSaleTag.module.css'

export function ShopSaleTag({
  pct,
  size = 'sm',
  testId
}: {
  pct: number
  size?: 'sm' | 'lg'
  testId?: string
}) {
  return (
    <span className={`${styles.root} shop-saletag`} data-size={size} data-testid={testId}>
      <span aria-hidden>🔥</span>
      <b className={styles.percent}>
        {pct > 0 ? t('assetCard.saleTagPct', { pct }) : t('assetCard.sale')}
      </b>
    </span>
  )
}
