import {
  createContext,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode
} from 'react'
import { GeneralCheck, GeneralRightArrow } from '../../foundations/icons/general'
import { Switch } from '../Switch/Switch'
import { Tooltip } from '../Tooltip/Tooltip'
import styles from './ContextMenu.module.css'
import { MenuHeader, type MenuHeaderProps } from './MenuHeader'
import { pressedWith } from './pressedWith'

/**
 * Called as a list opens, with a function that closes it; what it returns runs as the list closes. A host
 * registers the list there with whatever closes its layers (a Cancel action, a gamepad's back button).
 */
export type MenuWhileOpen = (close: () => void) => () => void

export type ContextMenuItem =
  | { kind: 'separator' }
  | { kind: 'title'; label: ReactNode }
  | { kind: 'caption'; label: ReactNode; avatar?: ReactNode }
  /** Another player's head (the default `user` type), or with `type: 'profile'` the player's own. */
  | ({ kind: 'header' } & MenuHeaderProps)
  | {
      kind: 'toggle'
      label: ReactNode
      icon?: ReactNode
      checked?: boolean
      onChange?: (checked: boolean) => void
      disabled?: boolean
    }
  /** One of a set of exclusive choices (a radio): the checked one carries the mark where a row's icon sits. */
  | { kind: 'option'; label: ReactNode; icon?: ReactNode; checked: boolean; onClick?: () => void; disabled?: boolean }
  /**
   * A 'submenu' with `items` opens them beside it; without, it only shows its chevron, and Right presses it (a row that
   * turns its menu to another page).
   */
  | {
      kind?: 'item' | 'submenu'
      label: ReactNode
      icon?: ReactNode
      danger?: boolean
      onClick?: () => void
      items?: ContextMenuItem[]
      disabled?: boolean
      /** Why the row cannot run: it is drawn disabled, with this in a tip while the pointer is on it. */
      disabledReason?: string
    }

export interface ContextMenuProps {
  items: ContextMenuItem[]
  'aria-label'?: string
  /** Scroll past a long list's maximum height (a submenu's list of names). */
  scroll?: boolean
  /** The surface's width in px. Unset, it fits its rows, from 180 to 280px. */
  width?: number
  /** Handed to each list this menu opens beside a row. */
  whileSubmenuOpen?: MenuWhileOpen
  /** Left on a row: this list is a page another row turned to, and goes back to it. */
  onBack?: () => void
  /**
   * `menu` (the default) is the design system's bold/menu surface. `panel` is the Explorer Annex's me-panel: 16px
   * padding, no border and no shadow, its separators 8px from what they divide. `user` is the Explorer's menu on
   * another player: 250px wide, its rows 5px apart with a 22px icon, its separators from edge to edge.
   */
  surface?: 'menu' | 'panel' | 'user'
  /** Drawn under the rows across the surface's full width, outside the rows the arrow keys move between. */
  footer?: ReactNode
}

/** Whether a row sits in a ContextMenu: a Submenu row there takes the menu's icon box and chevron. */
const InMenu = createContext(false)

/** Closes the list a `Submenu` opened, from the keyboard: Left in that list. Null in a menu no row opened. */
const CloseList = createContext<(() => void) | null>(null)

/** The keys a menu moves the focus with. It takes every one of them, keydown and keyup, even where one does nothing. */
const MENU_KEYS = new Set(['ArrowDown', 'ArrowUp', 'ArrowLeft', 'ArrowRight', 'Home', 'End'])

function classes(...names: (string | false | undefined)[]): string {
  return names.filter(Boolean).join(' ')
}

/** Whether an item is a row the keyboard moves to: not a separator, a title, a caption, a header or a disabled row. */
function isRow(item: ContextMenuItem): boolean {
  if (item.kind === 'separator' || item.kind === 'title' || item.kind === 'caption' || item.kind === 'header') return false
  if ((item.kind == null || item.kind === 'item' || item.kind === 'submenu') && item.disabledReason != null) return false
  return item.disabled !== true
}

/** A menu's own enabled rows, in order, without those of a list open beside one of them. */
function rowsOf(menu: HTMLElement): HTMLElement[] {
  return Array.from(menu.querySelectorAll<HTMLElement>('[role^="menuitem"]')).filter(
    (row) => row.closest('[role="menu"]') === menu && !row.matches(':disabled, [aria-disabled="true"]')
  )
}

/** The first enabled row of a list, where the focus goes as the keyboard opens it. */
export const FIRST_ROW = '[role^="menuitem"]:not([aria-disabled="true"]):not(:disabled)'

/**
 * A stacked menu surface: a header, titles, captions, separators, items, switches, exclusive options and rows that open
 * a list. It is one Tab stop: Up and Down move between its enabled rows and wrap, Home and End go to the first and the
 * last, Right opens a row's list and Left closes it. Those keys go no further, their keyups included, even where one
 * does nothing, so a host that forwards the page's keys elsewhere never receives them.
 */
export function ContextMenu({
  items,
  scroll = false,
  width,
  whileSubmenuOpen,
  onBack,
  surface = 'menu',
  footer,
  'aria-label': ariaLabel
}: ContextMenuProps) {
  const closeList = useContext(CloseList)
  const reasonsId = useId()
  // The row that is the menu's Tab stop: the last one focused, else the first enabled one.
  const [current, setCurrent] = useState<number | null>(null)
  const stop = current != null && items[current] != null && isRow(items[current]) ? current : items.findIndex(isRow)
  const tabIndex = (index: number): number => (index === stop ? 0 : -1)
  const surfaceClass = classes(styles.ctx, surface === 'panel' && styles.panel, surface === 'user' && styles.user, scroll && styles.scroll)
  const surfaceStyle = width != null ? ({ '--menu-width': `${width}px` } as CSSProperties) : undefined
  const menu = (
      <div
        {...(footer == null ? { className: surfaceClass, style: surfaceStyle } : {})}
        role="menu"
        aria-label={ariaLabel}
        onFocus={(event) => {
          const row = (event.target as HTMLElement).closest<HTMLElement>('[data-menu-row]')
          if (row != null && row.closest('[role="menu"]') === event.currentTarget) setCurrent(Number(row.dataset.menuRow))
        }}
        onKeyDown={(event) => {
          if (!MENU_KEYS.has(event.key)) return
          const rows = rowsOf(event.currentTarget)
          const at = rows.findIndex((row) => row.contains(document.activeElement))
          if (event.key === 'ArrowDown') rows[(at + 1) % rows.length]?.focus()
          else if (event.key === 'ArrowUp') rows[(at <= 0 ? rows.length : at) - 1]?.focus()
          else if (event.key === 'Home') rows[0]?.focus()
          else if (event.key === 'End') rows[rows.length - 1]?.focus()
          else if (event.key === 'ArrowLeft') (onBack ?? closeList)?.()
          event.preventDefault()
          event.stopPropagation()
        }}
        onKeyUp={(event) => {
          if (MENU_KEYS.has(event.key)) event.stopPropagation()
        }}
      >
        {items.map((item, index) => {
          if (item.kind === 'separator') return <div className={styles.sep} role="separator" key={index} />

          if (item.kind === 'title') {
            return (
              <div className={styles.title} key={index}>
                {item.label}
              </div>
            )
          }

          if (item.kind === 'caption') {
            return (
              <div className={styles.caption} key={index}>
                {item.avatar != null && item.avatar}
                <span className={styles.captionLabel}>{item.label}</span>
              </div>
            )
          }

          if (item.kind === 'header') return <MenuHeader {...item} key={index} tabbable={stop === -1} />

          if (item.kind === 'toggle') return <ToggleItem item={item} key={index} index={index} tabIndex={tabIndex(index)} />

          if (item.kind === 'option') {
            return (
              <button
                type="button"
                className={styles.item}
                role="menuitemradio"
                aria-checked={item.checked}
                key={index}
                tabIndex={tabIndex(index)}
                data-menu-row={index}
                disabled={item.disabled}
                onClick={item.onClick}
              >
                <span className={styles.icon} aria-hidden="true">
                  {item.checked ? <GeneralCheck size={20} /> : null}
                </span>
                {item.icon != null && <span className={styles.icon} aria-hidden="true">{item.icon}</span>}
                <span className={styles.label}>{item.label}</span>
              </button>
            )
          }

          if (item.kind === 'submenu' && item.items != null) {
            return (
              <Submenu
                key={index}
                label={item.label}
                icon={item.icon}
                className={styles.item}
                whileOpen={whileSubmenuOpen}
                tabIndex={tabIndex(index)}
                data-menu-row={index}
                disabled={item.disabled}
              >
                <ContextMenu items={item.items} scroll whileSubmenuOpen={whileSubmenuOpen} />
              </Submenu>
            )
          }

          if (item.disabledReason != null) {
            // aria-disabled: a disabled button takes no pointer, so its tip would never open
            const reasonId = `${reasonsId}-${index}`
            return (
              <Tooltip appearance="hud" key={index} label={item.disabledReason} side="bottom" multiline className={styles.reasonTip}>
                <button type="button" className={styles.item} role="menuitem" tabIndex={-1} aria-disabled="true" aria-describedby={reasonId}>
                  {item.icon != null && <span className={styles.icon} aria-hidden="true">{item.icon}</span>}
                  <span className={styles.label}>{item.label}</span>
                </button>
                <span id={reasonId} className={styles.visuallyHidden}>{item.disabledReason}</span>
              </Tooltip>
            )
          }

          return (
            <button
              type="button"
              className={classes(styles.item, item.danger && styles.itemDanger)}
              role="menuitem"
              key={index}
              tabIndex={tabIndex(index)}
              data-menu-row={index}
              disabled={item.disabled}
              onClick={item.onClick}
              onKeyDown={
                item.kind === 'submenu'
                  ? (event) => {
                      if (event.key !== 'ArrowRight') return
                      item.onClick?.()
                      event.preventDefault()
                      event.stopPropagation()
                    }
                  : undefined
              }
            >
              {item.icon != null && <span className={styles.icon} aria-hidden="true">{item.icon}</span>}
              <span className={styles.label}>{item.label}</span>
              {item.kind === 'submenu' && <Chevron />}
            </button>
          )
        })}
      </div>
  )
  return (
    <InMenu.Provider value={true}>
      {footer == null ? (
        menu
      ) : (
        // the footer is no row: it sits beside the menu on the same surface, outside the arrow keys' reach
        <div className={surfaceClass} style={surfaceStyle}>
          {menu}
          <div className={styles.footer}>{footer}</div>
        </div>
      )}
    </InMenu.Provider>
  )
}

function Chevron() {
  return (
    <span className={styles.chev} aria-hidden="true">
      <GeneralRightArrow size={20} />
    </span>
  )
}

function ToggleItem({
  item,
  index,
  tabIndex
}: {
  item: Extract<ContextMenuItem, { kind: 'toggle' }>
  index: number
  tabIndex: number
}) {
  const [on, setOn] = useState(!!item.checked)
  // A new `checked` from the owner wins (a write that failed flips the switch back).
  const [given, setGiven] = useState(item.checked)
  if (item.checked !== given) {
    setGiven(item.checked)
    setOn(!!item.checked)
  }
  // The keys whose keydown the row took, so it takes their keyup and no other.
  const taken = useRef(new Set<string>())
  const change = (next: boolean): void => {
    if (item.disabled === true) return
    setOn(next)
    item.onChange?.(next)
  }
  const name = typeof item.label === 'string' ? item.label : undefined
  // A label that is not a string names the row from its own span, so nothing else in the row joins the name.
  const labelId = useId()
  return (
    <div
      className={styles.item}
      role="menuitemcheckbox"
      aria-checked={on}
      aria-label={name}
      aria-labelledby={name === undefined ? labelId : undefined}
      aria-disabled={item.disabled === true || undefined}
      tabIndex={tabIndex}
      data-menu-row={index}
      onClick={(event) => {
        const label = (event.target as HTMLElement).closest('label')
        if (!label || !event.currentTarget.contains(label)) change(!on)
        if (pressedWith(event) === 'pointer') {
          // The row takes the focus on a pointer click: a later key press would ring it, and Space would press it again.
          const row = event.currentTarget
          setTimeout(() => {
            if (document.activeElement instanceof HTMLElement && row.contains(document.activeElement)) document.activeElement.blur()
          })
        }
      }}
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget || (event.key !== 'Enter' && event.key !== ' ')) return
        // A held key toggles once, as a native switch does; its repeats are taken all the same.
        if (!event.repeat) change(!on)
        taken.current.add(event.key)
        event.preventDefault()
        event.stopPropagation()
      }}
      // The keyup of a press the row took stays here too: the engine page would forward it as a release with no press.
      onKeyUp={(event) => {
        if (taken.current.delete(event.key)) event.stopPropagation()
      }}
    >
      {item.icon != null && <span className={styles.icon} aria-hidden="true">{item.icon}</span>}
      <span className={styles.label} id={labelId}>
        {item.label}
      </span>
      {/* The row is the control (a menuitemcheckbox, whose children are presentational): the switch only shows its
          state. Inert, it takes no focus or click, which lands on the row, and hidden, it is no second control. */}
      <span className={styles.toggleMark} aria-hidden="true" inert>
        <Switch appearance="hud" checked={on} onCheckedChange={change} label={name ?? ''} labelHidden tabIndex={-1} disabled={item.disabled} />
      </span>
    </div>
  )
}

export interface SubmenuProps {
  label: ReactNode
  icon?: ReactNode
  /** The list it opens, for example `<ContextMenu items={…} scroll />`. */
  children: ReactNode
  /** The host menu's row style, so the row matches its siblings. */
  className?: string
  /**
   * Registers the open list with the host's cancel, which closes it. Without one, Escape in the list closes it, as
   * Left does.
   */
  whileOpen?: MenuWhileOpen
  /** The row's place in the host menu's Tab order (a menu keeps one Tab stop). */
  tabIndex?: number
  'data-menu-row'?: number
  disabled?: boolean
}

/** Where the list stops being visible: the window's edges, or those of the nearest ancestor that clips its overflow. */
function clipEdges(element: HTMLElement): { right: number; bottom: number } {
  let right = window.innerWidth
  let bottom = window.innerHeight
  for (let parent = element.parentElement; parent != null; parent = parent.parentElement) {
    const style = getComputedStyle(parent)
    if (style.overflowX !== 'visible' || style.overflowY !== 'visible') {
      const rect = parent.getBoundingClientRect()
      right = Math.min(right, rect.right)
      bottom = Math.min(bottom, rect.bottom)
      break
    }
  }
  return { right, bottom }
}

/**
 * A menu row that opens a list beside it, on hover, click or Right. A click from the keyboard or a screen reader, and
 * Right, also move the focus to the list's first item, and Left gives it back to the row as the list closes; a pointer
 * click leaves the focus on neither, so a later key press rings nothing. The list
 * opens to the right and down, and flips left or up where that side has no room.
 */
export function Submenu({
  label,
  icon,
  children,
  className,
  whileOpen,
  tabIndex,
  'data-menu-row': menuRow,
  disabled
}: SubmenuProps) {
  const inMenu = useContext(InMenu)
  const [open, setOpen] = useState(false)
  // Null until the open list is measured.
  const [flip, setFlip] = useState<{ left: boolean; up: boolean } | null>(null)
  const [focusFirst, setFocusFirst] = useState(false)
  const flyout = useRef<HTMLDivElement>(null)
  const row = useRef<HTMLButtonElement>(null)
  // Whether the keyboard opened the list: only then does closing it return the focus to the row.
  const fromKeyboard = useRef(false)
  const listId = useId()
  const opened = useRef(whileOpen)
  useEffect(() => {
    opened.current = whileOpen
  })
  // Measured once per opening: measured again once flipped, the list would find room and flip back.
  useLayoutEffect(() => {
    if (!open) {
      setFlip(null)
      return
    }
    const element = flyout.current
    if (element == null) return
    const rect = element.getBoundingClientRect()
    const edges = clipEdges(element)
    setFlip({ left: rect.right > edges.right, up: rect.bottom > edges.bottom })
  }, [open])
  // Once the list is placed, so the focus does not scroll a clipping ancestor towards where it would have been.
  useLayoutEffect(() => {
    if (flip == null || !focusFirst) return
    flyout.current?.querySelector<HTMLElement>(FIRST_ROW)?.focus()
    setFocusFirst(false)
  }, [flip, focusFirst])
  const close = (): void => {
    setOpen(false)
    if (fromKeyboard.current) row.current?.focus()
  }
  // Left in the list, or Escape without a host's cancel: the focus goes back to the row.
  const closeFromKeyboard = (): void => {
    fromKeyboard.current = true
    close()
  }
  const openFromKeyboard = (): void => {
    fromKeyboard.current = true
    setFocusFirst(true)
    setOpen(true)
  }
  // The host's close (Cancel) shuts the list first, and returns the focus to the row if the keyboard opened it.
  useEffect(() => {
    if (!open) return
    return opened.current?.(() => {
      setOpen(false)
      if (fromKeyboard.current) row.current?.focus()
    })
  }, [open])
  return (
    <div
      className={styles.subWrap}
      onMouseEnter={() => {
        if (!open) fromKeyboard.current = false
        setOpen(true)
      }}
      onMouseLeave={() => setOpen(false)}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setOpen(false)
      }}
    >
      <button
        ref={row}
        type="button"
        className={classes(styles.subRow, className)}
        role="menuitem"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        tabIndex={tabIndex}
        data-menu-row={menuRow}
        disabled={disabled}
        // A click from the keyboard or a screen reader also focuses the list; a pointer click drops the row's focus.
        onClick={(event) => {
          if (pressedWith(event) === 'keyboard') return openFromKeyboard()
          fromKeyboard.current = false
          // The blur comes before the open: the wrapper's blur handler closes the list in the same batch, and this
          // later open is the one that stands.
          event.currentTarget.blur()
          setOpen(true)
        }}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowRight') return
          openFromKeyboard()
          event.preventDefault()
          event.stopPropagation()
        }}
        // Their keyups too, here where no menu may sit above the row (Left's lands on it once the list closes).
        onKeyUp={(event) => {
          if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') event.stopPropagation()
        }}
      >
        {icon != null && (
          <span className={inMenu ? styles.icon : styles.subIcon} aria-hidden="true">
            {icon}
          </span>
        )}
        <span className={styles.label}>{label}</span>
        {inMenu ? (
          <Chevron />
        ) : (
          <span className={styles.subChev} aria-hidden="true">
            ›
          </span>
        )}
      </button>
      {open && (
        <div
          id={listId}
          ref={flyout}
          className={classes(styles.flyout, flip?.left && styles.flyoutLeft, flip?.up && styles.flyoutUp)}
          onKeyDown={(event) => {
            // Without the host's cancel, Escape closes the list as Left does.
            if (event.key !== 'Escape' || opened.current != null) return
            closeFromKeyboard()
            event.preventDefault()
            event.stopPropagation()
          }}
        >
          <CloseList.Provider value={closeFromKeyboard}>{children}</CloseList.Provider>
        </div>
      )}
    </div>
  )
}
