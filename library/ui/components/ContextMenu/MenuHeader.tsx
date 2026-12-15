import type { CSSProperties, ReactNode } from 'react'
import { GeneralCopy, GeneralVerified } from '../../foundations/icons/general'
import { MenusAdd } from '../../foundations/icons/menus'
import { Button } from '../Button/Button'
import { CopyFeedback } from '../CopyFeedback/CopyFeedback'
import styles from './MenuHeader.module.css'

/**
 * The head of a menu (Figma's `menu-header`). `user` names another player, as the design system's menu draws it:
 * an optional picture, the name, its tag and the shortened address. `profile` is the player's own menu, as the
 * Explorer Annex's me-panel draws it: the name centred, the wallet to copy and, with a link, INVITE FRIENDS to copy it.
 * The Explorer's menus on another player use the profile type too, with `copyName`, `addressLook: 'line'`, an
 * `avatar` (their picture, over the name) and an `action` (their friendship button).
 */
export type MenuHeaderProps =
  | { type?: 'user'; name: ReactNode; tag?: ReactNode; address?: string; avatar?: ReactNode }
  | {
      type: 'profile'
      name: ReactNode
      tag?: ReactNode
      /** The claimed-name badge after the name. */
      verified?: boolean
      /** The colour the player picked for their name: their data, not a palette value. */
      nameColor?: string
      /** The wallet the address row copies; no row without one. */
      address?: string
      /** The link INVITE FRIENDS copies; no button without one. */
      inviteLink?: string
      /** The text the name copies when pressed; the name is plain text without it. */
      copyName?: string
      /** `pill` (the default): the wallet in a filled button. `line`: the wallet as a dim line of text with its icon. */
      addressLook?: 'pill' | 'line'
      /** Drawn under the wallet across the header's width: a host's button on this player (a friendship). */
      action?: ReactNode
      /** The player's picture, centred over the name. */
      avatar?: ReactNode
    }

function shortAddress(address: string): string {
  if (address.length <= 13) return address
  return `${address.slice(0, 6)}…${address.slice(-4)}`
}

/** The Annex's copy-address: the first and last five characters. */
function shortWallet(address: string): string {
  return address.length > 10 ? `${address.slice(0, 5)}...${address.slice(-5)}` : address
}

/**
 * Drawn by a ContextMenu's `header` item. The profile type's two copy buttons are rows of that menu, which the arrow
 * keys reach and Tab does not, and each says it copied in its own label and to a screen reader.
 */
export function MenuHeader({ tabbable = false, ...props }: MenuHeaderProps & {
  /** The menu has no enabled row: the first copy button is its Tab stop. */
  tabbable?: boolean
}) {
  if (props.type !== 'profile') {
    const { name, tag, address, avatar } = props
    return (
      <div className={styles.user}>
        {avatar != null && avatar}
        <div className={styles.info}>
          <div className={styles.userName}>
            {name}
            {tag != null && <span className={styles.userTag}>{tag}</span>}
          </div>
          {address != null && <span className={styles.wallet}>{shortAddress(address)}</span>}
        </div>
      </div>
    )
  }
  const { name, tag, verified = false, nameColor, inviteLink, copyName, addressLook = 'pill', action, avatar } = props
  // an empty wallet is no wallet: nothing to copy
  const address = props.address || undefined
  const line = addressLook === 'line'
  const nameStyle = nameColor != null ? ({ '--menu-header-name': nameColor } as CSSProperties) : undefined
  const nameParts = (
    <>
      <span className={styles.base}>{name}</span>
      {tag != null && <span className={styles.profileTag}>{tag}</span>}
      {verified && <GeneralVerified size={18} className={styles.verified} role="img" aria-label="Verified" />}
    </>
  )
  return (
    <div className={line ? `${styles.profile} ${styles.profileLine}` : styles.profile}>
      {avatar != null && <div className={styles.picture}>{avatar}</div>}
      {copyName != null ? (
        <CopyFeedback
          value={copyName}
          as="div"
          showTooltip={false}
          durationMs={1200}
          successAnnouncement="Name copied!"
          errorAnnouncement="Could not copy the name"
        >
          {(copy, state) => (
            <button
              type="button"
              role="menuitem"
              tabIndex={tabbable ? 0 : -1}
              className={`${styles.profileName} ${styles.copyName}`}
              style={nameStyle}
              aria-label="Copy name"
              onClick={copy}
            >
              {state === 'copied' ? <span className={styles.copiedText}>Name copied!</span> : <span className={styles.nameRun}>{nameParts}</span>}
              <GeneralCopy size={16} className={styles.lineIcon} aria-hidden="true" />
            </button>
          )}
        </CopyFeedback>
      ) : (
        <p className={styles.profileName} style={nameStyle}>
          {nameParts}
        </p>
      )}
      {line && address != null && (
        <CopyFeedback
          value={address}
          as="div"
          showTooltip={false}
          durationMs={1200}
          successAnnouncement="Wallet copied!"
          errorAnnouncement="Could not copy the wallet address"
        >
          {(copy, state) => (
            <button
              type="button"
              role="menuitem"
              tabIndex={tabbable && copyName == null ? 0 : -1}
              className={styles.addressLine}
              aria-label="Copy wallet address"
              onClick={copy}
            >
              <span className={styles.addressText} aria-hidden="true">
                {state === 'copied' ? 'Wallet copied!' : shortWallet(address)}
              </span>
              <GeneralCopy size={16} className={styles.lineIcon} aria-hidden="true" />
            </button>
          )}
        </CopyFeedback>
      )}
      {action != null && <div className={styles.action}>{action}</div>}
      {((!line && address != null) || inviteLink != null) && (
        <div className={styles.actions}>
          {!line && address != null && (
            <CopyFeedback
              value={address}
              as="div"
              showTooltip={false}
              durationMs={1200}
              successAnnouncement="Wallet copied!"
              errorAnnouncement="Could not copy the wallet address"
            >
              {(copy, state) => (
                <button
                  type="button"
                  role="menuitem"
                  tabIndex={tabbable ? 0 : -1}
                  className={styles.address}
                  aria-label="Copy wallet address"
                  onClick={copy}
                >
                  <span className={styles.addressText} aria-hidden="true">
                    {state === 'copied' ? 'Wallet copied!' : shortWallet(address)}
                  </span>
                  <GeneralCopy size={14} className={styles.copyIcon} aria-hidden="true" />
                </button>
              )}
            </CopyFeedback>
          )}
          {inviteLink != null && (
            <CopyFeedback
              value={inviteLink}
              as="div"
              showTooltip={false}
              durationMs={1200}
              successAnnouncement="Link copied!"
              errorAnnouncement="Could not copy the invite link"
            >
              {(copy, state) => (
                <Button
                  variant="secondaryLight"
                  size="sm"
                  role="menuitem"
                  tabIndex={tabbable && address == null ? 0 : -1}
                  className={styles.invite}
                  startIcon={<MenusAdd aria-hidden="true" />}
                  endIcon={<GeneralCopy aria-hidden="true" />}
                  onClick={copy}
                >
                  {state === 'copied' ? 'Link copied!' : 'Invite Friends'}
                </Button>
              )}
            </CopyFeedback>
          )}
        </div>
      )}
    </div>
  )
}
