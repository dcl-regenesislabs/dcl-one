// The conversation options menu on a chat title bar: the
// "Notification Ping" submenu every conversation has (Default / All Messages / Mentions Only /
// None), which only decides whether a line landing there sounds; the auto-translate switch; and
// the caller's entries under a rule. The menu opens over the title bar, from the kebab's left,
// in a layer of its own: the chat panel clips what it paints.

import { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { communityIdOf } from '@explorer-core/engine/communityChannel'
import { track } from '@explorer-core/lib/analytics'
import { autoTranslates, setAutoTranslate } from '@explorer-core/features/chat/translation'
import { GeneralLeftArrow, MenusDelete, MenusNotifications, MenusTranslate } from '@dcl/one-ui'
import { ContextMenu, type ContextMenuItem } from '../../design'
import { releasePointerFocus, useMenuOpener, type PressedWith } from '../../lib/pressedWith'
import { KebabDots } from './ChatIcons'
import { PING_MODES, clearPingMode, setPingMode, usePingPrefs } from './ping'
import { useTranslationPrefs } from './useTranslation'
import { getHudScale, subscribeHudScale } from '@explorer-core/lib/hudScale'
import styles from './Chat.module.css'

export const PING_LABEL = 'Notification Ping'

/** The menu's own entries: label, optional danger, and what a click does (the menu closes first). */
export interface ConversationMenuEntry {
  label: string
  danger?: boolean
  onClick: () => void
}

export const AUTO_TRANSLATE_LABEL = 'Auto-Translate'

/** The width of the chat's menus, as the design draws the conversation menu. */
export const CHAT_MENU_WIDTH = 260

/** Marks the menu's layer, so the chat knows that focus moving into it has not left the chat. */
export const MENU_LAYER = 'data-chat-menu'

/** Tells the chat that one of its menus opened (`true`) or closed (`false`): while any is open the chat stays
 *  active, though a menu the pointer opened holds no focus. Each menu reports its own open and close, so two
 *  menus open at once keep the chat active until both have closed. */
export const SetChatMenuOpen = createContext<(open: boolean) => void>(() => {})

/** A menu anchored to the button that opens it, painted in its own layer (the chat panel clips
 *  what it paints). `anchor` places the menu from the button's rectangle and the HUD's scale; the
 *  open menu follows the button when the window or the HUD's scale changes. A press outside or
 *  Cancel closes it. Opened from the keyboard or a screen reader (`pressedWith`), the focus moves
 *  into the menu and closing from inside gives it back to the button, and Tab closes it and moves
 *  on from the button (the menu's layer is at the end of the page); opened with the pointer,
 *  neither the button nor the menu keeps the focus, so a later key press (the game's) rings
 *  nothing. */
export function useAnchoredMenu(anchor: (button: DOMRect, scale: number) => { left: number; top: number }, onDismiss?: () => void): {
  open: boolean
  at: { left: number; top: number } | null
  button: React.RefObject<HTMLButtonElement | null>
  menu: React.RefObject<HTMLDivElement | null>
  toggle: (event: React.MouseEvent<HTMLElement>) => void
  close: () => void
  /** How the open menu was opened; null while it is closed. */
  openedWith: PressedWith | null
  place: () => void
} {
  const opener = useMenuOpener()
  const open = opener.openedWith != null
  const byKeyboard = opener.openedWith === 'keyboard'
  const [at, setAt] = useState<{ left: number; top: number } | null>(null)
  const button = useRef<HTMLButtonElement>(null)
  const menu = useRef<HTMLDivElement>(null)
  const reportOpen = useContext(SetChatMenuOpen)
  const anchorRef = useRef(anchor)
  anchorRef.current = anchor
  const dismissRef = useRef(onDismiss)
  dismissRef.current = onDismiss
  const closeOpener = opener.close
  const dismiss = useCallback(() => {
    closeOpener()
    dismissRef.current?.()
  }, [closeOpener])
  const close = useCallback(() => {
    if (byKeyboard && menu.current?.contains(document.activeElement)) button.current?.focus()
    dismiss()
  }, [byKeyboard, dismiss])
  const place = useCallback(() => {
    const r = button.current?.getBoundingClientRect()
    setAt(r != null ? anchorRef.current(r, getHudScale()) : { left: 0, top: 0 })
  }, [])
  const toggle = (event: React.MouseEvent<HTMLElement>): void => {
    if (open) {
      releasePointerFocus(event)
      return close()
    }
    place()
    opener.press(event)
  }
  useEffect(() => {
    if (!open) return
    window.addEventListener('resize', place)
    const off = subscribeHudScale(place)
    return () => {
      window.removeEventListener('resize', place)
      off()
    }
  }, [open, place])
  useEffect(() => {
    if (!open) return
    reportOpen(true)
    return () => reportOpen(false)
  }, [open, reportOpen])
  // keyboard focus moves into the menu when it opens
  useEffect(() => {
    if (!byKeyboard) return
    menu.current?.querySelector<HTMLElement>('[role^="menuitem"]')?.focus()
  }, [byKeyboard])
  // Tab leaves the menu from its button, so the browser's Tab moves on from there
  useEffect(() => {
    const layer = menu.current
    if (!open || layer == null) return
    const onKey = (e: KeyboardEvent): void => {
      if (e.key !== 'Tab') return
      button.current?.focus()
      dismiss()
    }
    layer.addEventListener('keydown', onKey)
    return () => layer.removeEventListener('keydown', onKey)
  }, [open, at, dismiss])
  useEffect(() => {
    if (!open) return
    const onDown = (e: PointerEvent): void => {
      const t = e.target as Node
      if (button.current?.contains(t) || menu.current?.contains(t)) return
      // a press elsewhere takes the focus with it
      dismiss()
    }
    document.addEventListener('pointerdown', onDown, true)
    const off = registerCancelLayer(close)
    return () => {
      document.removeEventListener('pointerdown', onDown, true)
      off()
    }
  }, [open, close, dismiss])
  return { open, at, button, menu, toggle, close, openedWith: opener.openedWith, place }
}

// 46px left of the kebab and 13px above it, in the HUD's scaled pixels
const besideKebab = (r: DOMRect, scale: number): { left: number; top: number } => ({ left: r.left - 45 * scale, top: r.top - 14 * scale })

export function ConversationMenu({ channel, entries = [] }: { channel: string; entries?: ConversationMenuEntry[] }): React.JSX.Element {
  const [page, setPage] = useState<'root' | 'ping'>('root')
  const prefs = usePingPrefs()
  const translating = autoTranslates(useTranslationPrefs(), channel)
  const { open, at, button, menu, toggle, close, openedWith } = useAnchoredMenu(besideKebab, () => setPage('root'))
  // keyboard focus moves into the menu when its page changes
  useEffect(() => {
    if (openedWith !== 'keyboard') return
    menu.current?.querySelector<HTMLElement>('[role^="menuitem"]')?.focus()
    // `menu` is a ref
  }, [openedWith, page])
  // the conversation's own setting; none means the default from the Chat settings tab applies
  const override = prefs.channels[channel]
  const items: ContextMenuItem[] =
    page === 'root'
      ? [
          { kind: 'submenu', label: PING_LABEL, icon: <MenusNotifications size={20} />, onClick: () => setPage('ping') },
          {
            kind: 'toggle', label: AUTO_TRANSLATE_LABEL, icon: <MenusTranslate size={20} />, checked: translating,
            onChange: (on) => {
              setAutoTranslate(channel, on)
              const scope = channel === 'Nearby' ? 'NEARBY' : communityIdOf(channel) != null ? 'COMMUNITY' : 'USER'
              track('switch_autotranslate', { enabled: on, scope })
            }
          },
          ...(entries.length > 0 ? [{ kind: 'separator' } as ContextMenuItem] : []),
          ...entries.map((e): ContextMenuItem => ({ label: e.label, danger: e.danger, icon: e.danger ? <MenusDelete size={20} /> : undefined, onClick: () => { close(); e.onClick() } }))
        ]
      : [
          { kind: 'title', label: PING_LABEL },
          { kind: 'option', label: 'Default', checked: override == null, onClick: () => { clearPingMode(channel); close() } },
          ...PING_MODES.map((m): ContextMenuItem => ({ kind: 'option', label: m.label, checked: override === m.mode, onClick: () => { setPingMode(channel, m.mode); close() } })),
          { kind: 'separator' },
          // an icon, as every row of the design has, keeps its label in line with the options'
          { label: 'Back', icon: <GeneralLeftArrow size={20} />, onClick: () => setPage('root') }
        ]
  return (
    <>
      <button ref={button} type="button" className={styles.kebab} aria-label="Conversation options" aria-haspopup="menu" aria-expanded={open} onClick={toggle}>
        <KebabDots />
      </button>
      {open && at != null && createPortal(
        <div ref={menu} className={styles.menuLayer} style={at} {...{ [MENU_LAYER]: '' }}>
          <ContextMenu items={items} width={CHAT_MENU_WIDTH} onBack={page === 'ping' ? () => setPage('root') : undefined} />
        </div>,
        document.body
      )}
    </>
  )
}
