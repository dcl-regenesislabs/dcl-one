import { useId } from 'react'
import type { ReactNode } from 'react'
import creditsCoin from '../../assets/credits-coin.svg'
import styles from './CreditsPack.module.css'

export type CreditsPackProps = {
  /** The radio group's name, shared by every pack of one choice. */
  name: string
  value: string
  checked: boolean
  /** Called with the pack's value when the buyer picks it. */
  onSelect: (value: string) => void
  disabled?: boolean
  /** The pack's Credits, as shown ("100"). With its unit, it names the radio. */
  credits: ReactNode
  /** Its price, as shown ("$11.99"). It describes the radio. */
  usd: ReactNode
}

/**
 * A Credits pack to pick in a purchase dialog (Figma `credits-pack`), as a radio: the packs are one choice, so one stop
 * in the Tab order and the arrow keys move it. The whole pack picks it. It shows the Credits with the full-colour coin
 * and the price beside them; picked, it wears `payment-option`'s 2px ring.
 */
export function CreditsPack({ name, value, checked, onSelect, disabled = false, credits, usd }: CreditsPackProps) {
  const id = useId()
  return (
    <label className={styles.root} data-checked={checked || undefined} data-disabled={disabled || undefined}>
      <input
        className={styles.input}
        type="radio"
        name={name}
        value={value}
        checked={checked}
        disabled={disabled}
        onChange={() => onSelect(value)}
        aria-labelledby={`${id}-credits`}
        aria-describedby={`${id}-usd`}
      />
      <span id={`${id}-credits`} className={styles.credits}>
        <img className={styles.coin} src={creditsCoin} alt="" aria-hidden="true" width={20} height={20} />
        <span>
          {credits}
          <span className={styles.unit}> Credits</span>
        </span>
      </span>
      <span id={`${id}-usd`} className={styles.usd}>
        {usd}
      </span>
    </label>
  )
}
