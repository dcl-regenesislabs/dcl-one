import { useState, type ElementType, type ReactNode } from 'react'
import type { PolymorphicLinkProps } from '../../link.helpers'
import coin from '../../assets/credits-coin.svg'
import { Tooltip } from '../Tooltip/Tooltip'
import styles from './NavCreditsBalance.module.css'

export type NavCreditsBalanceProps<C extends ElementType = 'a'> = PolymorphicLinkProps<
  C,
  { label: ReactNode; tooltip?: string }
>

export function NavCreditsBalance<C extends ElementType = 'a'>({
  as,
  label,
  tooltip,
  className,
  ...rest
}: NavCreditsBalanceProps<C>) {
  const Link: ElementType = as ?? 'a'
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  const balance = (
    <Link
      {...rest}
      ref={tooltip ? setAnchor : undefined}
      className={[styles.root, className].filter(Boolean).join(' ')}
    >
      <img className={styles.coin} src={coin} width={20} height={20} alt="" aria-hidden="true" />
      {label}
    </Link>
  )
  return tooltip ? (
    <>
      {balance}
      <Tooltip label={tooltip} anchor={anchor} side="bottom" keepInViewport />
    </>
  ) : (
    balance
  )
}
