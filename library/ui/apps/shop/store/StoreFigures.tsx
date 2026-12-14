// from: shop@053885fd:app/src/pages/MyStore.tsx (Amount, CurrencyContext, DeltaTag, hasDelta, the tiles)
// The store's money and its movement: an amount in MANA or in dollars, the arrow beside a figure, and the tiles.

import { createContext, useContext, type ReactNode } from 'react'
import { GeneralInfoButton } from '../../../foundations/icons/general'
import { Button } from '../../../components/Button/Button'
import { Tooltip } from '../../../components/Tooltip/Tooltip'
import { t } from '../../../../shop/discovery/intl'
import { formatUsd, type StoreCurrency } from '../../../../shop/market/manaUsd'
import type { Delta } from '../../../../shop/market/storeMetrics'
import type { RangeKey } from '../../../../shop/market/storeRange'
import { ShopManaMark } from '../ShopManaMark'
import { mana } from './format'
import styles from './MyStore.module.css'

/** Which currency the page's amounts are written in; read by every {@link StoreAmount} without threading it through. */
export const StoreCurrencyContext = createContext<StoreCurrency>('mana')

/** The MANA mark and figure, as every MANA amount on the page writes it. */
export function StoreMana({ wei, size = 14 }: { wei: bigint; size?: number }) {
  return (
    <>
      <ShopManaMark network="polygon" size={size} />
      {mana(wei)}
    </>
  )
}

/**
 * An amount in MANA, or in dollars when the creator switched to them. Without a dollar figure (a day the server
 * has no rate for, or a total it does not price) it says so with a dash rather than showing MANA under a dollar
 * heading.
 */
export function StoreAmount({ wei, usd }: { wei: bigint; usd: number | null | undefined }) {
  const currency = useContext(StoreCurrencyContext)
  if (currency === 'usd') {
    return usd == null ? (
      <span title={t('myStore.noUsd')}>—</span>
    ) : (
      <>
        <span className={styles.dollar} aria-hidden>
          $
        </span>
        {formatUsd(usd, 'en-US')}
      </>
    )
  }
  return <StoreMana wei={wei} />
}

/** Whether {@link StoreDelta} draws anything, so a tile's bottom row knows if it is already spoken for. */
export function hasDelta(delta: Delta | null): boolean {
  return !!delta && !(delta.current === 0 && delta.previous === 0)
}

/**
 * Which way a figure moved, beside the figure itself. Nothing at all when there is nothing to say: a store that
 * sold nothing in either window is not "flat", it is quiet.
 */
export function StoreDelta({ delta, period }: { delta: Delta | null; period: RangeKey }) {
  if (!delta || !hasDelta(delta)) return null
  const against =
    period === 'all'
      ? ''
      : period === '7d' || period === '30d' || period === '90d'
        ? t(`myStore.vs${period}`)
        : t('myStore.vsPrevious')
  const tail = against ? <span className={styles.deltaAgainst}>{against}</span> : null
  if (delta.pct === null) {
    return (
      <span className={styles.delta} data-dir="new" data-testid="store-delta">
        {t('myStore.deltaNew')}
        {tail}
      </span>
    )
  }
  const rounded = Math.round(delta.pct)
  if (rounded === 0) {
    return (
      <span className={styles.delta} data-dir="flat" data-testid="store-delta">
        {t('myStore.deltaFlat')}
        {tail}
      </span>
    )
  }
  const up = rounded > 0
  // Past a point a percentage stops being a reading ("24,411%"); a multiple is shorter and the right shape.
  const amount =
    rounded >= 1000
      ? t('myStore.deltaTimes', { times: Math.round(rounded / 100 + 1).toLocaleString('en-US') })
      : `${Math.abs(rounded)}%`
  return (
    <span
      className={styles.delta}
      data-dir={up ? 'up' : 'down'}
      data-testid="store-delta"
      aria-label={t(up ? 'myStore.deltaUpAria' : 'myStore.deltaDownAria', { pct: amount, against })}
    >
      <span className={styles.deltaArrow} aria-hidden>
        {up ? '▲' : '▼'}
      </span>
      {amount}
      {tail}
    </span>
  )
}

/** One figure of the store: its name with a mark, the value, and a line under it. */
export function StoreTile({
  label,
  mark,
  hint,
  value,
  foot,
  action,
  testId
}: {
  label: string
  /** A decorative emoji before the name, as the design draws it. */
  mark: string
  /** A tooltip behind an info button beside the name. */
  hint?: string
  value: ReactNode
  foot?: ReactNode
  /** A text button at the tile's foot, in place of or under the line. */
  action?: ReactNode
  testId?: string
}) {
  return (
    <div className={styles.tile} data-testid={testId}>
      <span className={styles.tileKey}>
        <span className={styles.tileMark} aria-hidden>
          {mark}
        </span>
        <span>
          {label}
          {hint ? (
            <Tooltip content={hint}>
              <button type="button" className={styles.info} aria-label={label}>
                <GeneralInfoButton size={14} aria-hidden />
              </button>
            </Tooltip>
          ) : null}
        </span>
      </span>
      <span className={styles.tileValue}>{value}</span>
      {foot !== undefined ? <span className={styles.tileFoot}>{foot}</span> : null}
      {action}
    </div>
  )
}

export function StoreTileUnit({ children }: { children: ReactNode }) {
  return <span className={styles.tileUnit}>{children}</span>
}

export function StoreEstimate() {
  return <span className={styles.estimate}>{t('myStore.estimate')}</span>
}

export function StoreTileAction({
  children,
  onClick,
  expanded,
  controls,
  testId
}: {
  children: Exclude<ReactNode, null | undefined | boolean>
  onClick: () => void
  expanded?: boolean
  controls?: string
  testId?: string
}) {
  return (
    <Button
      variant="inline"
      className={styles.tileAction}
      onClick={onClick}
      aria-expanded={expanded}
      aria-controls={controls}
      data-testid={testId}
    >
      {children}
    </Button>
  )
}
