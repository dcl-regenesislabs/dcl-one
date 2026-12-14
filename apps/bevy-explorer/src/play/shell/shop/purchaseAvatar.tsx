// The purchase dialog's avatar window (the Preview layout's left side): the buyer's own avatar wearing the item, or
// playing the emote, drawn by the engine in the app under this page (@dcl/one-ui/apps/shop/purchasePreview). The window
// tells the app where it is, shows a spinner until the app says the avatar is drawn, then is cut out of this page's
// dialog (its scrim and its card), so the engine's picture shows through. The dialog's overlay is not cut: a press in
// the window still lands on the dialog, never on the page under it, and is passed to the app from there: a drag turns
// the avatar and the wheel zooms it toward the pointer, as the Shop's TRY ON does. Until the buyer first does either, a
// hint at the avatar's feet says so. An emote's STOP / PLAY and the hint are painted above the cut, over the avatar:
// only their pills, never the dialog's scrim or card around them. An avatar that can't be drawn, or an app that never
// answers, leaves the window empty.

import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { Spinner } from '@dcl/one-ui'
import { PREVIEW_MAX_ZOOM, PREVIEW_MIN_ZOOM } from '@explorer-core/engine/protocol'
import { holeClip } from '@explorer-core/lib/holeClip'
import { subscribeHudScale } from '@explorer-core/lib/hudScale'
import {
  SHOP_PREVIEW_EVENT,
  SHOP_PREVIEW_INPUT,
  SHOP_PREVIEW_PROTOCOL,
  type ShopPreviewEvent,
  type ShopPreviewHand,
  type ShopPreviewInput,
  type ShopPreviewRect,
  type ShopPreviewState
} from '@dcl/one-ui/apps/shop/purchasePreview'
import styles from './purchaseAvatar.module.css'

/** The page's line to the app: its event out, the app's answers in. */
export interface ShopPreviewLink {
  post(event: ShopPreviewEvent | ShopPreviewInput): void
  /** Hears the app's answers; returns the unsubscribe. */
  listen(listener: (state: ShopPreviewState) => void): () => void
}

/** The window's corners, in the design's pixels (the panel's avatar box, radius/md). */
const RADIUS = 12
/** How fast the wheel zooms: the zoom scales by e^(−deltaY × this) a wheel event, as the Shop's TRY ON's does. */
const ZOOM_PER_DELTA = 0.0015
/**
 * How long the window waits for the app's first answer: longer than the app waits for the engine (ShellPurchasePreview's
 * 15s), so this only ends a wait the app itself can't (its frame reloaded, or a build without the avatar).
 */
export const ANSWER_TIMEOUT_MS = 20_000

let nextId = 1

type Measured = ShopPreviewRect & { scale: number }
const sameRect = (a: Measured | null, b: Measured): boolean =>
  a != null && a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height && a.scale === b.scale

export function PurchaseAvatar({ link, urn, category }: { link: ShopPreviewLink; urn: string; category?: string }): React.JSX.Element {
  const emote = category === 'emote'
  const [id] = useState(() => nextId++)
  const [state, setState] = useState<'loading' | 'ready' | 'failed'>('loading')
  const [playing, setPlaying] = useState(true)
  const [rect, setRect] = useState<Measured | null>(null)
  const self = useRef<HTMLDivElement>(null)
  // STOP / PLAY itself: in the dialog, where Tab and a screen reader reach it, but in the cut, so never drawn. Its paint
  // is drawn above the cut (`paint`), and a press there is taken from the overlay and given to it.
  const button = useRef<HTMLButtonElement>(null)
  const paint = useRef<HTMLSpanElement>(null)
  const [hover, setHover] = useState(false)
  const [ring, setRing] = useState(false)
  // The dialog's overlay, whole over the page: what the paint above the cut is drawn in.
  const [overlay, setOverlay] = useState<HTMLElement | null>(null)
  useLayoutEffect(() => setOverlay(self.current?.closest<HTMLElement>('[data-shell-dialog]') ?? null), [])
  // The buyer has turned or zoomed the avatar: the hint has said its part.
  const [handled, setHandled] = useState(false)

  useEffect(() => link.listen((answer) => answer.id === id && setState(answer.state)), [link, id])
  // No answer at all, as a failure: the window stays closed and empty. A late answer still opens it.
  useEffect(() => {
    if (state !== 'loading') return
    const timer = setTimeout(() => setState('failed'), ANSWER_TIMEOUT_MS)
    return () => clearTimeout(timer)
  }, [state])

  // Where the window is on screen. It moves when the page is resized, the HUD's scale changes (a transform, which no
  // ResizeObserver sees), the dialog scrolls, or what is above it in the dialog changes height (so does every box
  // holding it: they are watched up to the dialog).
  useLayoutEffect(() => {
    const el = self.current
    if (el == null) return
    const measure = (): void => {
      const box = el.getBoundingClientRect()
      if (!(box.width > 0 && box.height > 0)) return
      const next = { x: box.left, y: box.top, width: box.width, height: box.height, scale: el.offsetWidth > 0 ? box.width / el.offsetWidth : 1 }
      setRect((prev) => (sameRect(prev, next) ? prev : next))
    }
    measure()
    const observer = new ResizeObserver(measure)
    for (let box: HTMLElement | null = el; box != null && !box.hasAttribute('data-shell-dialog'); box = box.parentElement) observer.observe(box)
    window.addEventListener('resize', measure)
    window.addEventListener('scroll', measure, { capture: true, passive: true })
    const unsubscribe = subscribeHudScale(measure)
    return () => {
      observer.disconnect()
      window.removeEventListener('resize', measure)
      window.removeEventListener('scroll', measure, { capture: true })
      unsubscribe()
    }
  }, [])

  useEffect(() => {
    if (rect == null) return
    const { x, y, width, height, scale } = rect
    link.post({
      type: SHOP_PREVIEW_EVENT,
      v: SHOP_PREVIEW_PROTOCOL,
      open: { id, urn, emote, category: emote ? null : (category ?? null), rect: { x, y, width, height }, dpr: window.devicePixelRatio || 1, radius: RADIUS * scale, playing }
    })
  }, [link, id, urn, emote, category, rect, playing])
  useEffect(() => () => link.post({ type: SHOP_PREVIEW_EVENT, v: SHOP_PREVIEW_PROTOCOL, open: null }), [link])

  // The buyer's hand on the drawn avatar. A press in the window lands on the dialog's overlay itself: its layers are cut
  // there, and the paint above the cut takes none. From there a press on STOP's paint is STOP's, a drag anywhere else
  // (the hint's included) turns the avatar, and the wheel zooms it.
  const zoom = useRef(1)
  // An avatar drawn again (a passport took the stage meanwhile) starts at the whole body: so does the wheel's count.
  useEffect(() => {
    if (state !== 'ready') zoom.current = 1
  }, [state])
  // Where the window is now, read by the listeners below as they run: the window moving (a resize, the HUD's scale, the
  // card re-centring) neither drops a drag under way nor the wheel waiting for its frame.
  const where = useRef(rect)
  where.current = rect
  const measured = rect != null
  useEffect(() => {
    const root = self.current?.closest<HTMLElement>('[data-shell-dialog]')
    if (state !== 'ready' || !measured || root == null) return
    const inside = (e: MouseEvent): boolean => {
      const at = where.current
      return at != null && e.target === root && e.clientX >= at.x && e.clientX < at.x + at.width && e.clientY >= at.y && e.clientY < at.y + at.height
    }
    // On STOP's paint, which stands in the window, where only the overlay is there to take a press.
    const onStop = (e: MouseEvent): boolean => {
      const box = paint.current?.getBoundingClientRect()
      return box != null && e.clientX >= box.left && e.clientX < box.right && e.clientY >= box.top && e.clientY < box.bottom
    }
    const hand = (h: ShopPreviewHand): void => link.post({ type: SHOP_PREVIEW_INPUT, v: SHOP_PREVIEW_PROTOCOL, id, hand: h })
    let drag: { pointer: number; x: number } | null = null
    // A press on STOP's paint, until it is let go: on the paint still, it is STOP's click.
    let pressing: number | null = null
    // Sent at most once a frame: the drag since the last one (in screen pixels: the engine turns the avatar a degree a
    // pixel), and the zoom last asked for.
    const pending = { dx: 0, since: 0, zoom: null as { zoom: number; anchor: number } | null, frame: 0 }
    const flush = (): void => {
      pending.frame = 0
      const now = performance.now()
      if (pending.dx !== 0) hand({ kind: 'drag', dx: pending.dx * (window.devicePixelRatio || 1), seconds: Math.max(1 / 240, (now - pending.since) / 1000) })
      if (pending.zoom != null) hand({ kind: 'zoom', ...pending.zoom })
      pending.dx = 0
      pending.since = now
      pending.zoom = null
    }
    const schedule = (): void => {
      if (pending.frame === 0) pending.frame = requestAnimationFrame(flush)
    }
    const grab = (e: PointerEvent): void => {
      const stop = drag == null && onStop(e)
      setHover(stop)
      root.style.cursor = drag != null ? 'grabbing' : stop ? 'pointer' : inside(e) ? 'grab' : ''
    }
    const down = (e: PointerEvent): void => {
      if (e.button !== 0 || drag != null || !inside(e)) return
      // the focus stays where it is, and nothing is selected
      e.preventDefault()
      if (onStop(e)) {
        pressing = e.pointerId
        return
      }
      drag = { pointer: e.pointerId, x: e.clientX }
      pending.since = performance.now()
      // kept while the pointer leaves the window mid-drag, as a turntable is
      root.setPointerCapture?.(e.pointerId)
      grab(e)
    }
    const move = (e: PointerEvent): void => {
      if (drag?.pointer === e.pointerId) {
        pending.dx += e.clientX - drag.x
        drag.x = e.clientX
        if (pending.dx !== 0) setHandled(true)
        schedule()
      }
      grab(e)
    }
    const up = (e: PointerEvent): void => {
      if (pressing === e.pointerId) {
        pressing = null
        if (onStop(e)) button.current?.click()
        return
      }
      if (drag?.pointer !== e.pointerId) return
      drag = null
      grab(e)
    }
    const cancel = (e: PointerEvent): void => {
      if (pressing === e.pointerId) pressing = null
      up(e)
    }
    const wheel = (e: WheelEvent): void => {
      const at = where.current
      if (at == null || !inside(e)) return
      e.preventDefault()
      setHandled(true)
      const next = Math.min(PREVIEW_MAX_ZOOM, Math.max(PREVIEW_MIN_ZOOM, zoom.current * Math.exp(-e.deltaY * ZOOM_PER_DELTA)))
      if (next === zoom.current) return
      zoom.current = next
      pending.zoom = { zoom: next, anchor: (e.clientY - at.y) / at.height }
      schedule()
    }
    root.addEventListener('pointerdown', down)
    root.addEventListener('pointermove', move)
    root.addEventListener('pointerup', up)
    root.addEventListener('pointercancel', cancel)
    root.addEventListener('lostpointercapture', cancel)
    root.addEventListener('wheel', wheel, { passive: false })
    return () => {
      root.removeEventListener('pointerdown', down)
      root.removeEventListener('pointermove', move)
      root.removeEventListener('pointerup', up)
      root.removeEventListener('pointercancel', cancel)
      root.removeEventListener('lostpointercapture', cancel)
      root.removeEventListener('wheel', wheel)
      setHover(false)
      // what is waiting for its frame goes now: the avatar is no longer drawn here, or the dialog closed
      if (pending.frame !== 0) {
        cancelAnimationFrame(pending.frame)
        flush()
      }
      root.style.cursor = ''
    }
  }, [state, measured, link, id])

  // Open once the avatar is drawn, never before: until then the app's page, not the avatar, is under the window.
  useLayoutEffect(() => {
    const layers = self.current?.closest<HTMLElement>('[data-shell-dialog-layers]')
    if (state !== 'ready' || rect == null || layers == null) return
    // The window, rounded, and nothing kept in it: the scrim and the card are both open over the whole of it.
    const radius = RADIUS * rect.scale
    layers.style.clipPath = holeClip(rect, { topLeft: radius, topRight: radius, bottomRight: radius, bottomLeft: radius }).clipPath ?? ''
    return () => {
      layers.style.clipPath = ''
    }
  }, [state, rect])

  // STOP holds the focus (and whether it is rung), from its focus to its blur. A button taken out of the page fires no
  // blur, so this is what still says it had the focus once it is gone.
  const focused = useRef<{ ring: boolean } | null>(null)
  const onFocus = (e: React.FocusEvent<HTMLButtonElement>): void => {
    const rung = e.currentTarget.matches(':focus-visible')
    focused.current = { ring: rung }
    // its keyboard ring, shown on its paint: the button itself is in the cut
    setRing(rung)
  }
  const onBlur = (): void => {
    focused.current = null
    setRing(false)
  }
  // STOP goes when the avatar does (a passport took the stage): the focus it held would fall to the page, where the
  // dialog's Escape and Tab no longer reach. It goes to the dialog's first action instead (CANCEL, which spends nothing),
  // rung as STOP was. Focus already elsewhere stays there; STOP back later does not take it. (STOP shown anew holds
  // nothing yet: nothing to do then.)
  const shown = state === 'ready' && emote
  useLayoutEffect(() => {
    setRing(false)
    const had = focused.current
    focused.current = null
    const active = document.activeElement
    if (had == null || (active != null && active !== document.body)) return
    const action = self.current?.closest<HTMLElement>('[data-shell-dialog]')?.querySelector<HTMLElement>('[data-dialog-actions] button:not([disabled])')
    action?.focus({ focusVisible: had.ring } as FocusOptions)
  }, [shown])

  const label = playing ? 'Stop' : 'Play'
  return (
    <div ref={self} className={styles.window}>
      {state === 'loading' && (
        <span className={styles.loading} role="status" aria-label="Loading your avatar">
          <Spinner variant="thin" size={48} />
        </span>
      )}
      {shown && (
        // Named for what a press does (Stop while it plays, Play while stopped): no pressed state, which would read "Stop, pressed".
        <button ref={button} type="button" className={styles.play} onClick={() => setPlaying((on) => !on)} onFocus={onFocus} onBlur={onBlur}>
          {label}
        </button>
      )}
      {state === 'ready' &&
        rect != null &&
        overlay != null &&
        (emote || !handled) &&
        createPortal(
          // Over the window, in the design's pixels at the HUD's scale, as the window itself is: the pills alone, taking
          // no press (the overlay under them does).
          <div
            className={styles.paint}
            aria-hidden="true"
            style={{ left: rect.x, top: rect.y, width: rect.width / rect.scale, height: rect.height / rect.scale, transform: `scale(${rect.scale})` }}
          >
            {emote && (
              <span ref={paint} className={styles.play} data-hover={hover || undefined} data-ring={ring || undefined}>
                {label}
              </span>
            )}
            {!handled && (
              <span className={styles.hint} data-over-play={emote || undefined}>
                Drag to rotate · Scroll to zoom
              </span>
            )}
          </div>,
          overlay
        )}
    </div>
  )
}
