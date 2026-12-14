import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LiveNow } from './LiveNow'
import type { LiveEventCardProps } from './types'

const nativeScrollTo = HTMLElement.prototype.scrollTo
afterEach(() => {
  HTMLElement.prototype.scrollTo = nativeScrollTo
  vi.restoreAllMocks()
})

const events = (count: number): LiveEventCardProps[] =>
  Array.from({ length: count }, (_, index) => ({
    id: `event-${index}`,
    title: `Event ${index + 1}`,
    image: null,
    href: `/events/${index}`
  }))

/** 300px cards 16px apart in a 1000px rail with 16px of bleed each side: three cards a page, 948px a stride. */
function layout() {
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1000)
  vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(2544)
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const width = /viewport/.test(this.className) ? 1000 : 300
    return {
      width,
      height: 0,
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: width,
      bottom: 0,
      toJSON: () => ({})
    } as DOMRect
  })
  const calls: number[] = []
  HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
    const left = typeof options === 'object' ? (options.left ?? 0) : (options ?? 0)
    calls.push(left)
    this.scrollLeft = left
    this.dispatchEvent(new Event('scroll'))
  }
  return calls
}

const current = () =>
  screen.getAllByRole('button').find((dot) => dot.getAttribute('aria-current') === 'true')

describe('LiveNow', () => {
  it('should keep the page a reader is on when a refresh brings another number of events', async () => {
    const calls = layout()
    let view!: ReturnType<typeof render>
    await act(async () => {
      view = render(<LiveNow cards={events(8)} />)
    })
    fireEvent.click(screen.getByRole('button', { name: 'Page 2 of 3' }))
    expect(current()).toHaveAccessibleName('Page 2 of 3')
    await act(async () => {
      view.rerender(<LiveNow cards={events(9)} />)
    })
    // The second page still starts 948px in.
    expect(calls).toEqual([948, 948])
    expect(current()).toHaveAccessibleName('Page 2 of 3')
  })
})

describe('when there are no live events and no fallback place', () => {
  it('should render no rail, so the keyboard meets no arrows or dots for it', async () => {
    layout()
    const { container } = render(<LiveNow cards={[]} />)
    expect(container).toBeEmptyDOMElement()
    expect(screen.queryByRole('button')).toBeNull()
  })
})
