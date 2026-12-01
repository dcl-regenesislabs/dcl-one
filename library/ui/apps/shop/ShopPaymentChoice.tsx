// from: shop@94584a5c:app/src/components/PaymentMethodStep/PaymentMethodStep.tsx, app/src/components/PaymentCtas/PaymentCtas.tsx;
//       supersedes v2 ui3/src/marketplace/components/MkPaymentSection.tsx
import { ShopCreditsAmount, ShopManaAmount } from './ShopCurrencyAmount'
import { useId } from 'react'

import { outageText, reasonText } from '../../../shop/payment/copy'
import type { PaymentOptionView, PaymentPresentation } from '../../../shop/payment/presentation'
import type { PaymentMethod } from '../../../shop/model/payment'
import { chainLabel } from '../../../shop/model/chain'
import { creditsCeil, creditsFloor, mulCents, mulMana } from '../../../shop/model/money'

import styles from './ShopPaymentChoice.module.css'

function stateNote(option: PaymentOptionView): string | null {
  switch (option.state.kind) {
    case 'ready':
      return null
    case 'signInRequired':
      return 'Sign in to pay with Credits.'
    case 'topUpRequired': {
      const short = creditsCeil(option.state.short)
      return `Your balance is ${short} ${short === 1 ? 'Credit' : 'Credits'} short. Top up to pay with Credits.`
    }
    case 'insufficientMana':
      return "Your wallet doesn't hold enough MANA for this."
    case 'walletRequired':
      return 'Needs a web3 wallet.'
    case 'unavailable':
      return outageText(option.method, option.state.missing, option.state.withheld)
  }
}

function Price({
  option,
  quantity,
  chainId
}: {
  option: PaymentOptionView
  quantity: number
  chainId: number
}) {
  if (option.method === 'credits') {
    const each = option.charge
    const total = each === null ? null : mulCents(each, quantity)
    return total === null ? (
      <span className={styles.na}>Price unavailable</span>
    ) : (
      <ShopCreditsAmount credits={creditsFloor(total)} />
    )
  }
  const q = option.quote?.method === 'mana' ? option.quote.amount : null
  const total = q === null ? null : mulMana(q, quantity)
  return total === null ? (
    <span className={styles.na}>Price unavailable</span>
  ) : (
    <ShopManaAmount wei={total} chainId={chainId} />
  )
}

export type PaymentChoiceProps = {
  view: PaymentPresentation
  selected: PaymentMethod | null
  onSelect(method: PaymentMethod): void
  quantity: number
  manaChainId: number
  disabled?: boolean
  onRetry?(): void
  label: string
  hidePrice?: boolean
}

export function ShopPaymentChoice({
  view,
  selected,
  onSelect,
  quantity,
  manaChainId,
  disabled = false,
  onRetry,
  label,
  hidePrice = false
}: PaymentChoiceProps) {
  const name = useId()
  const current = selected ?? view.primary
  const hasOutage = view.options.some((o) => o.state.kind === 'unavailable')

  if (view.manaOnly) {
    const mana = view.options.find((o) => o.method === 'mana')
    return (
      <div className={`${styles.root} ${styles.manaOnly}`} data-testid="payment-mana-only">
        <div className={styles.row}>
          <span className={styles.tag}>Paid in MANA on {chainLabel(manaChainId)}</span>
          {hidePrice ? null : mana ? (
            <Price option={mana} quantity={quantity} chainId={manaChainId} />
          ) : (
            <span className={styles.na}>Price unavailable</span>
          )}
        </div>
        {view.reasons.length > 0 ? (
          <p className={styles.why}>{view.reasons.map(reasonText).join(' ')}</p>
        ) : null}
        {mana && stateNote(mana) ? <p className={styles.note}>{stateNote(mana)}</p> : null}
        {hasOutage && onRetry ? (
          <button type="button" className={styles.retry} onClick={onRetry}>
            Check the price again
          </button>
        ) : null}
      </div>
    )
  }

  return (
    <fieldset className={styles.root} disabled={disabled} data-testid="payment-choice">
      <legend className={styles.legend}>Pay {label} with</legend>
      {view.options.map((option) => {
        const note = stateNote(option)
        return (
          <label
            key={option.method}
            className={styles.option}
            data-method={option.method}
            data-state={option.state.kind}
            data-selected={current === option.method || undefined}
          >
            <input
              type="radio"
              name={name}
              value={option.method}
              checked={current === option.method}
              onChange={() => onSelect(option.method)}
            />
            <span>
              {option.method === 'credits' ? 'Credits' : `MANA on ${chainLabel(manaChainId)}`}
            </span>
            {hidePrice ? (
              <span />
            ) : (
              <Price option={option} quantity={quantity} chainId={manaChainId} />
            )}
            {note ? <span className={styles.note}>{note}</span> : null}
            {option.method === 'mana' && option.mixed ? (
              <span className={styles.mixed}>
                Or {option.mixed.credits} Credits and the rest in MANA, from the item page.
              </span>
            ) : null}
          </label>
        )
      })}
      {hasOutage && onRetry ? (
        <button type="button" className={styles.retry} onClick={onRetry}>
          Check the price again
        </button>
      ) : null}
    </fieldset>
  )
}
