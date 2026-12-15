import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEventHandler,
  type MouseEventHandler,
  type ReactNode,
  type Ref
} from 'react'
import { createPortal } from 'react-dom'
import { useModalEscape } from '../Tooltip/ModalPortalContext'
import { Button } from '../Button/Button'
import { ContextMenu, FIRST_ROW, type ContextMenuItem, type MenuWhileOpen } from './ContextMenu'
import { pressedWith } from './pressedWith'
import styles from './ContextMenu.module.css'

/** The least room a menu leaves between itself and the viewport's left edge. */
const GUTTER = 16

/** What a caller's own trigger spreads on its button, so it opens and names the menu as the kebab does. */
export interface MenuTriggerProps {
  ref: Ref<HTMLButtonElement>
  'aria-label': string
  'aria-haspopup': 'menu'
  'aria-expanded': boolean
  onClick: MouseEventHandler<HTMLButtonElement>
  onKeyDown: KeyboardEventHandler<HTMLButtonElement>
  /** Set while the menu is `disabled`. */
  'aria-disabled'?: true
}

export interface KebabMenuProps {
  /** The button's accessible name, and the menu's. */
  label: string
  /** `close` shuts the menu; an entry calls it before its action. */
  items: (close: () => void) => ContextMenuItem[]
  size?: 'sm' | 'md'
  /** However the menu closed. */
  onClosed?: () => void
  /**
   * Registers the open menu with the host's cancel, which closes it. Without one, Escape in the menu closes it and
   * Tab moves on from the button, as the menu closes.
   */
  whileOpen?: MenuWhileOpen
  /** The button that opens the menu, in place of the kebab: it spreads `props` on a native button. */
  trigger?: (props: MenuTriggerProps, open: boolean) => ReactNode
  /**
   * Keeps the menu shut: the button opens nothing, and an open menu closes as `close` does, so `onClosed` runs and a
   * focus inside the menu goes back to the button.
   */
  disabled?: boolean
  /** A class on the box that holds the button and positions the menu below it. */
  className?: string
}

/**
 * A kebab button that opens a ContextMenu below it, right-aligned, moved right when that would cross the viewport's
 * left edge. It closes on a press outside. Without a host's cancel (`whileOpen`), Down or Up on the button opens it on
 * its first or last row, and outside a dialog a pointer press also moves the focus to its first row. With one, as in
 * a host that keeps the game's keys behind the page, a pointer press leaves the focus on the button and the arrow keys on a
 * closed menu stay the host's.
 */
export function KebabMenu({
  label,
  items,
  size = 'md',
  onClosed,
  whileOpen,
  trigger: drawTrigger,
  disabled = false,
  className
}: KebabMenuProps) {
  const [open, setOpen] = useState(false)
  const hosted = whileOpen != null
  const root = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const surface = useRef<HTMLDivElement>(null)
  const focusOnOpen = useRef<'first' | 'last' | false>(false)
  const returnFocus = useRef(false)
  const [position, setPosition] = useState<{ top: number; right: number } | null>(null)
  const closed = useRef(onClosed)
  const opened = useRef(whileOpen)
  // Whether the focus went into the open menu, by any means; a forced close gives it back to the button.
  const focusedInside = useRef(false)
  // A layout effect, so a close forced in the same render (`disabled`) calls this render's callbacks.
  useLayoutEffect(() => {
    closed.current = onClosed
    opened.current = whileOpen
  })
  const close = useCallback(() => {
    if (returnFocus.current && surface.current?.contains(document.activeElement)) {
      trigger.current?.focus({ preventScroll: true })
    }
    focusOnOpen.current = false
    returnFocus.current = false
    focusedInside.current = false
    setPosition(null)
    setOpen(false)
    closed.current?.()
  }, [])
  const modal = useModalEscape(open && whileOpen == null, () => {
    if (surface.current?.contains(document.activeElement)) {
      trigger.current?.focus({ preventScroll: true })
    }
    close()
  })
  // Inside a dialog the menu joins the dialog's top layer, so the dialog's overflow does not clip it.
  const portal = modal?.portal
  const focusFirstRow = (which: 'first' | 'last' = 'first') => {
    const rows = surface.current?.querySelectorAll<HTMLElement>(FIRST_ROW)
    const row = which === 'first' ? rows?.[0] : rows?.[rows.length - 1]
    if (!row) return false
    returnFocus.current = true
    // An inline page menu scrolls its row into view; a dialog's is placed first, and a host's (the HUD's) clips.
    row.focus({ preventScroll: hosted || portal != null })
    return true
  }

  useLayoutEffect(() => {
    if (!open || !portal) return
    const measure = () => {
      const rect = trigger.current?.getBoundingClientRect()
      if (!rect) return
      // A fixed box's `right` is measured from the viewport without its scrollbar.
      setPosition({ top: rect.bottom, right: document.documentElement.clientWidth - rect.right })
    }
    measure()
    window.addEventListener('resize', measure)
    window.addEventListener('scroll', measure, true)
    return () => {
      window.removeEventListener('resize', measure)
      window.removeEventListener('scroll', measure, true)
    }
  }, [open, portal])

  useLayoutEffect(() => {
    const menu = surface.current
    if (!open || !menu || (portal && !position)) return
    menu.style.setProperty('--menu-shift', '0px')
    const rect = menu.getBoundingClientRect()
    if (rect.left >= GUTTER) return
    // The shift is in the menu's own pixels, which an ancestor's scale (the HUD's) can make differ from the viewport's.
    const scale = menu.offsetWidth > 0 ? rect.width / menu.offsetWidth : 1
    menu.style.setProperty('--menu-shift', `${(GUTTER - rect.left) / (scale || 1)}px`)
  }, [open, portal, position])

  useLayoutEffect(() => {
    // Inline, the menu is placed as it renders; in a dialog's portal, once it is measured.
    if (!open || (portal && !position) || !focusOnOpen.current) return
    const which = focusOnOpen.current
    focusOnOpen.current = false
    focusFirstRow(which)
  }, [open, portal, position])

  useLayoutEffect(() => {
    if (!disabled || !open) return
    // Entries that went away with the menu's availability can have taken the focus with them, to the body.
    const active = document.activeElement
    if (surface.current?.contains(active) || (focusedInside.current && (active == null || active === document.body))) {
      trigger.current?.focus({ preventScroll: true })
    }
    close()
  }, [disabled, open, close])

  useEffect(() => {
    if (!open) return
    const press = (event: PointerEvent): void => {
      const target = event.target as Node
      if (!root.current?.contains(target) && !surface.current?.contains(target)) close()
    }
    document.addEventListener('pointerdown', press, true)
    const off = opened.current?.(close)
    return () => {
      document.removeEventListener('pointerdown', press, true)
      off?.()
    }
  }, [open, close])
  const triggerProps: MenuTriggerProps = {
    ref: trigger,
    'aria-label': label,
    'aria-haspopup': 'menu',
    'aria-expanded': open,
    'aria-disabled': disabled || undefined,
    onClick: (event) => {
      if (disabled) {
        // `aria-disabled` keeps the trigger focusable, so its native action (a form's submit) is stopped here.
        event.preventDefault()
        return
      }
      if (open) close()
      else {
        // In a dialog's portal a pointer press leaves the focus on the button too, where Tab enters the menu.
        focusOnOpen.current = (!hosted && !portal) || pressedWith(event) === 'keyboard' ? 'first' : false
        setOpen(true)
      }
    },
    onKeyDown: (event) => {
      if (disabled) return
      // A host's focused button leaves the arrow keys to the host (the HUD's go to the engine).
      if (!hosted && !open && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
        focusOnOpen.current = event.key === 'ArrowDown' ? 'first' : 'last'
        setOpen(true)
        event.preventDefault()
        event.stopPropagation()
      } else if (portal && open && event.key === 'Tab' && !event.shiftKey && focusFirstRow()) {
        event.preventDefault()
      } else if (!hosted && !portal && open && (event.key === 'Escape' || event.key === 'Tab')) {
        // A menu with no enabled row leaves the focus here: the button closes it as the menu would.
        close()
        if (event.key === 'Escape') {
          event.preventDefault()
          event.stopPropagation()
        }
      }
    }
  }
  const dots = size === 'sm' ? 16 : 18
  const menu = open && (
    <div
      ref={surface}
      className={portal ? styles.kebabPortal : styles.kebabMenu}
      onFocus={() => {
        focusedInside.current = true
      }}
      onBlur={(event) => {
        // A focus that left for a control outside the menu is not the menu's to give back.
        if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget)) {
          focusedInside.current = false
        }
      }}
      style={portal ? (position ?? { visibility: 'hidden' }) : undefined}
      onKeyDown={(event) => {
        // Without the host's cancel or a dialog's, Escape and Tab close the menu here.
        if (!portal && opened.current == null && !event.defaultPrevented) {
          if (event.key === 'Escape') {
            close()
            event.preventDefault()
            event.stopPropagation()
          } else if (event.key === 'Tab') {
            close()
            // Shift+Tab stops on the button the focus went back to, as it does from a dialog's menu.
            if (event.shiftKey) event.preventDefault()
          }
          return
        }
        if (!portal || event.key !== 'Tab' || event.defaultPrevented) return
        // Resume Tab order from the trigger, since the portal follows the dialog's other controls:
        // Tab moves on from it, and Shift+Tab stops on it, as it does from an inline menu.
        if (event.shiftKey) event.preventDefault()
        trigger.current?.focus({ preventScroll: true })
        close()
      }}
    >
      <ContextMenu items={items(close)} aria-label={label} whileSubmenuOpen={whileOpen} />
    </div>
  )
  return (
    <div ref={root} className={[styles.kebabWrap, className].filter(Boolean).join(' ')}>
      {drawTrigger ? (
        drawTrigger(triggerProps, open)
      ) : (
        <Button
          appearance="hud"
          control="square"
          variant="faint"
          size={size}
          active={open}
          {...triggerProps}
        >
          <svg viewBox="0 0 24 24" width={dots} height={dots} fill="currentColor" aria-hidden="true">
            <circle cx="12" cy="5" r="2" />
            <circle cx="12" cy="12" r="2" />
            <circle cx="12" cy="19" r="2" />
          </svg>
        </Button>
      )}
      {portal ? createPortal(menu, portal) : menu}
    </div>
  )
}
