// CreditsPill — the Shop header's Credits balance: the credit mark and the whole credits the buyer holds. Where
// the caller can sell Credits here (`onBuy`), the pill is the button that opens it.

import { formatCredits, formatCreditsFull } from '@shop/checkout/lib/currency'
import { CreditsIcon } from './CreditsIcon'
import styles from './CreditsPill.module.css'

export function CreditsPill({ credits, onBuy, className }: { credits: number; onBuy?: (e: React.MouseEvent) => void; className?: string }): React.JSX.Element {
  if (onBuy) {
    return (
      <button type="button" className={`${styles.pill} ${styles.buy} ${className ?? ''}`.trim()} aria-label={`Credits balance: ${formatCreditsFull(credits)}. Buy Credits`} onClick={onBuy}>
        <CreditsIcon size={32} />
        <span className={styles.amount}>{formatCredits(credits)}</span>
      </button>
    )
  }
  return (
    <span className={`${styles.pill} ${className ?? ''}`.trim()} role="status" aria-label={`Credits balance: ${formatCreditsFull(credits)}`}>
      <CreditsIcon size={32} />
      <span className={styles.amount}>{formatCredits(credits)}</span>
    </span>
  )
}
