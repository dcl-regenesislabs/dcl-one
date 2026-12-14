import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Rail } from '../design/Rail'
import arrowLeft from '../assets/rail/arrow-left.png'
import arrowRight from '../assets/rail/arrow-right.png'

// Renders and lets the Rail's measuring effects settle inside act(), so React reports no stray updates.
async function renderSettled(ui: React.ReactElement): Promise<void> {
  await act(async () => {
    render(ui)
  })
}

// jsdom has no element scrolling; a test that follows the scroll replaces this with its own.
const scrollTo = HTMLElement.prototype.scrollTo
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (): void {}
  rectsFromWidths()
})

/** The fractional widths PagedRail reads, which jsdom lacks, as the mocked `clientWidth` (the viewport) and `offsetWidth` (a card) give them. */
function rectsFromWidths() {
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const el = this as HTMLElement
    const width = /viewport/.test(el.className) ? el.clientWidth : el.offsetWidth
    return { width, height: 0, x: 0, y: 0, left: 0, top: 0, right: width, bottom: 0, toJSON: () => ({}) } as DOMRect
  })
}

afterEach(() => {
  HTMLElement.prototype.scrollTo = scrollTo
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

// The HUD's Rail is the shared PagedRail (library/ui/components/PagedRail, tested there) with the HUD's arrows.
describe('Rail arrows', () => {
  it('draws the HUD arrow art as masks, the left one on Previous and the right one on Next', async () => {
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(280)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(864)
    vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(2008)
    HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
      this.scrollLeft = Math.min(typeof options === 'object' ? options.left ?? 0 : options ?? 0, 1144)
      this.dispatchEvent(new Event('scroll'))
    }
    await renderSettled(<Rail perPage={3} gap={8}>{Array.from({ length: 7 }, (_, i) => <div key={i}>Place {i + 1}</div>)}</Rail>)
    const next = screen.getByRole('button', { name: 'Next' })
    expect(next.querySelector('svg')).toBeNull()
    expect(next.firstElementChild?.getAttribute('style')).toContain(arrowRight)
    await act(async () => fireEvent.click(next))
    const previous = screen.getByRole('button', { name: 'Previous' })
    expect(previous.querySelector('svg')).toBeNull()
    expect(previous.firstElementChild?.getAttribute('style')).toContain(arrowLeft)
    expect(previous.firstElementChild?.getAttribute('style')).toContain('width: 15px')
  })

  it('draws no arrow when every card fits', async () => {
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(280)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(864)
    vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(864)
    await renderSettled(<Rail perPage={3} gap={8}>{[<div key="only">Place 1</div>]}</Rail>)
    expect(screen.queryByRole('button')).toBeNull()
  })
})

describe('Rail pagination', () => {
  it('keeps Next available for the last card of seven and supports returning from the clamped final page', async () => {
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(280)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(864)
    vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(2008)
    const original = HTMLElement.prototype.scrollTo
    HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
      this.scrollLeft = Math.min(typeof options === 'object' ? options.left ?? 0 : options ?? 0, 1144)
      this.dispatchEvent(new Event('scroll'))
    }
    try {
      await renderSettled(<Rail perPage={3} gap={8}>{Array.from({ length: 7 }, (_, i) => <div key={i}>Place {i + 1}</div>)}</Rail>)
      await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Next' })))
      expect(screen.getByRole('button', { name: 'Page 2' })).toHaveAttribute('aria-current', 'true')
      await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Next' })))
      expect(screen.getByRole('button', { name: 'Page 3' })).toHaveAttribute('aria-current', 'true')
      expect(screen.queryByRole('button', { name: 'Next' })).toBeNull()
      await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Previous' })))
      expect(screen.getByRole('button', { name: 'Page 2' })).toHaveAttribute('aria-current', 'true')
      await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Previous' })))
      expect(screen.getByRole('button', { name: 'Page 1' })).toHaveAttribute('aria-current', 'true')
    } finally {
      HTMLElement.prototype.scrollTo = original
    }
  })

  // Five 295px cards 20px apart (1555px), as the Shop's outfits, with the home's 12px bleed on each side.
  const fiveOutfits = (): React.JSX.Element => (
    <Rail perPage={4} gap={20} bleed={12}>
      {Array.from({ length: 5 }, (_, i) => (
        <div key={i}>Outfit {i + 1}</div>
      ))}
    </Rail>
  )
  const layout = (clientWidth: number): void => {
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(295)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(() => clientWidth)
    vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(12 + 1555 + 12)
  }
  const paged = (): boolean => screen.queryByRole('button', { name: 'Next' }) != null || screen.queryByRole('button', { name: 'Page 1' }) != null

  it('shows neither arrows nor dots when every card fits', async () => {
    layout(1700)
    await renderSettled(fiveOutfits())
    expect(paged()).toBe(false)
  })

  it('doesn’t count the end bleed as another page', async () => {
    // The cards and the start bleed fit; only the end bleed's 12px is past the edge.
    layout(12 + 1555)
    await renderSettled(fiveOutfits())
    expect(paged()).toBe(false)
  })

  it('pages eight outfits as two pages, the end bleed being padding, and ends the last one at the very end', async () => {
    // Eight 295px cards 20px apart with the 12px bleed on each side: 2524px over a 1252px viewport. The
    // cards travel 1260px, one stride of four; the last 12px are the end bleed.
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(295)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1252)
    vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(2524)
    let left = 0
    HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
      left = Math.min(typeof options === 'object' ? (options.left ?? 0) : (options ?? 0), 1272)
      this.scrollLeft = left
      this.dispatchEvent(new Event('scroll'))
    }
    await renderSettled(
      <Rail perPage={4} gap={20} bleed={12}>
        {Array.from({ length: 8 }, (_, i) => (
          <div key={i}>Outfit {i + 1}</div>
        ))}
      </Rail>
    )
    expect(screen.getByRole('button', { name: 'Page 2' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Page 3' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Next' }))
    expect(left).toBe(1272)
    expect(screen.getByRole('button', { name: 'Page 2' })).toHaveAttribute('aria-current', 'true')
    expect(screen.queryByRole('button', { name: 'Next' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Previous' }))
    expect(left).toBe(0)
    expect(screen.getByRole('button', { name: 'Page 1' })).toHaveAttribute('aria-current', 'true')
    // Scrolled by hand to where the last four cards start (a snap point, short of the end bleed): the last page.
    const viewport = screen.getByText('Outfit 1').parentElement!.parentElement!
    viewport.scrollLeft = 1260
    fireEvent.scroll(viewport)
    expect(screen.getByRole('button', { name: 'Page 2' })).toHaveAttribute('aria-current', 'true')
  })

  it('pages the cards that don’t fit, and drops the pages a wider viewport no longer needs', async () => {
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
    let width = 1300
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(295)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(() => width)
    vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(12 + 1555 + 12)
    await renderSettled(fiveOutfits())
    expect(screen.getByRole('button', { name: 'Next' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Page 2' })).toBeInTheDocument()
    width = 1700
    act(() => resized.forEach((callback) => callback()))
    expect(paged()).toBe(false)
  })
})
