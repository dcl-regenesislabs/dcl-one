// Buy MANA by card, as the design system's Web file draws it (Flow B · Generic purchase, 3846:36735): the introduction
// (buy-mana/introduction, 3846:36792), Transak's checkout in a frame (not designed by us; Transak asks for the amount),
// the purchase processing (buy-mana/processing, 3846:36954) and "You're all set!" (buy-mana/success-generic,
// 3846:37525), each on the web modal with its title bar. The ends without MANA (failed, cancelled, refunded) and the
// stopped follow are not designed: they take the same modal with the error illustration. The caller owns the widget
// URL, the order and its follow; the dialog only shows them. The old Marketplace's buy-MANA-with-fiat flow
// (decentraland-dapps BuyManaWithFiatModal, then Transak's widget) is its model.

import type { Ref, RefObject } from 'react'

import { Button } from '../../components/Button/Button'
import { Modal } from '../../components/Modal/Modal'
import { Spinner } from '../../components/Spinner/Spinner'
import { Tag } from '../../components/Tag/Tag'
import { GeneralMana, GeneralWallet } from '../../foundations/icons/general'
import { GeneralClock } from '../../foundations/icon-additions'
import { transakManaFigure } from '../../../shop/checkout/lib/transak'
import illustrationError from './assets/modal/illustration-error.png'
import illustrationSuccess from './assets/modal/illustration-success.png'
import { ShopManaMark } from './ShopManaMark'
import styles from './ShopBuyManaDialog.module.css'

export type ShopBuyManaNetwork = 'ethereum' | 'polygon'
/**
 * How the order is going. `untracked`: the dialog stopped checking (the order can't be read, or it took too long); the
 * MANA may still arrive.
 */
export type ShopBuyManaOutcome = 'pending' | 'completed' | 'failed' | 'cancelled' | 'refunded' | 'untracked'

export type ShopBuyManaStep =
  | {
      /** The introduction: what MANA is, how buying it by card works, and Continue to Transak. */
      kind: 'intro'
      onContinue: () => void
      /** Transak's page is being prepared: Continue waits. */
      busy?: boolean
      /** Why Transak could not open. */
      error?: string | null
    }
  | {
      kind: 'widget'
      /** Transak's page, or null while the dialog waits on Transak (opening it, or reading an order after a close). */
      url: string | null
      /** What the dialog waits on while `url` is null: "Opening Transak" by default, "Checking your order" after a close. */
      waiting?: string
      /** The widget's frame, whose window the caller hears from. */
      frameRef?: Ref<HTMLIFrameElement>
    }
  | {
      kind: 'status'
      outcome: ShopBuyManaOutcome
      /** The network the MANA lands on: its mark sits by the amount. */
      network: ShopBuyManaNetwork
      /** The MANA the order buys, once the node's order read says it. */
      manaAmount?: number
      /** The delivery's transaction on the network's explorer, once there is one. */
      txHref?: string | null
      /** Transak's own words on a failed order. */
      reason?: string | null
      /** Another try, after an order that ended without MANA. */
      onRetry?: () => void
      /** Where the received MANA shows, after it arrived. Without it, "You're all set!" offers only Continue shopping. */
      onViewBalance?: () => void
    }

export type ShopBuyManaDialogProps = {
  step: ShopBuyManaStep
  onClose: () => void
  /** Where focus goes when the dialog closes, instead of the control that opened it. */
  returnFocusRef?: RefObject<HTMLElement | null>
  /** Where focus goes when that control left the page while the dialog was open. */
  returnFocusFallbackRef?: RefObject<HTMLElement | null>
}

const ENDED: Record<'failed' | 'cancelled' | 'refunded' | 'untracked', { title: string; text: string }> = {
  failed: { title: "The payment didn't go through", text: "Transak couldn't complete this purchase. No MANA was sent." },
  cancelled: { title: 'The purchase was cancelled', text: 'No MANA was sent.' },
  refunded: { title: 'The payment was refunded', text: 'Transak refunded this purchase. No MANA was sent.' },
  untracked: {
    title: 'We stopped checking this order',
    text: 'If Transak took your payment, your MANA still arrives in your account, and your balance will show it.'
  }
}

function titleOf(step: ShopBuyManaStep): string {
  if (step.kind !== 'status') return 'Buy MANA'
  if (step.outcome === 'pending') return 'Your MANA is on its way!'
  if (step.outcome === 'completed') return "You're all set!"
  return ENDED[step.outcome].title
}

/** The MANA amount with its network's mark: `md` in the processing summary, `lg` and signed in "You're all set!". */
function ManaFigure({ network, amount, size }: { network: ShopBuyManaNetwork; amount: number; size: 'md' | 'lg' }) {
  const figure = transakManaFigure(amount)
  if (figure === null) return null
  return (
    <span className={styles.figure} data-size={size}>
      <ShopManaMark network={network} size={size === 'lg' ? 20 : 16} />
      {size === 'lg' ? `+${figure}` : figure}
    </span>
  )
}

function Intro({ step }: { step: Extract<ShopBuyManaStep, { kind: 'intro' }> }) {
  return (
    <div className={styles.column}>
      <p className={styles.lead}>
        MANA is Decentraland&apos;s cryptocurrency, used to purchase LAND, NAMEs and other items in the Shop.
      </p>
      <ul className={styles.box}>
        <li className={styles.benefit}>
          <GeneralWallet size={20} aria-hidden="true" focusable="false" />
          Buy with a credit or debit card
        </li>
        <li className={styles.benefit}>
          <GeneralMana size={20} aria-hidden="true" focusable="false" />
          MANA is added directly to your account
        </li>
        <li className={styles.benefit}>
          <GeneralClock size={20} aria-hidden="true" focusable="false" />
          Your purchase may take a few minutes
        </li>
      </ul>
      {step.error ? (
        <p className={styles.error} role="alert">
          {step.error}
        </p>
      ) : null}
      <div className={styles.action}>
        <Button size="lg" className={styles.wide} loading={step.busy} onClick={() => (step.busy ? undefined : step.onContinue())}>
          Continue to Transak
        </Button>
        <p className={styles.footnote}>Payments are securely processed by Transak.</p>
      </div>
    </div>
  )
}

function statusBody(step: Extract<ShopBuyManaStep, { kind: 'status' }>) {
  if (step.outcome === 'pending') {
    const amount = step.manaAmount !== undefined && transakManaFigure(step.manaAmount) !== null ? step.manaAmount : null
    return (
      <>
        <div className={styles.group} role="status">
          <Spinner variant="light" size={64} label="Waiting for the MANA" />
          <p className={styles.text}>
            Your purchase is being processed. It may take a few minutes for MANA to appear in your account.
          </p>
        </div>
        <dl className={styles.box}>
          <div className={styles.row}>
            <dt className={styles.rowLabel}>Purchase status</dt>
            <dd className={styles.rowValue}>
              <Tag variant="label">Processing</Tag>
            </dd>
          </div>
          {amount !== null ? (
            <div className={styles.row}>
              <dt className={styles.rowLabel}>Amount</dt>
              <dd className={styles.rowValue}>
                <ManaFigure network={step.network} amount={amount} size="md" />
              </dd>
            </div>
          ) : null}
        </dl>
        <p className={styles.note}>We&apos;ll notify you as soon as your MANA is available.</p>
      </>
    )
  }
  if (step.outcome === 'completed') {
    return (
      <div className={styles.group} role="status">
        <img className={styles.illustration} src={illustrationSuccess} alt="" width={60} height={60} />
        {step.manaAmount !== undefined ? <ManaFigure network={step.network} amount={step.manaAmount} size="lg" /> : null}
        <p className={styles.text}>Your MANA has been added to your account and is ready to use.</p>
      </div>
    )
  }
  const ended = ENDED[step.outcome]
  return (
    <div className={styles.group} role="status">
      <img className={styles.illustration} src={illustrationError} alt="" width={60} height={60} />
      <p className={styles.text}>{ended.text}</p>
      {step.reason ? <p className={styles.reason}>{step.reason}</p> : null}
    </div>
  )
}

function statusActions(step: Extract<ShopBuyManaStep, { kind: 'status' }>, onClose: () => void) {
  if (step.outcome === 'pending') {
    return (
      <>
        {step.txHref ? (
          <Button size="lg" variant="secondary" href={step.txHref} target="_blank" rel="noreferrer">
            View transaction details
          </Button>
        ) : (
          <Button size="lg" variant="secondary" disabled>
            View transaction details
          </Button>
        )}
        <Button size="lg" onClick={onClose}>
          Continue exploring
        </Button>
      </>
    )
  }
  if (step.outcome === 'completed') {
    return (
      <>
        {step.onViewBalance ? (
          <Button size="lg" variant="secondary" onClick={step.onViewBalance}>
            View balance
          </Button>
        ) : null}
        <Button size="lg" onClick={onClose}>
          Continue shopping
        </Button>
      </>
    )
  }
  // "Done", not "Close": the title bar's close already has that name, and two controls named alike can't be told apart.
  return step.onRetry ? (
    <>
      <Button size="lg" variant="secondary" onClick={onClose}>
        Done
      </Button>
      <Button size="lg" onClick={step.onRetry}>
        Try again
      </Button>
    </>
  ) : (
    <Button size="lg" onClick={onClose}>
      Done
    </Button>
  )
}

/**
 * The Buy MANA dialog. `intro` explains buying MANA by card and leads to Transak; `widget` shows Transak's checkout
 * in a frame, which asks for the amount; `status` says how the order is going or how it ended. A press beside the
 * checkout doesn't close the dialog while the buyer is in it.
 */
export function ShopBuyManaDialog({ step, onClose, returnFocusRef, returnFocusFallbackRef }: ShopBuyManaDialogProps) {
  return (
    <Modal
      layout="titled"
      title={titleOf(step)}
      closeOnBackdrop={step.kind !== 'widget'}
      onClose={onClose}
      returnFocusRef={returnFocusRef}
      returnFocusFallbackRef={returnFocusFallbackRef}
      actions={step.kind === 'status' ? statusActions(step, onClose) : undefined}
    >
      {step.kind === 'intro' ? (
        <Intro step={step} />
      ) : step.kind === 'widget' ? (
        <div className={styles.widget}>
          <Spinner
            variant="light"
            size={40}
            label={step.url ? 'Loading Transak' : (step.waiting ?? 'Opening Transak')}
            className={styles.widgetSpinner}
          />
          {step.url ? (
            <iframe
              ref={step.frameRef}
              className={styles.frame}
              src={step.url}
              title="Transak checkout"
              allow="camera;microphone;payment"
            />
          ) : null}
        </div>
      ) : (
        <div className={styles.column}>{statusBody(step)}</div>
      )}
    </Modal>
  )
}
