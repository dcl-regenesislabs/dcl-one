import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { RailDots, useScrollPages } from './Rail'
import { Upcoming } from './Upcoming'

const nativeScrollTo = HTMLElement.prototype.scrollTo

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  HTMLElement.prototype.scrollTo = nativeScrollTo
})

/** Upcoming's use: a scroller and its dots. */
function Paged({ count }: { count: number }) {
  const { ref, pages, active, sync, goTo } = useScrollPages(count)
  return (
    <>
      <div ref={ref} onScroll={sync}>
        <div>One</div>
      </div>
      <RailDots pages={pages} active={active} label="Upcoming" onSelect={goTo} />
    </>
  )
}

/** A scroller `client` wide over `scroll` of content, scrolled by the returned function. */
function layout(client: number, scroll: number) {
  let scrollLeft = 0
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(client)
  vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(scroll)
  vi.spyOn(HTMLElement.prototype, 'scrollLeft', 'get').mockImplementation(() => scrollLeft)
  return (left: number) => {
    scrollLeft = left
    fireEvent.scroll(screen.getByText('One').parentElement!)
  }
}

const isCurrent = (name: string) =>
  screen.getByRole('button', { name }).getAttribute('aria-current') === 'true'

describe('when a grid is three viewports wide', () => {
  it('should draw a dot per viewport, named for the section, and mark the page scrolled to', () => {
    const scrollTo = layout(300, 900)
    render(<Paged count={3} />)
    expect(screen.getByRole('group', { name: 'Upcoming pages' })).toBeTruthy()
    expect(isCurrent('Page 1 of 3')).toBe(true)
    scrollTo(300)
    expect(isCurrent('Page 2 of 3')).toBe(true)
    expect(isCurrent('Page 1 of 3')).toBe(false)
  })

  it('should scroll a viewport a page when a dot is pressed', async () => {
    layout(300, 900)
    const scrollTo = vi.fn()
    HTMLElement.prototype.scrollTo = scrollTo as unknown as HTMLElement['scrollTo']
    render(<Paged count={3} />)
    await userEvent.click(screen.getByRole('button', { name: 'Page 3 of 3' }))
    expect(scrollTo).toHaveBeenCalledWith(expect.objectContaining({ left: 600 }))
  })
})

describe('when the last page of a grid is shorter than half a viewport', () => {
  it('should mark the last page current once the grid is scrolled to its end', () => {
    const scrollTo = layout(1000, 1400)
    render(<Paged count={5} />)
    expect(isCurrent('Page 1 of 2')).toBe(true)
    // The end of the grid is 400px in, which rounds to the first page.
    scrollTo(400)
    expect(isCurrent('Page 2 of 2')).toBe(true)
    expect(isCurrent('Page 1 of 2')).toBe(false)
  })
})

describe('when a grid fits in one viewport', () => {
  it('should draw no dots at all', () => {
    layout(300, 300)
    render(<Paged count={1} />)
    expect(screen.queryByRole('button')).toBeNull()
  })
})

describe('when Upcoming has no events', () => {
  it('should render no grid and no dots for the keyboard to reach', () => {
    const { container } = render(<Upcoming cards={[]} />)
    expect(container).toBeEmptyDOMElement()
  })
})
