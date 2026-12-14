import { useId } from 'react'
import type { ReactNode } from 'react'
import { GeneralMana } from '../../foundations/icons/general'
import { ShopCredits } from '../../foundations/icons/shop'
import creditsCoin from '../../assets/credits-coin.svg'
import { CurrencyTip } from '../CurrencyTip/CurrencyTip'
import { RadioControl } from '../Radio/Radio'
import styles from './PaymentOption.module.css'

export type PaymentOptionCurrency = 'credits' | 'mana'

export type PaymentOptionProps = {
  /** The radio group's name, shared by every option of one choice. */
  name: string
  value: string
  checked: boolean
  /** Called with the option's value when the buyer picks it. */
  onSelect: (value: string) => void
  /** The balance can't pay: the option can't be picked, and `unavailableText` says why. */
  disabled?: boolean
  /** Picks the icons: the full-colour Credits coin and mark, or the MANA mark. */
  currency: PaymentOptionCurrency
  /** The option's name, such as "Credits" or "Ethereum MANA". It names the radio. */
  label: ReactNode
  /** The words before the balance, such as "Credits Balance:". */
  balanceLabel: ReactNode
  /** The balance's figure. Read with its currency's name. */
  balance: ReactNode
  /** The price's figure in this currency. Read with its currency's name. */
  price: ReactNode
  /** The line under the price (under the balance on a phone), such as "1 Credit = 10 MANA" (Figma `show-rate`). */
  rate?: ReactNode
  /** Under the balance while `disabled`, such as "Not enough Credits". */
  unavailableText?: ReactNode
}

const UNIT: Record<PaymentOptionCurrency, string> = { credits: 'Credits', mana: 'MANA' }

// Each mark names its currency on hover under CurrencyTips; this option's MANA is Ethereum's mark.
function Mark({ currency, size }: { currency: PaymentOptionCurrency; size: number }) {
  return (
    <CurrencyTip currency={currency === 'credits' ? 'credits' : { network: 'ethereum' }}>
      {(ref) =>
        currency === 'credits' ? (
          <ShopCredits ref={ref} size={size} aria-hidden="true" />
        ) : (
          <GeneralMana ref={ref} size={size} aria-hidden="true" />
        )
      }
    </CurrencyTip>
  )
}

/**
 * One way to pay in a checkout (Figma `payment-option`), as a radio: a single choice of rows, so one stop in the Tab
 * order, the arrow keys move the choice and a disabled row is skipped. The whole row picks it. It wears the design's
 * checkbox look (`RadioControl look="check"`).
 */
export function PaymentOption({
  name,
  value,
  checked,
  onSelect,
  disabled = false,
  currency,
  label,
  balanceLabel,
  balance,
  price,
  rate,
  unavailableText
}: PaymentOptionProps) {
  const id = useId()
  const unit = UNIT[currency]
  const unavailable = disabled && unavailableText != null
  const describedBy = [`${id}-balance`, `${id}-price`, rate != null ? `${id}-rate` : null, unavailable ? `${id}-unavailable` : null]
    .filter(Boolean)
    .join(' ')
  return (
    <label className={styles.root} data-checked={checked || undefined} data-disabled={disabled || undefined}>
      <RadioControl
        className={styles.control}
        look="check"
        variant="filled"
        name={name}
        value={value}
        checked={checked}
        disabled={disabled}
        onChange={() => onSelect(value)}
        aria-labelledby={`${id}-label`}
        aria-describedby={describedBy}
      />
      <CurrencyTip currency={currency === 'credits' ? 'credits' : { network: 'ethereum' }}>
        {(ref) =>
          currency === 'credits' ? (
            <img ref={ref} className={styles.currency} src={creditsCoin} alt="" aria-hidden="true" width={32} height={32} />
          ) : (
            <GeneralMana ref={ref} className={styles.currency} size={32} aria-hidden="true" />
          )
        }
      </CurrencyTip>
      <span className={styles.info}>
        <span id={`${id}-label`} className={styles.label}>
          {label}
        </span>
        {/* The spaces between the parts are for the read text: a flex line doesn't draw them. */}
        <span id={`${id}-balance`} className={styles.balance}>
          {balanceLabel}{' '}
          <Mark currency={currency} size={12} />{' '}
          <span>
            {balance}
            <span className={styles.unit}> {unit}</span>
          </span>
        </span>
        {/* A phone draws the rate under the balance; the desktop one under the price is the one read. */}
        {rate != null ? (
          <span className={`${styles.rate} ${styles.rateUnderBalance}`} aria-hidden="true">
            {rate}
          </span>
        ) : null}
        {unavailable ? (
          <span id={`${id}-unavailable`} className={styles.unavailable}>
            {unavailableText}
          </span>
        ) : null}
      </span>
      <span className={styles.price}>
        <span id={`${id}-price`} className={styles.amount}>
          <Mark currency={currency} size={20} />
          <span>
            {price}
            <span className={styles.unit}> {unit}</span>
          </span>
        </span>
        {rate != null ? (
          <span id={`${id}-rate`} className={`${styles.rate} ${styles.rateUnderPrice}`}>
            {rate}
          </span>
        ) : null}
      </span>
    </label>
  )
}
