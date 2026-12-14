import type { CSSProperties } from 'react'
import { useCurrencyTip } from '@dcl/one-ui'
import creditsGlyph from '../../../assets/icons/credits.svg'
import manaGlyph from '../../../assets/icons/mana-matic.svg'
import { cx } from '@/data/lib/creators/cx'
import styles from './SaleIcon.module.css'

/**
 * A currency mark, as the Shop draws it beside an amount: a mask tinted with currentColor. Credits unless told. It names
 * its currency on hover ("Credits", "MANA on Polygon") unless `tip` is false, as for an illustration.
 */
export function CurrencyIcon({
  className,
  size,
  inline = false,
  currency = 'credits',
  tip: tipped = true
}: {
  className?: string
  /** Sized to the text around it (1em) instead of 20px. */
  inline?: boolean
  size?: number
  currency?: 'credits' | 'mana'
  tip?: boolean
}) {
  // The MANA glyph is Polygon's: Creators' MANA prices are on Polygon.
  const { ref, tip } = useCurrencyTip(tipped ? (currency === 'mana' ? { network: 'polygon' } : 'credits') : null)
  const style = {
    '--icon-url': `url("${currency === 'mana' ? manaGlyph : creditsGlyph}")`,
    ...(size ? { width: size, height: size } : {})
  } as CSSProperties
  return (
    <>
      <span
        ref={ref}
        className={cx(styles.mark, className)}
        data-sale-icon
        data-inline={inline || undefined}
        aria-hidden
        style={style}
      />
      {tip}
    </>
  )
}
