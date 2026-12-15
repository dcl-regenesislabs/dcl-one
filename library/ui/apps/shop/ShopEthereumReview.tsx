// The confirmation of a purchase an account pays on Ethereum from its own address: the item, its price, the network fee
// (about, and the most it can be), each in USD beside it when a rate is given, and the transactions it sends.
// Confirming here is what sends them: there is no wallet pop-up after it. On the web modal with its title bar, in the
// Buy MANA dialog's look.
import type { RefObject } from 'react'
import { Button } from '../../components/Button/Button'
import { ItemThumb } from '../../components/ItemThumb/ItemThumb'
import { ManaAmount } from '../../components/ManaAmount/ManaAmount'
import { Modal } from '../../components/Modal/Modal'
import type { RarityTagRarity } from '../../components/RarityTag/RarityTag'
import { formatMana, type ManaWei } from '../../../shop/model/money'
import { formatEth, formatUsdAbout, type ShopEthereumUsd } from './shopEthereumFunds'
import dialog from './ShopBuyManaDialog.module.css'
import styles from './ShopEthereumPay.module.css'

/** A transaction a purchase sends: allowing the contract to take the MANA, then the purchase or the registration. */
export type ShopEthereumStep = 'approve' | 'buy' | 'register'

/** What is being bought, as the confirmation and the purchase complete show it. */
export type ShopEthereumItem = {
  name: string
  /** What it is, as the line under the name says: "LAND", "Wearable", "NAME". */
  kind: string
  /** Missing or failing, the picture shows the shared image icon. */
  image?: string | null
  /** A wearable's or emote's rarity: the picture's glow. None is the base gray. */
  rarity?: RarityTagRarity
}

export type ShopEthereumReviewProps = {
  item: ShopEthereumItem
  /** Who takes the MANA once it is allowed, as the approve step names it: "the Marketplace". */
  spender: string
  /** MANA wei. */
  price: bigint
  /**
   * MANA wei the approve step lets `spender` spend, when it differs from `price`: the most a price set in USD may come to.
   * Missing or null, the approve step authorizes the price.
   */
  approve?: bigint | null
  /** ETH wei, every step together. */
  fee: { likely: bigint; max: bigint }
  steps: readonly ShopEthereumStep[]
  /** MANA/USD and ETH/USD: the price and the fee show about what they are in USD. */
  usd?: ShopEthereumUsd
  onConfirm(): void
  onClose(): void
  /** While the confirmation is being sent: the button shows it, and nothing can be confirmed twice. */
  busy?: boolean
  returnFocusRef?: RefObject<HTMLElement | null>
}

const STEP_NAME = { approve: 'Authorize MANA', buy: 'Buy', register: 'Register' } as const

function stepText(
  step: ShopEthereumStep,
  { spender, price, cap, kind: shown }: { spender: string; price: string; cap: string | null; kind: string }
): string {
  // "LAND" and "NAME" keep their capitals in a sentence; "Wearable" doesn't.
  const kind = shown === shown.toUpperCase() ? shown : shown.toLowerCase()
  if (step === 'approve')
    // What the authorization allows, never that it is used once: a cap above the price can leave MANA authorized.
    return cap === null ? `Authorize MANA: lets ${spender} spend the ${price} MANA.` : `Authorize MANA: lets ${spender} spend up to ${cap} MANA.`
  if (step === 'register') return `Register: the ${kind} comes to your account.`
  return `Buy: the ${kind} comes to your account.`
}

/** The last look at a purchase on Ethereum before it is sent. */
export function ShopEthereumReview({ item, spender, price, approve, fee, steps, usd, onConfirm, onClose, busy, returnFocusRef }: ShopEthereumReviewProps) {
  // Exact, as the purchase complete shows it: the amount the buyer authorizes is the amount they pay, unless the approve
  // step authorizes more (a price set in USD), which the step names.
  const shownPrice = formatMana(price as ManaWei, { group: true })
  const cap = approve != null && approve !== price ? formatMana(approve as ManaWei, { group: true }) : null
  const priceUsd = formatUsdAbout(price, usd?.mana)
  const feeUsd = formatUsdAbout(fee.likely, usd?.eth)
  const final = steps.includes('register') ? 'register' : 'buy'
  const approves = steps.includes('approve')
  const action = approves ? `Authorize and ${final}` : final === 'register' ? 'Register' : 'Buy'
  const several = steps.length > 1
  return (
    <Modal layout="titled" title="Confirm your purchase" onClose={onClose} returnFocusRef={returnFocusRef}>
      <div className={dialog.column} data-testid="ethereum-review">
        <div className={styles.item}>
          <ItemThumb image={item.image} rarity={item.rarity} size={72} />
          <span className={styles.itemText}>
            <span className={styles.itemName}>{item.name}</span>
            <span className={styles.itemKind}>{item.kind} · sold on Ethereum</span>
          </span>
        </div>
        <dl className={dialog.box}>
          <div className={dialog.row}>
            <dt className={dialog.rowLabel}>Price</dt>
            <dd className={`${dialog.rowValue} ${dialog.figure}`}>
              <ManaAmount amount={shownPrice} network="ethereum" iconSize={16} />
              {priceUsd ? <span className={styles.usd}>{priceUsd}</span> : null}
            </dd>
          </div>
          <div className={dialog.row}>
            <dt className={dialog.rowLabel}>Network fee</dt>
            <dd className={styles.value}>
              <span className={dialog.figure}>
                about {formatEth(fee.likely, 'up')} ETH
                {feeUsd ? <span className={styles.usd}>{feeUsd}</span> : null}
              </span>
              <span className={styles.valueNote}>
                up to {formatEth(fee.max, 'up')}
                {several ? ` · ${steps.map((step) => STEP_NAME[step]).join(' + ')}` : null}
              </span>
            </dd>
          </div>
        </dl>
        {several ? (
          <ol className={styles.steps}>
            {steps.map((step) => (
              <li key={step}>{stepText(step, { spender, price: shownPrice, cap, kind: item.kind })}</li>
            ))}
          </ol>
        ) : null}
        <div className={dialog.action}>
          {/* Guarded while busy, not disabled: a disabled button would drop the keyboard focus out of the dialog. */}
          <Button size="lg" className={dialog.wide} onClick={onConfirm} loading={busy}>
            {action}
          </Button>
          <p className={dialog.footnote}>
            No wallet pop-up: confirming here sends {steps.length === 2 ? 'both' : several ? 'them' : 'it'} from your email account.
          </p>
        </div>
      </div>
    </Modal>
  )
}
