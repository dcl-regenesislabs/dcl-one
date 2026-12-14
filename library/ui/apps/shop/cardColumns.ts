// The in-world Shop's card grids: as many columns as fit the scroller's width with no item panel open, each at least the
// design's card width and stretched to fill the row (the design's explorer-shop-card at Fill), always the design's gap
// apart, whatever the screen's width. The columns keep that width while a panel is open: opening it then leaves every
// column that still fits exactly where it was, and only the last ones wrap to the next rows. The width is read from a
// sizer that has it whether a panel is open or not (InWorldShop.module.css `.closedWidth`), so a grid first shown beside
// an open panel has the same columns as one shown before it opened.

import { createContext, useContext, useLayoutEffect, useState, type CSSProperties, type RefObject } from 'react'

/** A grid's columns: the design's card width, the least a column takes, and the gap between two. */
export type CardColumns = { min: number; gap: number }

/**
 * The width of columns at least `min` wide and `gap` apart that fill `width`: as many as fit, the spare width shared
 * between them. Rounded down to a hundredth of a pixel, so the columns end within a pixel of the row's edge and a
 * rounding error can never leave one fewer. One column narrower than `min` stays `min`.
 */
export function fillColumn(width: number, { min, gap }: CardColumns): number {
  const count = Math.max(1, Math.floor((width + gap) / (min + gap)))
  return Math.max(min, Math.floor(((width - (count - 1) * gap) / count) * 100) / 100)
}

/** The scroller's content width with no item panel open beside it; null before it was measured. */
export const ClosedWidth = createContext<number | null>(null)

/**
 * `sizer`'s width: the scroller's content width with no panel open, which the sizer has whether one is open or not. The
 * observer's content box: fractional and in layout pixels (a scaled HUD's widths are rarely whole, and a width rounded
 * up would fit one column too many), reported once on observing and then on each change. None without an observer.
 */
export function useClosedWidth(sizer: RefObject<HTMLElement | null>): number | null {
  const [width, setWidth] = useState<number | null>(null)
  useLayoutEffect(() => {
    const el = sizer.current
    if (el == null || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver((entries) => {
      const measured = entries[entries.length - 1]?.contentRect.width ?? 0
      // No width yet (laid out hidden, or not at all): the CSS's own columns until there is one.
      setWidth(measured > 0 ? measured : null)
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [sizer])
  return width
}

/**
 * A grid's columns: `columns.min`-or-wider columns filling the closed width, `columns.gap` apart, from the left edge; the
 * CSS's own (the same columns stretched across the row's current width) before the width is known, or with no columns.
 */
export function useCardColumns(columns: CardColumns | null): CSSProperties | undefined {
  const width = useContext(ClosedWidth)
  if (width == null || columns == null) return undefined
  return { gridTemplateColumns: `repeat(auto-fill, ${fillColumn(width, columns)}px)`, columnGap: `${columns.gap}px` }
}
