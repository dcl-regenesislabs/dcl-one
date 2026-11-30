import { useEffect, useState } from 'react'

import { t } from '../../../shop/discovery/intl'
import { formatCountdown, saleTimeLeft } from '../../../shop/discovery/lib/sale'
import { GeneralTime } from '../../foundations/icons/general'
import { ProgressBar } from '../../components/ProgressBar/ProgressBar'
import styles from './ShopOfferStatus.module.css'

/** "Ends in 2d 4h": ticks every second, disappears when the window closes. */
export function ShopSaleTimer({ until, testId }: { until?: number; testId?: string }) {
  const [left, setLeft] = useState(() => saleTimeLeft(until))
  useEffect(() => {
    setLeft(saleTimeLeft(until))
    if (until == null) return
    const timer = setInterval(() => setLeft(saleTimeLeft(until)), 1000)
    return () => clearInterval(timer)
  }, [until])
  const remaining = formatCountdown(left)
  if (!remaining) return null
  return (
    <span className={styles.timer} data-testid={testId}>
      <GeneralTime size={14} aria-hidden="true" />
      <span>{t('saleTimer.lead')}</span>
      <strong>{remaining}</strong>
    </span>
  )
}

/** A coupon's scale: how many of its uses are claimed. */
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
  return (
    <div className={styles.stock} data-testid={testId}>
      <div className={styles.heading}>
        <span>{t('offerStock.label')}</span>
        <span>{label}</span>
      </div>
      <ProgressBar value={taken} max={total} aria-label={label} />
    </div>
  )
}
