// A sale's cut, drawn as the design system's discount-badge (`ShopDiscountBadge`): on a card, where the old
// shop's SaleTag stood; beside an item's name; in the store's lists.
import { t } from '../../../shop/discovery/intl'
import { ShopDiscountBadge } from '../../components/ShopCard/ShopCard'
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
    <ShopDiscountBadge
      label={pct > 0 ? t('assetCard.saleTagPct', { pct }) : t('assetCard.sale')}
      size={size}
      className={`${styles.root} shop-saletag`}
      testId={testId}
    />
  )
}
