import { useEffect, useState } from 'react'

import { t } from '../../../shop/discovery/intl'
import { countdownTickMs, formatCountdown, saleTimeLeft } from '../../../shop/discovery/lib/sale'
import { GeneralTime } from '../../foundations/icons/general'
import { ProgressBar } from '../../components/ProgressBar/ProgressBar'
import { Tag } from '../../components/Tag/Tag'
import styles from './ShopOfferStatus.module.css'

/**
 * Shows the remaining sale window until it expires. `tag` is the item page's (Figma pdp-buy-section, type=offer): the
 * generic tag with the clock, "Ends in 2d 20h" in one weight; `inline` (the default) is the store pages' warning text.
 */
export function ShopSaleTimer({
  until,
  testId,
  appearance = 'inline'
}: {
  until?: number
  testId?: string
  appearance?: 'inline' | 'tag'
}) {
  const [left, setLeft] = useState(() => saleTimeLeft(until))
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>
    function tick() {
      const remaining = saleTimeLeft(until)
      setLeft(remaining)
      const delay = countdownTickMs(remaining)
      // The label rounds down; its value changes just after the remaining unit boundary.
      if (delay > 0) timer = setTimeout(tick, Math.min((remaining % delay) + 1, remaining))
    }
    tick()
    return () => clearTimeout(timer)
  }, [until])
  const remaining = formatCountdown(left)
  if (!remaining) return null
  if (appearance === 'tag')
    return (
      <Tag variant="label" icon={<GeneralTime size={18} />} data-testid={testId}>
        {t('saleTimer.lead')} {remaining}
      </Tag>
    )
  return (
    <span className={styles.timer} data-testid={testId}>
      <GeneralTime size={14} aria-hidden="true" />
      <span>{t('saleTimer.lead')}</span>
      <strong>{remaining}</strong>
    </span>
  )
}

/**
 * A coupon's scale: how many of its uses are claimed (Figma pdp-buy-section, type=offer). "Limited offer stock" and
 * "12 of 24 claimed" over the bar, "50% claimed" under it. The caller decides whether the coupon limits the offer at all
 * (offerStockShown).
 */
export function ShopOfferStock({
  claimed,
  total,
  testId
}: {
  claimed: number
  total: number
  testId?: string
}) {
  if (!Number.isFinite(claimed) || !Number.isFinite(total) || total <= 0) return null
  const taken = Math.min(total, Math.max(0, claimed))
  const label = t('offerStock.claimed', { claimed: taken, total })
  const pct = Math.floor((taken / total) * 100)
  return (
    <div className={styles.stock} data-testid={testId}>
      <div className={styles.heading}>
        <span className={styles.caption}>{t('offerStock.label')}</span>
        <span>{label}</span>
      </div>
      <ProgressBar size="sm" value={taken} max={total} aria-label={t('offerStock.label')} aria-valuetext={label} />
      <span>{t('offerStock.percent', { pct })}</span>
    </div>
  )
}
