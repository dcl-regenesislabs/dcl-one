import { useId, type ComponentType, type ReactNode } from 'react'
import { Button } from '../../../components/Button/Button'
import { Skeleton } from '../../../components/Skeleton/Skeleton'
import type { IconProps } from '../../../foundations/icons'
import { GeneralMana, GeneralPolygonMana } from '../../../foundations/icons/general'
import type { ManaNetwork } from '../../../components/ManaAmount/ManaAmount'
import { CurrencyTip } from '../../../components/CurrencyTip/CurrencyTip'
import styles from './WalletsPanel.module.css'

export type WalletNetworkDisplay = {
  label: string
  Icon: ComponentType<IconProps>
  /** Picks the MANA mark of the balance and of each transfer. */
  network: ManaNetwork
  tone: 'blue' | 'purple'
  accent: boolean
}

/**
 * The wallets' section. With `announcement` (an empty string included), the panel keeps a polite live region, visually
 * hidden, that says each new text: a change is announced even when what changed (a notice) came and went with it.
 */
export function WalletsPanel({
  label,
  announcement,
  children
}: {
  label: string
  announcement?: string
  children: ReactNode
}) {
  const titleId = useId()
  return (
    <section className={styles.panel} aria-labelledby={titleId}>
      <h2 id={titleId} className={styles.srOnly}>
        {label}
      </h2>
      {announcement === undefined ? null : (
        <p className={styles.srOnly} aria-live="polite">
          {announcement}
        </p>
      )}
      {children}
    </section>
  )
}

type WalletBalanceProps = {
  display: WalletNetworkDisplay
  amount?: string
  pending: boolean
  unavailable: boolean
  fetching: boolean
  onRetry: () => void
  /** Beside the balance, such as Buy MANA for this network. */
  action?: ReactNode
  children: ReactNode
}

export function WalletBalance({
  display: { label, Icon, network, tone, accent },
  amount,
  pending,
  unavailable,
  fetching,
  onRetry,
  action,
  children
}: WalletBalanceProps) {
  const titleId = useId()
  const Mana = network === 'polygon' ? GeneralPolygonMana : GeneralMana

  return (
    <section className={styles.card} aria-labelledby={titleId}>
      <div className={styles.balance}>
        <div className={styles.head}>
          <h3 id={titleId} className={styles.network}>
            <span className={styles.networkIcon} data-tone={tone}>
              <Icon size={14} aria-hidden="true" />
            </span>
            {label}
          </h3>
          {action}
        </div>
        {amount !== undefined ? (
          <p className={styles.amount}>
            <CurrencyTip currency={{ network }}>
              {(ref) => (
                <Mana
                  ref={ref}
                  size={32}
                  className={styles.mana}
                  data-accent={accent}
                  aria-hidden="true"
                />
              )}
            </CurrencyTip>
            <span>{amount}</span>
          </p>
        ) : pending ? (
          <div aria-hidden="true">
            <Skeleton tone="neutral" className={styles.skeleton} />
          </div>
        ) : null}
        <div className={unavailable ? styles.unavailable : styles.srOnly}>
          <p className={styles.note} role="status">
            {unavailable
              ? amount === undefined
                ? 'Balance not available. This node cannot read this network right now.'
                : "Couldn't refresh the balance. The balance shown may be out of date."
              : pending
                ? 'Loading balance…'
                : null}
          </p>
          {unavailable ? (
            <Button
              variant="secondary"
              size="sm"
              loading={fetching}
              aria-label={`Try again, ${label} balance`}
              onClick={onRetry}
            >
              Try again
            </Button>
          ) : null}
        </div>
      </div>
      {children}
    </section>
  )
}
