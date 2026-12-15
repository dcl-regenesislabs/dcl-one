// Toast — the HUD's queue of transient notices at the top of the screen (friend blocked, a failed action),
// each drawn by the shared Toast. Imperative like the popups: showToast() from anywhere,
// <ToastHost/> mounted once. Unlike a popup it holds no input focus and never counts as an open popup.
//
// A keyed toast is one notice that changes: showing it again under the same key replaces it in
// place (a progress count), and dismissToast(key) takes it down. One can stay until dismissed
// (`duration: null`), offer one action and a Dismiss button; only those toasts take pointer input.

import { useLayoutEffect, useRef, useSyncExternalStore, type CSSProperties, type ReactNode } from 'react'
import { ControlButton } from './ControlButton'
import { Close } from './Glyphs'
import styles from './Toast.module.css'
import { Button, Toast } from '@dcl/one-ui'

export interface ToastAction {
  label: string
  onClick: () => void
  /** Accessible name when the label alone is ambiguous out of context (default: the label). */
  ariaLabel?: string
}

export interface ToastOptions {
  /** Leading visual, e.g. an Avatar. */
  icon?: ReactNode
  tone?: 'default' | 'error'
  /** ms before it goes away (default 5000); null keeps it until it is dismissed or replaced. */
  duration?: number | null
  /** Showing a toast under a key already shown replaces that toast in place. */
  key?: string
  /** One button after the text; clicking it dismisses the toast and runs `onClick`. */
  action?: ToastAction
  /** A Dismiss button. */
  dismissible?: boolean
  /** The text is still changing (a progress count): assistive tech waits for the settled text. */
  busy?: boolean
  /**
   * Shown over what it is about, out of the stack at the top: where the notice's centre goes, in canvas px. `y` is
   * from the screen's top edge and `dx` from its middle (0 unset). Notices already on that row keep it, and this
   * one sits under them.
   */
  at?: { y: number; dx?: number }
}

interface ToastItem extends ToastOptions {
  id: number
  content: ReactNode
}

let items: ToastItem[] = []
let nextId = 0
const timers = new Map<number, ReturnType<typeof setTimeout>>()
const listeners = new Set<() => void>()
const emit = (): void => listeners.forEach((l) => l())

function remove(id: number): void {
  const timer = timers.get(id)
  if (timer != null) clearTimeout(timer)
  timers.delete(id)
  const next = items.filter((t) => t.id !== id)
  if (next.length === items.length) return
  items = next
  emit()
}

export function showToast(content: ReactNode, options: ToastOptions = {}): void {
  const existing = options.key != null ? items.find((t) => t.key === options.key) : undefined
  const id = existing?.id ?? ++nextId
  const timer = timers.get(id)
  if (timer != null) clearTimeout(timer)
  timers.delete(id)
  const item: ToastItem = { id, content, ...options }
  items = existing != null ? items.map((t) => (t.id === id ? item : t)) : [...items, item]
  emit()
  const duration = options.duration === undefined ? 5000 : options.duration
  if (duration != null) timers.set(id, setTimeout(() => remove(id), duration))
}

/** Take down the toast shown under `key`, if any. */
export function dismissToast(key: string): void {
  const item = items.find((t) => t.key === key)
  if (item != null) remove(item.id)
}

const subscribe = (cb: () => void): (() => void) => {
  listeners.add(cb)
  return () => listeners.delete(cb)
}
const getSnapshot = (): ToastItem[] => items

const STACK_GAP = 8

export function ToastHost(): React.JSX.Element {
  const list = useSyncExternalStore(subscribe, getSnapshot)
  const slots = useRef(new Map<number, HTMLDivElement>())
  // Placed notices on one row stack downwards from it, as the notices at the top do: the first is centred on the
  // row and each next one sits under the one before.
  useLayoutEffect(() => {
    const nextTop = new Map<number, number>()
    for (const t of list) {
      const slot = slots.current.get(t.id)
      if (slot == null) continue
      if (t.at == null) {
        slot.style.removeProperty('--toast-shift')
        continue
      }
      const top = nextTop.get(t.at.y) ?? -slot.offsetHeight / 2
      slot.style.setProperty('--toast-shift', `${top}px`)
      nextTop.set(t.at.y, top + slot.offsetHeight + STACK_GAP)
    }
  }, [list])
  return (
    <div className={styles.host} aria-live="polite">
      {list.map((t) => (
        // Every notice keeps the same element around it, placed or not, so one that moves to the stack at the top
        // (a progress count outliving its page) is not shown and announced again.
        <div
          key={t.id}
          ref={(el) => {
            if (el != null) slots.current.set(t.id, el)
            else slots.current.delete(t.id)
          }}
          className={t.at != null ? `${styles.slot} ${styles.placed}` : styles.slot}
          style={t.at != null ? ({ '--toast-y': `${t.at.y}px`, '--toast-dx': `${t.at.dx ?? 0}px` } as CSSProperties) : undefined}
        >
          <Toast
            appearance="hud"
            placement="inline"
            variant={t.tone === 'error' ? 'error' : 'text'}
            duration={0}
            icon={t.icon}
            aria-busy={t.busy === true ? true : undefined}
            action={
              t.action != null || t.dismissible === true ? (
                <>
                  {t.action != null && (
                    <Button
                      appearance="hud"
                      variant="secondary"
                      size="sm"
                      aria-label={t.action.ariaLabel}
                      onClick={() => {
                        remove(t.id)
                        t.action?.onClick()
                      }}
                    >
                      {t.action.label}
                    </Button>
                  )}
                  {t.dismissible === true && (
                    <ControlButton size="sm" shape="circle" aria-label="Dismiss" aria-pressed={undefined} onClick={() => remove(t.id)}>
                      <Close size={14} />
                    </ControlButton>
                  )}
                </>
              ) : undefined
            }
          >
            {t.content}
          </Toast>
        </div>
      ))}
    </div>
  )
}
