// ShopModal — the design system's Explorer modal (explorer-modal/no-title-bar/…/desktop), as the Shop's dialogs use it:
// a 600px Brand/Purple Dark card with a pink glow off its top-right corner and another under its bottom edge, a centred
// 472px column whose sections stand 32px apart, and its CTA row last (`wide`: an 800px card around a 672px column, for
// content laid out across, such as the Credits packs; `preview`: the Shop file's Buy Item with the avatar, a 769px card
// around a 649px column, 60px in from each side). With `onClose`, the design's close-button (filled, 40px) stands
// 16px in from its top-right corner. The card is at most its container's height less 40px; content past it scrolls inside
// the card's padding while the close-button stays put. Presentational: the host draws the scrim, places the card and owns
// focus and Escape.

import { CloseButton, useInsideModal } from '@dcl/one-ui'
import styles from './ShopModal.module.css'

export interface ShopModalProps {
  /** The dialog's accessible name (its title). */
  label: string
  children: React.ReactNode
  /** The CTA row under the content. */
  actions?: React.ReactNode
  /** Work in progress (Processing): said to assistive technology. */
  busy?: boolean
  /** `wide`: the 800px card with a 672px column; `preview`: the 769px card with a 649px column. */
  size?: 'md' | 'wide' | 'preview'
  /** Shows the close-button at the top-right corner, which calls this. */
  onClose?: () => void
  /** The close-button's accessible name. */
  closeLabel?: string
  /** `alertdialog` for a step that reports a failure. */
  role?: 'dialog' | 'alertdialog'
}

export function ShopModal({ label, children, actions, busy = false, size = 'md', onClose, closeLabel = 'Close', role = 'dialog' }: ShopModalProps): React.JSX.Element {
  const inDialog = useInsideModal()
  return (
    // Inside the shared Modal (the /play shell's dialogs) that dialog is the modal one: a `dialog` card is a named group.
    <div className={styles.modal} data-size={size} role={inDialog && role === 'dialog' ? 'group' : role} aria-modal={inDialog ? undefined : true} aria-label={label} aria-busy={busy || undefined}>
      {onClose != null && <CloseButton variant="filled" className={styles.close} aria-label={closeLabel} onClick={onClose} />}
      <div className={styles.scroll}>
        <div className={styles.content}>
          {children}
          {actions != null && (
            <div className={styles.actions} data-dialog-actions="">
              {actions}
            </div>
          )}
        </div>
      </div>
    </div>
  )
}

/**
 * A section's header: its illustration (if any), its title, and what stands under the title (a balance, a count),
 * 16px apart.
 */
export function ShopModalHeader({ children }: { children: React.ReactNode }): React.JSX.Element {
  return <div className={styles.header}>{children}</div>
}
