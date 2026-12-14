// @vitest-environment jsdom
import { act, render } from '@testing-library/react'
import { useRef } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { ClosedWidth, fillColumn, useCardColumns, useClosedWidth, type CardColumns } from './cardColumns'

/** The catalogue's columns: at least 187px, 32px apart. */
const CARDS: CardColumns = { min: 187, gap: 32 }

describe('fillColumn', () => {
  it('fills the row with as many columns as fit at least the card width apart by the gap, the spare width shared', () => {
    // the design's 1283px row: six columns, a hair over 187px
    expect(fillColumn(1283, CARDS)).toBe(187.16)
    // a wider row takes a seventh column as soon as it fits, each stretched
    expect(fillColumn(1650, CARDS)).toBe(208.28)
    // a row a little short of six takes five, wider
    expect(fillColumn(1270, CARDS)).toBe(228.4)
    // RESALE NAME's six 197px cards in its 1282px row, 20px apart
    expect(fillColumn(1282, { min: 197, gap: 20 })).toBe(197)
    // one column narrower than a card stays a card wide
    expect(fillColumn(100, CARDS)).toBe(187)
  })

  it('never leaves the columns wider than the row, nor room for one more card', () => {
    for (let width = 187; width < 2400; width += 7.125) {
      const column = fillColumn(width, CARDS)
      const count = Math.max(1, Math.floor((width + 32) / (column + 32)))
      expect(column).toBeGreaterThanOrEqual(187)
      expect(count * column + (count - 1) * 32).toBeLessThanOrEqual(width)
      // as many as fit at the card width: one more would not
      expect((count + 1) * 187 + count * 32).toBeGreaterThan(width)
    }
  })
})

describe('the grid beside the item panel', () => {
  // The observer of the sizer now observed, which reports its width (data-width).
  let report: (() => void) | undefined
  afterEach(() => {
    vi.unstubAllGlobals()
    report = undefined
  })
  const stubObserver = (): void =>
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(private readonly callback: (entries: { contentRect: { width: number } }[]) => void) {}
        observe(el: HTMLElement) {
          report = () => this.callback([{ contentRect: { width: Number(el.dataset.width ?? 0) } }])
          // an observer reports the size once on observing
          report()
        }
        // a disconnected observer tells nothing more
        disconnect() {
          report = undefined
        }
      }
    )

  /**
   * A section as InWorldShop draws it: the sizer (the scroller's width with no panel open, `closed`), and the scroller,
   * narrower while the panel is open, holding a grid of the catalogue's columns (or `columns`).
   */
  function Section({ closed, panelOpen, columns = CARDS }: { closed: number; panelOpen: boolean; columns?: CardColumns | null }): React.JSX.Element {
    const sizer = useRef<HTMLDivElement>(null)
    const width = useClosedWidth(sizer)
    return (
      <div>
        <div ref={sizer} data-width={closed} />
        <div data-testid="scroller" data-width={panelOpen ? closed - 402 : closed}>
          <ClosedWidth.Provider value={width}>
            <Grid columns={columns} />
          </ClosedWidth.Provider>
        </div>
      </div>
    )
  }
  function Grid({ columns }: { columns: CardColumns | null }): React.JSX.Element {
    return <div data-testid="grid" style={useCardColumns(columns)} />
  }

  it('keeps the gap at every width, and the same columns with the panel open or closed', () => {
    stubObserver()
    const view = render(<Section closed={1318} panelOpen={false} />)
    const grid = view.getByTestId('grid')
    // a 1318px row: six 193px columns, 32px apart
    expect(grid.style.gridTemplateColumns).toBe('repeat(auto-fill, 193px)')
    expect(grid.style.columnGap).toBe('32px')

    // the panel opens and the scroller narrows: the columns and the gap stay, so fewer fit where they were
    view.rerender(<Section closed={1318} panelOpen />)
    act(() => report?.())
    expect(grid.style.gridTemplateColumns).toBe('repeat(auto-fill, 193px)')
    expect(grid.style.columnGap).toBe('32px')

    // a narrower screen: five wider columns, the same gap
    view.rerender(<Section closed={1275} panelOpen={false} />)
    act(() => report?.())
    expect(grid.style.gridTemplateColumns).toBe('repeat(auto-fill, 229.4px)')
    expect(grid.style.columnGap).toBe('32px')
  })

  it('gives a grid first shown beside an open panel the columns it keeps when the panel closes and opens again', () => {
    // search results opened while an item panel is open: the section mounts with the panel already open
    stubObserver()
    const view = render(<Section closed={1318} panelOpen />)
    const grid = view.getByTestId('grid')
    const open = grid.style.gridTemplateColumns
    expect(open).toBe('repeat(auto-fill, 193px)')
    view.rerender(<Section closed={1318} panelOpen={false} />)
    act(() => report?.())
    expect(grid.style.gridTemplateColumns).toBe(open)
    view.rerender(<Section closed={1318} panelOpen />)
    act(() => report?.())
    expect(grid.style.gridTemplateColumns).toBe(open)
  })

  it('sizes a fractional row by its fractional width, so every column it counts still fits', () => {
    stubObserver()
    // a 1100.625px row, which a scaled HUD gives: five columns 32px apart, each 194.52px; one rounded up to
    // 1101px would make them 194.6px, too wide by 0.375px, leaving four
    const view = render(<Section closed={1100.625} panelOpen={false} />)
    const column = parseFloat(view.getByTestId('grid').style.gridTemplateColumns.replace('repeat(auto-fill, ', ''))
    expect(column).toBe(194.52)
    expect(5 * column + 4 * 32).toBeLessThanOrEqual(1100.625)
  })

  it("leaves the CSS's columns alone until the sizer has a width, without an observer, or for a grid with none", () => {
    stubObserver()
    const view = render(<Section closed={0} panelOpen={false} />)
    expect(view.getByTestId('grid').style.gridTemplateColumns).toBe('')
    const lands = render(<Section closed={1318} panelOpen={false} columns={null} />)
    expect(lands.getAllByTestId('grid')[1]!.style.gridTemplateColumns).toBe('')
    vi.stubGlobal('ResizeObserver', undefined)
    const bare = render(<Section closed={1318} panelOpen={false} />)
    expect(bare.getAllByTestId('grid')[2]!.style.gridTemplateColumns).toBe('')
  })
})
