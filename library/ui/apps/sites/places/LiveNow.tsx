import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent
} from 'react'
import { GeneralLeftArrow, GeneralRightArrow } from '../../../foundations/icons'
import { Button } from '../../../components/Button/Button'
import { PaginationDots } from '../../../components/PaginationDots/PaginationDots'
import { PlaceCardSlot } from './cards/PlaceCardSlot'
import type { PlaceCardData, PlaceCardHandlers, PlaceCardLabels } from './cards/types'
import styles from './LiveNow.module.css'

/** Sub-pixel slack, so a rail scrolled to its end does not keep claiming there is more. */
const EDGE_TOLERANCE_PX = 2
const REDUCED_MOTION = '(prefers-reduced-motion: reduce)'

type LiveNowLabels = {
  previous: string
  next: string
  /** Names a dot after the card it scrolls to. */
  goTo: (index: number, title: string) => string
}

type LiveNowProps = {
  title: string
  cards: readonly PlaceCardData[]
  skeletons?: number
  labels: LiveNowLabels
  cardLabels: PlaceCardLabels
} & PlaceCardHandlers

/** Source's heading glyph: a dot between two pairs of broadcast arcs, wider than it is tall. */
function LiveHeadingGlyph({ className }: { className?: string }) {
  return (
    <svg className={className} viewBox="0 0 34.7077 26.4477" fill="none" aria-hidden="true">
      <circle
        cx="17.3539"
        cy="13.2237"
        r="3.57023"
        fill="currentColor"
        stroke="currentColor"
        strokeWidth="1.61412"
      />
      <path
        d="M23.4508 6.78243C25.1579 8.39872 26.2228 10.6864 26.2228 13.2228C26.2228 15.7592 25.1579 18.0469 23.4508 19.6632M11.2593 6.78243C9.55219 8.39872 8.48731 10.6864 8.48731 13.2228C8.48731 15.7592 9.55219 18.0469 11.2593 19.6632"
        stroke="currentColor"
        strokeWidth="2.2998"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M27.9388 1.72486C31.04 4.58095 32.9829 8.67551 32.9829 13.2238C32.9829 17.7722 31.04 21.8667 27.9388 24.7228M6.76889 1.72486C3.66775 4.58095 1.72485 8.67551 1.72485 13.2238C1.72485 17.7722 3.66775 21.8667 6.76889 24.7228"
        stroke="currentColor"
        strokeWidth="3.4497"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

function scrollBehavior(): ScrollBehavior {
  return window.matchMedia?.(REDUCED_MOTION).matches ? 'auto' : 'smooth'
}

/**
 * Whether a horizontally overflowing rail has content left on either side, and which card is
 * centred. Re-measured on scroll, resize and when the card count changes (a rail that grows from
 * three cards to four grows its scroll width while its own box keeps its size).
 */
function useRailEdges(count: number) {
  const rail = useRef<HTMLUListElement>(null)
  const [edges, setEdges] = useState({ left: false, right: false })
  const [active, setActive] = useState(0)

  const measure = useCallback(() => {
    const el = rail.current
    if (!el) return
    const { clientWidth, scrollLeft, scrollWidth } = el
    setEdges({
      left: scrollLeft > EDGE_TOLERANCE_PX,
      right: scrollLeft + clientWidth < scrollWidth - EDGE_TOLERANCE_PX
    })
    const center = scrollLeft + clientWidth / 2
    let nearest = 0
    let distance = Infinity
    Array.from(el.children).forEach((child, index) => {
      const slide = child as HTMLElement
      const gap = Math.abs(slide.offsetLeft + slide.offsetWidth / 2 - center)
      if (gap < distance) {
        distance = gap
        nearest = index
      }
    })
    setActive(nearest)
  }, [])

  useEffect(() => {
    const el = rail.current
    if (!el) return
    measure()
    el.addEventListener('scroll', measure, { passive: true })
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure)
    observer?.observe(el)
    return () => {
      el.removeEventListener('scroll', measure)
      observer?.disconnect()
    }
  }, [measure, count])

  return { rail, edges, active: Math.min(active, Math.max(count - 1, 0)) }
}

/**
 * Source's Live Now section: a glowing panel with the busiest scenes. TODO(figma-ds): the shared
 * Carousel shows one centred slide, while this rail is a row of up to four on desktop (arrows while
 * it overflows) and one card per swipe on phones (dots); it moves to the design system's
 * multi-item carousel once there is one.
 */
function LiveNow({
  title,
  cards,
  skeletons = 0,
  labels,
  cardLabels,
  onOpen,
  onJumpIn,
  renderActions
}: LiveNowProps) {
  const titleId = useId()
  const { rail, edges, active } = useRailEdges(cards.length)

  const drag = useRef<{ id: number; x: number; y: number; left: number } | null>(null)
  const scrollable = skeletons === 0 && (edges.left || edges.right)
  const startDrag = (event: PointerEvent<HTMLUListElement>) => {
    if (!scrollable || event.pointerType !== 'mouse' || event.button !== 0) return
    if (
      event.target instanceof Element &&
      event.target.closest('button, input, select, textarea, [role="button"]')
    )
      return
    drag.current = {
      id: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      left: event.currentTarget.scrollLeft
    }
  }
  const endDrag = (event: PointerEvent<HTMLUListElement>) => {
    if (drag.current?.id === event.pointerId) drag.current = null
  }
  const moveDrag = (event: PointerEvent<HTMLUListElement>) => {
    const start = drag.current
    if (!start || start.id !== event.pointerId) return
    if (!scrollable || !(event.buttons & 1)) return endDrag(event)
    const el = event.currentTarget
    const dx = event.clientX - start.x
    // Capture only after a horizontal drag so plain clicks still reach the card link.
    if (!el.hasPointerCapture(start.id)) {
      if (Math.abs(dx) < 6 || Math.abs(dx) <= Math.abs(event.clientY - start.y)) return
      el.setPointerCapture(start.id)
    }
    el.scrollLeft = start.left - dx
  }

  const nudge = (direction: -1 | 1) => {
    const el = rail.current
    if (!el || !el.children.length) return
    // One card per step: the average span includes the gap.
    el.scrollBy?.({
      left: (direction * el.scrollWidth) / el.children.length,
      behavior: scrollBehavior()
    })
  }
  const goTo = (index: number) => {
    const slide = rail.current?.children[index] as HTMLElement | undefined
    slide?.scrollIntoView?.({ behavior: scrollBehavior(), inline: 'center', block: 'nearest' })
  }
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
    event.preventDefault()
    nudge(event.key === 'ArrowLeft' ? -1 : 1)
  }

  const loading = skeletons > 0
  if (!cards.length && !loading) return null
  return (
    <section className={styles.root} aria-labelledby={titleId} aria-busy={loading}>
      <h2 id={titleId} className={styles.heading}>
        <LiveHeadingGlyph className={styles.headingIcon} />
        {title}
      </h2>
      <div
        className={styles.layer}
        aria-hidden={loading || undefined}
        role="group"
        aria-roledescription="carousel"
        aria-labelledby={titleId}
        onKeyDown={onKeyDown}
      >
        {/* Native disabled drops focus at the edge. Button guards activation while aria-disabled. */}
        {!loading && (edges.left || edges.right) ? (
          <>
            <div
              className={`${styles.arrow} ${styles.arrowStart}`}
              data-disabled={!edges.left || undefined}
            >
              <Button
                size="lg"
                variant="quaternary"
                aria-label={labels.previous}
                aria-disabled={!edges.left}
                tabIndex={edges.left ? undefined : -1}
                onClick={() => nudge(-1)}
              >
                <GeneralLeftArrow size={24} aria-hidden="true" />
              </Button>
            </div>
            <div
              className={`${styles.arrow} ${styles.arrowEnd}`}
              data-disabled={!edges.right || undefined}
            >
              <Button
                size="lg"
                variant="quaternary"
                aria-label={labels.next}
                aria-disabled={!edges.right}
                tabIndex={edges.right ? undefined : -1}
                onClick={() => nudge(1)}
              >
                <GeneralRightArrow size={24} aria-hidden="true" />
              </Button>
            </div>
          </>
        ) : null}
        <ul
          ref={rail}
          className={styles.rail}
          data-fade-left={(scrollable && edges.left) || undefined}
          data-fade-right={(scrollable && edges.right) || undefined}
          onPointerDown={startDrag}
          onPointerMove={moveDrag}
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
          onLostPointerCapture={endDrag}
          onPointerLeave={(event) => {
            if (!event.currentTarget.hasPointerCapture(event.pointerId)) endDrag(event)
          }}
          onDragStart={(event) => {
            if (drag.current) event.preventDefault()
          }}
        >
          {Array.from({ length: skeletons }, (_, index) => (
            <PlaceCardSlot
              key={`skeleton-${index}`}
              listItemClassName={styles.slide}
              skeleton="with-actions"
            />
          ))}
          {cards.map((card) => (
            <PlaceCardSlot
              key={card.id}
              listItemClassName={styles.slide}
              card={card}
              labels={cardLabels}
              onOpen={onOpen}
              onJumpIn={onJumpIn}
              renderActions={renderActions}
            />
          ))}
        </ul>
      </div>
      <PaginationDots
        appearance="lobby"
        className={styles.dots}
        count={cards.length}
        current={active}
        onSelect={goTo}
        pageLabel={(page) => labels.goTo(page, cards[page - 1]?.title ?? '')}
      />
    </section>
  )
}

export { LiveNow }
export type { LiveNowLabels, LiveNowProps }
