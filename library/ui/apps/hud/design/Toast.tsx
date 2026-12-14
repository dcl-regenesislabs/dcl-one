// Toast — the HUD's queue of transient notices at the top of the screen (friend blocked, a failed action),
// each drawn by the shared Toast. Imperative like the popups: showToast() from anywhere,
// <ToastHost/> mounted once. Unlike a popup it holds no input focus and never counts as an open popup.
//
// A keyed toast is one notice that changes: showing it again under the same key replaces it in
// place (a progress count), and dismissToast(key) takes it down. One can stay until dismissed
// (`duration: null`), offer one action and a Dismiss button; only those toasts take pointer input.

import { useSyncExternalStore, type CSSProperties, type ReactNode } from 'react'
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
   * from the screen's top edge and `dx` from its middle (0 unset).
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

export function ToastHost(): React.JSX.Element {
  const list = useSyncExternalStore(subscribe, getSnapshot)
  return (
    <div className={styles.host} aria-live="polite">
      {list.map((t) => {
        const toast = (
            <Toast
              key={t.id}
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
        )
        if (t.at == null) return toast
        return (
          <div key={t.id} className={styles.placed} style={{ '--toast-y': `${t.at.y}px`, '--toast-dx': `${t.at.dx ?? 0}px` } as CSSProperties}>
            {toast}
          </div>
        )
      })}
    </div>
  )
}
