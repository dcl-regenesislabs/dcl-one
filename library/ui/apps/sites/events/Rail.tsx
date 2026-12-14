import { useCallback, useEffect, useRef, useState } from 'react'
import { PaginationDots } from '../../../components/PaginationDots/PaginationDots'
import { useEventsCopy } from './locale'
import styles from './Rail.module.css'

// The paging of Upcoming's phone grid: two rows of cards a page, which the shared PagedRail's single row of cards
// does not draw. Live Now is a PagedRail.

type Paging = { pages: number; active: number }

function measure(el: HTMLElement): Paging {
  const { clientWidth, scrollWidth, scrollLeft } = el
  if (clientWidth <= 0) return { pages: 1, active: 0 }
  // Each page scrolls one viewport; gaps and rounding leave a sliver past the last page that is not one.
  const pages = Math.max(1, Math.ceil((scrollWidth - clientWidth) / clientWidth - 0.25) + 1)
  const atEnd = scrollLeft >= scrollWidth - clientWidth - 1
  const active = atEnd
    ? pages - 1
    : Math.min(pages - 1, Math.max(0, Math.round(scrollLeft / clientWidth)))
  return { pages, active }
}

/** The page count and the page in view of a horizontally scrolling element. */
function useScrollPages<T extends HTMLElement = HTMLDivElement>(count: number) {
  const ref = useRef<T | null>(null)
  const [paging, setPaging] = useState<Paging>({ pages: 1, active: 0 })
  const sync = useCallback(() => {
    const el = ref.current
    if (!el) return
    const next = measure(el)
    setPaging((prev) => (prev.pages === next.pages && prev.active === next.active ? prev : next))
  }, [])
  useEffect(() => {
    const el = ref.current
    if (!el) return
    sync()
    if (typeof ResizeObserver === 'undefined') return
    // The content's width moves the page count too, without resizing the track itself.
    const observer = new ResizeObserver(sync)
    observer.observe(el)
    for (const child of el.children) observer.observe(child)
    return () => observer.disconnect()
  }, [count, sync])
  const goTo = useCallback((page: number) => {
    const el = ref.current
    if (!el) return
    // A visitor who asks for less motion gets the page at once.
    const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
    el.scrollTo({ left: page * el.clientWidth, behavior: reduce ? 'auto' : 'smooth' })
  }, [])
  return { ref, ...paging, sync, goTo }
}

/** One dot per page, named for the rail's section; the current one is marked for assistive technology. */
function RailDots({
  pages,
  active,
  label,
  onSelect
}: {
  pages: number
  active: number
  label: string
  onSelect: (page: number) => void
}) {
  const { text } = useEventsCopy()
  return (
    <PaginationDots
      className={styles.dots}
      appearance="lobby"
      count={pages}
      current={active}
      onSelect={onSelect}
      label={text('{section} pages', { section: label })}
      pageLabel={(page, count) => text('Page {page} of {pages}', { page, pages: count })}
    />
  )
}

export { RailDots, useScrollPages }
