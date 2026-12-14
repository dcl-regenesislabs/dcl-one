import type { ReactNode } from 'react'
import { GeneralMana, GeneralPolygonMana } from '../../foundations/icons/general'
import { useCurrencyTip, useCurrencyTipsOn } from '../CurrencyTip/CurrencyTip'
import styles from './ManaAmount.module.css'

export type ManaNetwork = 'ethereum' | 'polygon'

export type ManaAmountProps = {
  /** The amount as the caller formatted it (decimals, grouping, rounding are the caller's rule). */
  amount: ReactNode
  /** Picks the mark: Ethereum's MANA or Polygon's. `data-network` on the root names the one drawn. */
  network?: ManaNetwork
  /** The amount's chain, when known: the mark's tip names it (Sepolia and Polygon Amoy too). */
  chainId?: number | null
  /** The mark's size in px. */
  iconSize?: number
  /**
   * `hidden` (default) keeps the "MANA" unit for assistive technology only, so the amount reads as
   * "12 MANA"; `visible` shows it after the amount.
   */
  unit?: 'hidden' | 'visible'
  /** The amount's title, on the figure while the mark names the currency on hover (CurrencyTips), else on the whole. */
  title?: string
  className?: string
  /** Styles the mark, such as a network accent colour. */
  iconClassName?: string
  valueClassName?: string
  unitClassName?: string
}

/** A MANA amount: its network's MANA mark followed by the amount and the MANA unit. */
export function ManaAmount({
  amount,
  network = 'ethereum',
  chainId,
  iconSize = 16,
  unit = 'hidden',
  title,
  className,
  iconClassName,
  valueClassName,
  unitClassName
}: ManaAmountProps) {
  const Icon = network === 'polygon' ? GeneralPolygonMana : GeneralMana
  const unitClass = unit === 'visible' ? styles.unit : styles.hiddenUnit
  const { ref, tip } = useCurrencyTip({ network, chainId })
  const tips = useCurrencyTipsOn()
  return (
    <span
      className={className ? `${styles.root} ${className}` : styles.root}
      data-network={network}
      title={tips ? undefined : title}
    >
      <Icon
        ref={ref}
        size={iconSize}
        className={iconClassName ? `${styles.mark} ${iconClassName}` : styles.mark}
        aria-hidden="true"
      />
      {tip}
      <span className={valueClassName} title={tips ? title : undefined}>
        {amount}
      </span>
      <span className={unitClassName ? `${unitClass} ${unitClassName}` : unitClass}> MANA</span>
    </span>
  )
}
