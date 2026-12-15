// The gift's transfer, drawn over the app by the host that signs it (the Sites /play web shell): first "Send Gift to"
// the recipient with the item, for the player to confirm with SEND GIFT where the wallet is; then "Preparing Gift for"
// the recipient with the item while the wallet signs (after ten seconds, a hint that it is taking longer, linking to
// the activity page), then "Gift Sent to <name>!" with rays and OK, or "Something went wrong" with TRY AGAIN and
// Contact Support. The host resolves the recipient and the item itself.

import { Button, Spinner } from '@dcl/one-ui'
import { ArmedButton, Avatar, Modal, ModalActions, ModalTitle, VerifiedBadge } from '../../design'
import { ItemTile, RaysPopup } from '../rewards/RewardPopup'
import dialog from '../../design/ExplorerDialog.module.css'
import styles from './GiftTransferPanel.module.css'

export interface GiftTransferRecipient {
  address: string
  name?: string
  /** A claimed NAME: drawn with the verified mark; any other name shows its `#tag`. */
  claimed?: boolean
  /** `#rgb` or `#rrggbb`; drawn only as a colour. */
  nameColor?: string
  /** An https face snapshot. */
  face?: string
}

export interface GiftTransferItem {
  name: string
  image?: string
  rarity: string
  category?: string
}

export type GiftTransferView =
  | { step: 'loading' }
  | { step: 'confirm'; recipient: GiftTransferRecipient; item: GiftTransferItem }
  | { step: 'preparing'; recipient: GiftTransferRecipient; item: GiftTransferItem; status: string; slow: boolean }
  | { step: 'sent'; recipient: GiftTransferRecipient }
  | { step: 'failed' }

export interface GiftTransferHandlers {
  onClose: () => void
  /** The confirm step's SEND GIFT: only this press lets the host sign. */
  onConfirm: () => void
  onRetry: () => void
  /** The slow hint's link: where the gift's delivery shows. */
  onActivity: () => void
  onSupport: () => void
}

export const GIFT_STATUS_WEB3 = 'A browser window should open for you to confirm the transaction.'
/** An email or social account's wallet signs with no window of its own. */
export const GIFT_STATUS_MANAGED = 'Processing...'

const shortAddress = (a: string): string => `${a.slice(0, 6)}…${a.slice(-4)}`
const nameOf = (r: GiftTransferRecipient): string => r.name || shortAddress(r.address)

/** A claimed NAME is verified; any other name is the account's to set, so its #tag says whose it is. */
function Mark({ recipient }: { recipient: GiftTransferRecipient }): React.JSX.Element | null {
  if (recipient.claimed) return <VerifiedBadge size={14} />
  return recipient.name ? <span className={styles.tag}>#{recipient.address.slice(-4)}</span> : null
}

function Recipient({ recipient, size }: { recipient: GiftTransferRecipient; size: number }): React.JSX.Element {
  return <Avatar src={recipient.face} name={nameOf(recipient)} color={recipient.nameColor} size={size} />
}

export function GiftTransferPanel({ view, handlers }: { view: GiftTransferView; handlers: GiftTransferHandlers }): React.JSX.Element {
  switch (view.step) {
    case 'loading':
      return (
        <Modal look="explorer" className={`${dialog.card} ${dialog.noActions}`} ariaLabel="Preparing Gift">
          <div className={styles.centre}>
            <Spinner variant="thin" />
          </div>
        </Modal>
      )
    case 'confirm':
      return (
        <Modal look="explorer" className={dialog.card} ariaLabel={`Send Gift to ${nameOf(view.recipient)}`}>
          <ModalTitle title={<span className={dialog.heading}>Send Gift to</span>} centered onClose={handlers.onClose} closeLabel="Close" />
          <div className={styles.body}>
            <div className={styles.recipient}>
              <Recipient recipient={view.recipient} size={32} />
              <span className={styles.name} style={view.recipient.nameColor ? { color: view.recipient.nameColor } : undefined}>
                {nameOf(view.recipient)}
              </span>
              <Mark recipient={view.recipient} />
            </div>
            <span className={styles.address}>{view.recipient.address}</span>
            <ItemTile rarity={view.item.rarity} image={view.item.image} category={view.item.category} />
            <span className={styles.itemName}>{view.item.name}</span>
            <p className={styles.hint}>Gifting an item cannot be undone.</p>
          </div>
          <ModalActions equal className={dialog.actions}>
            <Button appearance="hud" variant="dark" size="dialog" onClick={handlers.onClose}>
              CANCEL
            </Button>
            {/* Opened by a press in the app (the picker's SEND GIFT): a second click of that press must not send. */}
            <ArmedButton size="dialog" onClick={handlers.onConfirm}>
              SEND GIFT
            </ArmedButton>
          </ModalActions>
        </Modal>
      )
    case 'preparing':
      return (
        <Modal look="explorer" className={`${dialog.card} ${dialog.noActions}`} ariaLabel={`Preparing Gift for ${nameOf(view.recipient)}`}>
          <ModalTitle title={<span className={dialog.heading}>Preparing Gift for</span>} centered onClose={handlers.onClose} closeLabel="Close" />
          <div className={styles.body}>
            <div className={styles.recipient}>
              <Recipient recipient={view.recipient} size={32} />
              <span className={styles.name} style={view.recipient.nameColor ? { color: view.recipient.nameColor } : undefined}>
                {nameOf(view.recipient)}
              </span>
              <Mark recipient={view.recipient} />
            </div>
            <ItemTile rarity={view.item.rarity} image={view.item.image} category={view.item.category} />
            <span className={styles.itemName}>{view.item.name}</span>
            <div className={styles.status} role="status">
              <Spinner variant="thin" size={18} />
              <span>{view.status}</span>
            </div>
            {view.slow && (
              <p className={styles.hint}>
                Sending your gift is taking longer than expected. You can close this window and check delivery status{' '}
                <button type="button" className={styles.link} onClick={handlers.onActivity}>
                  here
                </button>
                .
              </p>
            )}
          </div>
        </Modal>
      )
    case 'sent':
      return (
        <div className={styles.sent} onClick={handlers.onClose}>
          <RaysPopup labelledBy="gift-sent-title">
            <Recipient recipient={view.recipient} size={96} />
            <h2 id="gift-sent-title" className={styles.sentTitle}>
              Gift Sent to <span style={view.recipient.nameColor ? { color: view.recipient.nameColor } : undefined}>{nameOf(view.recipient)}</span>!
            </h2>
            <Button appearance="hud" size="lg" onClick={handlers.onClose}>
              OK
            </Button>
          </RaysPopup>
        </div>
      )
    case 'failed':
      return (
        <Modal look="explorer" className={dialog.card} ariaLabel="Something went wrong">
          <ModalTitle title={<span className={dialog.heading}>Something went wrong</span>} centered />
          <p className={styles.failed}>
            Your gift wasn&apos;t delivered. Please try again or contact Support.{' '}
            <button type="button" className={styles.link} onClick={handlers.onSupport}>
              Contact Support
            </button>
          </p>
          <ModalActions equal className={dialog.actions}>
            <Button appearance="hud" variant="dark" size="dialog" onClick={handlers.onClose}>
              CLOSE
            </Button>
            <Button appearance="hud" size="dialog" onClick={handlers.onRetry}>
              TRY AGAIN
            </Button>
          </ModalActions>
        </Modal>
      )
  }
}
