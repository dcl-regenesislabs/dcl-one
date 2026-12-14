import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { useModalEscape } from '../Tooltip/ModalPortalContext'
import { ContextMenu, FIRST_ROW, type ContextMenuItem, type MenuWhileOpen } from './ContextMenu'
import styles from './ContextMenu.module.css'

const OFFSET_X = 11
const OFFSET_Y = 18

type MenuAnchor = { x: number; y: number } | { buttonRect: Pick<DOMRect, 'left' | 'right' | 'top' | 'bottom'>; gap: number }

/** All dimensions are in viewport pixels. The pointer offset scales with the menu. */
export function anchoredMenuPosition(
  anchor: MenuAnchor,
  size: { width: number; height: number },
  bounds: { width: number; height: number },
  scale = 1
): { left: number; top: number } {
  let left: number
  let top: number
  if ('buttonRect' in anchor) {
    const { buttonRect: button, gap } = anchor
    left = button.left + size.width > bounds.width ? button.right - size.width : button.left
    const above = button.top - gap - size.height
    const below = button.bottom + gap
    top = below + size.height > bounds.height && above >= 0 ? above : below
  } else {
    left = anchor.x + OFFSET_X * scale
    top = anchor.y - OFFSET_Y * scale
    if (left + size.width > bounds.width) left = anchor.x - OFFSET_X * scale - size.width
    if (top + size.height > bounds.height) top = anchor.y + OFFSET_Y * scale - size.height
  }
  left = Math.min(Math.max(0, left), Math.max(0, bounds.width - size.width))
  top = Math.min(Math.max(0, top), Math.max(0, bounds.height - size.height))
  return { left, top }
}

function closesMenu(item: ContextMenuItem): item is Extract<ContextMenuItem, { onClick?: () => void }> {
  return item.kind == null || item.kind === 'item' || item.kind === 'submenu' || item.kind === 'option'
}

export interface AnchoredMenuProps {
  /** Closed, it draws nothing and listens to nothing. Open by default: most callers mount it only while open. */
  open?: boolean
  /** A pointer position or the bounds of the button to align with, in viewport px. */
  anchor: MenuAnchor
  items: ContextMenuItem[]
  onClose: () => void
  /** An element whose presses do not count as outside (the button that toggles the menu). */
  ignore?: Element | null
  /** The scale the opener is drawn at. The stylesheet reads the same number from `--ui-scale`. */
  scale?: number
  /** Registers the open menu with the host's cancel, which closes it. Without one, Escape in the menu closes it. */
  whileOpen?: MenuWhileOpen
  /**
   * How the menu was opened (`pressedWith` of the opener's click). From the keyboard or a screen reader (the
   * default), its first entry takes the focus, which returns to the opener as the menu closes, and Tab closes it,
   * moving on from the opener. From the pointer, it takes and gives back none: the Explorer HUD passes it, where a
   * later key press is the game's and Chrome would ring the focused entry.
   */
  openedWith?: 'keyboard' | 'pointer'
  /** The surface's width in px, as `ContextMenu` takes it. Unset, it fits its rows. */
  width?: number
  'aria-label'?: string
}

/**
 * A ContextMenu opened from a point or button and kept on screen. It closes on a press outside, on an entry's click,
 * on Tab and on the host's cancel (Escape without one).
 */
export function AnchoredMenu({ open = true, ...props }: AnchoredMenuProps) {
  return open ? <OpenAnchoredMenu {...props} /> : null
}

function OpenAnchoredMenu({
  anchor,
  items,
  onClose,
  ignore,
  scale: given,
  whileOpen,
  openedWith = 'keyboard',
  width,
  'aria-label': ariaLabel
}: Omit<AnchoredMenuProps, 'open'>) {
  const root = useRef<HTMLDivElement>(null)
  const modal = useModalEscape(whileOpen == null, onClose)
  // How it opened does not change while it is open.
  const fromKeyboard = useRef(openedWith === 'keyboard')
  // What had the focus as it opened from the keyboard: the button that opened it.
  const opener = useRef<Element | null>(null)
  const closed = useRef(onClose)
  const ignored = useRef(ignore)
  const opened = useRef(whileOpen)
  useEffect(() => {
    closed.current = onClose
    ignored.current = ignore
    opened.current = whileOpen
  })
  // Layout px, before the scale.
  const [size, setSize] = useState({ width: 0, height: 0 })

  useLayoutEffect(() => {
    const node = root.current
    if (node == null) return
    const next = { width: node.offsetWidth, height: node.offsetHeight }
    setSize((current) => (current.width === next.width && current.height === next.height ? current : next))
  })

  useEffect(() => {
    const press = (event: MouseEvent): void => {
      const target = event.target as Node
      if (root.current?.contains(target) === true || ignored.current?.contains(target) === true) return
      closed.current()
    }
    document.addEventListener('mousedown', press)
    const off = opened.current?.(() => closed.current())
    return () => {
      document.removeEventListener('mousedown', press)
      off?.()
    }
  }, [])

  // Opened from the keyboard, the focus returns to the opener only if the press that closed the menu did not put it
  // somewhere else.
  useEffect(() => {
    if (!fromKeyboard.current) return
    const node = root.current
    const from = ignored.current ?? document.activeElement
    opener.current = from
    node?.querySelector<HTMLElement>(FIRST_ROW)?.focus()
    return () => {
      const active = document.activeElement
      const lost = active == null || active === document.body || node?.contains(active) === true
      if (lost && from instanceof HTMLElement && from.isConnected) from.focus({ preventScroll: true })
    }
  }, [])

  const scale = given != null && given > 0 ? given : 1
  const { left, top } = anchoredMenuPosition(
    anchor,
    { width: size.width * scale, height: size.height * scale },
    { width: window.innerWidth, height: window.innerHeight },
    scale
  )

  const rows = items.map((item): ContextMenuItem => {
    if (!closesMenu(item)) return item
    const run = item.onClick
    return {
      ...item,
      onClick: () => {
        onClose()
        run?.()
      }
    }
  })

  return createPortal(
    <div
      ref={root}
      className={styles.anchored}
      style={{ left, top }}
      onKeyDown={(event) => {
        if (event.key === 'Tab') {
          // From the opener, so the browser's Tab moves on from it: the menu sits at the end of the page.
          if (opener.current instanceof HTMLElement && opener.current.isConnected) opener.current.focus({ preventScroll: true })
          onClose()
        } else if (event.key === 'Escape' && !modal && opened.current == null) {
          onClose()
          event.preventDefault()
          event.stopPropagation()
        }
      }}
    >
      <ContextMenu items={rows} aria-label={ariaLabel} whileSubmenuOpen={whileOpen} width={width} />
    </div>,
    modal?.portal ?? document.body
  )
}
