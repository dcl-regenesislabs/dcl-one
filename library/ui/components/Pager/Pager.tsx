import { type MouseEvent, type ReactNode, useLayoutEffect, useRef, useState } from 'react'
import { PAGE_SLOTS, pageWindow as catalogueWindow } from '../../../web-core/pageWindow'
import { NavArrow } from '../NavArrow/NavArrow'
import styles from './Pager.module.css'

const WINDOW = 5

/**
 * The pages shown: the current one stays centred past the first half, and the window clamps at both
 * ends. Exported for its tests.
 */
export function pageWindow(current: number, count: number): number[] {
  const size = Math.min(WINDOW, count)
  const half = Math.floor(WINDOW / 2)
  const start = current > half ? Math.min(current - half, count - size) : 0
  return Array.from({ length: size }, (_, index) => start + index)
}

type PagerCommonProps = {
  /** The current page, counted from zero. */
  page: number
  /** How many pages there are. Nothing renders for one page or none. */
  count: number
  onChange: (page: number) => void
  /** The landmark's accessible name. "Pages" by default. */
  label?: string
  /** The previous arrow's accessible name. "Previous page" by default. */
  previousLabel?: string
  /** The next arrow's accessible name. "Next page" by default. */
  nextLabel?: string
  className?: string
}

export type PagerProps = PagerCommonProps &
  (
    | {
        /** `backpack` has 34px page buttons and violet arrows. `shop` has 38px round pages, white-washed arrows, and an ellipsis while more pages follow the window. */
        variant?: 'backpack' | 'shop'
        /** The glyph of the previous arrow, 12px; the next arrow mirrors it. A chevron by default. */
        arrowIcon?: ReactNode
        counterLabel?: never
      }
    | {
        /** The web catalogue: Figma's `pagination`, with the shared `NavArrow`. */
        variant: 'catalogue'
        arrowIcon?: never
        /** What a screen reader hears for the phone counter. "Page 3 of 12" by default. */
        counterLabel?: (page: number, count: number) => string
        /**
         * `counter` draws Figma's mobile counter whatever the width, for a phone layout that Figma collapses to arrows and
         * the counter (the item page's activity). By default the pager fits its numbers to its width.
         */
        layout?: 'counter'
        /**
         * `footer` sets the pager in a table footer's row, beside its "Showing 1-5 of 9" (the item page's activity): it
         * takes the row's free width, so it lays its numbers out wherever they fit, flush right, with no room above or
         * below and the last arrow on the row's edge. By default it is centred under the list it pages.
         */
        placement?: 'footer'
      }
  )

const chevron = (
  <svg width={12} height={12} viewBox="0 0 12 12" fill="none" focusable="false" aria-hidden="true">
    <path
      d="M8 1.5L3.5 6 8 10.5"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
    />
  </svg>
)

/**
 * The width the catalogue's page numbers take in `slots` slots, from the sheet's fixed sizes: the nav's 4px padding
 * on each side, two 28px arrows, 9px between each arrow and the pages, 36px pages 4px apart. Exported for its tests.
 */
export function catalogueNumbersWidth(slots: number): number {
  return 2 * 4 + 2 * 28 + 2 * 9 + slots * 36 + (slots - 1) * 4
}

/** The fewest slots the numbers shrink to before the counter replaces them. */
const COMPACT_SLOTS = 5

type CatalogueLayout = { slots: number } | 'counter'

/** The widest layout that fits `width`: seven slots, then five, then Figma's mobile counter. */
function catalogueLayout(width: number, count: number): CatalogueLayout {
  for (const slots of [PAGE_SLOTS, COMPACT_SLOTS]) {
    if (catalogueNumbersWidth(Math.min(slots, count)) <= width) return { slots }
  }
  return 'counter'
}

const pageOf = (page: number, count: number) => `Page ${page} of ${count}`

/**
 * The HUD wraps at the ends and shows up to five page numbers. The catalogue keeps the first and last page in a
 * seven-slot window, five where seven do not fit its width, and Figma's mobile counter where five do not either; it
 * disables the arrows at the ends.
 */
export function Pager(props: PagerProps) {
  if (!(props.count > 1)) return null
  if (props.variant === 'catalogue') return <CataloguePager {...props} />
  const {
    page,
    count,
    onChange,
    variant = 'backpack',
    arrowIcon = chevron,
    label = 'Pages',
    previousLabel = 'Previous page',
    nextLabel = 'Next page',
    className
  } = props
  const pages = pageWindow(page, count)
  const lastVisiblePage = pages[pages.length - 1]
  const more =
    variant === 'shop' && typeof lastVisiblePage === 'number' && lastVisiblePage < count - 1
  return (
    <nav
      className={[styles.root, variant === 'shop' && styles.shop, className]
        .filter(Boolean)
        .join(' ')}
      data-variant={variant}
      aria-label={label}
    >
      <button
        type="button"
        className={styles.arrow}
        aria-label={previousLabel}
        onClick={() => onChange(page === 0 ? count - 1 : page - 1)}
      >
        <span className={styles.glyph}>{arrowIcon}</span>
      </button>
      <span className={styles.pages}>
        {pages.map((index) => (
          <button
            key={index}
            type="button"
            className={[styles.page, index === page && styles.current].filter(Boolean).join(' ')}
            aria-current={index === page ? 'page' : undefined}
            onClick={() => onChange(index)}
          >
            {index + 1}
          </button>
        ))}
        {more && (
          <span className={styles.more} aria-hidden="true">
            …
          </span>
        )}
      </span>
      <button
        type="button"
        className={`${styles.arrow} ${styles.next}`}
        aria-label={nextLabel}
        onClick={() => onChange(page >= count - 1 ? 0 : page + 1)}
      >
        <span className={styles.glyph}>{arrowIcon}</span>
      </button>
    </nav>
  )
}

/** A page outside `0..count - 1` is drawn and stepped from as the nearest end. */
function CataloguePager({
  page,
  count,
  onChange,
  label = 'Pages',
  previousLabel = 'Previous page',
  nextLabel = 'Next page',
  counterLabel = pageOf,
  layout: forced,
  placement,
  className
}: Extract<PagerProps, { variant: 'catalogue' }>) {
  const nav = useRef<HTMLElement>(null)
  // The numbers until the nav is measured: a server render, and a host that hides the pager, draw them.
  const [layout, setLayout] = useState<CatalogueLayout>({ slots: PAGE_SLOTS })
  useLayoutEffect(() => {
    const element = nav.current
    if (!element) return
    const measure = () => {
      const width = element.clientWidth
      if (width <= 0) return
      const next = catalogueLayout(width, count)
      setLayout((previous) =>
        previous === next || (typeof previous === 'object' && typeof next === 'object' && previous.slots === next.slots)
          ? previous
          : next
      )
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [count])
  const counter = forced === 'counter' || layout === 'counter'
  const current = Math.min(Math.max(page, 0), count - 1)
  const viewport = counter ? 'mobile' : 'desktop'
  const previousArrow = useRef<HTMLButtonElement>(null)
  const nextArrow = useRef<HTMLButtonElement>(null)
  // The arrow that had the focus when it was pressed. A disabled button drops the focus to the document, so when the
  // step reaches its end the focus moves to the other arrow instead.
  const stepped = useRef<'previous' | 'next' | null>(null)
  const step = (direction: 'previous' | 'next') => (event: MouseEvent<HTMLButtonElement>) => {
    stepped.current = event.currentTarget === document.activeElement ? direction : null
    onChange(direction === 'previous' ? current - 1 : current + 1)
  }
  useLayoutEffect(() => {
    const direction = stepped.current
    stepped.current = null
    const pressed = direction === 'previous' ? previousArrow.current : nextArrow.current
    const focus = document.activeElement
    // Only while the focus is still on that arrow, or was dropped by it: a late page change must not pull it back.
    if (!direction || (focus !== pressed && focus !== document.body && focus !== null)) return
    if (direction === 'previous' && current === 0) nextArrow.current?.focus()
    if (direction === 'next' && current === count - 1) previousArrow.current?.focus()
  }, [current, count])
  // A narrower layout can remove the page number that has the focus (the counter removes them all): the focus then
  // moves to an arrow that stays instead of dropping to the document.
  const pages = useRef<HTMLSpanElement>(null)
  const refocus = useRef(false)
  const [laidOut, setLaidOut] = useState(layout)
  if (laidOut !== layout) {
    setLaidOut(layout)
    if (pages.current?.contains(document.activeElement)) refocus.current = true
  }
  useLayoutEffect(() => {
    if (!refocus.current) return
    refocus.current = false
    const focus = document.activeElement
    if (focus !== document.body && focus !== null) return
    const next = nextArrow.current
    ;(next && !next.disabled ? next : previousArrow.current)?.focus()
  }, [layout])
  return (
    <nav
      ref={nav}
      className={[styles.catalogue, placement === 'footer' && styles.footer, className].filter(Boolean).join(' ')}
      data-variant="catalogue"
      data-layout={counter ? 'counter' : 'numbers'}
      data-placement={placement}
      aria-label={label}
    >
      <NavArrow
        direction="left"
        viewport={viewport}
        aria-label={previousLabel}
        ref={previousArrow}
        disabled={current === 0}
        onClick={step('previous')}
      />
      {forced === 'counter' || layout === 'counter' ? (
        <span className={styles.counter}>
          <span aria-hidden="true">
            {(current + 1).toLocaleString()} / {count.toLocaleString()}
          </span>
          <span role="status" className={styles.visuallyHidden}>
            {counterLabel(current + 1, count)}
          </span>
        </span>
      ) : (
        <span ref={pages} className={styles.pages}>
          {catalogueWindow(current, count, layout.slots).map((index, slot) =>
            index === 'gap' ? (
              <span key={`gap-${slot}`} className={styles.gap} aria-hidden="true">
                …
              </span>
            ) : (
              <button
                key={index}
                type="button"
                className={styles.page}
                aria-current={index === current ? 'page' : undefined}
                onClick={() => {
                  stepped.current = null
                  onChange(index)
                }}
              >
                {(index + 1).toLocaleString()}
              </button>
            )
          )}
        </span>
      )}
      <NavArrow
        direction="right"
        viewport={viewport}
        aria-label={nextLabel}
        ref={nextArrow}
        disabled={current === count - 1}
        onClick={step('next')}
      />
    </nav>
  )
}
