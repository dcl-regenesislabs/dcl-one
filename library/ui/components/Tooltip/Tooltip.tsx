import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore
} from 'react'
import type { CSSProperties, ReactNode } from 'react'
import { createPortal } from 'react-dom'
import styles from './Tooltip.module.css'
import { useModalEscape } from './ModalPortalContext'

export type TooltipSide = 'right' | 'left' | 'top' | 'bottom'
export type TooltipAlign = 'start' | 'center' | 'end'

export type TooltipProps = {
  /** Plain text of the tip. Give `label` or `content`; with neither there is no tip. */
  label?: string
  /** Rich content of the tip; replaces `label`. */
  content?: ReactNode
  shortcut?: string
  side?: TooltipSide
  className?: string
  /** Class for the tip itself: carries the token scope into the portal. */
  tipClassName?: string
  children?: ReactNode
  portal?: boolean
  /** Controlled state. Hover and focus then only call `onOpenChange`. */
  open?: boolean
  /** With controlled open state, ignore hover and focus on the anchor. Dismissal still works. */
  trigger?: 'hover' | 'manual'
  /** Called when hover, focus or a dismissal asks to open or close the tip. */
  onOpenChange?: (open: boolean) => void
  /** Element the tip points at when it is not the wrapped children. */
  anchor?: Element | null
  /** The pointer can move into the tip and use the controls in it. */
  interactive?: boolean
  /** Widest the tip gets, in pixels; longer text wraps. */
  maxWidth?: number
  /** Flip to the opposite side or shift so the tip stays inside the viewport. */
  keepInViewport?: boolean
  /** Close when anything scrolls instead of following the anchor. */
  closeOnScroll?: boolean
  /** Never open. */
  disabled?: boolean
  /** No padding, background or shadow: the content draws its own surface. */
  bare?: boolean
  /** Draw a pointer from the tip to the anchor. */
  arrow?: boolean
  /** Figma's dark, bold tooltip surface with a rounded pointer. */
  surface?: 'dark-bold'
  /** Milliseconds the pointer stays on the anchor before the tip opens. Focus opens it at once. */
  enterDelay?: number
  /** The tip is the name of the wrapped control, not its description: for a control with no text of its own. */
  labelChild?: boolean
  /**
   * Edge of the anchor the tip lines up with. Needs `keepInViewport`, except with `appearance="hud"`, where `end`
   * puts the right edge of a tip above or below its anchor on the anchor's.
   */
  align?: TooltipAlign
  /**
   * Not in Figma. `hud` is the Explorer HUD's tip: 14px type, opened by the pointer alone and placed by the
   * stylesheet, so the floating options do not apply to it.
   */
  appearance?: 'default' | 'hud'
  /** `hud` only. `rail` is the sidebar's tip: tighter corners, closer to its button and with no fade. */
  variant?: 'default' | 'rail'
  /** `hud` only. A paragraph instead of a name: it wraps, keeps its line breaks and hangs from the anchor's left edge. */
  multiline?: boolean
  /** Put the tip edge that faces the anchor, and the edge the tip starts at on the other axis, on a whole device pixel. Needs `keepInViewport`. */
  snap?: boolean
  /** Distance between the tip and the anchor, in pixels. */
  gap?: number
}

type TipPosition = {
  left: number
  top: number
  side?: TooltipSide
  ready?: boolean
  arrowOffset?: number
  /** The anchor's rendered scale, which the tip drawn on <body> takes too. */
  scale?: number
}

const GAP = 12
const EDGE = 8
const CLOSE_DELAY = 120
const OPPOSITE: Record<TooltipSide, TooltipSide> = {
  right: 'left',
  left: 'right',
  top: 'bottom',
  bottom: 'top'
}
const UNPLACED: TipPosition = { left: 0, top: 0 }

// Legacy class names kept as styling hooks: Creator Hub and Shop stylesheets select the tip and its wrapper by them
// (docs/ui-components.md, Tooltip). They carry no styles of their own.
const HOOK_WRAP = 'tt__wrap'
const HOOK_TIP = 'tt__tip'

function toDevicePixel(value: number): number {
  const ratio = window.devicePixelRatio || 1
  return Math.round(value * ratio) / ratio
}

// A tip drawn on <body> leaves its anchor's transformed ancestors, such as an Explorer HUD popup scaled by
// --ui-scale, so it applies their scale itself.
function renderedScale(element: Element | null | undefined): number {
  if (typeof DOMMatrixReadOnly === 'undefined') return 1
  let scale = 1
  for (let node = element; node; node = node.parentElement) {
    const transform = getComputedStyle(node).transform
    if (!transform || transform === 'none') continue
    const matrix = new DOMMatrixReadOnly(transform)
    scale *= Math.hypot(matrix.a, matrix.b)
  }
  return scale > 0 && Number.isFinite(scale) ? scale : 1
}

function placeInViewport(
  side: TooltipSide,
  rect: DOMRect,
  width: number,
  height: number,
  align: TooltipAlign,
  gap: number
): TipPosition {
  const maxLeft = window.innerWidth - EDGE - width
  const maxTop = window.innerHeight - EDGE - height
  const along = (start: number, length: number, own: number) =>
    align === 'start'
      ? start
      : align === 'end'
        ? start + length - own
        : start + length / 2 - own / 2
  const at = (s: TooltipSide) => ({
    left:
      s === 'right'
        ? rect.right + gap
        : s === 'left'
          ? rect.left - gap - width
          : along(rect.left, rect.width, width),
    top:
      s === 'bottom'
        ? rect.bottom + gap
        : s === 'top'
          ? rect.top - gap - height
          : along(rect.top, rect.height, height)
  })
  const fits = (s: TooltipSide) => {
    const p = at(s)
    return s === 'right' || s === 'left'
      ? p.left >= EDGE && p.left <= maxLeft
      : p.top >= EDGE && p.top <= maxTop
  }
  const placed = fits(side) || !fits(OPPOSITE[side]) ? side : OPPOSITE[side]
  const p = at(placed)
  return {
    left: Math.max(EDGE, Math.min(p.left, maxLeft)),
    top: Math.max(EDGE, Math.min(p.top, maxTop)),
    side: placed,
    ready: true
  }
}

// During hydration the server markup contains only the trigger. Attach a portal on the client.
const subscribeToHydration = () => () => {}
const clientBody = () => document.body
const serverBody = () => null

export function Tooltip({
  label,
  content,
  shortcut,
  side = 'right',
  className,
  tipClassName,
  children,
  portal = false,
  open: openProp,
  trigger = 'hover',
  onOpenChange,
  anchor,
  interactive = false,
  maxWidth,
  keepInViewport = false,
  closeOnScroll = false,
  disabled: disabledProp = false,
  bare = false,
  arrow = false,
  surface,
  enterDelay,
  labelChild = false,
  align = 'center',
  snap = false,
  gap = GAP,
  appearance = 'default',
  variant = 'default',
  multiline = false
}: TooltipProps) {
  const ref = useRef<HTMLSpanElement>(null)
  const tipRef = useRef<HTMLSpanElement>(null)
  const drawnScale = useRef(1)
  const id = useId()
  // With nothing to say the tip never opens and names nothing; the children still render.
  const rich = content != null && typeof content !== 'boolean' && content !== ''
  const disabled = disabledProp || (!rich && !label)
  const portalBody = useSyncExternalStore(subscribeToHydration, clientBody, serverBody)
  const controlled = openProp !== undefined
  const anchored = anchor !== undefined
  const manual = trigger === 'manual'
  const hud = appearance === 'hud'
  const darkBold = surface === 'dark-bold' && !bare
  const showArrow = arrow || darkBold
  const floating =
    !hud &&
    (portal ||
      controlled ||
      manual ||
      anchored ||
      interactive ||
      keepInViewport ||
      closeOnScroll ||
      onOpenChange !== undefined ||
      enterDelay !== undefined)
  const inline = !floating && !hud && !disabled
  const [dismissed, setDismissed] = useState(false)
  const [openState, setOpen] = useState(false)
  const [position, setPosition] = useState<TipPosition>(UNPLACED)
  const open = !!portalBody && !disabled && (controlled ? openProp : openState)

  const hovered = useRef(false)
  // Keyboard focus asked for the tip, and it has not been dismissed or left since.
  const focusHeld = useRef(false)
  const previousDisabled = useRef(disabled)
  const wanted = useRef(false)
  const closeTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const openTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const notify = useRef(onOpenChange)
  useEffect(() => {
    notify.current = onOpenChange
  })
  useEffect(
    () => () => {
      clearTimeout(closeTimer.current)
      clearTimeout(openTimer.current)
    },
    []
  )
  // A parent that refused a request leaves `wanted` wrong; its `open` is the state the next request is compared with.
  useEffect(() => {
    if (controlled) wanted.current = !!openProp
  }, [controlled, openProp])

  const request = useCallback(
    (next: boolean) => {
      clearTimeout(closeTimer.current)
      clearTimeout(openTimer.current)
      if (!next) focusHeld.current = false
      if (wanted.current === next || (next && disabled)) return
      wanted.current = next
      if (!controlled) setOpen(next)
      notify.current?.(next)
    },
    [controlled, disabled]
  )
  const enter = useCallback(() => {
    if (document.pointerLockElement) return
    hovered.current = true
    if (disabled) return
    if (!enterDelay) return request(true)
    clearTimeout(closeTimer.current)
    clearTimeout(openTimer.current)
    openTimer.current = setTimeout(() => request(true), enterDelay)
  }, [disabled, request, enterDelay])
  useEffect(() => {
    if (previousDisabled.current === disabled) return
    previousDisabled.current = disabled
    if (disabled) clearTimeout(openTimer.current)
    else if (hovered.current) enter()
  }, [disabled, enter])
  const leave = useCallback(() => {
    hovered.current = false
    // A tip that keyboard focus asked for stays while that focus remains, as `:focus-within` kept it.
    if (focusHeld.current) {
      clearTimeout(openTimer.current)
      return
    }
    if (!interactive) return request(false)
    clearTimeout(closeTimer.current)
    clearTimeout(openTimer.current)
    closeTimer.current = setTimeout(() => request(false), CLOSE_DELAY)
  }, [interactive, request])
  const focus = useCallback(
    (target: EventTarget | null) => {
      if (
        target instanceof Element &&
        target.matches(':focus-visible') &&
        !document.pointerLockElement
      ) {
        request(true)
        focusHeld.current = true
      }
    },
    [request]
  )
  const blur = useCallback(
    (next: EventTarget | null) => {
      if (next instanceof Node && tipRef.current?.contains(next)) return
      request(false)
    },
    [request]
  )

  useEffect(() => {
    if (!floating || !anchor || manual) return
    const onFocus = (event: Event) => focus(event.target)
    const onBlur = (event: Event) => blur((event as FocusEvent).relatedTarget)
    anchor.addEventListener('mouseenter', enter)
    anchor.addEventListener('mouseleave', leave)
    anchor.addEventListener('focusin', onFocus)
    anchor.addEventListener('focusout', onBlur)
    return () => {
      anchor.removeEventListener('mouseenter', enter)
      anchor.removeEventListener('mouseleave', leave)
      anchor.removeEventListener('focusin', onFocus)
      anchor.removeEventListener('focusout', onBlur)
    }
  }, [floating, anchor, manual, enter, leave, focus, blur])
  useEffect(() => {
    if (!open || !anchor || labelChild) return
    const descriptionIds = () =>
      (anchor.getAttribute('aria-describedby') || '').split(/\s+/).filter(Boolean)
    const previous = descriptionIds()
    if (previous.includes(id)) return
    anchor.setAttribute('aria-describedby', [...previous, id].join(' '))
    return () => {
      const remaining = descriptionIds().filter((value) => value !== id)
      if (remaining.length) anchor.setAttribute('aria-describedby', remaining.join(' '))
      else anchor.removeAttribute('aria-describedby')
    }
  }, [open, anchor, id, labelChild])
  // A plain label is the name at all times; rich content names the control while the tip is in the page.
  const inPage = floating ? open : !disabled
  useEffect(() => {
    if (!labelChild || disabled) return
    const target = anchored ? anchor : ref.current?.firstElementChild
    if (!target || target === tipRef.current) return
    const attribute =
      !rich && label !== undefined ? 'aria-label' : inPage ? 'aria-labelledby' : null
    if (!attribute || target.hasAttribute(attribute)) return
    target.setAttribute(attribute, attribute === 'aria-label' ? (label ?? '') : id)
    return () => target.removeAttribute(attribute)
  }, [labelChild, disabled, anchored, anchor, rich, label, inPage, id])

  // An open tip always reports its dismissal, also when the parent opened it with no hover.
  const closeFloatingTip = useCallback(() => {
    hovered.current = false
    wanted.current = true
    request(false)
  }, [request])
  const modal = useModalEscape(
    floating && open && (!controlled || onOpenChange != null),
    closeFloatingTip
  )
  const portalTarget = modal?.portal ?? portalBody

  useEffect(() => {
    if (!floating || !open) return
    const close = closeFloatingTip
    const outside = (event: Event) => {
      const target = event.target
      if (!(target instanceof Node)) return
      if ((anchored ? anchor : ref.current)?.contains(target) || tipRef.current?.contains(target))
        return
      close()
    }
    const key = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close()
    }
    document.addEventListener('pointerdown', outside, true)
    document.addEventListener('focusin', outside, true)
    document.addEventListener('pointerlockchange', close)
    if (!modal) document.addEventListener('keydown', key)
    window.addEventListener('blur', close)
    if (closeOnScroll) window.addEventListener('scroll', close, true)
    return () => {
      document.removeEventListener('pointerdown', outside, true)
      document.removeEventListener('focusin', outside, true)
      document.removeEventListener('pointerlockchange', close)
      document.removeEventListener('keydown', key)
      window.removeEventListener('blur', close)
      if (closeOnScroll) window.removeEventListener('scroll', close, true)
    }
  }, [floating, open, anchored, anchor, closeOnScroll, closeFloatingTip, modal])
  useEffect(() => {
    if (!floating || !open) return
    const measure = () => {
      const target = anchored ? anchor : ref.current
      const rect = target?.getBoundingClientRect()
      if (!rect) return
      const scale = renderedScale(target)
      const scaledGap = gap * scale
      if (keepInViewport) {
        const box = tipRef.current?.getBoundingClientRect()
        if (!box) return
        // The tip is measured under the scale it was last drawn with.
        const drawn = drawnScale.current
        const tip = { width: (box.width / drawn) * scale, height: (box.height / drawn) * scale }
        const place = placeInViewport(side, rect, tip.width, tip.height, align, scaledGap)
        const left = !snap
          ? place.left
          : place.side === 'left'
            ? toDevicePixel(place.left + tip.width) - tip.width
            : toDevicePixel(place.left)
        const top = !snap
          ? place.top
          : place.side === 'top'
            ? toDevicePixel(place.top + tip.height) - tip.height
            : toDevicePixel(place.top)
        const horizontal = place.side === 'top' || place.side === 'bottom'
        // In the tip's own pixels, before its scale.
        const arrowOffset =
          (horizontal ? rect.left + rect.width / 2 - left : rect.top + rect.height / 2 - top) /
          scale
        setPosition({ ...place, left, top, arrowOffset, scale })
        return
      }
      const point =
        side === 'right'
          ? { left: rect.right + scaledGap, top: rect.top + rect.height / 2, scale }
          : side === 'left'
            ? { left: rect.left - scaledGap, top: rect.top + rect.height / 2, scale }
            : {
                left: rect.left + rect.width / 2,
                top: side === 'top' ? rect.top - scaledGap : rect.bottom + scaledGap,
                scale
              }
      setPosition({ ...point, ready: true })
    }
    measure()
    // A host may scale the anchor on resize in the next frame, as the Explorer HUD writes --ui-scale
    // (explorer-core/lib/hudScale.ts). A transform changes no layout box, so nothing else re-measures the tip:
    // measure in the next frame, which runs after the one the host asked for, since the host installed its listener first.
    let frame: number | null = null
    const resized = () => {
      if (frame != null) return
      frame = requestAnimationFrame(() => {
        frame = null
        measure()
      })
    }
    window.addEventListener('scroll', measure, true)
    window.addEventListener('resize', resized)
    const resize =
      keepInViewport && tipRef.current && typeof ResizeObserver !== 'undefined'
        ? new ResizeObserver(measure)
        : null
    if (resize && tipRef.current) resize.observe(tipRef.current)
    return () => {
      window.removeEventListener('scroll', measure, true)
      window.removeEventListener('resize', resized)
      if (frame != null) cancelAnimationFrame(frame)
      resize?.disconnect()
      setPosition(UNPLACED)
    }
  }, [floating, open, side, align, anchored, anchor, keepInViewport, snap, gap])

  const placed = (keepInViewport && position.side) || side
  const scale = position.scale ?? 1
  useLayoutEffect(() => {
    drawnScale.current = scale
  }, [scale])
  const transform =
    side === 'right'
      ? 'translateY(-50%)'
      : side === 'left'
        ? 'translate(-100%, -50%)'
        : side === 'top'
          ? 'translate(-50%, -100%)'
          : 'translateX(-50%)'
  // A placed tip has no transform transition, so it never zooms when its scale is applied or changes, and it scales
  // from its top left corner, the point it is placed by.
  const scaled: CSSProperties = {
    transition: 'opacity 0.12s ease',
    ...(scale === 1 ? null : { transformOrigin: '0 0' })
  }
  const fixed: CSSProperties | undefined = !floating
    ? undefined
    : keepInViewport
      ? {
          position: 'fixed',
          left: position.left,
          top: position.top,
          right: 'auto',
          bottom: 'auto',
          transform: scale === 1 ? 'none' : `scale(${scale})`,
          ...scaled,
          opacity: 1,
          visibility: position.ready ? undefined : 'hidden'
        }
      : {
          position: 'fixed',
          left: position.left,
          top: position.top,
          right: 'auto',
          bottom: 'auto',
          transform: scale === 1 ? transform : `scale(${scale}) ${transform}`,
          ...scaled,
          opacity: 1,
          visibility: position.ready ? undefined : 'hidden'
        }
  // The tip in the page (not floating) is placed by the stylesheet, which reads the gap from `--tt-gap`.
  // A tip shifted inside the viewport keeps its dark-bold pointer on the anchor's centre.
  const arrowOffset = darkBold && keepInViewport && floating ? position.arrowOffset : undefined
  const style =
    maxWidth === undefined && gap === GAP && arrowOffset === undefined
      ? fixed
      : ({
          ...fixed,
          ...(maxWidth === undefined ? null : { '--tt-max-width': maxWidth + 'px' }),
          ...(gap === GAP ? null : { '--tt-gap': gap + 'px' }),
          ...(arrowOffset === undefined ? null : { '--tt-arrow-offset': arrowOffset + 'px' })
        } as CSSProperties)
  const tipClass = [
    styles.tip,
    floating && modal?.portal && styles.modalTip,
    styles[placed],
    HOOK_TIP,
    `${HOOK_TIP}--${placed}`,
    rich && styles.rich,
    maxWidth !== undefined && styles.wrapText,
    interactive && styles.interactive,
    bare && styles.bare,
    showArrow && styles.arrow,
    showArrow && `${HOOK_TIP}--arrow`,
    hud && styles.hud,
    hud && variant === 'rail' && styles.hudRail,
    hud && multiline && styles.hudMultiline,
    hud && align === 'end' && variant !== 'rail' && !multiline && styles.hudEnd,
    darkBold && styles.darkBold,
    tipClassName
  ]
    .filter(Boolean)
    .join(' ')
  const tip = (
    <span
      ref={tipRef}
      id={floating || labelChild ? id : undefined}
      className={tipClass}
      role="tooltip"
      hidden={inline && dismissed}
      style={style}
      onMouseEnter={interactive ? enter : undefined}
      onMouseLeave={interactive ? leave : undefined}
    >
      {rich ? content : label}
      {shortcut ? <span className={styles.shortcut}>[{shortcut}]</span> : null}
    </span>
  )
  if (anchored)
    return (
      <>
        {children}
        {open && anchor && portalTarget ? createPortal(tip, portalTarget) : null}
      </>
    )
  return (
    <span
      ref={ref}
      className={[hud ? styles.hudRoot : styles.root, HOOK_WRAP, className]
        .filter(Boolean)
        .join(' ')}
      aria-describedby={floating && open && !labelChild ? id : undefined}
      onKeyDown={
        inline
          ? (event) => {
              if (event.key !== 'Escape' || event.defaultPrevented || dismissed) return
              event.preventDefault()
              setDismissed(true)
            }
          : undefined
      }
      onMouseEnter={inline ? () => setDismissed(false) : floating && !manual ? enter : undefined}
      onMouseLeave={floating && !manual ? leave : undefined}
      onFocus={
        inline
          ? () => setDismissed(false)
          : floating && !manual
            ? (event) => focus(event.target)
            : undefined
      }
      onBlur={floating && !manual ? (event) => blur(event.relatedTarget) : undefined}
    >
      {children}
      {floating ? open && portalTarget && createPortal(tip, portalTarget) : disabled ? null : tip}
    </span>
  )
}
