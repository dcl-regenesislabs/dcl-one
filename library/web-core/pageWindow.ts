// from: shop@3a322cf9:app/src/lib/pageWindow.ts

export const PAGE_SLOTS = 7

/**
 * Which page numbers a pager draws, always in the same number of slots (`slots`, odd and at least five; seven by
 * default).
 *
 * The slot count never changes once a list has more pages than slots: the first and last page, the current
 * one with its neighbours, and an ellipsis for each skipped run. Near either end the window slides instead
 * of shrinking, so stepping back from the last page never adds a number and never moves the arrows. Five slots
 * keep no neighbours: the first page, the current one and the last.
 */
export function pageWindow(page: number, pages: number, slots: number = PAGE_SLOTS): (number | 'gap')[] {
  if (pages <= slots) return Array.from({ length: pages }, (_, i) => i)
  const last = pages - 1
  const current = Math.min(Math.max(0, page), last)
  // The pages drawn before the ellipsis near the start, or after it near the end.
  const edge = slots - 2
  const run = (from: number, length: number) => Array.from({ length }, (_, i) => from + i)
  // The neighbours drawn on each side of the current page in the middle.
  const side = (slots - 5) / 2
  // A page whose neighbours fit in the run of either end is drawn there, so no ellipsis stands for one page.
  if (current < edge - side) return [...run(0, edge), 'gap', last]
  if (current > last - edge + side) return [0, 'gap', ...run(last - edge + 1, edge)]
  return [0, 'gap', ...run(current - side, 2 * side + 1), 'gap', last]
}
