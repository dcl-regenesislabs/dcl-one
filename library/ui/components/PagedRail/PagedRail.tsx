import {
  Children,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent as ReactFocusEvent,
  type MouseEvent,
  type ReactNode,
  type Ref,
  type SetStateAction
} from 'react'
import { GeneralLeftArrow, GeneralRightArrow } from '../../foundations/icons/general'
import { NavArrow } from '../NavArrow/NavArrow'
import { PaginationDots } from '../PaginationDots/PaginationDots'
import { useArrowFocusHandoff } from '../../hooks/useArrowFocusHandoff'
import { pressedWith } from '../ContextMenu/pressedWith'
import styles from './PagedRail.module.css'

type PagedRailCommonProps = {
  /**
   * How many cards a page holds: a number (less than one, or not a number, counts as one), or `fit` for as many
   * whole cards as the viewport shows.
   */
  perPage: number | 'fit'
  /** The space between cards, in pixels. */
  gap: number
  /**
   * Room in pixels inside the clip above, below and left of the cards, for a card that grows on hover;
   * the layout does not move. None to the right, where the clip is the edge the design draws, unless `bleedEnd`.
   */
  bleed?: number
  /** Room above the cards when they rise further than they spread. `bleed` by default. */
  bleedTop?: number
  /** How far the clip reaches past the right edge, for a host whose design draws no edge there. None by default. */
  bleedEnd?: number
  /** The previous arrow's accessible name. "Previous" by default. */
  previousLabel?: string
  /** The next arrow's accessible name. "Next" by default. */
  nextLabel?: string
  /** The dots' accessible name. With one, the dots are a named group. */
  dotsLabel?: string
  /** A dot's accessible name, from its page counted from one and the number of pages. "Page N" by default. */
  pageLabel?: (page: number, pages: number) => string
  /**
   * The cards, one element each. The rail goes back to its first page when their number changes, unless
   * `keepPage`; a host that swaps in other cards of the same number gives the rail a new `key`.
   */
  children: ReactNode
  /**
   * Keeps the page in view when the number of cards changes, as a refresh of the same list does; a page that no
   * longer exists becomes the last one.
   */
  keepPage?: boolean
  className?: string
}

/** The Explorer HUD's own arrows and dots, not in Figma. */
type HudPagination = {
  pagination?: undefined
  /** `shop` has larger page dots, set further below the cards. */
  variant?: 'default' | 'shop'
  /** Page dots under the cards. Without them the arrows stay. */
  dots?: boolean
  /** The previous arrow's 15px mark; it takes the arrow's colour. A left arrow by default. */
  previousIcon?: ReactNode
  /** The next arrow's 15px mark. A right arrow by default. */
  nextIcon?: ReactNode
}

/**
 * Figma's `pagination-carrousel`: `dots` draws PaginationDots under the cards and a NavArrow over each edge of
 * the cards from 768px up, each disabled at its end; `controls` draws the NavArrows beside the dots in one pill
 * under the cards, each disabled at its end. `reveal` draws the dots alone (type dots) and turns them into the
 * controls (type controls) while the row is hovered or holds focus, and on a screen with no hover.
 */
type FigmaPagination = {
  pagination: 'dots' | 'controls' | 'reveal'
  variant?: never
  dots?: never
  previousIcon?: never
  nextIcon?: never
}

export type PagedRailProps = PagedRailCommonProps & (HudPagination | FigmaPagination)

/**
 * The width of the first card, or zero before the row is laid out. Fractional, as the layout has it: a rounded
 * width, summed over a page of cards, can lose a whole card from the fit. In the viewport's own pixels, as its
 * scroll offsets are, under a scaled host too: the box on screen divided by the viewport's scale.
 */
function cardWidth(el: HTMLDivElement): number {
  const card = el.firstElementChild?.firstElementChild?.getBoundingClientRect().width ?? 0
  const onScreen = el.getBoundingClientRect().width
  return onScreen > 0 && el.clientWidth > 0 ? card / (onScreen / el.clientWidth) : card
}

/** The whole cards the viewport shows between its bleed paddings, one at least; half a pixel short still fits. */
function fittingCards(el: HTMLDivElement, gap: number, bleed: number): number {
  const card = cardWidth(el)
  if (card <= 0) return 1
  return Math.max(1, Math.floor((el.clientWidth - 2 * bleed + gap + 0.5) / (card + gap)))
}

/** Where page `target` of `pages` starts: the last one at the very end, so its last card keeps the end bleed's room. */
function pageOffset(
  el: HTMLDivElement,
  target: number,
  pages: number,
  perPage: number | 'fit',
  gap: number,
  bleed: number
): number {
  const end = el.scrollWidth - el.clientWidth
  return target === pages - 1 ? end : Math.min(target * pageStride(el, perPage, gap, bleed), end)
}

function pageStride(el: HTMLDivElement, perPage: number | 'fit', gap: number, bleed: number): number {
  const cards = perPage === 'fit' ? fittingCards(el, gap, bleed) : perPage
  return cards * (cardWidth(el) + gap)
}

/** How far the cards themselves scroll: the viewport's whole scroll less the end `bleed`, which is padding. */
function cardsTravel(el: HTMLDivElement, bleed: number): number {
  return Math.max(0, el.scrollWidth - el.clientWidth - bleed)
}

/**
 * The pages the cards scroll through: one per stride, the last clamped to the end of the cards, and one
 * when they fit. Before the viewport has a width (no layout yet), `fallback`.
 */
function measuredPages(
  el: HTMLDivElement,
  perPage: number | 'fit',
  gap: number,
  bleed: number,
  fallback: number
): number {
  if (el.clientWidth === 0) return fallback
  const travel = cardsTravel(el, bleed)
  if (travel <= 1) return 1
  const stride = pageStride(el, perPage, gap, bleed)
  return stride > 0 ? 1 + Math.ceil((travel - 1) / stride) : fallback
}

/** The page the viewport's scroll shows, of `pages`: the end of the cards, or past it into the end bleed, is the last. */
function pageAt(el: HTMLDivElement, pages: number, perPage: number | 'fit', gap: number, bleed: number): number {
  const travel = cardsTravel(el, bleed)
  const stride = pageStride(el, perPage, gap, bleed)
  if (travel <= 0 || stride <= 0) return 0
  if (el.scrollLeft >= travel - 1) return pages - 1
  return Math.max(0, Math.min(pages - 2, Math.round(el.scrollLeft / stride)))
}

const pageName = (page: number): string => `Page ${page}`

/** Whether the focus came from the keyboard: Chrome's `:focus-visible`, and true where the selector is unknown. */
function isKeyboardFocus(el: Element): boolean {
  try {
    return el.matches(':focus-visible')
  } catch {
    return true
  }
}

type CarrouselControlsProps = {
  /** How many pages there are, two at least for anything to show. */
  count: number
  /** The page in view, counted from zero. */
  current: number
  onSelect: (page: number) => void
  dotsLabel?: string
  pageLabel?: (page: number, pages: number) => string
  previousLabel: string
  nextLabel: string
  onPrevious: (event: MouseEvent<HTMLButtonElement>) => void
  onNext: (event: MouseEvent<HTMLButtonElement>) => void
  /** A rail turns an arrow off at its end; a carousel that wraps around keeps both on. */
  previousDisabled?: boolean
  nextDisabled?: boolean
  previousRef?: Ref<HTMLButtonElement>
  nextRef?: Ref<HTMLButtonElement>
}

/**
 * Figma's `pagination-carrousel` of type `controls`: the NavArrows either side of the page dots in one pill. The
 * rail's `controls` pager, and Sites' looping carousel on phones, draw it.
 */
export function CarrouselControls({
  count,
  current,
  onSelect,
  dotsLabel,
  pageLabel,
  previousLabel,
  nextLabel,
  onPrevious,
  onNext,
  previousDisabled = false,
  nextDisabled = false,
  previousRef,
  nextRef
}: CarrouselControlsProps) {
  return (
    <div className={styles.pill}>
      <NavArrow
        ref={previousRef}
        direction="left"
        className={styles.pillArrow}
        aria-label={previousLabel}
        disabled={previousDisabled}
        onClick={onPrevious}
      />
      <div className={styles.pillDots}>
        <PaginationDots
          appearance="lobby"
          count={count}
          current={current}
          label={dotsLabel}
          onSelect={onSelect}
          pageLabel={pageLabel}
        />
      </div>
      <NavArrow ref={nextRef} direction="right" className={styles.pillArrow} aria-label={nextLabel} disabled={nextDisabled} onClick={onNext} />
    </div>
  )
}

/**
 * A row of cards paged a whole page at a time, with previous and next arrows and a dot per page. Without
 * `pagination`, the HUD's arrows show while the row is hovered or holds focus; with it, Figma's
 * `pagination-carrousel` draws them. The pages are what the viewport can scroll through, measured again when it
 * or its cards resize: when every card fits there is one page, and neither the arrows nor the dots show.
 */
export function PagedRail({
  perPage,
  gap,
  pagination,
  variant = 'default',
  bleed = 0,
  bleedTop,
  bleedEnd = 0,
  dots = true,
  previousIcon,
  nextIcon,
  previousLabel = 'Previous',
  nextLabel = 'Next',
  dotsLabel,
  pageLabel = pageName,
  children,
  keepPage = false,
  className
}: PagedRailProps) {
  // Zero cards a page would make the pages endless: a page holds one card at least.
  const cardsPerPage = perPage === 'fit' || perPage >= 1 ? perPage : 1
  const viewport = useRef<HTMLDivElement>(null)
  const previousArrow = useRef<HTMLButtonElement>(null)
  const nextArrow = useRef<HTMLButtonElement>(null)
  const count = Children.count(children)
  // Before the row is laid out, `fit` counts one card a page.
  const countPages = Math.max(1, Math.ceil(count / (cardsPerPage === 'fit' ? 1 : cardsPerPage)))
  const [pages, setPages] = useState(countPages)
  const [page, setShownPage] = useState(0)
  // An arrow turns disabled at its end of the rail (with `dots` and `controls`); if it had the keyboard focus, the
  // focus moves to the other arrow. Each change of page notes the focus first.
  const noteArrowFocus = useArrowFocusHandoff(previousArrow, nextArrow, `${page}/${pages}`)
  // A pointer press on an arrow hands no focus over, even on an arrow the keyboard focused before (Chrome keeps
  // `:focus-visible` there); the next focus the keyboard brings into the rail counts as a key press again.
  const pointerPress = useRef(false)
  const setPage = useCallback(
    (update: SetStateAction<number>) => {
      noteArrowFocus(!pointerPress.current)
      setShownPage(update)
    },
    [noteArrowFocus]
  )

  useLayoutEffect(() => {
    const el = viewport.current
    if (el == null) return
    const measure = (): void => {
      const next = measuredPages(el, cardsPerPage, gap, bleed, countPages)
      setPages(next)
      // A new geometry can put the same scroll on another page: a page holds more or fewer cards now.
      setPage(pageAt(el, next, cardsPerPage, gap, bleed))
    }
    measure()
    if (typeof ResizeObserver === 'undefined') {
      window.addEventListener('resize', measure)
      return () => window.removeEventListener('resize', measure)
    }
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    if (el.firstElementChild != null) observer.observe(el.firstElementChild)
    return () => observer.disconnect()
  }, [bleed, cardsPerPage, count, countPages, gap, setPage])

  const goTo = useCallback(
    (target: number) => {
      const el = viewport.current
      const next = Math.max(0, Math.min(pages - 1, target))
      if (el == null) return
      // A visitor who asks for less motion gets the page at once.
      const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
      el.scrollTo({
        left: pageOffset(el, next, pages, cardsPerPage, gap, bleed),
        behavior: reduce ? 'auto' : 'smooth'
      })
    },
    [bleed, cardsPerPage, gap, pages]
  )

  useEffect(() => {
    const el = viewport.current
    if (el == null) return
    // The pages are measured here, not taken from the last render: a scroll can follow a change of the cards.
    const onScroll = (): void =>
      setPage(pageAt(el, measuredPages(el, cardsPerPage, gap, bleed, countPages), cardsPerPage, gap, bleed))
    el.addEventListener('scroll', onScroll, { passive: true })
    return () => el.removeEventListener('scroll', onScroll)
  }, [bleed, cardsPerPage, countPages, gap, setPage])

  useEffect(() => {
    const el = viewport.current
    if (el == null) return
    // The browser scrolls a card the keyboard focuses only as far as it takes to show it, which can leave the row
    // between two pages, an arrow hidden with cards still past it. A card focused from the keyboard brings in its
    // whole page instead; a pointer's focus leaves the scroll where the hand put it.
    const onFocusIn = (event: FocusEvent): void => {
      const target = event.target
      if (!(target instanceof Element) || !isKeyboardFocus(target)) return
      const track = el.firstElementChild
      const card = track == null ? -1 : Array.prototype.findIndex.call(track.children, (child: Element) =>
        child.contains(target)
      )
      if (card < 0) return
      const width = cardWidth(el)
      const start = bleed + card * (width + gap)
      const total = measuredPages(el, cardsPerPage, gap, bleed, countPages)
      // A row resting on a page keeps it for a card that page already shows whole: the pinned last page overlaps
      // the one before it, so its first cards also belong to that earlier page.
      const onPage = Array.from({ length: total }, (_, index) => index).some(
        (index) => Math.abs(el.scrollLeft - pageOffset(el, index, total, cardsPerPage, gap, bleed)) <= 1
      )
      if (onPage && start >= el.scrollLeft - 1 && start + width <= el.scrollLeft + el.clientWidth + 1) return
      const perShownPage = cardsPerPage === 'fit' ? fittingCards(el, gap, bleed) : cardsPerPage
      const cardPage = Math.min(total - 1, Math.floor(card / perShownPage))
      const left = pageOffset(el, cardPage, total, cardsPerPage, gap, bleed)
      if (Math.abs(el.scrollLeft - left) <= 1) return
      // A fixed number of cards a page can hold more than the viewport shows: leave the browser's scroll then.
      if (start < left - 1 || start + width > left + el.clientWidth + 1) return
      const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
      // `focusin` comes before the browser's own focus scroll, which would cancel a smooth scroll started now.
      requestAnimationFrame(() => el.scrollTo({ left, behavior: reduce ? 'auto' : 'smooth' }))
    }
    el.addEventListener('focusin', onFocusIn)
    return () => el.removeEventListener('focusin', onFocusIn)
  }, [bleed, cardsPerPage, countPages, gap])

  // A new number of cards, not the first, takes the rail back to its first page. With `keepPage` it moves the
  // cards to where the page now starts, the last page when that page is gone: the end of the cards moves with
  // their number, and the last page has to reach it.
  const laidOutCount = useRef(count)
  const shownPage = useRef(page)
  shownPage.current = page
  useEffect(() => {
    if (laidOutCount.current === count) return
    laidOutCount.current = count
    const el = viewport.current
    if (!keepPage) {
      el?.scrollTo({ left: 0 })
      setPage(0)
      return
    }
    if (el == null) return
    const total = measuredPages(el, cardsPerPage, gap, bleed, countPages)
    const target = Math.min(shownPage.current, total - 1)
    el.scrollTo({ left: pageOffset(el, target, total, cardsPerPage, gap, bleed), behavior: 'auto' })
  }, [bleed, cardsPerPage, count, countPages, gap, keepPage, setPage])

  const pressArrow = (event: MouseEvent<HTMLButtonElement>, target: number): void => {
    pointerPress.current = pressedWith(event) === 'pointer'
    goTo(target)
  }
  const keyboardFocus = (event: ReactFocusEvent<HTMLDivElement>): void => {
    if (event.target instanceof HTMLElement && event.target.matches(':focus-visible')) pointerPress.current = false
  }

  const rowOfCards = (
    <div
      ref={viewport}
      className={styles.viewport}
      style={
        bleed > 0 || bleedTop != null || bleedEnd > 0
          ? ({
              '--rail-bleed': `${bleed}px`,
              '--rail-bleed-top': `${bleedTop ?? bleed}px`,
              '--rail-bleed-end': `${bleedEnd}px`
            } as CSSProperties)
          : undefined
      }
    >
      <div className={styles.track} style={{ '--paged-rail-gap': `${gap}px` } as CSSProperties}>
        {children}
      </div>
    </div>
  )

  if (pagination != null) {
    // `dots`: a NavArrow over each edge of the cards, disabled at its end so both stay in view; a disabled arrow
    // leaves the Tab order.
    const arrow = (direction: 'left' | 'right') => {
      const previous = direction === 'left'
      return (
        <NavArrow
          ref={previous ? previousArrow : nextArrow}
          direction={direction}
          className={previous ? styles.side : `${styles.side} ${styles.sideNext}`}
          aria-label={previous ? previousLabel : nextLabel}
          disabled={previous ? page === 0 : page === pages - 1}
          onClick={(event) => pressArrow(event, page + (previous ? -1 : 1))}
        />
      )
    }
    return (
      <div
        className={[styles.rail, styles.carrousel, pagination === 'reveal' && styles.reveal, className].filter(Boolean).join(' ')}
        onFocus={keyboardFocus}
      >
        {/* The cards stay in one place in both modes, so a switch keeps the viewport, its scroll and its listeners. */}
        <div className={styles.stage}>
          {rowOfCards}
          {pagination === 'dots' && pages > 1 && (
            <>
              {arrow('left')}
              {arrow('right')}
            </>
          )}
        </div>
        {pages > 1 &&
          (pagination === 'dots' ? (
            <div className={styles.pager}>
              <PaginationDots
                appearance="lobby"
                count={pages}
                current={page}
                label={dotsLabel}
                onSelect={goTo}
                pageLabel={pageLabel}
              />
            </div>
          ) : (
            <div className={styles.pager}>
              <CarrouselControls
                count={pages}
                current={page}
                onSelect={goTo}
                dotsLabel={dotsLabel}
                pageLabel={pageLabel}
                previousLabel={previousLabel}
                nextLabel={nextLabel}
                onPrevious={(event) => pressArrow(event, page - 1)}
                onNext={(event) => pressArrow(event, page + 1)}
                previousDisabled={page === 0}
                nextDisabled={page === pages - 1}
                previousRef={previousArrow}
                nextRef={nextArrow}
              />
            </div>
          ))}
      </div>
    )
  }

  return (
    <div
      className={[
        styles.rail,
        variant === 'shop' && styles.shop,
        !dots && styles.noDots,
        className
      ]
        .filter(Boolean)
        .join(' ')}
      onFocus={keyboardFocus}
    >
      {rowOfCards}
      {pages > 1 && (
        <>
          <div className={styles.arrows}>
            <button
              ref={previousArrow}
              type="button"
              className={styles.arrow}
              aria-label={previousLabel}
              hidden={page === 0}
              onClick={(event) => pressArrow(event, page - 1)}
            >
              {previousIcon ?? <GeneralLeftArrow size={15} aria-hidden="true" />}
            </button>
            <button
              ref={nextArrow}
              type="button"
              className={`${styles.arrow} ${styles.next}`}
              aria-label={nextLabel}
              hidden={page === pages - 1}
              onClick={(event) => pressArrow(event, page + 1)}
            >
              {nextIcon ?? <GeneralRightArrow size={15} aria-hidden="true" />}
            </button>
          </div>
          {dots && variant === 'default' && (
            <div className={styles.dots} {...(dotsLabel ? { role: 'group', 'aria-label': dotsLabel } : null)}>
              {Array.from({ length: pages }, (_, index) => (
                <button
                  key={index}
                  type="button"
                  aria-current={index === page ? 'true' : undefined}
                  aria-label={pageLabel(index + 1, pages)}
                  className={[styles.dot, index === page && styles.dotActive]
                    .filter(Boolean)
                    .join(' ')}
                  onClick={() => goTo(index)}
                />
              ))}
            </div>
          )}
        </>
      )}
      {dots && variant === 'shop' && (
        <PaginationDots
          appearance="lobby"
          className={styles.shopDots}
          count={pages}
          current={page}
          label={dotsLabel}
          onSelect={goTo}
          pageLabel={pageLabel}
        />
      )}
    </div>
  )
}
