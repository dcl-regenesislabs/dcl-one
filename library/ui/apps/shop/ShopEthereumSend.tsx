// A purchase an account pays on Ethereum from its own address, once confirmed: its transactions on their way, the fee
// that rose past what was confirmed before a step was sent (what the steps before it cost), a purchase that didn't go
// through (what each step cost), one Ethereum hasn't confirmed yet (no new try from here: it can still go through), and
// the purchase complete. On the web modal with its title bar, in the Buy MANA dialog's look.
import type { ReactNode, RefObject } from 'react'
import { Alert } from '../../components/Alert/Alert'
import { Button } from '../../components/Button/Button'
import { CartItem } from '../../components/CartItem/CartItem'
import { ItemThumb } from '../../components/ItemThumb/ItemThumb'
import { Modal } from '../../components/Modal/Modal'
import { Spinner } from '../../components/Spinner/Spinner'
import { GeneralCheck, GeneralExternalLink, GeneralTime, GeneralWarning } from '../../foundations/icons/general'
import type { ManaWei } from '../../../shop/model/money'
import { formatEth, formatEthFee, formatUsdAbout, type ShopEthereumUsd } from './shopEthereumFunds'
import type { ShopEthereumItem, ShopEthereumStep } from './ShopEthereumReview'
import { ShopCatalogueManaAmount } from './ShopCataloguePrice'
import illustrationError from './assets/modal/illustration-error.png'
import dialog from './ShopBuyManaDialog.module.css'
import styles from './ShopEthereumPay.module.css'

/**
 * A step as it stands. `waiting`: not sent yet. `sent`: on its way. `confirmed` and `failed` (it reached Ethereum and was
 * turned down) cost their fee, given in `fee` (ETH wei) when it is known.
 */
export type ShopEthereumSentStep = { step: ShopEthereumStep; state: 'waiting' | 'sent' | 'confirmed' | 'failed'; fee?: bigint }

/** A step when the fee moved: it went through (and cost its fee), or it wasn't sent. None is on its way. */
export type ShopEthereumFeeMovedStep = { step: ShopEthereumStep; state: 'confirmed' | 'waiting'; fee?: bigint }

/** A step that went through, with its fee when it is known. */
export type ShopEthereumDoneStep<S extends ShopEthereumStep = ShopEthereumStep> = { step: S; state: 'confirmed'; fee?: bigint }

/** A complete purchase's steps: the purchase or the registration, after the MANA's authorization when it took one. */
export type ShopEthereumCompleteSteps =
  | readonly [ShopEthereumDoneStep<'buy' | 'register'>]
  | readonly [ShopEthereumDoneStep<'approve'>, ShopEthereumDoneStep<'buy' | 'register'>]

/**
 * Why a purchase was stopped before it was sent, as the check before sending found it: the item was `sold`, its listing
 * ended (`listing-ended`: cancelled or expired) or the NAME was registered first (`name-taken`).
 */
export type ShopEthereumRefusal = 'sold' | 'listing-ended' | 'name-taken'

export type ShopEthereumSendState =
  | { kind: 'sending'; steps: readonly ShopEthereumSentStep[] }
  /**
   * Before a step was sent, its fee rose past the most that was confirmed (`confirmedMax`, and `fee` now, for the steps
   * left). That step and the ones after it weren't sent; the ones before it went through and cost their fee.
   */
  | {
      kind: 'fee-moved'
      steps: readonly ShopEthereumFeeMovedStep[]
      confirmedMax: bigint
      fee: { likely: bigint; max: bigint }
      ethBalance: bigint
    }
  /**
   * `reverted`: a step reached Ethereum and was turned down; its fee is spent, the MANA isn't. `dropped`: another
   * transaction from the account took its place; nothing was charged for it.
   */
  | { kind: 'failed'; reason: 'reverted' | 'dropped'; steps: readonly ShopEthereumSentStep[] }
  /** Stopped before it was sent: `cause` says why when the check before sending could tell, and nothing more is guessed. */
  | { kind: 'failed'; reason: 'rejected'; cause?: ShopEthereumRefusal; steps: readonly ShopEthereumSentStep[] }
  /** Ethereum hasn't confirmed it yet, and it can still go through. */
  | { kind: 'unconfirmed' }
  /** Every step went through: the item, bought at `price` (MANA wei), is the account's now. The steps say what each cost. */
  | { kind: 'complete'; item: ShopEthereumItem; price: bigint; steps: ShopEthereumCompleteSteps }

export type ShopEthereumSendProps = {
  state: ShopEthereumSendState
  /** The last transaction sent, on the block explorer. */
  txUrl?: string | null
  /** `fee-moved` only: confirm the new fee. */
  onConfirmFee?: () => void
  /**
   * `fee-moved` only, while the new fee is being confirmed: the button shows it, and nothing is confirmed twice. The
   * button keeps the keyboard focus: it is guarded, not disabled.
   */
  busy?: boolean
  /** `fee-moved` only, when the ETH doesn't cover the new fee: get more (Buy ETH). Without it the warning offers nothing. */
  onBuyEth?: () => void
  /** `complete` only: open My Items. Without it the purchase complete offers only Continue shopping. */
  onMyItems?: () => void
  /** ETH/USD: the new fee shows about what it is in USD. */
  usd?: ShopEthereumUsd
  onClose(): void
  returnFocusRef?: RefObject<HTMLElement | null>
}

const TITLE = {
  sending: 'Purchase in progress',
  'fee-moved': 'The network fee went up',
  failed: "The purchase didn't go through",
  unconfirmed: 'Not confirmed yet',
  complete: 'Purchase complete!'
} as const

const DONE = { approve: 'MANA authorized', buy: 'Bought', register: 'Registered' } as const
const DOING = { approve: 'Authorizing MANA', buy: 'Buying', register: 'Registering' } as const
const TURNED_DOWN = { approve: 'Authorization turned down', buy: 'Buy turned down', register: 'Registration turned down' } as const

function stepLabel({ step, state }: ShopEthereumSentStep): string {
  if (state === 'confirmed') return DONE[step]
  if (state === 'failed') return TURNED_DOWN[step]
  if (state === 'sent') return `${DOING[step]}: waiting for the network`
  return `${DOING[step]}: not sent yet`
}

function StepIcon({ state }: { state: ShopEthereumSentStep['state'] }) {
  if (state === 'confirmed') return <GeneralCheck className={styles.stepIcon} data-state={state} size={20} aria-hidden="true" focusable="false" />
  if (state === 'failed') return <GeneralWarning className={styles.stepIcon} data-state={state} size={20} aria-hidden="true" focusable="false" />
  return <GeneralTime className={styles.stepIcon} data-state={state} size={20} aria-hidden="true" focusable="false" />
}

function Steps({ steps }: { steps: readonly ShopEthereumSentStep[] }) {
  return (
    <ul className={dialog.box}>
      {steps.map((sent) => (
        <li key={sent.step} className={`${dialog.benefit} ${styles.check}`} data-step={sent.step} data-state={sent.state}>
          <span className={styles.checkInfo}>
            <StepIcon state={sent.state} />
            {stepLabel(sent)}
          </span>
          {sent.fee !== undefined && (sent.state === 'confirmed' || sent.state === 'failed') ? (
            <span className={styles.stepCost}>
              {/* What it cost, exactly: a figure rounded up would read above what was paid. */}
              {sent.state === 'confirmed' ? 'fee paid' : 'fee spent'} · {formatEth(sent.fee, 'down', 18)} ETH
            </span>
          ) : null}
        </li>
      ))}
    </ul>
  )
}

function Explorer({ txUrl }: { txUrl?: string | null }) {
  if (!txUrl) return null
  return (
    <a className={styles.link} href={txUrl} target="_blank" rel="noopener noreferrer">
      View on Etherscan <GeneralExternalLink size={16} aria-hidden="true" focusable="false" />
    </a>
  )
}

const REFUSED: Record<ShopEthereumRefusal, string> = {
  sold: 'Someone else bought it first',
  'listing-ended': 'The listing is no longer available',
  'name-taken': 'Someone else registered this NAME first'
}

/** `charged`: a step before it went through, or reached Ethereum, and cost its fee (the steps list says which). */
function failedLead(state: Extract<ShopEthereumSendState, { kind: 'failed' }>, charged: boolean): string {
  if (state.reason !== 'rejected')
    return state.reason === 'reverted'
      ? "The network turned the purchase down (someone may have bought it first). Your MANA wasn't spent."
      : // "for it": the transaction that was dropped. A step before it may have cost its fee.
        'Another transaction from your account took its place. Nothing was charged for it.'
  if (state.cause)
    return charged ? `${REFUSED[state.cause]}, so the rest of your purchase wasn't sent.` : `${REFUSED[state.cause]}, so nothing was sent. Nothing was charged.`
  return charged ? 'The rest of your purchase was stopped before it was sent.' : 'It was stopped before anything was sent. Nothing was charged.'
}

/**
 * Where the purchase stands, first in every state and the same node in each (the spinner, an icon, an illustration or
 * the item above it, if any), so a screen reader announces the new text when the state changes: the fee went up, it
 * didn't go through, it's complete.
 */
function Status({ art, children }: { art?: ReactNode; children: ReactNode }) {
  return (
    <div className={dialog.group}>
      {art ?? null}
      <p className={dialog.lead} role="status">
        {children}
      </p>
    </div>
  )
}

/** The design system's modal illustration, as the Buy MANA dialog ends with it. */
function Illustration({ src }: { src: string }) {
  return <img className={dialog.illustration} src={src} alt="" width={60} height={60} />
}

function Body({ state, txUrl, onConfirmFee, busy, onBuyEth, onMyItems, usd, onClose }: Omit<ShopEthereumSendProps, 'returnFocusRef'>): ReactNode {
  // "Done", not "Close": the title bar's close already has that name, and two controls named alike can't be told apart.
  const done = (
    <Button size="lg" variant="secondary" className={dialog.wide} onClick={onClose}>
      Done
    </Button>
  )
  if (state.kind === 'sending') {
    const allSent = state.steps.every((step) => step.state !== 'waiting')
    return (
      <>
        <Status art={<Spinner variant="thick" size={40} aria-hidden />}>
          {allSent
            ? "Sent to Ethereum. It can take a few minutes; closing this doesn't stop it."
            : 'Sending to Ethereum. It can take a few minutes; keep this open until the purchase is sent.'}
        </Status>
        <Steps steps={state.steps} />
        <div className={dialog.action}>
          <Explorer txUrl={txUrl} />
        </div>
      </>
    )
  }
  if (state.kind === 'fee-moved') {
    const sentSome = state.steps.some((step) => step.state === 'confirmed')
    const approved = state.steps.some((step) => step.step === 'approve' && step.state === 'confirmed')
    const feeUsd = formatUsdAbout(state.fee.likely, usd?.eth)
    const shown = formatEthFee(state.fee, state.ethBalance, state.confirmedMax)
    const short = state.ethBalance < state.fee.max
    return (
      <>
        <Status>
          {sentSome
            ? 'Ethereum got busier before we sent the rest of your purchase, and its fee rose past what you confirmed. Nothing else was sent.'
            : 'Ethereum got busier before we sent your purchase, and the fee rose past what you confirmed. Nothing was sent and nothing was charged.'}
        </Status>
        {sentSome ? <Steps steps={state.steps} /> : null}
        <dl className={dialog.box}>
          <div className={dialog.row}>
            <dt className={dialog.rowLabel}>You confirmed</dt>
            {/* At the new most's decimals, which tell the two apart. */}
            <dd className={`${dialog.rowValue} ${dialog.figure} ${styles.struck}`}>
              up to {formatEth(state.confirmedMax, 'up', shown.decimals)} ETH
            </dd>
          </div>
          <div className={dialog.row}>
            <dt className={dialog.rowLabel}>Network fee now</dt>
            <dd className={styles.value}>
              <span className={dialog.figure}>
                about {shown.likely} ETH
                {feeUsd ? <span className={styles.usd}>{feeUsd}</span> : null}
              </span>
              <span className={styles.valueNote}>
                up to {shown.max} · you have {shown.held}
              </span>
            </dd>
          </div>
        </dl>
        {short ? (
          <Alert
            tone="warning"
            control={
              onBuyEth ? (
                <Button size="sm" variant="secondary" onClick={onBuyEth}>
                  Buy ETH
                </Button>
              ) : undefined
            }
          >
            You need more ETH for the new fee.
          </Alert>
        ) : null}
        <div className={dialog.action}>
          <Button size="lg" className={dialog.wide} onClick={onConfirmFee} loading={busy} disabled={!onConfirmFee || short}>
            Confirm the new fee
          </Button>
          <Button size="lg" variant="secondary" className={dialog.wide} onClick={onClose}>
            Cancel
          </Button>
          {approved ? <p className={dialog.footnote}>If you cancel, the approval stays: a new try skips it.</p> : null}
        </div>
      </>
    )
  }
  if (state.kind === 'failed') {
    const charged = state.steps.some((step) => step.state === 'confirmed' || step.state === 'failed')
    const turnedDown = state.steps.some((step) => step.state === 'failed')
    const approved = state.steps.some((step) => step.step === 'approve' && step.state === 'confirmed')
    const note = [turnedDown ? 'On Ethereum the fee is paid even when a step fails.' : null, approved ? 'The approval stays: a new try skips it.' : null]
      .filter(Boolean)
      .join(' ')
    return (
      <>
        <Status art={<Illustration src={illustrationError} />}>{failedLead(state, charged)}</Status>
        {state.steps.length > 0 ? <Steps steps={state.steps} /> : null}
        <div className={dialog.action}>
          {note ? <p className={dialog.footnote}>{note}</p> : null}
          <Explorer txUrl={txUrl} />
          {done}
        </div>
      </>
    )
  }
  if (state.kind === 'complete') {
    return (
      <>
        {/* As the other purchases end (Figma's purchase complete): the item, as the cart draws it, over the line. */}
        <Status
          art={
            <CartItem
              data-testid="ethereum-complete-item"
              art={<ItemThumb image={state.item.image} rarity={state.item.rarity} size={137} />}
              title={state.item.name}
              creator={{ name: state.item.kind }}
              price={<ShopCatalogueManaAmount wei={state.price as ManaWei} network="ethereum" size="lg" />}
            />
          }
        >
          {onMyItems ? 'Your purchase was successful! You can find it in the My Items tab.' : 'Your purchase was successful!'}
        </Status>
        <Steps steps={state.steps} />
        {txUrl ? (
          <div className={dialog.action}>
            <Explorer txUrl={txUrl} />
          </div>
        ) : null}
      </>
    )
  }
  return (
    <>
      <Status art={<GeneralTime size={40} aria-hidden="true" focusable="false" />}>
        Ethereum hasn&apos;t confirmed your purchase yet. It can still go through: check Etherscan before trying again.
      </Status>
      <div className={dialog.action}>
        <Explorer txUrl={txUrl} />
        {done}
      </div>
    </>
  )
}

/** Where a purchase on Ethereum stands once it was confirmed. */
export function ShopEthereumSend({ state, txUrl, onConfirmFee, busy, onBuyEth, onMyItems, usd, onClose, returnFocusRef }: ShopEthereumSendProps) {
  // The purchase complete ends as the others do, its two buttons side by side under the rest.
  const actions =
    state.kind === 'complete' ? (
      <>
        {onMyItems ? (
          <Button size="lg" variant="secondary" onClick={onMyItems}>
            My items
          </Button>
        ) : null}
        <Button size="lg" onClick={onClose}>
          Continue shopping
        </Button>
      </>
    ) : undefined
  return (
    <Modal layout="titled" title={TITLE[state.kind]} onClose={onClose} returnFocusRef={returnFocusRef} actions={actions}>
      <div className={dialog.column} data-testid="ethereum-send" data-state={state.kind}>
        <Body state={state} txUrl={txUrl} onConfirmFee={onConfirmFee} busy={busy} onBuyEth={onBuyEth} onMyItems={onMyItems} usd={usd} onClose={onClose} />
      </div>
    </Modal>
  )
}
