import { useEffect, useRef } from 'react'
import badgesIcon from '../../assets/sidebar-rail/me-badges.svg?no-inline'
import { ContextMenu, showConfirm, type ContextMenuItem } from '../../design'
import { siteUrl } from '@hud-host'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import styles from './LobbyProfileMenu.module.css'
import { GeneralExit, MaskIcon, MenusBug, MenusPlayer, MenusQuitIconOutline, MenusSettingsOutline } from '@dcl/one-ui'

function askSignOut(signOut: () => void): void {
  void showConfirm({ title: 'Sign out?', body: 'You return to the start screen.', cancelLabel: 'Cancel', confirmLabel: 'Sign Out' }).then((confirmed) => {
    if (confirmed) signOut()
  })
}

/** The menu the player's own picture opens at the top of the lobby, as the Explorer Annex's me-panel draws it, with
 *  the lobby's Settings, Report a Bug and legal links kept. */
export function LobbyProfileMenu({
  name,
  address,
  verified,
  nameColor,
  inviteLink,
  withClose,
  onClose,
  onProfile,
  onBadges,
  onSettings,
  onReportBug,
  onSignOut,
  onExit
}: {
  name: string
  address: string | null
  verified: boolean
  nameColor: string
  /** Copied by INVITE FRIENDS; the button is left out without one (a guest). */
  inviteLink: string | undefined
  /** The top bar shows its Close button, so the menu sits clear of it. */
  withClose: boolean
  onClose: () => void
  onProfile: () => void
  /** Null until the profile has loaded: there is no passport to open yet. */
  onBadges: (() => void) | null
  onSettings: () => void
  onReportBug: (() => void) | null
  /** Asked first. Null where the page cannot end the sign-in (the desktop client in world, a
   *  sign-in the scene owns). */
  onSignOut: (() => void) | null
  onExit: (() => void) | null
}): React.JSX.Element {
  const panel = useRef<HTMLDivElement>(null)
  const close = useRef(onClose)
  close.current = onClose
  useEffect(() => {
    // the menu's Tab stop: its first row, Profile
    panel.current?.querySelector<HTMLElement>('[role="menuitem"][tabindex="0"]')?.focus()
    return registerCancelLayer(() => close.current())
  }, [])
  const item = (label: string, icon: React.ReactNode, run: () => void, danger = false): ContextMenuItem => ({
    label,
    icon,
    danger,
    onClick: () => {
      onClose()
      run()
    }
  })
  const items: ContextMenuItem[] = [
    { kind: 'header', type: 'profile', name: name || 'Guest', verified, nameColor, address: address ?? undefined, inviteLink },
    { kind: 'separator' },
    item('Profile', <MenusPlayer size={20} />, onProfile),
    ...(onBadges != null ? [item('Badges', <MaskIcon src={badgesIcon} size={20} />, onBadges)] : []),
    item('Settings', <MenusSettingsOutline size={20} />, onSettings),
    ...(onReportBug != null ? [item('Report a Bug', <MenusBug size={20} />, onReportBug)] : []),
    ...(onSignOut != null || onExit != null ? [{ kind: 'separator' } as const] : []),
    ...(onSignOut != null ? [item('Sign Out', <MenusQuitIconOutline size={20} />, () => askSignOut(onSignOut))] : []),
    ...(onExit != null ? [item('Exit', <GeneralExit size={20} />, onExit, true)] : [])
  ]
  return (
    <div className={styles.menu}>
      <div className={styles.backdrop} onClick={onClose} />
      <div ref={panel} className={`${styles.panel} ${withClose ? styles.withClose : ''}`.trim()}>
        <ContextMenu
          aria-label="Profile menu"
          surface="panel"
          width={270}
          items={items}
          footer={
            <div className={styles.footer}>
              <a className={styles.link} href={siteUrl('/terms')} target="_blank" rel="noopener noreferrer">
                Terms of Service
              </a>
              <a className={styles.link} href={siteUrl('/privacy')} target="_blank" rel="noopener noreferrer">
                Privacy Policy
              </a>
            </div>
          }
        />
      </div>
    </div>
  )
}
