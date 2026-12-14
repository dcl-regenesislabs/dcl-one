import type { ElementType, ReactNode } from 'react'
import { GeneralMana, GeneralPolygonMana } from '../../../foundations/icons/general'
import type { PolymorphicLinkProps } from '../../../link.helpers'
import { Tooltip } from '../../../components/Tooltip/Tooltip'
import styles from './NavManaBalance.module.css'

export type NavManaBalanceProps<C extends ElementType = 'a'> = PolymorphicLinkProps<
  C,
  {
    /** The network the MANA is on: Ethereum's MANA mark or Polygon's diamond. */
    network: 'ethereum' | 'polygon'
    label: ReactNode
    /** Shown on hover and focus, naming the currency and its network ("MANA on Ethereum"). */
    tooltip?: string
  }
>

/**
 * The Sites header's MANA balance, beside the Credits': its network's mark and the amount, in the text colour, a link
 * (the wallets page) with a tooltip naming the network. NavBar's own `balances` are plain figures, with Ethereum's
 * mark in colour, so the Sites top bar draws these in its balance slot instead.
 */
export function NavManaBalance<C extends ElementType = 'a'>({
  as,
  network,
  label,
  tooltip,
  className,
  ...rest
}: NavManaBalanceProps<C>) {
  const Link: ElementType = as ?? 'a'
  const Mark = network === 'polygon' ? GeneralPolygonMana : GeneralMana
  const balance = (
    <Link
      {...rest}
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-network={network}
    >
      <Mark size={20} aria-hidden="true" />
      {label}
    </Link>
  )
  return tooltip ? (
    <Tooltip label={tooltip} side="bottom" keepInViewport>
      {balance}
    </Tooltip>
  ) : (
    balance
  )
}
