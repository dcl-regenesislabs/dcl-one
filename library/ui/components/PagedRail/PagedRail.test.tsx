import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { act, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactElement } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { PagedRail } from './PagedRail'

// Renders and lets the measuring effects settle inside act(), so React reports no stray update.
async function renderSettled(ui: ReactElement) {
  let view!: ReturnType<typeof render>
  await act(async () => {
    view = render(ui)
  })
  return view
}

const cards = (count: number) =>
  Array.from({ length: count }, (_, index) => <div key={index}>Card {index + 1}</div>)

/** A layout jsdom does not compute: every card `card` wide in a viewport `viewport` wide over `scroll` of content. */
function layout(card: number, viewport: number | (() => number), scroll: number) {
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(card)
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(() =>
    typeof viewport === 'number' ? viewport : viewport()
  )
  vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(scroll)
  rectsFromWidths()
}

/** The fractional widths PagedRail reads, which jsdom lacks, as the mocked `clientWidth` (the viewport) and `offsetWidth` (a card) give them. */
function rectsFromWidths() {
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const el = this as HTMLElement
    const width = /viewport/.test(el.className) ? el.clientWidth : el.offsetWidth
    return { width, height: 0, x: 0, y: 0, left: 0, top: 0, right: width, bottom: 0, toJSON: () => ({}) } as DOMRect
  })
}

/** Element scrolling, which jsdom lacks: records each call, clamps to `end` and reports the scroll. */
function scrolling(end: number) {
  const calls: ScrollToOptions[] = []
  HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
    const asked = typeof options === 'object' ? options : { left: options ?? 0 }
    calls.push(asked)
    this.scrollLeft = Math.min(asked.left ?? 0, end)
    this.dispatchEvent(new Event('scroll'))
  }
  return calls
}

const button = (name: string) => screen.queryByRole('button', { name })
const current = () =>
  screen
    .getAllByRole('button')
    .filter((dot) => dot.getAttribute('aria-current') === 'true')
    .map((dot) => dot.getAttribute('aria-label'))
const paged = () => button('Next') != null || button('Previous') != null || button('Page 1') != null

const scrollTo = HTMLElement.prototype.scrollTo
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (): void {}
})
afterEach(() => {
  HTMLElement.prototype.scrollTo = scrollTo
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('PagedRail', () => {
  describe('when it has no cards', () => {
    it('should render an empty row with neither arrows nor dots', async () => {
      layout(0, 600, 600)
      const { container } = await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {[]}
        </PagedRail>
      )
      expect(paged()).toBe(false)
      expect(container.firstElementChild).not.toBeNull()
    })
  })

  describe('when the keyboard focuses a card', () => {
    const focusables = (count: number) =>
      Array.from({ length: count }, (_, index) => (
        <div key={index}>
          <button type="button">Card {index + 1}</button>
        </div>
      ))

    /** Focuses a card as the keyboard does (`keyboard`) or as a pointer does. */
    const matches = Element.prototype.matches
    async function focusCard(name: string, keyboard: boolean) {
      vi.spyOn(Element.prototype, 'matches').mockImplementation(function (this: Element, selector: string) {
        return selector === ':focus-visible' ? keyboard : matches.call(this, selector)
      })
      act(() => button(name)!.focus())
      // The rail scrolls on the next frame, after the browser's own focus scroll.
      await act(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())))
    }

    async function renderNine() {
      // Nine 100px cards, three a page, in a 300px viewport: pages start at 0, 300 and 600.
      layout(100, 300, 900)
      const calls = scrolling(600)
      await renderSettled(
        <PagedRail perPage={3} gap={0}>
          {focusables(9)}
        </PagedRail>
      )
      return calls
    }

    it('should bring in the whole page of a card past the one shown', async () => {
      const calls = await renderNine()
      await focusCard('Card 4', true)
      expect(calls.at(-1)).toMatchObject({ left: 300 })
      expect(current()).toEqual(['Page 2'])
    })

    it('should bring in the last page, at the end of the cards, for a card on it', async () => {
      const calls = await renderNine()
      await focusCard('Card 9', true)
      expect(calls.at(-1)).toMatchObject({ left: 600 })
      expect(current()).toEqual(['Page 3'])
      expect(button('Next')).toBeNull()
    })

    it('should bring the first page back for a card on it, from the last', async () => {
      const calls = await renderNine()
      await focusCard('Card 9', true)
      await focusCard('Card 1', true)
      expect(calls.at(-1)).toMatchObject({ left: 0 })
      expect(current()).toEqual(['Page 1'])
    })

    it('should keep the pinned last page when the keyboard moves back to a card it already shows whole', async () => {
      // Ten 100px cards, three a page, in a 300px viewport: the last page is pinned at 700, over page 3 (600).
      layout(100, 300, 1000)
      const calls = scrolling(700)
      await renderSettled(
        <PagedRail perPage={3} gap={0}>
          {focusables(10)}
        </PagedRail>
      )
      await focusCard('Card 10', true)
      const before = calls.length
      await focusCard('Card 9', true)
      expect(calls.slice(before)).toEqual([])
    })

    it('should not scroll for a card on the page already shown', async () => {
      const calls = await renderNine()
      await focusCard('Card 3', true)
      expect(calls).toEqual([])
    })

    it('should leave the browser scroll when the page holds more cards than the viewport shows', async () => {
      // Three 100px cards a page with 10px gaps in a 210px viewport: page 2 starts at 330px and its card 6 at 550px,
      // past that page's view, so only the guard keeps the browser's scroll.
      layout(100, 210, 1090)
      const calls = scrolling(880)
      await renderSettled(
        <PagedRail perPage={3} gap={10}>
          {focusables(9)}
        </PagedRail>
      )
      await focusCard('Card 6', true)
      expect(calls).toEqual([])
    })

    it('should leave the scroll where it is when a pointer focuses the card', async () => {
      const calls = await renderNine()
      await focusCard('Card 4', false)
      expect(calls).toEqual([])
    })

    it('should not scroll when the focus lands on an arrow or a dot', async () => {
      const calls = await renderNine()
      await focusCard('Page 3', true)
      await focusCard('Next', true)
      expect(calls).toEqual([])
    })
  })

  describe('when every card fits', () => {
    it('should show neither arrows nor dots for one card', async () => {
      layout(194, 600, 600)
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(1)}
        </PagedRail>
      )
      expect(screen.getByText('Card 1')).toBeInTheDocument()
      expect(paged()).toBe(false)
    })

    it('should show neither for more cards than a page holds, in a viewport wide enough', async () => {
      layout(295, 1700, 12 + 1555 + 12)
      await renderSettled(
        <PagedRail perPage={4} gap={20} bleed={12}>
          {cards(5)}
        </PagedRail>
      )
      expect(paged()).toBe(false)
    })

    it('should not count the end bleed as another page', async () => {
      // The cards and the start bleed fit; only the end bleed's 12px is past the edge.
      layout(295, 12 + 1555, 12 + 1555 + 12)
      await renderSettled(
        <PagedRail perPage={4} gap={20} bleed={12}>
          {cards(5)}
        </PagedRail>
      )
      expect(paged()).toBe(false)
    })
  })

  describe('when the viewport has no width yet', () => {
    it('should page by the count of cards', async () => {
      layout(0, 0, 0)
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(7)}
        </PagedRail>
      )
      expect(button('Page 3')).not.toBeNull()
      expect(button('Page 4')).toBeNull()
    })

    it('should show one page for exactly a page of cards', async () => {
      layout(0, 0, 0)
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(3)}
        </PagedRail>
      )
      expect(paged()).toBe(false)
    })
  })

  describe('when a page is said to hold no card', () => {
    it('should count one card a page before the row is laid out, and not fail', async () => {
      layout(0, 0, 0)
      await renderSettled(
        <PagedRail perPage={0} gap={8}>
          {cards(3)}
        </PagedRail>
      )
      expect(button('Page 3')).not.toBeNull()
      expect(button('Page 4')).toBeNull()
    })

    it('should step one card at a time once it is laid out, for less than one or not a number', async () => {
      // Twenty 194px cards 8px apart over 600px: 3432px of travel, a 202px stride for one card.
      for (const perPage of [-2, Number.NaN]) {
        layout(194, 600, 4032)
        const calls = scrolling(3432)
        const view = await renderSettled(
          <PagedRail perPage={perPage} gap={8}>
            {cards(20)}
          </PagedRail>
        )
        expect(button('Page 18')).not.toBeNull()
        expect(button('Page 19')).toBeNull()
        fireEvent.click(button('Next')!)
        expect(calls.at(-1)?.left).toBe(202)
        view.unmount()
        vi.restoreAllMocks()
      }
    })
  })

  describe('when the cards end exactly on a page', () => {
    it('should page six cards of three as two pages', async () => {
      // Six 194px cards 8px apart are 1204px; three and their gaps are 598px of a 598px viewport. The cards
      // travel 606px, one stride of three.
      layout(194, 598, 1204)
      const calls = scrolling(606)
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(6)}
        </PagedRail>
      )
      expect(button('Page 2')).not.toBeNull()
      expect(button('Page 3')).toBeNull()
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(606)
      expect(current()).toEqual(['Page 2'])
      expect(button('Next')).toBeNull()
    })

    it('should end the last page at the very end, the end bleed being padding', async () => {
      // Eight 295px cards 20px apart with a 12px bleed on each side: 2524px over a 1252px viewport. The
      // cards travel 1260px, one stride of four; the last 12px are the end bleed.
      layout(295, 1252, 2524)
      const calls = scrolling(1272)
      await renderSettled(
        <PagedRail perPage={4} gap={20} bleed={12}>
          {cards(8)}
        </PagedRail>
      )
      expect(button('Page 2')).not.toBeNull()
      expect(button('Page 3')).toBeNull()
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(1272)
      expect(current()).toEqual(['Page 2'])
      fireEvent.click(button('Previous')!)
      expect(calls.at(-1)?.left).toBe(0)
      expect(current()).toEqual(['Page 1'])
      // Scrolled by hand to where the last four cards start (a snap point, short of the end bleed).
      const viewport = screen.getByText('Card 1').parentElement!.parentElement!
      viewport.scrollLeft = 1260
      fireEvent.scroll(viewport)
      expect(current()).toEqual(['Page 2'])
    })
  })

  describe('when it has many pages', () => {
    const twenty = () => (
      <PagedRail perPage={3} gap={8}>
        {cards(20)}
      </PagedRail>
    )

    beforeEach(() => {
      // Twenty 194px cards 8px apart are 4032px over 600px: 3432px of travel, 606px a stride.
      layout(194, 600, 4032)
    })

    it('should show a dot per page, the first current, and no previous arrow', async () => {
      scrolling(3432)
      await renderSettled(twenty())
      expect(button('Page 7')).not.toBeNull()
      expect(button('Page 8')).toBeNull()
      expect(current()).toEqual(['Page 1'])
      expect(button('Previous')).toBeNull()
      expect(button('Next')).not.toBeNull()
    })

    it('should step a page at a time, and show both arrows in the middle', async () => {
      const calls = scrolling(3432)
      await renderSettled(twenty())
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(606)
      expect(current()).toEqual(['Page 2'])
      expect(button('Previous')).not.toBeNull()
      expect(button('Next')).not.toBeNull()
    })

    it('should go to the page of a pressed dot, and clamp the last one to the end', async () => {
      const calls = scrolling(3432)
      await renderSettled(twenty())
      fireEvent.click(button('Page 4')!)
      expect(calls.at(-1)?.left).toBe(1818)
      expect(current()).toEqual(['Page 4'])
      fireEvent.click(button('Page 7')!)
      expect(calls.at(-1)?.left).toBe(3432)
      expect(current()).toEqual(['Page 7'])
      expect(button('Next')).toBeNull()
      expect(button('Previous')).not.toBeNull()
    })

    it('should return from the clamped last page a page at a time', async () => {
      scrolling(3432)
      await renderSettled(twenty())
      fireEvent.click(button('Page 7')!)
      fireEvent.click(button('Previous')!)
      expect(current()).toEqual(['Page 6'])
    })

    it('should follow a scroll made by hand', async () => {
      await renderSettled(twenty())
      const viewport = screen.getByText('Card 1').parentElement!.parentElement!
      viewport.scrollLeft = 1300
      fireEvent.scroll(viewport)
      expect(current()).toEqual(['Page 3'])
      viewport.scrollLeft = 0
      fireEvent.scroll(viewport)
      expect(current()).toEqual(['Page 1'])
    })

    it('should press its arrows and dots from the keyboard', async () => {
      scrolling(3432)
      await renderSettled(twenty())
      await userEvent.tab()
      expect(button('Next')).toHaveFocus()
      await userEvent.keyboard('{Enter}')
      expect(current()).toEqual(['Page 2'])
      button('Page 5')!.focus()
      await userEvent.keyboard(' ')
      expect(current()).toEqual(['Page 5'])
    })

    it('should scroll smoothly, and at once for a visitor who asks for less motion', async () => {
      const calls = scrolling(3432)
      await renderSettled(twenty())
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.behavior).toBe('smooth')
      vi.stubGlobal('matchMedia', (query: string) => ({
        matches: query === '(prefers-reduced-motion: reduce)'
      }))
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.behavior).toBe('auto')
    })

    it('should not scroll when it is first laid out', async () => {
      const calls = scrolling(3432)
      await renderSettled(twenty())
      expect(calls).toEqual([])
    })

    it('should go back to the first page when the cards change', async () => {
      const calls = scrolling(3432)
      const view = await renderSettled(twenty())
      fireEvent.click(button('Page 4')!)
      await act(async () => {
        view.rerender(
          <PagedRail perPage={3} gap={8}>
            {cards(19)}
          </PagedRail>
        )
      })
      expect(calls.at(-1)?.left).toBe(0)
      expect(current()).toEqual(['Page 1'])
    })
  })

  describe('when the host keeps the page as the cards change', () => {
    it('should stay on its page, and move to the last page when that page is gone', async () => {
      layout(194, 600, 4032)
      const calls = scrolling(3432)
      const view = await renderSettled(
        <PagedRail perPage={3} gap={8} keepPage>
          {cards(20)}
        </PagedRail>
      )
      fireEvent.click(button('Page 4')!)
      await act(async () => {
        view.rerender(
          <PagedRail perPage={3} gap={8} keepPage>
            {cards(21)}
          </PagedRail>
        )
      })
      // The fourth page still starts 1818px in.
      expect(calls.map((call) => call.left)).toEqual([1818, 1818])
      expect(current()).toEqual(['Page 4'])
      // Nine cards are 1800px: three pages.
      vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(1800)
      await act(async () => {
        view.rerender(
          <PagedRail perPage={3} gap={8} keepPage>
            {cards(9)}
          </PagedRail>
        )
      })
      expect(button('Page 4')).toBeNull()
      expect(current()).toEqual(['Page 3'])
    })

    it('should bring a card added after the last page into it', async () => {
      layout(194, 600, 4032)
      scrolling(3432)
      const view = await renderSettled(
        <PagedRail perPage={3} gap={8} keepPage>
          {cards(20)}
        </PagedRail>
      )
      fireEvent.click(button('Page 7')!)
      // Twenty-one cards are 4234px: the end of the cards moves 202px further.
      vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(4234)
      const calls = scrolling(3634)
      await act(async () => {
        view.rerender(
          <PagedRail perPage={3} gap={8} keepPage>
            {cards(21)}
          </PagedRail>
        )
      })
      expect(calls.map((call) => call.left)).toEqual([3634])
      expect(current()).toEqual(['Page 7'])
    })
  })

  describe('when an arrow with the keyboard focus hides at an end', () => {
    // Twenty 194px cards 8px apart over 600px: seven pages, 3432px of travel.
    const twenty = () => (
      <PagedRail perPage={3} gap={8}>
        {cards(20)}
      </PagedRail>
    )
    // No pause between a key's events, so a scroll the key starts arrives after its keyup, as in a browser.
    const user = () => userEvent.setup({ delay: null })

    /** Element scrolling as a browser does it: the scroll event arrives after `scrollTo` returns. */
    function scrollingLater(end: number) {
      HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
        this.scrollLeft = Math.min(typeof options === 'object' ? (options.left ?? 0) : (options ?? 0), end)
        setTimeout(() => this.dispatchEvent(new Event('scroll')))
      }
    }
    /** Lets a scroll that is due arrive, and React commit the page it shows. */
    const settle = () => act(() => new Promise<void>((resolve) => setTimeout(resolve)))

    /** ResizeObserver callbacks, run by the returned function. */
    function observeResizes() {
      const resized: Array<() => void> = []
      vi.stubGlobal(
        'ResizeObserver',
        class {
          constructor(callback: () => void) {
            resized.push(callback)
          }
          observe(): void {}
          disconnect(): void {}
        }
      )
      return () => act(() => resized.forEach((callback) => callback()))
    }

    beforeEach(() => {
      // What Chrome does and jsdom does not: a button that gets `hidden` loses the focus to the body at once, before
      // the rail's effects run. jsdom keeps it on the hidden button, and cannot blur a button once it is hidden.
      const setAttribute = Element.prototype.setAttribute
      vi.spyOn(Element.prototype, 'setAttribute').mockImplementation(function (
        this: Element,
        name: string,
        value: string
      ) {
        if (name === 'hidden' && this === document.activeElement) (this as HTMLElement).blur()
        setAttribute.call(this, name, value)
      })
    })

    it('should move the focus to the other arrow, and leave a focused dot where it is', async () => {
      layout(194, 600, 4032)
      scrollingLater(3432)
      const keys = user()
      await renderSettled(twenty())
      await settle()
      const press = async (name: string) => {
        button(name)!.focus()
        await keys.keyboard('{Enter}')
        await settle()
      }
      await press('Page 7')
      expect(button('Next')).toBeNull()
      expect(button('Page 7')).toHaveFocus()
      await press('Page 6')
      await press('Next')
      expect(current()).toEqual(['Page 7'])
      expect(button('Next')).toBeNull()
      expect(button('Previous')).toHaveFocus()
      await press('Page 2')
      await press('Previous')
      expect(current()).toEqual(['Page 1'])
      expect(button('Previous')).toBeNull()
      expect(button('Next')).toHaveFocus()
    })

    it('should move the focus to Previous on a rail of two pages, where Previous was hidden when Next was pressed', async () => {
      // Six 194px cards 8px apart over 598px: two pages, 606px of travel.
      layout(194, 598, 1204)
      scrollingLater(606)
      const keys = user()
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(6)}
        </PagedRail>
      )
      await settle()
      await keys.tab()
      expect(button('Next')).toHaveFocus()
      await keys.keyboard('{Enter}')
      await settle()
      expect(current()).toEqual(['Page 2'])
      expect(button('Previous')).toHaveFocus()
      await keys.keyboard('{Enter}')
      await settle()
      expect(current()).toEqual(['Page 1'])
      expect(button('Next')).toHaveFocus()
    })

    it('should move the focus to Previous when a resize makes the current page the last', async () => {
      const resize = observeResizes()
      let width = 600
      layout(194, () => width, 4032)
      scrollingLater(3432)
      const keys = user()
      await renderSettled(twenty())
      await settle()
      button('Next')!.focus()
      await keys.keyboard('{Enter}')
      await settle()
      expect(current()).toEqual(['Page 2'])
      expect(button('Next')).toHaveFocus()
      // 3426px wide, the cards travel 606px: two pages, the second the current one.
      width = 3426
      resize()
      expect(current()).toEqual(['Page 2'])
      expect(button('Next')).toBeNull()
      expect(button('Previous')).toHaveFocus()
    })

    it('should leave the focus where a pointer click on the arrow put it', async () => {
      layout(194, 598, 1204)
      scrollingLater(606)
      const pointer = user()
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(6)}
        </PagedRail>
      )
      await settle()
      await pointer.click(button('Next')!)
      await settle()
      expect(current()).toEqual(['Page 2'])
      expect(button('Next')).toBeNull()
      expect(document.body).toHaveFocus()
    })

    it('should not take the focus back into the rail after a resize to one page drops the arrows', async () => {
      const resize = observeResizes()
      let width = 600
      layout(194, () => width, 4032)
      await renderSettled(twenty())
      button('Next')!.focus()
      width = 4100
      resize()
      expect(paged()).toBe(false)
      width = 600
      resize()
      const viewport = screen.getByText('Card 1').parentElement!.parentElement!
      viewport.scrollLeft = 3432
      fireEvent.scroll(viewport)
      expect(current()).toEqual(['Page 7'])
      expect(document.body).toHaveFocus()
    })

    it('should leave the focus outside the rail when the rail reaches an end without it', async () => {
      layout(194, 600, 4032)
      scrollingLater(3432)
      await renderSettled(
        <>
          <input aria-label="Search" />
          {twenty()}
        </>
      )
      await settle()
      const search = screen.getByRole('textbox', { name: 'Search' })
      search.focus()
      for (const name of ['Page 6', 'Next']) {
        fireEvent.click(button(name)!)
        await settle()
      }
      expect(current()).toEqual(['Page 7'])
      expect(search).toHaveFocus()
      for (const name of ['Page 2', 'Previous']) {
        fireEvent.click(button(name)!)
        await settle()
      }
      expect(current()).toEqual(['Page 1'])
      expect(search).toHaveFocus()
    })
  })

  describe('when the viewport or its cards resize', () => {
    it('should drop the pages a wider viewport no longer needs, and stop observing on unmount', async () => {
      const resized: Array<() => void> = []
      let disconnected = 0
      vi.stubGlobal(
        'ResizeObserver',
        class {
          constructor(callback: () => void) {
            resized.push(callback)
          }
          observe(): void {}
          disconnect(): void {
            disconnected += 1
          }
        }
      )
      let width = 1300
      layout(295, () => width, 12 + 1555 + 12)
      const view = await renderSettled(
        <PagedRail perPage={4} gap={20} bleed={12}>
          {cards(5)}
        </PagedRail>
      )
      expect(button('Next')).not.toBeNull()
      expect(button('Page 2')).not.toBeNull()
      width = 1700
      act(() => resized.forEach((callback) => callback()))
      expect(paged()).toBe(false)
      expect(disconnected).toBe(0)
      view.unmount()
      expect(disconnected).toBe(1)
    })

    it('should keep the current page inside the pages that are left', async () => {
      const resized: Array<() => void> = []
      vi.stubGlobal(
        'ResizeObserver',
        class {
          constructor(callback: () => void) {
            resized.push(callback)
          }
          observe(): void {}
          disconnect(): void {}
        }
      )
      let width = 600
      layout(194, () => width, 4032)
      scrolling(3432)
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(20)}
        </PagedRail>
      )
      fireEvent.click(button('Page 7')!)
      width = 3000
      act(() => resized.forEach((callback) => callback()))
      expect(button('Page 3')).not.toBeNull()
      expect(button('Page 4')).toBeNull()
      expect(current()).toEqual(['Page 3'])
    })

    it('should mark the page its scroll shows when a resize changes how many cards a page holds', async () => {
      const resized: Array<() => void> = []
      vi.stubGlobal(
        'ResizeObserver',
        class {
          constructor(callback: () => void) {
            resized.push(callback)
          }
          observe(): void {}
          disconnect(): void {}
        }
      )
      // Ten 300px cards 16px apart are 3144px: three a page over 1000px, five over 1632px.
      let width = 1000
      layout(300, () => width, 3144)
      scrolling(2144)
      await renderSettled(
        <PagedRail perPage="fit" gap={16} pagination="dots">
          {cards(10)}
        </PagedRail>
      )
      fireEvent.click(button('Page 2')!)
      expect(current()).toEqual(['Page 2'])
      // 948px into 1512px of travel at 1580px a page: the first of two pages, not the second.
      width = 1632
      act(() => resized.forEach((callback) => callback()))
      expect(button('Page 3')).toBeNull()
      expect(current()).toEqual(['Page 1'])
    })

    it('should measure on a window resize where there is no ResizeObserver, and stop on unmount', async () => {
      vi.stubGlobal('ResizeObserver', undefined)
      let width = 1300
      layout(295, () => width, 12 + 1555 + 12)
      const view = await renderSettled(
        <PagedRail perPage={4} gap={20} bleed={12}>
          {cards(5)}
        </PagedRail>
      )
      expect(button('Next')).not.toBeNull()
      width = 1700
      act(() => {
        window.dispatchEvent(new Event('resize'))
      })
      expect(paged()).toBe(false)
      const removed = vi.spyOn(window, 'removeEventListener')
      view.unmount()
      expect(removed.mock.calls.some(([type]) => type === 'resize')).toBe(true)
    })
  })

  describe('when it is drawn without dots', () => {
    it('should keep the arrows', async () => {
      layout(194, 600, 4032)
      await renderSettled(
        <PagedRail perPage={3} gap={8} dots={false}>
          {cards(20)}
        </PagedRail>
      )
      expect(button('Next')).not.toBeNull()
      expect(button('Page 1')).toBeNull()
    })
  })

  describe('when the host passes its arrows and names', () => {
    it("should draw the host's marks in place of the foundations' arrows", async () => {
      layout(194, 600, 4032)
      scrolling(3432)
      await renderSettled(
        <PagedRail
          perPage={3}
          gap={8}
          previousIcon={<i data-testid="back" />}
          nextIcon={<i data-testid="forward" />}
        >
          {cards(20)}
        </PagedRail>
      )
      expect(button('Next')!.querySelector('svg')).toBeNull()
      expect(button('Next')).toContainElement(screen.getByTestId('forward'))
      fireEvent.click(button('Next')!)
      expect(button('Previous')).toContainElement(screen.getByTestId('back'))
    })

    it("should draw the foundations' arrows without them, hidden from assistive technology", async () => {
      layout(194, 600, 4032)
      await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(20)}
        </PagedRail>
      )
      expect(button('Next')!.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
    })

    it("should take the caller's names for the arrows and the dots", async () => {
      layout(194, 600, 4032)
      scrolling(3432)
      await renderSettled(
        <PagedRail
          perPage={3}
          gap={8}
          previousLabel="Anterior"
          nextLabel="Siguiente"
          pageLabel={(page) => `Página ${page}`}
        >
          {cards(20)}
        </PagedRail>
      )
      fireEvent.click(button('Siguiente')!)
      expect(button('Anterior')).not.toBeNull()
      expect(current()).toEqual(['Página 2'])
    })
  })

  describe("when it is the Shop's rail", () => {
    it('should name the dots, mark the current page and scroll to the page of a pressed dot', async () => {
      layout(194, 600, 4032)
      const calls = scrolling(3432)
      await renderSettled(
        <PagedRail
          variant="shop"
          perPage={3}
          gap={8}
          dotsLabel="Outfits pages"
          pageLabel={(page) => `Outfits page ${page}`}
        >
          {cards(20)}
        </PagedRail>
      )
      expect(screen.getByRole('group', { name: 'Outfits pages' })).toContainElement(button('Outfits page 7'))
      expect(button('Outfits page 8')).toBeNull()
      expect(current()).toEqual(['Outfits page 1'])
      fireEvent.click(button('Outfits page 3')!)
      expect(calls.at(-1)?.left).toBe(2 * 3 * (194 + 8))
      expect(current()).toEqual(['Outfits page 3'])
    })

    it('should draw no dots when the cards fit one page', async () => {
      layout(194, 600, 600)
      await renderSettled(
        <PagedRail variant="shop" perPage={3} gap={8} dotsLabel="Outfits pages">
          {cards(2)}
        </PagedRail>
      )
      expect(screen.queryByRole('group')).toBeNull()
      expect(paged()).toBe(false)
    })
  })

  describe('when the default dots are given a name', () => {
    it('should make them a group of that name, and leave them unnamed without one', async () => {
      layout(194, 600, 4032)
      const view = await renderSettled(
        <PagedRail perPage={3} gap={8} dotsLabel="Places pages">
          {cards(20)}
        </PagedRail>
      )
      expect(screen.getByRole('group', { name: 'Places pages' })).toContainElement(button('Page 1'))
      await act(async () => {
        view.rerender(
          <PagedRail perPage={3} gap={8}>
            {cards(20)}
          </PagedRail>
        )
      })
      expect(screen.queryByRole('group')).toBeNull()
      expect(button('Page 1')).not.toBeNull()
    })
  })

  describe('when the caller places it', () => {
    it("should carry the caller's class, and the bleed and the gap as custom properties", async () => {
      layout(194, 600, 600)
      const { container } = await renderSettled(
        <PagedRail perPage={3} gap={8} bleed={12} bleedTop={58} variant="shop" className="mine">
          {cards(2)}
        </PagedRail>
      )
      const root = container.firstElementChild as HTMLElement
      expect(root).toHaveClass('mine')
      const viewport = root.firstElementChild as HTMLElement
      expect(viewport.style.getPropertyValue('--rail-bleed')).toBe('12px')
      expect(viewport.style.getPropertyValue('--rail-bleed-top')).toBe('58px')
      const track = viewport.firstElementChild as HTMLElement
      expect(track.style.getPropertyValue('--paged-rail-gap')).toBe('8px')
      expect(track.style.gap).toBe('')
    })

    it('should space the cards by the gap it is handed', () => {
      const sheet = readFileSync(join(__dirname, 'PagedRail.module.css'), 'utf8')
      expect(/(?:^|\n)\.track \{([^}]*)\}/.exec(sheet)?.[1]).toContain('gap: var(--paged-rail-gap);')
    })

    it('should set no bleed without one, and the top bleed alone when only it is given', async () => {
      layout(194, 600, 600)
      const view = await renderSettled(
        <PagedRail perPage={3} gap={8}>
          {cards(2)}
        </PagedRail>
      )
      const viewport = () => view.container.firstElementChild!.firstElementChild as HTMLElement
      expect(viewport().getAttribute('style')).toBeNull()
      await act(async () => {
        view.rerender(
          <PagedRail perPage={3} gap={8} bleedTop={30}>
            {cards(2)}
          </PagedRail>
        )
      })
      expect(viewport().style.getPropertyValue('--rail-bleed')).toBe('0px')
      expect(viewport().style.getPropertyValue('--rail-bleed-top')).toBe('30px')
    })
  })

  describe('when it pages as many cards as fit', () => {
    const ten = (bleed = 0) => (
      <PagedRail perPage="fit" gap={16} bleed={bleed} pagination="dots">
        {cards(10)}
      </PagedRail>
    )

    it('should page by the whole cards the viewport shows', async () => {
      // Ten 300px cards 16px apart are 3144px over 1000px: three cards a page, 948px a stride.
      layout(300, 1000, 3144)
      const calls = scrolling(2144)
      await renderSettled(ten())
      expect(button('Page 4')).not.toBeNull()
      expect(button('Page 5')).toBeNull()
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(948)
    })

    it('should leave the bleed paddings out of the room the cards have', async () => {
      // 960px less 16px of bleed each side leaves 928px: two 300px cards, not the three 960px would hold.
      layout(300, 960, 3176)
      const calls = scrolling(2216)
      await renderSettled(ten(16))
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(632)
    })

    it('should step one card a page when a card is wider than the viewport', async () => {
      layout(1200, 1000, 12144)
      const calls = scrolling(11144)
      await renderSettled(ten())
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(1216)
    })

    it('should fit the cards by their fractional width, not the rounded one', async () => {
      // Eight 319.5px cards 16px apart, 16px of bleed each side, in 1358px: four a page and two pages. Rounded up to
      // 320px, four would not fit, and three a page would make three pages.
      layout(320, 1358, 2700)
      vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
        const width = /viewport/.test(this.className) ? 1358 : 319.5
        return { width, height: 0, x: 0, y: 0, left: 0, top: 0, right: width, bottom: 0, toJSON: () => ({}) } as DOMRect
      })
      scrolling(1342)
      await renderSettled(
        <PagedRail perPage="fit" gap={16} bleed={16} bleedEnd={16} pagination="dots">
          {cards(8)}
        </PagedRail>
      )
      expect(button('Page 2')).not.toBeNull()
      expect(button('Page 3')).toBeNull()
    })

    it('should measure the cards in the viewport\'s own pixels when a host scales the rail', async () => {
      // The fit above, drawn at half size: every box on screen is half as wide, the scroll offsets are not.
      layout(300, 1000, 3144)
      vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
        const width = /viewport/.test(this.className) ? 500 : 150
        return { width, height: 0, x: 0, y: 0, left: 0, top: 0, right: width, bottom: 0, toJSON: () => ({}) } as DOMRect
      })
      const calls = scrolling(2144)
      await renderSettled(ten())
      expect(button('Page 4')).not.toBeNull()
      expect(button('Page 5')).toBeNull()
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(948)
    })

    it('should count a page a card before the row is laid out', async () => {
      layout(0, 0, 0)
      await renderSettled(ten())
      expect(button('Page 10')).not.toBeNull()
    })
  })

  describe("when it draws Figma's pagination-carrousel", () => {
    beforeEach(() => {
      // Twenty 194px cards 8px apart over 600px: seven pages, 3432px of travel.
      layout(194, 600, 4032)
    })

    it('should draw filled NavArrows, keep each in view but disabled at its end, and draw the shared dots under the cards', async () => {
      const calls = scrolling(3432)
      const { container } = await renderSettled(
        <PagedRail perPage={3} gap={8} pagination="dots" dotsLabel="Live pages" pageLabel={(page, pages) => `${page} of ${pages}`}>
          {cards(20)}
        </PagedRail>
      )
      expect(button('Previous')).toBeDisabled()
      expect(button('Previous')).not.toHaveAttribute('hidden')
      expect(button('Next')).toBeEnabled()
      expect(button('Next')?.getAttribute('data-appearance')).toBe('filled')
      expect(button('Next')?.getAttribute('data-viewport')).toBe('desktop')
      const dots = screen.getByRole('group', { name: 'Live pages' })
      expect(dots.getAttribute('data-appearance')).toBe('lobby')
      expect(button('1 of 7')?.getAttribute('aria-current')).toBe('true')
      // The arrows sit with the cards; the dots come after them.
      const stage = container.firstElementChild!.firstElementChild!
      expect(stage.contains(button('Next'))).toBe(true)
      expect(stage.contains(dots)).toBe(false)
      fireEvent.click(button('Next')!)
      expect(calls.at(-1)?.left).toBe(606)
      expect(button('2 of 7')?.getAttribute('aria-current')).toBe('true')
      expect(button('Previous')).toBeEnabled()
      fireEvent.click(button('7 of 7')!)
      expect(button('Next')).toBeDisabled()
      expect(button('Next')).not.toHaveAttribute('hidden')
      fireEvent.click(button('Next')!)
      expect(button('7 of 7')?.getAttribute('aria-current')).toBe('true')
    })

    it('should keep the same viewport, and follow its scroll, when the pagination changes', async () => {
      scrolling(3432)
      const view = await renderSettled(
        <PagedRail perPage={3} gap={8} pagination="dots">
          {cards(20)}
        </PagedRail>
      )
      const viewport = view.container.querySelector('.viewport')!
      await act(async () => {
        view.rerender(
          <PagedRail perPage={3} gap={8} pagination="controls">
            {cards(20)}
          </PagedRail>
        )
      })
      expect(view.container.querySelector('.viewport')).toBe(viewport)
      act(() => {
        viewport.scrollLeft = 1212
        viewport.dispatchEvent(new Event('scroll'))
      })
      expect(current()).toEqual(['Page 3'])
    })

    it('should draw the arrows beside the dots, disabled at their ends, and hand the focus over at an end', async () => {
      // As a browser scrolls: the scroll event arrives after `scrollTo` returns.
      HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
        this.scrollLeft = Math.min(typeof options === 'object' ? (options.left ?? 0) : (options ?? 0), 3432)
        setTimeout(() => this.dispatchEvent(new Event('scroll')))
      }
      const settle = () => act(() => new Promise<void>((resolve) => setTimeout(resolve)))
      const keys = userEvent.setup({ delay: null })
      await renderSettled(
        <PagedRail perPage={3} gap={8} pagination="controls">
          {cards(20)}
        </PagedRail>
      )
      const previous = button('Previous')!
      expect(previous).toBeDisabled()
      expect(button('Next')).toBeEnabled()
      // Pill order: previous, the dots, next.
      const pill = previous.parentElement!
      expect(pill.lastElementChild).toBe(button('Next'))
      expect(pill.contains(button('Page 1'))).toBe(true)
      button('Page 6')!.focus()
      await keys.keyboard('{Enter}')
      await settle()
      button('Next')!.focus()
      await keys.keyboard('{Enter}')
      await settle()
      expect(current()).toEqual(['Page 7'])
      expect(button('Next')).toBeDisabled()
      expect(button('Previous')).toHaveFocus()
    })

    it("should draw the controls' pill in reveal, its arrows shown only while the row is hovered or holds focus", async () => {
      const { container } = await renderSettled(
        <PagedRail perPage={3} gap={8} pagination="reveal" dotsLabel="Outfits pages">
          {cards(20)}
        </PagedRail>
      )
      expect(container.firstElementChild!.classList.contains('reveal')).toBe(true)
      // The same pill as controls: previous, the dots, next, the arrows disabled at their ends.
      const pill = button('Previous')!.parentElement!
      expect(pill.firstElementChild).toBe(button('Previous'))
      expect(pill.lastElementChild).toBe(button('Next'))
      expect(pill.contains(screen.getByRole('group', { name: 'Outfits pages' }))).toBe(true)
      expect(button('Previous')).toBeDisabled()
      expect(button('Next')).toBeEnabled()
      for (const arrow of [button('Previous')!, button('Next')!]) expect(arrow.classList.contains('pillArrow')).toBe(true)
      const sheet = readFileSync(join(__dirname, 'PagedRail.module.css'), 'utf8')
      const rule = (selector: string, from = 0) => {
        const at = sheet.indexOf(`${selector} {`, from)
        return at < 0 ? null : sheet.slice(at, sheet.indexOf('}', at))
      }
      // Hidden at rest, they stay in the Tab order (no visibility: hidden) and take no press.
      expect(rule('.reveal .pillArrow')).toMatch(/opacity: 0;\s*pointer-events: none;/)
      expect(sheet).not.toContain('visibility')
      expect(rule('.reveal .pill')).toContain('background: transparent')
      expect(sheet).toMatch(/\.reveal:hover \.pillArrow,\s*\.reveal:focus-within \.pillArrow \{\s*opacity: 1;\s*pointer-events: auto;/)
      expect(sheet).toMatch(/\.reveal:hover \.pill,\s*\.reveal:focus-within \.pill \{\s*background: var\(--dcl-transparencies-black-60\);/)
      // A screen with no hover always shows the controls.
      const noHover = sheet.indexOf('@media (hover: none)')
      expect(noHover).toBeGreaterThan(0)
      expect(rule('.reveal .pillArrow', noHover)).toMatch(/opacity: 1;\s*pointer-events: auto;/)
    })

    it('should draw neither arrows nor dots when every card fits', async () => {
      layout(194, 600, 600)
      await renderSettled(
        <PagedRail perPage={3} gap={8} pagination="controls">
          {cards(3)}
        </PagedRail>
      )
      expect(screen.queryAllByRole('button')).toEqual([])
    })

    it('should reach past the right edge by the end bleed it is handed', async () => {
      const { container } = await renderSettled(
        <PagedRail perPage={3} gap={8} pagination="dots" bleedEnd={16}>
          {cards(20)}
        </PagedRail>
      )
      const viewport = container.querySelector('[style*="--rail-bleed-end"]') as HTMLElement
      expect(viewport.style.getPropertyValue('--rail-bleed-end')).toBe('16px')
      const sheet = readFileSync(join(__dirname, 'PagedRail.module.css'), 'utf8')
      expect(/(?:^|\n)\.viewport \{([^}]*)\}/.exec(sheet)?.[1]).toContain('calc(-1 * var(--rail-bleed-end, 0px))')
    })
  })
})
